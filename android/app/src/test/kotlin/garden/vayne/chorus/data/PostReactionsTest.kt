package garden.vayne.chorus.data

import org.junit.Assert.assertEquals
import org.junit.Test
import org.json.JSONObject

class PostReactionsTest {
    @Test fun addAndRemoveUseTheSameSetElement() {
        val payload = PostReactions.payload("post", "member")
        assertEquals("post", payload.getString("target_id"))
        assertEquals("post", payload.getString("target_type"))
        assertEquals("member", payload.getString("member_id"))
    }

    @Test fun aReactionByAMemberWeMayNotSeeCountsAsSomeoneAndIsNeverOurs() {
        val post = JSONObject("""{"reactions":[{"emoji":"💜","member_id":null,"member_name":null},
            {"emoji":"💜","member_id":"mine","member_name":"Kai"},{"emoji":"🎉"},{"emoji":null,"member_id":"x"}]}""")
        val reactions = PostReactions.fromServer(post)
        assertEquals(listOf(PostReaction("💜", null, "Someone"), PostReaction("💜", "mine", "Kai"), PostReaction("🎉", null, "Someone")), reactions)
        // counted under its emoji
        assertEquals(2, reactions.count { it.emoji == PostReactions.HEART })
        // never taken for one of ours
        val hearts = ReactionCounts.countsOf(ReactionCounts.NONE.chips("p", reactions), PostReactions.HEART)
        assertEquals(listOf(listOf("mine"), emptyList()), hearts.map { it.ids })
        assertEquals(listOf("Kai", "Someone"), hearts.map { c -> ReactionCounts.name(c) { it } })
        // a name without a member isn't shown either
        assertEquals("Someone", PostReactions.fromServer(JSONObject("""{"reactions":[{"emoji":"💜","member_name":"Leak"}]}""")).single().memberName)
    }
}
