package garden.vayne.chorus.data

import org.junit.Assert.*
import org.junit.Test

/** A thread's reply opener (D-440): it starts from the parent's audience, so there is none until
 * the parent is known. */
class ReplyLaunchTest {
    private fun own(id: String, visibility: String) =
        JournalPost(id, "note", listOf("m1"), null, "", 0L, null, visibility, null, null, emptyList())

    private fun remote(id: String, visibility: String?, account: String = "other", handle: String = "stars") =
        ThreadReply(id, listOf("Star"), "", null, null, 0L, accountId = account, handle = handle, visibilityRaw = visibility)

    @Test fun threadReplyWaitsUntilTheParentHasLoaded() {
        assertNull(ReplyLaunch.forThread("p1", null, null, "me", emptySet()))
    }

    @Test fun threadReplyToOwnPostKeepsItsAudience() {
        val launch = ReplyLaunch.forThread("p1", own("p1", "friends"), null, "me", emptySet())
        assertEquals(ReplyLaunch("p1", Audience("friends")), launch)
    }

    @Test fun threadReplyToAnotherAccountsPostMapsAcrossAndNamesThem() {
        val launch = ReplyLaunch.forThread("p1", null, remote("p1", """{"mode":"friends"}"""), "me", emptySet())
        assertEquals(ReplyLaunch("p1", Audience("friends"), "other", "stars"), launch)
    }

    @Test fun ownPostLoadedFromTheServerIsStillOwn() {
        val launch = ReplyLaunch.forThread("p1", null, remote("p1", """{"mode":"followers"}""", account = "me"), "me", emptySet())
        assertEquals(ReplyLaunch("p1", Audience("followers")), launch)
    }

    /** MainActivity keeps a pending reply across rotation and theme changes as this text. */
    @Test fun aPendingReplySurvivesBeingSavedAsText() {
        for (launch in listOf(ReplyLaunch("p1", Audience("buckets", listOf("close", "family"))),
            ReplyLaunch("p2", Audience("followers"), "other", "stars"))) {
            assertEquals(launch, ReplyLaunch.decode(launch.encode()))
        }
    }

    @Test fun unreadableSavedReplyIsDropped() {
        assertNull(ReplyLaunch.decode("not json"))
        assertNull(ReplyLaunch.decode("""{"audience":{"mode":"friends"}}"""))
    }
}
