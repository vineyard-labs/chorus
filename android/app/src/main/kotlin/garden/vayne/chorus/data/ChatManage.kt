package garden.vayne.chorus.data

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject

/**
 * Making and editing chats (D-098, D-099; web's chat-manage.ts): whose a private chat in a DM is
 * on each side, finding one before making another, and who may change a space.
 */
object ChatManage {
    /** The sides of a private chat: our members it is kept to, and the other account's. */
    data class Sides(val mine: List<String>, val theirs: List<String>)
    data class ClosedChatState(val text: String, val composerLine: String?, val remapId: String?, val isDm: Boolean)
    data class SendCheck(val ok: Boolean, val reason: String? = null, val authors: List<String> = emptyList())
    data class QueuedOp(val kind: String, val entityId: String?, val payload: JSONObject, val scope: String) {
        /** As core takes one op of a batch. */
        fun json(id: String): JSONObject = JSONObject().put("id", id).put("kind", kind).put("scope", scope)
            .put("entity_id", entityId ?: JSONObject.NULL).put("payload", payload)
    }
    data class ClosedAnnouncementState(val channelId: String? = null, val closedKey: String? = null)

    /** What one send turn reads on the store thread: the latest model, and the projection it came from. */
    class SendTurn(val sendModel: Model, projection: () -> JSONObject?) {
        private val p by lazy(projection)

        // A remote-only hit has no locally verifiable audience. Leave it read-only.
        internal fun localMessage(id: String) = p?.let { Model.messageCards(it, setOf(id))[id] }

        /**
         * A thread's parent channel as the store has it this turn, from its indexes or else the replica's
         * row for the parent message; null outside threads. Throws when the ancestry is unknown, or when
         * the composer's [shown] parent is another channel (it was read for another thread, or moved).
         */
        fun liveThreadParent(channel: ChatChannel, shown: ChatChannel?): ChatChannel? {
            if (channel.kind != "thread") return null
            val live = ChatThreads.parentChannel(sendModel, channel)
                ?: p?.let { ChatThreads.parentChannelFromProjection(it, sendModel, channel) }
            check(live != null && (shown == null || shown.id == live.id)) { THREAD_GONE }
            return live
        }
    }

    /** Derive the target and authors from the final payload on the store thread. */
    internal fun checkedMessageOp(
        model: Model, account: String, id: String, payload: JSONObject, scope: String,
        viewingAs: String? = null, ancestors: Map<String, ChatMessage> = emptyMap(),
        parent: ChatChannel? = null, quotedIds: List<String> = emptyList(), forward: Boolean = false,
    ): QueuedOp {
        val channelId = payload.getString("channel_id")
        val authors = payload.getJSONArray("authors")
        val result = canSendNow(model, channelId, account, List(authors.length()) { authors.getString(it) },
            quotedIds = quotedIds, viewingAs = viewingAs, parentChannelHint = parent, ancestors = ancestors)
        check(result.ok) { result.reason ?: "This chat is no longer available." }
        check(model.channels.any { it.id == channelId && scope == "space:${it.spaceId}" })
        return QueuedOp(if (forward) "message.forward" else "message.send", id, payload, scope)
    }

    internal fun attachmentOp(id: String, payload: JSONObject, scope: String, kind: String = "attachment.create"): QueuedOp {
        require(kind == "attachment.create" || kind == "post.attachment")
        return QueuedOp(kind, id, payload, scope)
    }

    const val THREAD_GONE = "This thread is no longer available."

    /** Run validation and op construction against the latest store-thread model atomically before committing [commit]. */
    suspend fun <T> runValidatedSend(
        dispatcher: CoroutineDispatcher,
        readLatest: () -> Pair<Model, String>,
        validateAndBuild: (Model, String) -> Pair<List<QueuedOp>, T>,
        commit: (List<QueuedOp>) -> Unit,
    ): T = withContext(dispatcher) {
        val (latest, account) = readLatest()
        val (ops, result) = validateAndBuild(latest, account)
        if (ops.isNotEmpty()) commit(ops)
        result
    }

    const val COMPOSER_CLOSED = "You can't write here any more."

    fun nextClosedAnnouncement(
        prev: ClosedAnnouncementState,
        channelId: String?,
        closedKey: String?,
        text: String,
    ): Pair<ClosedAnnouncementState, String?> {
        if (channelId != prev.channelId) return ClosedAnnouncementState(channelId, closedKey) to null
        if (closedKey == null) return ClosedAnnouncementState(channelId, null) to null
        if (closedKey != prev.closedKey) return ClosedAnnouncementState(channelId, closedKey) to text
        return prev to null
    }

    /** What a closed chat shows instead of its messages and composer; null while it is open for us, or kept open. */
    fun closedUi(channel: ChatChannel, model: Model, own: Set<String>, parentHint: ChatMessage? = null, parentChannelHint: ChatChannel? = null): ClosedChatState? {
        val closed = privateChatState(channel, model, own, parentHint, parentChannelHint).closed ?: return null
        val isDm = parentChannel(channel, model, parentHint, parentChannelHint)
            ?.let { root -> sides(root, model.spaces.firstOrNull { it.id == root.spaceId }, own) }?.mine?.isNotEmpty() == true
        val text = Lineage.closedLine(closed.memberIds, model::memberName)
        return ClosedChatState(text = text, composerLine = if (isDm) COMPOSER_CLOSED else null, remapId = closed.remapId, isDm = isDm)
    }

    /** A private chat that a maintainer keeps open: [by], who they read as now, and who of ours [ended]. */
    data class KeptOpen(val by: List<String>, val ended: Lineage.ClosedChat)
    /** [members]: whose chat it is now on our side: who the listed members read as, or whoever keeps it open. */
    data class PrivateChatState(val closed: Lineage.ClosedChat?, val keptOpen: KeptOpen?, val members: List<String>)

    /**
     * THE answer to "did this private chat close for us, or does somebody keep it open?" (IDENTITY §4.5, D-443), for a
     * thread too. Core's, wherever stored rows make core answer for chats at all ([Model.acting]: a live maintainer
     * always does); without them lineage alone says the same.
     */
    fun privateChatState(channel: ChatChannel, model: Model, own: Set<String>, parentHint: ChatMessage? = null,
        parentChannelHint: ChatChannel? = null, now: Long = System.currentTimeMillis()): PrivateChatState {
        val root = parentChannel(channel, model, parentHint, parentChannelHint)
        val listed = root?.let { keptMembers(it, model, own) }.orEmpty()
        val lineage = model.lineage
        val open = PrivateChatState(null, null, lineage?.currentIds(listed) ?: listed)
        if (root == null || lineage == null || listed.isEmpty()) return open
        if (!model.acting) return lineage.closedFor(listed)?.let { PrivateChatState(it, null, emptyList()) } ?: open
        val access = deviceIdentity(model, model.viewerAccountId.orEmpty())?.access(root.id, now) ?: return open
        val ended = Lineage.ClosedChat(listed, listed.firstNotNullOfOrNull(lineage::endedBy))
        if (access.optBoolean("closed_for_us")) return PrivateChatState(ended, null, emptyList())
        // `kept` also holds everyone inside the maintainer's subsystem: only the maintainer is named
        val kept = access.ids("kept")
        val by = lineage.maintainersIn(access.rowsOf("why")).filter { it in kept }
        return if (by.isEmpty()) open else PrivateChatState(null, KeptOpen(by, ended), by)
    }

    fun threadSendingReady(channel: ChatChannel, parentChannel: ChatChannel?): Boolean =
        channel.kind != "thread" || parentChannel != null

    private fun parentChannel(channel: ChatChannel, model: Model, parentHint: ChatMessage? = null, parentChannelHint: ChatChannel? = null): ChatChannel? {
        var current = channel
        val seen = HashSet<String>()
        while (current.kind == "thread" && seen.add(current.id)) {
            val known = parentHint?.takeIf { it.id == current.parentMessageId }?.channelId
                ?: model.searchMessages.firstOrNull { it.id == current.parentMessageId }?.channelId
                ?: model.chatMessages.values.asSequence().flatten().firstOrNull { it.id == current.parentMessageId }?.channelId
            // a hinted parent stands only where the indexes know none, and never against them; it is
            // read again from the model, so its kept speakers are today's, not the hint's
            val hinted = parentChannelHint?.takeIf { current === channel }?.id
            if (known != null && hinted != null && known != hinted) return null
            val parentChannelId = known ?: hinted ?: return null
            current = model.channels.firstOrNull { it.id == parentChannelId && it.spaceId == current.spaceId } ?: return null
        }
        return current
    }

    /** A channel in a DM space whose `member_ids` name someone; null when it isn't one. D-098 is for
     * DMs only (D-155): a channel kept to some members in a shared space is an ordinary channel. */
    fun sides(channel: ChatChannel, space: ChatSpace?, own: Set<String>): Sides? {
        if (space?.kind != "dm" || channel.memberIds.isEmpty()) return null
        val (mine, theirs) = channel.memberIds.partition { it in own }
        return Sides(mine, theirs)
    }

    /** Our members a private chat lists: ours of a private chat in a DM (D-098), everyone listed in our own space. */
    internal fun keptMembers(root: ChatChannel, model: Model, own: Set<String>): List<String> {
        val space = model.spaces.firstOrNull { it.id == root.spaceId }
        return (if (space?.kind == "internal") root.memberIds else sides(root, space, own)?.mine.orEmpty().filter { id ->
            // a card of theirs can be in the same table as our members
            model.member(id).let { it == null || ownMember(it.createdByAccountId, model.viewerAccountId) }
        }).distinct()
    }

    /** Threads inherit the parent channel's speaker restriction as well as visibility. Our side
     * includes everyone inside a listed subsystem, resolved through lineage, as the server does. */
    fun inheritedSides(channel: ChatChannel, model: Model, own: Set<String>, parentHint: ChatMessage? = null,
        parentChannelHint: ChatChannel? = null, viewingAs: String? = null,
        ancestors: Map<String, ChatMessage> = emptyMap()): Sides? {
        val root = parentChannel(channel, model, parentHint, parentChannelHint) ?: return null
        return sides(root, model.spaces.firstOrNull { it.id == root.spaceId }, own)
            ?.let {
                val mine = if (model.acting) deviceIdentity(model, model.viewerAccountId.orEmpty(), viewingAs, ancestors)
                    ?.privateSpeakers(channel.id).orEmpty()
                else Subsystems.including(model, it.mine)
                it.copy(mine = mine)
            }
    }

    /** Authors checked before entering async staging: parsed authors for text, explicit speaker for blank sends. */
    fun precheckAuthors(draft: String, previewAuthors: List<String>?, speakerId: String?): List<String> =
        if (draft.isNotBlank()) previewAuthors.orEmpty() else listOfNotNull(speakerId)

    /**
     * One send-time choke point across composer, async attachment staging, extra thread sends,
     * forwards, share-to, and inline notification replies: fails closed when closed for us, hidden,
     * missing thread parent ancestry, or using any author no longer permitted at send time.
     */
    fun canSendNow(
        model: Model,
        channelId: String,
        accountId: String,
        authors: List<String>,
        quotedIds: List<String> = emptyList(),
        replyToChannelId: String? = null,
        viewingAs: String? = null,
        parentChannelHint: ChatChannel? = null,
        ancestors: Map<String, ChatMessage> = emptyMap(),
        now: Long = System.currentTimeMillis(),
    ): SendCheck {
        val channel = model.channels.firstOrNull { it.id == channelId }
            ?: return SendCheck(false, "This chat is no longer available.")
        if (channel.invalidMembership) return SendCheck(false, "This chat is no longer available.")
        val root = parentChannel(channel, model, parentChannelHint = parentChannelHint)
            ?: return SendCheck(false, if (channel.kind == "thread") THREAD_GONE else "This chat is no longer available.")
        closedUi(channel, model, model.knownMemberIds, parentChannelHint = parentChannelHint)?.let { closed ->
            return SendCheck(false, closed.composerLine ?: COMPOSER_CLOSED)
        }
        val openable = ChatOrganize.openable(model, viewingAs, accountId)
        val guard = deviceChatGuard(model, accountId, viewingAs, now, ancestors)
        val openableTarget = if (channel.kind == "thread" && parentChannelHint != null) root.id else channelId
        if (!openable(openableTarget) || !guard.visible(channel)) {
            return SendCheck(false, "This chat is private.")
        }
        if (replyToChannelId != null && (!openable(replyToChannelId) ||
                model.channels.firstOrNull { it.id == replyToChannelId }?.let { closedUi(it, model, model.knownMemberIds) != null } == true)) {
            return SendCheck(false, "The message you are replying to is no longer available.")
        }
        if (quotedIds.any { ChatOrganize.actionMessage(model, it, viewingAs, accountId) == null }) {
            return SendCheck(false, "A quoted message is no longer available.")
        }
        val sides = inheritedSides(channel, model, model.knownMemberIds, parentChannelHint = parentChannelHint,
            viewingAs = viewingAs, ancestors = ancestors)
        val writable = ChatCompose.members(model, accountId)
            .filter { sides?.mine.isNullOrEmpty() || it.id in sides!!.mine }
            .mapTo(LinkedHashSet()) { it.id }
        if (authors.isEmpty() || authors.any { it !in writable } || authors.any { !guard.maySpeak(channel, it) }) {
            return SendCheck(false, "Choose one of your members to speak.")
        }
        return SendCheck(true, authors = authors)
    }

    /** Channels open and writable right now for external share-to choosers. */
    fun shareableChannels(model: Model, accountId: String): List<ChatChannel> {
        val openable = ChatOrganize.openable(model, null, accountId)
        return model.channels.filter { c ->
            c.kind != "thread" && openable(c.id) && closedUi(c, model, model.knownMemberIds) == null
        }
    }

    /** Our private chat in this DM as [member] alone, if there is one. */
    fun existingPrivate(channels: List<ChatChannel>, spaceId: String, member: String, own: Set<String>): ChatChannel? =
        channels.filter { it.spaceId == spaceId && it.kind == "member_dm" }
            .firstOrNull { c -> c.memberIds.filter { it in own } == listOf(member) }

    /** A new private chat in a DM, kept to [member] (named after them, so the other side sees who). */
    fun privatePayload(spaceId: String, member: Member): JSONObject = JSONObject().put("space_id", spaceId)
        .put("kind", "member_dm").put("name", member.shownName).put("member_ids", JSONArray(listOf(member.id)))

    /** Our role in a space: "owner", "admin", "member", "read_only", a custom one, or null. */
    fun roleIn(roles: Map<String, String>, spaceId: String, info: SpaceInfo?, me: String): String? = when {
        info?.ownerAccountId == me -> "owner"
        else -> roles["$spaceId|$me"] ?: if (info?.accounts?.any { it.id == me } == true) "member" else null
    }

    /** Rename, describe, set roles (`space.*`): the owner and admins of a shared space (perms.rs). */
    fun canEditSpace(kind: String?, role: String?) = kind == "shared" && (role == "owner" || role == "admin")

    /** Add and remove people: the owner only (spaces.rs, project::space_access). */
    fun canInvite(kind: String?, role: String?) = kind == "shared" && role == "owner"

    /** A group's name and description, only what changed; empty when nothing did. */
    fun spaceChanges(space: ChatSpace, name: String, description: String): JSONObject = JSONObject().apply {
        val n = name.trim().take(80)
        if (n.isNotEmpty() && n != space.name) put("name", n)
        val d = description.trim()
        if (d != space.description.orEmpty()) put("description", d.ifEmpty { null } ?: JSONObject.NULL)
    }

    /**
     * Who speaks in a chat kept to [mine] (D-098; the server refuses anyone else): the [preferred]
     * choice or default when it is one of them, else one of them who is [here], else the first.
     * Outside a private chat, [preferred] as it is.
     */
    fun keptSpeaker(mine: List<String>?, preferred: String?, here: List<String>, closedForUs: Boolean = false): String? =
        if (closedForUs) null else if (mine.isNullOrEmpty()) preferred else preferred?.takeIf { it in mine } ?: mine.firstOrNull { it in here } ?: mine.first()

    val ROLES = listOf("member" to "Member", "read_only" to "Read-only", "admin" to "Admin")
    fun roleLabel(role: String) = if (role == "owner") "Owner" else ROLES.firstOrNull { it.first == role }?.second ?: role
}
