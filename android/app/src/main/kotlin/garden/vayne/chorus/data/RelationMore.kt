package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject
import uniffi.chorus_ffi.identityPreviewRelation

/** Editor wire adapter. Core owns the effect merge, warnings, and patch version selection. */
internal object RelationMore {
    fun reviewDevicesEnabled(enabled: List<String>) = enabled.any { it == "ident1" || it == "ident4" || it == "ident4m" }

    const val OFFLINE = "This can't be changed right now. Connect to your server and try again."
    const val MOVED = "This relationship started or ended while this was open. Open it again."
    const val CHANGED = "This relationship changed on another device. Open it again."
    const val FAILED = "Couldn't work out what this changes, so it can't be saved yet. Close this and try again."
    const val BLOCKED = "This relationship doesn't fit its type, so it does nothing. Change the type first."
    private const val TOO_LARGE = "This change is too large to send in one piece. Make the text in it shorter and try again."

    fun canCommit(allowed: Boolean, displayed: List<String>?, latest: List<String>) = allowed && displayed == latest

    fun checkWrite(allowed: Boolean, original: JSONObject, live: JSONObject?, type: JSONObject?, latest: JSONObject?) {
        check(allowed) { OFFLINE }
        check(original.toString() == live.toString() && type.toString() == latest.toString()) { CHANGED }
    }

    fun canRecord(f: JSONObject, now: Long, dirty: Boolean) = dirty &&
        f.optLong("since_at", Long.MIN_VALUE) < now && f.optLong("until_at", Long.MAX_VALUE) > now

    /** null means that the complete expression must be retained until explicitly removed. */
    fun clauses(value: Any?): List<JSONObject>? {
        if (value == null || value === JSONObject.NULL) return emptyList()
        val obj = value as? JSONObject ?: return null
        val all = obj.optJSONArray("all") ?: JSONArray().put(obj)
        if (all.length() !in 1..16) return null
        return List(all.length()) { i ->
            val node = all.optJSONObject(i) ?: return null
            val p = node.optJSONObject("present")
            val t = node.optJSONObject("time")
            if (p != null && p.optJSONObject("who") != null && p.optJSONArray("layers")?.length() != 0 ||
                t != null && t.optJSONArray("days")?.length() != 0) node else return null
        }
    }

    val effects = linkedMapOf("see" to "See private chats", "act" to "Speak in private chats",
        "see_messages" to "Read messages kept to them", "inseparable" to "Excluded together",
        "present" to "Count as present for…", "one_shown" to "Show only one at a time",
        "shown" to "Show as fronting with them", "side" to "Same side in chat",
        "listed" to "List beside their name", "posts" to "Show their posts on profile")
    val purposes = linkedMapOf("access" to "Private chats", "mentions" to "@front mentions",
        "reading" to "Read marks", "chat_alerts" to "Chat alerts", "authorship" to "Default speaker")

    fun presence(kind: String, who: String, front: String, layers: List<String>): JSONObject {
        val p = JSONObject().put("who", JSONObject().put(kind, who))
        if (front.isNotEmpty()) p.put("front", front)
        if (layers.isNotEmpty()) p.put("layers", JSONArray(layers))
        return JSONObject().put("present", p)
    }

    fun time(from: String, to: String, days: List<Int>) = JSONObject().put("time",
        JSONObject().put("from", from).put("to", to).apply { if (days.size < 7) put("days", JSONArray(days)) }.put("zone", "system"))

    fun withDirection(current: JSONObject, side: String, value: Any) =
        JSONObject(current.toString()).put(side, value)

    fun merged(fields: JSONObject, patch: JSONObject) = JSONObject(fields.toString()).apply {
        for (key in patch.keys()) put(key, patch.get(key))
    }

    fun fields(p: JSONObject?, id: String, table: String = "relationship") =
        p?.optJSONObject("rows")?.optJSONObject(table)?.optJSONObject(id)?.takeIf { it.optBoolean("exists") }
            ?.optJSONObject("fields")?.takeIf { it.isNull("deleted_at") }

    /** [title], [everyone] and [sides] are core's words (`relationship_view`); [sides] is null when the type has no direction. */
    data class PairRow(val id: String, val title: String, val everyone: String, val sides: List<String>?, val type: String, val firstId: String, val since: Long?, val until: Long?,
                       val ended: Boolean, val explicit: Boolean, val uncertain: Boolean)

    fun pairs(model: Model, member: String, now: Long): List<PairRow> =
        LocalRelationships.view(model, member, now).pairs

    fun problem(nodes: List<JSONObject>?): String? {
        val clock = Regex("(?:[01][0-9]|2[0-3]):[0-5][0-9]")
        for (node in nodes.orEmpty()) {
            val who = node.optJSONObject("present")?.optJSONObject("who")
            if (who != null && who.optString("member").isBlank() && who.optString("group").isBlank())
                return "Choose who has to be here."
            val time = node.optJSONObject("time") ?: continue
            if (!clock.matches(time.optString("from")) || !clock.matches(time.optString("to"))) return "Choose both times."
            if (time.optJSONArray("days")?.length() == 0) return "Choose at least one day."
        }
        return null
    }

    fun direction(value: Any?): String {
        if (value !is JSONObject) return value?.toString() ?: "inherit"
        val a = value.opt("forward")?.toString() ?: "inherit"
        val b = value.opt("back")?.toString() ?: "inherit"
        return when (a to b) {
            "inherit" to "inherit" -> "inherit"
            "null" to "null" -> "null"
            "false" to "false" -> "off"
            "true" to "true" -> "both"
            "true" to "null" -> "forward"
            "null" to "true" -> "back"
            else -> "custom"
        }
    }

    fun unchanged(original: JSONObject, key: String, value: Any): Boolean {
        val prior = original.opt(key) ?: when (key) {
            "certain" -> true
            "condition", "note" -> JSONObject.NULL
            else -> "inherit"
        }
        fun normalized(v: Any): String {
            if (key == "present" && v is JSONObject) {
                val each = purposes.keys.map { v.opt(it) ?: "inherit" }
                if (each.all { direction(it) == "inherit" }) return "inherit"
                return each.joinToString { if (direction(it) == "custom") it.toString() else direction(it) }
            }
            if (key in effects && v is JSONObject && !v.has("scopes") && direction(v) != "custom") return direction(v)
            return v.toString()
        }
        return normalized(prior) == normalized(value)
    }

    private fun ends(f: JSONObject, symmetric: Boolean): JSONArray {
        f.optJSONArray("ends")?.let { return it }
        fun end(role: String, key: String) = JSONObject().put("kind", "member")
            .put("role", if (symmetric) "peer" else role).put("id", f.getString(key))
        return JSONArray().put(end("from", "from_member_id")).put(end("to", "to_id"))
    }

    fun replaces(ops: List<DualOp>) = ops.any { it.payload.has("supersedes") }

    /** D-547. Replacement and any Journal companion share the same acceptance decision, and so does a [unit]. */
    fun write(live: uniffi.chorus_ffi.CoreReplica, ops: List<DualOp>, account: String, now: String, unit: Boolean = false): String {
        val json = JSONArray(ops.map { it.json(account) }).toString()
        if (!unit && !replaces(ops)) return live.createBatch(json, now)
        return try {
            live.createUnit(json, now)
        } catch (e: uniffi.chorus_ffi.CoreException) {
            // UniFFI carries OpError's display text, not its code. Both size errors
            // map to too_large. Never pass arbitrary core diagnostics to the sheet.
            val message = when ((e as? uniffi.chorus_ffi.CoreException.Invalid)?.reason) {
                TOO_LARGE, "payload too large" -> TOO_LARGE
                else -> "Could not save that. Try again."
            }
            throw IllegalStateException(message, e)
        }
    }

    fun plan(id: String, fields: JSONObject, patch: JSONObject, record: Boolean, now: Long,
             journal: JSONObject?, newId: () -> String): List<DualOp> = buildList {
        fun set(row: String, payload: JSONObject) { add(DualOp(newId(), "relationship.set", row, payload)) }
        if (!record) {
            if (patch.has("note") && fields.optString("form") == "v2") {
                set(id, JSONObject(patch.toString()).put("form", "v2"))
            } else if (patch.has("note")) {
                set(id, JSONObject().put("note", patch.get("note")))
                val advanced = JSONObject(patch.toString()).apply { remove("note") }
                if (advanced.length() > 0) set(id, advanced)
            } else set(id, patch)
            return@buildList
        }
        val next = merged(fields, patch)
        require(canRecord(fields, now, patch.length() > 0)) { MOVED }
        set(id, JSONObject().put("until_at", now))
        val fresh = newId()
        val common = JSONObject()
        for (k in listOf("type_id", "note", "visibility", "to_label")) if (next.has(k)) common.put(k, next.get(k))
        // Keep v1 profile links removable. The v1 identity and v2/v3 fields share the
        // same fresh id and D-547 acceptance unit with the old end and optional post.
        val body = if (next.optString("form") == "v2") {
            common.put("form", "v2").put("ends", next.getJSONArray("ends"))
        } else {
            for (k in listOf("from_member_id", "to_kind", "to_id")) common.put(k, next.get(k))
            set(fresh, common)
            JSONObject().apply { next.optJSONArray("ends")?.let { put("ends", it) } }
        }
        for (k in effects.keys + listOf("certain", "priority", "condition", "until_at"))
            if (next.has(k)) body.put(k, next.get(k))
        set(fresh, body.put("since_at", now).put("supersedes", id))
        if (journal != null) add(DualOp(newId(), "post.create", newId(), journal))
    }

    fun lines(result: JSONObject, summary: Boolean = false): List<String> = buildList {
        require((result.optJSONArray("blocking_rows")?.length() ?: 0) == 0) { BLOCKED }
        fun section(key: String, title: String? = null) {
            val a = result.optJSONArray(key) ?: return
            if (title != null && a.length() > 0) add(title)
            for (i in 0 until a.length()) add(a.getString(i))
        }
        fun line(key: String) { if (!result.isNull(key)) add(result.getString(key)) }
        line("uncertain_warning")
        if (!summary) section("banner")
        section("sentences", if (summary) null else "What this relationship does")
        if (!summary) {
            section("gains", "Who gains access")
            section("losses", "Who loses access")
            section("conditional", "Conditional or future changes")
        }
        line("incomplete_warning")
        if (!summary) {
            section("display", "Display and lists")
            line("no_access_change")
        }
        line("footer")
    }

    fun preview(model: Model, account: String, id: String, draft: JSONObject, now: Long,
                dual: Boolean = false, record: Boolean = false): List<String> {
        val snapshot = checkNotNull(model.identityProjection ?: model.authorshipProjection) { "Waiting for relationships to load." }
        val type = draft.getString("type_id")
        val stored = fields(snapshot, type, "relationship_type")
        val projection = JSONObject(snapshot.toString())
        val rows = projection.getJSONObject("rows")
        if (dual && stored == null) {
            // Before the first Dual is saved its template exists only in core's two patches.
            val template = DualEdit.Template.parse(uniffi.chorus_ffi.dualTemplate(account))
            require(type == template.id)
            val types = rows.optJSONObject("relationship_type") ?: JSONObject().also { rows.put("relationship_type", it) }
            types.put(type, JSONObject().put("exists", true).put("fields", template.patches.reduce(::merged)))
        }
        val change = JSONObject(draft.toString()).put("id", id).put("effects", draft)
        change.put("ends", ends(draft, stored?.optBoolean("is_symmetric") == true || stored?.optInt("is_symmetric") == 1))
        if (record) {
            change.put("since_at", now)
            change.remove("created_seq")
            change.put("created_hlc", "ffffffffffff-ffff-ffffffff")
        }
        val names = JSONObject()
        model.members.forEach { names.put(it.id, it.shownName) }
        model.groups.forEach { names.put(it.id, it.name) }
        model.channels.forEach { channel ->
            val people = channel.memberIds.mapNotNull { model.member(it)?.shownName }
            names.put(channel.id, if (channel.isMemberDm && people.isNotEmpty()) Lineage.andNames(people)
                else channel.name.ifBlank { model.spaces.find { it.id == channel.spaceId }?.name.orEmpty() })
        }
        model.relationshipTypes.forEach { names.put(it.id, it.name) }
        if (dual && stored == null) names.put(type, "Dual")
        val moment = JSONObject().put("at", now).put("presence", devicePresence(snapshot, account))
            .put("chats", deviceChats(snapshot)).put("names", names)
            .put("terminology", JSONObject().apply {
                val words = model.terminology
                if (words != null) for (key in words.keys()) {
                    val value = words.opt(key)
                    if (value is String) put(key, value)
                    if (value is JSONArray) put(key, value.optString(0))
                }
                put("fronting", model.words.fronting)
            })
        val cfg = JSONObject().put("projection", projection).put("account", account)
        val result = JSONObject(identityPreviewRelation(cfg.toString(), moment.toString(), change.toString()))
        return lines(result, dual)
    }
}
