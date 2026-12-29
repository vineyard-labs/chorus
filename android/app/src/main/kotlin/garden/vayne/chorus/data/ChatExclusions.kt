package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject

/**
 * Chat info > Advanced > Exclude members (IDENTITY §5.7, D-264; R2c).
 *
 * The account pref `chat_exclude:<channel>` is our own scope preference; list visibility and the
 * composer follow the shared core resolver. Writer actions require the current server's writable
 * welcome acknowledging `ident4` (D-536). All access decisions route through `deviceChatGuard`;
 * this object only builds the payload, notes and shared action preflights.
 */
object ChatExclusions {
    const val KEY = "chat_exclude:"
    const val ADVANCED = "Advanced"
    const val HEADING = "Exclude members"
    const val INTERNAL_COPY = "Hides this chat from your lists while any excluded member is here."
    const val DM_SHARED_COPY =
        "Excluded members can't speak here. While any of them is here, this chat is hidden and won't notify you. Other people in this chat never see this list."
    const val REMOVED_MEMBER = "Removed member"
    const val ARCHIVED = "Archived"
    const val NO_MEMBERS = "No members."

    fun exclusionKey(channelId: String): String = KEY + channelId

    /** Parse our account's `chat_exclude:<channel>` pref rows: channel id -> excluded member ids,
     * or null when cleared/malformed. A pending local change wins over the stamped row. */
    fun parse(prefs: JSONObject?, accountId: String): Map<String, List<String>?> {
        val stamped = HashMap<String, Any?>()
        val pending = HashMap<String, Any?>()
        for (k in prefs?.keys()?.asSequence().orEmpty()) {
            val parts = k.split('|', limit = 3)
            if (parts.size != 3 || parts[1].isNotEmpty() || (parts[0].isNotEmpty() && parts[0] != accountId)) continue
            val channel = parts[2].takeIf { it.startsWith(KEY) }?.removePrefix(KEY)
                ?.takeIf { it.isNotEmpty() } ?: continue
            val row = prefs?.optJSONObject(k)?.takeIf { it.optBoolean("exists") } ?: continue
            val stored = row.optJSONObject("fields")?.opt("value")
            (if (parts[0].isEmpty()) pending else stamped)[channel] = stored
        }
        val out = LinkedHashMap<String, List<String>?>()
        for ((channel, value) in stamped + pending) {
            val array = value as? JSONArray
            if (array == null) {
                out[channel] = null
                continue
            }
            val ids = LinkedHashSet<String>()
            var valid = true
            for (i in 0 until array.length()) {
                val item = array.opt(i)
                if (item !is String) {
                    valid = false
                    break
                }
                if (item.isNotEmpty()) ids.add(item)
            }
            out[channel] = if (valid) ids.toList() else null
        }
        return out
    }

    fun exclusionCopy(spaceKind: String?): String =
        if (spaceKind == "internal") INTERNAL_COPY else DM_SHARED_COPY

    fun exclusionSelection(prefs: AccountPrefs, channelId: String): List<String> =
        prefs.chatExclusions[channelId]?.toList() ?: emptyList()

    fun exclusionSelection(model: Model, channelId: String): List<String> =
        exclusionSelection(model.accountPrefs, channelId)

    /** Saving nobody writes the documented `null` reset (not an empty list). */
    fun exclusionValue(selected: Collection<String>): List<String>? {
        val ids = selected.filter { it.isNotEmpty() }.distinct()
        return ids.ifEmpty { null }
    }

    fun exclusionPayload(channelId: String, selected: Collection<String>): JSONObject {
        val value = exclusionValue(selected)
        return AccountPrefs.payload(exclusionKey(channelId), value?.let { JSONArray(it) } ?: JSONObject.NULL)
    }

    data class ExclusionChoice(
        val id: String,
        val name: String,
        val selected: Boolean,
        val archived: Boolean,
        val deleted: Boolean,
    )

    data class InheritedExclusions(val parentName: String, val names: List<String>)

    /**
     * Active own members, plus every already-selected archived/deleted/unknown id so it stays
     * removable without revealing a deleted member's name.
     */
    fun exclusionChoices(model: Model, channelId: String): List<ExclusionChoice> {
        val selected = exclusionSelection(model, channelId)
        val selectedSet = selected.toSet()
        val own = model.ownMembers
        val active = model.ownActive
        val out = ArrayList<ExclusionChoice>(active.size + selected.size)
        for (m in active) out.add(ExclusionChoice(m.id, m.shownName, m.id in selectedSet, archived = false, deleted = false))
        val seen = out.mapTo(HashSet()) { it.id }
        val ownById = own.associateBy { it.id }
        for (id in selected) {
            if (!seen.add(id)) continue
            val m = ownById[id]
            if (m != null && m.archived) {
                out.add(ExclusionChoice(id, m.shownName, selected = true, archived = true, deleted = false))
            } else {
                out.add(ExclusionChoice(id, REMOVED_MEMBER, selected = true, archived = false, deleted = true))
            }
        }
        return out
    }

    fun exclusionNameOf(model: Model): (String) -> String {
        val byId = model.ownMembers.associateBy { it.id }
        return { id -> byId[id]?.shownName ?: REMOVED_MEMBER }
    }

    private fun ownDeleted(model: Model, id: String): Boolean {
        if (model.member(id) != null) return false
        if (id in model.goneNames) return true
        val snapshot = model.identityProjection ?: return false
        val row = snapshot.optJSONObject("rows")?.optJSONObject("member")?.optJSONObject(id) ?: return false
        if (!row.optBoolean("exists")) return false
        val fields = row.optJSONObject("fields") ?: return false
        if (!fields.has("deleted_at") || fields.isNull("deleted_at")) return false
        val creator = if (fields.has("created_by_account_id") && !fields.isNull("created_by_account_id"))
            fields.optString("created_by_account_id").takeIf { it.isNotEmpty() } else null
        return ownMember(creator, model.viewerAccountId)
    }

    /**
     * Who [channelId] and its thread parents name in their exclusion prefs, with Current lineage
     * heirs: for trimming a kept speaker list at once (R2c H1 L1) only; access decisions stay in
     * core's `identityResolve` (the guard).
     */
    fun namedHere(model: Model, channelId: String, ancestors: Map<String, ChatMessage> = emptyMap(),
        lineage: Lineage? = model.lineage): Set<String> {
        val prefs = model.accountPrefs.chatExclusions
        val chain = threadChain(model, channelId, ancestors)?.map { it.id } ?: listOf(channelId)
        val out = LinkedHashSet<String>()
        for (id in chain.flatMap { prefs[it].orEmpty() }) {
            out.add(id)
            lineage?.current(id)?.let(out::addAll)
        }
        return out
    }

    /**
     * The parent chain's inherited exclusions for the display note only; access decisions stay in
     * core's `identityResolve`. Resolves ids through Current lineage and ignores non-own ids.
     */
    fun inheritedExclusions(model: Model, channelId: String, lineage: Lineage? = model.lineage): InheritedExclusions? {
        val chain = threadChain(model, channelId) ?: return null
        if (chain.size < 2) return null
        val parentName = chain[1].name
        val prefs = model.accountPrefs.chatExclusions
        val ids = LinkedHashSet<String>()
        for (ancestor in chain.drop(1).reversed()) {
            for (id in prefs[ancestor.id].orEmpty()) {
                val heirs = lineage?.current(id) ?: listOf(id)
                for (heir in heirs) if (heir.isNotEmpty()) ids.add(heir)
            }
        }
        if (ids.isEmpty()) return null
        val own = model.ownMembers.associateBy { it.id }
        val names = ArrayList<String>()
        for (id in ids) {
            val member = own[id]
            if (member != null) {
                val name = member.shownName
                if (name !in names) names.add(name)
            } else if (ownDeleted(model, id)) {
                if (REMOVED_MEMBER !in names) names.add(REMOVED_MEMBER)
            } else {
                continue
            }
        }
        return if (names.isEmpty()) null else InheritedExclusions(parentName, names)
    }

    fun exclusionNotes(
        selected: Collection<String>,
        nameOf: (String) -> String,
        inseparable: Map<String, List<String>> = emptyMap(),
        inherited: InheritedExclusions? = null,
    ): List<String> {
        val out = ArrayList<String>()
        val selectedSet = selected.toSet()
        for (id in selected) {
            val others = inseparable[id].orEmpty().filter { it != id && it !in selectedSet }
            if (others.isNotEmpty()) {
                out.add("Also excludes ${Lineage.andNames(others.map(nameOf))} (excluded together with ${nameOf(id)}).")
            }
        }
        if (inherited != null && inherited.names.isNotEmpty()) {
            out.add("Also inherits exclusions from #${inherited.parentName}: ${Lineage.andNames(inherited.names)}.")
        }
        return out
    }

    /** The inseparable classes from the core's counted answer, for the editor's notes only. */
    internal fun deviceInseparable(
        model: Model,
        accountId: String,
        now: Long = System.currentTimeMillis(),
        resolver: IdentityResolveFn = defaultIdentityResolver,
    ): Map<String, List<String>> {
        if (model.identityProjection == null || model.relationshipTypes.isEmpty() || model.relationships.isEmpty()) {
            return emptyMap()
        }
        val identity = deviceIdentity(model, accountId, resolver = resolver) ?: return emptyMap()
        return inseparableOf(identity.counted(now))
    }

    private fun inseparableOf(dto: JSONObject): Map<String, List<String>> {
        val map = dto.inseparableClasses() ?: return emptyMap()
        val out = LinkedHashMap<String, List<String>>()
        for (key in map.keys()) {
            val array = map.optJSONArray(key) ?: continue
            val names = ArrayList<String>(array.length())
            for (i in 0 until array.length()) {
                val value = array.opt(i)
                if (value is String && value.isNotEmpty() && value !in names) names.add(value)
            }
            if (names.isNotEmpty()) out[key] = names
        }
        return out
    }

    /**
     * Action-time visibility and speaker gate shared by edits, reactions and the composer filters.
     * Every actor must be an own member allowed to speak in the currently visible chat.
     */
    fun canSpeakNow(
        model: Model,
        channelId: String?,
        accountId: String,
        members: Collection<String>,
        viewingAs: String? = null,
        now: Long = System.currentTimeMillis(),
        ancestors: Map<String, ChatMessage> = emptyMap(),
        resolver: IdentityResolveFn = defaultIdentityResolver,
    ): Boolean {
        if (channelId.isNullOrBlank() || accountId.isBlank() || members.isEmpty()) return false
        if (members.any { it.isBlank() }) return false
        val channel = model.channels.firstOrNull { it.id == channelId } ?: return false
        val guard = deviceChatGuard(model, accountId, viewingAs, now, ancestors, resolver)
        return guard.canSpeak(channel, members)
    }

    /**
     * The one action-time gate for message edits: every resulting segment's authors must be own
     * members allowed to speak in that visible chat, on the current model and account, before one
     * `message.edit` op is built. Malformed payloads fail closed.
     */
    fun editOpNow(
        model: Model,
        accountId: String,
        original: ChatMessage,
        payload: JSONObject,
        viewingAs: String? = null,
        now: Long = System.currentTimeMillis(),
        ancestors: Map<String, ChatMessage> = emptyMap(),
        resolver: IdentityResolveFn = defaultIdentityResolver,
        turn: ChatManage.SendTurn? = null,
    ): ChatManage.QueuedOp? {
        if (accountId.isBlank() || original.accountId != accountId) return null
        if (payload.optString("message_id") != original.id) return null
        val text = payload.opt("text") as? String ?: return null
        if (text.isBlank()) return null
        if (payload.optJSONArray("entities") == null) return null
        val segments = payload.optJSONArray("segments") ?: return null
        if (segments.length() == 0) return null
        val textLength = text.length.toLong()
        val authors = LinkedHashSet<String>()
        for (i in 0 until segments.length()) {
            val segment = segments.optJSONObject(i) ?: return null
            val offset = (segment.opt("offset") as? Number)?.toLong() ?: return null
            val length = (segment.opt("length") as? Number)?.toLong() ?: return null
            if (offset < 0L || length < 0L || offset > textLength || length > textLength - offset) return null
            val segmentAuthors = segment.optJSONArray("authors") ?: return null
            if (segmentAuthors.length() == 0) return null
            for (j in 0 until segmentAuthors.length()) {
                val id = segmentAuthors.opt(j) as? String ?: return null
                if (id.isEmpty()) return null
                authors.add(id)
            }
        }
        val current = ChatOrganize.actionMessage(model, original.id, viewingAs, accountId, turn) ?: return null
        if (current.channelId != original.channelId || current.text != original.text ||
            current.entities != original.entities || current.segments != original.segments ||
            current.accountId != original.accountId) return null
        val channel = model.channels.firstOrNull { it.id == current.channelId } ?: return null
        if (!canSpeakNow(model, channel.id, accountId, authors, viewingAs, now, ancestors, resolver)) return null
        return ChatManage.QueuedOp("message.edit", original.id, payload, "space:${channel.spaceId}")
    }

    /**
     * The one action-time gate for reactions to a message, by a tap or by several members at once:
     * everyone in [add] must be an own member allowed to speak in the message's currently visible
     * chat, and what [remove] takes back must be ours to take back (core's rule for records);
     * otherwise no op is built (all-or-nothing preflight).
     */
    fun reactionOpsNow(
        model: Model,
        accountId: String,
        messageId: String,
        channelId: String,
        emoji: String,
        add: Collection<String>,
        remove: Collection<String>,
        viewingAs: String? = null,
        now: Long = System.currentTimeMillis(),
        ancestors: Map<String, ChatMessage> = emptyMap(),
        resolver: IdentityResolveFn = defaultIdentityResolver,
        turn: ChatManage.SendTurn? = null,
    ): List<ChatManage.QueuedOp>? {
        if (accountId.isBlank() || messageId.isBlank() || channelId.isBlank() || emoji.isBlank()) return null
        val additions = add.toList()
        val removals = remove.toList()
        if (additions.isEmpty() && removals.isEmpty()) return null
        if ((additions + removals).any { it.isBlank() }) return null
        val message = ChatOrganize.actionMessage(model, messageId, viewingAs, accountId, turn) ?: return null
        if (message.channelId != channelId) return null
        val channel = model.channels.firstOrNull { it.id == channelId } ?: return null
        if (additions.isNotEmpty() && !canSpeakNow(model, channelId, accountId, additions, viewingAs, now, ancestors, resolver)) return null
        if (removals.isNotEmpty() && !deviceChatGuard(model, accountId, viewingAs, now, ancestors, resolver).mayTakeBack(channel, removals)) return null
        val scope = "space:${channel.spaceId}"
        val ops = ArrayList<ChatManage.QueuedOp>(additions.size + removals.size)
        for (id in additions) ops.add(ChatManage.QueuedOp("reaction.add", messageId,
            ChatReactions.payload(messageId, emoji, id), scope))
        for (id in removals) ops.add(ChatManage.QueuedOp("reaction.remove", messageId,
            ChatReactions.payload(messageId, emoji, id), scope))
        return ops
    }

    /** The editor-facing writer gate for `ident4` (D-536): no writer before an explicit ack. */
    fun canWrite(chorus: Chorus): Boolean = chorus.mayWriteCapability("ident4")

    /** Rechecked inside the store dispatcher, immediately before enqueueing the pref.set. */
    internal fun canSaveNow(mayWrite: Boolean, ownerAtCall: String, currentOwner: String): Boolean =
        mayWrite && ownerAtCall.isNotEmpty() && ownerAtCall == currentOwner

    /** Check the gate at the action itself (not only the disabled button) and write one pref.set. */
    suspend fun save(chorus: Chorus, channelId: String, selected: Collection<String>): Boolean {
        if (channelId.isBlank() || !canWrite(chorus)) return false
        val owner = chorus.editorOwner
        return saveExclusions(channelId, selected, { canWrite(chorus) }) { _ ->
            chorus.saveChatExclusions(channelId, selected, expectedEditorOwner = owner)
        }
    }

    suspend fun saveExclusions(
        channelId: String,
        selected: Collection<String>,
        canWrite: () -> Boolean,
        write: suspend (JSONObject) -> Unit,
    ): Boolean {
        if (channelId.isBlank() || !canWrite()) return false
        write(exclusionPayload(channelId, selected))
        return true
    }
}
