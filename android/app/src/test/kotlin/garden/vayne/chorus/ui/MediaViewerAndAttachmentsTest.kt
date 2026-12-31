package garden.vayne.chorus.ui

import garden.vayne.chorus.data.ChatAttachment
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class MediaViewerAndAttachmentsTest {
    private fun attachment(id: String, mime: String, spoiler: Boolean = false, alt: String = "") =
        ChatAttachment(id, "hash-$id", null, "$id.bin", mime, 1024L, alt, spoiler)

    @Test fun mediaViewerScaleAndDoubleTap() {
        assertEquals(1f, MediaViewerMath.clampScale(0.2f), 0.001f)
        assertEquals(4f, MediaViewerMath.clampScale(9f), 0.001f)
        assertEquals(2.2f, MediaViewerMath.clampScale(2.2f), 0.001f)

        assertEquals(2.5f, MediaViewerMath.toggleDoubleTapScale(1f), 0.001f)
        assertEquals(1f, MediaViewerMath.toggleDoubleTapScale(2.5f), 0.001f)
        assertEquals(1f, MediaViewerMath.toggleDoubleTapScale(1.5f), 0.001f)
    }

    @Test fun mediaViewerPanClampsWithinZoomedBounds() {
        assertEquals(0f to 0f, MediaViewerMath.clampPan(100f, -50f, 1f, 400f, 800f))
        assertEquals(0f to 0f, MediaViewerMath.clampPan(100f, -50f, 2f, 0f, 800f))
        // At 2.5x on 400x800, maxX = 400 * 1.5 / 2 = 300, maxY = 800 * 1.5 / 2 = 600
        assertEquals(300f to -600f, MediaViewerMath.clampPan(500f, -900f, 2.5f, 400f, 800f))
        assertEquals(-120f to 240f, MediaViewerMath.clampPan(-120f, 240f, 2.5f, 400f, 800f))
    }

    @Test fun mediaViewerDismissAndPageIndicator() {
        assertEquals(1f, MediaViewerMath.dismissAlpha(0f, 360f), 0.001f)
        assertEquals(0.5f, MediaViewerMath.dismissAlpha(180f, 360f), 0.001f)
        assertEquals(0.25f, MediaViewerMath.dismissAlpha(-1000f, 360f), 0.001f)

        assertFalse(MediaViewerMath.shouldDismiss(119f, 120f))
        assertTrue(MediaViewerMath.shouldDismiss(120f, 120f))
        assertTrue(MediaViewerMath.shouldDismiss(-150f, 120f))

        assertNull(MediaViewerMath.pageIndicator(0, 1))
        assertEquals("1 / 3", MediaViewerMath.pageIndicator(0, 3))
        assertEquals("3 / 3", MediaViewerMath.pageIndicator(2, 3))

        assertEquals("Pictures/Chorus", MediaViewerMath.mediaCollectionSubdir("image/jpeg"))
        assertEquals("Movies/Chorus", MediaViewerMath.mediaCollectionSubdir("video/mp4"))
        assertEquals("Download/Chorus", MediaViewerMath.mediaCollectionSubdir("application/pdf"))
    }

    @Test fun chatAttachmentLayoutPartitionsAndCountsOverflow() {
        val items = listOf(
            attachment("1", "image/jpeg"),
            attachment("2", "video/mp4"),
            attachment("3", "image/png"),
            attachment("4", "application/pdf"),
            attachment("5", "image/webp"),
        )
        val part = ChatAttachmentLayout.partition(items)
        assertEquals(listOf("1", "3", "5"), part.images.map { it.id })
        assertEquals(listOf("2", "4"), part.others.map { it.id })
        assertTrue(ChatAttachmentLayout.isImage(items[0]))
        assertTrue(ChatAttachmentLayout.isVideo(items[1]))
        assertFalse(ChatAttachmentLayout.isVideo(items[3]))

        assertEquals(0, ChatAttachmentLayout.albumTileCount(0))
        assertEquals(3, ChatAttachmentLayout.albumTileCount(3))
        assertEquals(4, ChatAttachmentLayout.albumTileCount(7))
        assertEquals(0, ChatAttachmentLayout.albumOverflow(4))
        assertEquals(1, ChatAttachmentLayout.albumOverflow(5))
        assertEquals(4, ChatAttachmentLayout.albumOverflow(8))
    }

    @Test fun journalSinglePhotoAspectRatioClampsPortraitAndPanorama() {
        assertEquals(JournalMediaLayout.DEFAULT_SINGLE_ASPECT, JournalMediaLayout.singlePhotoAspectRatio(null, null), 0.001f)
        assertEquals(JournalMediaLayout.DEFAULT_SINGLE_ASPECT, JournalMediaLayout.singlePhotoAspectRatio(0, 100), 0.001f)
        // Portrait 9:16 (0.5625) clamps to 0.75
        assertEquals(0.75f, JournalMediaLayout.singlePhotoAspectRatio(900, 1600), 0.001f)
        // Portrait 3:4 (0.75) stays 0.75
        assertEquals(0.75f, JournalMediaLayout.singlePhotoAspectRatio(750, 1000), 0.001f)
        // Square stays 1.0
        assertEquals(1.0f, JournalMediaLayout.singlePhotoAspectRatio(1000, 1000), 0.001f)
        // Landscape 16:9 stays ~1.777
        assertEquals(16f / 9f, JournalMediaLayout.singlePhotoAspectRatio(1600, 900), 0.001f)
        // Panorama 3:1 clamps to 2.0
        assertEquals(2.0f, JournalMediaLayout.singlePhotoAspectRatio(3000, 1000), 0.001f)
    }

    @Test fun journalAttachmentStripBadgesReflectAltAndSpoiler() {
        assertEquals("+ALT", JournalAttachmentBadges.altLabel("image/jpeg", ""))
        assertEquals("+ALT", JournalAttachmentBadges.altLabel("image/png", "   "))
        assertEquals("ALT", JournalAttachmentBadges.altLabel("image/jpeg", "A cat on a sunlit windowsill"))
        assertNull(JournalAttachmentBadges.altLabel("application/pdf", ""))
        assertNull(JournalAttachmentBadges.altLabel("video/mp4", "clip"))

        assertEquals("CW", JournalAttachmentBadges.cwLabel(true))
        assertNull(JournalAttachmentBadges.cwLabel(false))
    }
}
