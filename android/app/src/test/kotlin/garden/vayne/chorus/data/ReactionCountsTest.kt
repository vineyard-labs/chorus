package garden.vayne.chorus.data

import garden.vayne.chorus.data.LineageFixture.BEFORE
import garden.vayne.chorus.data.LineageFixture.ME
import garden.vayne.chorus.data.LineageFixture.NOW
import garden.vayne.chorus.data.LineageFixture.ember
import garden.vayne.chorus.data.LineageFixture.kai
import garden.vayne.chorus.data.LineageFixture.wren
import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.chorus_ffi.countGroups
import uniffi.chorus_ffi.project

/** fixtures/reaction_counts.json (D-564, IDENTITY §4.9) through the real core and Android's own
 * reading of it: core's tests and the web's reaction-count.test.ts run the same cases. */
class ReactionCountsTest {
    private val fixture = JSONObject(generateSequence(File("").absoluteFile) { it.parentFile }
        .map { File(it, "fixtures/reaction_counts.json") }.first { it.isFile }.readText())
    private fun list(a: JSONArray) = List(a.length()) { a.getString(it) }

    @Test fun theSharedCases() {
        val names = fixture.getJSONObject("names")
        fun nameOf(id: String) = names.optString(id).ifEmpty { "Someone" }
        val cases = fixture.getJSONArray("cases")
        assertTrue(cases.length() >= 10)
        for (i in 0 until cases.length()) {
            val c = cases.getJSONObject(i)
            val p = JSONObject(project(c.getJSONArray("ops").toString()))
            val model = Model.parse(p, fixture.getString("account"), now = c.getLong("at"))
            val counting = model.reactionCounts
            fun posts(id: String): List<PostReaction>? {
                val local = PostReactions.fromProjection(p.optJSONObject("sets"), names.keys().asSequence().associateWith(::nameOf))[id]
                val server = c.optJSONObject("server")?.optJSONArray(id)?.let { PostReactions.fromServer(JSONObject().put("reactions", it)) }
                return if (local == null && server == null) null else PostReactions.merge(local.orEmpty(), server.orEmpty())
            }
            fun counts(id: String, emoji: String): List<Counted> = posts(id)?.let { r -> counting.post(id, r, ::nameOf).filter { it.emoji == emoji }.map { it.counted } }
                ?: model.messageReactions[id].orEmpty().find { it.emoji == emoji }?.let { counting.counts(id, it) }.orEmpty()
            val expect = c.getJSONObject("expect")
            assertEquals(c.getString("name"), expect.keys().asSequence().toSet(),
                p.getJSONObject("sets").getJSONObject("reaction").let { s -> s.keys().asSequence().filter(s::getBoolean).map { it.substringBefore('|') }.toSet() })
            for (id in expect.keys()) for (emoji in expect.getJSONObject(id).keys()) {
                val want = expect.getJSONObject(id).getJSONArray(emoji).let { a -> List(a.length()) { a.getJSONObject(it) } }
                    .map { g -> g.getJSONArray("members").let { m -> List(m.length()) { m.optString(it) }.filter { x -> x.isNotEmpty() && x != "null" } } to g.getString("label") }
                val got = posts(id)?.let { r -> counting.post(id, r, ::nameOf).filter { it.emoji == emoji }.map { it.counted.ids to it.name } }
                    ?: counts(id, emoji).map { it.ids to ReactionCounts.name(it, ::nameOf) }
                assertEquals("${c.getString("name")}: $emoji", want, got)
            }
            val taps = c.getJSONArray("taps")
            for (t in List(taps.length()) { taps.getJSONObject(it) }) assertEquals("${c.getString("name")}: a tap",
                ManyMembers.Change(list(t.getJSONArray("add")), list(t.getJSONArray("remove"))), counting.tap(counts(t.getString("target"), t.getString("emoji")), t.getString("speaker")))
        }
    }

    private val both = LineageFixture.Remap(LineageFixture.Change(listOf(wren), listOf(ember), "replaced"), LineageFixture.Change(listOf(kai), listOf(ember), "replaced"))
    private fun hearts(posts: Int) = (0 until posts).flatMap { n -> listOf(wren, kai).map { who ->
        val post = LineageFixture.recordId(n)
        LineageFixture.Op(BEFORE + n, "post.react", post, PostReactions.payload(post, who))
    } }

    @Test fun aLongListAsksCoreOnceAndTheNextModelNotAgain() {
        val p = LineageFixture.projected(listOf(both), hearts(300))
        val asked = ArrayList<Int>()
        val l = Lineage.of(p, ME, NOW, null, count = { rows, chips, at -> asked += JSONArray(chips).length(); countGroups(rows, chips, at) })
        repeat(3) {
            val counts = ReactionCounts.of(p, l)
            assertEquals(listOf(Counted(listOf(wren, kai), listOf(ember))), counts.counts(LineageFixture.recordId(299), PostReactions.HEART, listOf(wren, kai)))
        }
        assertEquals(listOf(1), asked)
    }

    @Test fun anAccountWithoutARemapHasNothingToAsk() {
        for (remaps in listOf(emptyList(), listOf(LineageFixture.Remap(*both.changes, reversed = true)))) {
            val model = Model.parse(LineageFixture.projected(remaps, hearts(1)), ME, now = NOW)
            assertSame(ReactionCounts.EACH, model.reactionCounts)
        }
        assertEquals(listOf(Counted(listOf(wren)), Counted(listOf(kai))), ReactionCounts.EACH.counts("m", "💜", listOf(wren, kai)))
    }
}
