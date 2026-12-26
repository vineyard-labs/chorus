package garden.vayne.chorus.ui

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import java.io.File
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class HeldRowFocusTest {
    @Test fun talkBackUsesOnlyTheVisiblePartOfTheRow() {
        // Compose supplies the clip. A whole row extending behind the bar would include Back.
        val main = File(requireNotNull(System.getProperty("chorus.manifest"))).parentFile
        val screen = main.resolve("kotlin/garden/vayne/chorus/ui/WaitingForYou.kt").readText()
        assertTrue(screen.contains("coordinates.boundsInWindow()"))
        val visible = Rect(0f, 100f, 300f, 400f)
        val origin = Offset(25f, 50f)
        assertFalse(heldRowContains(Offset(40f, 130f), visible, origin))
        assertTrue(heldRowContains(Offset(40f, 150f), visible, origin))
        assertFalse(heldRowContains(Offset(40f, 450f), visible, origin))
        assertFalse(heldRowContains(Offset(20f, 160f), visible, origin))
        assertFalse(heldRowContains(origin, Rect.Zero, origin))
    }
}
