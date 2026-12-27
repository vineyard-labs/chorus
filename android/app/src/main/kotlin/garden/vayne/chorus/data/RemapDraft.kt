package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject

internal enum class ChangeMode(val label: String, val explanation: String, val past: String = "keep") {
    dormant("Goes dormant", "They rest. Their name and history stay theirs."),
    recreated("Created again, keeping their history", "A new version of them carries on with their history and chats.", "heirs"),
    replaced("Replaced by someone new", "Someone else takes over their place, history and chats.", "heirs"),
    shared("Partly replaced (both carry on)", "They stay, and someone else shares their place, history and chats.", "both"),
    unknown("Unknown for now", "You're not sure yet. They keep their name, history and chats."),
    ended("Lineage ended", "Nobody takes over. Their history stays as it was written.");

    val hasHeirs get() = past != "keep"
}

internal fun namesOf(names: List<String>): String = when (names.size) {
    0 -> ""
    1 -> names.first()
    in 2..5 -> names.dropLast(1).joinToString() + " and " + names.last()
    else -> names.take(3).joinToString() + " and ${names.size - 3} more"
}

internal data class RemapChange(
    val id: String,
    val from: List<String> = emptyList(),
    val mode: ChangeMode? = null,
    val to: List<String> = emptyList(),
    val past: String = mode?.past ?: "keep",
    val pass: String? = null,
) {
    fun withMode(next: ChangeMode) = when {
        mode == next -> this
        next.hasHeirs -> copy(mode = next, past = next.past)
        else -> RemapChange(id, from, next)
    }

    fun pastChoices(name: (String) -> String): List<Pair<String, String>> {
        val keep = "keep" to "As recorded"
        return if (mode == ChangeMode.shared)
            listOf(keep, "both" to "As ${namesOf((from + to).map(name))}")
        else listOf(keep, "heirs" to "As ${namesOf(to.map(name))}", "both" to "Both")
    }

    fun line(name: (String) -> String): String {
        val arrow = if (mode == ChangeMode.shared) " + " else " → "
        return namesOf(from.map(name)) + (if (to.isEmpty()) "" else arrow + namesOf(to.map(name))) + " · " + mode?.label
    }

    companion object {
        fun read(row: JSONObject) = RemapChange(row.getString("id"), row.idsOf("from"),
            ChangeMode.valueOf(row.getString("mode")), row.idsOf("to"))
    }
}

internal data class RemapDraft(
    val id: String,
    val scope: String = "partial",
    val root: String? = null,
    val changes: List<RemapChange> = emptyList(),
    val newNames: Map<String, String> = emptyMap(),
    val start: Long = 0,
    val until: Long? = null,
    val archive: Map<String, Boolean> = emptyMap(),
    val swapped: Boolean = false,
    val trash: Set<String> = emptySet(),
    val split: Set<String> = emptySet(),
    val groups: Set<Pair<String, String>> = emptySet(),
    /** Who keeps the private chats of a member who ended open (IDENTITY §4.5). */
    val maintainer: String? = null,
) {
    fun withChanges(entries: List<RemapChange>): RemapDraft {
        val used = entries.flatMapTo(HashSet()) { it.to }
        return copy(changes = entries, maintainer = maintainer?.takeIf { mayMaintain(it, entries) }, newNames = newNames.filterKeys { it in used },
            archive = emptyMap(), groups = emptySet(), swapped = false, split = emptySet(), trash = emptySet())
    }

    private fun mayMaintain(id: String, entries: List<RemapChange>) =
        entries.any { it.mode == ChangeMode.ended } && entries.none { id in it.from }

    /** Whom the sheet offers as maintainer: active members the remap doesn't move, and nobody while no change is `ended`. */
    fun maintainerChoices(model: Model): List<Member> = model.ownActive.filter { mayMaintain(it.id, changes) }

    /** The draft as it can be written now: without a maintainer who can't be offered, or whom the account may not
     * write ([mayKeep]: `ident4m`). */
    fun asWritten(model: Model, mayKeep: Boolean): RemapDraft =
        copy(maintainer = maintainer?.takeIf { id -> mayKeep && maintainerChoices(model).any { it.id == id } })

    /** The remap alone, for the devices that would have to update before they can read it. */
    fun warningOps(op: String): List<DualOp> = listOf(DualOp(op, "remap.create", id, payload(emptyList())))

    fun name(model: Model, id: String) = newNames[id] ?: model.member(id)?.shownName ?: "Someone"
    fun names(model: Model, ids: List<String>) = namesOf(ids.map { name(model, it) })
    fun inside(model: Model) = Subsystems.including(model, listOfNotNull(root).filter { it in model.ownMemberIds }, model.ownMemberIds, lineage = null).drop(1)
    fun missing(model: Model) = if (scope != "full") emptyList() else
        model.ownActive.map { it.id } - changes.flatMap { it.from + it.to }.toSet()

    /** Without the group ticks this preview no longer offers: the dates can change after a tick. */
    fun offeredBy(preview: RemapPreview) = copy(groups = groups.filterTo(LinkedHashSet()) { it in preview.groupGains })

    fun problem(model: Model): String? {
        if (scope == "local" && (root == null || root !in model.ownMemberIds || Subsystems.groupOf(model, root) == null)) return "Pick a subsystem."
        if (changes.isEmpty()) return "Add a change first."
        val used = mutableSetOf<String>()
        val local = if (scope == "local") inside(model).toSet() else null
        for (c in changes) {
            if (c.from.isEmpty()) return "Pick who changed."
            val mode = c.mode ?: return "Choose what happened to ${names(model, c.from)}."
            if (mode.hasHeirs && c.to.isEmpty()) return "Pick who takes over, or name a new member."
            for (id in c.from) {
                if (!used.add(id)) return "${name(model, id)} is in two changes. Keep one."
                if (local != null && id !in local) return "${name(model, id)} isn't inside ${name(model, root!!)}."
                if (id in c.to) return "${name(model, id)} can't take over from themselves. Choose “Partly replaced” instead."
                if (id !in model.ownMemberIds) return CHANGED
            }
            for (id in c.to) {
                if (model.member(id)?.archived == true) return "${name(model, id)} is archived. Unarchive them first."
                if (newNames[id]?.isBlank() == true) return "Give the new member a name."
                if (id !in model.ownMemberIds && (id !in newNames || model.member(id) != null)) return CHANGED
            }
        }
        if (missing(model).isNotEmpty()) return "Still to name: ${names(model, missing(model))}."
        if (start == Long.MIN_VALUE) return "Choose a date and time."
        if (until != null && until <= start) return "“Ends on” must be after the start."
        if (changes.size > 500) return TOO_BIG
        for ((id, handles) in moves(model)) {
            if (handles.size > 5) return "${name(model, id)} would have ${handles.size} handles. A member can have up to 5."
        }
        return null
    }

    /** Remove all outgoing claims before adding any, including when two members swap. */
    fun moves(model: Model): List<Pair<String, List<String>>> {
        val outgoing = linkedSetOf<String>()
        val incoming = linkedMapOf<String, MutableList<String>>()
        for (c in changes) {
            val heir = c.pass?.takeIf { it in c.to } ?: continue
            for (id in c.from) {
                val handles = model.member(id)?.handles.orEmpty()
                if (handles.isEmpty()) continue
                outgoing.add(id)
                incoming.getOrPut(heir) { mutableListOf() }.addAll(handles)
            }
        }
        return outgoing.map { it to emptyList<String>() } + incoming.map { (heir, add) ->
            val kept = if (heir in outgoing) emptyList() else model.member(heir)?.handles.orEmpty()
            heir to (kept + add).distinct()
        }
    }

    /** Each handle that passes, with who gives it up and who gets it: the server works out both lists when it makes the move. */
    fun passes(model: Model): List<Triple<String, String, String>> = changes.flatMap { c ->
        val heir = c.pass?.takeIf { it in c.to } ?: return@flatMap emptyList()
        c.from.flatMap { id -> model.member(id)?.handles.orEmpty().map { Triple(it, id, heir) } }
    }

    fun withCounting(heir: String, merged: Boolean): RemapDraft {
        val heirs = mutableSetOf(heir)
        val affected = mutableSetOf<String>()
        do {
            val before = affected.size
            for (change in changes) {
                if (heir in change.from || change.to.any(heirs::contains)) {
                    affected.add(change.id)
                    heirs.addAll(change.to)
                }
            }
        } while (before != affected.size)
        return copy(split = if (merged) split - affected else split + affected)
    }

    fun payload(companions: List<String>): JSONObject {
        val entries = changes.map { c ->
            JSONObject().put("id", c.id).put("from", JSONArray(c.from)).put("to", JSONArray(c.to))
                .put("mode", c.mode!!.name).put("past", c.past)
                .put("counts", if (c.id in split) "split" else "merged")
                .put("handles", if (c.pass != null) "pass" else "keep")
        }
        return JSONObject().put("scope", scope).put("root", root).put("effective_at", start).put("until_at", until)
            .put("entries", JSONArray(entries)).put("visibility", JSONObject().put("mode", "private"))
            .put("companion_ids", JSONArray(companions))
            // only beside an ended entry, and no key at all when there is none
            .apply { maintainer?.takeIf { changes.any { it.mode == ChangeMode.ended } }?.let { put("maintainer", it) } }
    }

    companion object {
        const val CHANGED = "Something changed while you were looking. Nothing was recorded; check it over again."
        const val TOO_BIG = "This remap is too big to record at once. Split it into smaller ones."
        // what core takes in one remap (identity/plan.rs, op.rs)
        const val MAX_EDITS = 250
        const val MAX_TRASH = 5000
        const val MAX_BYTES = 256 * 1024
    }
}

internal fun RemapDraft.batch(model: Model, preview: RemapPreview, next: () -> String): List<RemapOp> {
    problem(model)?.let { throw IllegalArgumentException(it) }
    require(preview.settled) { RemapDraft.CHANGED }
    val ops = mutableListOf<RemapOp>()
    preview.created.forEach { ops += create(it, next()) }
    preview.archived.forEach { ops += RemapOp(next(), "member.archive", it) }
    moves(model).forEach { (id, claims) ->
        ops += RemapOp(next(), "member.set", id, JSONObject().put("handles", JSONArray(claims)))
    }
    groups.forEach { (group, member) ->
        ops += RemapOp(next(), "group.add_member", group, JSONObject().put("member_id", member))
    }
    require(ops.size <= 5000) { RemapDraft.TOO_BIG }
    ops += RemapOp(next(), "remap.create", id, payload(ops.map { it.id }))
    for (row in preview.countedSwitches(trash)) {
        val op = next()
        val target = JSONObject().put("target_op_id", row.id)
        ops += if (row.front == null) RemapOp(op, "front.retract", op, target)
            else RemapOp(op, "front.change", row.front, target.put("action", "retract"))
    }
    return ops
}

/** Whether what a remap edits goes in its plan (D-548): once this device keeps held review ([held] is core's heldView),
 * also when it starts without a connection; and as soon as the server takes one ([mayWrite] of `ident3`). */
internal fun remapPlanMode(held: JSONObject?, mayWrite: Boolean): Boolean = held?.optBoolean("on") == true || mayWrite

internal fun RemapDraft.batch(model: Model, preview: RemapPreview, planMode: Boolean, next: () -> String): List<RemapOp> =
    if (planMode) planBatch(model, preview, next) else batch(model, preview, next)

/** With held review (REMAP_SHEET §10): only new members are ops of their own. The rest is the remap's plan, which the
 * server makes when the remap applies; with nothing to plan the remap is written without one. */
private fun RemapDraft.planBatch(model: Model, preview: RemapPreview, next: () -> String): List<RemapOp> {
    problem(model)?.let { throw IllegalArgumentException(it) }
    require(preview.settled) { RemapDraft.CHANGED }
    val edits = preview.archived.map { planEdit("member.archive", it) } +
        passes(model).map { (handle, from, to) ->
            planEdit("handle.move", null, JSONObject().put("handle", handle).put("from", from).put("to", to))
        } + groups.map { (group, member) -> planEdit("group.add_member", group, JSONObject().put("member_id", member)) }
    val moved = preview.countedSwitches(trash).map { it.id }
    require(edits.size <= RemapDraft.MAX_EDITS && moved.size <= RemapDraft.MAX_TRASH && preview.created.size <= 5000) { RemapDraft.TOO_BIG }
    val created = preview.created.map { create(it, next()) }
    val payload = payload(created.map { it.id })
    if (edits.isNotEmpty() || moved.isNotEmpty())
        payload.put("plan", JSONObject().put("edits", JSONArray(edits)).put("trash", JSONArray(moved)))
    require(payload.toString().toByteArray().size <= RemapDraft.MAX_BYTES) { RemapDraft.TOO_BIG }
    return created + RemapOp(next(), "remap.create", id, payload)
}

private fun planEdit(kind: String, entity: String?, payload: JSONObject = JSONObject()) =
    JSONObject().put("kind", kind).put("entity_id", entity).put("payload", payload)

private fun RemapDraft.create(member: String, op: String) = RemapOp(op, "member.create", member,
    JSONObject().put("name", newNames.getValue(member).trim()).put("color", "#C0694E")
        .put("visibility", JSONObject().put("mode", "private")))

internal fun reverseRemap(id: String, reverse: Boolean, unarchive: List<String>, next: () -> String) =
    listOf(RemapOp(next(), "remap.reverse", id, JSONObject().put("reversed", reverse))) +
        if (reverse) unarchive.map { RemapOp(next(), "member.unarchive", it) } else emptyList()
