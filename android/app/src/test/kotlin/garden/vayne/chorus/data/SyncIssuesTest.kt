package garden.vayne.chorus.data

import java.io.File
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SyncIssuesTest {
    private val kai = Member("kai", "Kai", null, null, "#aabbcc", emptyList(), null, false)
    private val model = Model(listOf(kai), emptyList(), emptyMap(), emptyList(), null, emptyList(),
        channels = listOf(ChatChannel("general", "home", "text", "general", null)))

    private fun issue(kind: String, payload: String, entity: String? = null, member: String? = null, message: String = "The channel was deleted.") =
        SyncIssue("op1", kind, 1_000L, "forbidden", message, "", "space:home", entity, member, JSONObject(payload))

    @Test
    fun titlesSayWhatTheChangeWas() {
        assertEquals("Edit to a message in #general", SyncIssues.title(issue("message.edit", """{"channel_id":"general","text":"hi"}"""), model))
        assertEquals("Message not sent", SyncIssues.title(issue("message.send", """{"channel_id":"gone","text":"hi"}"""), model))
        assertEquals("Message to #general not sent", SyncIssues.title(issue("message.forward", """{"channel_id":"general"}"""), model))
        assertEquals("Edit to “A quiet afternoon”", SyncIssues.title(issue("post.edit", """{"title":"A quiet afternoon"}"""), model))
        assertEquals("Change to Kai", SyncIssues.title(issue("member.update", "{}", entity = "kai"), model))
        assertEquals("New custom field", SyncIssues.title(issue("custom_field.create", "{}"), model))
        assertEquals("Change to a channel", SyncIssues.title(issue("channel.update", "{}"), model))
    }

    @Test
    fun reasonTextAndAuthor() {
        val i = issue("message.send", """{"text":"Keys are by the door","authors":["kai"]}""")
        assertEquals("Not saved · the channel was deleted", SyncIssues.reason(i))
        assertEquals("Not saved · not found", SyncIssues.reason(issue("x.y", "{}", message = "").copy(code = "not_found")))
        assertEquals("Keys are by the door", SyncIssues.text(i))
        assertEquals("kai", SyncIssues.author(i))
        assertEquals("rin", SyncIssues.author(issue("message.edit", "{}", member = "rin")))
    }

    @Test
    fun fixedKeepsAWeekAndDropsRetriesRefusedAgain() {
        val day = 86_400_000L
        val now = 10 * day
        var rows = SyncIssues.withFixed(emptyList(), SyncIssues.Fixed("Old", "a", now - 8 * day), now)
        assertEquals(emptyList<SyncIssues.Fixed>(), rows)
        rows = SyncIssues.withFixed(rows, SyncIssues.Fixed("One", "b", now - day), now)
        rows = SyncIssues.withFixed(rows, SyncIssues.Fixed("Two", "c", now), now)
        rows = SyncIssues.withFixed(rows, SyncIssues.Fixed("Three", "d", now), now)
        assertEquals(listOf("d", "c", "b"), SyncIssues.parseFixed(SyncIssues.encodeFixed(rows)).map { it.opId })
        val status = mapOf("b" to "confirmed", "c" to "refused", "d" to "pending")
        assertEquals(listOf("d" to false, "b" to true), SyncIssues.shownFixed(rows, now) { status.getValue(it) }.map { it.first.opId to it.second })
        assertEquals(emptyList<SyncIssues.Fixed>(), SyncIssues.parseFixed("not json"))
    }

    private fun rowsOf(o: JSONObject) = o.keys().asSequence().associateWith { o.getString(it) }

    private fun issueOf(o: JSONObject) = SyncIssue(o.getString("id"), o.getString("kind"), o.getLong("at"), o.getString("code"),
        o.getString("message"), "", o.getString("scope"), o.optString("entity_id").takeUnless { o.isNull("entity_id") }, null,
        o.getJSONObject("payload"), o.optString("held").takeUnless { o.isNull("held") })

    @Test
    fun android_sync_issues_held_fixture_conformance() {
        val cases = JSONObject(File(System.getProperty("chorus.fixtures"), "identity/held/sync_issues.json").readText()).rowsOf("cases")
        assertTrue(cases.size >= 15)
        cases.forEach { case ->
            val name = case.getString("name")
            val input = case.getJSONObject("input")
            val people = rowsOf(input.getJSONObject("names")).map { (id, n) -> Member(id, n, null, null, "", emptyList(), null, false) }
            val groups = rowsOf(input.getJSONObject("groups")).map { (id, n) -> Group(id, n, "group", null, null) }
            val held = JSONObject().put("on", true).put("ops", input.getJSONObject("held_ops"))
            val cards = SyncIssues.cards(input.rowsOf("issues").map(::issueOf),
                Model(people, groups, emptyMap(), emptyList(), null, emptyList()), input.rowsOf("remaps"), held)
            val expect = case.getJSONObject("expect").rowsOf("cards")
            assertEquals(name, expect.map { it.idsOf("ids") }, cards.map { c -> c.issues.map { it.id } })
            expect.zip(cards).forEach { (want, got) ->
                assertEquals(name, want.getString("title"), got.title)
                assertEquals(name, want.idsOf("lines"), got.lines + got.more)
                assertEquals(name, want.idsOf("confirm").takeIf { it.isNotEmpty() }, got.confirm?.toList())
                assertEquals(name, want.getBoolean("retry"), got.retry)
                assertTrue("$name: the button says Dismiss", got.dismiss)
                assertNull(name, got.why)
            }
        }
    }

    @Test
    fun android_sync_issues_titles_fixture_conformance() {
        val titles = JSONObject(File(System.getProperty("chorus.fixtures"), "identity/held/sync_issues.json").readText()).rowsOf("titles")
        assertTrue(titles.size >= 2)
        titles.forEach { assertEquals(it.getString("title"), SyncIssues.title(issue(it.getString("kind"), "{}"), model)) }
    }

    @Test
    fun android_sync_issues_refuses_retry_on_held_and_remap_issues() {
        val on = JSONObject().put("on", true)
        fun retry(i: SyncIssue, held: JSONObject? = on) = SyncIssues.cards(listOf(i), model, held = held).single().retry
        assertFalse(retry(issue("remap.create", """{"new_members":0,"partial_sent":false}""").copy(code = "made_before_update")))
        assertFalse(retry(issue("remap.unpacked", "{}").copy(code = "remap_unpacked")))
        assertFalse(retry(issue("remap.create", """{"plan":{"edits":[],"trash":["s"]}}"""), held = null))
        assertFalse(retry(issue("front.review_resolve", """{"review_id":"held:sw","resolution":"apply"}""").copy(held = "sw")))
        assertFalse(retry(issue("front.change", """{"action":"switch","replaces":["held:sw#lineage"]}""").copy(held = "sw")))
        assertFalse(retry(issue("front.define", """{"name":"Body"}""").copy(held = "sw")))
        assertTrue(retry(issue("front.define", """{"name":"Body"}""")))
        // everything else can still be tried again
        assertTrue(retry(issue("message.send", """{"text":"hi"}""")))
        assertTrue(retry(issue("front.change", """{"action":"switch"}""")))
        assertTrue("two devices switched together, as before", retry(issue("front.review_resolve", """{"review_id":"a:b","resolution":"keep"}""")))
    }

    @Test
    fun withoutHeldReviewTheListIsAsItWas() {
        val refused = issue("remap.create", """{"companion_ids":[],"entries":[]}""", entity = "r")
        val switch = issue("front.review_resolve", """{"review_id":"a:b","resolution":"keep"}""")
        val cards = SyncIssues.cards(listOf(refused, switch.copy(id = "op2"), issue("x.y", "{}").copy(id = "op3")), model, held = JSONObject().put("on", false))
        assertEquals(3, cards.size)
        assertEquals("Remap not recorded", cards[0].title)
        assertEquals("Nobody reads as anyone else. Members it created or archived stay that way. The channel was deleted.", cards[0].text)
        assertTrue(cards.all { it.retry && !it.dismiss && it.confirm == null && it.more.isEmpty() })
        assertEquals("Change to a front", cards[1].title)
        assertEquals("Not saved · the channel was deleted", cards[1].text)
    }

    @Test
    fun aPlanSaysTheServersReasonAndWhatIsNoLongerNamed() {
        val plan = """{"companion_ids":["c"],"entries":[],"plan":{"edits":[],"trash":["s"]}}"""
        val refused = SyncIssues.cards(listOf(issue("remap.create", plan, entity = "r")), model, held = JSONObject().put("on", true)).single()
        assertEquals("Nobody reads as anyone else. New members it created stay. The channel was deleted.", refused.text)
        val wordless = issue("remap.create", plan, entity = "r", message = "").copy(code = "forbidden")
        assertEquals("a code is not words", "Nobody reads as anyone else. New members it created stay.",
            SyncIssues.cards(listOf(wordless), model, held = JSONObject().put("on", true)).single().text)
        // a deleted member keeps their name; the switches of one plan are one line
        val row = JSONObject("""{"id":"r","plan":{"edits":[{"kind":"member.archive","entity_id":"gone","payload":{}},
            {"kind":"member.archive","entity_id":"nobody","payload":{}}],"trash":["a","b","c"]}}""")
        val unpacked = issue("remap.unpacked", """{"unpacked":[{"part":"edits","outcomes":[{"result":"refused","why":"deleted","indexes":[0,1]}]},
            {"part":"trash","outcomes":[{"result":"refused","why":"gone","indexes":[0]},{"result":"refused","why":"unprocessable","indexes":[1,2]}]}]}""",
            entity = "r", message = "").copy(code = "remap_unpacked")
        val card = SyncIssues.cards(listOf(unpacked), model, listOf(row), JSONObject().put("on", true), mapOf("gone" to "Wren")).single()
        assertEquals(listOf("Couldn't archive Wren: Wren was deleted.", "Couldn't archive Someone: Someone was deleted.",
            "Couldn't move a switch to Trash: it's no longer here.",
            "Couldn't apply moving 2 switches to Trash: it can't be made as things are now."), card.lines + card.more)
        assertTrue(card.dismiss)
    }
}
