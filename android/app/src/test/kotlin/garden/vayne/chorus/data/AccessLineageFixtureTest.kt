package garden.vayne.chorus.data

import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Test

/** Conformance against `fixtures/identity/access/lineage.json` and `maintainer.json` on Android. */
class AccessLineageFixtureTest {
    private fun read(file: String) = JSONObject(File(System.getProperty("chorus.fixtures"), "identity/access/$file.json").readText())
    private val raw = read("lineage")

    private fun row(fields: JSONObject) = JSONObject().put("exists", true).put("fields", fields)

    private fun buildProjection(c: JSONObject): JSONObject {
        val cfg = c.getJSONObject("config")
        val acct = cfg.getString("account_id")
        val members = JSONObject()
        val cfgMembers = cfg.getJSONObject("members")
        for (id in cfgMembers.keys()) {
            val m = cfgMembers.getJSONObject(id)
            members.put(id, row(JSONObject().put("id", id).put("account_id", acct)
                .put("name", m.optString("name", id)).put("color", "#C0694E").put("sigils", JSONArray())
                .apply {
                    if (m.optBoolean("archived")) put("archived_at", 1L)
                    if (m.optBoolean("deleted")) put("deleted_at", 1L)
                }))
        }
        val groups = JSONObject()
        val groupMembership = JSONObject()
        cfg.optJSONObject("groups")?.let { cfgGroups ->
            for (gid in cfgGroups.keys()) {
                val g = cfgGroups.getJSONObject(gid)
                groups.put(gid, row(JSONObject().put("id", gid).put("account_id", acct)
                    .put("name", gid).put("kind", g.getString("kind"))))
                val ms = g.getJSONArray("members")
                for (i in 0 until ms.length()) {
                    val mid = ms.getString(i)
                    groupMembership.put("$gid|${JSONObject().put("member_id", mid)}", true)
                }
            }
        }
        val prefs = JSONObject()
        cfg.optJSONObject("prefs")?.let { p ->
            p.optJSONObject("member_subsystem")?.let { subs ->
                for (mid in subs.keys()) {
                    val gid = subs.getJSONArray(mid).getString(0)
                    prefs.put("$acct||member_subsystem:$mid", row(JSONObject()
                        .put("account_id", acct).put("key", "member_subsystem:$mid").put("value", gid)))
                }
            }
            p.optJSONObject("chat_exclude")?.let { chats ->
                for (chat in chats.keys()) prefs.put("$acct||chat_exclude:$chat", row(JSONObject()
                    .put("account_id", acct).put("key", "chat_exclude:$chat").put("value", chats.getJSONArray(chat))))
            }
            if (p.has("hide_private")) {
                prefs.put("$acct||${ChatOrganize.HIDE_PRIVATE}", row(JSONObject()
                    .put("account_id", acct).put("key", ChatOrganize.HIDE_PRIVATE).put("value", p.getBoolean("hide_private"))))
            }
        }
        val remap = JSONObject()
        val remapEntry = JSONObject()
        val remapMember = JSONObject()
        val remaps = cfg.getJSONObject("lineage").getJSONArray("remaps")
        for (ri in 0 until remaps.length()) {
            val r = remaps.getJSONObject(ri)
            val rid = r.getString("id")
            val hlc = r.optString("hlc").ifEmpty { "${(ri + 1).toString(16).padStart(12, '0')}-0000-00000001" }
            remap.put(rid, row(JSONObject().put("id", rid).put("account_id", acct)
                .put("effective_at", r.getLong("effective_at"))
                .put("until_at", if (r.has("until_at") && !r.isNull("until_at")) r.getLong("until_at") else JSONObject.NULL)
                .put("scope", r.optString("scope", "partial"))
                .put("root_id", r.opt("root") ?: JSONObject.NULL)
                .put("maintainer_id", r.opt("maintainer") ?: JSONObject.NULL)
                // core refuses a remap row without it
                .put("companion_ids", JSONArray())
                .put("reversed_at", if (r.optBoolean("reversed")) 1L else JSONObject.NULL)
                .put("hlc", hlc)))
            val entries = r.getJSONArray("entries")
            for (ei in 0 until entries.length()) {
                val e = entries.getJSONObject(ei)
                val eid = e.getString("id")
                remapEntry.put("$rid|$eid", row(JSONObject().put("remap_id", rid).put("entry_id", eid)
                    .put("position", ei).put("mode", e.getString("mode"))
                    .put("past", e.optString("past", "keep"))
                    .put("counts", e.optString("counts", "merged"))
                    .put("handles", e.optString("handles", "keep"))))
                val from = e.getJSONArray("from")
                for (fi in 0 until from.length()) {
                    remapMember.put("$rid|$eid|from|$fi", row(JSONObject().put("remap_id", rid).put("entry_id", eid)
                        .put("side", "from").put("member_id", from.getString(fi)).put("position", fi)))
                }
                val to = e.getJSONArray("to")
                for (ti in 0 until to.length()) {
                    remapMember.put("$rid|$eid|to|$ti", row(JSONObject().put("remap_id", rid).put("entry_id", eid)
                        .put("side", "to").put("member_id", to.getString(ti)).put("position", ti)))
                }
            }
        }
        val spaces = JSONObject()
        val channels = JSONObject()
        val chats = c.getJSONObject("chats")
        for (cid in chats.keys()) {
            val ch = chats.getJSONObject(cid)
            val sid = ch.getString("space")
            if (!spaces.has(sid)) {
                spaces.put(sid, row(JSONObject().put("id", sid).put("kind", sid).put("name", sid).put("created_by_account_id", acct)))
            }
            channels.put(cid, row(JSONObject().put("id", cid).put("space_id", sid)
                .put("kind", ch.getString("kind")).put("name", cid).put("member_ids", ch.getJSONArray("listed"))))
        }
        val current = JSONArray()
        val ownFront = c.getJSONObject("presence").getJSONObject("fronts").optJSONObject(acct)?.optJSONArray("own")
        if (ownFront != null) {
            for (i in 0 until ownFront.length()) {
                val f = ownFront.getJSONObject(i)
                current.put(JSONObject().put("subject_type", f.getString("subject_type"))
                    .put("subject_id", f.getString("subject_id"))
                    .put("level", f.getString("layer_id"))
                    .put("is_primary", f.optBoolean("is_primary")))
            }
        }
        return JSONObject()
            .put("fronts", JSONObject().put(acct, JSONObject().put("current", current)))
            .put("sets", JSONObject().put("group_membership", groupMembership))
            .put("rows", JSONObject()
                .put("member", members).put("member_group", groups).put("pref", prefs)
                .put("space", spaces).put("channel", channels)
                .put("remap", remap).put("remap_entry", remapEntry).put("remap_member", remapMember))
    }

    private fun strings(a: JSONArray) = List(a.length()) { a.getString(it) }

    @Test fun everyFixtureCaseMatchesCore() {
        val cases = raw.getJSONArray("cases")
        for (i in 0 until cases.length()) {
            val c = cases.getJSONObject(i)
            val name = c.getString("name")
            val acct = c.getJSONObject("config").getString("account_id")
            val model = Model.parse(buildProjection(c), acct, now = c.getLong("at"))
            val chats = c.getJSONObject("chats")
            val queries = c.getJSONObject("expect").getJSONArray("queries")
            val byChannel = model.channels.associateBy { it.id }
            fun writableSenders(cid: String): Pair<Boolean, Set<String>> {
                val channel = byChannel.getValue(cid)
                val closed = ChatManage.closedUi(channel, model, model.knownMemberIds) != null
                if (closed) return true to emptySet()
                val sides = ChatManage.inheritedSides(channel, model, model.knownMemberIds)
                val writable = ChatCompose.members(model, acct)
                    .filter { sides?.mine.isNullOrEmpty() || it.id in sides!!.mine }
                    .mapTo(LinkedHashSet()) { it.id }
                return false to writable
            }
            for (qi in 0 until queries.length()) {
                val q = queries.getJSONObject(qi)
                when (q.getString("call")) {
                    "chat" -> {
                        val cid = q.getString("channel")
                        val ch = chats.getJSONObject(cid)
                        val exp = q.getJSONObject("expect")
                        val reader = if (q.has("reader") && !q.isNull("reader")) q.getString("reader") else null
                        val shown = ChatOrganize.shown(model, reader)
                        assertEquals("$name / $cid visible", exp.getBoolean("visible"), shown(cid))
                        assertEquals("$name / $cid kept", strings(exp.getJSONArray("kept")).toSet(),
                            Subsystems.including(model, strings(ch.getJSONArray("listed"))).toSet())
                        val (closed, senders) = writableSenders(cid)
                        assertEquals("$name / $cid closed_for_us", exp.getBoolean("closed_for_us"), closed)
                        if (ch.getString("space") == "dm" || closed) {
                            assertEquals("$name / $cid speakers", strings(exp.getJSONArray("speakers")).toSet(), senders)
                        }
                        val chipSpeakers = ChatSpeaker.speakers(model, cid, senders)
                        for (s in chipSpeakers) assertEquals(true, s in senders)
                        if (closed) assertEquals(emptyList<String>(), chipSpeakers)
                    }
                    "may_speak" -> {
                        val cid = q.getString("channel")
                        // Deferred step 1 scope: chat_exclude (`shared_ex`) is server-side until I3g/step 2.
                        if (cid == "shared_ex") continue
                        val (_, senders) = writableSenders(cid)
                        assertEquals("$name / $cid may_speak(${q.getString("member")})",
                            q.getBoolean("expect"), q.getString("member") in senders)
                    }
                    "audience" -> {
                        val listed = strings(q.getJSONArray("listed"))
                        val expectedOnly = strings(q.getJSONObject("expect").getJSONArray("only"))
                        val got = listed.flatMap { model.lineage!!.current(it) }.distinct()
                        assertEquals("$name / audience", expectedOnly, got)
                        val msg = ChatMessage("m", "open", emptyList(), "hi", 1L, null, "members", listed.toSet(), acct, null, emptyList())
                        for (id in model.knownMemberIds) {
                            assertEquals("$name / audience visible($id)", id in expectedOnly,
                                memberVisible(msg, "internal", emptyList(), id, model.lineage, model.knownMemberIds))
                        }
                    }
                }
            }
        }
    }

    /** §4.5 (I3m): what the app itself asks, with nothing of the maintainer worked out here. */
    @Test fun everyMaintainerCaseMatchesCore() {
        val cases = read("maintainer").rowsOf("cases")
        assertEquals(5, cases.size)
        for (c in cases) {
            val acct = c.getJSONObject("config").getString("account_id")
            val everyone = c.getJSONObject("config").getJSONObject("members").keys().asSequence().toList()
            val now = c.getLong("at")
            val model = Model.parse(buildProjection(c), acct, now = now)
            assertEquals(c.getString("name"), true, model.acting)
            val byChannel = model.channels.associateBy { it.id }
            val guard = deviceChatGuard(model, acct, now = now)
            for (q in c.getJSONObject("expect").rowsOf("queries")) {
                if (q.getString("call") == "audience") {
                    assertEquals(q.getJSONObject("expect").idsOf("only"), model.lineage!!.currentIds(q.idsOf("listed")))
                    continue
                }
                val channel = byChannel.getValue(q.getString("channel"))
                val name = "${c.getString("name")} / ${channel.id}"
                if (q.getString("call") == "may_speak") {
                    assertEquals("$name may_speak", q.getBoolean("expect"), guard.canSpeak(channel, q.getString("member")))
                    continue
                }
                val exp = q.getJSONObject("expect")
                val visible = exp.getBoolean("visible")
                assertEquals("$name visible", visible, ChatOrganize.shown(model)(channel.id))
                if (visible) assertEquals("$name kept", exp.idsOf("kept"), guard.readers(channel, everyone))
                val speakers = deviceIdentity(model, acct)!!.privateSpeakers(channel.id)
                assertEquals("$name speakers", exp.idsOf("speakers"), speakers)
                if (channel.spaceId == "dm") assertEquals("$name who may send", if (visible) speakers else emptyList<String>(),
                    everyone.filter { ChatManage.canSendNow(model, channel.id, acct, listOf(it), now = now).ok })
                val state = ChatManage.privateChatState(channel, model, model.knownMemberIds, now = now)
                val closed = exp.getBoolean("closed_for_us")
                assertEquals("$name closed_for_us", closed, state.closed != null)
                assertEquals("$name closed notice", closed, ChatManage.closedUi(channel, model, model.knownMemberIds) != null)
                val stands = exp.rowsOf("why").any { it.has("maintainer") }
                assertEquals("$name kept open", if (stands) exp.idsOf("kept") to channel.memberIds else null,
                    state.keptOpen?.let { it.by to it.ended.memberIds })
                assertEquals("$name members", exp.idsOf("kept"), state.members)
            }
        }
    }
}
