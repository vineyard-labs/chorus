package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject
import uniffi.chorus_ffi.defaultSpeakerForFrontWithLineage

/** [frontId] is the channel's selected front (`authorship_front:<channel>`); null = Body. */
data class SpeakerDefault(val mode: String = "front", val memberId: String? = null, val frontId: String? = null,
    /** "members" mode (D-103): the chosen speakers, the first being the default. */
    val members: List<String> = emptyList())

/** Account-scoped channel preferences (D-074, D-080/D-085) and the shared core's default-speaker rule. */
object ChatSpeaker {
    fun frontKey(channelId: String) = "authorship_front:$channelId"

    fun preferences(projection: JSONObject, accountId: String, channels: List<ChatChannel>): Map<String, SpeakerDefault> {
        val prefs = projection.optJSONObject("rows")?.optJSONObject("pref")
        fun value(key: String): Any? {
            val pending = prefs?.optJSONObject("||$key")?.takeIf { it.optBoolean("exists") }
            val stamped = prefs?.optJSONObject("$accountId||$key")?.takeIf { it.optBoolean("exists") }
            return (pending ?: stamped)?.optJSONObject("fields")?.opt("value")
        }
        return channels.associate { channel ->
            val value = value("autoproxy:${channel.id}") as? JSONObject
            val mode = value?.optString("mode")?.takeIf { it in MODES } ?: "front"
            val front = (value(frontKey(channel.id)) as? String)?.ifEmpty { null }
            val chosen = value?.optJSONArray("members")?.let { a -> (0 until a.length()).mapNotNull { a.opt(it) as? String } }.orEmpty().distinct()
            channel.id to SpeakerDefault(mode, value?.optString("member")?.ifEmpty { null }, front, chosen)
        }
    }

    /** The channel's front for a configured account (Body when unset); null when unconfigured. */
    fun frontOf(model: Model, channelId: String): String? =
        model.namedFronts?.let { named -> model.speakerDefaults[channelId]?.frontId ?: named.bodyId }

    private fun entryJson(e: Entry) = JSONObject()
        .put("member_id", e.subjectId).put("is_primary", e.isPrimary).put("level", e.level)

    fun pick(
        model: Model,
        channelId: String,
        withLineage: (String, String, String, String, String, String, Long) -> String = ::defaultSpeakerForFrontWithLineage,
    ): String? {
        val setting = model.speakerDefaults[channelId] ?: SpeakerDefault()
        val lineage = model.lineage
        val liveTargets = lineage?.currentIds(model.active.map { it.id })?.toSet()
        val writableMembers = model.active.filter { liveTargets == null || it.id in liveTargets }
        val writableIds = writableMembers.mapTo(LinkedHashSet()) { it.id }
        val selfId = model.members.firstOrNull { it.isSelf && !it.archived && (liveTargets == null || it.id in liveTargets) }?.id
        val lastAuthors = model.lastAuthorsByChannel[channelId].orEmpty()
        val named = model.namedFronts
        val mode = if (setting.mode == "members") "front" else setting.mode
        val context = JSONObject().put("mode", mode)
            .put("member", if (setting.mode == "member") (setting.memberId ?: JSONObject.NULL) else JSONObject.NULL)
            .put("self_member", selfId ?: JSONObject.NULL)
            .put("fronting", JSONArray().apply {
                model.current.filter { it.subjectType == "member" }.forEach { put(entryJson(it)) }
            })
            .put("last_authors", JSONArray(lastAuthors))
            .put("members", JSONArray(writableIds.toList()))
        val choicesJson = if (setting.mode == "members") JSONArray(setting.members).toString() else ""
        val identity = model.identity()
        if (identity != null) {
            context.put("fronting", JSONArray()).put("eligible_fronting", JSONArray())
            val selected = JSONArray(withLineage(context.toString(), "", "", "", lineage?.rawRows.orEmpty(),
                choicesJson, lineage?.at ?: 0L))
            if (selected.length() > 0 || mode == "off") return selected.optString(0).ifEmpty { null }
            // Counted ids are already current. Applying lineage twice would undo a swap.
            val front = named?.let { frontOf(model, channelId) } ?: model.viewerAccountId
            val pool = identity.query(JSONObject().put("authorshipFront", front)).optJSONObject("authorship") ?: return null
            val fallback = JSONObject().put("mode", "front").put("members", JSONArray(writableIds.toList()))
                .put("fronting", pool.getJSONArray("fronting")).put("eligible_fronting", pool.opt("eligible_fronting"))
            return JSONArray(withLineage(fallback.toString(), "", "", "", "", "", 0L)).optString(0).ifEmpty { null }
        }
        val result = withLineage(
            context.toString(),
            named?.systemJson.orEmpty(),
            named?.bodyId.orEmpty(),
            frontOf(model, channelId).orEmpty(),
            lineage?.rawRows.orEmpty(),
            choicesJson,
            lineage?.at ?: 0L,
        )
        return JSONArray(result).optString(0).ifEmpty { null }
    }

    /** Honor an already-writable chip pick before remapping stale picks (handles A <-> B swaps once). */
    fun resolvePick(chosen: String?, writableIds: Set<String>, lineage: Lineage?): String? {
        if (chosen.isNullOrEmpty()) return null
        if (chosen in writableIds) return chosen
        return lineage?.current(chosen)?.firstOrNull { it in writableIds }
    }

    /**
     * Every member this account may write as in a chat kept to [mine] (D-098; null or empty: not
     * kept), exclusions aside. The composer resolves its speaker against these (R2c H1).
     */
    fun paneCandidates(model: Model, accountId: String, mine: List<String>?): List<Member> =
        ChatCompose.members(model, accountId).filter { mine.isNullOrEmpty() || it.id in mine }

    /**
     * Shared chip/action/composer speaker pick for Chat (Astra H2). Only a composer with no explicit
     * pick uses [defaultAuthorId]. An explicit pick that is no longer writable here (archived, off a
     * kept side, remapped with no heir here) is never replaced (R2c H1 M1): the answer is null, so
     * Send and every acting write stay off until the user picks again. A remap heir that is writable
     * here takes the pick over (existing lineage behaviour, [resolvePick]).
     */
    fun selectedSpeaker(
        chosen: String?,
        writableIds: Set<String>,
        keptMine: List<String>?,
        defaultAuthorId: String?,
        here: List<String>,
        closedForUs: Boolean,
        lineage: Lineage?,
    ): String? {
        if (chosen.isNullOrEmpty()) return ChatManage.keptSpeaker(keptMine, defaultAuthorId, here, closedForUs = closedForUs)
        val resolved = resolvePick(chosen, writableIds, lineage) ?: return null
        return ChatManage.keptSpeaker(keptMine, resolved, here, closedForUs = closedForUs)?.takeIf { it == resolved }
    }

    /** Whether the composer's speaker may act in this chat (R2c H1 M2); [acting] answers it. */
    sealed interface Acting {
        /** May act as [memberId]. */
        data class As(val memberId: String) : Acting
        /** No pick and no speaker (a closed chat, no members): writes that allow it carry no member, as before. */
        data object Nobody : Acting
        /** [memberId] is picked or speaking and may not act here: nothing is written as anyone. */
        data class Refused(val memberId: String) : Acting
    }

    /**
     * R2c H1 M2: the one gate for every write that acts as the composer's speaker besides a message
     * (which `checkedMessageOp` re-checks on the store thread): pin, checklist tick, handover ack,
     * private reply, the default poll voter. [chosen] is the explicit pick, [speaker] the resolved
     * speaker ([selectedSpeaker]), [canSpeak] the same answer Send asks (`DeviceChatGuard.canSpeak`).
     */
    fun acting(chosen: String?, speaker: String?, canSpeak: (String) -> Boolean): Acting = when {
        speaker != null -> if (canSpeak(speaker)) Acting.As(speaker) else Acting.Refused(speaker)
        !chosen.isNullOrEmpty() -> Acting.Refused(chosen)
        else -> Acting.Nobody
    }

    /** The member an [Acting] lets a write carry; null for Nobody and Refused. */
    fun actingId(acting: Acting): String? = (acting as? Acting.As)?.memberId

    /** The composer's line for a refused speaker; null when it may act. */
    fun refusedLine(acting: Acting, nameOf: (String) -> String): String? =
        (acting as? Acting.Refused)?.let { "${nameOf(it.memberId)} can't speak in this chat now. Choose who is speaking." }

    /**
     * The pane composer's speaker (R2c H1). Resolved against every member this account may write as
     * ([candidateIds]), never against the exclusion-filtered list that refills in the background, so
     * an explicit pick is never swapped for [defaultAuthorId] while that list loads, nor when it
     * leaves [candidateIds] ([selectedSpeaker]). Whether the pick may speak in this chat is the
     * guard's answer (`canSpeak`): when it may not, Send stays disabled.
     */
    fun composerSpeaker(
        chosen: String?,
        candidateIds: Set<String>,
        keptMine: List<String>?,
        defaultAuthorId: String?,
        here: List<String>,
        closedForUs: Boolean,
        lineage: Lineage?,
    ): String? = selectedSpeaker(chosen, candidateIds, keptMine, defaultAuthorId, here, closedForUs, lineage)

    /**
     * The picker/chips/multi-react speaker list for [channelId]; [complete] once every batch resolved.
     * [exclusions] is the account's exclusion prefs it was resolved under.
     */
    data class ShownSpeakers(val channelId: String, val members: List<Member>, val complete: Boolean,
        val exclusions: Map<String, List<String>?> = emptyMap())

    /**
     * R2c H1: while a rebuilt guard re-resolves the list, keep the last complete one for the same chat.
     * L1: when [exclusions] changed since, the kept list loses [namedHere] (who this chat now names in
     * its exclusions, [ChatExclusions.namedHere]) at once; the complete list replaces it when done.
     */
    fun shownSpeakers(
        previous: ShownSpeakers?,
        channelId: String,
        members: List<Member>,
        complete: Boolean,
        exclusions: Map<String, List<String>?> = emptyMap(),
        namedHere: Set<String> = emptySet(),
    ): ShownSpeakers {
        if (complete || previous == null || !previous.complete || previous.channelId != channelId) {
            return ShownSpeakers(channelId, members, complete, exclusions)
        }
        if (previous.exclusions == exclusions) return previous
        return previous.copy(members = previous.members.filter { it.id !in namedHere }, exclusions = exclusions)
    }

    /** Already current. A second lineage pass would undo a swap. */
    internal fun authors(model: Model, channelId: String): List<String> =
        model.pool(frontOf(model, channelId) ?: model.viewerAccountId.orEmpty(), "authorship")
            .sortedByDescending { it.optBoolean("primary") }.map { it.getString("member") }

    private val MODES = setOf("off", "front", "latch", "member", "members")

    fun payload(channelId: String, mode: String, memberId: String? = null, members: List<String> = emptyList()): JSONObject {
        require(mode in MODES)
        require(mode != "member" || !memberId.isNullOrBlank())
        val value = JSONObject().put("mode", mode)
        if (mode == "member") value.put("member", memberId)
        if (mode == "members") value.put("members", JSONArray(members.distinct()))
        return AccountPrefs.payload("autoproxy:$channelId", value)
    }

    /**
     * The room's speakers (D-103; web's room-speakers.ts): everyone fronting or co-conscious (primary
     * first) in front mode, the chosen members, the one member, or our latest message's authors;
     * only those in [writable]. The composer offers each; their messages sit on our side.
     */
    fun speakers(model: Model, channelId: String, writable: Set<String>): List<String> {
        val s = model.speakerDefaults[channelId] ?: SpeakerDefault()
        if (model.acting && s.mode == "front") {
            return authors(model, channelId).filter { it in writable }
        }
        val ids = when (s.mode) {
            "front" -> ChatPresentation.recorded(model, channelId).filter { it.subjectType == "member" && (it.level == "front" || it.level == "cocon") }
                .sortedByDescending { it.isPrimary }.map { it.subjectId }
            "members" -> s.members
            "member" -> listOfNotNull(s.memberId)
            "latch" -> model.lastAuthorsByChannel[channelId].orEmpty()
            else -> emptyList()
        }
        val resolve: (String) -> List<String> = model.lineage?.let { l -> l::current } ?: { listOf(it) }
        return ids.flatMap(resolve).distinct().filter { it in writable }
    }

    /** Separate from [payload] so changing the front never overwrites the autoproxy mode. */
    fun frontPayload(channelId: String, frontId: String): JSONObject {
        require(frontId.isNotBlank())
        return AccountPrefs.payload(frontKey(channelId), frontId)
    }
}
