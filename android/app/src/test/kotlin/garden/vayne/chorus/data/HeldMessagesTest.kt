package garden.vayne.chorus.data

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class HeldMessagesTest {
    @Test fun keepsOnlyMessagesAndOrdersTheNextWake() {
        val held = HeldMessages.parse("""[
          {"id":"late","kind":"message.send","entity_id":"message-b","until":24000},
          {"id":"no-entity","kind":"message.send","entity_id":null,"until":22000},
          {"id":"placed","kind":"front.change","entity_id":"front-a","until":20000},
          {"id":"first","kind":"message.send","entity_id":"message-a","until":21000}
        ]""")
        assertEquals(listOf("message-a", "message-b"), held.map { it.messageId })
        assertEquals(21000L, held.first().until)
    }

    @Test fun heldOpsDoNotKeepTheBackgroundSocketLeaseOpen() {
        assertTrue(HeldMessages.caughtUp(true, 2UL, 2UL))
        assertFalse(HeldMessages.caughtUp(true, 3UL, 2UL))
    }

    /** Core counts what waits (`deferred_count_tracks_parked_and_held`): an answer to a held change and an op kept
     *  for another connection too, which are no messages. */
    @Test fun held_messages_caught_up_with_deferred_ops() {
        val held = """[{"id":"answer","kind":"front.review_resolve","entity_id":null,"until":70000}]"""
        assertTrue(HeldMessages.parse(held).isEmpty())
        assertTrue(HeldMessages.caughtUp(true, 2UL, 2UL))
        assertFalse("one can still go", HeldMessages.caughtUp(true, 2UL, 1UL))
        assertFalse(HeldMessages.caughtUp(false, 2UL, 2UL))
        // both places that end the lease count with core, not with the messages
        val chorus = File("src/main/kotlin/garden/vayne/chorus/data/Chorus.kt").readText()
        val calls = Regex("""HeldMessages\.caughtUp\((.*)\)\)""").findAll(chorus).map { it.groupValues[1] }.toList()
        assertEquals(List(2) { "r.settled(), r.pendingCount(), r.deferredCount()" }, calls)
    }

    /** The server asks for a paused answer again in a minute; nothing else would wake the phone for it. */
    @Test fun held_row_without_entity_id_sets_wakeup_timer() {
        val held = """[
          {"id":"late","kind":"message.send","entity_id":"message-b","until":24000},
          {"id":"answer","kind":"front.review_resolve","entity_id":null,"until":22000}
        ]"""
        assertEquals(22000L, HeldMessages.nextWakeAt(held, open = true))
        assertEquals(listOf("message-b"), HeldMessages.parse(held).map { it.messageId })
        assertNull(HeldMessages.nextWakeAt("[]", open = true))
        val chorus = File("src/main/kotlin/garden/vayne/chorus/data/Chorus.kt").readText()
        val timer = chorus.substringAfter("private fun refreshHeld(").substringBefore("heldTimer = scope.launch")
        assertTrue(timer.contains("HeldMessages.nextWakeAt(held, foreground)"))
    }

    /** A paused server refuses an answer again each minute, for as long as it is paused: with the app closed the phone
     *  would connect each time. The periodic sync takes it then; a message in slow mode still goes on time. */
    @Test fun a_paused_answer_does_not_wake_a_closed_app() {
        // placing a change writes a switch beside the answer: it names a front, and is no message either
        val answer = """{"id":"answer","review":true,"entity_id":null,"until":22000},{"id":"placed","review":true,"entity_id":"front-a","until":22000},{"id":"body","review":true,"entity_id":"front-a","until":22000}"""
        assertNull(HeldMessages.nextWakeAt("[$answer]", open = false))
        assertEquals("while the app is open, for any", 22000L, HeldMessages.nextWakeAt("[$answer]", open = true))
        assertNull(HeldMessages.nextWakeAt("[]", open = false))
        val both = """[$answer,{"id":"late","kind":"message.send","entity_id":"message-b","until":24000}]"""
        assertEquals(24000L, HeldMessages.nextWakeAt(both, open = false))
        for (kind in listOf("attachment.create", "post.attachment", "post.vote", "poll.nudge", "front.change", "pref.set")) {
            val entity = if (kind == "pref.set") "null" else "\"target\""
            val waiting = """[$answer,{"id":"op","kind":"$kind","review":false,"entity_id":$entity,"until":23000}]"""
            assertEquals(kind, 23000L, HeldMessages.nextWakeAt(waiting, open = false))
        }
        // closed while the timer ran: what it was set for is asked again before anything is woken
        val chorus = File("src/main/kotlin/garden/vayne/chorus/data/Chorus.kt").readText()
        val fired = chorus.substringAfter("heldTimer = scope.launch").substringBefore("/** Call on draft changes")
        assertTrue(fired.substringBefore("SyncWork.enqueue(ctx)").contains("if (HeldMessages.nextWakeAt(held, foreground) == next)"))
    }

    /** D-467 rule 3 (Astra r7 #5): core's `settled()` decides, not a count of caught scopes. The
     *  last restore ack asks for a check (and maybe a repair and its sweep): until core says
     *  settled the lease stays, even when every op left is held, a held restore copy included. */
    @Test fun anUnsettledEngineKeepsTheLeaseEvenWithOnlyHeldOpsLeft() {
        assertFalse(HeldMessages.caughtUp(false, 0UL, 0UL))
        assertFalse(HeldMessages.caughtUp(false, 1UL, 1UL))
    }
}
