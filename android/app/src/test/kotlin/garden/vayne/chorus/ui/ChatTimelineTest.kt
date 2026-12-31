package garden.vayne.chorus.ui

import garden.vayne.chorus.data.ChatMessage
import org.junit.Assert.*
import org.junit.Test

class ChatTimelineTest {
    private fun message(id: String, time: Long, text: String) =
        ChatMessage(id, "channel", emptyList(), text, time, null, "all", emptySet(), null, null, emptyList())

    @Test fun searchIncludesOlderMessagesNewestFirst() {
        val rows = (0..250).map { message("m$it", it.toLong(), if (it % 100 == 0) "Needle" else "other") }
        assertEquals(listOf("m200", "m100", "m0"), chatMatches(rows, " needle "))
        assertTrue(chatMatches(rows, " ").isEmpty())
        assertTrue(chatMatches(rows, "missing").isEmpty())
    }

    @Test fun dateStartsAtLocalMidnightAndKeepsTimelineOrder() {
        val noon = java.util.Calendar.getInstance().apply { set(2026, 5, 10, 12, 0) }.timeInMillis
        val start = chatDayStart(noon)
        val rows = listOf(message("before", start - 1, ""), message("first", start, ""), message("second", start, ""))
        assertEquals("first", chatDateTarget(rows, noon))
        assertNull(chatDateTarget(rows.take(1), noon))
        assertEquals("later", chatDateTarget(listOf(message("later", noon + 1, "")), noon))
    }

    @Test fun avatarDragHasADeadZoneAndTwoDirections() {
        assertNull(chatSwipeAction(63f, 64f))
        assertNull(chatSwipeAction(-63f, 64f))
        assertEquals("pin", chatSwipeAction(64f, 64f))
        assertEquals("mute", chatSwipeAction(-80f, 64f))
    }
}
