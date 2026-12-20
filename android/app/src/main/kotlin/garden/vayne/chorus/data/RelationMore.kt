package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject
import uniffi.chorus_ffi.identityPreviewRelation

/** Editor wire adapter. Core owns the effect merge, warnings, and patch version selection. */
internal object RelationMore {
    val effects = linkedMapOf("see" to "See private chats", "act" to "Speak in private chats",
        "see_messages" to "Read messages kept to them", "inseparable" to "Excluded together",
        "present" to "Count as present for…", "one_shown" to "Show only one at a time",
        "shown" to "Show as fronting with them", "side" to "Same side in chat",
        "listed" to "List beside their name", "posts" to "Show their posts on profile")
    val purposes = linkedMapOf("access" to "Private chats", "mentions" to "@front mentions",
        "reading" to "Read marks", "chat_alerts" to "Chat alerts", "authorship" to "Default speaker")

    fun presence(kind: String, who: String, front: String, layers: List<String>): JSONObject {
        val p = JSONObject().put("who", JSONObject().put(kind, who)).put("front", front)
        if (layers.isNotEmpty()) p.put("layers", JSONArray(layers))
        return JSONObject().put("present", p)
    }

    fun time(from: String, to: String, days: List<Int>) = JSONObject().put("time",
        JSONObject().put("from", from).put("to", to).put("days", JSONArray(days)).put("zone", "system"))

    fun withDirection(current: JSONObject, side: String, value: Any) =
        JSONObject(current.toString()).put(side, value)

    fun merged(fields: JSONObject, patch: JSONObject) = JSONObject(fields.toString()).apply {
        for (key in patch.keys()) put(key, patch.get(key))
    }

    fun fields(p: JSONObject?, id: String, table: String = "relationship") =
        p?.optJSONObject("rows")?.optJSONObject(table)?.optJSONObject(id)?.takeIf { it.optBoolean("exists") }
            ?.optJSONObject("fields")?.takeIf { it.isNull("deleted_at") }

    fun plan(id: String, fields: JSONObject, patch: JSONObject, record: Boolean, now: Long,
             journal: JSONObject?, newId: () -> String): List<DualOp> = buildList {
        fun set(row: String, payload: JSONObject) { add(DualOp(newId(), "relationship.set", row, payload)) }
        if (!record) {
            if (patch.has("note") && fields.optJSONArray("ends") == null) {
                set(id, JSONObject().put("note", patch.get("note")))
                val advanced = JSONObject(patch.toString()).apply { remove("note") }
                if (advanced.length() > 0) set(id, advanced)
            } else set(id, patch)
            return@buildList
        }
        val next = merged(fields, patch)
        require(fields.optLong("since_at", Long.MIN_VALUE) < now && next.optLong("until_at", Long.MAX_VALUE) > now) {
            "Choose Update in place for a past or future relationship."
        }
        set(id, JSONObject().put("until_at", now))
        val fresh = newId()
        val common = JSONObject()
        for (k in listOf("type_id", "note", "visibility", "to_label")) if (next.has(k)) common.put(k, next.get(k))
        val body = if (next.optJSONArray("ends") != null) common.put("form", "v2").put("ends", next.get("ends"))
        else {
            for (k in listOf("from_member_id", "to_kind", "to_id")) common.put(k, next.get(k))
            set(fresh, common)
            JSONObject()
        }
        for (k in effects.keys + listOf("certain", "priority", "condition", "until_at"))
            if (next.has(k)) body.put(k, next.get(k))
        set(fresh, body.put("since_at", now).put("supersedes", id))
        if (journal != null) add(DualOp(newId(), "post.create", newId(), journal))
    }

    fun lines(result: JSONObject, summary: Boolean = false): List<String> = buildList {
        fun section(key: String) {
            val a = result.optJSONArray(key) ?: return
            for (i in 0 until a.length()) add(a.getString(i))
        }
        fun line(key: String) { if (!result.isNull(key)) add(result.getString(key)) }
        line("uncertain_warning")
        section("sentences")
        if (!summary) {
            section("gains")
            section("losses")
            section("conditional")
        }
        line("incomplete_warning")
        if (!summary) {
            section("display")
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
        if (!draft.has("ends")) {
            val same = stored?.optBoolean("is_symmetric") == true || stored?.optInt("is_symmetric") == 1
            fun end(role: String, key: String) = JSONObject().put("kind", "member")
                .put("role", if (same) "peer" else role).put("id", draft.getString(key))
            change.put("ends", JSONArray().put(end("from", "from_member_id")).put(end("to", "to_id")))
        }
        if (record) {
            change.put("since_at", now)
            change.remove("created_seq")
            change.remove("created_hlc")
        }
        val names = JSONObject()
        model.members.forEach { names.put(it.id, it.shownName) }
        model.groups.forEach { names.put(it.id, it.name) }
        model.channels.forEach { names.put(it.id, it.name) }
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
        require(result.getJSONArray("blocking_rows").length() == 0) { "The ends don't match this relationship type." }
        return lines(result, dual)
    }
}
