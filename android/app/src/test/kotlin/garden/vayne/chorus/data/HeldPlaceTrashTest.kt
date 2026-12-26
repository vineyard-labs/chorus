package garden.vayne.chorus.data

import java.io.File
import kotlinx.coroutines.runBlocking
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

/** "Place this change" and Trash's "Set-aside changes": what they show and what they write (IDENTITY §8.5). */
class HeldPlaceTrashTest {
    private fun JSONObject.optional(key: String) = if (isNull(key)) null else getString(key)
    private fun JSONObject.strings() = keys().asSequence().associateWith { getString(it) }

    private val cases = JSONObject(File(System.getProperty("chorus.fixtures"), "identity/held/place_trash.json").readText()).rowsOf("cases")
    private fun case(name: String) = cases.single { it.getString("name") == name }

    private fun words(input: JSONObject): HeldWords {
        val names = input.getJSONObject("names").strings()
        val dates = input.getJSONObject("dates").strings()
        return HeldWords({ names.getValue(it) }, devices = input.getJSONObject("devices").strings(), date = { dates.getValue("$it") }, time = { "$it" })
    }

    private fun aside(input: JSONObject, view: JSONObject = input.getJSONObject("view")) =
        HeldUi.trash(view, words(input), input.idsOf("can_erase").toSet(), input.getString("status") == "live")

    private fun placing(input: JSONObject) = HeldUi.section(input.getJSONObject("view"), words(input), input.idsOf("can_erase").toSet()).cards
        .single { it.opId == input.getString("op_id") }.placing!!

    private fun choices(input: JSONObject) = input.getJSONObject("choices").let { c ->
        c.keys().asSequence().associateWith { m -> c.rowsOf(m).map { HeldPick(it.getString("member"), it.getString("layer")) } }
    }

    private fun placed(input: JSONObject): List<RemapOp> {
        val ids = input.idsOf("op_ids").iterator()
        return HeldPlace.ops(placing(input), choices(input), "acct", input.getBoolean("configured"), ids::next)
    }

    private fun same(name: String, want: JSONArray, ops: List<RemapOp>) {
        val got = JSONArray(ops.map { it.json("acct") })
        assertTrue("$name\nwant $want\ngot  $got", want.similar(got))
    }

    @Test fun android_held_place_trash_fixture_conformance() {
        val (places, trash) = cases.partition { it.getString("do") == "place" }
        // a tab that another tab syncs: Android has no such thing
        val rows = trash.filter { it.getJSONObject("input").getBoolean("leader") }
        assertTrue("${places.size}, ${rows.size}", places.size >= 15 && rows.size >= 11)
        // all that are wrong, not the first alone
        val wrong = (places + rows).mapNotNull { case ->
            runCatching { if (case in places) place(case) else row(case) }.exceptionOrNull()?.let { "${case.getString("name")}: ${it.message}" }
        }
        assertTrue(wrong.joinToString("\n"), wrong.isEmpty())
    }

    private fun place(case: JSONObject) {
        val name = case.getString("name")
        val input = case.getJSONObject("input")
        val expect = case.getJSONObject("expect")
        val p = placing(input)
        assertEquals(name, expect.idsOf("kept"), HeldPlace.kept(p).map { it.id })
        val start = expect.getJSONObject("preselected")
        assertEquals(name, start.keys().asSequence().associateWith { start.idsOf(it) }, HeldPlace.start(p).mapValues { (_, l) -> l.map { it.member } })
        assertEquals(name, expect.optString("problem").ifEmpty { null }, HeldPlace.problem(p, choices(input)))
        if (expect.has("ops")) assertEquals(name, expect.optString("primary").takeUnless { expect.isNull("primary") }, HeldPlace.primary(p, choices(input))?.second)
        if (expect.has("ops")) same(name, expect.getJSONArray("ops"), placed(input))
        else assertThrows(IllegalStateException::class.java) { placed(input) }
    }

    private fun row(case: JSONObject) {
        val name = case.getString("name")
        val input = case.getJSONObject("input")
        val expect = case.getJSONObject("expect")
        val section = aside(input)
        val rows = section.cards
        assertEquals(name, expect.optString("empty").ifEmpty { null }, section.empty)
        val want = expect.rowsOf("rows")
        assertEquals(name, want.map { it.getString("op_id") }, rows.map { it.opId })
        want.zip(rows).forEach { (w, h) ->
            assertEquals(name, w.idsOf("lines"), h.reasons)
            assertEquals(name, w.getBoolean("restore"), h.actions == listOf("Restore") && !h.disabled)
            assertEquals(name, w.getBoolean("delete_forever"), h.more == listOf("Delete forever") && !h.eraseOff)
            assertEquals(name, w.optional("why_not"), h.whyNot)
            assertEquals(name, w.optBoolean("deleting"), h.deleting)
        }
        for (press in expect.rowsOf("presses")) press("$name: ${press.getString("press")}", press, input, rows.single { it.opId == press.getString("op_id") })
    }

    private fun press(at: String, press: JSONObject, input: JSONObject, row: HeldCard) {
        val ids = input.idsOf("op_ids").iterator()
        val label = press.getString("press")
        press.optJSONArray("confirm")?.let { assertEquals(at, press.idsOf("confirm"), listOf(HeldUi.ERASE_ASK.title) + HeldUi.ERASE_ASK.lines) }
        val then = press.optJSONObject("then")
        // asked again at the press
        val erasable = (then ?: input).idsOf("can_erase").toSet()
        val ops = when {
            label == "Restore" -> HeldUi.restore(row, ids::next)
            erasable.containsAll(row.erase) -> HeldUi.erase(row, ids::next)
            else -> emptyList()
        }
        same(at, press.getJSONArray("ops"), ops)
        if (press.has("unit")) assertEquals(at, press.getBoolean("unit"), ops.size > 1)
        press.optString("says").ifEmpty { null }?.let { assertEquals(at, it, HeldUi.notErased(then, row.opId, live = true)) }
        press.optString("toast").ifEmpty { null }?.let { assertEquals(at, it, HeldUi.said(label, live = input.getString("status") == "live")) }
    }

    @Test fun android_held_place_restored_plus_lineage_and_body_define() {
        // the restored item is confirmed beside it, and no replacement names it
        val restored = placed(case("restored too").getJSONObject("input"))
        assertEquals(listOf("front.change", "front.review_resolve", "front.review_resolve"), restored.map { it.kind })
        assertEquals(listOf("held:sw-9#lineage"), restored[0].payload.idsOf("replaces"))
        assertEquals(listOf("held:sw-9#lineage" to "replaced", "held:sw-9#restored" to "apply"),
            restored.drop(1).map { it.payload.getString("review_id") to it.payload.getString("resolution") })
        assertFalse(restored[2].payload.has("by"))
        // Body first, and never the ledger's `by`; nothing to make it for when nothing takes the change's place
        val body = placed(case("no front system yet").getJSONObject("input"))
        assertEquals("front.define", body[0].kind)
        assertEquals("acct", body[0].entity)
        assertEquals(listOf(body[1].id), body[2].payload.idsOf("by"))
        val gone = case("someone whose lineage ended left out, nobody else").getJSONObject("input").put("configured", false)
        assertEquals(listOf("front.review_resolve"), placed(gone).map { it.kind })
    }

    private fun one(change: String, vararg asked: HeldAsked) = HeldPlacing("held:x#lineage", emptyList(), "f", 9, change, asked.toList())
    private fun ops(p: HeldPlacing, picks: Map<String, List<HeldPick>>) = "abcdefg".map { "$it" }.iterator().let { ids -> HeldPlace.ops(p, picks, "acct", true, ids::next) }

    @Test fun placementLimitMatchesCore() {
        val fixtures = File(requireNotNull(System.getProperty("chorus.fixtures")))
        val core = requireNotNull(fixtures.parentFile).resolve("crates/chorus-core/src/sync.rs").readText()
        val limit = Regex("""pub const MAX_UNIT: usize = (\d+);""").find(core)!!.groupValues[1]
        val source = File("src/main/kotlin/garden/vayne/chorus/data/HeldPlace.kt").readText()
        assertTrue(source.lineSequence().any { it.trim() == "private const val MAX_UNIT = $limit" })
        assertTrue(source.contains("check(size <= MAX_UNIT)"))
    }

    @Test fun placementLimitIncludesBodyAndEveryAnswer() {
        val heirs = List(62) { "m$it" }
        val p = one("""{"action":"add","entry":{"subject_type":"member","subject_id":"kit","layer_id":"front"}}""",
            HeldAsked("kit", heirs, false)).copy(others = listOf("held:x#restored"))
        var ids = 0
        fun plan(configured: Boolean) = HeldPlace.ops(p, HeldPlace.start(p), "acct", configured) { (++ids).toString() }
        assertEquals(64, plan(true).size)
        ids = 0
        assertEquals("This change is too large to place in one go.", runCatching { plan(false) }.exceptionOrNull()?.message)
        assertEquals(0, ids)
    }

    @Test fun aSwitchKeepsWhatIsNotAskedAbout() {
        fun entry(id: String, type: String = "member", primary: Boolean = false, layer: String = "front") =
            """{"subject_type":"$type","subject_id":"$id","layer_id":"$layer","is_primary":$primary,"text":"$id's"}"""
        val kit = HeldAsked("kit", listOf("kb", "kc"), false)
        val kai = HeldAsked("kai", listOf("kb", "kd"), false)
        // a subsystem with the id of somebody asked about is no member; what an entry has besides stays
        val p = one("""{"action":"switch","note":null,"notify":"silent","based_on":"z","entries":[${entry("kit", "group")},${entry("kit", primary = true, layer = "co")},${entry("kai")}]}""", kit, kai)
        assertEquals(listOf(HeldKept("group", "kit", "front")), HeldPlace.kept(p))
        val start = HeldPlace.start(p)
        assertEquals("on the layer they were on", listOf(HeldPick("kb", "co"), HeldPick("kc", "co")), start["kit"])
        val change = ops(p, start).first()
        assertEquals("f", change.entity)
        assertEquals(setOf("action", "entries", "effective_at", "history_only", "replaces"), change.payload.keySet())
        val entries = change.payload.rowsOf("entries")
        assertEquals("everybody once", listOf("kit", "kb", "kc", "kd"), entries.map { it.getString("subject_id") })
        assertEquals("one primary", listOf(false, true, false, false), entries.map { it.getBoolean("is_primary") })
        assertEquals("and the sheet marks them", "member" to "kb", HeldPlace.primary(p, start))
        assertEquals("kit's", entries[1].getString("text"))
    }

    @Test fun pickingSomeoneElseAndTheirLayer() {
        val p = one("""{"action":"add","entry":{"subject_type":"member","subject_id":"kit","layer_id":"co","is_primary":true}}""", HeldAsked("kit", listOf("kb", "kc"), false))
        assertTrue(HeldPlace.layered(p))
        var picks = HeldPlace.start(p)
        val rows = listOf("kb", "kc", "moss")
        picks = HeldPlace.toggle(p, picks, "kit", "kb", rows)
        assertEquals("member" to "kc", HeldPlace.primary(p, picks))
        picks = HeldPlace.toggle(p, picks, "kit", "kb", rows)
        assertEquals("ticked again, it is as if it never was", HeldPlace.start(p), picks)
        assertEquals("member" to "kb", HeldPlace.primary(p, picks))
        picks = HeldPlace.toggle(p, picks, "kit", "kb", rows)
        picks = HeldPlace.toggle(p, picks, "kit", "kc", rows)
        assertNull(HeldPlace.primary(p, picks))
        assertEquals("Pick who this was.", HeldPlace.problem(p, picks))
        picks = HeldPlace.toggle(p, picks, "kit", "moss", rows)
        picks = HeldPlace.onLayer(picks, "kit", "moss", "front")
        assertNull(HeldPlace.problem(p, picks))
        val op = ops(p, picks).first().payload
        assertEquals("moss" to "front", op.getJSONObject("entry").let { it.getString("subject_id") to it.getString("layer_id") })
        assertFalse("a move or a removal has no layer to pick", HeldPlace.layered(one("""{"action":"remove","subject_type":"member","subject_id":"kit"}""")))
    }

    // ── the two pages, on a stand-in for the app ──

    private class App(var view: JSONObject, val erasable: HashSet<String>, val words: HeldWords, var now: Model = Model.Empty) : HeldApp {
        override var live = true
        override val account = "acct"
        val written = ArrayList<List<RemapOp>>()
        val units = ArrayList<List<RemapOp>>()
        val statuses = HashMap<String, String>()
        val asked = ArrayList<String>()
        private var n = 0
        override fun model() = now
        override suspend fun view() = view
        override suspend fun known() = HeldKnown()
        override fun words(model: Model, gone: Map<String, String>) = words
        override suspend fun canErase(item: String): Boolean { asked += item; return item in erasable }
        /** As core does it: the answer shows at once, on a copy. */
        override suspend fun save(model: Model, unit: Boolean, plan: (() -> String) -> List<RemapOp>) {
            val ops = plan(::newId)
            written += ops
            if (unit) units += ops
            ops.forEach { statuses[it.id] = "pending" }
            val next = JSONObject(view.toString())
            for (o in ops) if (o.kind == "front.review_resolve") next.getJSONObject("outcomes").getJSONObject(o.payload.getString("review_id").removePrefix("held:").substringBefore('#'))
                .put("state", mapOf("hold" to "waiting", "replaced" to "replaced", "discard" to "trash")[o.payload.getString("resolution")] ?: "applied")
            view = next
        }
        override suspend fun unit(ops: List<RemapOp>) {
            units += ops
            ops.forEach { statuses[it.id] = "pending" }
            view = JSONObject(view.toString())
            for (o in ops) view.getJSONObject("ops").getJSONObject(o.payload.getString("review_id").removePrefix("held:").substringBefore('#'))
                .put("erase", JSONObject().put("refused", JSONObject.NULL))
        }
        override suspend fun status(op: String) = statuses[op] ?: "unknown"
        override fun issue(op: String): SyncIssue? = null
        override fun newId() = "op-${++n}"
        fun drop(id: String) { view = JSONObject(view.toString()).also { v -> v.getJSONObject("outcomes").remove(id) } }
    }

    private fun on(name: String, trash: Boolean, test: suspend (HeldDesk, App) -> Unit) = runBlocking {
        val input = case(name).getJSONObject("input")
        val app = App(input.getJSONObject("view"), input.idsOf("can_erase").toHashSet(), words(input))
        app.live = input.getString("status") == "live"
        val desk = HeldDesk(app, trash = trash)
        desk.show(app.view, app.now)
        test(desk, app)
    }

    private val HeldDesk.now get() = screen.value
    private val HeldDesk.cards get() = now.section!!.cards

    @Test fun placingFromTheCardToTheOps() = on("a switch, both heirs, beside someone", trash = false) { desk, app ->
        val card = desk.cards.single()
        assertEquals(listOf("Place this change", "Set aside"), card.actions)
        desk.press("Place this change", card, listOf(card))
        val ask = desk.now.ask as HeldAsk.Place
        assertEquals(HeldPlace.start(card.placing!!), ask.picks)
        // nobody picked: it isn't written, and the question stays
        desk.choose(ask.copy(picks = mapOf("kit" to emptyList())))
        desk.confirm()
        assertTrue(desk.now.ask is HeldAsk.Place && app.written.isEmpty())
        desk.choose(ask.copy(picks = mapOf("kit" to listOf(HeldPick("kc", "front")))))
        desk.confirm()
        assertNull(desk.now.ask)
        assertNull(desk.now.error)
        // no named fronts on this device yet: Body's op comes first
        assertEquals(listOf("front.define", "front.change", "front.review_resolve"), app.written.single().map { it.kind })
        assertEquals(listOf("kc", "fern"), app.written.single()[1].payload.rowsOf("entries").map { it.getString("subject_id") })
        assertEquals("the server takes all of it or none", app.written, app.units)
        assertTrue(desk.cards.isEmpty())
        assertEquals("Saving…", desk.now.said)
        app.statuses.keys.forEach { app.statuses[it] = "confirmed" }
        desk.show(app.view, app.now)
        assertEquals("Applied.", desk.now.said)
    }

    @Test fun aChangeCorrectedWhileItWasBeingPlacedIsNotPlaced() = on("a switch, both heirs, beside someone", trash = false) { desk, app ->
        val card = desk.cards.single()
        desk.press("Place this change", card, listOf(card))
        app.view = JSONObject(app.view.toString().replace("\"fern\"", "\"kc\""))
        desk.confirm()
        assertTrue(app.written.isEmpty())
        assertEquals(HeldUi.CHANGED, desk.now.error)
    }

    @Test fun android_held_trash_restore_and_erase_unit() {
        on("a change held for two reasons", trash = true) { desk, app ->
            assertEquals("one question for each item, about what is in Trash", listOf("held:sw-9#lineage", "held:sw-9#unsettled"), app.asked)
            val row = desk.cards.single()
            desk.press("Delete forever", row, emptyList())
            assertTrue(desk.now.ask is HeldAsk.Erase)
            desk.confirm()
            assertEquals("all of it or none", listOf("held:sw-9#lineage", "held:sw-9#unsettled"), app.units.single().map { it.payload.getString("review_id") })
            assertTrue("it stays until it is gone", desk.cards.single().deleting && desk.now.said == "Deleting…")
            // while it is, it can't be restored
            desk.press("Restore", desk.cards.single(), emptyList())
            assertTrue(app.written.isEmpty())
            app.drop("sw-9")
            desk.show(app.view, app.now)
            assertEquals("Deleted forever.", desk.now.said)
            assertTrue("the heading stays for it", desk.now.acted && desk.cards.isEmpty())
        }
        on("a change held for two reasons", trash = true) { desk, app ->
            desk.press("Restore", desk.cards.single(), emptyList())
            assertEquals(listOf("hold", "hold"), app.written.single().map { it.payload.getString("resolution") })
            assertEquals("Saving…", desk.now.said)
            app.statuses.keys.forEach { app.statuses[it] = "confirmed" }
            desk.show(app.view, app.now)
            assertEquals("Back in Waiting for you.", desk.now.said)
            assertTrue(app.units.isEmpty())
        }
        // only what was set aside goes back: a restore's own question was answered already
        val input = JSONObject(case("a change held for two reasons").getJSONObject("input").toString())
        input.getJSONObject("view").rowsOf("items").single { it.getString("item_id").endsWith("#unsettled") }.put("resolution", "apply")
        val row = aside(input).cards.single()
        assertEquals(listOf("held:sw-9#lineage"), HeldUi.restore(row, { "x" }).map { it.payload.getString("review_id") })
        assertEquals("but all of it is deleted", 2, row.erase.size)
    }

    @Test fun aDeletionShowsOnBothPages() = runBlocking {
        val input = case("a remap that can be deleted").getJSONObject("input")
        val app = App(input.getJSONObject("view"), input.idsOf("can_erase").toHashSet(), words(input))
        val waiting = HeldDesk(app)
        val trash = HeldDesk(app, trash = true)
        waiting.show(app.view, app.now)
        trash.show(app.view, app.now)
        trash.press("Delete forever", trash.cards.single(), emptyList())
        trash.confirm()
        // restored on another device before the server deleted it: the other page knows too
        app.view = JSONObject(app.view.toString()).also { it.getJSONObject("outcomes").getJSONObject("rm-1").put("state", "waiting") }
        waiting.show(app.view, app.now)
        assertTrue(waiting.cards.single().deleting)
        // and one opened later, or after a start
        val later = HeldDesk(app)
        later.show(app.view, app.now)
        assertTrue(later.cards.single().deleting)
    }

    /** An empty list says nothing while core is checking, on the page as under the heading (IDENTITY §8.5). */
    @Test fun anEmptyTrashIsSaidToBeEmptyOnlyWhenItIs() {
        val words = HeldWords({ it }, date = { "" })
        val checking = "Checking held changes. Some may not be listed yet."
        fun says(view: String?, any: Boolean = false) = view?.let(::JSONObject).let { v -> HeldUi.trashEmpty(v, v?.let { HeldUi.trash(it, words) }, any) }
        assertEquals("without held review, as ever", "Trash is empty", says("""{"on":false}"""))
        assertEquals("Trash is empty", says("""{"on":true,"checking":false}"""))
        assertEquals(checking, says("""{"on":true,"checking":true}"""))
        assertEquals("a tab or a search without any of it", "Nothing here", says("""{"on":true,"checking":true}""", any = true))
        assertNull("not known yet", says(null))
        assertNull("nor read yet", HeldUi.trashEmpty(JSONObject("""{"on":true}"""), null, false))
        assertEquals(listOf(checking, "Nothing set aside."), listOf(true, false).map { HeldUi.trash(JSONObject().put("on", true).put("checking", it), words).empty })
    }

    /** What never changes comes first: connecting doesn't help there. */
    @Test fun whyItCannotBeDeletedSaysWhatLastsFirst() {
        fun why(name: String): String? {
            val input = JSONObject(case(name).getJSONObject("input").toString()).put("can_erase", JSONArray()).put("status", "offline")
            return aside(input, input.getJSONObject("view").put("checking", true)).cards.single().whyNot
        }
        assertEquals("Can't be deleted forever: it created members.", why("a remap that created members"))
        assertEquals("Can't be deleted forever: its edits were already handled.", why("a remap whose edits were handled"))
        assertNull("nothing to say, connected or not", why("a restored switch"))
        assertEquals("Connect to your server to delete forever.", why("a remap that can be deleted"))
    }

    /** Core can't say `paused` yet: these two are made by hand from its answers. */
    @Test fun android_held_place_and_trash_while_paused() {
        val input = JSONObject(case("a remap that can be deleted").getJSONObject("input").toString())
        input.getJSONObject("view").put("paused", true)
        val section = aside(input)
        assertEquals(listOf("Held changes are paused on your server. What you chose here is saved and sent when it goes on."), section.banners)
        val row = section.cards.single()
        assertEquals(listOf("Delete forever"), row.more)
        assertTrue("greyed out, and nothing else is", row.eraseOff && !row.disabled)
        assertEquals(HeldUi.PAUSED, HeldUi.said("Restore", live = true, paused = true))
        on("a switch, both heirs, beside someone", trash = false) { desk, app ->
            app.view = JSONObject(app.view.toString()).put("paused", true)
            desk.show(app.view, app.now)
            val card = desk.cards.single()
            desk.press("Place this change", card, listOf(card))
            desk.confirm()
            assertEquals("placing goes on", 1, app.written.size)
            assertEquals(HeldUi.PAUSED, desk.now.said)
        }
    }

    @Test fun trashIsQuietWithoutAnyAndCanBeSearched() {
        assertTrue(HeldUi.trash(JSONObject("""{"on":false}"""), HeldWords({ it }, date = { "" })).let { it.cards.isEmpty() && it.banners.isEmpty() })
        val input = case("a remap that can be deleted").getJSONObject("input")
        val broken = JSONObject(input.getJSONObject("view").toString()).put("quarantined", true)
        assertEquals(listOf(HeldUi.QUARANTINED), aside(input, broken).banners)
        val offline = HeldUi.trash(broken, words(input), live = false).cards.single()
        assertTrue("the banner says why nothing works, and connecting doesn't help", offline.disabled && offline.whyNot == null)
        val row = aside(input).cards.single()
        for (word in listOf("remap", "kit", "phone", "")) assertTrue(word, row.matches(word))
        assertFalse(row.matches("nothing like it"))
        // the screens: Trash asks core through the same desk, and says nothing is there only when nothing is
        val ui = File(requireNotNull(System.getProperty("chorus.manifest"))).parentFile!!.resolve("kotlin/garden/vayne/chorus/ui")
        val trash = ui.resolve("Trash.kt").readText()
        assertTrue("rememberHeld(chorus, model, trash = true" in trash)
        assertTrue("HeldUi.trashEmpty(LocalHeldView.current, aside.screen.section, held.isNotEmpty() || all.isNotEmpty())" in trash)
        assertTrue("PlaceHeldDrawer(" in ui.resolve("WaitingForYou.kt").readText())
        assertFalse("who it was is asked by HeldPlace alone", "heirs" in ui.resolve("PlaceHeldDrawer.kt").readText())
    }
}
