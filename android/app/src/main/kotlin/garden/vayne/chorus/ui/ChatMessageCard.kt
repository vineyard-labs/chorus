package garden.vayne.chorus.ui

import android.content.ClipData
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.wrapContentSize
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.data.ChatActions
import garden.vayne.chorus.data.ChatAside
import garden.vayne.chorus.data.ChatMessage
import garden.vayne.chorus.data.ChatPresentation
import garden.vayne.chorus.data.ChatReactions
import garden.vayne.chorus.data.Chip
import garden.vayne.chorus.data.Counted
import garden.vayne.chorus.data.ReactionCounts
import garden.vayne.chorus.data.ChatSpeaker
import garden.vayne.chorus.data.ChatThreads
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.data.ForeignAuthor
import garden.vayne.chorus.data.HeldMessage
import garden.vayne.chorus.data.ManyMembers
import garden.vayne.chorus.data.Member
import garden.vayne.chorus.data.MessageRevision
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.data.Polls
import garden.vayne.chorus.data.ReadTracking
import garden.vayne.chorus.data.ThreadSummary
import garden.vayne.chorus.data.Ticks
import garden.vayne.chorus.data.asRead
import garden.vayne.chorus.data.authorIds
import garden.vayne.chorus.data.authorText
import garden.vayne.chorus.data.byline
import garden.vayne.chorus.data.marksRead
import garden.vayne.chorus.data.memberName
import garden.vayne.chorus.data.mentionReads
import garden.vayne.chorus.data.messageReasons
import garden.vayne.chorus.designsystem.LocalChorusPalette
import garden.vayne.chorus.designsystem.R
import java.text.DateFormat
import java.util.Date
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.json.JSONObject

// One message in the timeline: its bubble, actions and reactions.

@OptIn(ExperimentalFoundationApi::class, ExperimentalLayoutApi::class)
@Composable
internal fun ChatMessageCard(message: ChatMessage, model: Model, foreignAuthors: Map<String, ForeignAuthor>,
    chorus: Chorus, unseenBy: List<String>, held: HeldMessage?, actingMemberId: String?, onReply: () -> Unit,
    /** Authors whose messages sit on our side (D-103); null: just the acting speaker's. */
    aligned: Set<String>? = null,
    audienceReader: String? = null,
    onReplyPrivately: (() -> Unit)?, onEdit: (() -> Unit)?,
    /** Its reactions as they count ([ReactionCounts.chips]). */
    chips: List<Chip> = emptyList(),
    /** Who to add and take back with an emoji; true: one tap, so one change. */
    onReact: ((String, ManyMembers.Change, Boolean) -> Unit)? = null,
    /** D-142: our members who may react here; with two or more, holding a reaction chooses who. */
    reactors: List<Member> = emptyList(), here: Set<String> = emptySet(),
    /** The poll's default voter: the acting speaker only when it may act here (R2c H1 M2). */
    voterId: String? = actingMemberId,
    onForward: (() -> Unit)? = null, onDelete: (() -> Unit)? = null, onPin: (() -> Unit)? = null,
    thread: ThreadSummary? = null, onThread: (() -> Unit)? = null, interactive: Boolean = true,
    showSender: Boolean = true, showAvatar: Boolean = true, quote: ChatMessage? = null, onStage: () -> Unit,
    /** The replied-to message's chat when it is another one (Reply in…). */
    quoteElsewhere: String? = null,
    onQuote: (() -> Unit)? = null, onReplyIn: (() -> Unit)? = null,
    /** Select several (D-048): while [selecting], a tap picks or drops this message. */
    selecting: Boolean = false, selected: Boolean = false, onSelect: (() -> Unit)? = null,
    /** Show a replied-to, quoted or forwarded original by its message id. */
    onJump: ((String) -> Unit)? = null,
    /** What its links point at (D-109): a message this reader may see here now, else null. */
    linked: ((String) -> ChatMessage?)? = null,
    /** Just jumped to: a moment's ring. */
    flash: Boolean = false,
    searchMatch: Boolean = false,
    /** What a handover carries besides its text: its checklist and "waiting for next switch" (D-132). */
    extras: (@Composable () -> Unit)? = null,
    /** Ours only (D-131): [Ticks.PENDING], [Ticks.SAVED] or [Ticks.READ]. */
    tick: String? = null,
    /** Opens an author's profile: (their account when not ours, member id). */
    onProfile: ((String?, String) -> Unit)? = null) {
    val p = LocalChorusPalette.current
    val actions = rememberCoroutineScope()
    var revealed by rememberSaveable(message.id) { mutableStateOf(false) }
    val motion = rememberChorusMotion()
    val ring = remember(message.id) { Animatable(0f) }
    LaunchedEffect(flash) {
        if (!flash) return@LaunchedEffect
        ring.snapTo(1f)
        if (motion) ring.animateTo(0f, tween(1400)) else { delay(1200); ring.snapTo(0f) }
    }
    var showUnseen by rememberSaveable(message.id) { mutableStateOf(false) }
    var cancelBusy by remember(message.id) { mutableStateOf(false) }
    var cancelError by remember(message.id) { mutableStateOf<String?>(null) }
    var now by remember(held?.until) { mutableStateOf(System.currentTimeMillis()) }
    LaunchedEffect(held?.until) {
        while (held != null) { delay(1_000); now = System.currentTimeMillis() }
    }
    fun nameIn(id: String) = model.member(id)?.shownName ?: foreignAuthors[id]?.name ?: message.authorCards[id]?.name ?: model.memberName(id)
    // whose this is (IDENTITY §4.2): the heirs' names and face, with who was recorded under them
    val by = model.byline(message)
    val read = model.asRead(message)
    val authors = model.authorText(message, ::nameIn).ifEmpty { "Someone" }
    val mentionReads = remember(model, message.accountId, message.occurredAt) { model.mentionReads(message.accountId, message.occurredAt) }
    // another account's members come from the space's author cards (their picture, colour and sigil)
    fun author(id: String) = model.member(id) ?: foreignAuthors[id]?.member ?: message.authorCards[id]?.member
    val own = if (aligned != null) ChatPresentation.own(read, chorus.device?.accountId.orEmpty(), aligned)
        else ChatPresentation.own(read, chorus.device?.accountId.orEmpty(), actingMemberId)
    val member = read.authors.firstOrNull()?.let(::author)
    // Appearance › Member colours in chat (F10.2): off, names are plain ink
    val tone = member?.let { tonesOf(it.color) }?.takeIf { garden.vayne.chorus.designsystem.LocalChorusAppearance.current.memberColours }
    val presence = ChatPresentation.presence(model, message.channelId).firstOrNull { it.subjectId == member?.id && it.subjectType == "member" }
    val layer = ChatPresentation.layer(model, presence)
    val aside = message.visibilityMode == "system_only"
    var menuOpen by remember(message.id) { mutableStateOf(false) }
    val ctx = LocalContext.current
    val haptic = LocalHapticFeedback.current
    val settled = interactive && held == null
    val swipe = rememberReplySwipe(settled && !selecting) { onReply() }
    var hearts by remember(message.id) { mutableStateOf(0) }
    // everything about a reaction here reads this one list
    fun counts(emoji: String): List<Counted> = ReactionCounts.countsOf(chips, emoji)
    fun chosen(emoji: String) = ReactionCounts.countOf(counts(emoji), actingMemberId) != null
    val mayReact = settled && !selecting && onReact != null
    // our count there goes whoever it was recorded with, or the acting member's is added; true: added
    fun tap(emoji: String): Boolean {
        val change = ReactionCounts.tap(counts(emoji), actingMemberId ?: return false)
        if (!mayReact) return false
        onReact?.invoke(emoji, change, true)
        return change.add.isNotEmpty()
    }
    val heart: (() -> Unit)? = if (mayReact && actingMemberId != null) ({
        haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        if (tap("❤️")) hearts++
    }) else null
    val openActions = { haptic.performHapticFeedback(HapticFeedbackType.LongPress); menuOpen = true }
    var manyEmoji by remember(message.id) { mutableStateOf<String?>(null) }
    val holdReaction: ((String) -> Unit)? = if (mayReact && reactors.size > 1) ({ emoji ->
        haptic.performHapticFeedback(HapticFeedbackType.LongPress); menuOpen = false; manyEmoji = emoji
    }) else null
    Box(Modifier.fillMaxWidth().swipeToReply(swipe)) {
    if (swipe.active) ReplySwipeHint(swipe)
    Row(Modifier.fillMaxWidth().graphicsLayer { translationX = swipe.translation }.padding(start = if (own) 36.dp else 0.dp, end = if (own) 0.dp else 36.dp),
        horizontalArrangement = if (own) Arrangement.End else Arrangement.Start, verticalAlignment = Alignment.Bottom) {
        if (!own) {
            Box(Modifier.width(28.dp), contentAlignment = Alignment.BottomCenter) {
                if (showAvatar) {
                    if (member != null) Box(Modifier.clip(CircleShape).then(if (onProfile != null) Modifier.clickable(onClickLabel = "Open ${member.shownName}’s profile") {
                        onProfile(if (model.member(member.id) != null) null else foreignAuthors[member.id]?.accountId ?: message.accountId, member.id)
                    } else Modifier)) { ChatAvatar(member, 28.dp) }
                    else Box(Modifier.size(28.dp).background(p.surface3, CircleShape), contentAlignment = Alignment.Center) {
                        Text(authors.take(1), color = p.ink2, fontSize = 12.sp, lineHeight = 16.sp)
                    }
                }
            }
            Spacer(Modifier.width(8.dp))
        }
        if (selecting && onSelect != null) {
            Box(Modifier.size(36.dp).clickable(onClick = onSelect).semantics {
                this.selected = selected
                contentDescription = "Select message"
            }, contentAlignment = Alignment.Center) {
                Box(Modifier.size(20.dp).border(1.dp, if (selected) p.accent else p.ink3, CircleShape)
                    .background(if (selected) p.accent else Color.Transparent, CircleShape), contentAlignment = Alignment.Center) {
                    if (selected) Glyph(R.drawable.ic_check, p.onAccent, 14.dp)
                }
            }
        }
        Box(Modifier.weight(1f, fill = false)) {
        val bubble = RoundedCornerShape(
            topStart = if (!own && !showSender) 6.dp else 16.dp, topEnd = if (own && !showSender) 6.dp else 16.dp,
            bottomEnd = if (own && showAvatar) 4.dp else 16.dp, bottomStart = if (!own && showAvatar) 4.dp else 16.dp)
        Column(Modifier.widthIn(min = 64.dp, max = 360.dp)
            .then(if (chips.isNotEmpty()) Modifier.width(IntrinsicSize.Max) else Modifier)
            // an aside (F5.4): only our system sees it, so it is drawn apart, a dashed accent outline
            .then(if (aside) Modifier.background(p.accent.copy(alpha = .06f), bubble).dashedBorder(1.dp, p.accent.copy(alpha = .7f), bubble)
                else Modifier.background(if (own) p.accentSoft else p.surface2, bubble))
            .then(if (settled) Modifier.semantics { customActions = listOf(CustomAccessibilityAction("Reply") { onReply(); true }) } else Modifier)
            .then(if (selected) Modifier.border(2.dp, p.accent, RoundedCornerShape(16.dp))
                else if (searchMatch || ring.value > 0f) Modifier.border(2.dp,
                    p.accent.copy(alpha = maxOf(ring.value, if (searchMatch) .55f else 0f)), RoundedCornerShape(16.dp))
                else Modifier)
            .then(if (interactive) Modifier.combinedClickable(onClick = { if (selecting) onSelect?.invoke() },
                onClickLabel = if (selecting) "Select message" else null,
                onLongClick = if (selecting && onSelect != null) onSelect else openActions,
                onLongClickLabel = "Message actions", onDoubleClick = heart) else Modifier)
            .padding(horizontal = 11.dp, vertical = 6.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
        if (showSender) Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(authors, color = tone?.name ?: p.ink, fontWeight = FontWeight.SemiBold, fontSize = 13.sp, lineHeight = 18.sp,
                modifier = Modifier.weight(1f, fill = false))
            if (aside) Text(ChatAside.tag(own, model.systemName), color = p.accent, fontSize = 12.sp, lineHeight = 16.sp, maxLines = 1)
            else if (layer != null) Text(layer, color = p.ink3, fontSize = 12.sp, lineHeight = 16.sp)
        }
        if (showSender && by != null) RecordedAs(by, model, open = LocalOpenProfile.current.takeIf { interactive && !selecting })
        if (message.replyTo != null) {
            val quoted = quote?.let { model.authorIds(it).firstOrNull() }?.let(::author)
            val quoteColor = quoted?.let { tonesOf(it.color).name } ?: p.accent
            Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(6.dp)).background(quoteColor.copy(alpha = .10f))
                .then(if (quote != null && onJump != null && interactive) Modifier.clickable(onClickLabel = "Show the message this replies to") { onJump(quote.id) } else Modifier)) {
                Box(Modifier.width(2.dp).heightIn(min = 38.dp).background(quoteColor))
                Column(Modifier.padding(horizontal = 8.dp, vertical = 4.dp)) {
                    Text((quote?.let { model.authorText(it, ::nameIn) }
                        ?: "Reply") + (quoteElsewhere?.let { " · in $it" } ?: ""), color = quoteColor, fontSize = 12.sp, lineHeight = 16.sp)
                    Text(spoilerPreview(if (quote != null) ChatPresentation.preview(quote) else "Message unavailable in this view"),
                        color = p.ink3, fontSize = 12.sp, lineHeight = 16.sp, maxLines = 2)
                }
            }
        }
        for (item in message.forward) {
            val from = model.byline(message, item)
            val source = (from?.ids ?: item.authors).firstOrNull()?.let(::author)
            val sourceColor = source?.let { tonesOf(it.color).name } ?: p.accent
            Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(6.dp)).background(sourceColor.copy(alpha = .10f))
                .then(if (onJump != null && interactive) Modifier.clickable(onClickLabel = "Show the original message") { onJump(item.messageId) } else Modifier)) {
                Box(Modifier.width(2.dp).heightIn(min = 38.dp).background(sourceColor))
                Column(Modifier.padding(horizontal = 8.dp, vertical = 4.dp)) {
                    // the forwarder may have left out who wrote it (F5.20)
                    Text(if (item.authors.isEmpty()) "Forwarded" else "Forwarded from " + (from?.names(::nameIn) ?: item.authors.joinToString(" & ", transform = ::nameIn)),
                        color = sourceColor, fontSize = 12.sp, lineHeight = 16.sp)
                    Text(listOfNotNull(item.channelName, ChatPresentation.dateLabel(item.occurredAt)).joinToString(" · "),
                        color = p.ink3, fontSize = 12.sp, lineHeight = 16.sp)
                }
            }
            if (item.text.isNotBlank() && (message.cw == null || revealed)) RichBody(item.text, item.entities,
                style = MaterialTheme.typography.bodyMedium.copy(fontSize = 15.sp, lineHeight = 20.sp),
                onPlainClick = { if (interactive && selecting) onSelect?.invoke() },
                onLongClick = if (selecting) onSelect else if (settled) openActions else null, onDoubleClick = heart)
        }
        // what it quotes: part of one message or a bundle (SPEC §5.3), shown as the snapshot it carries
        if (message.cw == null || revealed) for (item in message.quote) {
            val from = model.byline(message, item)
            val source = (from?.ids ?: item.authors).firstOrNull()?.let(::author)
            val tint = source?.let { tonesOf(it.color).name } ?: p.ink3
            Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(6.dp)).background(tint.copy(alpha = .08f))
                .then(if (onJump != null && interactive) Modifier.clickable(onClickLabel = "Show the quoted message") { onJump(item.messageId) } else Modifier)) {
                Box(Modifier.width(2.dp).heightIn(min = 24.dp).background(tint))
                Column(Modifier.padding(horizontal = 8.dp, vertical = 4.dp)) {
                    if (item.authors.isNotEmpty()) Text((from?.names(::nameIn) ?: item.authors.joinToString(" & ", transform = ::nameIn)) +
                        (item.channelName?.let { " · #$it" } ?: ""), color = tint, fontSize = 12.sp, lineHeight = 16.sp)
                    Text(item.text, color = p.ink2, fontSize = 14.sp, lineHeight = 19.sp, maxLines = 8, overflow = TextOverflow.Ellipsis)
                }
            }
        }
        if (held != null) {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically) {
                Text("Slow mode: sending in ${((held.until - now).coerceAtLeast(0L) + 999L) / 1000L} s",
                    color = p.ink2, fontSize = 12.sp, lineHeight = 16.sp, modifier = Modifier.weight(1f))
                Text(if (cancelBusy) "Canceling…" else "Cancel", color = p.accent, fontSize = 12.sp, lineHeight = 16.sp,
                    modifier = Modifier.clickable(enabled = !cancelBusy) {
                        cancelBusy = true; cancelError = null
                        actions.launch {
                            try {
                                if (!chorus.cancelHeld(message.id)) cancelError = "This message is already sending."
                            } catch (e: Exception) { cancelError = e.message ?: "Could not cancel this message." }
                            finally { cancelBusy = false }
                        }
                    }.heightIn(min = 48.dp).wrapContentSize(Alignment.Center).semantics { contentDescription = "Cancel held message" })
            }
            if (cancelError != null) Text(cancelError.orEmpty(), color = p.danger, fontSize = 12.sp, lineHeight = 16.sp)
        }
        if (showUnseen && unseenBy.isNotEmpty()) Text("Not seen by " + unseenBy.map {
            model.member(it)?.shownName ?: "Someone"
        }.joinToString(", "), color = p.ink3, fontSize = 12.sp, lineHeight = 16.sp)
        if (message.visibilityMode == "members") Text("Chosen members", color = p.ink3, fontSize = 12.sp, lineHeight = 16.sp)
        if (message.cw != null) {
            Text("Content warning: ${message.cw} · ${if (revealed) "Hide" else "Show"}", color = p.accent,
                modifier = Modifier.clickable { revealed = !revealed }.heightIn(min = 48.dp).wrapContentSize(Alignment.CenterStart))
        }
        val shownTick = tick.takeIf { own && held == null }
        @Composable fun Stamp() {
            Row(horizontalArrangement = Arrangement.spacedBy(3.dp), verticalAlignment = Alignment.CenterVertically) {
                val time = remember(message.occurredAt) { DateFormat.getTimeInstance(DateFormat.SHORT).format(Date(message.occurredAt)) }
                Text(if (held == null && message.edited) "edited · $time" else time,
                    color = p.ink3, fontSize = 11.sp, lineHeight = 14.sp)
                if (message.pinned) androidx.compose.material3.Icon(androidx.compose.ui.res.painterResource(R.drawable.ic_pin), "Pinned",
                    Modifier.size(14.dp), tint = p.ink3)
                if (held != null) ChatIcon(R.drawable.ic_history, "Message held for slow mode")
                if (shownTick != null) androidx.compose.material3.Icon(androidx.compose.ui.res.painterResource(
                    when (shownTick) { Ticks.PENDING -> R.drawable.ic_clock; Ticks.READ -> R.drawable.ic_read; else -> R.drawable.ic_check }),
                    when (shownTick) { Ticks.PENDING -> "Waiting to sync"; Ticks.READ -> "Read"; else -> "Sent" },
                    Modifier.size(14.dp), tint = if (shownTick == Ticks.READ) p.accent else p.ink3)
            }
        }
        val inlineStamp = chips.isEmpty() && message.text.isNotBlank() && message.forward.isEmpty() &&
            message.attachments.isEmpty() && message.poll == null && model.polls.polls[message.id] == null &&
            extras == null && thread == null && message.cw == null && "://" !in message.text
        if (message.cw == null || revealed) {
            if (message.text.isNotBlank() && message.text != message.forward.joinToString("\n") { it.text }) {
                @Composable fun Body() {
                    RichBody(message.text, message.entities, style = MaterialTheme.typography.bodyMedium.copy(fontSize = 15.sp, lineHeight = 20.sp),
                        onPlainClick = { if (interactive && selecting) onSelect?.invoke() },
                        onLongClick = if (selecting) onSelect else if (settled) openActions else null, onDoubleClick = heart, reads = mentionReads)
                }
                if (inlineStamp) FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp, Alignment.End),
                    verticalArrangement = Arrangement.spacedBy(1.dp)) {
                    Body()
                    Box(Modifier.align(Alignment.Bottom)) { Stamp() }
                } else Body()
            }
            if (linked != null) ChatLinkEmbeds(message.text, message.entities, chorus, model, linked,
                ::nameIn, onJump.takeIf { interactive })
            ChatAttachmentList(message.attachments, chorus, authors, message.occurredAt)
            // The composer's acting speaker when ChatSpeaker.acting lets it act here (R2c H1 M2).
            PollCard(chorus, model, message.id, garden.vayne.chorus.data.Polls.chatMember(model, voterId),
                definition=model.polls.polls[message.id] ?: message.poll, remoteTally=message.pollTally,
                // our own poll closes early in its space (D-136)
                onClose = model.channels.find { it.id == message.channelId }?.spaceId
                    ?.takeIf { message.accountId != null && message.accountId == chorus.device?.accountId }?.let { space -> suspend {
                        chorus.create("message.poll_close", message.id, JSONObject().put("channel_id", message.channelId), scope = "space:$space")
                        Unit
                    } })
            extras?.invoke()
        }
        if (thread != null && thread.replies > 0) Row(Modifier.heightIn(min = 48.dp)
            .then(if (onThread != null) Modifier.clickable(onClickLabel = "Open thread", onClick = onThread) else Modifier),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            Row(horizontalArrangement = Arrangement.spacedBy((-6).dp)) {
                for (id in thread.lastRepliers) author(id)?.let { ChatAvatar(it, 20.dp) }
            }
            Text(ChatThreads.repliesLabel(thread.replies), color = p.accent, fontSize = 13.sp, lineHeight = 18.sp, fontWeight = FontWeight.SemiBold)
        }
        if (!inlineStamp) Row(Modifier.then(if (chips.isNotEmpty()) Modifier.fillMaxWidth() else Modifier.align(Alignment.End)),
            horizontalArrangement = Arrangement.spacedBy(4.dp), verticalAlignment = Alignment.CenterVertically) {
            if (chips.isNotEmpty()) ReactionChips(chips, ::chosen, Modifier.weight(1f),
                { id -> model.member(id)?.shownName ?: foreignAuthors[id]?.name ?: "Someone" },
                { emoji: String -> tap(emoji); Unit }.takeIf { mayReact && actingMemberId != null }, holdReaction)
            Stamp()
        }
        }
        HeartPop(hearts, Modifier.align(Alignment.Center))
        }
    }
    }
    manyEmoji?.let { emoji ->
        val ids = reactors.mapTo(HashSet()) { it.id }
        val all = ReactionCounts.recordedIn(counts(emoji))
        ManyMembersDrawer("React $emoji as…", null, reactors, all.filterTo(HashSet()) { it in ids }, here, { manyEmoji = null },
            { change -> manyEmoji = null; if (mayReact) onReact?.invoke(emoji, change, false) }) {
            val others = all.filter { it !in ids }
            if (others.isNotEmpty()) Text("Also reacted: " + others.joinToString(", ") { model.member(it)?.shownName ?: foreignAuthors[it]?.name ?: "Someone" },
                color = p.ink3, fontSize = 13.sp, lineHeight = 18.sp, modifier = Modifier.padding(horizontal = 4.dp))
        }
    }
    if (menuOpen) Drawer({ menuOpen = false }) {
        val home = model.channels.firstOrNull { it.id == message.channelId }?.spaceId
        if (message.visibilityMode == "members" && model.spaces.any { it.id == home && it.kind == "internal" }) {
            val reasons = model.messageReasons(message.visibleMemberIds, audienceReader)
            if (reasons.isNotEmpty()) {
                Text("Message info", color = p.ink, fontWeight = FontWeight.SemiBold)
                for (reason in reasons) Text(reason, color = p.ink3, fontSize = 13.sp)
            }
        }
        var allEmoji by remember(message.id) { mutableStateOf(false) }
        var moreOpen by remember(message.id) { mutableStateOf(false) }
        // what it said before (SPEC §5.3), fetched when asked and shown under its date here
        var history by remember(message.id, message.text, message.cw) { mutableStateOf<List<MessageRevision>?>(null) }
        var historyError by remember(message.id) { mutableStateOf<String?>(null) }
        val shown = message.cw == null || revealed
        val linkBase = chorus.device?.base
        fun copy(label: String, text: String) {
            val clipboard = ctx.getSystemService(android.content.Context.CLIPBOARD_SERVICE) as android.content.ClipboardManager
            clipboard.setPrimaryClip(ClipData.newPlainText(label, text))
        }
        fun close() { moreOpen = false; menuOpen = false }
        // F5.6: every action this message offers now; ChatActions decides which wait behind More
        val rows = buildMap<String, Triple<Int, String, () -> Unit>> {
            if (held == null) put("reply", Triple(R.drawable.ic_reply, "Reply") { close(); onReply() })
            if (onThread != null) put("thread", Triple(R.drawable.ic_thread, if (thread != null) "Open thread" else "Reply in thread") { close(); onThread() })
            if (shown) put("copy", Triple(R.drawable.ic_copy, "Copy text") { copy("Message", message.text); close() })
            if (onPin != null) put("pin", Triple(if (message.pinned) R.drawable.ic_unpin else R.drawable.ic_pin, if (message.pinned) "Unpin" else "Pin") { close(); onPin() })
            if (onForward != null) put("forward", Triple(R.drawable.ic_forward, "Forward") { close(); onForward() })
            if (onEdit != null && shown) put("edit", Triple(R.drawable.ic_edit, "Edit") { close(); onEdit() })
            if (onSelect != null) put("select", Triple(R.drawable.ic_check, "Select") { close(); onSelect() })
            if (onDelete != null) put("delete", Triple(R.drawable.ic_delete, "Delete") { close(); onDelete() })
            if (held == null && onReplyPrivately != null) put("private", Triple(R.drawable.ic_lock, "Reply privately") { close(); onReplyPrivately() })
            if (onReplyIn != null) put("reply_in", Triple(R.drawable.ic_reply, "Reply in another chat") { close(); onReplyIn() })
            if (onQuote != null && shown) put("quote", Triple(R.drawable.ic_format_quote, "Quote") { close(); onQuote() })
            // a link that opens this message, and shows it as a preview in a chat (D-109)
            if (held == null && linkBase != null) put("link", Triple(R.drawable.ic_link, "Copy link") {
                copy("Link", garden.vayne.chorus.data.ChorusLinks.linkTo(linkBase, "message", message.id)); close()
            })
            if (held == null && message.edited) put("history", Triple(R.drawable.ic_history, if (history == null) "Edit history" else "Hide edit history") {
                moreOpen = false
                if (history != null) history = null else actions.launch {
                    try { history = chorus.revisions(message.id); historyError = null }
                    catch (e: Exception) { historyError = e.message ?: "Could not load edit history." }
                }
            })
            if (held == null) put("stage", Triple(R.drawable.ic_camera, "Stage…") { close(); onStage() })
            if (held == null && unseenBy.isNotEmpty()) put("unseen", Triple(R.drawable.ic_members, "Not seen by…") { showUnseen = !showUnseen; close() })
        }
        val layout = ChatActions.layout(rows.keys)
        @Composable fun Action(key: String) {
            val (icon, label, run) = rows.getValue(key)
            ChatActionRow(icon, label, danger = key == "delete", action = run)
        }
        Column(Modifier.fillMaxWidth().semantics { contentDescription = "Message actions" },
            verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (mayReact) ReactionPicker(::chosen, actingMemberId, allEmoji, { allEmoji = !allEmoji }, holdReaction) { emoji ->
                menuOpen = false; tap(emoji)
            }
            // the message itself is on screen above: only when it was written (D-105)
            Text(ChatPresentation.dateLabel(message.occurredAt) + ", " +
                DateFormat.getTimeInstance(DateFormat.SHORT).format(Date(message.occurredAt)) +
                if (held == null && message.edited) " · edited" else "", color = p.ink3, fontSize = 12.sp, lineHeight = 16.sp,
                modifier = Modifier.padding(horizontal = 12.dp))
            if (historyError != null) Text(historyError.orEmpty(), color = p.danger, fontSize = 12.sp, lineHeight = 16.sp,
                modifier = Modifier.padding(horizontal = 12.dp))
            history?.let { revisions -> Column(Modifier.fillMaxWidth().background(p.surface2, RoundedCornerShape(16.dp))
                .padding(horizontal = 14.dp, vertical = 4.dp)) {
                revisions.forEachIndexed { i, revision ->
                    var revisionRevealed by rememberSaveable(message.id, revision.rev) {
                        mutableStateOf(revision.contentWarning == null)
                    }
                    if (i > 0) HorizontalDivider(Modifier.padding(vertical = 6.dp), color = p.line)
                    Text("${if (revision.original) "Original" else "Edit ${revision.rev}"} · " +
                        DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.SHORT).format(Date(revision.at)),
                        color = p.ink3, fontSize = 12.sp, lineHeight = 16.sp, modifier = Modifier.padding(top = 6.dp))
                    if (revision.contentWarning != null) Text(
                        "Content warning: ${revision.contentWarning} · ${if (revisionRevealed) "Hide" else "Show"}",
                        color = p.accent, fontSize = 14.sp, lineHeight = 19.sp,
                        modifier = Modifier.clickable { revisionRevealed = !revisionRevealed }.heightIn(min = 48.dp).wrapContentSize(Alignment.CenterStart))
                    if (revisionRevealed) Text(revision.text, color = p.ink, fontSize = 14.sp, lineHeight = 19.sp, modifier = Modifier.padding(bottom = 6.dp))
                }
            } }
            Column(Modifier.fillMaxWidth()) {
                val seen = model.marksRead(message.channelId).filter { mark ->
                    mark.member.isNotEmpty() && !ReadTracking.needsMark(message.occurredAt, message.id, listOf(mark), mark.member)
                }.mapNotNull { model.member(it.member) }
                if (held == null && seen.isNotEmpty()) {
                    Row(Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 10.dp), verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Row(horizontalArrangement = Arrangement.spacedBy((-6).dp)) { for (reader in seen.take(3)) ChatAvatar(reader, 24.dp) }
                        Text("Seen by " + seen.joinToString(", ") { it.shownName }, color = p.ink3, fontSize = 12.sp, lineHeight = 16.sp)
                    }
                    HorizontalDivider(color = p.line)
                }
                for (key in layout.primary) {
                    if (key == "delete" && layout.more.isNotEmpty()) ChatActionRow(R.drawable.ic_more, "More") { moreOpen = true }
                    Action(key)
                }
                if ("delete" !in layout.primary && layout.more.isNotEmpty()) ChatActionRow(R.drawable.ic_more, "More") { moreOpen = true }
            }
        }
        // the rest, in a drawer over this one (D-124)
        MenuDrawer(moreOpen, { moreOpen = false }) { for (key in layout.more) Action(key) }
    }
}

/** F5.6: the quick reactions above a long-pressed message, and every other emoji behind the
 * chevron. Holding one chooses which members react with it (D-142). */
@OptIn(ExperimentalLayoutApi::class, ExperimentalFoundationApi::class)
@Composable
private fun ReactionPicker(isChosen: (String) -> Boolean, member: String?, expanded: Boolean,
    onExpand: () -> Unit, onHold: ((String) -> Unit)?, onPick: (String) -> Unit) {
    val p = LocalChorusPalette.current
    @Composable fun EmojiButton(emoji: String) {
        val chosen = isChosen(emoji)
        Box(Modifier.size(44.dp).clip(CircleShape).background(if (chosen) p.accentSoft else Color.Transparent)
            .combinedClickable(enabled = member != null || onHold != null, onClick = { if (member != null) onPick(emoji) },
                onLongClick = onHold?.let { { it(emoji) } }, onLongClickLabel = "React as several members")
            .alpha(if (member != null) 1f else .4f)
            .semantics { contentDescription = if (chosen) "Remove $emoji" else "React $emoji"; selected = chosen },
            contentAlignment = Alignment.Center) { Text(emoji, fontSize = 24.sp, lineHeight = 28.sp) }
    }
    Surface(shape = RoundedCornerShape(24.dp), color = p.surface) {
        Column(Modifier.padding(horizontal = 4.dp, vertical = 2.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                for (emoji in ChatReactions.QUICK) EmojiButton(emoji)
                Box(Modifier.size(44.dp).clip(CircleShape).clickable(onClick = onExpand)
                    .semantics { contentDescription = if (expanded) "Fewer reactions" else "More reactions" },
                    contentAlignment = Alignment.Center) {
                    Box(Modifier.size(28.dp).background(p.surface2, CircleShape).rotate(if (expanded) 180f else 0f),
                        contentAlignment = Alignment.Center) { ChatIcon(R.drawable.ic_down, tint = p.ink2) }
                }
            }
            if (expanded) FlowRow(Modifier.width(308.dp)) { for (emoji in ChatReactions.MORE) EmojiButton(emoji) }
        }
    }
}

/** "❤️ 2" under a message, each emoji with its counts: tap adds or removes the acting member's
 * ([onToggle]; without it, shows who reacted); hold chooses which
 * of our members react with it ([onHold], D-142), or else shows who did. */
@OptIn(ExperimentalLayoutApi::class, ExperimentalFoundationApi::class)
@Composable
private fun ReactionChips(chips: List<Chip>, isMine: (String) -> Boolean, modifier: Modifier,
    nameOf: (String) -> String, onToggle: ((String) -> Unit)?, onHold: ((String) -> Unit)? = null) {
    val p = LocalChorusPalette.current
    FlowRow(modifier, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        for ((emoji, counts) in chips) {
            val mine = isMine(emoji)
            var who by remember(emoji) { mutableStateOf(false) }
            val names = counts.map { ReactionCounts.name(it, nameOf) }
            Box(Modifier.heightIn(min = 34.dp).combinedClickable(
                onClickLabel = if (mine) "Remove your reaction" else "Add this reaction",
                onClick = { if (onToggle != null) onToggle(emoji) else who = true },
                onLongClick = { if (onHold != null) onHold(emoji) else who = true },
                onLongClickLabel = if (onHold != null) "React as several members" else "Who reacted")
                .semantics { contentDescription = "$emoji ${counts.size}: ${names.joinToString(", ")}"; selected = mine },
                contentAlignment = Alignment.Center) {
                Text("$emoji ${counts.size}", color = if (mine) p.accent else p.ink2, fontSize = 13.sp, lineHeight = 18.sp,
                    modifier = Modifier.background(if (mine) p.accentSoft else p.surface3, RoundedCornerShape(12.dp))
                        .then(if (mine) Modifier.border(1.dp, p.accent, RoundedCornerShape(12.dp)) else Modifier)
                        .padding(horizontal = 8.dp, vertical = 6.dp))
                MenuDrawer(who, { who = false }, "Reacted with $emoji", "${counts.size} ${if (counts.size == 1) "reaction" else "reactions"}") {
                    for (name in names) Text(name, color = p.ink, fontSize = 16.sp, lineHeight = 22.sp,
                        modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 12.dp))
                }
            }
        }
    }
}
