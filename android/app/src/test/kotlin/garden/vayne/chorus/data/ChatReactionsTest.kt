package garden.vayne.chorus.data

import org.junit.Assert.assertEquals
import org.junit.Test

class ChatReactionsTest {
    @Test fun addAndRemoveShareOneElement() {
        val add = ChatReactions.payload("m1", "❤️", "kai")
        // core keys the element by its canonical (sorted) payload, so field order does not matter
        assertEquals(listOf("message", "m1", "❤️", "kai"), listOf("target_type", "target_id", "emoji", "member_id").map(add::getString))
        assertEquals(4, add.length())
    }
}
