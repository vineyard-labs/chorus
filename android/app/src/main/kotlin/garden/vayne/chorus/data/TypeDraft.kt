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
) {
    val same = fields.optBoolean("is_symmetric") || fields.optInt("is_symmetric") == 1
    val roles = if (same) listOf("peer") else listOf("from", "to")
    fun text(key: String) = if (fields.isNull(key)) "" else fields.optString(key)
    fun set(key: String, value: Any) = TypeDraft(id, JSONObject(fields.toString()).put(key, value), original, builtin)
    fun withPurpose(key: String, value: String) = set("present", fields.purposeMap().put(key, value))

    /** Reapply just the edited fields, including individual purposes inside the LWW map. */
    fun rebase(current: JSONObject): TypeDraft {
        if (original.toString() == current.toString()) return this
        val next = JSONObject(current.toString())
        for (key in fields.keys()) {
            if (fields.opt(key)?.toString() == original.opt(key)?.toString()) continue
            val edited = fields.optJSONObject(key)
            if (key in listOf("present", "ends") && edited != null &&
                !(key == "ends" && same != original.optBoolean("is_symmetric"))) {
                val previous = if (key == "present") original.purposeMap() else original.optJSONObject(key)
                val merged = if (key == "present") current.purposeMap() else JSONObject(current.optJSONObject(key)?.toString() ?: "{}")
                for (part in edited.keys()) {
                    if (edited.opt(part)?.toString() != previous?.opt(part)?.toString())
                        merged.put(part, edited.get(part))
                }
                next.put(key, merged)
            } else next.put(key, fields.get(key))
        }
        return TypeDraft(id, next, current, builtin)
    }
    fun kinds(role: String): List<String> {
        val ends = fields.optJSONObject("ends") ?: return listOf("member", "group")
        val kinds = ends.optJSONArray(role) ?: return emptyList()
        return List(kinds.length()) { kinds.getString(it) }
    }

    fun symmetric(on: Boolean): TypeDraft {
        if (same == on) return this
        var next = set("is_symmetric", on)
        if (fields.has("directional") || fields.has("ends")) {
            val ends = JSONObject()
            for (role in next.roles) ends.put(role, JSONArray(roles.flatMap(::kinds).distinct()))
            next = next.set("directional", !on).set("ends", ends)
        }
        if (on && fields.optBoolean("reciprocal")) next = next.set("reciprocal", false)
        if (on && text("exclusive") in listOf("from", "to")) next = next.set("exclusive", false)
        return next
    }

    private val priority get() = if (fields.isNull("priority")) 0 else text("priority").toIntOrNull()
    val problem: String? get() {
        if (priority?.let { it in -1000..1000 } != true) return "Choose a priority between -1000 and 1000."
        if (roles.any { kinds(it).isEmpty() }) return "Choose at least one allowed end for each role."
        if (same) {
            val purposes = fields.optJSONObject("present") ?: JSONObject()
            val values = directions.map { fields.opt(it) } + purposes.keys().asSequence().map { purposes.opt(it) }
            if (values.any { if (it is JSONObject) it.opt("forward") != it.opt("back") else it == "forward" || it == "back" })
                return "Choose Off or Both ways for each effect before saving."
        }
        return null
    }
    val valid get() = text("name").isNotBlank() && problem == null
    fun canDelete(count: Int) = !builtin && count == 0

    // Keep unedited LWW fields out of both patches, including values hidden in Basic.
    fun advancedPatch(patch: JSONObject) = patch.keys().asSequence().any { it !in labels }

    fun patches(): List<JSONObject> {
        val values = fields.select(labels + shape + effectKeys)
        values.put("name", text("name").trim())
        if (!original.has("name")) values.put("is_symmetric", same)
        if (fields.has("priority")) values.put("priority", priority)
        if (same && (original.optString("name") != text("name").trim() || !original.optBoolean("is_symmetric")))
            values.put("inverse_name", values.getString("name"))
        for (key in listOf("inverse_name", "color", "icon")) {
            if (values.has(key) && values.optString(key).isBlank()) values.put(key, JSONObject.NULL)
        }
        val changed = values.keys().asSequence().filter { values.opt(it)?.toString() != original.opt(it)?.toString() }.toSet()
        return listOf(values.select(changed intersect labels), values.select(changed - labels)).filter { it.length() > 0 }
    }

    fun change(): JSONObject = fields.select(shape).put("id", id).put("is_symmetric", same)
        .put("directional", fields.optBoolean("directional", !same)).put("priority", priority)
        .put("effects", fields.select(effectKeys))
}

internal fun DualEdit.Template.draft(key: String, stored: JSONObject = JSONObject()): TypeDraft {
    val initial = if (stored.has("name")) stored else JSONObject().apply {
        for (patch in patches) for (field in patch.keys()) put(field, patch.get(field))
    }
    return TypeDraft(id, initial, stored, key == "dual" || key == "contains")
}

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
