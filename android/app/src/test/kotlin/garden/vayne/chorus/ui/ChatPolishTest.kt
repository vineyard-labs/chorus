package garden.vayne.chorus.ui

import garden.vayne.chorus.data.ChatMessage
import garden.vayne.chorus.data.ChatPresentation
import garden.vayne.chorus.data.ReadMark
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ChatPolishTest {
    @Test fun typingRefreshesAndStopsOncePerBurst() {
        val sent = mutableListOf<Boolean>()
        val session = ChatTypingSession { sent += it }
        session.stop()
        session.changed("hi")
        session.changed("hi!")
        session.changed("")
        session.stop()
        session.changed("next")
        session.stop()
        assertEquals(listOf(true, true, false, true, false), sent)
    }

    @Test fun accountMarkIncludesAllOwnExplicitMentionsAndCyclesInOrder() {
        fun message(at: Long, target: String) = ChatMessage("$at", "chat", emptyList(), "@name", at, null,
            "all", emptySet(), "someone", null, emptyList(),
            entities = """[{"type":"mention","target_type":"member","target_id":"$target"}]""")
        val messages = listOf(message(1, "a"), message(2, "b"), message(3, "foreign"), message(4, "a"))
        val unread = ChatPresentation.catchUp(messages, listOf(ReadMark("", 1, "1")), "").unreadIds
        val ids = unreadMentionIds(messages, unread, listOf("a", "b"))
        assertEquals(listOf("2", "4"), ids)
        assertEquals(listOf("4"), unreadMentionIds(messages, unread, listOf("a")))
        assertEquals("2", nextMention(ids, null))
        assertEquals("4", nextMention(ids, "2"))
        assertEquals("2", nextMention(ids, "4"))
        assertNull(nextMention(emptyList(), "4"))
    }
}
