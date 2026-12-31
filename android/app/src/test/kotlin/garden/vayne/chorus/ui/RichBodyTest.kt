package garden.vayne.chorus.ui

import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import org.junit.Assert.assertEquals
import org.junit.Test

class RichBodyTest {
    @Test fun collapsedQuoteOmitsHiddenActionsAndKeepsFollowingOffsets() {
        val body = buildAnnotatedString {
            append("a\nb\nc\nd link")
            addStringAnnotation("expandable", "0", 0, 7)
            addStringAnnotation("profile", "member", 6, 7)
            addStringAnnotation("link", "url", 8, 12)
        }
        val folded = foldQuotes(body, emptyList(), SpanStyle())
        assertEquals("a\nb\nc…  Show more link", folded.text)
        assertEquals(0, folded.getStringAnnotations("profile", 0, folded.length).size)
        val link = folded.getStringAnnotations("link", 0, folded.length).single()
        assertEquals("link", folded.text.substring(link.start, link.end))
        val open = foldQuotes(body, listOf(0), SpanStyle())
        assertEquals("a\nb\nc\nd  Show less link", open.text)
        assertEquals("member", open.getStringAnnotations("profile", 0, open.length).single().item)
    }

    @Test fun previewKeepsSurrogatePairTogether() {
        val prefix = "x".repeat(179) + "\uD83D\uDE00"
        val body = buildAnnotatedString {
            append(prefix + "tail")
            addStringAnnotation("expandable", "0", 0, length)
        }
        assertEquals(prefix + "…  Show more", foldQuotes(body, emptyList(), SpanStyle()).text)
    }
}
