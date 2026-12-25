package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject
import uniffi.chorus_ffi.remapPreview
import uniffi.chorus_ffi.containsRowId

internal fun JSONObject.rowsOf(key: String): List<JSONObject> = optJSONArray(key)?.let { a ->
    List(a.length()) { a.getJSONObject(it) }
}.orEmpty()

internal fun JSONObject.idsOf(key: String): List<String> = optJSONArray(key)?.let { a ->
    List(a.length()) { a.getString(it) }
}.orEmpty()

/** [entity] is null for an op about none: the answer to a held change. */
internal data class RemapOp(val id: String, val kind: String, val entity: String?, val payload: JSONObject = JSONObject()) {
    fun json(account: String) = JSONObject().put("id", id).put("kind", kind).put("scope", "account:$account")
        .put("entity_id", entity ?: JSONObject.NULL).put("payload", payload)
}

internal data class CountedSwitch(val id: String, val front: String?, val at: Long)

internal class RemapContext(val account: String, val lineage: JSONObject,
    val histories: Map<String, List<SwitchRow>> = emptyMap(), val extra: JSONObject = JSONObject(),
    /** names of our deleted members: a remap still says who it was about */
    val goneNames: Map<String, String> = emptyMap()) {
    val history = lineage.rowsOf("remaps")

    internal fun memberConfig(model: Model): JSONObject {
        val members = JSONObject(extra.optJSONObject("members")?.toString() ?: "{}")
        model.ownMembers.forEach { m ->
            members.put(m.id, JSONObject().put("id", m.id).put("archived", m.archived).put("is_self", m.isSelf)
                .put("visibility", m.visibility?.let { JSONObject(it) }))
        }
        return members
    }

    // Keep switch identities next to the exact snapshot supplied to core. More than one member
    // can name the same switch, and one member can have several rows with different heirs.
    fun preview(model: Model, draft: RemapDraft, now: Long): RemapPreview {
        val remap = draft.payload(emptyList()).put("id", draft.id)
        val switches = if (model.namedFronts == null) listOf(null to model.switches)
            else histories.map { it.key to it.value }
        val byMember = switches.flatMap { (front, rows) ->
            rows.filter { !it.retracted && (it.kind == "switch" || it.kind == "add") }.flatMap { row ->
                row.entries.filter { it.subjectType == "member" }.map { it.subjectId }.distinct()
                    .map { it to CountedSwitch(row.id, front, row.occurredAt) }
            }
        }.groupBy({ it.first }, { it.second })
        val polls = model.polls.votes.filter { (key, votes) ->
            val id = key.substringBefore('|')
            val poll = model.polls.polls[id]
            votes.isNotEmpty() && poll != null && (model.polls.closedAt(id, poll) ?: Long.MAX_VALUE) > now
        }.keys.groupingBy { it.substringAfter('|') }.eachCount()
        val reactions = model.messageReactions.values.flatten().flatMap { it.memberIds } +
            model.postReactions.values.flatten().mapNotNull { it.memberId }
        val inputs = JSONObject()
            .put("switches", JSONObject(byMember.mapValues { (_, rows) -> rows.map { it.at } }))
            .put("polls", JSONObject(polls)).put("reactions", JSONObject(reactions.groupingBy { it }.eachCount()))
            .put("notify_rules", extra.optJSONObject("notify_rules"))
            .put("archive", JSONObject(draft.archive))
            .put("lists", JSONObject(model.memberLists.associate { it.id to it.memberIds.toList() }))
            .put("sticky", JSONObject(model.speakerDefaults.filterValues { it.mode in listOf("member", "members") }
                .mapKeys { (id, _) -> "autoproxy:$id" }
                .mapValues { (_, s) -> if (s.mode == "member") listOfNotNull(s.memberId) else s.members }
                .filterValues { it.isNotEmpty() }))
            .put("handles", JSONObject(model.ownMembers.filter { it.handles.isNotEmpty() }.associate { it.id to it.handles }))
            .put("archive_swapped", draft.swapped)
        val members = memberConfig(model)
        val groups = extra.optJSONObject("groups") ?: JSONObject()
        model.groups.forEach { g ->
            groups.put(g.id, JSONObject().put("id", g.id).put("kind", if (g.isSubsystem) "subsystem" else "group")
                .put("parent", g.parentId).put("members", JSONArray(model.membership[g.id].orEmpty().filter { members.has(it) }.sorted())))
        }
        val types = model.relationshipTypes.associateBy { it.id }
        val relations = model.relationships.filter { it.toKind == "member" && it.toId != null }.map { r ->
            val symmetric = types[r.typeId]?.symmetric == true
            fun end(role: String, id: String?) = JSONObject().put("role", if (symmetric) "peer" else role)
                .put("kind", "member").put("id", id)
            JSONObject().put("id", r.id).put("type_id", r.typeId)
                .put("ends", JSONArray().put(end("from", r.fromMemberId)).put(end("to", r.toId)))
        }
        val links = model.accountPrefs.memberSubsystems.filterKeys { members.has(it) }.mapValues { (_, group) ->
            JSONArray().put(group).put("000000000000-0000-00000000")
        }
        val config = JSONObject().put("account_id", account).put("members", members)
            .put("groups", groups).put("lineage", lineage)
            .put("types", JSONObject(types.mapValues { (_, t) -> JSONObject().put("id", t.id)
                .put("is_symmetric", t.symmetric).put("directional", !t.symmetric) }))
            .put("relations", JSONArray(relations))
            .put("prefs", JSONObject().put("member_subsystem", JSONObject(links)).put("hide_private", model.accountPrefs.hidePrivate))
        val spaces = model.spaces.associateBy { it.id }
        val chats = extra.optJSONObject("chats") ?: JSONObject()
        model.channels.filter { it.isMemberDm }.forEach { c ->
            chats.put(c.id, JSONObject().put("id", c.id).put("space", spaces[c.spaceId]?.kind ?: "shared")
                .put("kind", "member_dm")
                .put("listed", if (c.invalidMembership) JSONObject.NULL else JSONArray(c.memberIds)))
        }
        val presence = model.namedFronts?.let { JSONObject(it.systemJson) } ?: JSONObject()
            .put("layers", JSONObject()).put("fronts", JSONObject().put(account, JSONObject()
                .put("id", account).put("name", "Body").put("authorship_layers", JSONObject.NULL)
                .put("notification_layers", JSONObject.NULL).put("own", JSONArray(model.current.map {
                    FrontPresence(it.subjectType, it.subjectId, it.level, it.isPrimary).toJson()
                }))))
        val request = JSONObject().put("config", config).put("at", now).put("presence", presence)
            .put("inputs", inputs).put("chats", chats).put("remap", remap)
        val holders = links.keys.associateBy { containsRowId(account, it) }
        return RemapPreview(JSONObject(remapPreview(request.toString())), byMember, history, draft.archive, holders)
    }
}

internal class RemapPreview(val result: JSONObject, private val switches: Map<String, List<CountedSwitch>>,
    val history: List<JSONObject> = emptyList(), private val ticks: Map<String, Boolean> = emptyMap(),
    val holders: Map<String, String> = emptyMap()) {
    val settled get() = result.optBoolean("settled", true) && result.rowsOf("conflicts").none { it.optString("kind") == "missing" }
    val archives = result.rowsOf("members").flatMap { it.rowsOf("archive") }
    val created = result.rowsOf("members").flatMap { it.idsOf("create") }.distinct()
    val archived = archives.filter { ticks[it.getString("member")] ?: it.getBoolean("ticked") }.map { it.getString("member") }.distinct()
    val past = result.rowsOf("past_switches")
    val groupGains = result.rowsOf("gains").filter { it.getString("what") == "group" }
        .mapTo(LinkedHashSet()) { it.getString("id") to it.getString("heir") }

    fun sameAs(other: RemapPreview, draft: RemapDraft) = result.toString() == other.result.toString() &&
        countedSwitches(draft.trash) == other.countedSwitches(draft.trash)

    // All heir sets together span exactly the member's counted interval. Retain identities
    // from the preview snapshot and check multiplicity, even for equal timestamps.
    fun countedSwitches(trash: Set<String>): List<CountedSwitch> = past.groupBy { it.getString("member") }
        .filterKeys { it in trash }.flatMap { (member, rows) ->
            val range = rows.minOf { it.getLong("first") }..rows.maxOf { it.getLong("last") }
            switches[member].orEmpty().filter { it.at in range }.also { counted ->
                require(counted.size == rows.sumOf { it.getInt("count") }) { RemapDraft.CHANGED }
            }
        }.distinctBy { it.id }.sortedWith(compareBy({ it.at }, { it.id }))
}

internal fun goneNames(projection: JSONObject, account: String): Map<String, String> =
    Model.rows(projection, "member").filter { (_, f) -> !f.isNull("deleted_at") &&
        ownMember(f.optString("created_by_account_id").takeUnless { f.isNull("created_by_account_id") || it.isEmpty() }, account)
    }.mapNotNull { (id, f) ->
        listOf("display_name", "name").firstNotNullOfOrNull { k -> f.optString(k).takeUnless { f.isNull(k) || it.isBlank() } }
            ?.let { id to it }
    }.toMap()

/** Rows deliberately absent from the ordinary active directory still matter to identity.
 * Copy just their preview fields while on the projection's dispatcher. */
internal fun remapExtras(projection: JSONObject, account: String): JSONObject {
    fun removed(table: String, extra: (JSONObject) -> JSONObject) = JSONObject(
        Model.rows(projection, table).filter { (_, f) ->
            !f.isNull("deleted_at") && (table != "member" ||
                ownMember(f.optString("created_by_account_id").takeUnless { f.isNull("created_by_account_id") || it.isEmpty() }, account))
        }.associate { (id, fields) ->
            id to extra(fields).put("id", id).put("deleted", true)
        })
    val members = removed("member") { f ->
        JSONObject().put("archived", !f.isNull("archived_at")).put("visibility", f.optJSONObject("visibility"))
            .put("is_self", f.optBoolean("is_self"))
    }
    val groups = removed("member_group") { f ->
        JSONObject().put("kind", if (f.optString("kind") == "subsystem") "subsystem" else "group")
            .put("parent", f.optString("parent_id").takeUnless { f.isNull("parent_id") })
    }
    val chats = JSONObject()
    Model.rows(projection, "channel").forEach { (id, f) ->
        if (!f.isNull("deleted_at") || !f.isNull("archived_at")) chats.put(id, JSONObject().put("id", id)
            .put("deleted", !f.isNull("deleted_at")).put("archived", !f.isNull("archived_at")))
    }
    val rules = AccountPrefs.keyed(projection.optJSONObject("rows")?.optJSONObject("pref"), account, "notify_member:")
        .mapValues { (_, value) -> when (value) {
            is JSONArray -> value.length()
            is JSONObject -> value.keys().asSequence().count { !value.isNull(it) }
            null -> 0
            else -> 0
        } }.filterValues { it > 0 }
    return JSONObject().put("members", members).put("groups", groups).put("chats", chats).put("notify_rules", JSONObject(rules))
}

/** How many remaps wait for the person, as core's heldView counts them. */
internal fun waitingRemaps(held: JSONObject?): Int = held?.optInt("waiting_remaps") ?: 0

/** The row over the remap list, followed by "· Review"; null when none waits. */
internal fun waitingRemapsLine(n: Int): String? = when {
    n <= 0 -> null
    n == 1 -> "1 remap is waiting for you"
    else -> "$n remaps are waiting for you"
}

/** What stands where the remaps would be when there are none; null when the row over them says it. A device that can't
 * know what waits never says that there is nothing. */
internal fun emptyRemaps(held: JSONObject?): String? = when {
    waitingRemaps(held) > 0 -> null
    held?.optBoolean("checking") == true -> CHECKING_HELD
    else -> "No remaps yet"
}

/** The one line for "the list may be short" (IDENTITY §8.5), wherever held changes are listed. */
internal const val CHECKING_HELD = "Checking held changes. Some may not be listed yet."

private fun JSONObject.planPart(part: String) = optJSONObject("plan")?.optJSONArray(part)?.length() ?: 0

/** Whether the server has still to make this remap's plan. It never makes a reversed one's (D-548). */
internal fun waitsForEdits(row: JSONObject): Boolean = planned(row) &&
    row.rowsOf("unpacked").isEmpty() && !row.optBoolean("reversed")

/** Whether a remap (a row of `remaps()`, or the payload of one) has anything beside its changes to make. */
internal fun planned(row: JSONObject): Boolean = row.planPart("edits") + row.planPart("trash") > 0

/** The edits the server made of a remap's plan: none before it got to them, and not those it refused or left as they were changed since. */
internal fun madeEdits(row: JSONObject): List<JSONObject> {
    val done = row.rowsOf("unpacked").filter { it.optString("part") == "edits" }
    if (done.isEmpty()) return emptyList()
    val not = done.flatMap { it.rowsOf("outcomes") }.flatMapTo(HashSet()) { o ->
        o.optJSONArray("indexes")?.let { a -> List(a.length()) { a.getInt(it) } }.orEmpty()
    }
    return row.optJSONObject("plan")?.rowsOf("edits").orEmpty().filterIndexed { i, _ -> i !in not }
}
