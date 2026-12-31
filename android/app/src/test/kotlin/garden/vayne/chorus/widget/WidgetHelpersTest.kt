package garden.vayne.chorus.widget

import java.io.File
import java.nio.file.Files
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class WidgetHelpersTest {
    private val validHash = "0123456789abcdef".repeat(4)
    private val validAccount = "12345678-1234-1234-1234-123456789abc"

    @Test
    fun sampleSizeDownsamplesLargeBitmapsToPowerOfTwo() {
        assertEquals(1, Avatars.sampleSizeFor(0, 0, 108))
        assertEquals(1, Avatars.sampleSizeFor(80, 80, 108))
        assertEquals(1, Avatars.sampleSizeFor(108, 108, 108))
        assertEquals(2, Avatars.sampleSizeFor(256, 256, 108))
        assertEquals(4, Avatars.sampleSizeFor(512, 512, 108))
        assertEquals(8, Avatars.sampleSizeFor(1024, 1024, 108))
        // Non-square images keep the shorter side at or above targetPx before oversampling.
        assertEquals(2, Avatars.sampleSizeFor(1024, 300, 108))
    }

    @Test
    fun resolveCachedBlobFileChecksPendingKeptAndKindCaches() {
        val root = Files.createTempDirectory("chorus-widget-avatars").toFile()
        try {
            val filesDir = File(root, "files").apply { mkdirs() }
            val cacheDir = File(root, "cache").apply { mkdirs() }

            assertNull(Avatars.resolveCachedBlobFile(filesDir, cacheDir, null, validAccount))
            assertNull(Avatars.resolveCachedBlobFile(filesDir, cacheDir, "not-a-hash", validAccount))
            assertNull(Avatars.resolveCachedBlobFile(filesDir, cacheDir, validHash, validAccount))

            val chatFile = File(cacheDir, "chat-blobs/$validHash").apply {
                parentFile?.mkdirs()
                writeText("chat")
            }
            assertEquals(chatFile, Avatars.resolveCachedBlobFile(filesDir, cacheDir, validHash, validAccount))

            val avatarFile = File(cacheDir, "avatar-blobs/$validHash").apply {
                parentFile?.mkdirs()
                writeText("avatar")
            }
            assertEquals(avatarFile, Avatars.resolveCachedBlobFile(filesDir, cacheDir, validHash, validAccount))

            val keptFile = File(filesDir, "kept-blobs/$validAccount/$validHash").apply {
                parentFile?.mkdirs()
                writeText("kept")
            }
            // Invalid account skips kept-blobs and falls back to cache.
            assertEquals(avatarFile, Avatars.resolveCachedBlobFile(filesDir, cacheDir, validHash, "bad-id"))
            assertEquals(keptFile, Avatars.resolveCachedBlobFile(filesDir, cacheDir, validHash, validAccount))

            val pendingFile = File(filesDir, "pending-blobs/$validHash").apply {
                parentFile?.mkdirs()
                writeText("pending")
            }
            assertEquals(pendingFile, Avatars.resolveCachedBlobFile(filesDir, cacheDir, validHash, validAccount))
        } finally {
            root.deleteRecursively()
        }
    }

    @Test
    fun formatQsDurationFormatsCompactly() {
        val now = 10_000_000L
        assertEquals("now", formatQsDuration(now, now))
        assertEquals("now", formatQsDuration(now + 5_000L, now))
        assertEquals("now", formatQsDuration(now - 30_000L, now))
        assertEquals("12m", formatQsDuration(now - 12 * 60_000L, now))
        assertEquals("2h", formatQsDuration(now - 2 * 60 * 60_000L, now))
        assertEquals("2h 15m", formatQsDuration(now - (2 * 60 + 15) * 60_000L, now))
        assertEquals("1d", formatQsDuration(now - 24 * 60 * 60_000L, now))
        assertEquals("1d 3h", formatQsDuration(now - 27 * 60 * 60_000L, now))
    }

    @Test
    fun qsTileStateHandlesEmptySingleAndMultipleFronters() {
        val now = 10_000_000L
        val empty = qsTileState(emptyList(), null, now)
        assertEquals("Fronting", empty.label)
        assertEquals("Tap to switch", empty.subtitle)
        assertFalse(empty.active)

        val oneNoSince = qsTileState(listOf("Ash"), null, now)
        assertEquals("Ash", oneNoSince.label)
        assertEquals("Tap to switch", oneNoSince.subtitle)
        assertTrue(oneNoSince.active)

        val two = qsTileState(listOf("Ash", "Kai"), now - 45 * 60_000L, now)
        assertEquals("Ash & Kai", two.label)
        assertEquals("45m", two.subtitle)
        assertTrue(two.active)

        val three = qsTileState(listOf("Ash", "Kai", "Rin"), now - 90 * 60_000L, now)
        assertEquals("Ash, Kai & Rin", three.label)
        assertEquals("1h 30m", three.subtitle)
        assertTrue(three.active)
    }
}
