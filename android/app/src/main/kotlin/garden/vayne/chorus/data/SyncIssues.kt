package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject

/**
 * F10.4 Sync issues in words: what a refused op was ("Edit to a message in #general"), why it
 * wasn't saved, the text it carried and who wrote it; and the *Fixed* list, ops sent again from
 * here, kept on this device for a week.
 */
object SyncIssues {
    /** One retried issue: its [title] when it was retried, the new op, and when. */
    data class Fixed(val title: String, val opId: String, val at: Long)

    const val KEY = "sync:fixed"
    private const val WEEK = 7 * 86_400_000L
    private const val KEEP = 20

    /** "Edit to a message in #general", "Post “A quiet afternoon”", "Change to Kai". */
    fun title(issue: SyncIssue, model: Model): String {
        val p = issue.payload
        val channelId = p.optString("channel_id").ifEmpty { null }
            ?: issue.entityId?.let { id -> model.searchMessages.firstOrNull { it.id == id }?.channelId }
        val where = channelId?.let { id -> model.channels.firstOrNull { it.id == id }?.let { " in #${it.name}" } }.orEmpty()
        val post = issue.entityId?.let { id -> model.posts.firstOrNull { it.id == id } }
        val postName = (p.optString("title").ifEmpty { null } ?: post?.title?.ifEmpty { null })?.let { "“$it”" }
        val memberName = (p.optString("name").ifEmpty { null } ?: issue.entityId?.let { model.member(it)?.shownName })
        return when (issue.kind) {
            "remap.create" -> "Remap not recorded"
            "remap.reverse" -> "Remap not reversed"
            "message.send" -> "Message$where"
            "message.forward" -> "Forwarded message$where"
            "message.edit" -> "Edit to a message$where"
            "message.delete" -> "Deleting a message$where"
            "post.create" -> postName?.let { "Post $it" } ?: "Journal post"
            "post.edit" -> "Edit to ${postName ?: "a post"}"
            "post.delete" -> "Deleting ${postName ?: "a post"}"
            "member.create" -> memberName?.let { "New member $it" } ?: "New member"
            "member.update" -> memberName?.let { "Change to $it" } ?: "Change to a member"
            "switch", "front.switch" -> "Switch"
            else -> {
                val (thing, verb) = issue.kind.split('.', limit = 2).let { it[0] to it.getOrElse(1) { "" } }
                val noun = thing.replace('_', ' ')
                when (verb) {
                    "create" -> "New $noun"
                    "delete" -> "Deleting a $noun"
                    else -> "Change to a $noun"
                }
            }
        }
    }

    /** "Not saved · the channel was deleted": the server's reason, as a sentence's tail. */
    fun reason(issue: SyncIssue): String = reason(issue.code, issue.message)

    fun reason(code: String, message: String): String = "Not saved · ${why(code, message).replaceFirstChar { it.lowercase() }}"

    private fun why(code: String, message: String): String = message.trim().trimEnd('.').ifEmpty { code.replace('_', ' ') }

    /** The words the person wrote, if the op carried any. */
    fun text(issue: SyncIssue): String = issue.payload.let { p ->
        p.optString("text").ifEmpty { p.optString("body") }
    }

    /** Who wrote it: the acting member, else the first author. */
    fun author(issue: SyncIssue): String? = issue.memberId
        ?: issue.payload.optJSONArray("authors")?.optString(0)?.ifEmpty { null }

    /**
     * One card: the [issues] it stands for, which go together; [lines], each its own sentence; [why], the server's
     * reason after them; and [more], a list that can be long (a remap's changes, or its edits that weren't made).
     * [confirm] is asked before it goes. [retry]: sending it again can help. [dismiss]: the button says Dismiss, since
     * nothing of ours is thrown away with it.
     */
    data class Card(val issues: List<SyncIssue>, val title: String, val lines: List<String>, val why: String? = null,
        val more: List<String> = emptyList(), val confirm: Pair<String, String>? = null, val retry: Boolean = false,
        val dismiss: Boolean = true) {
        val id get() = issues.first().id
        val text get() = (lines + listOfNotNull(why?.let { "$it." })).joinToString(" ")
    }

    /** The core's own codes, and those of the server for held changes. */
    private const val BEFORE_UPDATE = "made_before_update"
    private const val NOT_UNPACKED = "remap_unpacked"
    const val APPLIED = "already_applied"
    private const val ERASED = "already_erased"

    /** The held change an item is of: a held item's id is `held:<op>`, or `held:<op>#<reason>`. */
    private fun heldOp(item: String): String? = item.takeIf { it.startsWith("held:") }?.removePrefix("held:")?.substringBefore('#')

    /** The held change an issue is about: an answer to it, or what was to take its place. */
    private fun about(issue: SyncIssue): String? = when (issue.kind) {
        "front.review_resolve" -> heldOp(issue.payload.optString("review_id"))
        "front.change" -> issue.payload.idsOf("replaces").firstNotNullOfOrNull(::heldOp)
        else -> null
    }

    /** Whether a card about this one needs the remap list or the held view to say what it is about. */
    fun needsRemaps(issue: SyncIssue): Boolean = issue.kind.startsWith("remap.")

    /**
     * What the page shows, in the order core lists it. [remaps] are `remaps()`'s rows and [held] is `heldView()`: a
     * remap whose edits weren't all made is in one or the other. [gone] names members who were deleted.
     */
    internal fun cards(issues: List<SyncIssue>, model: Model, remaps: List<JSONObject> = emptyList(), held: JSONObject? = null,
        gone: Map<String, String> = emptyMap()): List<Card> {
        fun name(id: String) = model.member(id)?.shownName ?: gone[id] ?: "Someone"
        fun changes(p: JSONObject) = p.rowsOf("entries").map { RemapChange.read(it).line(::name) }
        // one card for a held change, whatever of it was refused: its answers (D-547), what was to take its place, and the
        // answer that said so. Let go of as one
        val groups = issues.groupBy { i -> about(i)?.let { "change $it" } ?: "issue ${i.id}" }
        return groups.values.map { group ->
            val issue = group.first()
            val p = issue.payload
            when {
                issue.code == BEFORE_UPDATE -> Card(group, title(issue, model), listOfNotNull(
                    "Made before the update: make this remap again.",
                    when {
                        p.optBoolean("partial_sent") -> SENT_STAYS
                        p.optInt("new_members") > 0 -> "New members it created are already saved and ready to pick."
                        else -> null
                    }), more = changes(p), confirm = LET_GO)
                issue.code == NOT_UNPACKED -> Card(group, "Some remap edits weren't made", emptyList(),
                    more = notMade(issue, remaps, held, ::name) { id -> model.groups.firstOrNull { it.id == id }?.name ?: "a group" })
                issue.kind == "remap.create" -> {
                    val line = if (!p.has("plan")) "Nobody reads as anyone else. $SENT_STAYS"
                        else "Nobody reads as anyone else." + if (p.idsOf("companion_ids").isEmpty()) "" else " New members it created stay."
                    // with held review a remap is made again in its sheet, where what changed since is seen first: so the
                    // card says what it was, and asks before that is gone
                    if (p.has("plan") || held?.optBoolean("on") == true)
                        Card(group, title(issue, model), listOfNotNull(line, sentence(issue.message)), more = changes(p), confirm = LET_GO)
                    else Card(group, title(issue, model), listOf(line), why(issue.code, issue.message), retry = true, dismiss = false)
                }
                about(issue) != null -> when {
                    // the change is gone, so it can't be looked at again
                    group.any { it.code == ERASED } -> Card(group, "Change not placed", listOf("This change was deleted forever on another device."))
                    group.any { it.code == APPLIED } -> Card(group, "Change not deleted", listOf(HeldUi.NOT_ERASED))
                    else -> Card(group, "Change not saved", listOf(HeldUi.REFUSED))
                }
                else -> Card(group, title(issue, model), listOf(reason(issue)), retry = true, dismiss = false)
            }
        }
    }

    private val LET_GO = "Discard this remap?" to "It is removed from this device. Any new members stay."

    /** The server's own words, if it gave any: a code is not one of them. */
    private fun sentence(message: String): String? = message.trim().trimEnd('.').takeIf { it.isNotEmpty() }?.let { "${it.replaceFirstChar(Char::uppercase)}." }

    private const val SENT_STAYS = "Members it created or archived stay that way."

    /** What of a remap's plan the server refused, an entry at a time (REMAP_SHEET §10); what was only changed since says nothing. */
    private fun notMade(issue: SyncIssue, remaps: List<JSONObject>, held: JSONObject?, name: (String) -> String,
        group: (String) -> String): List<String> {
        val ops = held?.optJSONObject("ops")
        val plan = (remaps.firstOrNull { it.optString("id") == issue.entityId }
            ?: ops?.keys()?.asSequence()?.map { ops.getJSONObject(it) }
                ?.firstOrNull { it.optString("entity_id") == issue.entityId }?.optJSONObject("payload"))?.optJSONObject("plan")
        val edits = plan?.rowsOf("edits").orEmpty()
        val lines = issue.payload.rowsOf("unpacked").flatMap { done ->
            done.rowsOf("outcomes").filter { it.optString("result") == "refused" }.flatMap { o ->
                val why = o.optString("why")
                val at = o.optJSONArray("indexes")?.let { a -> List(a.length()) { a.getInt(it) } }.orEmpty()
                if (done.optString("part") == "trash") listOf(notMoved(at.size, why))
                else at.map { i -> edits.getOrNull(i)?.let { notMade(it, why, name, group) } }
            }
        }
        // a line that can't name its edit says nothing; then the one that covers them all
        return if (plan == null || lines.isEmpty() || null in lines) listOf("Some edits of a remap weren't made.") else lines.filterNotNull()
    }

    private fun notMoved(n: Int, why: String): String {
        val what = if (n == 1) "a switch" else "$n switches"
        return if (why == "gone") "Couldn't move $what to Trash: ${if (n == 1) "it's" else "they're"} no longer here."
            else "Couldn't apply moving $what to Trash: $CANT"
    }

    private const val CANT = "it can't be made as things are now."

    private fun notMade(edit: JSONObject, why: String, name: (String) -> String, group: (String) -> String): String {
        val p = edit.optJSONObject("payload") ?: JSONObject()
        val lost = mapOf("deleted" to "was deleted.", "gone" to "is no longer here.")[why]
        return when (edit.optString("kind")) {
            "handle.move" -> {
                val handle = "@${p.optString("handle")}"
                val to = name(p.optString("to"))
                when (why) {
                    "taken" -> "Couldn't move $handle to $to: $handle is taken."
                    "gone" -> "Couldn't move $handle to $to: $to is no longer here."
                    else -> "Couldn't apply moving $handle to $to: $CANT"
                }
            }
            "member.archive" -> name(edit.optString("entity_id")).let { who ->
                if (lost != null) "Couldn't archive $who: $who $lost" else "Couldn't apply archiving $who: $CANT"
            }
            "group.add_member" -> {
                val who = name(p.optString("member_id"))
                val into = group(edit.optString("entity_id"))
                if (lost != null) "Couldn't add $who to $into: $who $lost" else "Couldn't apply adding $who to $into: $CANT"
            }
            else -> "Couldn't apply an edit: $CANT"
        }
    }

    fun parseFixed(json: String?): List<Fixed> = runCatching {
        val rows = JSONArray(json ?: return emptyList())
        (0 until rows.length()).mapNotNull { n ->
            val r = rows.optJSONObject(n) ?: return@mapNotNull null
            Fixed(r.optString("title"), r.optString("op").ifEmpty { return@mapNotNull null }, r.optLong("at"))
        }
    }.getOrDefault(emptyList())

    fun encodeFixed(rows: List<Fixed>): String = JSONArray().apply {
        rows.forEach { put(JSONObject().put("title", it.title).put("op", it.opId).put("at", it.at)) }
    }.toString()

    /** Newest first, a week at most, [KEEP] at most. */
    fun withFixed(rows: List<Fixed>, added: Fixed, now: Long): List<Fixed> =
        (listOf(added) + rows.filter { it.opId != added.opId }).filter { now - it.at < WEEK }.take(KEEP)

    /** What's still worth showing: a retry refused again is an issue again, not fixed. */
    fun shownFixed(rows: List<Fixed>, now: Long, status: (String) -> String): List<Pair<Fixed, Boolean>> =
        rows.filter { now - it.at < WEEK }.mapNotNull { f ->
            // the op is written before it's listed here, so one the replica no longer holds was saved
            when (status(f.opId)) {
                "pending" -> f to false
                "refused" -> null
                else -> f to true
            }
        }
}
