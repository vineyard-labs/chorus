package garden.vayne.chorus.data

import garden.vayne.chorus.data.SubsystemSwitches.Flip
import garden.vayne.chorus.data.SubsystemSwitches.Link
import garden.vayne.chorus.data.SubsystemSwitches.Slot
import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.chorus_ffi.CoreReplica

/** The seven switches of a subsystem, on every case of fixtures/subsystem_switches (IDENTITY §5.6). */
class SubsystemSwitchesTest {
    private val fixture = JSONObject(File(System.getProperty("chorus.fixtures"), "subsystem_switches/switches.json").readText())
    private val cases = objects(fixture.getJSONArray("cases"))
    private val account = fixture.getString("account_id")

    private fun objects(a: JSONArray) = List(a.length(), a::getJSONObject)
    private fun strings(a: JSONArray) = List(a.length(), a::getString)
    private fun case(start: String) = cases.first { it.getString("name").startsWith(start) }.getJSONObject("input")
    private fun switch(key: String) = SubsystemSwitches.all.first { it.key == key }

    private fun flip(json: JSONObject): Flip {
        val s = switch(json.getString("switch"))
        return if (!s.list) Flip(s, json.getBoolean("to")) else strings(json.getJSONArray("to")).let { on -> Flip(s, s.slots.associateWith { it.purpose in on }) }
    }

    private fun states(on: Set<Slot>) = JSONObject().apply {
        for (s in SubsystemSwitches.all) put(s.key, if (s.list) JSONArray(s.slots.filter { it in on }.map { it.purpose }.sortedBy { it }) else s.isOn(on))
    }

    private fun ids(input: JSONObject) = strings(input.getJSONArray("op_ids")).iterator()

    private fun plan(p: JSONObject, input: JSONObject, flip: Flip, ids: Iterator<String> = ids(input)): List<DualOp> {
        val member = input.getString("member")
        val prefs = p.getJSONObject("rows").getJSONObject("pref")
        val key = prefs.keys().asSequence().first { it.endsWith("|member_subsystem:$member") }
        val group = prefs.getJSONObject(key).getJSONObject("fields").getString("value")
        return SubsystemSwitches.plan(p, account, member, group, flip, input.getLong("now"), ids::next)
    }

    private fun ops(planned: List<DualOp>) = JSONArray(planned.map { it.json(account) })
    private fun assertSame(name: String, want: Any, got: Any) = assertTrue("$name\nwant $want\ngot  $got",
        if (want is JSONArray) want.similar(got) else (want as JSONObject).similar(got))

    @Test fun theTableIsTheFixtures() {
        val rows = objects(fixture.getJSONArray("switches"))
        assertEquals(rows.map { it.getString("switch") }, SubsystemSwitches.all.map { it.key })
        for ((row, s) in rows.zip(SubsystemSwitches.all)) {
            assertEquals(row.getString("label").replace("{member}", "Moss"), s.label("Moss"))
            val slots = row.getJSONArray("effects").let { a -> List(a.length()) { strings(a.getJSONArray(it)) } }
                .map { if (it.size == 3) Slot(it[0], it[2], it[1]) else Slot(it[0], it[1]) }
            assertEquals(slots.toSet(), s.slots.toSet())
        }
    }

    @Test fun everyCaseReadsAndWritesAsTheFixtureSays() {
        assertTrue(cases.size > 40)
        for (c in cases) {
            val name = c.getString("name")
            val (input, expect) = c.getJSONObject("input") to c.getJSONObject("expect")
            val p = input.getJSONObject("projection")
            val before = p.toString()
            val view = SubsystemSwitches.view(p, account, input.getString("member"), input.getLong("now"))!!
            val flip = flip(input.getJSONObject("flip"))
            val blocked = expect.optJSONObject("blocked")
            if (blocked != null) {
                assertEquals(name, blocked.optString("relationship"), (view.link as? Link.Relationship)?.id.orEmpty())
                assertEquals(name, blocked.optBoolean("unlinked"), view.link == Link.Unlinked)
                assertEquals(name, SubsystemSwitches.CHANGED, runCatching { plan(p, input, flip) }.exceptionOrNull()?.message)
                continue
            }
            assertTrue(name, view.link is Link.Group)
            assertSame("$name: before", expect.getJSONObject("before"), states(view.on))
            assertSame("$name: shown at once", expect.getJSONObject("after"), states(flip.apply(view.on)))
            assertSame(name, expect.getJSONArray("ops"), ops(plan(p, input, flip)))
            assertEquals("$name: reading and planning change nothing", before, p.toString())
        }
    }

    /** The real core takes each unit, and reads the way the sheet does afterwards. */
    @Test fun coreTakesEveryFlipAsOneUnit() {
        for (c in cases) {
            val expect = c.getJSONObject("expect")
            if (expect.has("blocked")) continue
            val input = c.getJSONObject("input")
            replica(input).use { r ->
                val planned = plan(JSONObject(r.projection()), input, flip(input.getJSONObject("flip")))
                RelationMore.write(r, planned, account, CLOCK, unit = true)
                val stored = objects(JSONObject(r.takeRecordChanges()).getJSONArray("ops")).associate { it.getString("id") to JSONObject(it.getString("json")) }
                val unit = JSONArray(planned.map { it.id }).toString()
                if (planned.size > 1) for (op in planned) assertEquals(c.getString("name"), unit, stored.getValue(op.id).getJSONArray("unit").toString())
                val view = SubsystemSwitches.view(JSONObject(r.projection()), account, input.getString("member"), input.getLong("now"))!!
                assertSame(c.getString("name"), expect.getJSONObject("after"), states(view.on))
            }
        }
    }

    @Test fun quickFlipsArePlannedOnTheStateAfterTheLastOne() {
        val input = case("see: on, the first switch")
        val present = switch("present")
        fun one(purpose: String, on: Boolean) = Flip(present, mapOf(Slot("present", "back", purpose) to on))
        replica(input).use { r ->
            var n = 0
            fun go(flip: Flip): Int {
                val planned = plan(JSONObject(r.projection()), input, flip, generateSequence { "0190a000-0000-7000-8000-%012x".format(0xa00 + n++) }.iterator())
                if (planned.isNotEmpty()) r.createUnit(ops(planned).toString(), CLOCK)
                return planned.size
            }
            // every tap was made on the same picture of the sheet, before any of them came back
            assertEquals(3, go(Flip(switch("see"), true)))
            assertEquals(1, go(Flip(switch("act"), true)))
            assertEquals(1, go(one("mentions", true)))
            assertEquals(1, go(one("reading", true)))
            assertEquals(1, go(one("mentions", false)))
            assertEquals("already so, nothing is written", 0, go(Flip(switch("act"), true)))
            val on = SubsystemSwitches.view(JSONObject(r.projection()), account, input.getString("member"), input.getLong("now"))!!.on
            assertSame("all of them", JSONObject("""{"side":true,"chat":true,"posts":true,"see":true,"act":true,"shown":false,"present":["reading"]}"""), states(on))
        }
    }

    /** Tapped on and off again before anything was written: judged as the sheet shows it, not slot by slot. */
    @Test fun aSwitchTurnedBackLeavesNothingToWrite() {
        val input = case("edited type: a chat they see")
        val on = SubsystemSwitches.view(input.getJSONObject("projection"), account, input.getString("member"), input.getLong("now"))!!.on
        val chat = switch("chat")
        assertTrue("half on, so off", Slot("see", "back") in on && !chat.isOn(on))
        val (yes, no) = Flip(chat, true) to Flip(chat, false)
        assertEquals(listOf(yes), SubsystemSwitches.settled(on, listOf(yes)))
        assertEquals(emptyList<Flip>(), SubsystemSwitches.settled(on, listOf(yes, no)))
        // another switch that waits keeps none of it alive
        val posts = Flip(switch("posts"), !switch("posts").isOn(on))
        assertEquals(listOf(posts), SubsystemSwitches.settled(on, listOf(posts, yes, no)))
        // both sent before the first was answered: on is held back, off finds it off already, and neither is left for Save
        assertEquals(listOf(posts), SubsystemSwitches.after(SubsystemSwitches.settled(on, listOf(posts, yes, no), setOf(no)), setOf(no)))
        assertEquals("a later tap stays", listOf(no), SubsystemSwitches.after(listOf(yes, no), setOf(yes)))
        // one on its way can't be taken back, so the tap after it counts
        assertEquals(listOf(posts, yes, no), SubsystemSwitches.settled(on, listOf(posts, yes, no), setOf(yes)))
        val p = input.getJSONObject("projection")
        val group = (SubsystemSwitches.link(p, account, input.getString("member"), input.getLong("now")) as Link.Group).id
        assertEquals("off as it is shown", emptyList<DualOp>(),
            SubsystemSwitches.plan(p, account, input.getString("member"), group, no, input.getLong("now"), ids(input)::next))
        val access = Slot("present", "back", "access")
        fun purpose(to: Boolean) = Flip(switch("present"), mapOf(access to to))
        assertEquals(1, SubsystemSwitches.settled(on, listOf(purpose(access !in on))).size)
        assertEquals(emptyList<Flip>(), SubsystemSwitches.settled(on, listOf(purpose(access !in on), yes, purpose(access in on), no)))
    }

    @Test fun aFlipForAnotherGroupIsNotWritten() {
        val input = case("see: on, the first switch")
        val failed = runCatching {
            SubsystemSwitches.plan(input.getJSONObject("projection"), account, input.getString("member"), "another", Flip(switch("see"), true), 1, ids(input)::next)
        }
        assertEquals(SubsystemSwitches.CHANGED, failed.exceptionOrNull()?.message)
    }

    @Test fun theLineNamesTheGroupThatDecides() {
        fun line(start: String): String? {
            val input = case(start)
            val p = input.getJSONObject("projection")
            val link = SubsystemSwitches.link(p, account, input.getString("member"), input.getLong("now"))!!
            return SubsystemSwitches.blocked(link, "Garden", "The garden", (link as? Link.Relationship)?.group.orEmpty())
        }
        fun decides(name: String) = "Garden's relationship with $name decides this. Remove it to use these switches."
        assertNull(line("see: on, the first switch"))
        assertEquals(decides("The hill"), line("another Contains row of theirs wins"))
        assertEquals(decides("The hill"), line("moved to another group"))
        // the row says The garden, for the flip wrote it; the move says The hill, and it won
        assertEquals(decides("The hill"), line("a switch turned offline meets a move"))
        assertEquals(decides("The garden"), line("the row itself is over"))
        assertEquals(decides("The garden"), line("the row itself is yet to begin"))
        assertEquals(decides("The garden"), line("linked to the same group"))
        assertEquals("Garden isn't linked to The garden right now. Choose the subsystem again to use these switches.", line("unlinked by"))
    }

    @Test fun anOverRowThePrefMovedNamesThePrefsGroup() {
        val input = JSONObject(case("and the pref comes back").toString())
        val p = input.getJSONObject("projection")
        val rows = p.getJSONObject("rows").getJSONObject("relationship")
        rows.getJSONObject(rows.keys().next()).getJSONObject("fields").put("until_at", 5)
        assertEquals("The garden", (SubsystemSwitches.link(p, account, input.getString("member"), input.getLong("now")) as Link.Relationship).group)
    }

    @Test fun noGroupMeansNoSwitches() {
        val p = JSONObject("""{"rows":{}}""")
        assertNull(SubsystemSwitches.view(p, account, "m", 1))
    }

    /** `Open relationship` reaches the rows the lists hide, and Remove there frees or unlinks them. */
    @Test fun theDecidingRowOpensThoughTheListsHideIt() {
        for ((start, name) in listOf("moved to another group" to "The hill", "a switch turned offline meets a move" to "The hill",
            "the row itself is over" to "The garden", "the row itself is yet to begin" to "The garden", "linked to the same group" to "The garden",
            "another Contains row of theirs wins" to "The hill", "another relationship sits" to "Kai and Moss")) {
            val input = case(start)
            replica(input).use { r ->
                val member = input.getString("member")
                val model = Model.parse(JSONObject(r.projection()), account)
                val link = SubsystemSwitches.link(model.identityProjection!!, account, member, input.getLong("now")) as Link.Relationship
                val row = LocalRelationships.deciding(model, link, member)!!
                assertEquals(start, link.id, row.id)
                assertEquals(start, name, row.name)
                assertFalse(start, row.type.isBlank())
                val listed = start.startsWith("another Contains")
                assertEquals(start, listed, LocalRelationships.rows(model, member).any { it.id == link.id })
                r.createBatch(JSONArray(listOf(DualOp("0190a000-0000-7000-8000-000000000bbb", "relationship.delete", link.id, JSONObject()).json(account))).toString(), CLOCK)
                assertFalse(start, link.removed)
                // a foreign row keeps its place even when it is gone: nothing is left to open then
                val after = SubsystemSwitches.link(JSONObject(r.projection()), account, member, input.getLong("now"))
                val foreign = start.startsWith("another relationship sits")
                assertEquals(start, foreign, (after as? Link.Relationship)?.removed ?: false)
                assertEquals(start, foreign, (after as? Link.Relationship)?.id == link.id)
            }
        }
    }

    /** Only this module asks core what the switches act on, and only the store and the sheet use it (D-443). */
    @Test fun oneModuleAsksWhoseLinkItIs() {
        val main = listOf("src/main/kotlin", "app/src/main/kotlin").map(::File).first { it.isDirectory }
        fun files(text: String) = main.walkTopDown().filter { it.extension == "kt" && text in it.readText() }.map { it.name }.toSet()
        assertEquals(setOf("SubsystemSwitches.kt"), files("subsystemLink("))
        assertEquals(setOf("Chorus.kt"), files("SubsystemSwitches.plan("))
        assertEquals(setOf("SubsystemSwitchList.kt"), files("SubsystemSwitches.view("))
        // nothing shows without both capabilities, before anything is read
        val sheet = main.walkTopDown().first { it.name == "SubsystemSwitchList.kt" }.readText()
        assertTrue(sheet.indexOf("""if (!caps.mayWrite("ident1") || !caps.mayWrite("ident4")) return""") in 1 until sheet.indexOf("DrawerButton("))
        assertTrue("ident1" in CapabilityAck.STATED_CAPS)
        // what waits and what it asks are for one group: they go when the link does, and don't come back with it
        for (state in listOf("waiting", "sent", "warnings", "ask", "error")) assertTrue(state, "var $state by remember(account, member.id, group) {" in sheet)
        assertFalse("waitingFor" in sheet)
        assertEquals("what is turned back is judged in one place", 1, Regex("SubsystemSwitches\\.settled\\(latest, waiting, sent\\)").findAll(sheet).count())
    }

    private fun replica(input: JSONObject): CoreReplica {
        val history = JSONArray()
        for (part in listOf(fixture.getJSONArray("base"), input.getJSONArray("history"))) for (op in objects(part)) history.put(op)
        return CoreReplica.restore("here", 1u, "", history.toString(), "")
    }

    private companion object { const val CLOCK = """{"now":2000000,"tz_offset_min":0}""" }
}
