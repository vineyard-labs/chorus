package garden.vayne.chorus.ui

import garden.vayne.chorus.InspectionDialogContent

import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withTimeout
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import garden.vayne.chorus.data.Status
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.material3.Surface
import androidx.compose.material3.IconButton
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.mutableStateListOf
import android.net.Uri
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.Intent
import android.provider.OpenableColumns
import androidx.core.content.FileProvider
import garden.vayne.chorus.data.Blobs
import garden.vayne.chorus.data.UploadWork
import org.json.JSONObject
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.ui.platform.LocalConfiguration
import garden.vayne.chorus.data.ChatPresentation
import androidx.compose.ui.focus.focusRequester
import garden.vayne.chorus.data.Handover
import garden.vayne.chorus.data.Special
import garden.vayne.chorus.designsystem.R
import androidx.compose.material3.VerticalDivider
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.wrapContentSize
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.TextButton
import androidx.compose.material3.Button
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.foundation.Image
import androidx.compose.foundation.border
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.selectable
import androidx.compose.ui.semantics.Role
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.DisposableEffect
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.data.ChatMessage
import garden.vayne.chorus.data.MessageRevision
import garden.vayne.chorus.data.ChatSpeaker
import garden.vayne.chorus.data.SpeakerDefault
import garden.vayne.chorus.data.ChannelWindow
import garden.vayne.chorus.data.ChatAttachment
import garden.vayne.chorus.data.SearchDocument
import garden.vayne.chorus.data.ReadTracking
import garden.vayne.chorus.data.Ticks
import garden.vayne.chorus.data.HeldMessage
import garden.vayne.chorus.data.PrivateReplies
import garden.vayne.chorus.data.ChatCompose
import garden.vayne.chorus.data.RichTextEdit
import garden.vayne.chorus.data.ChatEdit
import garden.vayne.chorus.data.ChatSpace
import garden.vayne.chorus.data.SearchAncestors
import garden.vayne.chorus.data.SearchJump
import garden.vayne.chorus.data.SearchVisibility
import garden.vayne.chorus.data.Api
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.data.Polls
import garden.vayne.chorus.data.Entry
import garden.vayne.chorus.data.ForeignAuthor
import garden.vayne.chorus.data.SpaceAccount
import garden.vayne.chorus.data.Member
import garden.vayne.chorus.data.ChatAside
import garden.vayne.chorus.data.ChatActions
import garden.vayne.chorus.data.SpaceInfo
import garden.vayne.chorus.data.SpaceFronts
import garden.vayne.chorus.data.SpacePerms
import garden.vayne.chorus.data.Spaces
import garden.vayne.chorus.data.accountVisible
import garden.vayne.chorus.data.memberVisible
import garden.vayne.chorus.SharedDraft
import garden.vayne.chorus.designsystem.LocalChorusPalette
import java.text.DateFormat
import java.util.Date
import kotlinx.coroutines.launch
import kotlinx.coroutines.delay
import androidx.compose.animation.EnterTransition
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlin.coroutines.cancellation.CancellationException
import garden.vayne.chorus.data.ChatReaction
import garden.vayne.chorus.data.ChatReactions
import garden.vayne.chorus.data.ManyMembers
import garden.vayne.chorus.data.ChatForward
import garden.vayne.chorus.data.AccountPrefs
import garden.vayne.chorus.data.ChatOrganize
import garden.vayne.chorus.data.ChatManage
import garden.vayne.chorus.data.ChatThreads
import garden.vayne.chorus.data.ThreadSummary
import garden.vayne.chorus.data.asRead
import garden.vayne.chorus.data.authorIds
import garden.vayne.chorus.data.authorText
import garden.vayne.chorus.data.byline
import garden.vayne.chorus.data.memberName
import garden.vayne.chorus.data.privateWith
import garden.vayne.chorus.data.marksRead
import garden.vayne.chorus.data.mentionReads
import garden.vayne.chorus.data.subjectName
import androidx.compose.material3.Checkbox
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.semantics.selected

private data class StageRows(val channelId: String, val accountId: String, val spaceKind: String,
    val viewingAs: String?, val front: List<Entry>, val window: ChannelWindow)
private data class PendingPrivateReply(val message: ChatMessage, val channelId: String? = null,
    val spaceId: String? = null, val speakerId: String? = null)
private data class ChatPaneSnapshot(val channel: garden.vayne.chorus.data.ChatChannel?, val space: ChatSpace?,
    val messages: List<ChatMessage>, val library: List<ChatMessage>, val parent: ChatMessage?,
    val parentChannel: garden.vayne.chorus.data.ChatChannel?, val reading: ChatReadingPosition)

/** Local chat view: internal channels, shared spaces and account DMs use the same projection. */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
fun Chat(chorus: Chorus, model: Model, requestedSpace: String? = null,
    requestedChannel: String? = null, searchHit: SearchDocument? = null,
    onStageCapture: (Boolean) -> Unit = {},
    onDismissSearchHit: () -> Unit = {}, sharedDraft: SharedDraft? = null,
    sharedChannel: String? = null, onShareConsumed: () -> Unit = {}, onSearch: () -> Unit = {},
    active: Boolean = true, onFocusedRoute: (Boolean) -> Unit = {}, onOpenConsumed: () -> Unit = {},
    /** A link to a message (D-109): open its chat at it. */
    requestedMessage: String? = null,
    /** The Handover composer asked for (front widget, lock screen; D-132): At next switch goes on and the composer takes focus. */
    handoverCompose: Long? = null, onHandoverCompose: () -> Unit = {},
    /** A face in a message opens its profile in the Journal (owner, 2026-11-06): our member's id, or
     * "<account> <member>" for another account's, whose server read decides what shows (D-101). */
    onOpenProfile: (String) -> Unit = {},
    /** Open Friends (to connect with someone before inviting them). */
    onFriends: () -> Unit = {}) {
    val p = LocalChorusPalette.current
    val heldMessages by chorus.heldMessages.collectAsState()
    val syncStatus by chorus.status.collectAsState()
    var searchHere by rememberSaveable { mutableStateOf(false) }
    var infoOpen by rememberSaveable { mutableStateOf(false) }
    var readerOpen by remember { mutableStateOf(false) }
    var conversationOpen by rememberSaveable { mutableStateOf(false) }
    var switchOpen by remember { mutableStateOf(false) }
    var headerMenu by remember { mutableStateOf(false) }
    // a message to bring into view (from chat info, a reply or a quote), consumed by the list
    var jumpTo by remember { mutableStateOf<String?>(null) }
    var flashId by remember { mutableStateOf<String?>(null) }
    val expanded = WideLayout.isWide(LocalConfiguration.current.screenWidthDp)
    val wide = WideLayout.of(LocalConfiguration.current.screenWidthDp)
    var selectedSpace by rememberSaveable { mutableStateOf("") }
    var selectedChannel by rememberSaveable { mutableStateOf("") }
    LaunchedEffect(requestedSpace, requestedChannel, searchHit?.id, sharedDraft?.id, requestedMessage) {
        if (requestedSpace != null || requestedChannel != null || searchHit != null || sharedDraft != null) {
            if (requestedSpace != null) selectedSpace = requestedSpace
            if (requestedChannel != null) selectedChannel = requestedChannel
            else if (requestedSpace != null) selectedChannel = ""
            if (requestedMessage != null) jumpTo = requestedMessage
            conversationOpen = true
            if (requestedSpace != null || requestedChannel != null) onOpenConsumed()
        }
    }
    // with nothing chosen, not a person's Notes space if there is any other (D-132)
    val space = model.spaces.find { it.id == selectedSpace } ?: model.spaces.firstOrNull { it.id !in model.personHomes } ?: model.spaces.firstOrNull()
    val channels = model.channels.filter { it.spaceId == space?.id }
    // a space opened without a channel: its open one first (a DM's, not a private chat in it, D-098); Handover and Notes only when asked for
    val channel = channels.find { it.id == selectedChannel } ?: channels.firstOrNull { it.kind != "thread" && it.memberIds.isEmpty() && it.special == null }
        ?: channels.firstOrNull { it.kind != "thread" && it.special == null } ?: channels.firstOrNull { it.kind != "thread" }
    val drafts = rememberDurableChatDrafts(chorus) ?: return
    val composer = drafts.getOrPut(channel?.id ?: selectedChannel) { ChatDraft() }
    var viewingAs by rememberSaveable { mutableStateOf<String?>(null) }
    var selectedAuthor by composer.author
    var draft by composer.text
    var cw by composer.cw
    // F5.7: a thread reply can also land in the parent channel, as a reply to the thread's parent
    var alsoSend by rememberSaveable { mutableStateOf(false) }
    // an optional poll on the next message (D-081)
    var pollOn by composer.poll
    val pollOptions = composer.options
    var pollMultiple by composer.multiple
    var moreOpen by rememberSaveable { mutableStateOf(false) }
    // the attach sheet's page: "" for photos and tiles, or "poll", "cw", "audience", "speaker"
    var attachPage by rememberSaveable { mutableStateOf("") }
    var editingFile by remember { mutableStateOf<Int?>(null) }
    var followNext by remember { mutableStateOf(false) }
    var audience by composer.audience
    var visibleTo by composer.visibleTo
    var replyTo by composer.replyTo
    var carriedReply by remember { mutableStateOf<ChatMessage?>(null) }
    var pendingPrivateReply by remember { mutableStateOf<PendingPrivateReply?>(null) }
    var editingMessageId by rememberSaveable { mutableStateOf<String?>(null) }
    var forwarding by remember { mutableStateOf<ChatMessage?>(null) }
    // quote, reply elsewhere and select several (SPEC §5.3, D-048; web parity)
    var quoting by remember { mutableStateOf<List<ChatMessage>>(emptyList()) }
    // a part of one quoted message (UTF-16 indices); null: all of it
    var quotePart by remember { mutableStateOf<IntRange?>(null) }
    var quotePicking by remember { mutableStateOf<ChatMessage?>(null) }
    var replyIn by remember { mutableStateOf<ChatMessage?>(null) }
    var selectedIds by remember { mutableStateOf<List<String>>(emptyList()) }
    var bundleForward by remember { mutableStateOf<List<ChatMessage>>(emptyList()) }
    var deleting by remember { mutableStateOf<ChatMessage?>(null) }
    var undoDelete by remember { mutableStateOf<ChatMessage?>(null) }
    var notifyOpen by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var error by rememberSaveable { mutableStateOf<String?>(null) }
    var directory by remember { mutableStateOf<Map<String, SpaceInfo>>(emptyMap()) }
    var connections by remember { mutableStateOf<List<SpaceAccount>>(emptyList()) }
    var foreignAuthors by remember { mutableStateOf<Map<String, ForeignAuthor>>(emptyMap()) }
    var refresh by remember { mutableStateOf(0) }
    var channelEditor by rememberSaveable { mutableStateOf(false) }
    var editChannel by rememberSaveable { mutableStateOf(false) }
    var spaceAction by rememberSaveable { mutableStateOf("") }
    // the New message page (F5.18): "message", "shared" (F5.10), or "message/shared" (opened from it)
    var newChat by rememberSaveable { mutableStateOf<String?>(null) }
    var directRequest by remember { mutableStateOf<Job?>(null) }
    var pendingDmParticipants by rememberSaveable { mutableStateOf(emptyList<String>()) }
    var pendingDmId by rememberSaveable { mutableStateOf("") }
    var staging by rememberSaveable { mutableStateOf(false) }
    var stageSelection by rememberSaveable { mutableStateOf<List<String>>(emptyList()) }
    BackHandler(active && conversationOpen && !staging && !infoOpen) { conversationOpen = false }
    // read here, in composition: a state read only inside SideEffect doesn't recompose this scope,
    // so the New message page (set from a nested scope) kept the navigation bar (UI21)
    val focusedRoute = conversationOpen || infoOpen || staging || newChat != null
    androidx.compose.runtime.SideEffect { if (active) onFocusedRoute(focusedRoute) }
    var capturing by rememberSaveable { mutableStateOf(false) }
    var stageLimit by rememberSaveable { mutableStateOf(100) }
    var stageWindow by remember { mutableStateOf<StageRows?>(null) }
    var stageLoading by remember { mutableStateOf(false) }
    val actions = rememberCoroutineScope()
    val ctx = LocalContext.current
    // picked files waiting to be sent: staged (copied, hashed) only on send
    val attachments = composer.files
    LaunchedEffect(chorus.device?.session, model.spaces.map { it.id }, refresh, syncStatus == Status.Live) {
        directory = emptyMap()
        connections = emptyList()
        val dev = chorus.device ?: return@LaunchedEffect
        if (syncStatus != Status.Live) return@LaunchedEffect
        try {
            directory = Spaces.list(dev)
            connections = Spaces.connections(dev).filter { it.id != dev.accountId }
        } catch (e: CancellationException) { throw e
        } catch (e: Exception) {
            error = "Chat details could not be loaded. Open Chat again to retry."
        }
    }
    var cardsFor by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(space?.id, chorus.device?.session, refresh) {
        foreignAuthors = emptyMap()
        cardsFor = null
        val dev = chorus.device ?: return@LaunchedEffect
        val id = space?.id?.takeIf { space.kind != "internal" } ?: return@LaunchedEffect
        try { foreignAuthors = Spaces.authorCards(dev, id); cardsFor = id }
        catch (_: Exception) { /* Own members still have projection names; retry on next refresh. */ }
    }
    val threads = remember(model) { ChatThreads.summaries(model) }
    val threadParentChannel = remember(model, channel?.id) { channel?.takeIf { it.kind == "thread" }?.let { ChatThreads.parentChannel(model, it) } }
    // the message a thread hangs from, as this reader may see it (older ones come from the replica)
    val threadParent by produceState<ChatMessage?>(null, model, channel?.id, threadParentChannel?.id, viewingAs) {
        val thread = channel?.takeIf { it.kind == "thread" }
        val home = threadParentChannel
        val s = space
        value = null
        if (thread == null || home == null || s == null) return@produceState
        value = model.chatMessages[home.id].orEmpty().find {
            it.id == thread.parentMessageId && memberVisible(it, s.kind, model.current, viewingAs) &&
                accountVisible(it, s.kind, chorus.device?.accountId.orEmpty())
        } ?: chorus.stageWindow(home.id, 10_000, s.kind, model.current, viewingAs).messages.find { it.id == thread.parentMessageId }
    }
    BackHandler(active && conversationOpen && !infoOpen && channel?.kind == "thread" && threadParentChannel != null) {
        threadParentChannel?.let { selectedChannel = it.id }
    }
    BackHandler(active && infoOpen) { infoOpen = false }
    LaunchedEffect(sharedDraft?.id, channel?.id, chorus.device?.accountId) {
        val incoming = sharedDraft ?: return@LaunchedEffect
        if (channel?.id != sharedChannel || chorus.device == null) return@LaunchedEffect
        if (incoming.text.isNotBlank()) draft = listOf(draft, incoming.text).filter { it.isNotBlank() }.joinToString("\n")
        // a space that doesn't let us send photos and files takes the text only (D-133)
        val mayAttach = SpacePerms.gates(SpacePerms.here(model.channelPermissionState, model.spaceRoles, space, space?.id?.let { directory[it] },
            channel, threadParentChannel, chorus.device?.accountId.orEmpty())).attach
        if (!mayAttach && incoming.uris.isNotEmpty()) error = "This space doesn't allow photos or files."
        for (uri in if (mayAttach) incoming.uris else emptyList()) {
            try { attachments.add(PendingAttachment.of(ctx, uri)) }
            catch (_: Exception) { error = "One shared file could not be opened. Please attach it again." }
        }
        onShareConsumed()
    }
    LaunchedEffect(chorus.device?.accountId) { pendingPrivateReply = null; carriedReply = null }
    val here = model.current.filter { it.subjectType == "member" }.map { it.subjectId }
    val keptTo = remember(model.members, channel, space) { channel?.let { ChatManage.inheritedSides(it, model, model.members.mapTo(HashSet()) { m -> m.id }) }?.mine }
    val defaultAuthorId = remember(model, channel?.id) { channel?.id?.let { ChatSpeaker.pick(model, it) } }.let { ChatManage.keptSpeaker(keptTo, it, here) }
    val replySpeakerId = ChatManage.keptSpeaker(keptTo, selectedAuthor.takeIf { id -> model.active.any { it.id == id } } ?: defaultAuthorId, here)
    fun replyPrivately(message: ChatMessage) {
        val source = space ?: return
        val dev = chorus.device ?: return
        if (busy) return
        busy = true; error = null
        actions.launch {
            try {
                if (source.kind == "internal") {
                    val speaker = replySpeakerId?.let(model::member)
                        ?: throw IllegalArgumentException("Choose who is speaking first.")
                    val author = model.privateWith(message, speaker.id)?.let(model::member)
                        ?: throw IllegalArgumentException("This message has no available member to reply to.")
                    val existing = PrivateReplies.existing(model.channels, source.id, speaker.id, author.id)
                    val target = existing?.id ?: chorus.newId().also { id ->
                        chorus.create("channel.create", id, PrivateReplies.createPayload(source.id, speaker, author),
                            scope = "space:${source.id}")
                    }
                    pendingPrivateReply = PendingPrivateReply(message, channelId = target, speakerId = speaker.id)
                    selectedChannel = target
                    conversationOpen = true
                } else {
                    val account = message.accountId?.takeIf { it != dev.accountId }
                        ?: throw IllegalArgumentException("This message is from your account.")
                    val targetSpace = Spaces.openDm(dev, account)
                    pendingPrivateReply = PendingPrivateReply(message, spaceId = targetSpace, speakerId = replySpeakerId)
                    selectedSpace = targetSpace
                    conversationOpen = true
                    selectedChannel = ""
                    refresh++
                }
                replyTo = null
                carriedReply = null
                viewingAs = null
            } catch (e: Exception) { error = e.message ?: "Could not open a private reply." }
            finally { busy = false }
        }
    }
    // add and remove carry the identical element (LWW element set), as the acting speaker
    fun react(message: ChatMessage, emoji: String, on: Boolean) {
        val member = replySpeakerId ?: run { error = "Choose who is speaking first."; return }
        val home = space ?: return
        actions.launch {
            try {
                chorus.create(if (on) "reaction.add" else "reaction.remove", message.id,
                    ChatReactions.payload(message.id, emoji, member), scope = "space:${home.id}")
            } catch (e: Exception) { error = e.message ?: "Could not save the reaction." }
        }
    }
    // D-142: the same reaction as several members at once, each its own element
    fun reactAs(message: ChatMessage, emoji: String, change: ManyMembers.Change) {
        val home = space ?: return
        actions.launch {
            try {
                for (id in change.add) chorus.create("reaction.add", message.id, ChatReactions.payload(message.id, emoji, id), scope = "space:${home.id}")
                for (id in change.remove) chorus.create("reaction.remove", message.id, ChatReactions.payload(message.id, emoji, id), scope = "space:${home.id}")
            } catch (e: Exception) { error = e.message ?: "Could not save the reactions." }
        }
    }
    fun setChannelFront(frontId: String) {
        val id = channel?.id ?: return
        if (busy) return
        busy = true; error = null
        actions.launch {
            try { chorus.create("pref.set", null, ChatSpeaker.frontPayload(id, frontId)); selectedAuthor = "" }
            catch (e: Exception) { error = e.message ?: "Could not save the channel's front." }
            finally { busy = false }
        }
    }
    fun setSpeakerDefault(mode: String, memberId: String? = null, members: List<String> = emptyList()) {
        val id = channel?.id ?: return
        if (busy) return
        busy = true; error = null
        actions.launch {
            try {
                chorus.create("pref.set", null, ChatSpeaker.payload(id, mode, memberId, members))
                selectedAuthor = ""
            }
            catch (e: Exception) { error = e.message ?: "Could not save the speaker default." }
            finally { busy = false }
        }
    }
    val clearedAt = channel?.id?.let { model.accountPrefs.hiddenChats[it] }
    // someone's private chat that isn't ours to look at now (D-097, D-098): its words stay out and
    // nothing is marked read
    val jumpSession=chorus.device?.session
    val history = remember(channel?.id,jumpSession) { ChatHistory() }
    history.bind(model,syncStatus,chorus.device?.accountId.orEmpty())
    DisposableEffect(history) { onDispose { history.latest() } }
    val jumpTarget=jumpTo ?: history.target
    LaunchedEffect(jumpTarget,model,channel?.id,jumpSession,syncStatus) {
        val id=jumpTarget ?: return@LaunchedEffect
        val c=channel ?: return@LaunchedEffect
        val dev=chorus.device ?: return@LaunchedEffect
        val request=history.begin(id)
        try {
            // Ordinary/local targets never wait for an unrelated thread's missing parent.
            val dependencies=if(syncStatus==Status.Live) SearchAncestors.load(model,dev,listOf(c.id)) else emptyMap()
            val rows=SearchJump.load(model,dev.accountId,c.id,id,dependencies,
                local={view->chorus.searchWindow(c.id,id,view)},remote={
                    if(syncStatus!=Status.Live) emptyList() else {
                        val target=SearchVisibility.parseCard(Api.call("GET",dev.base,"/messages/$id",null,dev.session))
                        val page=Api.call("GET",dev.base,"/channels/${c.id}/messages?around=$id&limit=99",null,dev.session).getJSONArray("items")
                        (0 until page.length()).map {SearchVisibility.parseCard(page.getJSONObject(it))}.filter {it.id!=target.id} + target
                    }
                })
            if(history.owns(request)) {
                if(rows.messages.isNotEmpty()) history.loaded(request,rows)
                else {error="That message isn't available here.";jumpTo=null;history.latest()}
            }
        } catch(e:CancellationException) {throw e}
        catch(_:Exception) {if(history.owns(request)) {error="That message isn't available here.";jumpTo=null;history.latest()}}
    }
    val loadedHistory=history.window(model)
    val jumpVisibility=remember(model,loadedHistory) {SearchVisibility(model,chorus.device?.accountId.orEmpty(),ancestors=loadedHistory?.ancestors.orEmpty())}
    val shownNow = remember(model, viewingAs, loadedHistory) {
        val base=ChatOrganize.openable(model,viewingAs,chorus.device?.accountId.orEmpty())
        val byChannel=model.channels.associateBy {it.id}
        val guard:(String?)->Boolean={id -> base(id) ||
            (loadedHistory!=null && byChannel[id]?.kind=="thread" && loadedHistory.messages.any {it.channelId==id && jumpVisibility.message(it)})}
        guard
    }
    val locked = channel != null && !shownNow(channel.id)
    val shownMessages = if (locked) emptyList() else history.messages(model,model.chatMessages[channel?.id].orEmpty()).filter {
        (loadedHistory==null || jumpVisibility.message(it)) &&
        space != null && memberVisible(it, space.kind, model.current, viewingAs) &&
            accountVisible(it, space.kind, chorus.device?.accountId.orEmpty()) && (clearedAt == null || it.occurredAt > clearedAt)
    }
    // Notes (F5.19): All, #tags most used first, #from chats; core finds the tags
    var noteFilter by rememberSaveable(channel?.id) { mutableStateOf("") }
    val noteTags = remember(shownMessages, channel?.special) { if (channel?.special == Special.NOTES) Special.noteTags(shownMessages) else null }
    val messages = if (noteTags == null || noteFilter.isEmpty()) shownMessages
        else shownMessages.filterIndexed { i, m -> Special.noteMatches(m, noteTags.tags.getOrElse(i) { emptyList() }, noteFilter) }
    // someone from another account spoke here after the cards were fetched: fetch them again (once
    // per new set of speakers, merged so names already shown stay), else they read "Someone" until
    // the chat is reopened. A member the server keeps hidden just stays unnamed.
    val strangers = messages.flatMap { it.authors }.filter { model.member(it) == null }.distinct().sorted()
    LaunchedEffect(cardsFor, strangers) {
        val id = cardsFor ?: return@LaunchedEffect
        val dev = chorus.device ?: return@LaunchedEffect
        if (id != space?.id || strangers.all { it in foreignAuthors }) return@LaunchedEffect
        try { foreignAuthors = foreignAuthors + Spaces.authorCards(dev, id) }
        catch (e: CancellationException) { throw e }
        catch (_: Exception) { /* the next newcomer, refresh or reopen asks again */ }
    }
    // chat info tabs read every locally synced message the reader can see, not only the newest 100
    val library by produceState(messages, channel?.id, space?.kind, viewingAs, model.chatMessages[channel?.id],
        model.current, infoOpen, expanded, locked) {
        val c = channel; val s = space
        value = messages
        if (!locked && c != null && s != null && (infoOpen || expanded)) {
            value = chorus.stageWindow(c.id, 10_000, s.kind, model.current, viewingAs).messages
                .filter { clearedAt == null || it.occurredAt > clearedAt }
        }
    }
    val readMarks = model.readMarks[channel?.id].orEmpty()
    val readerId = viewingAs ?: channel?.id?.let { ReadTracking.readersFor(model, it, model.accountPrefs.readPerMember).firstOrNull() }
    val readerName = readerId?.let(model::member)?.shownName
    val openingRead = remember(channel?.id, readerId, conversationOpen, expanded, model.accountPrefs.readPerMember) {
        ChatPresentation.catchUp(messages, readMarks, if (model.accountPrefs.readPerMember) readerId.orEmpty() else "")
    }
    val catchUp = remember(openingRead, messages) { openingRead.copy(unreadIds = messages.filter { it.id in openingRead.unreadIds }.mapTo(linkedSetOf()) { it.id }) }
    val unreadCount = if (!model.isPerson && model.accountPrefs.readPerMember && readerName != null) catchUp.unreadIds.size else 0
    val firstUnread = catchUp.firstUnread.takeIf { unreadCount > 0 }
    val unreadMentions = remember(messages, catchUp, readerId, model.accountPrefs.readPerMember) {
        if (!model.accountPrefs.readPerMember || readerId.isNullOrEmpty()) emptyList() else messages.filter { it.id in catchUp.unreadIds && ChatPresentation.mentionsMember(it, readerId) }
    }

    LaunchedEffect(channel?.id, space?.id, messages.lastOrNull()?.id, readMarks,
        model.current, model.accountPrefs.readPerMember, chorus.device?.accountId, staging,
        model.namedFronts, model.speakerDefaults[channel?.id], conversationOpen, expanded, active, requestedSpace, requestedChannel) {
        val latest = messages.lastOrNull() ?: return@LaunchedEffect
        val chosen = channel ?: return@LaunchedEffect
        val home = space ?: return@LaunchedEffect
        if (!active || requestedSpace != null || requestedChannel != null || staging ||
            (!conversationOpen && !expanded) || chorus.device == null) return@LaunchedEffect
        try {
            for (reader in ReadTracking.readersFor(model, chosen.id, model.accountPrefs.readPerMember)) {
                if (!ReadTracking.needsMark(latest.occurredAt, latest.id, readMarks, reader)) continue
                chorus.create("read.mark", null, JSONObject().put("channel_id", chosen.id)
                    .put("message_id", latest.id).put("message_at", latest.occurredAt)
                    .put("reader_member_id", reader), scope = "space:${home.id}")
            }
        } catch (e: CancellationException) { throw e
        } catch (e: Exception) { error = e.message ?: "Could not mark this channel read." }
    }
    // who has seen what, for showing: an heir has read as far as their lineage has (what we mark read stays each one's own)
    val marksRead = remember(readMarks, model.lineage) { model.marksRead(channel?.id) }
    val unseenByMessage by produceState<Map<String, List<String>>>(emptyMap(), messages, marksRead,
        model.accountPrefs.readPerMember) {
        value = emptyMap()
        if (model.accountPrefs.readPerMember && marksRead.any { it.member.isNotEmpty() }) {
            value = withContext(Dispatchers.Default) { messages.associate { message ->
                message.id to ReadTracking.unseen(message.occurredAt, message.id, marksRead)
            } }
        }
    }
    // ticks on our messages (D-131): other accounts' reads only with our switch on and in a shared or direct chat
    val receipts by chorus.receipts.collectAsState()
    val receiptsOn = model.accountPrefs.shareReads && space != null && space.kind != "internal"
    LaunchedEffect(channel?.id, receiptsOn, syncStatus == Status.Live) {
        val id = channel?.id ?: return@LaunchedEffect
        if (receiptsOn && syncStatus == Status.Live) chorus.fetchReceipts(id)
    }
    val ticksByMessage by produceState<Map<String, String>>(emptyMap(), messages, marksRead, receipts, receiptsOn,
        model.accountPrefs.readPerMember, model.lineage) {
        val account = chorus.device?.accountId.orEmpty()
        val readers = if (model.accountPrefs.readPerMember) marksRead.filter { it.member.isNotEmpty() } else emptyList()
        val friends = if (receiptsOn) receipts[channel?.id].orEmpty() else emptyList()
        value = withContext(Dispatchers.Default) { Ticks.of(model.asRead(messages), account, readers, friends) }
    }
    var previousChannel by rememberSaveable { mutableStateOf(channel?.id) }
    LaunchedEffect(channel?.id, chorus.device?.accountId) {
        if (previousChannel == channel?.id) return@LaunchedEffect
        previousChannel = channel?.id
        editingMessageId = null
        selectedIds = emptyList()
        quoting = emptyList(); quotePart = null; quotePicking = null
        alsoSend = false
        carriedReply = null
        attachPage = ""; editingFile = null
        infoOpen = false
        staging = false
        capturing = false
        stageLimit = 100
        stageWindow = null
    }
    LaunchedEffect(channel?.id, space?.id, pendingPrivateReply) {
        val pending = pendingPrivateReply ?: return@LaunchedEffect
        val destination = channel ?: return@LaunchedEffect
        if (pending.channelId == destination.id || pending.spaceId == destination.spaceId && pending.spaceId == space?.id) {
            replyTo = pending.message.id
            carriedReply = pending.message
            selectedAuthor = pending.speakerId.orEmpty()
            pendingPrivateReply = null
        }
    }
    LaunchedEffect(staging, channel?.id, space?.kind, viewingAs, model, stageLimit, chorus.device?.accountId) {
        if (!staging || locked || channel == null || space == null) { stageWindow = null; return@LaunchedEffect }
        stageLoading = true
        try { stageWindow = StageRows(channel.id, chorus.device?.accountId.orEmpty(), space.kind,
            viewingAs, model.current, chorus.stageWindow(channel.id, stageLimit, space.kind, model.current, viewingAs)) }
        finally { stageLoading = false }
    }
    LaunchedEffect(capturing) { onStageCapture(capturing) }
    DisposableEffect(Unit) { onDispose { onStageCapture(false) } }
    BackHandler(active && staging) {
        if (capturing) capturing = false else staging = false
    }
    if (staging && channel != null && !locked) {
        val window = stageWindow?.takeIf { it.channelId == channel.id && it.accountId == chorus.device?.accountId &&
            it.spaceKind == space?.kind && it.viewingAs == viewingAs && it.front == model.current }?.window
        val stageMessages = window?.messages?.filter {
            space != null && memberVisible(it, space.kind, model.current, viewingAs) &&
                accountVisible(it, space.kind, chorus.device?.accountId.orEmpty()) && (clearedAt == null || it.occurredAt > clearedAt)
        } ?: messages
        ChatStage(chorus, channel, stageMessages, model, foreignAuthors, capturing,
            hasOlder = window?.hasOlder == true, loadingOlder = stageLoading,
            onLoadOlder = { stageLimit += 100 },
            onCapture = { capturing = it }, onClose = { capturing = false; staging = false }, initialSelected = stageSelection)
        return
    }

    val ownIds = model.knownMemberIds
    // other accounts' members in our DMs, from those DMs' author cards: the names and pictures of
    // whom a private chat is kept to (D-098), and the person at the other end of each DM
    var privateCards by remember { mutableStateOf<Map<String, ForeignAuthor>>(emptyMap()) }
    val needCards = model.spaces.filter { it.kind == "dm" }.map { it.id }.sorted()
    LaunchedEffect(needCards, chorus.device?.session, syncStatus == Status.Live) {
        val dev = chorus.device ?: return@LaunchedEffect
        if (syncStatus != Status.Live) return@LaunchedEffect
        for (id in needCards) {
            try { privateCards = privateCards + Spaces.authorCards(dev, id) }
            catch (e: CancellationException) { throw e }
            catch (_: Exception) { /* the partner's name stands in until the next refresh */ }
        }
    }
    val listRows = remember(model, viewingAs, chorus.device?.accountId, directory, foreignAuthors, privateCards, receipts) {
        chatListRows(model, viewingAs, chorus.device?.accountId.orEmpty(), directory, foreignAuthors, privateCards, receipts)
    }
    var arrangingPins by rememberSaveable { mutableStateOf(false) }
    // the chat folders screen (D-113): "" for its list, or "new", "new:<chat>" or a folder to edit
    var foldersAt by rememberSaveable { mutableStateOf<String?>(null) }
    var removing by remember { mutableStateOf<ChatListRow?>(null) }
    fun saveFolders(settings: garden.vayne.chorus.data.ChatFolders.Settings) {
        actions.launch {
            try { chorus.create("pref.set", null, garden.vayne.chorus.data.ChatFolders.payload(settings)) }
            catch (e: Exception) { error = e.message ?: "Could not save chat folders." }
        }
    }
    fun savePins(pins: List<String>) {
        actions.launch {
            try { chorus.create("pref.set", null, AccountPrefs.payload(ChatOrganize.PINS, ChatOrganize.pinsValue(pins, model.channels.map { it.id }.toSet()))) }
            catch (e: Exception) { error = e.message ?: "Could not save pinned chats." }
        }
    }
    val rowAction: (ChatListRow, String) -> Unit = { row, action ->
        when (action) {
            "pin" -> savePins(ChatOrganize.togglePin(model.accountPrefs.chatPins, row.channel.id))
            "arrange" -> arrangingPins = true
            "remove" -> removing = row
            // muted is "none"; unmuting goes back to the default for its kind of chat
            "mute" -> actions.launch {
                // Notes is quiet by default, so unmuting it is "mentions"
                val value = if (row.muted) model.accountPrefs.defaultNotify(row.space.kind, row.channel.special).takeIf { it != "none" } ?: "mentions" else "none"
                try { chorus.create("pref.set", null, AccountPrefs.payload("notify_channel:${row.channel.id}", value)) }
                catch (e: Exception) { error = e.message ?: "Could not save notifications for this chat." }
            }
            // archiving is when, so a newer message brings the chat back on every device (D-111)
            "archive" -> actions.launch {
                val value: Any = if (row.archived) org.json.JSONObject.NULL
                    else ChatOrganize.archiveAt(System.currentTimeMillis(), row.latest?.occurredAt)
                try { chorus.create("pref.set", null, AccountPrefs.payload(ChatOrganize.ARCHIVED + row.channel.id, value)) }
                catch (e: Exception) { error = e.message ?: "Could not archive this chat." }
            }
        }
    }
    // a space's entry acts on all its channels at once: one pins write, an archive per channel (D-111)
    val spaceRowsAction: (List<ChatListRow>, String) -> Unit = { rows, action ->
        val ids = rows.map { it.channel.id }
        when (action) {
            "pin" -> savePins(model.accountPrefs.chatPins + ids.filter { it !in model.accountPrefs.chatPins })
            "unpin" -> savePins(model.accountPrefs.chatPins - ids.toSet())
            "archive" -> actions.launch {
                try { for (row in rows) chorus.create("pref.set", null, AccountPrefs.payload(ChatOrganize.ARCHIVED + row.channel.id,
                    ChatOrganize.archiveAt(System.currentTimeMillis(), row.latest?.occurredAt))) }
                catch (e: Exception) { error = e.message ?: "Could not archive this space." }
            }
        }
    }
    val openChat: (ChatListRow) -> Unit = { row ->
        selectedSpace = row.space.id; selectedChannel = row.channel.id; conversationOpen = true
        carriedReply = null; pendingPrivateReply = null; moreOpen = false
    }
    // a snapshot plus copies of its files in the target scope, then the reader follows it there
    // several messages as one bundle (D-048), each still ours to see when it goes
    fun forwardBundle(items: List<ChatMessage>, row: ChatListRow, comment: String = "", showAuthors: Boolean = true) {
        val live = chorus.model.value
        val account = chorus.device?.accountId.orEmpty()
        fun stillHere(m: List<ChatMessage>) = m.all { ChatOrganize.actionMessage(chorus.model.value, it.id, viewingAs, account) == it } &&
            ChatOrganize.shown(chorus.model.value, viewingAs)(row.channel.id)
        if (items.isEmpty() || !stillHere(items)) { bundleForward = emptyList(); error = "These messages or that chat are no longer available."; return }
        val from = live.channels.firstOrNull { it.id == items.first().channelId } ?: return
        val speaker = replySpeakerId ?: run { error = "Choose who is speaking first."; return }
        if (busy) return
        busy = true; error = null
        actions.launch {
            try {
                val scope = "space:${row.space.id}"
                val ids = items.flatMap { it.attachments }.map { a ->
                    check(stillHere(items)) { "These messages or that chat are no longer available." }
                    chorus.newId().also { id -> chorus.create("attachment.create", id, ChatForward.attachmentCopy(a), scope = scope) }
                }
                check(stillHere(items)) { "These messages or that chat are no longer available." }
                chorus.create("message.forward", chorus.newId(), ChatForward.bundle(row.channel.id, speaker, items, ChatForward.sourceName(from, row.space.id), ids, comment, showAuthors), scope = scope)
                bundleForward = emptyList()
                openChat(row)
                history.sent(); jumpTo = null; followNext = true
            } catch (e: Exception) { error = e.message ?: "Could not forward the messages." }
            finally { busy = false }
        }
    }
    fun forward(message: ChatMessage, row: ChatListRow, comment: String = "", showAuthors: Boolean = true) {
        val live = chorus.model.value
        val current = ChatOrganize.actionMessage(live, message.id, viewingAs, chorus.device?.accountId.orEmpty())
        if (current != message || !ChatOrganize.shown(live, viewingAs)(row.channel.id)) {
            forwarding = null; error = "This message or chat is no longer available."
            return
        }
        val from = live.channels.firstOrNull { it.id == message.channelId } ?: return
        val speaker = replySpeakerId ?: run { error = "Choose who is speaking first."; return }
        if (busy) return
        busy = true; error = null
        actions.launch {
            try {
                val scope = "space:${row.space.id}"
                fun checkAccess() {
                    val latest = chorus.model.value
                    check(ChatOrganize.actionMessage(latest, message.id, viewingAs, chorus.device?.accountId.orEmpty()) == message &&
                        ChatOrganize.shown(latest, viewingAs)(row.channel.id)) { "This message or chat is no longer available." }
                }
                checkAccess()
                val ids = message.attachments.map { a ->
                    checkAccess()
                    chorus.newId().also { id -> chorus.create("attachment.create", id, ChatForward.attachmentCopy(a), scope = scope) }
                }
                checkAccess()
                chorus.create("message.forward", chorus.newId(), ChatForward.payload(row.channel.id, speaker, message, ChatForward.sourceName(from, row.space.id), ids, comment, showAuthors), scope = scope)
                forwarding = null
                openChat(row)
                history.sent(); jumpTo = null; followNext = true
            } catch (e: Exception) { error = e.message ?: "Could not forward the message." }
            finally { busy = false }
        }
    }
    fun delete(message: ChatMessage, restore: Boolean = false) {
        val home = space ?: return
        actions.launch {
            try {
                chorus.create(if (restore) "message.restore" else "message.delete", message.id, JSONObject(), scope = "space:${home.id}")
                undoDelete = if (restore) null else message
            } catch (e: Exception) { error = e.message ?: if (restore) "Could not restore the message." else "Could not delete the message." }
        }
    }
    LaunchedEffect(undoDelete) { if (undoDelete != null) { delay(8_000); undoDelete = null } }
    // pins carry who pinned (the acting speaker), like web
    fun pin(message: ChatMessage) {
        val home = space ?: return
        actions.launch {
            try {
                chorus.create(if (message.pinned) "message.unpin" else "message.pin", message.id, JSONObject(),
                    scope = "space:${home.id}", memberId = replySpeakerId)
            } catch (e: Exception) { error = e.message ?: "Could not change the pin." }
        }
    }
    // a channel's notifications are an account pref the server reads (NOTIFICATIONS §7)
    fun setNotify(level: String) {
        val id = channel?.id ?: return
        actions.launch {
            try { chorus.create("pref.set", null, AccountPrefs.payload("notify_channel:$id", level)) }
            catch (e: Exception) { error = e.message ?: "Could not save notifications for this chat." }
        }
    }
    // one thread per parent, whose id is the parent's, so every device opens the same one
    fun openThread(message: ChatMessage) {
        val home = space ?: return
        val existing = model.channels.find { it.kind == "thread" && it.spaceId == home.id && it.parentMessageId == message.id }
        if (existing != null) { selectedChannel = existing.id; conversationOpen = true; return }
        if (busy) return
        busy = true; error = null
        actions.launch {
            try {
                chorus.create("channel.create", message.id, JSONObject().put("space_id", home.id).put("kind", "thread")
                    .put("name", "Thread").put("parent_message_id", message.id), scope = "space:${home.id}")
                selectedChannel = message.id; conversationOpen = true
            } catch (e: Exception) { error = e.message ?: "Could not start a thread." }
            finally { busy = false }
        }
    }
    // F5.18: a member's DM (or a group of them), as [speaker]; the same conversation each time
    fun startMemberDm(speaker: Member, recipients: List<Member>) {
        if (busy || recipients.isEmpty()) return
        busy = true; error = null
        directRequest = actions.launch {
            try {
                val latest = chorus.model.value
                val home = latest.spaces.firstOrNull { it.kind == "internal" }
                    ?: throw IllegalStateException("Your internal space is not available yet.")
                val participants = garden.vayne.chorus.data.MemberDms.selected(latest.active,
                    (listOf(speaker) + recipients).map { it.id }.distinct(), chorus.device?.accountId.orEmpty())
                val existing = garden.vayne.chorus.data.MemberDms.existing(latest.channels, home.id, participants.map { it.id })
                val requestKey = listOf(home.id) + participants.map { it.id }.sorted()
                // A timeout/cancel may follow a durable write before its model refresh.
                // Retry that entity ID so a slow projection cannot create another DM.
                if (existing == null && pendingDmParticipants != requestKey) {
                    pendingDmParticipants = requestKey; pendingDmId = chorus.newId()
                }
                val target = existing?.id ?: pendingDmId.also { id ->
                    chorus.create("channel.create", id, garden.vayne.chorus.data.MemberDms.payload(home.id, participants), scope = "space:${home.id}")
                }
                withTimeout(15_000) { chorus.model.first { next -> next.channels.any { it.id == target && it.spaceId == home.id } } }
                // Seed the destination draft before opening; the source draft stays untouched.
                drafts.getOrPut(target) { ChatDraft() }.author.value = speaker.id
                selectedSpace = home.id; selectedChannel = target; viewingAs = speaker.id
                conversationOpen = true; infoOpen = false; newChat = null
            } catch (_: TimeoutCancellationException) { error = "The conversation is not available yet. Try again after syncing."
            } catch (e: CancellationException) { throw e
            } catch (e: Exception) { error = e.message ?: "Could not start the message." }
            finally { busy = false }
        }
    }
    // a DM with another account, as [speaker]; [keepPrivate]: a private chat in it (D-098)
    fun startAccountDm(speaker: Member, account: SpaceAccount, keepPrivate: Boolean) {
        val dev = chorus.device
        if (busy || dev == null) return
        busy = true; error = null
        directRequest = actions.launch {
            try {
                garden.vayne.chorus.data.MemberDms.selected(chorus.model.value.active, listOf(speaker.id), dev.accountId)
                val targetSpace = Spaces.openDm(dev, account.id)
                val synced = withTimeout(15_000) { chorus.model.first { next ->
                    next.spaces.any { it.id == targetSpace } && next.channels.any { it.spaceId == targetSpace && it.kind != "thread" }
                } }
                val targetChannel = if (keepPrivate && !model.isPerson) {
                    val own = synced.members.mapTo(HashSet()) { it.id }
                    ChatManage.existingPrivate(synced.channels, targetSpace, speaker.id, own) ?: chorus.newId().let { id ->
                        chorus.create("channel.create", id, ChatManage.privatePayload(targetSpace, speaker), scope = "space:$targetSpace")
                        withTimeout(15_000) { chorus.model.first { next -> next.channels.any { it.id == id } } }.channels.first { it.id == id }
                    }
                } else synced.channels.first { it.spaceId == targetSpace && it.kind != "thread" && it.memberIds.isEmpty() }
                garden.vayne.chorus.data.MemberDms.selected(chorus.model.value.active, listOf(speaker.id), dev.accountId)
                drafts.getOrPut(targetChannel.id) { ChatDraft() }.author.value = speaker.id
                selectedSpace = targetSpace; selectedChannel = targetChannel.id
                viewingAs = null; conversationOpen = true; infoOpen = false; newChat = null; refresh++
            } catch (_: TimeoutCancellationException) { error = "The conversation is not available yet. Try again after syncing."
            } catch (e: CancellationException) { throw e
            } catch (_: Exception) { error = "Could not start the message. Try again when connected." }
            finally { busy = false }
        }
    }
    fun createSharedSpace(name: String, accounts: List<String>) {
        val dev = chorus.device ?: return
        if (busy || name.isBlank() || accounts.isEmpty()) return
        busy = true; error = null
        actions.launch {
            try {
                val created = Spaces.createShared(dev, name, accounts)
                // a new space starts as F5.11 draws it: no inviting, history from when people join (D-133)
                try { chorus.create("space.set_permission", created, SpacePerms.newSpacePayload(), "space:$created") }
                catch (e: CancellationException) { throw e } catch (_: Exception) { /* the space exists; its permissions stay as they were */ }
                selectedSpace = created
                selectedChannel = ""; conversationOpen = true; newChat = null; refresh++
            } catch (e: CancellationException) { throw e
            } catch (_: Exception) { error = "Could not create the space. Try again when connected." }
            finally { busy = false }
        }
    }
    val readingPositions = rememberSaveable(saver = ChatReadPositionsSaver) {
        androidx.compose.runtime.mutableStateMapOf<String, ChatReadingPosition>()
    }
    val idleReading = remember { ChatReadingPosition(androidx.compose.foundation.lazy.LazyListState(), null) }
    val reading = if (!conversationOpen && !infoOpen && !expanded) idleReading else readingPositions.getOrPut("${channel?.id}:$readerId") {
        val initial = messages.asReversed().indexOfFirst { it.id == firstUnread }.coerceAtLeast(0)
        ChatReadingPosition(androidx.compose.foundation.lazy.LazyListState(initial, 0), messages.lastOrNull()?.id)
    }
    val typing by chorus.typing.collectAsState()
    val listPreviews = listRows.mapNotNull { row ->
        ChatPresentation.activityPreview(drafts[row.channel.id]?.text?.value,
            if (syncStatus == Status.Live) garden.vayne.chorus.data.TypingText.label(model, typing[row.channel.id].orEmpty()) else null)
            ?.let { row.channel.id to it }
    }.toMap()
    val typingLabel = if (syncStatus == Status.Live && channel?.let { shownNow(it.id) } == true) garden.vayne.chorus.data.TypingText.label(model, typing[channel?.id].orEmpty()) else null
    val chatRoute = if (expanded) "wide/${channel?.id}" else if (infoOpen) "info/${channel?.id}" else if (conversationOpen) "conversation/${channel?.id}" else "list"
    val snapshots = remember { mutableMapOf<String, ChatPaneSnapshot>() }
    val latestRoute by androidx.compose.runtime.rememberUpdatedState(chatRoute)
    snapshots[chatRoute] = ChatPaneSnapshot(channel, space, messages, library, threadParent, threadParentChannel, reading)
    val depth = if (expanded) 1 else (if (conversationOpen) 1 else 0) + (if (channel?.kind == "thread") 1 else 0) + (if (infoOpen) 1 else 0)
    ChorusScene(chatRoute, depth) { shown ->
    DisposableEffect(shown) { onDispose { if (shown != latestRoute) snapshots.remove(shown) } }
    val pane = shown.substringBefore('/')
    val currentPane = active && shown == chatRoute
    val snapshot = snapshots.getValue(shown)
    // The exiting pane keeps its channel, messages and scroll state until its animation ends.
    val channel = snapshot.channel
    val space = snapshot.space
    val messages = snapshot.messages
    val library = snapshot.library
    val threadParent = snapshot.parent
    val threadParentChannel = snapshot.parentChannel
    val paneComposer = drafts[channel?.id] ?: composer
    // what this space lets us do here (D-133): core's rule over the space's and channel's overrides. The server is
    // the authority (a refused send lands in the error line); these only hide controls it would refuse.
    val panePerms = remember(model, directory, channel?.id, space?.id, threadParentChannel?.id) {
        SpacePerms.here(model.channelPermissionState, model.spaceRoles, space, space?.id?.let { directory[it] }, channel, threadParentChannel,
            chorus.device?.accountId.orEmpty())
    }
    val gates = SpacePerms.gates(panePerms)
    val shownAuthors = remember(foreignAuthors, messages, directory, cardsFor, model.members) {
        // authors a space withholds (`member_names` off) fall back to their account's name and picture, once the cards are in
        if (space == null || space.kind == "internal" || cardsFor != space.id) foreignAuthors
        else SpaceFronts.standIns(messages, { id, m -> model.member(id) != null || id in foreignAuthors || id in m.authorCards },
            directory[space.id]?.accounts.orEmpty(), chorus.device?.accountId.orEmpty()) + foreignAuthors
    }
    var draft by paneComposer.text
    var selectedAuthor by paneComposer.author
    var cw by paneComposer.cw
    var audience by paneComposer.audience
    // an aside kept in the draft after the space stopped allowing them goes to everyone
    LaunchedEffect(gates.aside, panePerms == null) { if (!gates.aside && audience == "system_only") audience = "all" }
    var visibleTo by paneComposer.visibleTo
    var replyTo by paneComposer.replyTo
    var pollOn by paneComposer.poll
    var pollMultiple by paneComposer.multiple
    val pollOptions = paneComposer.options
    val attachments = paneComposer.files
    // a private chat in a DM (D-098): whose it is on each side; someone else's, not here now, is locked
    val paneSides = channel?.let { ChatManage.inheritedSides(it, model, ownIds) }
    val paneLocked = channel != null && !shownNow(channel.id)
    val defaultAuthorId = ChatManage.keptSpeaker(paneSides?.mine, channel?.id?.let { ChatSpeaker.pick(model, it) }, here)
    val replySpeakerId = ChatManage.keptSpeaker(paneSides?.mine, selectedAuthor.takeIf { id -> model.active.any { it.id == id } } ?: defaultAuthorId, here)
    // Handover (D-132, F5.15): its composer chips, checklist draft and what core says of delivery and acks
    val handoverMode = channel?.special == Special.HANDOVER
    var handoverNext by rememberSaveable(channel?.id) { mutableStateOf(false) }
    var checklist by rememberSaveable(channel?.id) { mutableStateOf(emptyList<String>()) }
    var checklistOpen by rememberSaveable(channel?.id) { mutableStateOf(false) }
    val handover = rememberHandoverView(chorus, model, channel?.id?.takeIf { handoverMode }, replySpeakerId)
    val checklistReady = handoverMode && checklist.any { it.isNotBlank() }
    val paneEditable = channel != null && channel.kind != "thread" && !paneLocked && when (space?.kind) {
        "internal" -> !model.isPerson || channel.special != null
        "dm" -> channel.kind == "member_dm" && paneSides?.mine?.isNotEmpty() == true
        else -> ChatManage.canEditSpace(space?.kind, ChatManage.roleIn(model.spaceRoles, space?.id.orEmpty(), space?.id?.let { directory[it] }, chorus.device?.accountId.orEmpty()))
    }
    fun nameOf(id: String) = model.member(id)?.shownName ?: shownAuthors[id]?.name ?: privateCards[id]?.name ?: model.memberName(id)
    // which bubbles sit on our side (D-103): the room's speakers and whoever speaks now, and everyone
    // inside any of them that is a subsystem (D-102: the only place they count as fronting with it)
    val alignedIds = remember(model, channel?.id, replySpeakerId, paneSides) {
        val writable = ChatCompose.members(model, chorus.device?.accountId.orEmpty()).map { it.id }
            .filter { paneSides?.mine.isNullOrEmpty() || it in paneSides!!.mine }.toSet()
        ChatPresentation.aligned(model, channel?.id?.let { ChatSpeaker.speakers(model, it, writable) }.orEmpty() + listOfNotNull(replySpeakerId))
    }
    // D-142: who may react here as well as the speaker, held down (a private chat: only its own members)
    val reactors = remember(model, paneSides) {
        ChatCompose.members(model, chorus.device?.accountId.orEmpty()).filter { paneSides?.mine.isNullOrEmpty() || it.id in paneSides!!.mine }
    }
    // a DM with someone you follow: who's fronting there, as far as they share it (FriendFronts)
    val dmPartner = space?.takeIf { it.kind == "dm" }?.let { s -> directory[s.id]?.accounts?.firstOrNull { it.id != chorus.device?.accountId } }
    fun infoTitle(c: garden.vayne.chorus.data.ChatChannel, s: ChatSpace): String = when {
        paneLocked -> "Private chat"
        c.kind == "thread" -> "Thread"
        paneSides?.theirs?.isNotEmpty() == true -> paneSides!!.theirs.joinToString(" & ", transform = ::nameOf)
        s.kind == "dm" -> dmPartner?.shownName ?: "Direct message"
        s.kind == "shared" && model.channels.count { it.spaceId == s.id && it.kind != "thread" } <= 1 -> s.name
        else -> c.name
    }
    fun infoSubtitle(c: garden.vayne.chorus.data.ChatChannel, s: ChatSpace): String? = when {
        paneLocked -> "Opens while its member is here"
        paneSides != null -> if (paneSides.mine.isNotEmpty()) "Private · ${paneSides.mine.joinToString(" & ", transform = ::nameOf)}"
            else "Private chat · ${dmPartner?.shownName ?: "Direct message"}"
        else -> null
    }
    // "notes between fronts · 4 members": what Handover and Notes are, where a space's name would go (F5.15, F5.19)
    val specialLine = channel?.special?.let { s -> listOfNotNull(Special.subtitle(s, model.isPerson),
        "${model.active.size} ${if (model.active.size == 1) "member" else "members"}".takeIf { s == Special.HANDOVER }).joinToString(" · ") }
    val friendViews by garden.vayne.chorus.data.FriendFronts.views.collectAsState()
    LaunchedEffect(dmPartner?.id, chorus.device?.accountId) {
        val other = dmPartner ?: return@LaunchedEffect
        while (true) {
            chorus.device?.let { garden.vayne.chorus.data.FriendFronts.refresh(it, other.id) }
            delay(60_000)
        }
    }
    val partnerFront = dmPartner?.let { other -> chorus.device?.let { friendViews[garden.vayne.chorus.data.FriendFronts.key(it.accountId, other.id)] } }
        ?.let { garden.vayne.chorus.data.FriendFronts.line(it.frontNames) }
    if (searchHere && channel != null) {
        androidx.activity.compose.BackHandler { searchHere = false }
        ContentSearch(chorus, model, syncStatus == garden.vayne.chorus.data.Status.Live,
            onClose = {searchHere=false}, onOpenMessage = {jumpTo=it.id; searchHere=false},
            onOpenPost = {}, channelId = channel.id)
        return@ChorusScene
    }
    Row(Modifier.fillMaxSize().background(p.bg).imePadding()) {
        if (arrangingPins) ArrangePins(listRows.filter { it.pinned }, if (expanded) Modifier.width(wide.listDp.dp) else Modifier.weight(1f),
            { arrangingPins = false }) { savePins(it); arrangingPins = false }
        else if (foldersAt != null) ChatFoldersScreen(model, listRows, { saveFolders(it) },
            onReadPerMember = { on ->
                actions.launch {
                    try { chorus.create("pref.set", null, AccountPrefs.payload("chat.read_per_member", on)) }
                    catch (e: Exception) { error = e.message ?: "Could not save that setting." }
                }
            }, newId = { chorus.newId() }, onClose = { foldersAt = null },
            modifier = if (expanded) Modifier.width(wide.listDp.dp) else Modifier.weight(1f), startWith = foldersAt?.ifEmpty { null })
        else if (newChat != null && (expanded || pane == "list")) {
            val pageModifier = if (expanded) Modifier.width(wide.listDp.dp) else Modifier.weight(1f)
            if (newChat?.endsWith("shared") == true) NewSharedSpacePage(model, connections, syncStatus == Status.Live, busy, error,
                onBack = { error = null; newChat = if (newChat == "message/shared") "message" else null },
                onFriends = { newChat = null; onFriends() }, onCreate = ::createSharedSpace, modifier = pageModifier)
            else NewMessagePage(chorus, model, connections, syncStatus == Status.Live, busy, error,
                onBack = { directRequest?.cancel(); error = null; newChat = null },
                onInternalGroup = { editChannel = false; channelEditor = true },
                onSharedSpace = { error = null; newChat = "message/shared" }, onFriends = { newChat = null; onFriends() },
                onMembers = ::startMemberDm, onAccount = ::startAccountDm, modifier = pageModifier)
        }
        else if (expanded || pane == "list") ChatListPane(model, listRows, if (expanded) channel?.id else null, readerName,
            openChat, { error = null; newChat = "message" },
            { switchOpen = true }, onSearch, if (expanded) Modifier.width(wide.listDp.dp) else Modifier.weight(1f), readerId = readerId,
            onNewChannel = { editChannel = false; channelEditor = true }, onRowAction = rowAction, previews = listPreviews,
            onEditFolders = { foldersAt = it ?: "" }, onFolders = { saveFolders(it) }, opened = channel?.id, onSpaceAction = spaceRowsAction,
            onNewShared = { error = null; newChat = "shared" })
        if (expanded) VerticalDivider(Modifier.fillMaxHeight(), color = p.line)
        if (pane == "info" && !expanded && channel != null && space != null && !paneLocked) {
            ChatInfoPane(chorus, channel, space, model, messages, library, directory[space.id], { infoOpen = false; searchHere = true },
                { infoOpen = false }, model.accountPrefs.channelNotify(channel.id, space.kind, channel.special), ::setNotify,
                onShowMessage = { infoOpen = false; jumpTo = it }, modifier = Modifier.weight(1f), title = infoTitle(channel, space),
                subtitle = infoSubtitle(channel, space), connections = connections, foreign = shownAuthors + privateCards,
                speakerId = replySpeakerId, onSpaceChanged = { refresh++ }, onOpenChannel = { id -> selectedChannel = id; infoOpen = false; conversationOpen = true },
                onLeft = { selectedSpace = ""; selectedChannel = ""; infoOpen = false; conversationOpen = false; refresh++ },
                onFolders = { saveFolders(it) }, onNewFolder = { infoOpen = false; conversationOpen = false; foldersAt = it })
        } else if (expanded || pane == "conversation") Column(Modifier.weight(1f).fillMaxHeight()) {
        Row(Modifier.fillMaxWidth().background(p.surface), verticalAlignment = Alignment.CenterVertically) {
            val inThread = channel?.kind == "thread"
            if (inThread && threadParentChannel != null) ChatIconButton(R.drawable.ic_back, "Back to ${threadParentChannel.name}") {
                selectedChannel = threadParentChannel.id
            } else if (!expanded) ChatIconButton(R.drawable.ic_back, "Back to chats") { conversationOpen = false }
            // an account DM's channel is just "dm": it is shown as the account at the other end
            val dmName = (if (paneLocked) "Private chat" else paneSides?.theirs?.takeIf { it.isNotEmpty() }?.joinToString(" & ", transform = ::nameOf)
                ?: dmPartner?.shownName)?.takeIf { !inThread }
            // the same disc as the chat's row in the list: a DM shows who it is with
            val listed = listRows.find { it.channel.id == channel?.id }?.takeIf { !inThread }
            if (listed != null) ChatRowDisc(listed, 36.dp, listed.peer(model, readerId))
            else channel?.let { ChannelDisc(if (dmName != null) it.copy(name = dmName) else it,
                member = threadParent?.let { model.authorIds(it).firstOrNull() }?.let(model::member).takeIf { inThread }, size = 36.dp) }
            // tapping the title opens the chat's info (F5.2)
            Column(Modifier.weight(1f).then(if (channel != null && !expanded && !paneLocked) Modifier.clickable(onClickLabel = "Chat info") { infoOpen = true }
                else Modifier).padding(horizontal = 8.dp, vertical = 10.dp)) {
                Text(if (inThread) "Thread" else dmName ?: channel?.let { c -> if (c.isMemberDm || space?.kind == "dm" || c.special != null) c.name else "# ${c.name}" } ?: "Chat", color = p.ink, fontWeight = FontWeight.SemiBold, fontSize = 16.sp, lineHeight = 22.sp,
                    maxLines = 1, overflow = TextOverflow.Ellipsis)
                Text(typingLabel ?: if (paneLocked) "Opens while its member is here"
                    else if (paneSides != null && !inThread) (if (paneSides.mine.isNotEmpty()) "Private · ${paneSides.mine.joinToString(" & ", transform = ::nameOf)}"
                        else "Private chat · ${dmPartner?.shownName ?: "Direct message"}")
                    else if (inThread && syncStatus == Status.Live) "in ${threadParentChannel?.name ?: "a channel"} · ${ChatThreads.repliesLabel(messages.size)}"
                    else ChatPresentation.subtitle(syncStatus != Status.Live, readerName, unreadCount,
                    partnerFront ?: specialLine ?: space?.let { spaceLabel(it, directory[it.id], chorus.device?.accountId.orEmpty()) }.orEmpty()),
                    color = if (typingLabel != null || syncStatus != Status.Live) p.accent else p.ink3, fontSize = 12.sp, lineHeight = 16.sp, maxLines = 2)
            }
            ChatIconButton(R.drawable.ic_search, "Search this chat", { searchHere = true })
            ChatIconButton(R.drawable.ic_more, "Conversation options") { headerMenu = true }
            MenuDrawer(headerMenu, { headerMenu = false }, channel?.name ?: "Chats",
                specialLine ?: space?.let { spaceLabel(it, directory[it.id], chorus.device?.accountId.orEmpty()) }) {
                if (channel != null && !expanded) MenuRow("Chat info", R.drawable.ic_chat) { headerMenu = false; infoOpen = true }
                if (paneEditable) MenuRow(if (channel?.kind == "member_dm") "Edit chat" else "Edit channel", R.drawable.ic_edit) {
                    headerMenu = false; editChannel = true; channelEditor = true
                }
                if (channel != null) MenuRow("Notifications", R.drawable.ic_bell,
                    subtitle = notifyLabel(model.accountPrefs.channelNotify(channel.id, space?.kind.orEmpty(), channel.special))) { headerMenu = false; notifyOpen = true }
                if (channel != null) MenuRow("Stage…", R.drawable.ic_camera) {
                    headerMenu = false; stageSelection = emptyList(); staging = true
                }
                if (space?.kind == "internal" && !model.isPerson) {
                    MenuRow("Read as…", R.drawable.ic_eye) { headerMenu = false; readerOpen = true }
                }
                val canLeave = space != null && space.kind != "internal" && directory[space.id]?.let {
                    space.kind != "shared" || it.ownerAccountId != chorus.device?.accountId } == true
                if (canLeave) {
                    MenuDivider()
                    MenuRow("Leave space", R.drawable.ic_back, danger = true) { headerMenu = false; spaceAction = "leave" }
                }
            }
        }
        // F5.2: the pinned banner; tapping shows the pin and steps to the next one
        val pins = if (paneLocked) emptyList() else model.pinnedMessages[channel?.id].orEmpty().filter {
            space != null && memberVisible(it, space.kind, model.current, viewingAs) &&
                accountVisible(it, space.kind, chorus.device?.accountId.orEmpty())
        }
        var pinStep by remember(channel?.id) { mutableStateOf(0) }
        if (pins.isNotEmpty()) {
            val shown = pins[pins.size - 1 - pinStep % pins.size]
            Row(Modifier.fillMaxWidth().background(p.surface).clickable(onClickLabel = "Show pinned message") {
                jumpTo = shown.id; pinStep = (pinStep + 1) % pins.size
            }.heightIn(min = 48.dp).padding(horizontal = 16.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.width(2.dp).height(32.dp).background(p.accent))
                Column(Modifier.weight(1f).padding(horizontal = 10.dp)) {
                    Text(if (pins.size > 1) "Pinned message ${pinStep % pins.size + 1} of ${pins.size}" else "Pinned message",
                        color = p.accent, fontSize = 12.sp, lineHeight = 16.sp)
                    Text(spoilerPreview(ChatPresentation.preview(shown)), color = p.ink2, fontSize = 13.sp, lineHeight = 18.sp, maxLines = 1)
                }
                ChatIcon(R.drawable.ic_pin, tint = p.ink3)
            }
            HorizontalDivider(color = p.line)
        }
        if (error != null) Text(error.orEmpty(), color = p.danger, fontSize = 13.sp, lineHeight = 18.sp, modifier = Modifier.padding(16.dp))
        if (space == null) EmptyState(R.drawable.ic_chat, "No chats yet", action = "New message", onAction = { error = null; conversationOpen = false; newChat = "message" })
        else {
        if (channel == null) {
            Text("No channels in this space yet.", color = p.ink2, modifier = Modifier.padding(24.dp))
        } else if (paneLocked) {
            Column(Modifier.fillMaxSize().padding(32.dp), horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterVertically)) {
                Box(Modifier.size(64.dp).background(p.surface2, CircleShape), contentAlignment = Alignment.Center) { ChatIcon(R.drawable.ic_lock, tint = p.ink2) }
                Text("This chat is private", color = p.ink, fontWeight = FontWeight.SemiBold, fontSize = 16.sp)
            }
        } else {
        if (!model.isPerson && readerName != null && model.accountPrefs.readPerMember) Row(Modifier.fillMaxWidth().background(p.accentSoft).padding(start = 12.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            readerId?.let(model::member)?.let { ChatAvatar(it, 24.dp) }
            Text("Reading as $readerName" + (catchUp.mark?.let { " · last read ${ChatPresentation.dateLabel(it.at).lowercase()}" }
                ?: ""), color = p.ink2, fontSize = 12.sp, lineHeight = 16.sp, modifier = Modifier.weight(1f))
            TextButton(onClick = { readerOpen = true }) { Text("Change", fontSize = 12.sp, lineHeight = 16.sp) }
        }
        if (pendingPrivateReply != null) Text("Opening private chat · Cancel", color = p.accent,
            modifier = Modifier.clickable { pendingPrivateReply = null }.heightIn(min = 48.dp).wrapContentSize(Alignment.CenterStart).padding(horizontal = 16.dp))
        // A reversed list keeps its place on the message that was newest, so a new one would land
        // just out of view: follow it while the reader is at (or near) the bottom, and after sending.
        val listState = snapshot.reading.list
        val newest = messages.lastOrNull()?.id
        // replies to a message in another chat (Reply in…) show it, if we may see that chat
        // front-change lines between our own chat's messages (web parity, SPEC §5)
        val frontRevision by chorus.frontHistoryRevision.collectAsState()
        val timelineFront = ChatSpeaker.frontOf(model, channel.id)
        val timelineHistory by androidx.compose.runtime.key(chorus.device?.accountId, channel.id, timelineFront, space.kind, viewingAs) { produceState<garden.vayne.chorus.data.NamedHistory?>(null, frontRevision) {
            if (space.kind == "internal" && timelineFront != null && !model.isPerson) {
                try { value = chorus.frontHistory(timelineFront) }
                catch (e: kotlinx.coroutines.CancellationException) { throw e }
                catch (_: Exception) {}
            }
        } }
        val timelineIntervals = remember(model, timelineHistory, timelineFront) { if (model.namedFronts == null) model.frontIntervals else
            timelineHistory?.takeIf { it.frontId == timelineFront }?.intervals.orEmpty().map {
                garden.vayne.chorus.data.FrontInterval(it.id, it.presence.subjectType, it.presence.subjectId,
                    it.presence.layerId, it.presence.isPrimary, it.startAt, it.endAt)
            } }
        val switchLines = remember(model, timelineIntervals, messages.firstOrNull()?.occurredAt, space.kind) { if (space.kind != "internal" || model.isPerson || messages.isEmpty()) emptyList() else
            ChatPresentation.frontEvents(timelineIntervals, messages.first().occurredAt, System.currentTimeMillis(),
                { type, id, at -> model.subjectName(type, id, at) },
                { level -> ChatPresentation.layer(model, Entry("member", "", level, false)) }) }
        // "<name> acknowledged the handover" and "Since <name> last fronted", between messages and not messages (D-003)
        val frontLines = remember(switchLines, handover, messages.lastOrNull()?.occurredAt, replySpeakerId) { if (!handoverMode || handover == null) switchLines else
            (switchLines + Handover.ackLines(handover, model.handoverMessages, ::nameOf) +
                listOfNotNull(Handover.sinceLine(handover.lastFronted, replySpeakerId?.let(::nameOf), messages.lastOrNull()?.occurredAt))).sortedBy { it.at } }
        val everywhere = remember(model, viewingAs) {
            model.chatMessages.filterKeys { shownNow(it) }.values.flatten().associateBy { it.id }
        }
        LaunchedEffect(newest, readerId, currentPane, history.target, followNext) {
            if (!currentPane) return@LaunchedEffect
            if (newest != null && ((newest != snapshot.reading.newest && listState.firstVisibleItemIndex <= 2) || followNext))
                listState.animateScrollToItem(0)
            snapshot.reading.newest = newest
            followNext = false
        }
        // where each reply jump here started, newest last (D-112): the down arrow first goes back
        // one jump at a time, then to the latest message; reaching the latest forgets the trail
        var jumpBack by remember(channel.id) { mutableStateOf(listOf<String>()) }
        // an older window from search (history.target) isn't the latest, even at its newest message
        val atLatest = listState.firstVisibleItemIndex == 0 && history.target == null
        LaunchedEffect(atLatest) { if (atLatest) jumpBack = emptyList() }
        // after the opening position, so coming back from chat info lands on the chosen message
        LaunchedEffect(jumpTo, messages, currentPane) {
            if (!currentPane) return@LaunchedEffect
            val id = jumpTo ?: return@LaunchedEffect
            val at = messages.asReversed().indexOfFirst { it.id == id }
            // a third of the way up, not against the composer
            if (at < 0) return@LaunchedEffect // The guarded containing window is still loading.
            listState.animateScrollToItem(at, -listState.layoutInfo.viewportSize.height / 3)
            flashId = id
            jumpTo = null
        }
        LaunchedEffect(flashId) { if (flashId != null) { delay(1600); flashId = null } }
        // a reply's, quote's or forward's original (owner, 2026-11-02): scroll to it here, or open its chat at it
        fun showMessage(id: String, from: String? = null) {
            when (val where = garden.vayne.chorus.data.ChatJump.channelOf(id, messages, everywhere)) {
                null -> android.widget.Toast.makeText(ctx, "That message isn't available here.", android.widget.Toast.LENGTH_SHORT).show()
                channel.id -> { jumpBack = garden.vayne.chorus.data.ChatJump.push(jumpBack, from, id); jumpTo = id }
                else -> model.channels.find { it.id == where }?.let { c ->
                    selectedSpace = c.spaceId; selectedChannel = c.id; jumpTo = id
                }
            }
        }
        val listMotion = rememberChorusMotion()
        // without `history` the server sends nothing from before we joined: mark where what we hold starts (D-133).
        // The chat never pages back to the server, so there is no older page to hold back.
        val atHistoryStart = remember(panePerms, messages, model.searchMessages) {
            SpacePerms.historyStarts(panePerms, channel.id, messages, model.searchMessages)
        }
        val historyStart = atHistoryStart && channel.kind != "thread" && !paneLocked
        // Appearance › Density (F10.2): Compact draws messages closer together
        val compact = garden.vayne.chorus.designsystem.LocalChorusAppearance.current.compact
        if (noteTags != null && (noteTags.chips.isNotEmpty() || shownMessages.any { it.forwardOf != null }))
            NoteChips(noteTags.chips, shownMessages.any { it.forwardOf != null }, noteFilter) { noteFilter = it }
        Box(Modifier.weight(1f).fillMaxWidth()) {
        LazyColumn(Modifier.fillMaxSize(), state = listState, reverseLayout = true,
            contentPadding = PaddingValues(horizontal = 12.dp), verticalArrangement = Arrangement.spacedBy(if (compact) 2.dp else 4.dp)) {
            itemsIndexed(messages.asReversed(), key = { _, message -> message.id }) { index, message ->
                val older = messages.getOrNull(messages.lastIndex - index - 1)
                val newer = messages.getOrNull(messages.lastIndex - index + 1)
                // who came to the front since the message before (our own chats; after the newest, until now)
                val timelinePlan = ChatPresentation.timelinePlan(older?.occurredAt, message.occurredAt, newer == null, frontLines)
                val groupStart = !ChatPresentation.grouped(older, message, lineage = model.lineage) || message.id == firstUnread
                val groupEnd = !ChatPresentation.grouped(message, newer, lineage = model.lineage) || newer?.id == firstUnread
                // a new message fades in and the others make room (not on opening the chat)
                Column(Modifier.animateItem(fadeInSpec = if (listMotion) ChorusMotion.tween(true) else null,
                    placementSpec = if (listMotion) ChorusMotion.settle() else null,
                    fadeOutSpec = if (listMotion) ChorusMotion.tween(true, ChorusMotion.Quick) else null)
                    .padding(top = if (groupStart) (if (compact) 4.dp else 8.dp) else 0.dp)) {
                if (readerName != null && message.id == firstUnread) Text("${unreadCount} unread for $readerName",
                    color = p.accent, fontSize = 12.sp, lineHeight = 16.sp, textAlign = TextAlign.Center,
                    modifier = Modifier.fillMaxWidth().padding(vertical = 8.dp).background(p.surface).padding(vertical = 6.dp))
                for (marker in timelinePlan.before) TimelineMarker(marker)
                val canPrivate = if (space.kind == "internal") model.privateWith(message, replySpeakerId)?.let(model::member) != null
                else message.accountId != null && message.accountId != chorus.device?.accountId
                ChatMessageCard(message, model, shownAuthors, chorus, unseenByMessage[message.id].orEmpty(),
                    heldMessages[message.id], actingMemberId = replySpeakerId, aligned = alignedIds, tick = ticksByMessage[message.id],
                    reactions = model.messageReactions[message.id].orEmpty(),
                    onForward = if (heldMessages[message.id] == null) ({ forwarding = message }) else null,
                    onPin = if (heldMessages[message.id] == null) ({ pin(message) }) else null,
                    thread = threads[message.id],
                    onThread = if (channel.kind != "thread" && heldMessages[message.id] == null) ({ openThread(message) }) else null,
                    onDelete = if (chorus.device?.accountId?.let { it == message.accountId } == true &&
                        heldMessages[message.id] == null) ({ deleting = message }) else null,
                    onReact = { emoji, on -> react(message, emoji, on) },
                    reactors = reactors, here = here.toSet(), onReactAs = { emoji, change -> reactAs(message, emoji, change) },
                    showSender = groupStart, showAvatar = groupEnd, onStage = { stageSelection = listOf(message.id); staging = true },
                    quote = message.replyTo?.let { id -> messages.find { it.id == id } ?: everywhere[id] },
                    quoteElsewhere = message.replyTo?.let { id -> everywhere[id]?.takeIf { it.channelId != message.channelId } }
                        ?.let { q -> model.channels.find { it.id == q.channelId }?.name },
                    onReply = { replyTo = message.id; carriedReply = null },
                    onQuote = if (heldMessages[message.id] == null) ({ quotePicking = message; selectedIds = emptyList() }) else null,
                    onReplyIn = if (heldMessages[message.id] == null) ({ replyIn = message }) else null,
                    selecting = selectedIds.isNotEmpty(), selected = message.id in selectedIds,
                    onSelect = if (heldMessages[message.id] == null) ({
                        selectedIds = if (message.id in selectedIds) selectedIds - message.id else selectedIds + message.id }) else null,
                    onReplyPrivately = if (canPrivate) ({ replyPrivately(message) }) else null,
                    onEdit = if (chorus.device?.accountId?.let { it == message.accountId } == true &&
                        heldMessages[message.id] == null)
                        ({ editingMessageId = message.id }) else null,
                    extras = message.handover?.let { def -> {
                        HandoverBubble(def, handover?.of(message.id), handover?.waiting(message.id) == true, enabled = replySpeakerId != null) { item ->
                            val speaker = replySpeakerId ?: return@HandoverBubble
                            actions.launch {
                                try {
                                    chorus.create("checklist.set", message.id, Handover.tickPayload(message.id, item.id, !item.done, speaker),
                                        scope = "space:${space.id}", memberId = speaker)
                                } catch (e: Exception) { error = e.message ?: "Could not save that." }
                            }
                        }
                    } },
                    onJump = { target -> showMessage(target, message.id) }, flash = message.id == flashId,
                    onProfile = { account, id -> onOpenProfile(if (account == null || account == chorus.device?.accountId) id else "$account $id") },
                    linked = { id -> garden.vayne.chorus.data.ChatOrganize.actionMessage(model, id, viewingAs, chorus.device?.accountId.orEmpty()) })
                for (marker in timelinePlan.after) TimelineMarker(marker)
                }
            }
            // F5.7: the parent heads the thread, then how many replies follow
            if (channel.kind == "thread") item(key = "thread-parent") {
                ChatThreadParentHeader(threadParent, messages.size, model, shownAuthors, chorus, replySpeakerId)
            }
            if (historyStart) item(key = "history-start") {
                Text("History starts here", color = p.ink3, fontSize = 12.sp, lineHeight = 16.sp, textAlign = TextAlign.Center,
                    modifier = Modifier.fillMaxWidth().padding(vertical = 12.dp))
            }
            if (messages.isEmpty() && channel.kind != "thread") item {
                Text("No messages here yet.", color = p.ink2, modifier = Modifier.padding(16.dp))
            }
        }
        val returnTo = garden.vayne.chorus.data.ChatJump.back(jumpBack, messages.mapTo(HashSet()) { it.id })
        ChatJumpButtons(
            visible = history.target != null || jumpTo != null || listState.firstVisibleItemIndex > 1 || unreadCount > 0 || returnTo != null,
            listMotion = listMotion,
            unreadMentionsCount = unreadMentions.size,
            unreadCount = unreadCount,
            readerName = readerName,
            hasReturnTarget = returnTo != null,
            onJumpMention = {
                actions.launch { val at = messages.asReversed().indexOfFirst { it.id == unreadMentions.last().id }; if (at >= 0) listState.animateScrollToItem(at) }
            },
            onJumpLatestOrReturn = {
                if (returnTo != null) { jumpBack = returnTo.rest; jumpTo = returnTo.id }
                else { jumpBack = emptyList(); history.latest(); jumpTo = null; followNext = true }
            },
        )
        }
        ChatUndoDeleteBar(undoDelete) { delete(it, restore = true) }
        ChatSelectionBar(
            chosen = selectedIds.takeIf { it.isNotEmpty() },
            messages = messages,
            onCancel = { selectedIds = emptyList() },
            onQuote = { picked -> quoting = picked; quotePart = null; selectedIds = emptyList() },
            onForward = { picked -> bundleForward = picked; selectedIds = emptyList() },
        )
        // F5.16: who reads what's written here, and the one-tap aside (F5.4)
        if (ChatAside.offered(space.kind, model.isPerson) && gates.aside) {
            ChatAsideBar(
                on = audience == "system_only",
                systemName = model.systemName,
                accounts = directory[space.id]?.accounts,
                onToggle = { audience = if (it) "system_only" else "all" },
            )
        }
        // Composer: one line (who's speaking, the text, options, send); options open above it
        Column(Modifier.fillMaxWidth().background(p.surface).padding(horizontal = 12.dp, vertical = 6.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp)) {
            val author = model.active.find { it.id == selectedAuthor && (paneSides?.mine.isNullOrEmpty() || it.id in paneSides!!.mine) }
                ?: defaultAuthorId?.let(model::member)
            val senderAccount = chorus.device?.accountId.orEmpty()
            val ownSenders = remember(model, senderAccount, paneSides) {
                ChatCompose.members(model, senderAccount).filter { paneSides?.mine.isNullOrEmpty() || it.id in paneSides!!.mine } }
            // The last preview stays up while the next one is parsed, so the "As …" line and the send
            // button don't blink on every keystroke; sending parses the draft again itself.
            val authorPreview by produceState<ChatCompose.Preview?>(null, draft, author?.id, model, senderAccount) {
                value = withContext(Dispatchers.Default) {
                    runCatching { ChatCompose.preview(model, draft, author?.id, senderAccount) }.getOrNull()
                }
            }
            val currentPreview = authorPreview
            if (draft.isNotBlank() && currentPreview != null) {
                val keptOut = paneSides?.mine?.takeIf { it.isNotEmpty() }?.let { mine -> currentPreview.authors.any { it !in mine } } == true
                // "As …" only when typed symbols pick someone other than the avatar shows
                val picked = currentPreview.authors.isNotEmpty() && currentPreview.authors != listOfNotNull(author?.id)
                if (keptOut || picked) Text(if (keptOut) "Only ${paneSides!!.mine.joinToString(" & ", transform = ::nameOf)} writes here."
                    else "As " + currentPreview.authors.joinToString(" & ") { model.member(it)?.shownName ?: "Someone" },
                    color = p.ink2, fontSize = 13.sp, lineHeight = 18.sp)
            }
            // @ suggestions: the channel's front, our members and groups (core turns them into mentions)
            val mentionQuery = garden.vayne.chorus.data.ChatMentions.typing(draft)
            val mentionMatches = remember(model, mentionQuery) { mentionQuery?.let { garden.vayne.chorus.data.ChatMentions.matches(model, it) }.orEmpty() }
            val mentionLayers = remember(model, channel.id, mentionMatches.isEmpty()) {
                if (mentionMatches.isEmpty()) emptyMap()
                else ChatPresentation.presence(model, channel.id).filter { it.subjectType == "member" }
                    .associate { it.subjectId to ChatPresentation.layer(model, it) }
            }
            // :name suggestions: the server's custom emoji that match (F5.12); one tap completes the token
            val emojiQuery = garden.vayne.chorus.data.CustomEmojis.typing(draft)
            val emojiMatches = remember(model.customEmoji, emojiQuery) { emojiQuery?.let { garden.vayne.chorus.data.CustomEmojis.matches(model.customEmoji, it) }.orEmpty() }
            if (emojiMatches.isNotEmpty() && mentionMatches.isEmpty()) EmojiSuggestions(emojiMatches) { draft = garden.vayne.chorus.data.CustomEmojis.complete(draft, it) }
            // F5.13: a list over the composer, four at most: a face, "@Name", and where they are now
            if (mentionMatches.isNotEmpty()) ChatMentionSuggestions(mentionMatches, model, mentionLayers) { choice ->
                draft = garden.vayne.chorus.data.ChatMentions.insert(draft, choice)
            }
            ChatQuoteBanner(quoting, quotePart, model, ::nameOf) { quoting = emptyList(); quotePart = null }
            val target = messages.find { it.id == replyTo } ?: carriedReply?.takeIf { it.id == replyTo }
            ChatReplyBanner(target, replyTo, carriedReply?.id, model, shownAuthors) { replyTo = null; carriedReply = null }
            val audienceLabel = when (audience) {
                "members" -> "Chosen members (${visibleTo.size})"
                "system_only" -> "Aside"
                else -> "Everyone here"
            }
            // a shared space's audience is the bar over the composer (F5.16), not a tile
            val asideBar = ChatAside.offered(space.kind, model.isPerson) && gates.aside
            // an aside the space no longer allows (the audience was kept in the draft) goes to everyone
            val aside = audience == "system_only" && gates.aside
            if (attachments.isNotEmpty()) AttachmentTray(attachments, onEdit = { editingFile = it }, onRemove = { i ->
                attachments.getOrNull(i)?.let { DeviceGallery.discard(ctx, it.uri); attachments.removeAt(i) }
            })
            editingFile?.let { i -> attachments.getOrNull(i)?.let { i to it } }?.let { (i, a) ->
                AttachmentEditor(a, onSave = { attachments[i] = it; editingFile = null },
                    onRemove = { DeviceGallery.discard(ctx, a.uri); attachments.removeAt(i); editingFile = null },
                    onDismiss = { editingFile = null })
            }
            // whether the message can go, with [files] or without; the attach sheet sends from its caption row too (F5.8)
            fun sendable(files: Boolean) = !busy && pendingPrivateReply == null && (draft.isNotBlank() || files || checklistReady) &&
                    (if (draft.isBlank()) author != null && (files || checklistReady)
                        else currentPreview?.authors?.isNotEmpty() == true && (currentPreview.text.isNotBlank() || files)) && (replyTo == null || target != null) &&
                    (audience != "members" || visibleTo.isNotEmpty()) &&
                    // in a private chat a sigil can't hand the message to someone it isn't kept to
                    (paneSides?.mine.isNullOrEmpty() || draft.isBlank() || currentPreview?.authors?.all { it in paneSides!!.mine } == true)
            fun sendNow() {
                val speakerId = author?.id
                busy = true
                error = null
                actions.launch {
                    try {
                        val scope = "space:${space.id}"
                        val attachmentIds = attachments.map { a -> sendAttachment(chorus, ctx, a, scope) }
                        // a quote from a chat that has since locked doesn't go
                        val quoted = quoting.filter { ChatOrganize.actionMessage(chorus.model.value, it.id, viewingAs, senderAccount) == it }
                        check(quoted.size == quoting.size) { "A quoted message is no longer available." }
                        val payload = ChatCompose.payload(model, channel.id, speakerId, draft, cw,
                            if (audience == "system_only" && !gates.aside) "all" else audience, visibleTo.toSet(), space.kind, replyTo = target?.id, attachmentIds = attachmentIds,
                            accountId = senderAccount, allowEmpty = checklistReady,
                            quote = quoted.takeIf { it.isNotEmpty() }?.let { q -> ChatForward.quote(q, ChatForward.sourceName(model.channels.find { it.id == q.first().channelId }, space.id), quotePart) })
                        // every send from the Handover composer is a handover, so Home lists it (docs/handoff/d132-clients.md section 6)
                        if (handoverMode) payload.put("handover", Handover.sendDef(handoverNext, checklist))
                        if (pollOn && gates.poll) payload.put("poll", Polls.draft(pollOptions.toList(), pollMultiple).getOrThrow())
                        chorus.create("message.send", chorus.newId(), payload, scope = scope)
                        history.sent(); jumpTo = null; followNext = true
                        val alsoTo = threadParentChannel?.takeIf { alsoSend && channel.kind == "thread" }
                        val parent = threadParent
                        if (alsoTo != null && parent != null) chorus.create("message.send", chorus.newId(),
                            ChatCompose.payload(model, alsoTo.id, speakerId, draft, cw, audience, visibleTo.toSet(), space.kind,
                                replyTo = parent.id, attachmentIds = attachmentIds, accountId = senderAccount), scope = scope)
                        alsoSend = false
                        handoverNext = false; checklist = emptyList(); checklistOpen = false
                        pollOn = false; pollMultiple = false
                        pollOptions.clear(); pollOptions.addAll(listOf("", ""))
                        if (attachmentIds.isNotEmpty()) UploadWork.enqueue(ctx)
                        // the bytes are staged in the upload queue now; our own camera shots can go
                        for (a in attachments) DeviceGallery.discard(ctx, a.uri)
                        attachments.clear()
                        draft = ""
                        cw = ""
                        audience = ChatAside.afterSend(audience)
                        visibleTo = emptyList()
                        replyTo = null
                        carriedReply = null
                        quoting = emptyList(); quotePart = null
                        moreOpen = false
                    } catch (e: Exception) {
                        error = e.message ?: "Could not send the message."
                    } finally {
                        busy = false
                    }
                }
            }
            val sheetOptions = buildList {
                if (gates.poll) add(AttachOption("poll", "Poll", R.drawable.ic_poll, pollOn, AttachTints.POLL) {
                    PollDraftFields(pollOn, { pollOn = it }, pollOptions, pollMultiple) { pollMultiple = it }
                })
                // Journal (F5.8): one of our posts or entries, as its link (D-109 shows it as an embed)
                val linkBase = chorus.device?.base
                if (linkBase != null) add(AttachOption("journal", "Journal", R.drawable.ic_book, false, AttachTints.JOURNAL) {
                    val choices = remember(model.posts) { garden.vayne.chorus.data.AttachPicks.journalChoices(model.posts) }
                    if (choices.isEmpty()) EmptyState(R.drawable.ic_book, "Nothing yet")
                    for (post in choices) Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
                        .clickable(onClickLabel = "Link this post") {
                            draft = garden.vayne.chorus.data.AttachPicks.withLink(draft, garden.vayne.chorus.data.ChorusLinks.linkTo(linkBase, "post", post.id))
                            moreOpen = false; attachPage = ""
                        }.heightIn(min = 56.dp).padding(horizontal = 4.dp, vertical = 6.dp),
                        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        model.authorIds(post).firstOrNull()?.let(model::member)?.let { ChatAvatar(it, 36.dp) }
                        Column(Modifier.weight(1f)) {
                            Text(post.title?.takeIf { it.isNotBlank() } ?: spoilerPreview(post.text.replace('\n', ' ')).text,
                                color = p.ink, fontSize = 15.sp, lineHeight = 20.sp, maxLines = 2, overflow = TextOverflow.Ellipsis)
                            Text(ChatPresentation.dateLabel(post.occurredAt), color = p.ink3, fontSize = 12.sp, lineHeight = 16.sp)
                        }
                    }
                })
                add(AttachOption("cw", "Warning", R.drawable.ic_format_eye_off, cw.isNotBlank(), AttachTints.WARNING) {
                    ChorusField(cw, { cw = it }, label = { Text("Content warning") }, modifier = Modifier.fillMaxWidth(), singleLine = true)
                    if (cw.isNotBlank()) TextButton(onClick = { cw = "" }) { Text("Remove the warning") }
                })
                if (!asideBar && space.id !in model.personHomes) add(AttachOption("audience", "Who sees", R.drawable.ic_lock, audience != "all", AttachTints.AUDIENCE) {
                    LazyRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        item { ChatChip("Everyone here", audience == "all") { audience = "all" } }
                        if (space.kind == "internal") item {
                            ChatChip("Chosen members", audience == "members") { audience = "members" }
                        }
                        if (space.kind != "internal" && gates.aside) item {
                            ChatChip("Only my system", audience == "system_only") { audience = "system_only" }
                        }
                    }
                    if (audience == "members" && space.kind == "internal") {
                        LazyRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            items(model.active, key = { it.id }) { member ->
                                ChatChip(member.shownName, member.id in visibleTo) {
                                    visibleTo = if (member.id in visibleTo) visibleTo - member.id else visibleTo + member.id
                                }
                            }
                        }
                    }
                })
                // Advanced: who speaks by default here (D-103)
                if (!model.isPerson) add(AttachOption("speaker", "Speaker", R.drawable.ic_front, false, AttachTints.OTHER) {
                    val setting = model.speakerDefaults[channel.id] ?: SpeakerDefault()
                    val fronts = model.namedFronts?.channelChoices.orEmpty()
                    if (fronts.size > 1) {
                        val selected = ChatSpeaker.frontOf(model, channel.id)
                        Text("Front for this channel", color = p.ink2, fontSize = 12.sp, lineHeight = 16.sp)
                        LazyRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            items(fronts, key = { it.id }) { front ->
                                ChatChip(front.name.ifBlank { "Body" }, front.id == selected) { setChannelFront(front.id) }
                            }
                            if (fronts.none { it.id == selected }) item { ChatChip("Unavailable front", true) {} }
                        }
                    }
                    LazyRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        item { ChatChip("Front", setting.mode == "front") { setSpeakerDefault("front") } }
                        item { ChatChip("Last speaker", setting.mode == "latch") { setSpeakerDefault("latch") } }
                        item { ChatChip("Ask me", setting.mode == "off") { setSpeakerDefault("off") } }
                        item { ChatChip("One member", setting.mode == "member") {
                            (setting.memberId ?: author?.id ?: ownSenders.firstOrNull()?.id)?.let {
                                setSpeakerDefault("member", it)
                            }
                        } }
                        item { ChatChip("Several members", setting.mode == "members") {
                            setSpeakerDefault("members", members = setting.members.ifEmpty { listOfNotNull(author?.id ?: ownSenders.firstOrNull()?.id) })
                        } }
                    }
                    if (setting.mode == "members") {
                        Text("Speakers here (the first is the default)", color = p.ink2, fontSize = 12.sp, lineHeight = 16.sp)
                        LazyRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            items(ownSenders, key = { it.id }) { member ->
                                ChatChip(member.shownName, member.id in setting.members) {
                                    setSpeakerDefault("members", members = if (member.id in setting.members) setting.members - member.id else setting.members + member.id)
                                }
                            }
                        }
                    }
                    if (setting.mode == "member") {
                        Text("Always speak as", color = p.ink2, fontSize = 12.sp, lineHeight = 16.sp)
                        LazyRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            items(ownSenders, key = { it.id }) { member ->
                                ChatChip(member.shownName, member.id == setting.memberId) {
                                    setSpeakerDefault("member", member.id)
                                }
                            }
                        }
                    }
                })
            }
            if (moreOpen) AttachSheet(attachPage, { attachPage = it }, attachments.size, sheetOptions, attach = gates.attach,
                onAdd = { uris ->
                    for (uri in uris) attachments.add(PendingAttachment.of(ctx, uri))
                    moreOpen = false; attachPage = ""
                },
                onDismiss = { moreOpen = false; attachPage = "" },
                // the caption is the message's own text: what's typed here stays in the composer
                caption = draft, onCaption = { draft = it }, speaker = author, canSend = sendable(true),
                onSend = { uris, hidden ->
                    for (uri in uris) attachments.add(PendingAttachment.of(ctx, uri).copy(spoiler = hidden))
                    moreOpen = false; attachPage = ""
                    sendNow()
                })
            // what the message carries besides its text: tap one to change it
            if ((audience != "all" && !asideBar) || cw.isNotBlank() || (pollOn && gates.poll)) LazyRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                if (audience != "all" && !asideBar) item { ComposerOptionChip(audienceLabel, R.drawable.ic_lock) { attachPage = "audience"; moreOpen = true } }
                if (cw.isNotBlank()) item { ComposerOptionChip("CW: ${cw.trim()}", R.drawable.ic_format_eye_off) { attachPage = "cw"; moreOpen = true } }
                if (pollOn && gates.poll) item { ComposerOptionChip("Poll", R.drawable.ic_poll) { attachPage = "poll"; moreOpen = true } }
            }
            if (channel.kind == "thread" && threadParentChannel != null && threadParent != null) {
                Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).clickable { alsoSend = !alsoSend },
                    verticalAlignment = Alignment.CenterVertically) {
                    Checkbox(alsoSend, { alsoSend = it })
                    Text("Also send to ${threadParentChannel.name}", color = p.ink, fontSize = 14.sp, lineHeight = 20.sp)
                }
            }
            // the room's speakers (D-103): one tap picks who is speaking
            val roomSpeakers = remember(model, channel.id, ownSenders) { ChatSpeaker.speakers(model, channel.id, ownSenders.mapTo(HashSet()) { it.id }) }
            ChatSpeakerRow(roomSpeakers, author?.id, model) { selectedAuthor = it }
            val composerFocus = remember { androidx.compose.ui.focus.FocusRequester() }
            if (handoverMode) {
                LaunchedEffect(handoverCompose) {
                    if (handoverCompose == null) return@LaunchedEffect
                    handoverNext = true
                    delay(150) // the composer is laid out by now
                    runCatching { composerFocus.requestFocus() }
                    onHandoverCompose()
                }
                if (checklistOpen) ChecklistEditor(checklist) { checklist = it }
                HandoverBar(canAcknowledge = handover?.unread?.isNotEmpty() == true && author != null, items = checklist.count { it.isNotBlank() },
                    nextSwitch = handoverNext, checklistOpen = checklistOpen,
                    onAcknowledge = {
                        val id = handover?.unread?.lastOrNull(); val speaker = author?.id
                        if (id != null && speaker != null) actions.launch {
                            try { chorus.create("handover.ack", id, Handover.ackPayload(id, speaker), scope = "space:${space.id}", memberId = speaker) }
                            catch (e: Exception) { error = e.message ?: "Could not acknowledge the handover." }
                        }
                    },
                    onChecklist = { checklistOpen = !checklistOpen; if (checklistOpen && checklist.isEmpty()) checklist = listOf("") },
                    onNextSwitch = { handoverNext = !handoverNext })
            }
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                var authorsOpen by remember { mutableStateOf(false) }
                var emojiOpen by remember { mutableStateOf(false) }
                // the composer's emoji: the reaction set and the server's custom emoji, tapped into the draft (F5.12)
                if (emojiOpen) EmojiTray(model.customEmoji, ChatReactions.QUICK + ChatReactions.MORE,
                    onUnicode = { draft += it }, onCustom = { draft = garden.vayne.chorus.data.CustomEmojis.append(draft, it) },
                    onDismiss = { emojiOpen = false })
                Box {
                    Box(Modifier.size(48.dp).clickable(enabled = ownSenders.isNotEmpty() && !model.isPerson) { authorsOpen = true }
                        .semantics { contentDescription = "Send message as ${author?.shownName ?: "choose a sender"}" }, contentAlignment = Alignment.Center) {
                        if (author != null) ChatAvatar(author, 40.dp, "solid")
                        else Box(Modifier.size(32.dp).background(p.surface2, CircleShape), contentAlignment = Alignment.Center) { Text("?", color = p.ink3) }
                    }
                    if (authorsOpen) SendAsSheet(model, channel.id, ownSenders, author?.id,
                        onChoose = { selectedAuthor = it; authorsOpen = false }, onDismiss = { authorsOpen = false })
                }
                BasicTextField(draft, { draft = it }, modifier = Modifier.weight(1f).heightIn(min = 48.dp)
                    .focusRequester(composerFocus)
                    .background(p.surface2, RoundedCornerShape(24.dp))
                    .then(if (aside) Modifier.dashedBorder(1.dp, p.accent, RoundedCornerShape(24.dp)) else Modifier)
                    .semantics { contentDescription = if (aside) "Aside" else "Message" },
                    textStyle = MaterialTheme.typography.bodyLarge.copy(color = p.ink), maxLines = 4,
                    cursorBrush = SolidColor(p.accent), decorationBox = { inner ->
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Box(Modifier.padding(start = 4.dp).size(40.dp).clip(CircleShape).clickable(onClickLabel = "Add an emoji") { emojiOpen = true },
                                contentAlignment = Alignment.Center) { ChatIcon(R.drawable.ic_emoji, "Emoji") }
                            Box(Modifier.weight(1f).padding(vertical = 12.dp)) {
                                if (draft.isEmpty()) Text(if (aside) ChatAside.placeholder(model.systemName)
                                    else if (channel.kind == "thread") "Reply in thread" else if (handoverMode) "Write a handover…"
                                    else if (channel.special == Special.NOTES) "Save a note…" else "Message", maxLines = 1, overflow = TextOverflow.Ellipsis,
                                    color = p.ink3, style = MaterialTheme.typography.bodyLarge)
                                inner()
                            }
                            ChatIconButton(R.drawable.ic_attach, "Attach photos or files, or add a poll, warning or audience") { attachPage = ""; moreOpen = true }
                        }
                    })
                val canSend = sendable(attachments.isNotEmpty())
                Box(modifier = Modifier.size(48.dp).clip(CircleShape).background(if (canSend) p.accent else p.surface2)
                        .clickable(enabled = canSend) { sendNow() }
                        .wrapContentSize(Alignment.Center)
                        .semantics { contentDescription = if (busy) "Sending message" else if (aside) "Send as aside" else "Send to $audienceLabel" },
                    contentAlignment = Alignment.Center) { ChatIcon(R.drawable.ic_send, tint = if (canSend) p.onAccent else p.ink3) }
            }
        }
        }
        }
    }
        if (expanded && channel != null && space != null && !paneLocked) {
            VerticalDivider(Modifier.fillMaxHeight(), color = p.line)
            ChatInfoPane(chorus, channel, space, model, messages, library, directory[space.id], { searchHere = true },
                notifyLevel = model.accountPrefs.channelNotify(channel.id, space.kind, channel.special), onNotify = ::setNotify,
                onShowMessage = { jumpTo = it }, modifier = Modifier.width(wide.infoDp.dp), title = infoTitle(channel, space),
                subtitle = infoSubtitle(channel, space), connections = connections, foreign = shownAuthors + privateCards,
                speakerId = replySpeakerId, onSpaceChanged = { refresh++ }, onOpenChannel = { id -> selectedChannel = id },
                onLeft = { selectedSpace = ""; selectedChannel = ""; refresh++ },
                onFolders = { saveFolders(it) }, onNewFolder = { foldersAt = it })
        }
    }
    }
    if (readerOpen) ReadAsSheet(model, viewingAs, onSelect = { viewingAs = it }, onDismiss = { readerOpen = false })
    if (switchOpen) Switcher(chorus, model, if (expanded) channel?.id?.let { ChatSpeaker.frontOf(model, it) } else model.namedFronts?.bodyId) { switchOpen = false }
    val editableMessage = ChatOrganize.actionMessage(model, editingMessageId, viewingAs, chorus.device?.accountId.orEmpty())
    val forwardableMessage = ChatOrganize.actionMessage(model, forwarding?.id, viewingAs, chorus.device?.accountId.orEmpty())
    LaunchedEffect(model, viewingAs, editingMessageId, forwarding?.id, deleting?.id) {
        if (editingMessageId != null && editableMessage == null) editingMessageId = null
        if (forwarding != null && forwardableMessage == null) forwarding = null
        if (deleting != null && ChatOrganize.actionMessage(model, deleting?.id, viewingAs, chorus.device?.accountId.orEmpty()) == null) deleting = null
    }
    editingMessageId?.takeIf { editableMessage != null }?.let { id ->
        MessageEditDialog(chorus, model, id, viewingAs) { editingMessageId = null }
    }
    fun forwardWarning(items: List<ChatMessage>, row: ChatListRow) =
        chatForwardWarning(space, channel, items, row, model, directory, chorus.device?.accountId.orEmpty())
    val forwardSpeaker = replySpeakerId?.let(model::member)
    forwarding?.takeIf { forwardableMessage != null }?.let { message ->
        ForwardSheet(listRows, model, forwardSpeaker, busy, onDismiss = { forwarding = null }, exclude = message.channelId,
            warning = { forwardWarning(listOf(message), it) },
            onSend = { row, comment, showAuthors -> forward(message, row, comment, showAuthors) })
    }
    quotePicking?.let { message ->
        QuotePickerSheet(
            message = message,
            onQuoteAll = { quoting = listOf(message); quotePart = null; quotePicking = null },
            onQuoteSelection = { range -> quoting = listOf(message); quotePart = range; quotePicking = null },
            onDismiss = { quotePicking = null },
        )
    }
    replyIn?.let { message ->
        ForwardSheet(listRows, model, forwardSpeaker, busy, onDismiss = { replyIn = null }, placeholder = "Reply in…",
            exclude = message.channelId, onPick = { row ->
                // the reply carries over and lands in that chat's composer
                replyIn = null
                selectedSpace = row.space.id; selectedChannel = row.channel.id; conversationOpen = true
                pendingPrivateReply = PendingPrivateReply(message, channelId = row.channel.id, speakerId = replySpeakerId)
            })
    }
    if (bundleForward.isNotEmpty()) ForwardSheet(listRows, model, forwardSpeaker, busy, onDismiss = { bundleForward = emptyList() },
        placeholder = "Forward ${bundleForward.size} messages to…", exclude = bundleForward.first().channelId, warning = { forwardWarning(bundleForward, it) },
        onSend = { row, comment, showAuthors -> forwardBundle(bundleForward, row, comment, showAuthors) })
    deleting?.takeIf { ChatOrganize.actionMessage(model, it.id, viewingAs, chorus.device?.accountId.orEmpty()) != null }?.let { message ->
        ConfirmDrawer("Delete this message?", null, "Delete",
            { deleting = null; delete(message) }, { deleting = null }, danger = true)
    }
    if (notifyOpen && channel != null && space != null) {
        val level = model.accountPrefs.channelNotify(channel.id, space.kind, channel.special)
        ChoiceDrawer(true, "Notifications", listOf("all", "mentions", "none"), level, ::notifyLabel,
            { setNotify(it); notifyOpen = false }, { notifyOpen = false }, subtitle = channel.name)
    }
    if (channelEditor) ChannelEditor(chorus, model, space?.id?.takeIf { space?.kind != "dm" },
        channel.takeIf { editChannel }, onDismiss = { channelEditor = false }, onSaved = { home, id ->
            selectedSpace = home; selectedChannel = id; conversationOpen = true; infoOpen = false; channelEditor = false
        })
    if (spaceAction == "leave" && space != null) {
        ConfirmDrawer("Leave ${space.name.ifBlank { "this space" }}?", "You can be added back later.", "Leave", {
            val dev = chorus.device
            if (dev != null) {
                busy = true; error = null; spaceAction = ""
                actions.launch {
                    try { Spaces.leave(dev, space.id); selectedSpace = ""; selectedChannel = ""; refresh++ }
                    catch (e: Exception) { error = e.message ?: "Could not leave the space." }
                    finally { busy = false }
                }
            }
        }, { spaceAction = "" }, danger = true, icon = R.drawable.ic_back)
    }
    removing?.let { row ->
        RemoveChatConfirmDrawer(
            row = row,
            model = model,
            chorus = chorus,
            actions = actions,
            selectedChannel = selectedChannel,
            savePins = ::savePins,
            onClearedSelected = { selectedChannel = ""; conversationOpen = false },
            onError = { error = it },
            onDismiss = { removing = null },
        )
    }
}
