package garden.vayne.chorus.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class HeldMessagesTest {
    @Test fun keepsOnlyMessagesAndOrdersTheNextWake() {
        val held = HeldMessages.parse("""[
          {"id":"late","entity_id":"message-b","until":24000},
          {"id":"no-entity","entity_id":null,"until":22000},
          {"id":"first","entity_id":"message-a","until":21000}
        ]""")
        assertEquals(listOf("message-a", "message-b"), held.map { it.messageId })
        assertEquals(21000L, held.first().until)
    }

    @Test fun heldOpsDoNotKeepTheBackgroundSocketLeaseOpen() {
        assertTrue(HeldMessages.caughtUp(true, 2UL, 2))
        assertFalse(HeldMessages.caughtUp(true, 3UL, 2))
    }

    /** D-467 rule 3 (Astra r7 #5): core's `settled()` decides, not a count of caught scopes. The
     *  last restore ack asks for a check (and maybe a repair and its sweep): until core says
     *  settled the lease stays, even when every op left is held, a held restore copy included. */
    @Test fun anUnsettledEngineKeepsTheLeaseEvenWithOnlyHeldOpsLeft() {
        assertFalse(HeldMessages.caughtUp(false, 0UL, 0))
        assertFalse(HeldMessages.caughtUp(false, 1UL, 1))
    }
}
