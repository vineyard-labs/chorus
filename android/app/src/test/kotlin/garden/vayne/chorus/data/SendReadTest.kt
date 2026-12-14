package garden.vayne.chorus.data

import garden.vayne.chorus.data.LineageFixture.HOUR
import garden.vayne.chorus.data.LineageFixture.ME
import garden.vayne.chorus.data.LineageFixture.NOW
import garden.vayne.chorus.data.LineageFixture.ash
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.runBlocking
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.Executors

/** A DM space "dm" whose private chat "ch" is kept to Ash alone, Ash and Wren fronting, over the fixture's real projection. */
internal object KeptToAsh {
    private fun withDm(p: JSONObject): JSONObject {
        val rows = p.getJSONObject("rows")
        rows.put("space", JSONObject().put("dm", JSONObject().put("exists", true).put("fields", JSONObject()
            .put("kind", "dm").put("name", "Robin").put("owner_account_id", ME))))
        rows.put("channel", JSONObject().put("ch", JSONObject().put("exists", true).put("fields", JSONObject()
            .put("space_id", "dm").put("kind", "member_dm").put("name", "Ash").put("member_ids", JSONArray(listOf(ash))))))
        return p
    }

    /** Ash and Wren front, a little before now. */
    private val front = listOf(LineageFixture.Op(NOW - 1000, "front.switch", LineageFixture.recordId(900), JSONObject().put("entries",
        JSONArray(listOf(ash, LineageFixture.wren).mapIndexed { i, id -> JSONObject().put("subject_type", "member").put("subject_id", id)
            .put("level", "front").put("is_primary", i == 0) }))))
    fun projected(vararg remaps: LineageFixture.Remap) = withDm(LineageFixture.projected(remaps.toList(), front))
    /** A sync update: Ash's lineage ends, a little after the switch. */
    val ashEnds = LineageFixture.Remap(LineageFixture.Change(listOf(ash), emptyList(), "ended"), at = NOW - 500)
}

/** The model a send is checked against (Chorus.sendValidated's reader): never older than the replica. */
class SendReadTest {
    private fun projected(vararg remaps: LineageFixture.Remap) = KeptToAsh.projected(*remaps)

    private fun check(model: Model) = ChatManage.canSendNow(model, "ch", ME, listOf(ash))

    /** The production reader inside the production send turn: what it commits, or why it refused. */
    private fun send(read: () -> Model): Pair<List<ChatManage.QueuedOp>, Throwable?> = runBlocking {
        val disp = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        val committed = mutableListOf<ChatManage.QueuedOp>()
        val err = try {
            runCatching {
                ChatManage.runValidatedSend(disp, readLatest = { read() to ME }, validateAndBuild = { latest, acct ->
                    val chk = ChatManage.canSendNow(latest, "ch", acct, listOf(ash))
                    check(chk.ok) { chk.reason ?: "denied" }
                    listOf(ChatManage.QueuedOp("message.send", "m1", JSONObject(), "space:dm")) to Unit
                }, commit = { committed += it })
            }.exceptionOrNull()
        } finally {
            disp.close()
        }
        committed to err
    }

    @Test fun aSendQueuedAheadOfThePendingRebuildReadsTheReplicaNotTheWarmCache() {
        // the cache and the model as the last rebuild left them: Ash may speak
        val cache = projected()
        val current = Model.parse(cache, ME, now = NOW)
        assertTrue(check(current).ok)
        // a sync update ends Ash; its rebuild is queued behind this send, so only the replica has it
        val replica = projected(KeptToAsh.ashEnds)
        val (committed, err) = send { Chorus.readForSend(false, true, current, cache, { replica.toString() }, ME, NOW).sendModel }
        assertTrue("refused: $err", err is IllegalStateException)
        assertEquals(ChatManage.COMPOSER_CLOSED, err?.message)
        assertTrue("nothing written, so the draft stays", committed.isEmpty())
    }

    @Test fun aLineageThatExpiredBeforeTheWakeJobRanIsReadAgainAtSendTime() {
        // Ash ends an hour from now; the model was read before that
        val p = projected(LineageFixture.Remap(
            LineageFixture.Change(listOf(ash), emptyList(), "ended"), at = NOW + HOUR))
        val current = Model.parse(p, ME, now = NOW)
        assertTrue(check(current).ok)
        // two hours later, with no rebuild since (the wake job has not run)
        val (committed, err) = send { Chorus.readForSend(false, false, current, p, { p.toString() }, ME, NOW + 2 * HOUR).sendModel }
        assertTrue("refused: $err", err is IllegalStateException)
        assertTrue(committed.isEmpty())
    }

    @Test fun aSignedOutPhoneRefusesBeforeReadingAnything() {
        val p = projected()
        val current = Model.parse(p, ME, now = NOW)
        var read = false
        val (committed, err) = send { Chorus.readForSend(true, true, current, p, { read = true; p.toString() }, ME, NOW).sendModel }
        assertEquals(Chorus.SIGNED_OUT_MESSAGE, err?.message)
        assertFalse("the projection was not parsed", read)
        assertTrue(committed.isEmpty())
        // not pending either: the kept model is not handed out
        assertEquals(Chorus.SIGNED_OUT_MESSAGE, send { Chorus.readForSend(true, false, current, p, { p.toString() }, ME, NOW).sendModel }.second?.message)
    }
}
