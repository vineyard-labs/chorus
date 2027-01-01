package garden.vayne.chorus.ui

import garden.vayne.chorus.data.ChatManage
import garden.vayne.chorus.data.ChatOrganize
import garden.vayne.chorus.data.ChatPresentation
import garden.vayne.chorus.data.deviceChatGuard
import garden.vayne.chorus.data.ForeignAuthor
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.data.ReadMark
import garden.vayne.chorus.data.ReadTracking
import garden.vayne.chorus.data.Special
import garden.vayne.chorus.data.SpaceInfo
import garden.vayne.chorus.data.Ticks
import garden.vayne.chorus.data.accountVisible
import garden.vayne.chorus.data.memberVisible
import garden.vayne.chorus.data.asRead
import garden.vayne.chorus.data.byline
import garden.vayne.chorus.data.marksRead
import garden.vayne.chorus.data.memberName

/** The chat list's rows (Chat, and Home's *Waiting for you*): every chat this reader may see, its
 * title, newest message and unread count, in the list's order. [directory], [foreignAuthors] and
 * [privateCards] are the server's names for other accounts and their members; without them a DM
 * shows its space name until they load. */
internal fun chatListRows(model: Model, viewingAs: String?, accountId: String, directory: Map<String, SpaceInfo>,
    foreignAuthors: Map<String, ForeignAuthor>, privateCards: Map<String, ForeignAuthor>,
    /** Other accounts' reads of our messages (D-131), for the tick on our last message. */
    receipts: Map<String, List<ReadMark>> = emptyMap(),
    /** With the chats we can't view any more, greyed (D-453): the chat list alone. */
    withLost: Boolean = false): List<ChatListRow> {
    val ownIds = model.knownMemberIds
    val prefs = model.accountPrefs
    val all = model.lost.names?.takeIf { withLost } ?: model
    val exclusions = deviceChatGuard(all, accountId, viewingAs)
    return all.channels.mapNotNull { candidate ->
        if (candidate.kind == "thread") return@mapNotNull null // threads live under their parent
        val lost = model.lost.since[candidate.id]
        if (lost != null && model.lost.offList(candidate.id)) return@mapNotNull null
        val home = all.spaces.find { it.id == candidate.spaceId } ?: return@mapNotNull null
        // a member's private chats only while one of them is here (D-097, D-098)
        if (!exclusions.acting && !ChatOrganize.privateVisible(candidate, home, model.current, viewingAs, prefs.hidePrivate, ownIds,
                inside = { garden.vayne.chorus.data.Subsystems.including(model, it) }, lineage = model.lineage)) return@mapNotNull null
        if (!exclusions.visible(candidate)) return@mapNotNull null
        val clearedAt = prefs.hiddenChats[candidate.id]
        val visible = model.chatMessages[candidate.id].orEmpty().filter {
            memberVisible(it, home.kind, model.current, viewingAs, model.lineage, ownIds, model) && accountVisible(it, home.kind, accountId) &&
                (clearedAt == null || it.occurredAt > clearedAt)
        }
        // cleared for us: gone until something newer arrives
        val lastLost = model.lost.last[candidate.id]?.takeIf { lost != null } ?: 0L
        if (clearedAt != null && visible.isEmpty() && lastLost <= clearedAt) return@mapNotNull null
        val reader = if (!model.accountPrefs.readPerMember) "" else viewingAs ?: ReadTracking.readersFor(model, candidate.id, true).firstOrNull().orEmpty()
        val marks = model.readMarks[candidate.id].orEmpty()
        val unread = visible.count { ReadTracking.needsMark(it.occurredAt, it.id, marks, reader) }
        val partnerAccount = directory[home.id]?.accounts?.firstOrNull { it.id != accountId }
        val partner = partnerAccount?.shownName
        // a private chat (D-098): titled by their member on their side, by the friend on ours
        val sides = ChatManage.sides(candidate, home, ownIds)
        val siblings = all.channels.count { it.spaceId == home.id && it.kind != "thread" }
        val title = if (sides != null) sides.theirs.mapNotNull { privateCards[it]?.name ?: foreignAuthors[it]?.name }
                .joinToString(" & ").ifEmpty { partner ?: candidate.name }
            else if (home.kind == "dm") partner ?: home.name
            else if (home.kind == "shared" && siblings == 1) home.name else candidate.name
        val latest = visible.lastOrNull()
        val sender = latest?.let { model.byline(it) }?.names(model::memberName) ?: latest?.authors?.joinToString(" & ") { id -> model.member(id)?.shownName ?: foreignAuthors[id]?.name
            ?: directory[home.id]?.accounts?.find { it.id == latest.accountId }?.shownName ?: "Someone" }
        // our last message: on its way, saved or read (D-131); core is asked only where a read could show
        val tick = latest?.takeIf { it.accountId == null || it.accountId == accountId }?.let { m ->
            val members = if (model.accountPrefs.readPerMember) model.marksRead(candidate.id).filter { it.member.isNotEmpty() } else emptyList()
            val friends = if (prefs.shareReads && home.kind != "internal") receipts[candidate.id].orEmpty() else emptyList()
            if (m.accountId == null) Ticks.PENDING
            else if (members.isEmpty() && friends.isEmpty()) Ticks.SAVED
            else Ticks.of(listOf(model.asRead(m)), accountId, members, friends)[m.id]
        }
        ChatListRow(candidate, home, title, latest, unread, sender, tick = tick,
            // Notes is quiet by default: no muted bell until someone sets a level (D-162)
            muted = model.accountPrefs.channelNotify(candidate.id, home.kind, candidate.special) == "none" &&
                !(candidate.special == Special.NOTES && candidate.id !in prefs.notifyChannels), pinned = candidate.id in prefs.chatPins,
            private = sides != null || (home.kind == "internal" && candidate.kind == "text" && candidate.memberIds.isNotEmpty()),
            // whose it is on our side now: an heir's, or whoever keeps it open
            whose = sides?.mine?.takeIf { it.isNotEmpty() }?.let { ChatManage.privateChatState(candidate, model, ownIds).members }
                ?.mapNotNull { model.member(it)?.shownName }?.joinToString(" & ")?.ifEmpty { null },
            archived = ChatOrganize.archived(prefs.archivedChats[candidate.id], latest?.occurredAt ?: lastLost),
            icon = ChatPresentation.rowIcon(sides, home.kind, partnerAccount, privateCards.values) { privateCards[it] ?: foreignAuthors[it] },
            grouped = sides == null && ChatOrganize.groupsInto(home.kind, siblings),
            lost = lost, at = latest?.occurredAt ?: lastLost)
    }.let { rows -> ChatOrganize.order(rows, prefs.chatPins, { it.channel.id }, { it.at }, { it.title }) }
}
