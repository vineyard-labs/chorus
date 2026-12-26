package garden.vayne.chorus.data

import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import uniffi.chorus_ffi.CoreReplica

/** "Waiting for you": what core's heldView becomes on the tab, over the front, in Notifications and on the cards (IDENTITY §8.5). */
class HeldUiTest {
    @Test fun heldLayersDoNotShowIds() {
        val layers = listOf(FrontLayer("mine", "My layer", 0, false), FrontLayer("old", "Old", 1, true))
        val model = Model(emptyList(), emptyList(), emptyMap(), emptyList(), null, emptyList(),
            namedFronts = NamedFronts("{}", layers, emptyMap(), emptyMap()))
        val words = garden.vayne.chorus.ui.heldWords(model, null)
        assertEquals(listOf("My layer", "Removed layer", "Removed layer"), listOf("mine", "old", "unknown").map(words.layer))
        assertEquals("Fronting", garden.vayne.chorus.ui.heldWords(Model.Empty, null).layer("front"))
    }

    @Test fun onlyCompleteEvidenceCanSayDeleted() {
        fun result(flags: String) = HeldUi.became(HeldUi.APPLY, JSONObject(flags), setOf("a"))
        assertNull(result("""{"on":false,"checking":false,"outcomes":{}}"""))
        assertNull(result("""{"on":true,"quarantined":true}"""))
        assertNull(result("""{"on":true,"checking":true}"""))
        assertEquals(HeldUi.ERASED_ELSEWHERE, result("""{"on":true}"""))
    }

    private fun JSONObject.optional(key: String) = if (isNull(key)) null else getString(key)
    private fun JSONObject.strings() = keys().asSequence().associateWith { getString(it) }

    private fun words(input: JSONObject): HeldWords {
        val names = input.getJSONObject("names").strings()
        val dates = input.getJSONObject("dates").strings()
        return HeldWords({ names.getValue(it) }, devices = input.getJSONObject("devices").strings(), date = { dates.getValue("$it") }, time = { "$it" })
    }

    /** `input.view`, with what `input.repeat` stands for written out. */
    private fun view(input: JSONObject): JSONObject {
        val view = JSONObject(input.getJSONObject("view").toString())
        val repeat = input.optJSONObject("repeat") ?: return view
        for (n in 1..repeat.getInt("times")) {
            val item = JSONObject(repeat.getJSONObject("item").toString().replace("sw-n", "sw-$n"))
            val op = JSONObject(repeat.getJSONObject("op").toString().replace("sw-n", "sw-$n"))
            for ((part, empty) in listOf("items" to JSONArray(), "ops" to JSONObject(), "outcomes" to JSONObject())) if (!view.has(part)) view.put(part, empty)
            view.getJSONArray("items").put(item)
            view.getJSONObject("ops").put("sw-$n", op)
            view.getJSONObject("outcomes").put("sw-$n", JSONObject().put("state", "waiting"))
        }
        return view
    }

    private fun cases() = JSONObject(File(System.getProperty("chorus.fixtures"), "identity/held/ui_cards.json").readText()).rowsOf("cases")

    private fun section(input: JSONObject) = HeldUi.section(view(input), words(input), input.idsOf("can_erase").toSet())

    @Test fun android_held_ui_cards_fixture_conformance() {
        val cases = cases()
        assertTrue(cases.size >= 25)
        cases.forEach { case ->
            val name = case.getString("name")
            val input = case.getJSONObject("input")
            val expect = case.getJSONObject("expect")
            val got = section(input)
            assertEquals(name, expect.idsOf("banners"), got.banners)
            assertEquals(name, expect.optional("empty"), got.empty)
            val bulk = expect.optJSONObject("bulk")
            if (expect.has("bulk")) assertEquals(name, bulk?.let { HeldBulk(it.getBoolean("apply_all"), it.optional("note")) }, got.bulk)
            expect.optJSONArray("groups")?.let {
                val groups = expect.rowsOf("groups")
                assertEquals(name, groups.map { it.getString("device") to it.optional("apply") }, got.groups.map { it.device to it.apply })
                groups.zip(got.groups).forEach { (want, have) ->
                    val cards = want.rowsOf("cards")
                    assertEquals(name, cards.map { it.getString("op_id") }, have.cards.map { it.opId })
                    cards.zip(have.cards).forEach { (w, h) ->
                        assertEquals(name, w.idsOf("reasons"), h.reasons)
                        assertEquals(name, w.idsOf("actions"), h.actions)
                        assertEquals(name, w.idsOf("more"), h.more)
                        assertEquals(name, w.getBoolean("disabled"), h.disabled)
                        assertEquals(name, w.optBoolean("deleting"), h.deleting)
                        assertEquals(name, w.optional("problem"), h.problem)
                    }
                }
            }
            expect.optJSONArray("presses")?.let { expect.rowsOf("presses").forEach { press(name, it, input, got) } }
        }
    }

    private fun press(name: String, press: JSONObject, input: JSONObject, got: HeldSection) {
        val label = press.getString("press")
        val at = "$name: $label"
        val ids = input.idsOf("op_ids").iterator()
        val card = got.cards.firstOrNull { it.opId == press.optString("op_id") }
        val group = got.groups.firstOrNull { it.apply == label }
        // the desk takes none that is being deleted
        val open = got.cards.filter { !it.deleting }
        val asks = when (label) {
            HeldUi.SET_ASIDE -> card!!.aside
            HeldUi.UP_TO -> HeldUi.upToAsk(card!!)
            HeldUi.DISCARD_ALL -> HeldUi.DISCARD_ASK
            else -> null
        }
        assertEquals(at, press.idsOf("confirm").ifEmpty { null }, asks?.takeIf { label != HeldUi.SET_ASIDE }?.let { listOf(it.title) + it.lines })
        assertEquals(at, press.optJSONObject("sheet")?.let { HeldQuestion(it.getString("title"), it.idsOf("lines"), it.idsOf("choices")) },
            asks?.takeIf { label == HeldUi.SET_ASIDE })
        val ops = when {
            label == HeldUi.APPLY -> HeldUi.apply(listOf(card!!), ids::next)
            label == HeldUi.SET_ASIDE -> HeldUi.setAside(listOf(card!!), ids::next, release = press.optInt("choice") == 1)
            label == HeldUi.UP_TO -> {
                val large = card!!.copy(upTo = List(64) { card.upTo.first() })
                assertEquals("Too many switches to move to Trash in one go.",
                    runCatching { HeldUi.applyUpTo(large) { error("allocated an id") } }.exceptionOrNull()?.message)
                HeldUi.applyUpTo(card, ids::next)
            }
            label == HeldUi.APPLY_ALL -> HeldUi.apply(open, ids::next)
            label == HeldUi.DISCARD_ALL -> HeldUi.setAside(open, ids::next)
            else -> HeldUi.apply(group!!.cards, ids::next)
        }
        val written = JSONArray(ops.map { it.json("acct") })
        assertTrue("$at: $written", press.getJSONArray("ops").similar(written))
        press.optional("toast").let { if (it != null) assertEquals(at, it, HeldUi.said(label, live = input.getString("status") == "live")) }
    }

    @Test fun android_held_badge_and_notification() {
        cases().forEach { case ->
            val name = case.getString("name")
            val input = case.getJSONObject("input")
            val expect = case.getJSONObject("expect")
            val view = view(input)
            val n = HeldUi.waiting(view).size
            assertEquals(name, expect.optional("badge"), HeldUi.badge(n))
            assertEquals(name, expect.optional("badge_label"), HeldUi.badgeLabel(n))
            assertEquals(name, expect.optional("front_banner"), HeldUi.frontBanner(n))
            assertEquals(name, expect.optional("remap_banner"), waitingRemapsLine(waitingRemaps(view)))
            assertEquals(name, expect.optional("notification"), HeldUi.notification(view, words(input)))
        }
        // a device without a name of its own
        fun from(device: Any, me: String?) = HeldUi.notification(JSONObject("""{"on":true,"outcomes":{"a":{"state":"waiting"}},"ops":{"a":{}}}""")
            .also { it.getJSONObject("ops").getJSONObject("a").put("device_id", device) }, HeldWords({ it }, me = me, date = { "" }))
        assertEquals("1 change from this device is waiting for you", from("d1", "d1"))
        assertEquals("1 change from another device is waiting for you", from("d2", "d1"))
        assertEquals("1 change from another device is waiting for you", from(JSONObject.NULL, null))

        // the bar and the wide screen's rail; every row that says something waits also leads there
        val app = src().resolve("MainActivity.kt").readText()
        assertEquals(2, Regex("""WaitingBadge\(waiting\)""").findAll(app).count())
        assertEquals("the name of the tab says it too, in both", 2, Regex("""HeldUi\.badgeLabel\(waiting\)""").findAll(app).count())
        assertEquals("Fronting and Notifications", 2, Regex("""onWaiting = openWaiting""").findAll(app).count())
        assertEquals("the remap list, from a profile and from Members", 2, Regex("""LocalHeldReview provides openWaiting""").findAll(app).count())

        // one row under Needs you, counted once, never read; the last read of the others stays
        fun row(line: String?) = Inbox.heldRow(line, 500)
        assertNull(row(null))
        val held = requireNotNull(row("2 changes are waiting for you"))
        assertEquals(listOf("held", "system", "2 changes are waiting for you"), listOf(held.kind, held.category, held.title))
        assertTrue(held.needsYou && held.untimed && held.detail == null && held.quote == null && held.actor == null)
        assertEquals("Needs you", Inbox.section(held, 0))
        val note = InboxItem("n", "mention", "mentions", "mentions", 900, "Kit", "Kit mentioned you")
        try {
            Inbox.forget()
            Inbox.held("a1", null)
            assertNull("nothing waits: as if it had never been asked", Inbox.state.value)
            Inbox.held("a1", held)
            assertEquals("also on a start without a connection", listOf(held), Inbox.of("a1"))
            assertNull("the widget still has the server to ask", Inbox.messages("a1"))
            Inbox.read("a1", listOf(note))
            assertEquals("a read of the others keeps it", listOf(held, note), Inbox.of("a1"))
            assertEquals(2, Inbox.unread(Inbox.of("a1")!!, InboxRead(), null))
            assertEquals(1, Inbox.unread(Inbox.of("a1")!!, InboxRead(until = 1_000), null))
            assertEquals("the widget counts messages only", listOf(note), Inbox.messages("a1"))
            Inbox.held("a1", null)
            assertEquals(listOf(note), Inbox.of("a1"))
            Inbox.held("a1", held)
            Inbox.read("a2", emptyList())
            assertEquals("never in another account", emptyList<InboxItem>(), Inbox.of("a2"))
            Inbox.forget()
            assertNull(Inbox.messages("a2"))
        } finally { Inbox.forget() }
        val widget = src().resolve("widget/UnreadWidget.kt").readText()
        assertFalse("nor does it take what waits for a read of the server", widget.contains("Inbox.of("))
        assertTrue(app.contains("LaunchedEffect(told, unreadReader) { if (told != null)"))
    }

    @Test fun cap_off_no_badge_section_or_banner() {
        val off = JSONObject("""{"on":false,"checking":false,"quarantined":false,"paused":false,"waiting_remaps":0,"items":[],"outcomes":{},"ops":{}}""")
        // even with something in it: without held review nothing shows
        val odd = JSONObject("""{"on":false,"checking":true,"quarantined":true,"paused":true,"items":[],"outcomes":{"a":{"state":"waiting"}},"ops":{"a":{"at":1}}}""")
        for (view in listOf(null, JSONObject(), off, odd)) {
            assertEquals(emptyList<String>(), HeldUi.waiting(view))
            assertNull(HeldUi.notification(view, HeldWords({ it }, date = { "" })))
            val section = HeldUi.section(view, HeldWords({ it }, date = { "" }))
            assertFalse("$view", section.appears(linked = true))
            assertEquals(HeldSection(emptyList(), null, null, emptyList(), false), section)
        }
        assertNull(HeldUi.badge(0)); assertNull(HeldUi.badgeLabel(0)); assertNull(HeldUi.frontBanner(0)); assertNull(Inbox.heldRow(null, 0))
        // the cap itself is asked nowhere here: only core's answer
        val src = src()
        for (file in listOf("data/HeldUi.kt", "ui/WaitingForYou.kt", "ui/History.kt", "ui/Home.kt", "ui/Notifications.kt", "MainActivity.kt"))
            assertFalse(file, src.resolve(file).readText().contains("mayWrite"))
        CoreReplica.restoreRecords(ReplicaKit.DEVICE, ReplicaKit.NODE, ReplicaKit.meta(cursors = mapOf(SCOPE to 0)), "[]", "").use { r ->
            assertEquals(emptyList<String>(), HeldUi.waiting(JSONObject(r.heldView())))
            assertFalse(HeldUi.section(JSONObject(r.heldView()), HeldWords({ it }, date = { "" })).appears(linked = true))
        }
    }

    private fun src() = requireNotNull(File(requireNotNull(System.getProperty("chorus.manifest"))).parentFile).resolve("kotlin/garden/vayne/chorus")

    /** Step 10 gives the fixtures this state; core can't say it yet. */
    @Test fun aPausedServerKeepsTheAnswersAndDeletesNothing() {
        val input = cases().first { it.getString("name") == "a remap beside another remap" }.getJSONObject("input")
        val paused = view(input).put("paused", true)
        val section = HeldUi.section(paused, words(input), input.idsOf("can_erase").toSet())
        assertEquals(listOf("Held changes are paused on your server. What you chose here is saved and sent when it goes on."), section.banners)
        val card = section.cards.single()
        assertFalse("Apply and Set aside can be pressed", card.disabled)
        assertEquals(listOf("Apply", "Set aside"), card.actions)
        assertTrue("Delete forever can't", card.eraseOff)
        assertEquals(1, HeldUi.badge(HeldUi.waiting(paused).size)!!.toInt())
        assertFalse(section(input).cards.single().eraseOff)
        assertEquals("what was chosen is not applied yet", section.banners.single(), HeldUi.said(HeldUi.APPLY, live = true, paused = true))
        assertEquals("the server had it before it paused", "Applied.", HeldUi.became(HeldUi.APPLY, JSONObject("""{"paused":true,"outcomes":{"a":{"state":"applied"}}}"""), setOf("a")))
        // with the server's own evidence broken nothing can be chosen, so nothing is promised about it
        val both = HeldUi.section(view(input).put("paused", true).put("quarantined", true), words(input))
        assertEquals(listOf("Held changes need a repair on your server. Ask whoever runs it. Your own front history still works here."), both.banners)
        assertTrue(both.cards.single().disabled)
        // nothing waits: that much is known, and it is no reason for a section
        val none = HeldUi.section(JSONObject("""{"on":true,"paused":true,"items":[],"outcomes":{},"ops":{}}"""), words(input))
        assertFalse(none.appears(linked = false))
        assertEquals("Nothing waiting for you.", none.empty)
    }

    @Test fun theSectionShowsForCardsARepairOrALink() {
        fun at(name: String) = section(cases().first { it.getString("name") == name }.getJSONObject("input"))
        assertTrue(at("offline").appears(linked = false))
        assertTrue(at("the server's evidence is broken").appears(linked = false))
        assertTrue(HeldUi.section(JSONObject("""{"on":true,"quarantined":true}"""), HeldWords({ it }, date = { "" })).appears(linked = false))
        assertFalse("not for checking alone, or it would come and go at every start", at("still checking").appears(linked = false))
        assertTrue(at("still checking").appears(linked = true))
        assertFalse(at("nothing waits").appears(linked = false))
        assertTrue(at("nothing waits").appears(linked = true))
        // after a press the focus goes to the next card, else to the heading
        assertEquals("c", HeldUi.focusAfter(listOf("a", "b", "c"), setOf("b"), listOf("a", "c")))
        assertNull(HeldUi.focusAfter(listOf("a", "b"), setOf("b"), listOf("a")))
        assertNull(HeldUi.focusAfter(listOf("a", "b"), setOf("a", "b"), emptyList()))
        assertEquals("Applied.", HeldUi.became(HeldUi.APPLY_ALL, JSONObject("""{"outcomes":{"a":{"state":"applied"}}}"""), setOf("a")))
        assertEquals("Set aside in Trash.", HeldUi.became(HeldUi.SET_ASIDE, JSONObject("""{"outcomes":{"a":{"state":"trash"}}}"""), setOf("a")))
        assertEquals("nothing is claimed before the server has it", "Saving…", HeldUi.said(HeldUi.SET_ASIDE, live = true))
        assertEquals("Saved on this device. Your server checks it when you're online.", HeldUi.said(HeldUi.APPLY, live = false))
    }

    /** Asked again at the press, "Delete forever" can turn out to be too late (M7). */
    @Test fun deletingTooLateSaysWhyAndNeverMoreThanIsKnown() {
        fun view(state: String, checking: Boolean = false) = JSONObject("""{"on":true,"checking":$checking,"outcomes":{"x":{"state":"$state"}}}""")
        assertEquals("It became part of your history on another device.", HeldUi.notErased(view("applied"), "x", live = true))
        assertEquals("Connect to your server to delete forever.", HeldUi.notErased(view("waiting", checking = true), "x", live = false))
        assertEquals("Checking with your server.", HeldUi.notErased(view("waiting", checking = true), "x", live = true))
        assertNull("set aside elsewhere: no claim about their history", HeldUi.notErased(view("trash"), "x", live = true))
        assertEquals("placed is part of it too", HeldUi.NOT_ERASED, HeldUi.notErased(view("replaced"), "x", live = true))
        // every item of it, all or none
        val two = JSONObject("""{"on":true,"outcomes":{"x":{"state":"waiting"}},"ops":{"x":{"at":4}},
            "items":[{"item_id":"held:x#lineage","op_id":"x","reason":"lineage"},{"item_id":"held:x#unsettled","op_id":"x","reason":"unsettled"}]}""")
        val words = HeldWords({ it }, date = { "" })
        assertEquals(emptyList<String>(), HeldUi.section(two, words, setOf("held:x#lineage")).cards.single().erase)
        val card = HeldUi.section(two, words, setOf("held:x#lineage", "held:x#unsettled")).cards.single()
        var n = 0
        assertEquals(listOf("held:x#lineage", "held:x#unsettled"), HeldUi.erase(card) { "o${n++}" }.map { it.payload.getString("review_id") })
        assertEquals(4L, HeldUi.newest(two))
    }

    @Test fun aCardSaysWhatTheChangeWas() {
        val words = HeldWords({ it.replaceFirstChar(Char::uppercase) }, layer = { if (it == "front") "Fronting" else "Co-conscious" },
            front = { if (it == "work") "Work" else null }, devices = mapOf("d" to "Phone"), date = { "day $it" }, time = { "time $it" })
        fun card(op: String, item: String = """{"reason":"late","detail":[]}""", more: String = "", remaps: List<JSONObject> = emptyList()): HeldCard {
            val view = JSONObject("""{"on":true,"outcomes":{"x":{"state":"waiting"}},"ops":{"x":$op$more}}""")
            view.put("items", JSONArray().put(JSONObject(item).put("op_id", "x").put("item_id", "held:x")))
            return HeldUi.section(view, words, remaps = remaps).cards.single()
        }
        fun entry(id: String, layer: String = "front") = """{"subject_type":"member","subject_id":"$id","layer_id":"$layer"}"""
        fun front(change: String, entity: String = "acct") = """{"id":"x","kind":"front.change","entity_id":"$entity","device_id":"d","at":7,"change":$change,"payload":{}}"""
        val two = """{"action":"switch","entries":[${entry("kit")},${entry("fern", "cocon")}]}"""
        assertEquals("Switch to Kit (Fronting) and Fern (Co-conscious)", card(front(two)).title)
        assertEquals("Phone · time 7", card(front(two)).meta)
        assertEquals("Phone · Work · time 7", card(front(two, "work")).meta)
        assertEquals("Switch to no one", card(front("""{"action":"switch","entries":[]}""")).title)
        assertEquals("Add Kit (Fronting)", card(front("""{"action":"add","entry":${entry("kit")}}""")).title)
        assertEquals("Remove Kit", card(front("""{"action":"remove","subject_type":"member","subject_id":"kit"}""")).title)
        assertEquals("Move Kit to Co-conscious", card(front("""{"action":"update","subject_type":"member","subject_id":"kit","layer_id":"cocon"}""")).title)
        assertEquals("Change Kit", card(front("""{"action":"update","subject_type":"member","subject_id":"kit","layer_id":null}""")).title)
        assertEquals("the corrected change, not the one first written", "Switch to Fern (Fronting)",
            card(front(two), """{"reason":"lineage","heirs":{},"detail":["kit"],"change":{"action":"switch","entries":[${entry("fern")}]}}""").title)

        fun remap(edits: String = "", trash: String = "", until: String = "null") = """{"id":"x","kind":"remap.create","entity_id":"r","device_id":null,"at":7,
            "payload":{"effective_at":3,"until_at":$until,"entries":[{"id":"e","from":["kit"],"mode":"replaced","to":["kb","kc"]}],
            "plan":{"edits":[$edits],"trash":[$trash]}},"unpacked":[]}"""
        card(remap()).let { c ->
            assertEquals("Remap from time 3", c.title)
            assertEquals(listOf("Kit → Kb and Kc · " + ChangeMode.replaced.label), c.changes)
            assertEquals("Another device · time 7", c.meta)
            assertNull(c.plan)
        }
        assertEquals("Remap from time 3 until time 9", card(remap(until = "9")).title)
        val archive = """{"kind":"member.archive","entity_id":"kit","payload":{}}"""
        val handle = """{"kind":"handle.move","entity_id":null,"payload":{"handle":"kit","from":"kit","to":"kb"}}"""
        val group = """{"kind":"group.add_member","entity_id":"moth","payload":{"member_id":"kb"}}"""
        card(remap("$archive,$handle,$group", "\"s\"")).let { c ->
            assertEquals("Also: archive Kit, move @kit to Kb, add Kb to Moth, move 1 switch to Trash.", c.plan)
            assertEquals("all of it is on the card", emptyList<String>(), c.planAll)
        }
        card(remap("$archive,$archive,$handle,$group", "\"s\",\"t\"")).let { c ->
            assertEquals("Also: 2 archives, 1 handle move, 1 group change, 2 switches to Trash.", c.plan)
            assertEquals(5, c.planAll.size)
        }
        fun reverse(on: Boolean) = """{"id":"x","kind":"remap.reverse","entity_id":"r","device_id":"d","at":7,"payload":{"reversed":$on}}"""
        val row = JSONObject("""{"id":"r","effective_at":3}""")
        assertEquals("Reverse remap from day 3", card(reverse(true), remaps = listOf(row)).title)
        assertEquals("Apply remap from day 3", card(reverse(false), remaps = listOf(row)).title)
        assertEquals("a remap that waits too", "Reverse remap from day 4", card(reverse(true),
            more = ""","y":{"id":"y","kind":"remap.create","entity_id":"r","payload":{"effective_at":4,"entries":[]}}""").title)
        assertEquals("Reverse a remap", card(reverse(true)).title)

        // two remaps that clash over whom this one makes: whom core says, in this one's order, and nobody where that is over
        val other = ""","o":{"id":"o","kind":"remap.create","entity_id":"r2","payload":{"effective_at":4,"entries":[{"id":"f","from":["kc"],"mode":"replaced","to":["moss"]}]}}"""
        assertEquals(listOf("Sent offline at the same time as another remap touching Kc."), card(remap(), """{"reason":"late","detail":["o"],"over":{"o":["kc"]}}""", other).reasons)
        assertEquals(listOf("Sent offline at the same time as another remap touching Kit and Kc."), card(remap(), """{"reason":"late","detail":["o"],"over":{"o":["kc","kit"]}}""", other).reasons)
        assertEquals(listOf("Sent offline at the same time as another remap."), card(remap(), """{"reason":"late","detail":["o"],"over":{"o":[]}}""", other).reasons)

        // a switch that names somebody who reads as Kit since; one that is set aside is in Trash and counts no more
        val clash = ""","s":{"id":"s","kind":"front.change","entity_id":"acct","change":{"action":"add","entry":${entry("old")}},"retracted":false}"""
        val late = """{"reason":"late","detail":["s"],"over":{"s":["kit"]}}"""
        assertEquals(listOf("Sent offline for day 3, before 1 switch naming Kit."), card(remap(), late, clash).reasons)
        val view = JSONObject("""{"on":true,"items":[{"item_id":"held:x","op_id":"x","reason":"late","detail":["s"]}],
            "outcomes":{"x":{"state":"waiting"},"s":{"state":"trash"}},"ops":{"x":${remap()}$clash}}""")
        assertEquals(listOf("Waiting for your review before applying."), HeldUi.section(view, words).cards.single().reasons)
        assertEquals(emptyList<String>(), HeldUi.section(view, words).cards.single().more)
        // only core's answer makes a card: an item alone doesn't, and a change whose content is not here still waits
        assertEquals(emptyList<HeldCard>(), HeldUi.section(JSONObject(view.toString()).put("outcomes", JSONObject()), words).cards)
        assertEquals("A change", HeldUi.section(JSONObject("""{"on":true,"outcomes":{"x":{"state":"waiting"}}}"""), words).cards.single().title)
    }

    /** Going offline publishes no new model, and "Nothing waiting for you." would stay (the orchestrator's note on S0). */
    @Test fun aNewStatusAsksCoreAgain() = runBlocking {
        val model = MutableStateFlow("m1")
        val status = MutableStateFlow(Status.Live)
        var answer: JSONObject? = JSONObject().put("n", 1)
        val seen = ArrayList<Int>()
        val job = launch(Dispatchers.Unconfined) { HeldUi.watch(model, status) { answer }.collect { seen += it!!.optInt("n") } }
        answer = JSONObject().put("n", 2); status.value = Status.Offline
        answer = JSONObject().put("n", 3); model.value = "m2"
        assertEquals(listOf(1, 2, 3), seen)
        model.value = "a chat message"; model.value = "another one"
        assertEquals("the same answer is not given again", listOf(1, 2, 3), seen)
        // no replica any more: nothing waits, rather than what the last account had
        answer = null; status.value = Status.SignedOut
        assertEquals(listOf(1, 2, 3, 0), seen)
        job.cancel()
        // one reader for every screen, and it is this one
        val readers = src().walkTopDown().filter { it.extension == "kt" && it.readText().contains("HeldUi.watch(") }.map { it.name }.toList()
        assertEquals(listOf("MainActivity.kt"), readers)
        assertTrue(src().resolve("MainActivity.kt").readText().contains("HeldUi.watch(chorus.model, chorus.status)"))
    }

    // ── with the real core ──

    private val scope get() = SCOPE
    private fun uuid(n: Int) = "0192f8c2-0000-7000-8000-0000000003%02d".format(n)
    private val turnOn = uuid(1)
    private val first = uuid(2)
    private val late = uuid(3)

    private fun op(id: String, seq: Int, device: String, kind: String, entity: String?, payload: JSONObject, seen: Int = seq - 1): JSONObject =
        CoreReplica.restore("w$seq", (90 + seq).toUInt(), "", "", "").use { r ->
            val n = JSONObject().put("kind", kind).put("scope", scope).put("entity_id", entity ?: JSONObject.NULL).put("payload", payload)
                .put("member_id", JSONObject.NULL).put("user_time", JSONObject.NULL)
            JSONObject(r.create(n.toString(), """{"now":${seq * 1000}}""", ByteArray(10) { seq.toByte() })).getJSONObject("op")
                .put("id", id).put("seq", seq).put("account_id", ReplicaKit.ME).put("device_id", device).put("seen_seq", seen)
                .put("received_at", seq * 1000).put("occurred_at", seq * 1000)
        }

    private fun remap(to: String) = JSONObject("""{"effective_at":1000,"scope":"partial","visibility":{"mode":"private"},"companion_ids":[],
        "entries":[{"id":"${uuid(20)}","from":["${uuid(11)}"],"to":["$to"],"mode":"replaced","past":"heirs","counts":"merged","handles":"keep"}]}""")

    /** Held review turned on, then two remaps of one member written at the same time: the second waits. */
    private fun log() = listOf(
        op(turnOn, 1, "pc", "pref.set", null, JSONObject().put("device", "").put("key", "identity.holds_on").put("value", true)),
        op(first, 2, "tablet", "remap.create", uuid(21), remap(uuid(12))),
        op(late, 3, "phone", "remap.create", uuid(22), remap(uuid(13)), seen = 1))

    /** What the server says of [ops]: the one item it held, and how far it read. */
    private fun evidence(ops: List<JSONObject>) = JSONObject().put("t", "held_evidence").put("snapshot", "s${ops.size}").put("chunk", 0)
        .put("head", JSONObject().put("account_id", ReplicaKit.ME).put("epoch", "e1").put("covered", ops.size).put("through_seq", ops.size)
            .put("t_held_op", turnOn).put("t_held", 1))
        .put("items", JSONObject().put("held:$late", JSONObject().put("op_id", late).put("kind", "remap.create").put("reason", "late")
            .put("detail", JSONArray().put(first)).put("decided_by", late))).toString()

    private fun CoreReplica.take(ops: List<JSONObject>, from: Int) {
        onFrameRecords(evidence(ops), 6_000)
        onFrameRecords(ReplicaKit.page(scope, ops.size, *ops.drop(from).map { it.toString() }.toTypedArray()), 6_000)
    }

    private fun online(node: Int): CoreReplica = CoreReplica.restoreRecords("d$node", node.toUInt(), ReplicaKit.meta(cursors = mapOf(scope to 0)), "[]", "").also { r ->
        r.setCaps("""["ident2","ident3"]""")
        r.connect(ReplicaKit.CLOCK, "tok")
        r.onFrameRecords(JSONObject(ReplicaKit.welcome("e1", false, listOf(scope))).put("enabled_caps", JSONArray(listOf("ident2", "ident3"))).toString(), 5_000)
    }

    private fun CoreReplica.section() = JSONObject(heldView()).let { v ->
        val items = v.rowsOf("items").map { it.getString("item_id") }
        HeldUi.section(v, HeldWords({ mapOf(uuid(11) to "Kit", uuid(12) to "Moss", uuid(13) to "Kb")[it] ?: it }, devices = mapOf("phone" to "Phone"),
            date = { "3 Nov" }), items.filter(::canEraseHeld).toSet())
    }

    @Test fun cold_offline_start_shows_waiting() {
        val rows = HashMap<String, JSONObject>()
        val (meta, hlc) = online(10).use { r ->
            r.take(log(), 0)
            assertEquals(1, r.section().cards.size)
            JSONObject(r.takeRecordChanges()).let { p ->
                p.rowsOf("ops").forEach { rows[it.getString("id")] = it }
                p.getString("meta_json") to p.get("hlc_last").toString()
            }
        }
        // the app starts again with no connection: nobody has said the cap is granted
        val saved = JSONArray(rows.values.map { JSONObject(it.getString("json")) }).toString()
        CoreReplica.restoreRecords("d10", 10u, meta, saved, hlc).use { r ->
            val view = JSONObject(r.heldView())
            assertEquals(listOf(late), HeldUi.waiting(view))
            assertEquals("Fronting, 1 waiting for you", HeldUi.badgeLabel(HeldUi.waiting(view).size))
            assertEquals(1, waitingRemaps(view))
            val section = r.section()
            assertEquals("the list may be short, and says so", listOf(CHECKING_HELD), section.banners)
            assertNull(section.empty)
            val card = section.cards.single()
            assertEquals("Phone", section.groups.single().device)
            assertEquals(listOf("Sent offline at the same time as another remap touching Kit."), card.reasons)
            assertEquals("deleting for good needs the server", emptyList<String>(), card.more)
            // an answer is written, and shows at once
            var n = 60
            r.createBatch(JSONArray(HeldUi.setAside(listOf(card), { uuid(n++) }).map { it.json(ReplicaKit.ME) }).toString(), """{"now":7000,"tz_offset_min":0}""")
            assertEquals(1uL, r.pendingCount())
            assertEquals(emptyList<HeldCard>(), r.section().cards)
            assertNull("still no promise that nothing waits", r.section().empty)
        }
    }

    /** Core counts an erase only once the server has done it: until then the change is listed as before, and says that it
     * was asked for. So nothing may be said to be deleted at the press. */
    @Test fun aChangeBeingDeletedIsStillListed() {
        online(10).use { r ->
            r.take(log(), 0)
            val before = JSONObject(r.heldView()).toString()
            var n = 70
            val card = HeldUi.section(JSONObject(before), HeldWords({ it }, date = { "" }), setOf("held:$late")).cards.single()
            val ops = HeldUi.erase(card) { uuid(n++) }
            assertEquals(listOf("erase"), ops.map { it.payload.getString("resolution") })
            r.createUnit(JSONArray(ops.map { it.json(ReplicaKit.ME) }).toString(), """{"now":7000,"tz_offset_min":0}""")
            assertEquals("pending", r.opStatus(ops.single().id))
            val after = JSONObject(r.heldView())
            assertTrue("so it says after a start too", HeldUi.section(after, HeldWords({ it }, date = { "" })).cards.single().deleting)
            assertEquals("""{"refused":null}""", after.getJSONObject("ops").getJSONObject(late).remove("erase").toString())
            assertEquals(before, after.toString())
        }
        // the screen's own state lives in the desk, over a rotation too
        val screen = src().resolve("ui/WaitingForYou.kt").readText()
        assertTrue(screen.contains("if (!host.isChangingConfigurations) desk.leave()"))
        assertTrue(screen.contains("if (to.top) list.scrollToItem(0)"))
        assertEquals("only through the desk", 1, Regex("""chorus\.save(Remap|Held)\(""").findAll(screen).count())
        val app = src().resolve("MainActivity.kt").readText()
        assertTrue("left by Back too", app.contains("LaunchedEffect(tab) { if (tab != Tab.History) historyWaiting = 0L }"))
    }

    @Test fun two_devices_answering_differently_converge() {
        for (appliedLast in listOf(true, false)) {
            val a = online(10)
            val b = online(11)
            val log = log().toMutableList()
            for (r in listOf(a, b)) r.take(log, 0)
            assertEquals(a.section(), b.section())
            fun write(r: CoreReplica, op: Int, now: Int, ops: (HeldCard, () -> String) -> List<RemapOp>): JSONObject {
                r.takeRecordChanges()
                r.createBatch(JSONArray(ops(r.section().cards.single()) { uuid(op) }.map { it.json(ReplicaKit.ME) }).toString(), """{"now":$now,"tz_offset_min":0}""")
                return JSONObject(r.takeRecordChanges()).rowsOf("ops").map { JSONObject(it.getString("json")) }.single { it.getString("id") == uuid(op) }
            }
            // neither has seen the other's answer; the later one counts, whichever reaches the server first
            val apply = write(a, 40, if (appliedLast) 9_000 else 8_000) { c, next -> HeldUi.apply(listOf(c), next) }
            val aside = write(b, 41, if (appliedLast) 8_000 else 9_000) { c, next -> HeldUi.setAside(listOf(c), next) }
            for (r in listOf(a, b)) assertEquals("the card goes where it was answered", emptyList<HeldCard>(), r.section().cards)
            log += listOf(apply.put("device_id", "d10"), aside.put("device_id", "d11")).mapIndexed { i, o ->
                o.put("seq", 4 + i).put("account_id", ReplicaKit.ME).put("received_at", 9_500).put("occurred_at", 9_500)
            }
            for (r in listOf(a, b)) r.take(log, 3)
            val states = listOf(a, b).map { JSONObject(it.heldView()).getJSONObject("outcomes").getJSONObject(late).getString("state") }
            assertEquals(List(2) { if (appliedLast) "applied" else "trash" }, states)
            assertEquals(a.section(), b.section())
            assertEquals(0, HeldUi.waiting(JSONObject(a.heldView())).size)
            a.close(); b.close()
        }
    }

    private companion object {
        const val SCOPE = "account:${ReplicaKit.ME}"
    }
}
