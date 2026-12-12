package garden.vayne.chorus.data

import garden.vayne.chorus.data.LineageFixture.BEFORE
import garden.vayne.chorus.data.LineageFixture.DEC1
import garden.vayne.chorus.data.LineageFixture.HOUR
import garden.vayne.chorus.data.LineageFixture.ME
import garden.vayne.chorus.data.LineageFixture.NOW
import garden.vayne.chorus.data.LineageFixture.Op
import garden.vayne.chorus.data.LineageFixture.Remap
import garden.vayne.chorus.data.LineageFixture.ash
import garden.vayne.chorus.data.LineageFixture.ember
import garden.vayne.chorus.data.LineageFixture.kai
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
        // the longest goes to whoever the chart credits, joined across the remap
        val split = fronting(remap("recreated", wren, ember, ash, at = NOW - 3 * HOUR))
        assertEquals(FrontStretch(ember, NOW - 5 * HOUR, 3 * 3600), InsightsData.snapshot(split, 7, NOW).longest)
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

    /** Web's table (lineage.test.ts), case for case. */
    @Test fun aPrivateReplyGoesToWhoeverItReadsAsNeverToYourself() {
        fun to(m: Model, self: String?, at: Long = BEFORE) = m.privateWith(message("a", wren, at), self)
        fun change(mode: String, past: String = "heirs") = model(remap(mode, wren, ember, past = past))
        assertEquals(listOf(wren, null, null), listOf(to(model(), moss), to(model(), wren), to(model(), null)))
        assertNull(model().privateWith(message("a", wren, BEFORE).copy(authors = emptyList()), moss))
        assertEquals(listOf(ember, null), change("recreated").let { listOf(to(it, moss), to(it, ember)) })
        assertEquals(listOf(ember, null), change("recreated", "both").let { listOf(to(it, moss), to(it, ember)) })
        assertEquals(listOf(wren, null), change("recreated", "keep").let { listOf(to(it, moss), to(it, ember)) })
        assertEquals(listOf(wren, null), change("shared", "both").let { listOf(to(it, ember, DEC1 + HOUR), to(it, wren, DEC1 + HOUR)) })
        // the first heir was deleted: the next one, if that is not you
        val split = remap("recreated", wren, ember, ash)
        fun without(id: String) = listOf(Op(NOW - HOUR, "member.delete", id, JSONObject()))
        assertEquals(ember, to(model(split), kai))
        assertEquals(listOf(ash, null), model(split, more = without(ember)).let { listOf(to(it, kai), to(it, ash)) })
        assertNull(to(model(more = without(wren)), moss))
    }

    @Test fun aProfileCountsMessagesForWhoeverTheyReadAs() {
        fun row(fields: String) = JSONObject().put("exists", true).put("fields", JSONObject(fields))
        fun counts(vararg r: Remap): Map<String, Int> {
            val p = LineageFixture.projected(r.toList())
            p.getJSONObject("rows").put("space", JSONObject().put("s", row("""{"kind":"internal","name":"Home"}""")))
                .put("channel", JSONObject().put("c", row("""{"space_id":"s","name":"general"}""")))
                .put("message", JSONObject(listOf("m1", "m2").associateWith {
                    row("""{"channel_id":"c","account_id":"$ME","authors":["$wren"],"text":"hi","occurred_at":$BEFORE}""") }))
            return Model.parse(p, ME, now = NOW).messageCounts
        }
        assertEquals(mapOf(wren to 2), counts())
        assertEquals(mapOf(ember to 2), counts(remap("recreated", wren, ember)))
        assertEquals(mapOf(wren to 2, ember to 2), counts(remap("recreated", wren, ember, past = "both")))
    }

    @Test fun aDeletedMemberKeepsTheirNameInTheLines() {
        val gone = listOf(Op(NOW - HOUR, "member.delete", wren, JSONObject()))
        val m = model(remap("recreated", wren, ember), more = gone)
        assertNull(m.member(wren))
        assertEquals("recorded as Wren", m.byline(message("a", wren, BEFORE))!!.note(m::memberName))
        assertEquals("Was Wren until ${Lineage.date(DEC1)}", m.lineage!!.lines(ember, m::memberName).single().second)
        assertEquals("Someone", model(more = gone).memberName(wren))
    }

    @Test fun aReadTickComparesPeopleAsTheyRead() {
        // only Wren's own mark: Ember, who the message reads as, has read their own words, and nobody else has
        val m = model(remap("recreated", wren, ember))
        val mine = message("a", wren, BEFORE)
        fun tick(marks: List<ReadMark>) = Ticks.of(listOf(m.asRead(mine)), ME, marks, emptyList())["a"]
        val marks = listOf(ReadMark(wren, BEFORE, "a"))
        assertEquals(Ticks.SAVED, tick(m.lineage!!.marks(marks)))
        assertEquals(Ticks.READ, tick(m.lineage!!.marks(marks + ReadMark(moss, BEFORE, "a"))))
    }

    @Test fun aMessageThatReadsAsThemIsNotUnreadToThem() {
        val list = listOf(message("a", wren, BEFORE))
        fun unread(m: Model, id: String) = ReadTracking.unread(m.asRead(list), emptyList(), id)
        assertEquals(1, unread(model(), ember))
        val m = model(remap("recreated", wren, ember))
        assertEquals(listOf(0, 1), listOf(unread(m, ember), unread(m, moss)))
        val both = model(remap("shared", wren, ember, past = "both"))
        assertEquals("Wren and Ember", both.subjectName("member", wren, BEFORE))
        assertEquals("Wren", both.subjectName("member", wren, BEFORE, setOf("member" to ember)))
    }

    @Test fun aScreenReaderSaysAMentionsReadingAfterTheName() {
        fun text(reads: String?) = androidx.compose.ui.text.buildAnnotatedString {
            append("hi @Wren, tea?")
            if (reads != null) addStringAnnotation("mention", reads, 3, 8)
        }
        assertEquals("hi @Wren (Reads as Ember), tea?", garden.vayne.chorus.ui.spokenMentions(text("Reads as Ember")))
        assertNull(garden.vayne.chorus.ui.spokenMentions(text(null)))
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
