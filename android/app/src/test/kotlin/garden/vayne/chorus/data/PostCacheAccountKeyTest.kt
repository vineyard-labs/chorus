package garden.vayne.chorus.data

import garden.vayne.chorus.ui.ChatLinkPostCache
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/** I3x Round 7: remote post caches are keyed by (viewerAccountId, postId) and cleared on sign-out/erase. */
class PostCacheAccountKeyTest {
    private fun reply(id: String, author: String, text: String) =
        ThreadReply(id, listOf(author), text, null, null, 1_000L)

    @Test fun remotePostsDoNotLeakAcrossAccounts() {
        RemotePosts.clear()
        val wrenView = reply("p1", "Wren", "hello")
        val emberView = reply("p1", "Ember", "hello")

        RemotePosts.put("acct-a", "p1", wrenView)
        assertEquals(wrenView, RemotePosts.cached("acct-a", "p1"))
        assertNull(RemotePosts.cached("acct-b", "p1"))
        assertNull(RemotePosts.cached(null, "p1"))

        RemotePosts.put("acct-b", "p1", emberView)
        assertEquals(wrenView, RemotePosts.cached("acct-a", "p1"))
        assertEquals(emberView, RemotePosts.cached("acct-b", "p1"))

        RemotePosts.clear()
        assertNull(RemotePosts.cached("acct-a", "p1"))
        assertNull(RemotePosts.cached("acct-b", "p1"))
    }

    @Test fun chatLinkPostCacheDoesNotLeakAcrossAccounts() {
        ChatLinkPostCache.clear()
        val wrenView = Result.success(reply("p2", "Wren", "linked"))
        val deniedView = Result.success<ThreadReply?>(null)

        ChatLinkPostCache.put("acct-a", "p2", wrenView)
        assertEquals(wrenView, ChatLinkPostCache.get("acct-a", "p2"))
        assertNull(ChatLinkPostCache.get("acct-b", "p2"))
        assertNull(ChatLinkPostCache.get(null, "p2"))

        ChatLinkPostCache.put("acct-b", "p2", deniedView)
        assertEquals(wrenView, ChatLinkPostCache.get("acct-a", "p2"))
        assertEquals(deniedView, ChatLinkPostCache.get("acct-b", "p2"))

        ChatLinkPostCache.clear()
        assertNull(ChatLinkPostCache.get("acct-a", "p2"))
        assertNull(ChatLinkPostCache.get("acct-b", "p2"))
    }
}
