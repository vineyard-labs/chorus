package garden.vayne.chorus.data

import java.io.IOException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The Remap page's sharing, as the list and the drawer read it (I3x R6/R7 review; the web's
 * `RemapShareMounted.test.ts`): what a write without an answer leaves behind, shares whose remap is not on
 * this device, a server that switches sharing off, and the one new question after a change has arrived.
 */
class RemapSharePageTest {
    private enum class Lose { Answer, Late }

    /** A small server with revisions, and the page over it. */
    private class Server(vararg rows: JSONObject) {
        val items = rows.associateBy { it.getString("remap_id") }.toMutableMap()
        val asked = mutableListOf<String>()
        var on = true
        var online = true
        var lose: Lose? = null
        var late: (() -> Unit)? = null
        var hang: CompletableDeferred<Unit>? = null
        private var rev = 0
        val page = RemapSharePage({ online }, ::call)

        suspend fun call(method: String, path: String, body: JSONObject?): JSONObject {
            asked += method
            if (method == "GET") {
                val rows = items.values.map { row ->
                    JSONObject(row.toString()).apply { if (!on) put("can_share", false).put("reason", OFF) }
                }
                hang?.await()
                return JSONObject().put("mode", if (on) "on" else "off").put("items", JSONArray(rows))
            }
            val run = { write(method, path.split("/")[2], body) }
            hang?.await()
            when (lose.also { lose = null }) {
                Lose.Answer -> run()
                Lose.Late -> late = { run() }
                null -> return run()
            }
            throw IOException("timeout")
        }

        private fun write(method: String, id: String, body: JSONObject?): JSONObject {
            val item = items[id] ?: throw ApiException("That remap doesn’t exist.", "not_found", null, 404)
            if (method == "PUT" && !on) throw ApiException(OFF, "not_on_this_server_yet", null, 503)
            if (method == "PUT" && body?.getString("expect") != item.getString("expect")) {
                throw ApiException("Changed.", "sharing_changed", JSONObject().put("item", JSONObject(item.toString())), 409)
            }
            item.put("expect", "new-${++rev}").put("state", if (method == "PUT") "on" else "off")
                .put("audience", if (method == "PUT") body!!.get("audience") else JSONObject.NULL)
            return JSONObject(item.toString())
        }

        fun state(id: String): String = items.getValue(id).getString("state")
    }

    private fun off(id: String) = JSONObject("""{"remap_id":"$id","state":"off","expect":"none:b","audience":null,
        "from_name":null,"to_name":null,"readers":"none","can_share":true,"reason":null}""")

    private fun on(id: String, from: String, to: String) = off(id).put("state", "on").put("expect", "rev-$id")
        .put("audience", JSONObject().put("mode", "friends")).put("from_name", from).put("to_name", to)

    private fun remap(id: String, reversed: Boolean = false, pending: Boolean = false) =
        JSONObject().put("id", id).put("reversed", reversed).apply { if (pending) put("pending", true) }

    private suspend fun Server.opened() = page.also { it.refresh() }
    private val names = ShareNames("Wren", "Ember")
    private val friends = Audience("friends")

    @Test fun aLostAnswerKeepsStopAndCheckAgainAcrossClosing() = runBlocking {
        val s = Server(off("r1"))
        val page = s.opened()
        assertEquals(RemapShare.SHARE_BUTTON, page.button("r1"))
        s.lose = Lose.Answer
        assertFalse(page.save("r1", friends, names))
        page.openDrawer("r1", names)
        page.closeDrawer()
        // as the drawer reads it when it opens again
        assertEquals(RemapShare.SHARING_BUTTON, page.button("r1"))
        assertEquals(RemapShare.NO_ANSWER, page.notice("r1")?.message)
        assertTrue(page.canStop("r1") && page.canCheck("r1"))
        // it was saved after all: another revision, so nothing is open any more
        page.check("r1")
        assertNull(page.notice("r1"))
        assertFalse(page.isUnresolved("r1"))
        assertEquals("on", page.shown("r1")?.state)
    }

    @Test fun anUnchangedOffSaysNothingAboutAWriteOnItsWay() = runBlocking {
        val s = Server(off("r1"))
        val page = s.opened()
        s.lose = Lose.Late
        page.save("r1", friends, names)
        assertEquals(RemapShare.NO_ANSWER, page.notice("r1")?.message)
        page.check("r1")
        assertEquals("Still not sure this was saved. You can check again or stop sharing.", page.notice("r1")?.message)
        page.refresh()
        page.openDrawer("r1", names)
        page.closeDrawer()
        assertEquals("still so when it opens again", RemapShare.STILL_UNSURE, page.notice("r1")?.message)
        assertTrue(page.canStop("r1") && page.canCheck("r1"))
        s.lose = Lose.Late // another one without an answer, and nothing was checked since
        page.save("r1", friends, names)
        assertEquals(RemapShare.NO_ANSWER, page.notice("r1")?.message)
        s.online = false // what fails after it takes nothing away either
        assertFalse(page.stop("r1", names))
        assertEquals("You’re offline. They keep seeing Ember until you connect and stop sharing.", page.notice("r1")?.message)
        page.check("r1")
        assertTrue(page.canStop("r1") && page.canCheck("r1"))
        s.online = true
        assertTrue(page.stop("r1", names))
        assertFalse(page.canStop("r1") || page.canCheck("r1"))
        // the PUT arrives now, and is refused
        assertEquals(409, runCatching { s.late!!() }.exceptionOrNull().let { (it as ApiException).status })
        assertEquals("off", s.state("r1"))
    }

    /** Switching between light and dark makes the screen anew; the page stays, and the drawer and its choice with it. */
    @Test fun theOpenDrawerAndWhoIsChosenInItStayWithThePage() = runBlocking {
        val s = Server(off("r1"), on("r2", "Kit", "Kb").put("audience", JSONObject().put("mode", "followers")))
        val page = s.opened()
        assertNull(page.drawer)
        page.openDrawer("r1", names)
        val drawer = page.drawer!!
        assertEquals(listOf("r1", names, friends), listOf(drawer.id, drawer.names, drawer.audience))
        val close = Audience("buckets", listOf("b1"))
        drawer.audience = close
        drawer.follow(page.item("r1")) // drawn again over the same revision
        assertEquals(close, page.drawer!!.audience)
        // another device shared it meanwhile: who it is shared with now
        s.call("PUT", "/remaps/r1/sharing", JSONObject().put("expect", "none:b").put("audience", JSONObject().put("mode", "server")))
        page.refresh()
        drawer.follow(page.item("r1"))
        assertEquals(Audience("server"), drawer.audience)
        // stopped: what was shown stays chosen
        assertTrue(page.stop("r1", names))
        drawer.follow(page.item("r1"))
        assertEquals(Audience("server"), drawer.audience)
        page.closeDrawer()
        assertNull(page.drawer)
        page.openDrawer("r2", ShareNames("Kit", "Kb"))
        assertEquals("another one starts from its own", Audience("followers"), page.drawer!!.audience)
    }

    /** Each drawer is a window of its own, and a screen made anew opens them in the order they are written: the
     * page written last covered the share drawer (seen on the emulator: the state was there, under the page). */
    @Test fun theShareDrawerIsWrittenAfterThePageItLiesOn() {
        val list = java.io.File("src/main/kotlin/garden/vayne/chorus/ui/RemapList.kt").readText()
        val page = list.indexOf("Drawer(close, \"Remap\"")
        assertTrue(page > 0)
        for (over in listOf("RemapShareDrawer(", "RemapShareStop(")) assertTrue(over, list.indexOf(over) > page)
    }

    @Test fun aScreenGoneMidWriteLeavesItOpen() = runBlocking {
        val s = Server(off("r1"))
        val page = s.opened()
        s.hang = CompletableDeferred()
        val saving = launch(start = CoroutineStart.UNDISPATCHED) { page.save("r1", friends, names) }
        assertEquals(RemapSharePage.Busy.Save, page.busy("r1"))
        saving.cancelAndJoin()
        assertNull(page.busy("r1"))
        assertTrue(page.isUnresolved("r1") && page.canStop("r1"))
    }

    @Test fun otherSharesAreToldApartAndRecoverFromALostStop() = runBlocking {
        val s = Server(on("x", "Wren", "Ember"), on("y", "Ash", "Birch"), on("here", "Kit", "Kb"))
        val page = s.opened()
        fun listed() = page.others(setOf("here")).map { it.names }
        assertEquals(listOf(names, ShareNames("Ash", "Birch")), listed())
        s.lose = Lose.Late
        assertFalse(page.stop("y", ShareNames("Ash", "Birch")))
        page.check("y")
        assertTrue(page.canCheck("y"))
        assertEquals(RemapShare.STILL_UNSURE, page.notice("y")?.message)
        assertEquals("the other row says nothing", null, page.notice("x"))
        s.late!!()
        page.check("y")
        assertEquals(listOf(names), listed())
        s.online = false
        page.stop("x", names)
        assertEquals("You’re offline. They keep seeing Ember until you connect and stop sharing.", page.notice("x")?.message)
    }

    @Test fun switchedOffOnSaveHidesNewSharingAndKeepsAnOpenStop() = runBlocking {
        val s = Server(off("r1"), off("r2"))
        val page = s.opened()
        s.lose = Lose.Late
        page.save("r1", friends, names)
        s.on = false
        page.save("r1", friends, names)
        assertFalse(page.canSave("r1") || page.canSave("r2"))
        assertEquals(listOf(RemapShare.SHARING_BUTTON, null), listOf(page.button("r1"), page.button("r2")))
        assertTrue(page.canStop("r1") && page.canCheck("r1"))
        // the remap may be gone from this device by then: its names are still known
        assertEquals(listOf(names), page.others(emptySet()).map { it.names })
        assertTrue(page.stop("r1", names))
        assertNull(page.button("r1"))
    }

    @Test fun switchedOffFoundByCheckAgainTakesSaveAway() = runBlocking {
        val s = Server(off("r1"))
        val page = s.opened()
        s.lose = Lose.Late
        page.save("r1", friends, names)
        assertTrue(page.canSave("r1"))
        s.on = false
        page.check("r1")
        assertEquals("off", page.mode)
        assertFalse(page.canSave("r1"))
        assertTrue(page.canStop("r1") && page.canCheck("r1"))
    }

    @Test fun noSaveWhereTheServerSaysItCannotBeShared() = runBlocking {
        val s = Server(on("r1", "Wren", "Ember").put("can_share", false))
        val page = s.opened()
        assertFalse(page.canSave("r1"))
        assertTrue(page.canStop("r1"))
        assertEquals(RemapShare.SHARING_BUTTON, page.button("r1"))
    }

    @Test fun asksAgainOnceAChangeHasArrivedAndNotBefore() {
        val page = Server().page
        assertTrue("the page opens", page.observe(listOf(remap("r1")), live = true))
        assertFalse(page.observe(listOf(remap("r1")), live = true))
        // reversed here: on its way, then taken
        assertFalse(page.observe(listOf(remap("r1", reversed = true, pending = true)), live = true))
        assertTrue(page.observe(listOf(remap("r1", reversed = true)), live = true))
        // applied again, and a new one beside it; what was taken just before the line went waits for it
        assertFalse(page.observe(listOf(remap("r1", pending = true), remap("r2", pending = true)), live = true))
        assertFalse(page.observe(listOf(remap("r1"), remap("r2")), live = false))
        assertTrue(page.observe(listOf(remap("r1"), remap("r2")), live = true))
        assertFalse(page.observe(listOf(remap("r1"), remap("r2")), live = true))
    }

    @Test fun aPageOpenedOfflineAsksWhenTheLineComesUp() = runBlocking {
        val s = Server(on("r1", "Wren", "Ember"))
        s.online = false
        suspend fun seen(live: Boolean): Boolean = s.page.observe(listOf(remap("r1")), live).also { if (it) s.page.refresh() }
        seen(live = false)
        assertNull("nothing to say about it yet", s.page.button("r1"))
        assertFalse("still offline", seen(live = false))
        s.online = true
        assertTrue(seen(live = true))
        assertEquals(RemapShare.SHARING_BUTTON, s.page.button("r1"))
        assertTrue(s.page.canStop("r1"))
        // what is known is not asked for again at each reconnect (M6)
        assertFalse(seen(live = false))
        assertFalse(seen(live = true))
        assertEquals(listOf("GET"), s.asked)
    }

    @Test fun aQuestionThatGotNoAnswerIsAskedAgainOnTheNextConnection() {
        val page = Server().page
        assertTrue(page.observe(listOf(remap("r1")), live = true))
        assertFalse("not in a loop", page.observe(listOf(remap("r1")), live = true))
        assertFalse(page.observe(listOf(remap("r1")), live = false))
        assertTrue(page.observe(listOf(remap("r1")), live = true))
    }

    @Test fun aListReadAcrossAWriteIsAskedForAgain() = runBlocking {
        val s = Server(off("r1"))
        val page = s.opened()
        val slow = CompletableDeferred<Unit>()
        s.hang = slow
        val reading = async(start = CoroutineStart.UNDISPATCHED) { page.refresh() }
        s.hang = null
        assertTrue(page.save("r1", friends, names))
        slow.complete(Unit)
        reading.await()
        assertEquals("on", page.shown("r1")?.state)
        assertEquals(listOf("GET", "GET", "PUT", "GET"), s.asked)
    }

    /** Two lists cross: a lost PUT arrives between their snapshots, and the older one is answered last. */
    private fun crossing(refreshFirst: Boolean) = runBlocking {
        val s = Server(off("r1"))
        val page = s.opened()
        s.lose = Lose.Late
        page.save("r1", friends, names)
        val slow = CompletableDeferred<Unit>()
        s.hang = slow
        val old = async(start = CoroutineStart.UNDISPATCHED) { if (refreshFirst) page.refresh() else page.check("r1") }
        s.hang = null
        s.late!!()
        if (refreshFirst) page.check("r1") else page.refresh()
        assertFalse(page.isUnresolved("r1"))
        slow.complete(Unit)
        old.await()
        assertEquals("on", page.shown("r1")?.state)
        assertTrue(page.canStop("r1"))
        assertNull(page.notice("r1"))
        assertNull(page.busy("r1"))
        assertEquals("the old answer was asked for again", 4, s.asked.count { it == "GET" })
    }

    @Test fun anOldRefreshAfterCheckAgainDoesNotBringOffBack() = crossing(refreshFirst = true)
    @Test fun anOldCheckAfterARefreshDoesNotBringOffBack() = crossing(refreshFirst = false)

    @Test fun namesGoOnceTheServerDoesNotListIt() = runBlocking {
        val s = Server(on("x", "Wren", "Ember"))
        val page = s.opened()
        val nobody = ShareNames("Someone", "Someone")
        s.lose = Lose.Late
        page.stop("x", names)
        assertEquals(listOf(names), page.others(emptySet()).map { it.names })
        s.items.clear() // purged on another device
        page.check("x")
        assertEquals(listOf(nobody), page.others(emptySet()).map { it.names })
        val kept = page.others(emptySet()).single().item
        assertEquals(listOf(null, null, null, "off"), listOf(kept.fromName, kept.toName, kept.audience, kept.state))
        assertTrue(page.canStop("x"))
        s.lose = Lose.Late
        page.stop("x", names) // an open question still has the old names: they do not come back
        assertEquals(listOf(nobody), page.others(emptySet()).map { it.names })
        assertFalse(page.stop("x", names))
        assertEquals(emptyList<OtherShare>(), page.others(emptySet()))
        assertNull(page.item("x"))
        assertFalse(page.canStop("x"))
    }

    @Test fun a404ToStopTakesAListedShareAway() = runBlocking {
        val s = Server(on("x", "Wren", "Ember"))
        val page = s.opened()
        s.items.clear()
        assertFalse(page.stop("x", names))
        assertNull(page.item("x"))
        assertEquals(emptyList<OtherShare>(), page.others(emptySet()))
    }

    @Test fun aMemberWhoIsGoneHasNoName() = runBlocking {
        val s = Server(on("x", "Wren", "Ember"))
        val page = s.opened()
        s.lose = Lose.Late
        page.stop("x", names)
        s.items.getValue("x").put("to_name", JSONObject.NULL)
        page.check("x")
        assertEquals(listOf(ShareNames("Wren", "Someone")), page.others(emptySet()).map { it.names })
        s.items.getValue("x").put("from_name", JSONObject.NULL)
        page.check("x")
        val gone = page.others(emptySet()).single().names
        assertTrue(RemapShare.stopBody(gone.from, gone.to).startsWith("They see Someone again. "))
    }

    @Test fun aStopWithoutAnAnswerIsSettledByAListBesideIt() = runBlocking {
        val s = Server(on("x", "Wren", "Ember"))
        val page = s.opened()
        val slow = CompletableDeferred<Unit>()
        s.hang = slow
        s.lose = Lose.Answer
        val stopping = async(start = CoroutineStart.UNDISPATCHED) { page.stop("x", names) }
        s.hang = null
        s.items.getValue("x").put("state", "off").put("expect", "stopped")
        page.refresh()
        slow.complete(Unit)
        assertFalse(stopping.await())
        assertFalse(page.isUnresolved("x") || page.canStop("x"))
    }

    @Test fun aWriteWithoutAnAnswerOverAGoneRemapLeavesNoNames() = runBlocking {
        for (screenGone in listOf(false, true)) {
            val s = Server(on("x", "Wren", "Ember"))
            val page = s.opened()
            val slow = CompletableDeferred<Unit>()
            s.hang = slow
            s.lose = Lose.Late
            val stopping = async(start = CoroutineStart.UNDISPATCHED) { page.stop("x", names) }
            s.hang = null
            s.items.clear()
            page.refresh()
            if (screenGone) stopping.cancel() else slow.complete(Unit)
            stopping.join()
            assertEquals(emptyList<OtherShare>(), page.others(emptySet()))
            assertNull(page.item("x"))
        }
    }

    @Test fun asksAgainWhenARemapIsGoneFromHere() {
        val page = Server().page
        page.observe(listOf(remap("r1")), live = true)
        assertFalse(page.observe(emptyList(), live = false))
        assertTrue(page.observe(emptyList(), live = true))
        assertFalse(page.observe(emptyList(), live = true))
    }

    @Test fun stopBesideASaveThatHangsWins() = runBlocking {
        val s = Server(on("r1", "Wren", "Ember"))
        val page = s.opened()
        val slow = CompletableDeferred<Unit>()
        s.hang = slow
        val saving = async(start = CoroutineStart.UNDISPATCHED) { page.save("r1", friends, names) }
        s.hang = null
        assertTrue(page.stop("r1", names))
        slow.complete(Unit)
        assertFalse(saving.await())
        assertEquals("off", s.state("r1"))
        assertFalse(page.canStop("r1"))
    }

    private companion object {
        const val OFF = "Sharing is switched off on this server right now."
    }
}
