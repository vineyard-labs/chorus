package garden.vayne.chorus.data

import garden.vayne.chorus.data.LineageFixture.BEFORE
import garden.vayne.chorus.data.LineageFixture.DAY
import garden.vayne.chorus.data.LineageFixture.DEC1
import garden.vayne.chorus.data.LineageFixture.ME
import garden.vayne.chorus.data.LineageFixture.NOW
import garden.vayne.chorus.data.LineageFixture.Op
import garden.vayne.chorus.data.LineageFixture.ember
import garden.vayne.chorus.data.LineageFixture.kai
import garden.vayne.chorus.data.LineageFixture.moss
import garden.vayne.chorus.data.LineageFixture.wren
import garden.vayne.chorus.data.PostReactions.HEART
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.chorus_ffi.CoreReplica

/** What a tap on a merged count writes (D-564; web: reaction-count.test.ts "one tap on a merged count"). */
class ReactionWritesTest {
    private val both = LineageFixture.Remap(LineageFixture.Change(listOf(wren), listOf(ember), "replaced"), LineageFixture.Change(listOf(kai), listOf(ember), "replaced"))
    private val spaceId = LineageFixture.recordId(0x100)
    private val chat = LineageFixture.recordId(0x101)
    private val message = LineageFixture.recordId(0x102)
    private val post = LineageFixture.recordId(0x103)
    private val space = "space:$spaceId"
    private val ours = ManyMembers.Change(emptyList(), listOf(wren, kai))

    private fun conversation(kind: String = "internal", over: JSONObject = JSONObject()): List<Op> = listOf(
        Op(DEC1 - 20 * DAY, "space.create", spaceId, JSONObject().put("kind", kind).put("name", "Home"), space),
        Op(DEC1 - 20 * DAY, "channel.create", chat, over.put("space_id", spaceId).put("kind", "channel").put("name", "general"), space),
        Op(BEFORE, "message.send", message, JSONObject().put("channel_id", chat).put("authors", JSONArray(listOf(wren))).put("text", "m").put("entities", JSONArray()), space),
    ) + listOf(wren, kai).map { Op(BEFORE, "reaction.add", message, ChatReactions.payload(message, HEART, it), space) }
    private val hearted = listOf(wren, kai).map { Op(BEFORE, "post.react", post, PostReactions.payload(post, it)) }
    private fun here(member: String) = Op(NOW - 9, "front.switch", ME, JSONObject().put("entries", JSONArray().put(JSONObject()
        .put("subject_type", "member").put("subject_id", member).put("level", "front"))))
    private fun model(ops: List<Op>, resolver: Boolean = false): Model {
        val p = LineageFixture.projected(listOf(both), ops)
        if (resolver) for (table in listOf("relationship", "relationship_type")) p.getJSONObject("rows").apply { if (!has(table)) put(table, JSONObject()) }
        return Model.parse(p, ME, now = NOW)
    }
    private fun ops(m: Model, change: ManyMembers.Change) =
        ChatExclusions.reactionOpsNow(m, ME, message, chat, HEART, change.add, change.remove, now = NOW)
    private fun rows(a: JSONArray) = List(a.length()) { a.getJSONObject(it) }

    @Test fun oneTapIsOneUnitThatSurvivesClosingTheAppAndIsSentTogether() {
        for ((target, more, scope) in listOf(Triple(message, conversation(), space), Triple(post, hearted, "account:$ME"))) {
            val m = model(more)
            val change = ReactionCounts.tap(ReactionCounts.countsOf(m.reactionCounts.chips(target), HEART), ember)
            assertEquals(ours, change)
            val made = checkNotNull(if (target == post) PostReactions.opsNow(m, ME, post, HEART, change) else ops(m, change))
            assertEquals(listOf(scope, scope), made.map { it.scope })
            CoreReplica.restore("d1", 1u, "", LineageFixture.ops(listOf(both), more), "").use { r ->
                r.takeRecordChanges()
                var n = 0x700
                r.createUnit(JSONArray(made.map { it.json(LineageFixture.recordId(n++)) }).toString(), """{"now":$NOW,"tz_offset_min":0}""")
                val saved = JSONObject(r.takeRecordChanges())
                val kept = rows(saved.getJSONArray("ops")).map { JSONObject(it.getString("json")) }.filter { it.has("unit") }
                val ids = kept.map { it.getString("id") }
                assertEquals(2, ids.size)
                for (o in kept) assertEquals(ids, o.getJSONArray("unit").let { u -> List(u.length()) { u.getString(it) } })
                // closed before anything was sent, opened again and connected
                CoreReplica.restoreRecords("d1", 1u, saved.optString("meta_json"), saved.getJSONArray("ops").toString(), saved.optString("hlc_last")).use { again ->
                    again.connect(ReplicaKit.CLOCK, "s")
                    val welcome = JSONObject(ReplicaKit.welcome("e1", false, listOf("account:$ME", space))).put("account_id", ME)
                    val batches = ReplicaKit.strings(again.onFrameRecords(welcome.toString(), 5_000)).map(::JSONObject)
                        .filter { it.getString("t") == "push" }.map { f -> rows(f.getJSONArray("ops")).map { it.getString("id") } }
                    assertTrue(batches.toString(), batches.any { it.containsAll(ids) })
                }
            }
        }
    }

    @Test fun takingBackIsJudgedAsRecordedAndAddingByWhoMaySpeak() {
        val kept = conversation("dm", JSONObject().put("member_ids", JSONArray(listOf(wren, kai))))
        for (resolver in listOf(false, true)) {
            val m = model(kept + here(ember), resolver)
            assertEquals("$resolver", listOf(wren, kai), ops(m, ours)?.map { it.payload.getString("member_id") })
            assertNotNull("$resolver", ops(m, ManyMembers.Change(listOf(ember), emptyList())))
            assertNull("one who may not refuses all", ops(m, ManyMembers.Change(emptyList(), listOf(wren, LineageFixture.recordId(9)))))
        }
        val acting = model(kept + here(ember), resolver = true)
        assertTrue(acting.acting)
        assertNull(ops(acting, ManyMembers.Change(listOf(wren), emptyList())))
        assertNull(ops(acting, ManyMembers.Change(emptyList(), listOf(wren, moss))))
        // an heir who is kept out of a chat stays out, whoever is here
        val out = Op(NOW - 3, "pref.set", LineageFixture.recordId(0x7ff), JSONObject().put("device", "").put("key", ChatExclusions.KEY + chat).put("value", JSONArray(listOf(ember))))
        for (resolver in listOf(false, true)) {
            val m = model(conversation("dm") + here(moss) + out, resolver)
            assertNull("$resolver", ops(m, ours))
            assertNotNull("$resolver", ops(m, ManyMembers.Change(listOf(moss), emptyList())))
        }
    }

    @Test fun anArchivedChatTakesNoReactions() {
        val archived = Op(NOW - 2, "channel.archive", chat, JSONObject(), space)
        assertNotNull(ops(model(conversation() + here(ember)), ours))
        val m = model(conversation() + here(ember) + archived)
        assertNull(ops(m, ours))
        assertNull(ops(m, ManyMembers.Change(listOf(ember), emptyList())))
    }

    @Test fun whatSomebodyArchivedLeftMayGoButNothingOfAMemberInTrash() {
        fun on(m: Model, change: ManyMembers.Change) = PostReactions.opsNow(m, ME, post, HEART, change)
        val archived = model(hearted + listOf(wren, kai).map { Op(NOW - 2, "member.archive", it, JSONObject()) })
        assertEquals(listOf("post.unreact", "post.unreact"), on(archived, ours)?.map { it.kind })
        assertNull(on(archived, ManyMembers.Change(listOf(wren), emptyList())))
        assertNull(on(archived, ManyMembers.Change(emptyList(), listOf(wren, "someone else"))))
        assertNull(on(model(hearted + Op(NOW - 2, "member.delete", kai, JSONObject())), ours))
        assertEquals("Nothing changed: not everyone in this reaction may react here now.", ReactionRefused().message)
    }
}
