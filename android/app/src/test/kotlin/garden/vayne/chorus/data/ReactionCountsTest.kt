package garden.vayne.chorus.data

import garden.vayne.chorus.data.LineageFixture.BEFORE
import garden.vayne.chorus.data.LineageFixture.ME
import garden.vayne.chorus.data.LineageFixture.NOW
import garden.vayne.chorus.data.LineageFixture.ember
import garden.vayne.chorus.data.LineageFixture.kai
import garden.vayne.chorus.data.LineageFixture.moss
import garden.vayne.chorus.data.LineageFixture.wren
import garden.vayne.chorus.data.PostReactions.HEART
import garden.vayne.chorus.data.ReactionCounts.Companion.confirmed
import garden.vayne.chorus.data.ReactionCounts.Companion.countOf
import garden.vayne.chorus.data.ReactionCounts.Companion.countsOf
import garden.vayne.chorus.data.ReactionCounts.Companion.recordedIn
import garden.vayne.chorus.data.ReactionCounts.Companion.tap
import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.chorus_ffi.countGroups
import uniffi.chorus_ffi.project

/** fixtures/reaction_counts.json (D-564, IDENTITY §4.9) through the real core and Android's own
 * reading of it: core's tests and the web's reaction-count.test.ts run the same cases. */
class ReactionCountsTest {
    private val fixture = JSONObject(File(requireNotNull(System.getProperty("chorus.fixtures")), "reaction_counts.json").readText())
    private fun list(a: JSONArray) = List(a.length()) { a.getString(it) }
    private fun rows(a: JSONArray) = List(a.length()) { a.getJSONObject(it) }

    @Test fun theSharedCases() {
        val names = listOf("names", "friends").flatMap { k -> fixture.getJSONObject(k).let { o -> o.keys().asSequence().map { it to o.getString(it) } } }.toMap()
        fun nameOf(id: String) = names[id] ?: "Someone"
        val cases = rows(fixture.getJSONArray("cases"))
        assertTrue(cases.size >= 20)
        for (c in cases) {
            val case = c.getString("name")
            val p = JSONObject(project(JSONArray(rows(fixture.getJSONArray("before")) + rows(c.getJSONArray("ops"))).toString()))
            val counting = Model.parse(p, fixture.getString("account"), now = c.getLong("at")).reactionCounts
            fun chips(target: String) = counting.chips(target,
                c.optJSONObject("server")?.optJSONArray(target)?.let { PostReactions.fromServer(JSONObject().put("reactions", it)) }.orEmpty())
            val expect = c.getJSONObject("expect")
            for (target in expect.keys()) {
                val want = expect.getJSONObject(target).let { e -> e.keys().asSequence().associateWith { emoji ->
                    rows(e.getJSONArray(emoji)).map { g -> g.getJSONArray("members").let { m -> (0 until m.length()).filter { !m.isNull(it) }.map(m::getString) } to g.getString("label") } } }
                assertEquals(case, want, chips(target).associate { (emoji, counts) -> emoji to counts.map { it.ids to ReactionCounts.name(it, ::nameOf) } })
            }
            c.optJSONObject("order")?.let { o -> for (target in o.keys()) assertEquals(case, list(o.getJSONArray(target)), chips(target).map { it.emoji }) }
            for (t in rows(c.getJSONArray("taps"))) {
                val counts = countsOf(chips(t.getString("target")), t.getString("emoji"))
                val speaker = t.getString("speaker")
                val change = ManyMembers.Change(list(t.getJSONArray("add")), list(t.getJSONArray("remove")))
                assertEquals("$case: a tap by ${nameOf(speaker)}", change, tap(counts, speaker))
                assertEquals(case, change.remove.isNotEmpty(), countOf(counts, speaker) != null)
            }
        }
    }

    private fun model(c: JSONObject) = Model.parse(JSONObject(project(JSONArray(rows(fixture.getJSONArray("before")) + rows(c.getJSONArray("ops"))).toString())),
        fixture.getString("account"), now = c.getLong("at"))
    /** Every case of the fixture's list [key]; all that fail are told at once. */
    private fun each(key: String, check: (JSONObject) -> Unit) {
        val cases = rows(fixture.getJSONArray(key))
        assertTrue(cases.isNotEmpty())
        val failed = cases.mapNotNull { c -> try { check(c); null } catch (e: AssertionError) { "${c.getString("name")}: ${e.message}" } }
        assertEquals("", failed.joinToString("\n"))
    }

    @Test fun whoMayBePickedForAPostAndWhoATapActsAs() = each("people") { c ->
        val m = model(c)
        assertEquals(list(c.getJSONArray("writers")).sorted(), PostReactions.writers(m, fixture.getString("account")).map { it.id }.sorted())
        assertEquals(c.getString("speaker"), PostReactions.speaker(m, fixture.getString("account"))?.id)
    }

    @Test fun whatMayBeAddedOrTakenBack() = each("writes") { c ->
        val m = model(c)
        val account = fixture.getString("account")
        val change = ManyMembers.Change(list(c.getJSONArray("add")), list(c.getJSONArray("remove")))
        val ops = if (c.isNull("channel")) PostReactions.opsNow(m, account, c.getString("target"), c.getString("emoji"), change)
            else ChatExclusions.reactionOpsNow(m, account, c.getString("target"), c.getString("channel"), c.getString("emoji"), change.add, change.remove, now = c.getLong("at"))
        assertEquals(if (c.getBoolean("allowed")) change.add + change.remove else null, ops?.map { it.payload.getString("member_id") })
    }

    @Test fun theSheetSavesWhatWasChangedInIt() = each("sheets") { c ->
        val order = list(c.getJSONArray("order"))
        var had = emptySet<String>()
        var touched = emptyMap<String, Boolean>()
        for (s in rows(c.getJSONArray("steps"))) when {
            s.has("had") -> had = list(s.getJSONArray("had")).toSet()
            s.has("tap") -> s.getString("tap").let { touched = ManyMembers.touch(touched, had, listOf(it), if (ManyMembers.ticked(touched, had, it)) emptySet() else setOf(it)) }
            else -> touched = ManyMembers.touch(touched, had, order, list(s.getJSONArray("only")).toSet())
        }
        assertEquals(ManyMembers.Change(list(c.getJSONArray("add")), list(c.getJSONArray("remove"))), ManyMembers.change(order, had, touched))
    }

    @Test fun whoTheServerListsForEachPostOfAThread() = each("threads") { c ->
        val detail = c.optJSONObject("detail")?.let(PostThreads::parseDetail)
        val activity = c.optJSONObject("activity")?.let { JournalActivityApi.parse(JSONObject().put("reactions", it)) }
        val expect = c.getJSONObject("expect")
        for (id in expect.keys()) assertEquals(id, expect.optJSONArray(id)?.let(::list), PostThreads.served(detail, activity, id)?.map { it.memberId })
    }

    private val both = LineageFixture.Remap(LineageFixture.Change(listOf(wren), listOf(ember), "replaced"), LineageFixture.Change(listOf(kai), listOf(ember), "replaced"))
    private val post = LineageFixture.recordId(0)
    private fun heart(at: Long, who: String, on: Boolean = true, post: String = this.post, emoji: String = HEART) =
        LineageFixture.Op(at, if (on) "post.react" else "post.unreact", post, PostReactions.payload(post, who, emoji))
    private fun hearts(posts: Int) = (0 until posts).flatMap { n -> listOf(wren, kai).map { heart(BEFORE + n, it, post = LineageFixture.recordId(n)) } }
    private fun counts(remaps: List<LineageFixture.Remap>, more: List<LineageFixture.Op>) = Model.parse(LineageFixture.projected(remaps, more), ME, now = NOW).reactionCounts

    @Test fun aLongListAsksCoreOnceAndTheNextModelNotAgain() {
        val p = LineageFixture.projected(listOf(both), hearts(300))
        val asked = ArrayList<Int>()
        val l = Lineage.of(p, ME, NOW, null, count = { rows, chips, at -> asked += JSONArray(chips).length(); countGroups(rows, chips, at) })
        repeat(3) {
            val one = countsOf(ReactionCounts.of(p, l, ME).chips(LineageFixture.recordId(299)), HEART).single()
            assertEquals(listOf(wren, kai) to listOf(ember), one.ids to one.heirs)
        }
        assertEquals(listOf(1), asked)
    }

    @Test fun anAccountWithoutARemapShowsWhatWasRecorded() {
        for (remaps in listOf(emptyList(), listOf(LineageFixture.Remap(*both.changes, reversed = true))))
            assertEquals(listOf(Chip(HEART, listOf(Counted(listOf(wren), taps = listOf(wren)), Counted(listOf(kai), taps = listOf(kai))))),
                counts(remaps, hearts(1)).chips(post))
        assertEquals(emptyList<Chip>(), ReactionCounts.NONE.chips(post))
    }

    /** M3: the number beside a heart is the hearts, whatever else is there. */
    @Test fun otherEmojiAreNotHearts() {
        val chips = counts(listOf(both), hearts(1) + heart(BEFORE, moss, emoji = "🎉")).chips(post, listOf(PostReaction("🎉", "june", "June")))
        assertEquals(mapOf(HEART to 1, "🎉" to 2), chips.associate { it.emoji to it.counts.size })
        val src = File(requireNotNull(System.getProperty("chorus.manifest"))).parentFile!!.resolve("kotlin/garden/vayne/chorus/ui")
        assertTrue(Regex("""val hearts = \S*countsOf\(model\.reactionCounts\.chips\(post\.id\), \S*HEART\)\.size""").containsMatchIn(src.resolve("PostStage.kt").readText()))
        val thread = src.resolve("Journal.kt").readText()
        assertTrue("the numbers above the actions and the actions read one list",
            thread.contains("ReactionCounts.countsOf(chips, PostReactions.HEART).size") && thread.contains("foreign = rootPost == null, chips = chips)"))
        assertTrue("the post, and our own cards above and below it, use the lists of the thread",
            thread.contains("postChips(postId, model, chorus, remote, foreign") && Regex("JournalPostCard\\(own,[^)]*(\\{[^}]*\\}[^)]*)*thread = remote").findAll(thread).count() == 2)
    }

    @Test fun aMessagesEmojiStayWhereTheyAre() {
        fun on(emoji: String, vararg who: String) = who.map { LineageFixture.Op(BEFORE, "reaction.add", post, ChatReactions.payload(post, emoji, it), "space:${LineageFixture.recordId(1)}") }
        val ops = on("👍", moss, ember) + on("❤️", wren, kai, moss) + on("😂", moss)
        assertEquals(listOf("❤️" to 3, "👍" to 2, "😂" to 1), counts(emptyList(), ops).chips(post).map { it.emoji to it.counts.size })
        // two of the three are one now
        assertEquals(listOf("❤️" to 2, "👍" to 2, "😂" to 1), counts(listOf(both), ops).chips(post).map { it.emoji to it.counts.size })
        assertEquals(listOf(kai, wren, moss, moss, ember, moss).sorted(), counts(listOf(both), ops).recorded.sorted())
    }

    @Test fun onlyWellFormedReactionsCountAndAPresentOneIsNotATakenBackOne() {
        fun key(type: String, target: String, who: String) = "p|" + PostReactions.payload(target, who).put("target_type", type)
        val set = JSONObject().put(key("post", "p", "m"), true).put(key("post", "p", "n"), false).put(key("post", "elsewhere", "o"), true)
            .put(key("poll", "p", "q"), true).put("p|not-json", true).put("no-bar", true)
        val c = ReactionCounts.of(JSONObject().put("sets", JSONObject().put("reaction", set)), null, ME)
        assertEquals(listOf(listOf("m")), c.chips("p").flatMap { it.counts }.map { it.ids })
        // H3: what was taken back here stays so, whatever the server still lists
        assertEquals(listOf("m", "o"), recordedIn(countsOf(c.chips("p", listOf("m", "n", "o", "o").map { PostReaction(HEART, it, it) }), HEART)))
    }

    /** L1: a question answered after the post changed never takes a heart away. */
    @Test fun aYesOnlyAdds() {
        val none = ManyMembers.Change(emptyList(), emptyList())
        val now = countsOf(counts(listOf(both), hearts(1)).chips(post), HEART)
        val asked = tap(emptyList(), ember)
        assertEquals(ManyMembers.Change(listOf(ember), emptyList()), asked)
        assertEquals(asked, confirmed(asked, tap = true, emptyList()))
        assertEquals(none, confirmed(asked, tap = true, now))
        assertEquals(ManyMembers.Change(listOf(moss), listOf(kai)),
            confirmed(ManyMembers.Change(listOf(wren, moss), listOf(kai, ember)), tap = false, now))
    }
}
