package garden.vayne.chorus.data

import garden.vayne.chorus.data.LineageFixture.BEFORE
import garden.vayne.chorus.data.LineageFixture.DEC1
import garden.vayne.chorus.data.LineageFixture.HOUR
import garden.vayne.chorus.data.LineageFixture.ME
import garden.vayne.chorus.data.LineageFixture.NOW
import garden.vayne.chorus.data.LineageFixture.Op
import garden.vayne.chorus.data.LineageFixture.Remap
import garden.vayne.chorus.data.LineageFixture.ember
import garden.vayne.chorus.data.LineageFixture.model
import garden.vayne.chorus.data.LineageFixture.moss
import garden.vayne.chorus.data.LineageFixture.recordId
import garden.vayne.chorus.data.LineageFixture.remap
import garden.vayne.chorus.data.LineageFixture.wren
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** What the screens read once a member was remapped (slice I3e; web: ui/Lineage.test.ts). */
class LineageScreensTest {
    /** Wren fronts from five hours ago, then Moss for an hour, then Wren again. */
    private fun fronting(vararg remaps: Remap): Model {
        fun switch(n: Int, at: Long, id: String) = Op(at, "front.switch", recordId(n), JSONObject().put("entries", JSONArray().put(
            JSONObject().put("subject_type", "member").put("subject_id", id).put("level", "front").put("is_primary", true))))
        return model(*remaps, more = listOf(switch(1, NOW - 5 * HOUR, wren), switch(2, NOW - 2 * HOUR, moss), switch(3, NOW - HOUR, wren)))
    }
    private fun seconds(m: Model) = InsightsData.snapshot(m, 7, NOW).daily.groupBy { m.memberName(it.memberId) }.mapValues { (_, v) -> v.sumOf { it.seconds } / 3600 }

    @Test fun insightsCountTimeForWhoeverItReadsAs() {
        fun time(past: String) = seconds(fronting(remap("recreated", wren, ember, past = past, at = NOW - 3 * HOUR)))
        assertEquals(mapOf("Ember" to 4L, "Moss" to 1L), time("heirs"))
        assertEquals(mapOf("Wren" to 2L, "Ember" to 2L, "Moss" to 1L), time("keep"))
        assertEquals(mapOf("Wren" to 4L, "Moss" to 1L), seconds(fronting()))
        // time that reads as both is nobody's time together
        val both = InsightsData.snapshot(fronting(remap("recreated", wren, ember, past = "both", at = NOW - 3 * HOUR)), 7, NOW)
        assertEquals(0L, both.together)
        assertEquals(emptyList<FrontPair>(), both.pairs)
    }

    @Test fun aProfilesFrontTimeIsWhatReadsAsTheirs() {
        val m = fronting(remap("recreated", wren, ember, past = "keep", at = NOW - 3 * HOUR))
        assertEquals(2.0, ProfileMetrics.compute(m, ember, NOW).weekHours, .01)
        assertEquals(2.0, ProfileMetrics.compute(m, wren, NOW).weekHours, .01)
    }

    @Test fun aSwitchShowsEachPersonOnce() {
        val m = model(remap("replaced", wren, ember))
        val both = listOf(Entry("member", wren, "front", true), Entry("member", ember, "front", false), Entry("group", wren, "front", false))
        assertEquals(listOf("member" to ember, "group" to wren), m.readFront(both, BEFORE).map { it.subjectType to it.subjectId })
        assertEquals(both, model().readFront(both, BEFORE))
    }

    private fun message(id: String, author: String, at: Long, account: String? = ME) =
        ChatMessage(id, "c", listOf(author), "hello", at, null, "normal", emptySet(), account, null, emptyList())

    @Test fun aMessageReadsAsItsHeirAndAnotherAccountsStaysAsItCame() {
        val m = model(remap("recreated", wren, ember))
        val mine = message("a", wren, BEFORE)
        assertEquals("Ember", m.authorText(mine, m::memberName))
        assertEquals(listOf(ember), m.asRead(mine).authors)
        assertEquals(listOf(ember), m.asRead(listOf(mine)).single().authors)
        assertEquals("Ember", ChatLibrary.who(mine, m))
        val theirs = message("b", wren, BEFORE, "someone-else")
        assertNull(m.byline(theirs))
        assertEquals("Wren", ChatLibrary.who(theirs, m))
        // what their message carries stays as it came too, mentions included
        val item = ForwardItem("x", "hi", null, listOf(wren), BEFORE)
        assertEquals(listOf(ember), m.byline(mine, item)?.ids)
        assertNull(m.byline(theirs, item))
        assertEquals("Reads as Ember", m.mentionReads(ME, BEFORE)!!(wren))
        assertNull(m.mentionReads("someone-else", BEFORE))
        assertNull(model().mentionReads(ME, BEFORE))
    }

    @Test fun aNewGroupStartsWhereTheNoteChanges() {
        val m = model(remap("recreated", wren, ember))
        val before = message("a", wren, DEC1 - 60_000); val after = message("b", wren, DEC1 + 60_000)
        assertTrue(ChatPresentation.grouped(before, after))
        assertFalse(ChatPresentation.grouped(before, after, lineage = m.lineage)) // the second came from a device the remap had not reached
        assertTrue(ChatPresentation.grouped(message("c", wren, DEC1 - 120_000), before, lineage = m.lineage))
    }

    @Test fun aPostReadsAsItsHeir() {
        val m = model(remap("recreated", wren, ember), more = listOf(Op(BEFORE, "post.create", recordId(1),
            JSONObject().put("authors", JSONArray().put(wren)).put("text", "hi").put("audience", JSONObject().put("kind", "private")))))
        val post = m.posts.single()
        assertEquals("Ember", m.authorNames(post))
        assertEquals("recorded as Wren", m.byline(post)!!.note(m::memberName))
        assertNull(m.byline(post.copy(accountId = "someone-else")))
    }

    @Test fun aMentionKeepsItsWordsAndKnowsWhomItNames() {
        val entities = """[{"type":"mention","offset":3,"length":5,"target_type":"member","target_id":"$wren"},{"type":"mention","offset":0,"length":2,"target_type":"role","target_id":"r"}]"""
        val body = RichTextPresentation.prepare("hi @Wren", entities, emptyList())
        assertEquals("hi @Wren", body.text)
        assertEquals(listOf(wren, null), body.spans.map { it.memberId })
    }
}
