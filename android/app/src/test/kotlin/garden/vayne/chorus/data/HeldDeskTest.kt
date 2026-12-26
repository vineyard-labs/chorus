package garden.vayne.chorus.data

import java.io.File
import kotlinx.coroutines.runBlocking
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

/** What a press on "Waiting for you" does (IDENTITY §8.5): checked, written, refused and said, without a screen. */
class HeldDeskTest {
    @Test fun dismissRefreshesTheHeldDesk() {
        val chorus = File("src/main/kotlin/garden/vayne/chorus/data/Chorus.kt").readText()
        val dismiss = chorus.substringAfter("suspend fun dismissIssue(").substringBefore("\n    }")
        assertTrue(dismiss.substringAfter("refreshIssues(r)").contains("rebuild()"))
    }

    /** An app whose core answers with [items]: a waiting op each, with its state. */
    private class Fake : HeldApp {
        val states = LinkedHashMap<String, String>()
        val devices = HashMap<String, String?>()
        val flags = JSONObject().put("on", true)
        override var live = true
        override val account = "acct"
        var now = Model.Empty
        val written = ArrayList<List<RemapOp>>()
        val units = ArrayList<List<RemapOp>>()
        val statuses = HashMap<String, String>()
        val issues = HashMap<String, SyncIssue>()
        val asked = ArrayList<String>()
        var reads = 0
        /** Runs between a read of core and the write after it. */
        var meanwhile: () -> Unit = {}
        var erasable = true
        var cannotSave: String? = null
        private var n = 0

        fun answer(): JSONObject {
            val v = JSONObject(flags.toString())
            val items = JSONArray(); val ops = JSONObject(); val outcomes = JSONObject()
            for ((id, state) in states) {
                items.put(JSONObject().put("item_id", "held:$id").put("op_id", id).put("reason", "unsettled").put("detail", JSONArray()))
                outcomes.put(id, JSONObject().put("state", state))
                ops.put(id, JSONObject().put("id", id).put("kind", "front.change").put("entity_id", "acct").put("at", states.keys.indexOf(id) + 1L)
                    .put("device_id", devices[id] ?: "phone").put("change", JSONObject("""{"action":"remove","subject_type":"member","subject_id":"m"}""")).put("erase", erase(id)))
            }
            return v.put("items", items).put("ops", ops).put("outcomes", outcomes)
        }

        override fun model() = now
        override suspend fun view(): JSONObject? { reads++; return answer().also { meanwhile() } }
        override suspend fun known() = HeldKnown()
        override fun words(model: Model, gone: Map<String, String>) =
            HeldWords({ model.member(it)?.shownName ?: "Someone" }, devices = mapOf("phone" to "Phone", "tablet" to "Tablet"), date = { "day $it" }, time = { "time $it" })
        override suspend fun canErase(item: String): Boolean { asked += item; return erasable }
        override suspend fun save(model: Model, unit: Boolean, plan: (() -> String) -> List<RemapOp>) {
            cannotSave?.let { error(it) }
            check(model === now) { RemapDraft.CHANGED }
            val ops = plan(::newId)
            written += ops
            for (o in ops) {
                statuses[o.id] = "pending"
                // core shows an answer at once
                states[o.payload.getString("review_id").removePrefix("held:")] = if (o.payload.getString("resolution") == "apply") "applied" else "trash"
            }
            now = next()
        }
        override suspend fun unit(ops: List<RemapOp>) {
            cannotSave?.let { error(it) }
            units += ops
            ops.forEach { statuses[it.id] = "pending" }
            now = next()
        }
        override suspend fun status(op: String) = statuses[op] ?: "unknown"
        override fun issue(op: String) = issues[op]
        override fun newId() = "op-${++n}"

        /** Where the last deletion of [id] stands, as core reads it from its outbox. */
        private fun erase(id: String): JSONObject? {
            val op = units.flatten().lastOrNull { it.payload.getString("review_id") == "held:$id" }?.id ?: return null
            return when (statuses[op]) {
                null -> null
                "refused" -> JSONObject().put("refused", issues.getValue(op).let { JSONObject().put("code", it.code).put("message", it.message) })
                else -> JSONObject().put("refused", JSONObject.NULL)
            }
        }

        fun refuse(op: String, code: String, message: String) {
            statuses[op] = "refused"
            issues[op] = SyncIssue(op, "front.review_resolve", 0, code, message, "")
        }
    }

    private companion object { fun next() = Model(emptyList(), emptyList(), emptyMap(), emptyList(), null, emptyList()) }

    private val HeldDesk.now get() = screen.value
    private fun HeldDesk.card(id: String) = now.section!!.cards.single { it.opId == id }
    private fun HeldDesk.ids() = now.section!!.cards.map { it.opId }

    private fun desk(vararg ids: String, set: Fake.() -> Unit = {}, test: suspend (HeldDesk, Fake) -> Unit) = runBlocking {
        val app = Fake()
        ids.forEach { app.states[it] = "waiting" }
        app.set()
        val desk = HeldDesk(app)
        desk.show(app.answer(), app.now)
        test(desk, app)
    }

    private suspend fun HeldDesk.again(app: Fake) { app.now = next(); show(app.answer(), app.now) }
    private suspend fun HeldDesk.tap(label: String, id: String) = card(id).let { press(label, it, listOf(it)) }

    @Test fun aLinkLeadsToTheTopOnceAndNotAfterARotation() = desk("a") { desk, app ->
        assertNull(desk.now.focus)
        desk.linked(5)
        assertEquals("somebody was far down in the history", HeldFocus(card = null, top = true), desk.now.focus)
        desk.focused()
        desk.linked(5); desk.again(app)
        assertNull("a rotation asks again", desk.now.focus)
        desk.linked(6)
        assertEquals(HeldFocus(top = true), desk.now.focus)
        // before core has answered there is nothing to go to; then there is
        val late = HeldDesk(app)
        late.linked(7)
        assertNull(late.now.focus)
        late.show(app.answer(), app.now)
        assertEquals(HeldFocus(top = true), late.now.focus)
    }

    @Test fun aPressIsWrittenThoughSomethingElseCame() = desk("a", "b") { desk, app ->
        // a chat message while core was asked, three times over
        var messages = 3
        app.meanwhile = { if (messages > 0) { messages--; app.now = next() } }
        desk.tap(HeldUi.APPLY, "a")
        assertNull(desk.now.error)
        assertEquals(listOf("held:a" to "apply"), app.written.single().map { it.payload.getString("review_id") to it.payload.getString("resolution") })
        assertEquals(listOf("b"), desk.ids())
    }

    @Test fun aModelThatNeverHoldsStillWritesNothing() = desk("a") { desk, app ->
        app.meanwhile = { app.now = next() }
        desk.tap(HeldUi.APPLY, "a")
        assertTrue(app.written.isEmpty())
        assertEquals("Something changed while you were looking. Nothing was changed; check it over again.", desk.now.error)
        assertFalse(desk.now.busy)
    }

    @Test fun aCardThatChangedIsNotAnswered() = desk("a") { desk, app ->
        app.devices["a"] = "tablet"
        desk.tap(HeldUi.APPLY, "a")
        assertTrue(app.written.isEmpty())
        assertEquals(HeldUi.CHANGED, desk.now.error)
        assertEquals("back to it", HeldFocus("a"), desk.now.focus)
        // answered on another device: the last card goes, and why nothing was written stays to be read
        app.states["a"] = "trash"
        desk.again(app)
        assertTrue(desk.now.acted)
        assertEquals(HeldUi.CHANGED, desk.now.error)
        desk.quiet()
        assertEquals("it stands nowhere else, so it stays", HeldUi.CHANGED, desk.now.error)
        desk.press(HeldUi.DISCARD_ALL, null, desk.now.section!!.cards)
        assertNull("until the next press", desk.now.error)
        desk.close()
        assertTrue(app.asked.isNotEmpty())
    }

    @Test fun discardAllTakesOnlyWhatWasThereWhenItAsked() = desk("a", "b") { desk, app ->
        desk.press(HeldUi.DISCARD_ALL, null, desk.now.section!!.cards)
        app.states["c"] = "waiting"
        desk.again(app)
        assertEquals("under the question", listOf("a", "b", "c"), desk.ids())
        desk.confirm()
        assertEquals(listOf("held:a", "held:b"), app.written.single().map { it.payload.getString("review_id") })
        assertEquals(listOf("c"), desk.ids())
    }

    @Test fun aSecondTapIsNoSecondAnswer() = desk("a", "b") { desk, app ->
        val card = desk.card("a")
        val before = app.answer()
        desk.show(before, app.now)
        desk.tap(HeldUi.APPLY, "a")
        // the new names come before core's new answer: the card doesn't come back with them
        desk.show(before, app.now)
        assertEquals(listOf("b"), desk.ids())
        desk.press(HeldUi.APPLY, card, listOf(card)); desk.press("Apply Phone's", null, listOf(card))
        assertEquals(1, app.written.size)
        assertNull("nor does it say that nothing was changed", desk.now.error)
        assertEquals("Saving…", desk.now.said)
    }

    @Test fun nothingIsSaidToBeDoneBeforeTheServerHasIt() = desk("a", "b", "c") { desk, app ->
        desk.tap(HeldUi.APPLY, "a")
        assertEquals("Saving…", desk.now.said)
        desk.quiet()
        assertEquals("still so", "Saving…", desk.now.said)
        app.statuses["op-1"] = "confirmed"
        desk.again(app)
        assertEquals("Applied.", desk.now.said)
        desk.quiet()
        assertNull(desk.now.said)

        desk.tap(HeldUi.SET_ASIDE, "b")
        assertEquals("Saving…", desk.now.said)
        app.refuse("op-2", "forbidden", "Not now.")
        app.states["b"] = "waiting"
        desk.again(app)
        assertNull(desk.now.said)
        assertEquals("Not saved. Look at it again in Waiting for you.", desk.now.error)
        assertEquals(listOf("b", "c"), desk.ids())
        assertFalse("and it can be pressed again", desk.now.off(desk.card("b")))

        app.live = false
        desk.tap(HeldUi.APPLY, "c")
        assertEquals(HeldUi.SAVED, desk.now.said)
        desk.quiet()
        app.live = true; app.statuses["op-3"] = "confirmed"
        desk.again(app)
        assertNull("an hour later nobody asks any more", desk.now.said)
    }

    /** The server confirms an answer also when it changes nothing any more. */
    @Test fun whatIsSaidIsWhatBecameOfTheChange() {
        fun after(press: String, state: String?, said: String?) = desk("a", "b") { desk, app ->
            desk.tap(press, "a")
            app.statuses["op-1"] = "confirmed"
            if (state == null) app.states.remove("a") else app.states["a"] = state
            desk.again(app)
            assertEquals("$press, then $state", said, desk.now.said)
            assertNull(desk.now.error)
        }
        after(HeldUi.APPLY, "applied", "Applied.")
        after(HeldUi.SET_ASIDE, "trash", "Set aside in Trash.")
        // deleted for good on another device, answered later there, or waiting for its other reason
        for (press in listOf(HeldUi.APPLY, HeldUi.SET_ASIDE)) {
            after(press, null, "This change was deleted forever on another device.")
            after(press, "erased", "This change was deleted forever on another device.")
            after(press, "waiting", null)
        }
        after(HeldUi.APPLY, "trash", null)
        after(HeldUi.SET_ASIDE, "applied", null)
        // several: only what is true of all of them
        val view = JSONObject("""{"outcomes":{"a":{"state":"applied"},"b":{"state":"trash"}}}""")
        assertEquals("Applied.", HeldUi.became(HeldUi.APPLY_ALL, view, setOf("a")))
        assertNull(HeldUi.became(HeldUi.APPLY_ALL, view, setOf("a", "b")))
        assertNull(HeldUi.became(HeldUi.APPLY_ALL, view, setOf("a", "gone")))
        assertNull("a list that may be short can't say it is gone", HeldUi.became(HeldUi.APPLY, JSONObject("""{"checking":true}"""), setOf("a")))
        val placed = JSONObject("""{"outcomes":{"a":{"state":"replaced"},"b":{"state":"waiting"}}}""")
        assertEquals("Applied.", HeldUi.became(HeldUi.PLACE, placed, setOf("a")))
        assertNull(HeldUi.became(HeldUi.PLACE, placed, setOf("b")))
        assertEquals("Back in Waiting for you.", HeldUi.became(HeldUi.RESTORE, placed, setOf("b")))
        assertNull(HeldUi.became(HeldUi.RESTORE, placed, setOf("a")))
    }

    @Test fun anAnswerToWhatWasDeletedMeanwhileSaysSo() = desk("a") { desk, app ->
        desk.tap(HeldUi.APPLY, "a")
        app.refuse("op-1", "already_erased", "the change this was placed for is deleted for good"); app.states.remove("a")
        desk.again(app)
        assertEquals("This change was deleted forever on another device.", desk.now.error)
        desk.quiet()
        assertNotNull(desk.now.error)
        desk.leave()
        assertNull("gone with the page", desk.now.error)
    }

    @Test fun aRefusalPutsTheCardBackThoughCoresAnswerReadsAsBefore() = desk("a") { desk, app ->
        val before = app.answer()
        desk.show(before, app.now)
        desk.tap(HeldUi.APPLY, "a")
        assertEquals(emptyList<String>(), desk.ids())
        app.refuse("op-1", "forbidden", "Not now."); app.states["a"] = "waiting"
        // the same words as before the press, so nothing new was handed in
        desk.show(before, next())
        assertEquals(listOf("a"), desk.ids())
        assertEquals(HeldUi.REFUSED, desk.now.error)
    }

    @Test fun deletedIsSaidOnlyOnceItIsGone() = desk("a", "b") { desk, app ->
        desk.press(HeldUi.ERASE, desk.card("a"), emptyList())
        assertTrue(desk.now.ask is HeldAsk.Erase)
        desk.confirm()
        assertEquals("Deleting…", desk.now.said)
        assertEquals(listOf("held:a" to "erase"), app.units.single().map { it.payload.getString("review_id") to it.payload.getString("resolution") })
        assertTrue(desk.card("a").deleting)
        assertTrue("its buttons are off", desk.now.off(desk.card("a")) && desk.now.shut(desk.card("a")))
        assertEquals("the focus is still on it", HeldFocus("a"), desk.now.focus)
        desk.tap(HeldUi.APPLY, "a"); desk.press(HeldUi.ERASE, desk.card("a"), emptyList())
        assertNull(desk.now.ask)
        assertTrue("no answer beside it, and no second erase", app.written.isEmpty() && app.units.size == 1)
        assertNull("one is left to press: no buttons for all", desk.now.section!!.bulk)

        // the app starts again: core still lists it, and knows where the erase stands
        val later = HeldDesk(app)
        later.show(app.answer(), app.now)
        assertTrue(later.card("a").deleting)
        // the server took it, and what it says of the ledger is yet to come
        app.statuses["op-1"] = "confirmed"
        later.again(app)
        assertTrue(later.card("a").deleting)
        assertNull(later.now.said)
        // a list that may be short is no word that it is gone
        app.states.remove("a"); app.flags.put("checking", true)
        later.again(app)
        assertNull(later.now.said)
        app.flags.put("checking", false)
        later.again(app)
        assertEquals("Deleted forever.", later.now.said)
        // one that finished while nobody looked is not news
        val fresh = HeldDesk(app)
        fresh.show(app.answer(), app.now)
        assertNull(fresh.now.said)
    }

    @Test fun appliedOrPlacedElsewhereWhileItWasBeingDeleted() {
        for (state in listOf("applied", "replaced")) desk("a", "b") { desk, app ->
            desk.press(HeldUi.ERASE, desk.card("a"), emptyList()); desk.confirm()
            app.states["a"] = state
            desk.again(app)
            assertEquals(state, "It became part of your history on another device.", desk.now.error)
            assertNull(desk.now.said)
        }
    }

    @Test fun aRefusedDeletionGivesTheButtonsBackWithTheReason() = desk("a", "b") { desk, app ->
        for (id in listOf("a", "b")) { desk.press(HeldUi.ERASE, desk.card(id), emptyList()); desk.confirm() }
        app.refuse("op-1", "forbidden", "Another change leans on this one.")
        app.refuse("op-2", "already_applied", "this was applied")
        desk.again(app)
        assertFalse(desk.now.off(desk.card("a")))
        assertEquals("Not deleted · another change leans on this one", desk.card("a").problem)
        assertEquals("It became part of your history on another device.", desk.card("b").problem)
        assertEquals("read out too", desk.card("a").problem, desk.now.error)
        // let go of in Sync issues: the card forgets it; answered again: it is as any other
        app.statuses.remove("op-1")
        desk.again(app)
        assertNull(desk.card("a").problem)
        desk.tap(HeldUi.APPLY, "b")
        assertEquals(1, app.written.size)
    }

    @Test fun anErasePressedTooLateWritesNothing() = desk("a", "b") { desk, app ->
        desk.press(HeldUi.ERASE, desk.card("a"), emptyList())
        app.states["a"] = "applied"; app.erasable = false
        desk.confirm()
        assertEquals("It became part of your history on another device.", desk.now.error)
        assertEquals("placed there, too", HeldUi.NOT_ERASED, HeldUi.notErased(JSONObject("""{"outcomes":{"a":{"state":"replaced"}}}"""), "a", live = false))
        app.cannotSave = "The disk is full."; app.erasable = true
        desk.press(HeldUi.ERASE, desk.card("b"), emptyList()); desk.confirm()
        assertEquals("Nothing was changed. The disk is full.", desk.now.error)
        desk.again(app)
        assertFalse("no op of it was written, so nothing is being deleted", desk.card("b").deleting)
    }

    @Test fun coreIsAskedAboutTheLogOnlyForWhatWaitsAndOnlyForANewAnswer() = desk("a", "b", set = { states["done"] = "applied"; states["aside"] = "trash" }) { desk, app ->
        assertEquals(listOf("held:a", "held:b"), app.asked)
        val view = app.answer()
        app.asked.clear()
        desk.show(view, app.now)
        app.asked.clear()
        repeat(3) { app.now = next(); desk.show(view, app.now) }
        assertEquals("chat messages", emptyList<String>(), app.asked)
        desk.tap(HeldUi.APPLY, "a")
        assertEquals("a press compares the cards, and asks once for the list it leaves", listOf("held:b"), app.asked)
    }

    @Test fun onlyTheCardHoldingFocusPassesItOn() = desk("a", "b", "c") { desk, app ->
        desk.focusedCard = { "b" }
        app.states.remove("a")
        desk.again(app)
        assertNull(desk.now.focus)
        app.states.remove("b")
        desk.again(app)
        assertEquals(HeldFocus("c"), desk.now.focus)
        desk.focused()
        desk.focusedCard = { "c" }
        app.states.remove("c")
        desk.again(app)
        assertEquals(HeldFocus(top = true), desk.now.focus)
        assertTrue(desk.now.acted)
    }

    @Test fun moreCannotActOnACardNowBeingDeleted() = desk("a") { desk, app ->
        val original = desk.card("a")
        desk.tap(HeldUi.MORE, "a")
        app.unit(HeldUi.erase(original, app::newId))
        desk.again(app)
        assertTrue(desk.card("a").deleting)
        desk.press(HeldUi.ERASE, original, emptyList())
        assertNull(desk.now.ask)
        assertEquals(HeldUi.CHANGED, desk.now.error)
        assertEquals(HeldFocus("a"), desk.now.focus)
        assertEquals(1, app.units.size)
    }

    @Test fun moreSkipsFilteredRowsWhenReturningFocus() = desk("a", "b", "c") { desk, app ->
        desk.visibleCard = { it.opId != "b" }
        desk.tap(HeldUi.MORE, "a")
        app.states.remove("a")
        desk.again(app)
        assertEquals(HeldFocus("c"), desk.now.focus)
    }

    @Test fun moreClosesOnceWhenTheCardLeaves() {
        for ((outcome, words) in listOf("applied" to HeldUi.NOT_ERASED, "replaced" to HeldUi.NOT_ERASED,
            "trash" to "Set aside in Trash.", "erased" to HeldUi.ERASED_ELSEWHERE, "gone" to HeldUi.ERASED_ELSEWHERE,
            "off" to HeldUi.CHANGED, "checking" to HeldUi.CHANGED, "quarantined" to HeldUi.CHANGED)) {
            desk("a", "b") { desk, app ->
                desk.tap(HeldUi.MORE, "a")
                if (outcome in listOf("applied", "replaced", "trash", "erased")) app.states["a"] = outcome
                else app.states.remove("a")
                if (outcome == "off") app.flags.put("on", false)
                if (outcome in listOf("checking", "quarantined")) app.flags.put(outcome, true)
                desk.again(app)
                assertNull(outcome, desk.now.ask)
                assertEquals(outcome, words, desk.now.error)
                assertEquals(if (outcome == "off") HeldFocus(top = true) else HeldFocus("b"), desk.now.focus)
                desk.focused()
                desk.again(app)
                assertNull(desk.now.focus)
                assertTrue(app.written.isEmpty())
            }
        }
        runBlocking {
            val app = Fake().apply { states["a"] = "trash" }
            val trash = HeldDesk(app, trash = true)
            trash.again(app)
            trash.tap(HeldUi.MORE, "a")
            app.states["a"] = "waiting"
            trash.again(app)
            assertNull(trash.now.ask)
            assertEquals("Back in Waiting for you.", trash.now.error)
            assertEquals(HeldFocus(top = true), trash.now.focus)
        }
    }

    @Test fun aQuestionStaysAndTheFocusGoesBack() = desk("a", "b") { desk, app ->
        desk.press(HeldUi.MORE, desk.card("a"), emptyList())
        desk.again(app)
        assertTrue("whatever comes meanwhile", desk.now.ask is HeldAsk.More)
        desk.close()
        assertNull(desk.now.ask)
        assertEquals(HeldFocus("a"), desk.now.focus)
        desk.focused()
        desk.tap(HeldUi.APPLY, "a")
        assertEquals("on to the next", HeldFocus("b"), desk.now.focus)
        desk.tap(HeldUi.APPLY, "b")
        assertEquals("the last one: the heading, which stays", HeldFocus(card = null, top = true), desk.now.focus)
        assertTrue(desk.now.acted)
        desk.leave()
        assertEquals(HeldScreen(desk.now.section), desk.now)
    }

    @Test fun twoDevicesOfOneNameAreToldApart() = desk("a", "b", "c", set = { devices["a"] = "x"; devices["b"] = "y"; devices["c"] = "tablet" }) { desk, _ ->
        assertEquals(listOf("Tablet" to "Apply Tablet's", "Another device · time 2" to "Apply the other device's", "Another device · time 1" to "Apply the other device's"),
            desk.now.section!!.groups.map { it.device to it.apply })
    }

    @Test fun anAnswerPutBackIsAnsweredWholeAndNeverPlacedTwice() {
        val view = JSONObject("""{"on":true,"outcomes":{"x":{"state":"waiting"}},"ops":{"x":{"at":1}},"items":[
            {"item_id":"held:x#lineage","op_id":"x","reason":"lineage","resolution":"replaced"},
            {"item_id":"held:x#restored","op_id":"x","reason":"restored","resolution":null}]}""")
        val card = HeldUi.section(view, HeldWords({ it }, date = { "" })).cards.single()
        assertEquals(listOf("Apply", "Set aside"), card.actions)
        assertEquals(listOf("held:x#restored"), card.items)
    }
}
