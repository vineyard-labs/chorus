package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject
import uniffi.chorus_ffi.relationTemplates

private val labels = setOf("name", "inverse_name", "is_symmetric", "color", "icon")
private val shape = setOf("arity", "directional", "reciprocal", "transitive", "exclusive", "ends", "priority", "template")
internal val directions = listOf("see", "act", "see_messages", "shown", "side", "listed", "posts")
private val effectKeys = directions + listOf("present", "one_shown", "inseparable")
internal val purposes = mapOf("access" to "Private chats", "mentions" to "@front mentions",
    "reading" to "Read marks", "chat_alerts" to "Chat alerts", "authorship" to "Default speaker")

private fun JSONObject.purposeMap(): JSONObject {
    val map = optJSONObject("present")
    if (map != null) return JSONObject(map.toString())
    return JSONObject().also { out ->
        if (optString("present") == "off") for (purpose in purposes.keys) out.put(purpose, "off")
    }
}

private fun JSONObject.select(keys: Collection<String>) = JSONObject().also { out ->
    for (key in keys) if (has(key)) out.put(key, get(key))
}

internal class TypeDraft(
    val id: String,
    val fields: JSONObject = JSONObject(),
    val original: JSONObject = JSONObject(),
    val builtin: Boolean = false,
    private val opened: JSONObject = original,
    private val inactiveEnds: JSONObject? = null,
    // Only set by the template factory. Any edit or rebase drops the exemption.
    private val shippedContains: Boolean = false,
) {
    val same = fields.optBoolean("is_symmetric") || fields.optInt("is_symmetric") == 1
    val directional = fields.optBoolean("directional", !same)
    val roles = if (directional) listOf("from", "to") else listOf("peer")
    fun text(key: String) = if (fields.isNull(key)) "" else fields.optString(key)
    fun set(key: String, value: Any) = TypeDraft(id, JSONObject(fields.toString()).put(key, value), original, builtin, opened, inactiveEnds)
    fun withPurpose(key: String, value: String) = set("present", fields.purposeMap().put(key, value))

    /** Reapply just the edited fields, including individual purposes inside the LWW map. */
    fun rebase(current: JSONObject): TypeDraft {
        if (original.toString() == current.toString()) return this
        val next = JSONObject(current.toString())
        var inactive = inactiveEnds
        val wasDirectional = TypeDraft(id, opened).directional
        for (key in fields.keys()) {
            if (fields.opt(key)?.toString() == opened.opt(key)?.toString()) continue
            val edited = fields.optJSONObject(key)
            if (key == "ends" && directional == wasDirectional && directional != TypeDraft(id, current).directional) {
                // These roles are now hidden. Retain the edit without sending it as a peer restriction.
                inactive = edited
                continue
            }
            if (key in listOf("present", "ends") && edited != null &&
                !(key == "ends" && directional != wasDirectional)) {
                val previous = if (key == "present") opened.purposeMap() else opened.optJSONObject(key)
                val merged = if (key == "present") current.purposeMap() else JSONObject(current.optJSONObject(key)?.toString() ?: "{}")
                for (part in edited.keys()) {
                    if (edited.opt(part)?.toString() != previous?.opt(part)?.toString())
                        merged.put(part, edited.get(part))
                }
                next.put(key, merged)
            } else next.put(key, fields.get(key))
        }
        return TypeDraft(id, next, current, builtin, current, inactive)
    }

    /** Treat role-dependent fields as one unit. Never hide an edited inverse or From restriction. */
    fun conflict(current: JSONObject, advanced: Boolean = true): TypePlan.Changed? {
        if (current.toString() == original.toString()) return null
        val before = TypeDraft(id, opened).roleValues()
        val mine = roleValues()
        val theirs = TypeDraft(id, current).roleValues()
        if (before == mine || before == theirs || mine == theirs) return null
        fun hidden(values: Map<String, Any>) = values - "inverse_name" - "is_symmetric"
        val clash = !advanced && setOf(hidden(before), hidden(mine), hidden(theirs)).size == 3
        return TypePlan.Changed(if (clash) this else rebase(current), clash)
    }

    private fun roleValues(): Map<String, Any> = mapOf(
        "is_symmetric" to same, "inverse_name" to text("inverse_name"),
        "directional" to directional,
        "exclusive" to (fields.opt("exclusive") ?: false), "reciprocal" to fields.optBoolean("reciprocal"),
        "ends" to roles.associateWith { kinds(it).toSet() },
    )

    fun plan(current: JSONObject, writable: Boolean, reviewed: TypeImpact?, advanced: Boolean = true,
        preview: (TypeDraft) -> TypeImpact): TypePlan {
        if (original.has("name") && !current.has("name")) return TypePlan.Refused
        conflict(current, advanced)?.let { return it }
        val intended = rebase(current)
        if (!intended.valid) return TypePlan.Refused
        val patches = intended.patches()
        val needsIdent4 = intended.requiresIdent4(patches)
        if (needsIdent4 && !writable) return TypePlan.Refused
        if (needsIdent4 || patches.any { it.has("is_symmetric") }) {
            val fresh = preview(intended)
            if (!fresh.allowed) return TypePlan.Blocked(fresh)
            if (fresh.review && reviewed?.sameReview(fresh) != true) return TypePlan.Review(fresh)
        }
        return TypePlan.Write(patches, needsIdent4)
    }
    fun kinds(role: String): List<String> {
        val ends = fields.optJSONObject("ends") ?: return listOf("member", "group")
        val kinds = ends.optJSONArray(role) ?: return emptyList()
        return List(kinds.length()) { kinds.getString(it) }
    }

    fun symmetric(on: Boolean, basic: Boolean = true): TypeDraft {
        if (same == on) return this
        if (basic && on == TypeDraft(id, opened).same) {
            val reset = JSONObject(fields.toString())
            for (key in listOf("is_symmetric", "directional", "ends", "exclusive", "reciprocal"))
                reset.put(key, opened.opt(key))
            return TypeDraft(id, reset, original, builtin, opened, inactiveEnds)
        }
        var next = set("is_symmetric", on)
        if (on && !fields.isNull("directional")) next = next.set("directional", false)
        return reshape(next)
    }

    fun withDirection(oneWay: Boolean): TypeDraft {
        val next = set("directional", oneWay)
        return reshape(if (oneWay && same) next.set("is_symmetric", false) else next)
    }

    private fun reshape(target: TypeDraft): TypeDraft {
        if (directional == target.directional) return target
        var next = target
        if (!fields.isNull("ends") || inactiveEnds != null) {
            val ends = JSONObject()
            for (role in next.roles) ends.put(role, inactiveEnds?.optJSONArray(role) ?: JSONArray(roles.flatMap(::kinds).distinct()))
            next = next.set("ends", ends).set("directional", next.directional)
        }
        if (!next.directional && fields.optBoolean("reciprocal")) next = next.set("reciprocal", false)
        if (!next.directional && text("exclusive") in listOf("from", "to")) next = next.set("exclusive", true)
        return next
    }

    private val priority get() = if (fields.isNull("priority")) 0 else text("priority").toIntOrNull()
    val problem: String? get() {
        if (priority?.let { it in -1000..1000 } != true) return "Choose a priority between -1000 and 1000."
        if (roles.any { kinds(it).isEmpty() }) return "Choose at least one allowed end for each role."
        return null
    }
    val valid get() = text("name").isNotBlank() && problem == null
    fun canDelete(count: Int) = !builtin && count == 0

    // Core needs_for exempts only the shipped Contains starter among the four functional types.
    fun requiresIdent4(patches: List<JSONObject>) = !shippedContains &&
        patches.any { patch -> patch.keys().asSequence().any { it !in labels } }

    fun patches(): List<JSONObject> {
        // Compare before normalizing so an unrelated edit cannot rewrite a stored blank or padded label.
        val edited = (labels + shape + effectKeys).filter { fields.opt(it)?.toString() != original.opt(it)?.toString() }
        val values = fields.select(edited)
        if (values.has("name")) values.put("name", text("name").trim())
        if (!original.has("name")) values.put("is_symmetric", same)
        if (values.has("priority")) values.put("priority", priority)
        if (same && (values.has("name") || values.has("is_symmetric")))
            values.put("inverse_name", values.optString("name", text("name")))
        else if (same) values.remove("inverse_name")
        for (key in listOf("inverse_name", "color", "icon")) {
            if (values.has(key) && values.optString(key).isBlank()) values.put(key, JSONObject.NULL)
        }
        val changed = values.keys().asSequence().filter { values.opt(it)?.toString() != original.opt(it)?.toString() }.toSet()
        return listOf(values.select(changed intersect labels), values.select(changed - labels)).filter { it.length() > 0 }
    }

    fun change(): JSONObject = fields.select(shape).put("id", id).put("is_symmetric", same)
        .put("directional", directional).put("priority", priority)
        .put("effects", fields.select(effectKeys))
}

internal fun DualEdit.Template.draft(key: String, stored: JSONObject = JSONObject()): TypeDraft {
    val initial = if (stored.has("name")) stored else JSONObject().apply {
        for (patch in patches) for (field in patch.keys()) put(field, patch.get(field))
    }
    return TypeDraft(id, initial, stored, key == "dual" || key == "contains", initial,
        shippedContains = key == "contains" && stored.length() == 0)
}

internal sealed interface TypePlan {
    class Write(val patches: List<JSONObject>, val needsIdent4: Boolean = false) : TypePlan
    class Review(val impact: TypeImpact) : TypePlan
    class Blocked(val impact: TypeImpact) : TypePlan
    class Changed(val resume: TypeDraft, val hidden: Boolean) : TypePlan {
        val message = if (hidden) "This type changed on another device. Open it in Advanced to check it."
            else "This type changed on another device. Check your changes and save again."
    }
    data object Refused : TypePlan
}

internal fun Model.typeFields(id: String): JSONObject = checkNotNull(identityProjection)
    .getJSONObject("rows").optJSONObject("relationship_type")
    ?.optJSONObject(id)?.takeIf { it.optBoolean("exists") }?.optJSONObject("fields") ?: JSONObject()

internal fun typeTemplates(account: String): Map<String, DualEdit.Template> {
    val all = JSONObject(relationTemplates(account))
    return listOf("dual", "contains", "equivalent", "overseer").associateWith {
        DualEdit.Template.parse(all.getJSONObject(it).toString())
    }
}

internal class TypeImpact(private val result: JSONObject) {
    private fun strings(key: String): List<String> {
        val array = result.optJSONArray(key) ?: return emptyList()
        return List(array.length()) { array.getString(it) }
    }
    val blockers = strings("blocking_rows")
    val allowed = blockers.isEmpty()
    val count = result.optInt("total_rows")
    val review = count > 0
    val title = result.optString("title")
    fun sameReview(other: TypeImpact) = count == other.count && blockers == other.blockers &&
        title == other.title && lines == other.lines
    val warning = if (result.isNull("incomplete_warning")) null else result.getString("incomplete_warning")
    val lines = buildList<String> {
        fun section(key: String, heading: String) {
            val lines = strings(key)
            if (lines.isNotEmpty()) { add(heading); addAll(lines) }
        }
        addAll(strings("banner"))
        if (!review) addAll(strings("sentences"))
        section("gains", "Who gains access")
        section("losses", "Who loses access")
        section("conditional", "Conditional or future changes")
        warning?.let { add(it) }
        section("display", "Display and lists")
        if (!result.isNull("no_access_change")) add(result.getString("no_access_change"))
        if (!review) result.optString("footer").takeIf { it.isNotEmpty() }?.let { add(it) }
    }
}

// Model.parse reuses this snapshot across unrelated emissions, including message arrivals.
internal val Model.typeEditorKey get() = authorshipProjection ?: identityProjection

internal fun Model.previewType(account: String, draft: TypeDraft): TypeImpact {
    val bridge = checkNotNull(deviceIdentity(this, account))
    val names = JSONObject()
    members.forEach { names.put(it.id, it.shownName) }
    groups.forEach { names.put(it.id, it.name) }
    channels.forEach { if (it.name.isNotBlank()) names.put(it.id, it.name) }
    relationshipTypes.forEach { names.put(it.id, it.name) }
    names.put(draft.id, draft.text("name").trim())
    val terms = JSONObject()
    terminology?.let { t -> for (key in t.keys()) if (t.opt(key) is String) terms.put(key, t.getString(key)) }
    terminology?.let { t ->
        for (key in t.keys()) t.optJSONArray(key)?.optString(0)?.takeIf { it.isNotBlank() }?.let { terms.put(key, it) }
    }
    terms.put("fronting", words.fronting)
    return bridge.previewType(draft, names, terms)
}
