package garden.vayne.chorus.widget

import garden.vayne.chorus.data.Entry
import garden.vayne.chorus.data.FrontScene
import garden.vayne.chorus.data.Model

/** One cell of the widget grid. */
internal sealed interface WidgetTile {
    /** A member, or a subsystem switched in as a unit ("Whole subsystem"). */
    data class Subject(
        val type: String,
        val id: String,
        val name: String,
        val color: String,
        val glyph: String,
        val avatarBlob: String? = null,
    ) : WidgetTile
    data class Folder(val id: String, val name: String, val color: String, val count: Int) : WidgetTile
}

internal data class WidgetScope(val kind: String = "all", val id: String = "")

internal enum class FrontPresenceKind { FRONT, OTHER }

internal data class FrontTilePresence(val kind: FrontPresenceKind, val layerName: String)

/** Resolve which named front a widget targets; falls back to Body if unset or deleted. */
internal fun widgetFrontId(model: Model, accountId: String?, configuredFrontId: String?): String? {
    val named = model.namedFronts ?: return null
    val body = named.bodyId.ifEmpty { null } ?: accountId.orEmpty()
    if (configuredFrontId != null) {
        val chosen = named.fronts[configuredFrontId]
        if (chosen != null && !chosen.deleted) return configuredFrontId
    }
    return body.ifEmpty { null }
}

/** Display name for the front shown by a widget. */
internal fun widgetFrontName(model: Model, accountId: String?, configuredFrontId: String?): String {
    val named = model.namedFronts ?: return "Body"
    val id = widgetFrontId(model, accountId, configuredFrontId) ?: return "Body"
    return named.fronts[id]?.name?.ifBlank { null } ?: if (id == named.bodyId || id == accountId) "Body" else "Front"
}

/** Confirmed entries for the widget's selected front (or legacy `model.current`). */
internal fun widgetFrontEntries(model: Model, accountId: String?, configuredFrontId: String?): List<Entry> {
    val named = model.namedFronts ?: return model.current
    val id = widgetFrontId(model, accountId, configuredFrontId) ?: return emptyList()
    return named.entries(id)
}

/** Map each present subject to whether it is on the innermost (front) layer or an outer/co-con layer. */
internal fun frontPresenceBySubject(model: Model, entries: List<Entry>): Map<Pair<String, String>, FrontTilePresence> {
    if (entries.isEmpty()) return emptyMap()
    val layers = FrontScene.layers(model)
    val layerNames = layers.associate { it.id to it.name }
    val innerId = layers.firstOrNull()?.id ?: "front"
    val out = LinkedHashMap<Pair<String, String>, FrontTilePresence>()
    for (entry in entries) {
        val key = entry.subjectType to entry.subjectId
        val isFront = entry.level == innerId || entry.level == "front"
        val kind = if (isFront) FrontPresenceKind.FRONT else FrontPresenceKind.OTHER
        val layerName = layerNames[entry.level] ?: when (entry.level) {
            "front" -> "Fronting"
            "cocon" -> "Co-conscious"
            "present" -> "Present"
            else -> "Present"
        }
        val prev = out[key]
        if (prev == null || (prev.kind == FrontPresenceKind.OTHER && kind == FrontPresenceKind.FRONT)) {
            out[key] = FrontTilePresence(kind, layerName)
        }
    }
    return out
}

/** Keep a widget inside its configured subsystem, even if an old folder is still stored. */
internal fun widgetFolder(model: Model, scope: WidgetScope, open: String?): String? {
    return when (scope.kind) {
    "group" -> null
    "subsystem" -> {
        val root = model.group(scope.id)?.takeIf { it.isSubsystem } ?: return null
        var cursor = open?.let(model::group)
        val seen = HashSet<String>()
        while (cursor != null && seen.add(cursor.id)) {
            if (cursor.id == root.id) return open
            cursor = cursor.parentId?.let(model::group)
        }
        root.id
    }
    else -> open
    }
}

/**
 * What the grid shows (CLIENTS.md §3.1). Root: pins, recents, then top-level subsystem folders, then
 * everyone else A–Z. Folder: "Whole subsystem" first, sub-folders, then its members by most recent
 * front. Pure, so it is unit-tested without a device.
 */
internal fun widgetTiles(model: Model, folder: String?, recentLimit: Int = 8,
    pinned: List<String> = emptyList(), accountId: String? = null,
    scope: WidgetScope = WidgetScope()): List<WidgetTile> {
    if (model.isPerson) return emptyList()
    val subsystems = model.groups.filter { it.isSubsystem }
    if (scope.kind == "group" && model.group(scope.id)?.kind != "group") return emptyList()
    if (scope.kind == "subsystem" && model.group(scope.id)?.isSubsystem != true) return emptyList()
    val active = model.active.filter { (it.createdByAccountId == null || it.createdByAccountId == accountId) &&
        (scope.kind != "group" || it.id in model.membership[scope.id].orEmpty()) }
    val recent = model.recents(Int.MAX_VALUE)
    fun count(id: String) = model.membership[id]?.size ?: 0
    fun member(m: garden.vayne.chorus.data.Member) = WidgetTile.Subject("member", m.id, m.shownName, m.color, m.glyph, m.avatarBlob)

    val scopedFolder = widgetFolder(model, scope, folder)
    if (scopedFolder != null) {
        val g = model.group(scopedFolder) ?: return widgetTiles(model, null, recentLimit, pinned, accountId, scope)
        val inside = model.membership[scopedFolder].orEmpty()
        val rank = { id: String -> recent.indexOf(id).let { if (it < 0) Int.MAX_VALUE else it } }
        return listOf<WidgetTile>(WidgetTile.Subject("group", g.id, "All of ${g.name}", g.color ?: "#A09184", "◌")) +
            subsystems.filter { it.parentId == scopedFolder }.map { WidgetTile.Folder(it.id, it.name, it.color ?: "#A09184", count(it.id)) } +
            active.filter { it.id in inside }.sortedWith(compareBy({ rank(it.id) }, { it.shownName.lowercase() })).map(::member)
    }
    val byId = active.associateBy { it.id }
    val pins = pinned.distinct().mapNotNull { byId[it] }
    val pinnedIds = pins.map { it.id }.toSet()
    val first = recent.filter { it !in pinnedIds }.take(recentLimit).mapNotNull { byId[it] }
    val firstIds = first.map { it.id }.toSet() + pinnedIds
    return (pins + first).map(::member) +
        (if (scope.kind == "all") subsystems.filter { it.parentId == null } else emptyList())
            .map { WidgetTile.Folder(it.id, it.name, it.color ?: "#A09184", count(it.id)) } +
        active.filter { it.id !in firstIds }.map(::member)
}
