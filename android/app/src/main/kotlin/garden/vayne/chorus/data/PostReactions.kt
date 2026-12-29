package garden.vayne.chorus.data

import org.json.JSONObject

/** Said when a tap on a reaction changes nothing because it may not. */
class ReactionRefused : IllegalStateException("Nothing changed: not everyone in this reaction may react here now.")

object PostReactions {
    /** Said when it could not be saved. */
    const val NOT_SAVED = "Nothing changed: this reaction couldn’t be saved."
    const val HEART = "💜"

    /** Who may be picked to react to a post (D-142): every active member of ours, also who somebody else became. */
    fun writers(model: Model, accountId: String): List<Member> = model.active.filter { ownMember(it.createdByAccountId, accountId) }

    /** Who a tap on a post acts as (web's postSpeaker): whoever fronts, as who they are now; nobody fronts: the
     * first of ours by the name shown. Never somebody who is another member now. */
    fun speaker(model: Model, accountId: String): Member? = ChatCompose.members(model, accountId).let { live ->
        Reply.speaker(model)?.let { front -> live.firstOrNull { it.id == front.id } } ?: live.firstOrNull()
    }

    /** Exact set element shared by add and remove, as required by the core projection. */
    fun payload(postId: String, memberId: String, emoji: String = HEART): JSONObject = JSONObject()
        .put("target_type", "post").put("target_id", postId).put("emoji", emoji).put("member_id", memberId)

    /** Our members' reactions to a post, checked against the latest model. Whoever adds must be able to
     * write now; a reaction of somebody archived may still be taken back, one of somebody in Trash may
     * not (the server's rule). Null: not everyone may, and nothing is to change. */
    fun opsNow(model: Model, accountId: String, postId: String, emoji: String, change: ManyMembers.Change): List<ChatManage.QueuedOp>? {
        val own = model.members.filter { ownMember(it.createdByAccountId, accountId) }.mapTo(HashSet()) { it.id }
        val writers = writers(model, accountId).mapTo(HashSet()) { it.id }
        if (accountId.isBlank() || !change.add.all { it in writers } || !change.remove.all { it in own }) return null
        return change.add.map { ChatManage.QueuedOp("post.react", postId, payload(postId, it, emoji), "account:$accountId") } +
            change.remove.map { ChatManage.QueuedOp("post.unreact", postId, payload(postId, it, emoji), "account:$accountId") }
    }

    /** A post's reactions as the server lists them; one by a member this account may not see comes
     * with no member and no name (D-154) and still counts, as "Someone". */
    fun fromServer(post: JSONObject): List<PostReaction> {
        val rows = post.optJSONArray("reactions") ?: return emptyList()
        fun JSONObject.text(key: String) = optString(key).takeIf { has(key) && !isNull(key) && it.isNotBlank() && it != "null" }
        return (0 until rows.length()).mapNotNull { i -> rows.optJSONObject(i)?.let { row ->
            val emoji = row.text("emoji") ?: return@let null
            val memberId = row.text("member_id")
            PostReaction(emoji, memberId, memberId?.let { row.text("member_name") } ?: "Someone")
        } }
    }
}
