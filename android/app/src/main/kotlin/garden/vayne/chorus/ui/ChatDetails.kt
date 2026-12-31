package garden.vayne.chorus.ui

import android.content.ActivityNotFoundException
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.media.MediaMetadataRetriever
import android.net.Uri
import android.os.Environment
import android.provider.MediaStore
import android.widget.MediaController
import android.widget.Toast
import android.widget.VideoView
import androidx.compose.animation.core.Animatable
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import java.io.File
import java.text.DateFormat
import java.util.Date
import kotlin.math.abs
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.data.marksRead
import garden.vayne.chorus.data.asRead
import garden.vayne.chorus.data.*
import garden.vayne.chorus.data.authorIds
import garden.vayne.chorus.designsystem.LocalChorusPalette
import garden.vayne.chorus.designsystem.R

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SendAsSheet(model: Model, channelId: String, members: List<Member>, current: String?,
    onChoose: (String) -> Unit, onDismiss: () -> Unit) {
    val p = LocalChorusPalette.current
    val presence = Lineage.resolveEntries(model.lineage, ChatPresentation.presence(model, channelId)).filter { it.subjectType == "member" }
    val frontId = ChatSpeaker.frontOf(model, channelId)
    val presentIds = if (model.acting) ChatSpeaker.authors(model, channelId).toSet()
        else if (model.namedFronts == null) presence.filter { it.level == "front" || it.level == "cocon" }.map { it.subjectId }.toSet()
        else Lineage.resolveEntries(model.lineage, model.namedFronts.resolved[frontId]?.authorship.orEmpty().map { it.displayEntry() })
            .filter { it.subjectType == "member" }.map { it.subjectId }.toSet()
    val frontName = model.namedFronts?.fronts?.get(frontId)?.name ?: "Body"
    val present = if (model.acting) presentIds.mapNotNull { id -> members.find { it.id == id } }
        else presence.filter { it.subjectId in presentIds }.mapNotNull { entry -> members.find { it.id == entry.subjectId } }
    ChorusSheet(onDismissRequest = onDismiss, containerColor = p.surface) {
        Column(Modifier.fillMaxWidth().heightIn(max = 560.dp).verticalScroll(rememberScrollState()).padding(bottom = 24.dp)) {
            Text("Send message as…", color = p.ink, fontSize = 20.sp, fontWeight = FontWeight.SemiBold,
                modifier = Modifier.padding(horizontal = 20.dp, vertical = 12.dp))
            for ((heading, candidates) in listOf("Fronting · $frontName" to present, "Not fronting" to members.filter { it.id !in presentIds })) {
                if (candidates.isNotEmpty()) {
                    Text(heading, color = p.accent, fontSize = 13.sp, modifier = Modifier.padding(start = 20.dp, top = 16.dp, bottom = 4.dp))
                    for (member in candidates) {
                        val entry = presence.firstOrNull { it.subjectId == member.id }
                        Row(Modifier.fillMaxWidth().background(if (current == member.id) p.accentSoft else p.surface)
                            .clickable { onChoose(member.id) }.heightIn(min = 64.dp).padding(horizontal = 20.dp, vertical = 8.dp),
                            horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
                            ChatAvatar(member, 40.dp)
                            Column(Modifier.weight(1f)) {
                                Text(member.shownName, color = p.ink, fontSize = 16.sp, fontWeight = FontWeight.SemiBold)
                                val detail = listOfNotNull(ChatPresentation.layer(model, entry), member.pronouns?.takeIf { it.isNotBlank() }).joinToString(" · ")
                                if (detail.isNotEmpty()) Text(detail, color = p.ink3, fontSize = 13.sp)
                            }
                            if (current == member.id) ChatIcon(R.drawable.ic_check, "Current speaker", p.accent)
                        }
                    }
                }
            }
        }
    }
}


/** What a remap did to this chat; it opens that remap. */
@Composable
private fun RemapLine(text: String, remap: String?) {
    val p = LocalChorusPalette.current
    val openRemap = LocalOpenRemap.current
    val mod = Modifier.padding(top = 4.dp).let { m ->
        if (remap != null && openRemap != null) m.clickable(role = Role.Button, onClickLabel = "Open remap") { openRemap(remap) } else m
    }
    Text(text, color = if (remap != null) p.accent else p.ink2, fontSize = 13.sp, modifier = mod)
}

/** F5.26 chat info: who is here and what the channel has shared, from local data only. */
@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
@Composable
internal fun ChatInfoPane(chorus: Chorus, channel: ChatChannel, space: ChatSpace, model: Model, messages: List<ChatMessage>,
    library: List<ChatMessage>, directory: SpaceInfo?, onSearch: () -> Unit, onClose: (() -> Unit)? = null,
    notifyLevel: String = "mentions", onNotify: (String) -> Unit = {},
    onShowMessage: (String) -> Unit = {}, modifier: Modifier = Modifier,
    title: String = channel.name, subtitle: String? = null, connections: List<SpaceAccount> = emptyList(),
    foreign: Map<String, ForeignAuthor> = emptyMap(), speakerId: String? = null,
    onSpaceChanged: () -> Unit = {}, onOpenChannel: (String) -> Unit = {}, onLeft: () -> Unit = {},
    /** The chat's folders (D-113): saving them, and starting a new folder with this chat. */
    onFolders: ((ChatFolders.Settings) -> Unit)? = null, onNewFolder: ((String) -> Unit)? = null,
    closedForUs: ChatManage.ClosedChatState? = null, keptOpen: ChatManage.KeptOpen? = null, lockedOut: Boolean = false) {
    val p = LocalChorusPalette.current
    val presence = Lineage.resolveEntries(model.lineage, ChatPresentation.presence(model, channel.id))
    // a members' chat, or a channel kept to some members, lists just them (D-097, D-099), with
    // everyone inside a subsystem among them
    val listed = keptOpen?.by ?: channel.memberIds
    val included = remember(model, listed) { garden.vayne.chorus.data.Subsystems.including(model, listed).toSet() }
    val members = if (space.kind == "internal") model.active.filter { channel.memberIds.isEmpty() || it.id in included } else emptyList()
    var editChannel by rememberSaveable(channel.id) { mutableStateOf(false) }
    var editGroup by rememberSaveable(channel.id) { mutableStateOf(false) }
    val me = chorus.device?.accountId.orEmpty()
    val role = ChatManage.roleIn(model.spaceRoles, space.id, directory, me)
    val groupEditable = ChatManage.canEditSpace(space.kind, role)
    val spaceChats = model.channels.filter { it.spaceId == space.id && it.kind != "thread" }
    val ownPrivate = ChatManage.sides(channel, space, model.members.mapTo(HashSet()) { it.id })?.mine?.isNotEmpty() == true
    // who may edit this chat: our own space's chats, a group's for its managers, our private chat in a DM
    val channelEditable = channel.kind != "thread" && when (space.kind) {
        "internal" -> !model.isPerson || channel.special != null
        "dm" -> channel.kind == "member_dm" && ownPrivate
        else -> groupEditable
    }
    val asGroup = groupEditable && spaceChats.size <= 1
    if (editChannel) ChannelEditor(chorus, model, space.id, channel, { editChannel = false }, { _, _ -> editChannel = false },
        canDelete = space.kind == "internal" || groupEditable || ownPrivate)
    if (editGroup) ChannelEditor(chorus, model, space.id, spaceChats.singleOrNull(), { editGroup = false }, { _, _ -> editGroup = false },
        group = space)
    // a person's Notes has no members to list (D-093)
    val personNotes = model.isPerson && space.id in model.personHomes
    var tab by rememberSaveable(channel.id) { mutableStateOf(if (personNotes) "media" else "members") }
    var shown by remember(channel.id, tab) { mutableStateOf(60) }
    var viewingIndex by remember(channel.id) { mutableStateOf<Int?>(null) }
    val media = remember(library) { ChatLibrary.media(library) }
    val files = remember(library) { ChatLibrary.files(library) }
    val links = remember(library) { ChatLibrary.links(library) }
    var pinsOpen by remember(channel.id) { mutableStateOf(false) }
    var foldersOpen by remember(channel.id) { mutableStateOf(false) }
    val seen = remember(messages, library) { (messages + library).distinctBy { it.id } }
    val pinned = remember(seen) { seen.filter { it.pinned }.sortedByDescending { it.occurredAt } }
    val polls = remember(seen, model.polls) { seen.filter { model.polls.polls[it.id] != null }.sortedByDescending { it.occurredAt } }
    val edit: (() -> Unit)? = if (asGroup) ({ editGroup = true }) else if (channelEditable) ({ editChannel = true }) else null
    // the tabs stay in view while the pane scrolls under them (F5.26)
    androidx.compose.foundation.lazy.LazyColumn(modifier.fillMaxHeight().background(p.surface)) {
        item(key = "head") {
        Row(Modifier.fillMaxWidth().heightIn(min = 56.dp).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            if (onClose != null) ChatIconButton(R.drawable.ic_back, "Back to conversation", onClose)
            else Text("Chat info", color = p.ink, fontWeight = FontWeight.SemiBold, modifier = Modifier.padding(start = 12.dp))
            Spacer(Modifier.weight(1f))
            // Edit is the pencil in the bar (F5.26)
            if (!lockedOut && edit != null) ChatIconButton(R.drawable.ic_edit, "Edit", edit)
        }
        Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp), horizontalAlignment = Alignment.CenterHorizontally) {
            ChannelDisc(channel.copy(name = title), size = 72.dp)
            Text(title, color = p.ink, fontSize = 22.sp, fontWeight = FontWeight.SemiBold, modifier = Modifier.padding(top = 12.dp))
            if (closedForUs != null) RemapLine(closedForUs.text, closedForUs.remapId) else {
                // Handover and Notes say what they are; a person's Notes has no space to name (D-093)
                val kind = subtitle ?: if (channel.special != null) Special.subtitle(channel.special, model.isPerson)
                    else when { space.kind == "dm" || channel.isMemberDm -> "Direct"; space.kind == "internal" -> "Internal"
                    spaceChats.size <= 1 -> "Group"; else -> "Shared · ${space.name}" }
                val count = when {
                    space.kind == "internal" && !model.isPerson -> "${members.size} ${if (members.size == 1) "member" else "members"}"
                    directory != null && space.kind != "internal" -> "${directory.accounts.size} ${if (directory.accounts.size == 1) "account" else "accounts"}"
                    else -> null
                }
                // who it stays with: "only The Lanterns" for our own chats
                val only = model.systemName?.takeIf { it.isNotBlank() && space.kind == "internal" && !model.isPerson && channel.memberIds.isEmpty() && channel.special == null }?.let { "only $it" }
                listOfNotNull(kind, count, only).joinToString(" · ").takeIf { it.isNotEmpty() }?.let {
                    Text(it, color = p.ink3, fontSize = 13.sp, modifier = Modifier.padding(top = 4.dp))
                }
            }
            keptOpen?.let { RemapLine(Lineage.keptOpenLine(it.by, it.ended.memberIds, model::memberName), it.ended.remapId) }
            if (!lockedOut) {
                Row(Modifier.fillMaxWidth().padding(top = 16.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    val tile = Modifier.weight(1f)
                    if (notifyLevel == "none") InfoAction(R.drawable.ic_bell, "Unmute", tile) { onNotify(model.accountPrefs.defaultNotify(space.kind, channel.special).takeIf { it != "none" } ?: "mentions") }
                    else InfoAction(R.drawable.ic_bell_off, "Mute", tile) { onNotify("none") }
                    InfoAction(R.drawable.ic_search, "Search", tile, onSearch)
                    InfoAction(R.drawable.ic_pin, "Pinned", tile) { pinsOpen = true }
                    if (onFolders != null) InfoAction(R.drawable.ic_folder, "Folder", tile) { foldersOpen = true }
                }
                channel.topic?.takeIf { it.isNotBlank() }?.let { topic ->
                    Column(Modifier.fillMaxWidth().padding(top = 16.dp)) {
                        Text(topic, color = p.ink, fontSize = 15.sp)
                        Text("Description", color = p.ink3, fontSize = 12.sp, modifier = Modifier.padding(top = 2.dp))
                    }
                }
            }
        }
        }
        if (!lockedOut) {
        stickyHeader(key = "tabs") {
            Column(Modifier.fillMaxWidth().background(p.surface)) {
                InfoTabs(listOf("members" to "Members", "media" to "Media", "files" to "Files", "links" to "Links", "polls" to "Polls")
                    .filter { !personNotes || it.first != "members" }, tab) { tab = it }
                HorizontalDivider(color = p.line)
            }
        }
        item(key = "tab:$tab") {
        Column {
        when (tab) {
            "media" -> {
                if (media.isEmpty()) EmptyState(R.drawable.ic_image, "Nothing yet")
                for (row in media.take(shown).chunked(3)) Row(Modifier.fillMaxWidth().padding(horizontal = 2.dp, vertical = 1.dp),
                    horizontalArrangement = Arrangement.spacedBy(2.dp)) {
                    for (item in row) MediaTile(item, chorus, Modifier.weight(1f).aspectRatio(1f)) {
                        viewingIndex = media.indexOf(item).takeIf { it >= 0 }
                    }
                    repeat(3 - row.size) { Spacer(Modifier.weight(1f)) }
                }
                if (media.size > shown) TextButton(onClick = { shown += 60 }, modifier = Modifier.padding(8.dp)) { Text("Show more") }
            }
            "files" -> {
                if (files.isEmpty()) EmptyState(R.drawable.ic_file, "Nothing yet")
                for (item in files.take(shown)) FileRow(item, chorus, ChatLibrary.who(item.message, model))
                if (files.size > shown) TextButton(onClick = { shown += 60 }, modifier = Modifier.padding(8.dp)) { Text("Show more") }
            }
            "links" -> {
                if (links.isEmpty()) EmptyState(R.drawable.ic_link, "Nothing yet")
                for (link in links.take(shown)) LinkRow(link, ChatLibrary.who(link.message, model))
                if (links.size > shown) TextButton(onClick = { shown += 60 }, modifier = Modifier.padding(8.dp)) { Text("Show more") }
            }
            "polls" -> {
                if (polls.isEmpty()) EmptyState(R.drawable.ic_poll, "Nothing yet")
                for (m in polls.take(shown)) Column(Modifier.fillMaxWidth().clickable(onClickLabel = "Show in chat") { onShowMessage(m.id) }
                    .padding(horizontal = 16.dp, vertical = 10.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(ChatLibrary.who(m, model) + " · " + ChatPresentation.dateLabel(m.occurredAt), color = p.ink3, fontSize = 12.sp)
                    PollCard(chorus, model, m.id, Polls.chatMember(model, speakerId))
                }
            }
            else -> Column(Modifier.padding(16.dp)) {
                if (space.kind == "internal" && !model.isPerson) {
                    val marks = model.marksRead(channel.id)
                    // whoever a message reads as wrote it: their own are never unread to them
                    val read = remember(messages, model.lineage) { model.asRead(messages) }
                    for (member in members) {
                        val entry = presence.firstOrNull { it.subjectType == "member" && it.subjectId == member.id }
                        // what each member hasn't read here yet (F5.26): "caught up", or "12 unread"
                        val unread = ReadTracking.unread(read, marks, member.id)
                        Row(Modifier.fillMaxWidth().padding(vertical = 10.dp), horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
                            ChatAvatar(member, 36.dp)
                            Column(Modifier.weight(1f)) {
                                Text(member.shownName, color = p.ink, fontSize = 15.sp)
                                ChatPresentation.layer(model, entry)?.let { Text(it, color = p.accent, fontSize = 12.sp) }
                            }
                            if (marks.isNotEmpty() || messages.isNotEmpty()) Text(ReadTracking.unreadLabel(unread),
                                color = if (unread > 0) p.accent else p.ink3, fontSize = 12.sp, fontWeight = if (unread > 0) FontWeight.SemiBold else FontWeight.Normal)
                        }
                    }
                    // a chat kept to some members gains more from its editor (D-097)
                    if (channel.memberIds.isNotEmpty() && channelEditable) Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
                        .clickable(role = androidx.compose.ui.semantics.Role.Button) { editChannel = true }.heightIn(min = 56.dp),
                        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                        Box(Modifier.size(36.dp).background(p.accentSoft, CircleShape), contentAlignment = Alignment.Center) {
                            ChatIcon(R.drawable.ic_user_plus, tint = p.accent)
                        }
                        Text("Add a member of ${model.systemName?.takeIf { it.isNotBlank() } ?: "the system"}", color = p.accent, fontSize = 15.sp)
                    }
                } else if (space.kind != "internal") {
                    ChatSpacePanel(chorus, model, space, channel, directory, connections, foreign, speakerId,
                        onEditGroup = if (groupEditable) ({ editGroup = true }) else null, onChanged = onSpaceChanged,
                        onOpenChannel = onOpenChannel, onLeft = onLeft)
                }
                // Advanced (DESIGN §6): who may do what here, and slow mode; only for those who manage it
                if (space.kind != "dm" && channel.kind != "thread" && channel.special == null &&
                    ChannelPermissions.canManage(model.channelPermissionState, channel, me, directory?.ownerAccountId)) {
                    var advanced by rememberSaveable(channel.id) { mutableStateOf(false) }
                    TextButton(onClick = { advanced = !advanced }, modifier = Modifier.padding(top = 8.dp)) {
                        Text(if (advanced) "Advanced · Hide" else "Advanced · Permissions and slow mode")
                    }
                    if (advanced) ChatPermissions(chorus, model, channel, directory, connections)
                }
                ChatExclusionsSection(chorus, model, channel, space)
            }
        }
        }
        }
        }
    }
    // Pinned (F5.26): this chat's pinned messages, newest first; one tap shows it in the chat
    if (pinsOpen) Drawer({ pinsOpen = false }, "Pinned", pinned.size.takeIf { it > 0 }?.toString()) {
        if (pinned.isEmpty()) EmptyState(R.drawable.ic_pin, "Nothing yet")
        for (m in pinned) Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
            .clickable(onClickLabel = "Show in chat") { pinsOpen = false; onShowMessage(m.id) }.heightIn(min = 56.dp).padding(vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            model.authorIds(m).firstOrNull()?.let(model::member)?.let { ChatAvatar(it, 36.dp) }
                ?: Box(Modifier.size(36.dp).background(p.surface2, CircleShape), contentAlignment = Alignment.Center) { ChatIcon(R.drawable.ic_pin) }
            Column(Modifier.weight(1f)) {
                Text(ChatLibrary.who(m, model) + " · " + ChatPresentation.dateLabel(m.occurredAt), color = p.ink3, fontSize = 12.sp)
                Text(spoilerPreview(ChatPresentation.preview(m)), color = p.ink, fontSize = 15.sp, maxLines = 2, overflow = TextOverflow.Ellipsis)
            }
        }
    }
    if (foldersOpen && onFolders != null) ChatFoldersDrawer(title, channel, space, model.accountPrefs.chatFolders, onFolders,
        onNewFolder?.let { new -> { foldersOpen = false; new("new:${channel.id}") } }) { foldersOpen = false }
    viewingIndex?.let { startIndex ->
        if (media.isNotEmpty()) {
            val viewerItems = remember(media, model, messages) {
                media.map { item ->
                    MediaViewerItem(
                        attachment = item.attachment,
                        who = ChatLibrary.who(item.message, model),
                        at = item.message.occurredAt,
                        cover = item.message.cw?.let { "Content warning: $it" } ?: "Spoiler".takeIf { item.attachment.spoiler },
                        onShowMessage = if (messages.any { it.id == item.message.id }) ({
                            viewingIndex = null
                            onShowMessage(item.message.id)
                        }) else null,
                    )
                }
            }
            MediaViewer(viewerItems, chorus, initialIndex = startIndex, onClose = { viewingIndex = null })
        }
    }
}

@Composable
private fun InfoAction(icon: Int, label: String, modifier: Modifier = Modifier.width(72.dp), onClick: () -> Unit) {
    val p = LocalChorusPalette.current
    Column(modifier.heightIn(min = 64.dp).clip(RoundedCornerShape(12.dp)).background(p.surface2)
        .clickable(onClick = onClick).padding(vertical = 10.dp),
        horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        ChatIcon(icon, tint = p.accent)
        Text(label, color = p.ink, fontSize = 12.sp, maxLines = 1)
    }
}

@Composable
internal fun InfoTabs(tabs: List<Pair<String, String>>, selected: String, onSelect: (String) -> Unit) {
    val p = LocalChorusPalette.current
    Row(Modifier.fillMaxWidth().padding(top = 16.dp).horizontalScroll(rememberScrollState()).padding(horizontal = 8.dp)) {
        for ((id, label) in tabs) {
            val on = id == selected
            Box(Modifier.heightIn(min = 48.dp).clickable { onSelect(id) }.semantics { this.selected = on }.padding(horizontal = 12.dp),
                contentAlignment = Alignment.Center) {
                Text(label, color = if (on) p.accent else p.ink2, fontSize = 14.sp, fontWeight = if (on) FontWeight.SemiBold else FontWeight.Normal,
                    modifier = Modifier.drawBehind {
                        if (on) drawRect(p.accent, topLeft = Offset(0f, size.height + 10.dp.toPx()), size = Size(size.width, 2.dp.toPx()))
                    })
            }
        }
    }
}

/** One shared file: what, how big, from whom and when; covered ones ask before opening. */
@Composable
internal fun FileRow(item: ChatFileItem, chorus: Chorus, who: String) {
    val p = LocalChorusPalette.current
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    val a = item.attachment
    var revealed by remember(a.id) { mutableStateOf(!ChatLibrary.covered(item)) }
    var opening by remember(a.id) { mutableStateOf(false) }
    var openError by remember(a.id) { mutableStateOf<String?>(null) }
    Row(Modifier.fillMaxWidth().clickable(enabled = !opening, onClickLabel = if (revealed) "Open file" else "Show file") {
        if (!revealed) revealed = true
        else { opening = true; openError = null; scope.launch { openError = openAttachment(ctx, chorus, a); opening = false } }
    }.heightIn(min = 64.dp).padding(horizontal = 16.dp, vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.size(40.dp).background(p.surface2, RoundedCornerShape(8.dp)), contentAlignment = Alignment.Center) {
            ChatIcon(if (revealed) R.drawable.ic_file else R.drawable.ic_lock, tint = p.accent)
        }
        Column(Modifier.weight(1f)) {
            Text(if (revealed) a.filename else item.message.cw?.let { "Content warning: $it" } ?: "Spoiler file",
                color = p.ink, fontSize = 15.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(listOf(ChatLibrary.size(a.size), who, DateFormat.getDateInstance(DateFormat.MEDIUM).format(Date(item.message.occurredAt)))
                .joinToString(" · "), color = p.ink3, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (opening) Text("Opening…", color = p.ink3, fontSize = 12.sp)
            if (openError != null) Text(openError.orEmpty(), color = p.danger, fontSize = 12.sp)
        }
    }
}

/** A shared link opens in the browser; one from behind a content warning asks first. */
@Composable
internal fun LinkRow(link: ChatLink, who: String) {
    val p = LocalChorusPalette.current
    val ctx = LocalContext.current
    var revealed by remember(link.message.id, link.url) { mutableStateOf(link.message.cw == null) }
    var openError by remember(link.url) { mutableStateOf<String?>(null) }
    Row(Modifier.fillMaxWidth().clickable(onClickLabel = if (revealed) "Open link" else "Show link") {
        if (!revealed) revealed = true
        else try { ctx.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(link.url))); openError = null }
        catch (_: ActivityNotFoundException) { openError = "No app can open this link." }
    }.heightIn(min = 64.dp).padding(horizontal = 16.dp, vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.size(40.dp).background(p.surface2, RoundedCornerShape(8.dp)), contentAlignment = Alignment.Center) {
            ChatIcon(if (revealed) R.drawable.ic_link else R.drawable.ic_lock, tint = p.accent)
        }
        Column(Modifier.weight(1f)) {
            if (revealed) {
                Text(ChatLibrary.domain(link.url), color = p.ink, fontSize = 15.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
                Text(link.url, color = p.accent, fontSize = 12.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            } else Text("Content warning: ${link.message.cw}", color = p.ink, fontSize = 15.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text("$who · " + DateFormat.getDateInstance(DateFormat.MEDIUM).format(Date(link.message.occurredAt)),
                color = p.ink3, fontSize = 12.sp, maxLines = 1)
            if (openError != null) Text(openError.orEmpty(), color = p.danger, fontSize = 12.sp)
        }
    }
}

@Composable
internal fun MediaTile(item: ChatFileItem, chorus: Chorus, modifier: Modifier, onOpen: () -> Unit) {
    val p = LocalChorusPalette.current
    val ctx = LocalContext.current
    val a = item.attachment
    val covered = ChatLibrary.covered(item)
    val bitmap by produceState<Bitmap?>(null, a.id, covered, chorus.device?.session) {
        value = null
        if (!covered && a.mime.startsWith("image/")) value = withContext(Dispatchers.IO) {
            Blobs.image(ctx.applicationContext, a.thumbHash ?: a.blobHash, chorus.device, maxPx = 360)
        }
    }
    val label = when {
        item.message.cw != null -> "Content warning: ${item.message.cw}"
        a.spoiler -> "Spoiler"
        else -> a.altText.ifBlank { a.filename }
    }
    Box(modifier.clip(RoundedCornerShape(4.dp)).background(p.surface3).clickable(onClick = onOpen)
        .semantics { contentDescription = label }, contentAlignment = Alignment.Center) {
        val shown = bitmap
        if (shown != null) Image(shown.asImageBitmap(), contentDescription = null, contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize())
        else ChatIcon(if (covered) R.drawable.ic_lock else R.drawable.ic_image, tint = p.ink3)
        if (covered) Text(if (item.message.cw != null) "CW" else "Spoiler", color = p.ink2, fontSize = 11.sp,
            modifier = Modifier.align(Alignment.BottomCenter).padding(4.dp))
        if (a.mime.startsWith("video/")) Text("▶", color = Color.White, fontSize = 20.sp)
    }
}

/** One media item shown in [MediaViewer]. */
internal data class MediaViewerItem(
    val attachment: ChatAttachment,
    val who: String = "",
    val at: Long = 0L,
    val cover: String? = null,
    val onShowMessage: (() -> Unit)? = null,
)

/** Pure gesture and layout math for [MediaViewer], kept out of Compose for JVM tests. */
internal object MediaViewerMath {
    const val MIN_SCALE = 1f
    const val MAX_SCALE = 4f
    const val DOUBLE_TAP_SCALE = 2.5f
    const val DISMISS_THRESHOLD_DP = 120f

    fun clampScale(scale: Float): Float = scale.coerceIn(MIN_SCALE, MAX_SCALE)

    fun toggleDoubleTapScale(currentScale: Float): Float =
        if (currentScale > 1.05f) MIN_SCALE else DOUBLE_TAP_SCALE

    fun clampPan(offsetX: Float, offsetY: Float, scale: Float, width: Float, height: Float): Pair<Float, Float> {
        if (scale <= MIN_SCALE || width <= 0f || height <= 0f) return 0f to 0f
        val maxX = (width * (scale - 1f)) / 2f
        val maxY = (height * (scale - 1f)) / 2f
        return offsetX.coerceIn(-maxX, maxX) to offsetY.coerceIn(-maxY, maxY)
    }

    fun dismissAlpha(dragY: Float, maxDragPx: Float): Float {
        if (maxDragPx <= 0f) return 1f
        return (1f - abs(dragY) / maxDragPx).coerceIn(0.25f, 1f)
    }

    fun shouldDismiss(dragY: Float, thresholdPx: Float): Boolean = abs(dragY) >= thresholdPx

    fun pageIndicator(index: Int, total: Int): String? =
        if (total > 1) "${(index + 1).coerceIn(1, total)} / $total" else null

    fun mediaCollectionSubdir(mime: String): String = when {
        mime.startsWith("video/") -> "Movies/Chorus"
        mime.startsWith("image/") -> "Pictures/Chorus"
        else -> "Download/Chorus"
    }
}

/** Save an attachment to the device gallery via MediaStore (API 29+, no storage permission needed). */
internal suspend fun saveAttachmentToGallery(ctx: Context, chorus: Chorus, attachment: ChatAttachment): Result<String> =
    withContext(Dispatchers.IO) {
        val file = Blobs.file(ctx.applicationContext, attachment.blobHash, chorus.device)
            ?: return@withContext Result.failure(IllegalStateException("File unavailable offline or download failed."))
        val mime = attachment.mime.ifBlank { "application/octet-stream" }
        val (collection, relativePath) = when {
            mime.startsWith("video/") -> MediaStore.Video.Media.EXTERNAL_CONTENT_URI to "${Environment.DIRECTORY_MOVIES}/Chorus"
            mime.startsWith("image/") -> MediaStore.Images.Media.EXTERNAL_CONTENT_URI to "${Environment.DIRECTORY_PICTURES}/Chorus"
            else -> MediaStore.Downloads.EXTERNAL_CONTENT_URI to "${Environment.DIRECTORY_DOWNLOADS}/Chorus"
        }
        val values = ContentValues().apply {
            put(MediaStore.MediaColumns.DISPLAY_NAME, attachment.filename.ifBlank { "chorus-media" })
            put(MediaStore.MediaColumns.MIME_TYPE, mime)
            put(MediaStore.MediaColumns.RELATIVE_PATH, relativePath)
            put(MediaStore.MediaColumns.IS_PENDING, 1)
        }
        val resolver = ctx.contentResolver
        val uri = resolver.insert(collection, values)
            ?: return@withContext Result.failure(IllegalStateException("Could not create gallery entry."))
        try {
            val out = resolver.openOutputStream(uri)
                ?: throw IllegalStateException("Could not write gallery entry.")
            out.use { dst -> file.inputStream().use { src -> src.copyTo(dst) } }
            val done = ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }
            resolver.update(uri, done, null, null)
            Result.success("Saved to gallery")
        } catch (e: Exception) {
            runCatching { resolver.delete(uri, null, null) }
            Result.failure(e)
        }
    }

/** Load a video thumbnail from [ChatAttachment.thumbHash] or a locally cached video file (no network fetch unless [allowDownload]). */
internal suspend fun loadVideoThumbnail(
    ctx: Context,
    attachment: ChatAttachment,
    chorus: Chorus,
    allowDownload: Boolean = false,
): Bitmap? = withContext(Dispatchers.IO) {
    attachment.thumbHash?.let { hash ->
        Blobs.image(ctx.applicationContext, hash, chorus.device, maxPx = 720)?.let { return@withContext it }
    }
    val localFile: File? = Blobs.pendingFile(ctx.applicationContext, attachment.blobHash)
        ?: File(File(ctx.applicationContext.cacheDir, "chat-blobs"), attachment.blobHash).takeIf(File::isFile)
        ?: if (allowDownload) Blobs.file(ctx.applicationContext, attachment.blobHash, chorus.device) else null
    if (localFile == null || !localFile.isFile) return@withContext null
    val retriever = MediaMetadataRetriever()
    try {
        retriever.setDataSource(localFile.path)
        retriever.getFrameAtTime(0, MediaMetadataRetriever.OPTION_CLOSEST_SYNC)
    } catch (_: Exception) {
        null
    } finally {
        runCatching { retriever.release() }
    }
}

/** Full-screen photo/video viewer (single-item backwards-compatible overload). */
@Composable
internal fun MediaViewer(a: ChatAttachment, chorus: Chorus, who: String, at: Long, cover: String?,
    onClose: () -> Unit, onShowMessage: (() -> Unit)? = null) {
    MediaViewer(
        items = listOf(MediaViewerItem(a, who, at, cover, onShowMessage)),
        chorus = chorus,
        initialIndex = 0,
        onClose = onClose,
    )
}

/** Full-screen swipeable media lightbox with pinch/double-tap zoom, drag-to-dismiss, gallery save and video playback. */
@Composable
internal fun MediaViewer(
    items: List<MediaViewerItem>,
    chorus: Chorus,
    initialIndex: Int = 0,
    onClose: () -> Unit,
) {
    if (items.isEmpty()) return
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    val motion = rememberChorusMotion()
    val density = LocalDensity.current
    val dismissThresholdPx = with(density) { MediaViewerMath.DISMISS_THRESHOLD_DP.dp.toPx() }
    val maxFadePx = with(density) { 360.dp.toPx() }

    val startPage = initialIndex.coerceIn(0, items.lastIndex)
    val pagerState = rememberPagerState(initialPage = startPage, pageCount = { items.size })
    var revealedIds by remember(items) { mutableStateOf(emptySet<String>()) }
    var zoomedPage by remember { mutableStateOf<Int?>(null) }
    var saving by remember { mutableStateOf(false) }
    var statusMessage by remember { mutableStateOf<String?>(null) }
    var menu by remember { mutableStateOf(false) }
    val dismissOffsetY = remember { Animatable(0f) }

    val currentItem = items[pagerState.currentPage.coerceIn(0, items.lastIndex)]
    val a = currentItem.attachment
    val revealed = currentItem.cover == null || a.id in revealedIds
    val isCurrentZoomed = zoomedPage == pagerState.currentPage

    LaunchedEffect(pagerState.currentPage) {
        statusMessage = null
        if (zoomedPage != null && zoomedPage != pagerState.currentPage) zoomedPage = null
    }

    val backdropAlpha = MediaViewerMath.dismissAlpha(dismissOffsetY.value, maxFadePx)
    val pageLabel = MediaViewerMath.pageIndicator(pagerState.currentPage, items.size)

    // Everything the reader can act on sits in the top bar: a full-width dialog's window starts
    // below the status bar on Android 15+, so its lowest strip can land under the gesture bar.
    Dialog(onDismissRequest = onClose, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Column(Modifier.fillMaxSize().background(Color.Black.copy(alpha = backdropAlpha))) {
            Row(Modifier.fillMaxWidth().padding(4.dp), verticalAlignment = Alignment.CenterVertically) {
                IconButton(onClick = onClose) { ChatIcon(R.drawable.ic_close, "Close photo", Color.White) }
                Column(Modifier.weight(1f)) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text(currentItem.who.ifBlank { a.filename }, color = Color.White, fontWeight = FontWeight.SemiBold,
                            maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
                        if (pageLabel != null) Text(pageLabel, color = Color.White.copy(alpha = .7f), fontSize = 12.sp)
                    }
                    if (currentItem.at > 0) Text(
                        DateFormat.getDateTimeInstance(DateFormat.MEDIUM, DateFormat.SHORT).format(Date(currentItem.at)),
                        color = Color.White.copy(alpha = .7f), fontSize = 12.sp)
                }
                if (revealed) {
                    IconButton(enabled = !saving, onClick = {
                        saving = true
                        statusMessage = null
                        scope.launch {
                            val result = saveAttachmentToGallery(ctx, chorus, a)
                            saving = false
                            val msg = result.getOrElse { it.message ?: "Could not save to gallery." }
                            statusMessage = msg
                            Toast.makeText(ctx, msg, Toast.LENGTH_SHORT).show()
                        }
                    }) { ChatIcon(R.drawable.ic_down, "Save to gallery", Color.White.copy(alpha = if (saving) .4f else 1f)) }
                }
                if (revealed || currentItem.onShowMessage != null) {
                    IconButton(onClick = { menu = true }) { ChatIcon(R.drawable.ic_more, "Photo options", Color.White) }
                    MenuDrawer(menu, { menu = false }, a.filename.ifBlank { "Photo" }) {
                        currentItem.onShowMessage?.let { show ->
                            MenuRow("Show in chat", R.drawable.ic_chat) { menu = false; show() }
                        }
                        if (revealed) MenuRow("Save to gallery", R.drawable.ic_down, enabled = !saving) {
                            menu = false
                            saving = true
                            statusMessage = null
                            scope.launch {
                                val result = saveAttachmentToGallery(ctx, chorus, a)
                                saving = false
                                val msg = result.getOrElse { it.message ?: "Could not save to gallery." }
                                statusMessage = msg
                                Toast.makeText(ctx, msg, Toast.LENGTH_SHORT).show()
                            }
                        }
                        if (revealed) MenuRow("Open in another app", R.drawable.ic_share) {
                            menu = false
                            scope.launch { statusMessage = openAttachment(ctx, chorus, a) }
                        }
                    }
                }
            }
            if (revealed && a.altText.isNotBlank()) Text(a.altText, color = Color.White.copy(alpha = .85f), fontSize = 13.sp,
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp))
            if (statusMessage != null) Text(statusMessage.orEmpty(), color = Color.White.copy(alpha = .9f), fontSize = 12.sp,
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 2.dp))
            HorizontalPager(
                state = pagerState,
                userScrollEnabled = !isCurrentZoomed,
                modifier = Modifier.weight(1f).fillMaxWidth().graphicsLayer { translationY = dismissOffsetY.value },
            ) { page ->
                val item = items[page]
                val itemRevealed = item.cover == null || item.attachment.id in revealedIds
                MediaViewerPage(
                    item = item,
                    chorus = chorus,
                    revealed = itemRevealed,
                    isActivePage = page == pagerState.currentPage,
                    motion = motion,
                    onReveal = { revealedIds = revealedIds + item.attachment.id },
                    onZoomChanged = { zoomed ->
                        zoomedPage = if (zoomed) page else if (zoomedPage == page) null else zoomedPage
                    },
                    onDismissDragDelta = { dy ->
                        scope.launch { dismissOffsetY.snapTo(dismissOffsetY.value + dy) }
                    },
                    onDismissDragEnd = {
                        if (MediaViewerMath.shouldDismiss(dismissOffsetY.value, dismissThresholdPx)) {
                            onClose()
                        } else {
                            scope.launch {
                                if (motion) dismissOffsetY.animateTo(0f, ChorusMotion.settle())
                                else dismissOffsetY.snapTo(0f)
                            }
                        }
                    },
                    onError = { statusMessage = it },
                )
            }
        }
    }
}

@Composable
private fun MediaViewerPage(
    item: MediaViewerItem,
    chorus: Chorus,
    revealed: Boolean,
    isActivePage: Boolean,
    motion: Boolean,
    onReveal: () -> Unit,
    onZoomChanged: (Boolean) -> Unit,
    onDismissDragDelta: (Float) -> Unit,
    onDismissDragEnd: () -> Unit,
    onError: (String) -> Unit,
) {
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    val a = item.attachment
    if (!revealed) {
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(item.cover.orEmpty(), color = Color.White)
                TextButton(onClick = onReveal) { Text("Show") }
            }
        }
        return
    }
    if (a.mime.startsWith("video/")) {
        MediaViewerVideoPage(a, chorus, isActivePage, onError)
        return
    }
    if (!a.mime.startsWith("image/")) {
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(12.dp)) {
                ChatIcon(R.drawable.ic_file, tint = Color.White)
                Text(a.filename, color = Color.White, maxLines = 2, overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(horizontal = 24.dp))
                TextButton(onClick = { scope.launch { openAttachment(ctx, chorus, a)?.let(onError) } }) {
                    Text("Open in another app", color = Color.White)
                }
            }
        }
        return
    }

    val bitmap by produceState<Bitmap?>(null, a.id, revealed) {
        value = withContext(Dispatchers.IO) {
            Blobs.image(ctx.applicationContext, a.blobHash, chorus.device, maxPx = 2048)
        }
    }
    var scale by remember(a.id) { mutableFloatStateOf(1f) }
    var offsetX by remember(a.id) { mutableFloatStateOf(0f) }
    var offsetY by remember(a.id) { mutableFloatStateOf(0f) }
    var containerSize by remember { mutableStateOf(IntSize.Zero) }
    val scaleAnim = remember(a.id) { Animatable(1f) }

    LaunchedEffect(isActivePage) {
        if (!isActivePage && scale != 1f) {
            scale = 1f
            offsetX = 0f
            offsetY = 0f
            scaleAnim.snapTo(1f)
            onZoomChanged(false)
        }
    }

    Box(
        Modifier.fillMaxSize()
            .onSizeChanged { containerSize = it }
            .pointerInput(a.id) {
                detectTapGestures(onDoubleTap = { tap ->
                    val target = MediaViewerMath.toggleDoubleTapScale(scale)
                    scope.launch {
                        scaleAnim.snapTo(scale)
                        if (target <= MediaViewerMath.MIN_SCALE) {
                            offsetX = 0f
                            offsetY = 0f
                        } else if (containerSize.width > 0 && containerSize.height > 0) {
                            val cx = containerSize.width / 2f
                            val cy = containerSize.height / 2f
                            val (clampedX, clampedY) = MediaViewerMath.clampPan(
                                (cx - tap.x) * (target - 1f),
                                (cy - tap.y) * (target - 1f),
                                target,
                                containerSize.width.toFloat(),
                                containerSize.height.toFloat(),
                            )
                            offsetX = clampedX
                            offsetY = clampedY
                        }
                        if (motion) {
                            scaleAnim.animateTo(target, ChorusMotion.settle(), block = { scale = value })
                        } else {
                            scaleAnim.snapTo(target)
                            scale = target
                        }
                        onZoomChanged(scale > 1.05f)
                    }
                })
            }
            .pointerInput(a.id) {
                val touchSlop = viewConfiguration.touchSlop
                awaitEachGesture {
                    awaitFirstDown(requireUnconsumed = false)
                    var verticalDismissLocked = false
                    var horizontalIgnored = false
                    var accumX = 0f
                    var accumY = 0f
                    do {
                        val event = awaitPointerEvent()
                        val pressed = event.changes.count { it.pressed }
                        if (pressed >= 2) {
                            val zoom = event.calculateZoom()
                            val pan = event.calculatePan()
                            val newScale = MediaViewerMath.clampScale(scale * zoom)
                            val (clampedX, clampedY) = MediaViewerMath.clampPan(
                                offsetX + pan.x,
                                offsetY + pan.y,
                                newScale,
                                containerSize.width.toFloat(),
                                containerSize.height.toFloat(),
                            )
                            scale = newScale
                            offsetX = clampedX
                            offsetY = clampedY
                            onZoomChanged(scale > 1.05f)
                            event.changes.forEach { it.consume() }
                        } else if (pressed == 1) {
                            val change = event.changes.first()
                            val delta = change.positionChange()
                            if (scale > 1.05f) {
                                val (clampedX, clampedY) = MediaViewerMath.clampPan(
                                    offsetX + delta.x,
                                    offsetY + delta.y,
                                    scale,
                                    containerSize.width.toFloat(),
                                    containerSize.height.toFloat(),
                                )
                                offsetX = clampedX
                                offsetY = clampedY
                                change.consume()
                            } else if (!horizontalIgnored) {
                                accumX += delta.x
                                accumY += delta.y
                                if (!verticalDismissLocked && (abs(accumX) > touchSlop || abs(accumY) > touchSlop)) {
                                    if (abs(accumY) > abs(accumX) * 1.2f) {
                                        verticalDismissLocked = true
                                    } else {
                                        horizontalIgnored = true
                                    }
                                }
                                if (verticalDismissLocked) {
                                    onDismissDragDelta(delta.y)
                                    change.consume()
                                }
                            }
                        }
                    } while (event.changes.any { it.pressed })
                    if (verticalDismissLocked) onDismissDragEnd()
                }
            },
        contentAlignment = Alignment.Center,
    ) {
        val shown = bitmap
        if (shown == null) {
            Text("Loading, or unavailable offline.", color = Color.White.copy(alpha = .7f))
        } else {
            Image(
                bitmap = shown.asImageBitmap(),
                contentDescription = a.altText.ifBlank { a.filename },
                contentScale = ContentScale.Fit,
                modifier = Modifier.fillMaxSize().graphicsLayer {
                    scaleX = scale
                    scaleY = scale
                    translationX = offsetX
                    translationY = offsetY
                },
            )
        }
    }
}

@Composable
private fun MediaViewerVideoPage(
    a: ChatAttachment,
    chorus: Chorus,
    isActivePage: Boolean,
    onError: (String) -> Unit,
) {
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    var playingFile by remember(a.id) { mutableStateOf<File?>(null) }
    var loadingVideo by remember(a.id) { mutableStateOf(false) }
    val thumb by produceState<Bitmap?>(null, a.id, chorus.device?.session) {
        value = loadVideoThumbnail(ctx, a, chorus, allowDownload = false)
    }

    LaunchedEffect(isActivePage) {
        if (!isActivePage) playingFile = null
    }

    val activeFile = playingFile
    if (activeFile != null && activeFile.isFile) {
        var videoViewRef by remember(activeFile.path) { mutableStateOf<VideoView?>(null) }
        DisposableEffect(activeFile.path) {
            onDispose { runCatching { videoViewRef?.stopPlayback() } }
        }
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            AndroidView(
                factory = { viewCtx ->
                    VideoView(viewCtx).apply {
                        videoViewRef = this
                        val controller = MediaController(viewCtx)
                        controller.setAnchorView(this)
                        setMediaController(controller)
                        setOnPreparedListener { mp ->
                            mp.isLooping = false
                            start()
                        }
                        setOnErrorListener { _, _, _ ->
                            playingFile = null
                            scope.launch { openAttachment(ctx, chorus, a)?.let(onError) }
                            true
                        }
                        setVideoPath(activeFile.path)
                    }
                },
                modifier = Modifier.fillMaxSize(),
            )
        }
        return
    }

    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        val shownThumb = thumb
        if (shownThumb != null) {
            Image(shownThumb.asImageBitmap(), contentDescription = a.altText.ifBlank { a.filename },
                contentScale = ContentScale.Fit, modifier = Modifier.fillMaxSize())
        } else {
            Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.padding(horizontal = 24.dp)) {
                ChatIcon(R.drawable.ic_image, tint = Color.White.copy(alpha = .6f))
                Text(a.filename, color = Color.White.copy(alpha = .85f), fontSize = 14.sp, maxLines = 2,
                    overflow = TextOverflow.Ellipsis)
                Text(ChatLibrary.size(a.size), color = Color.White.copy(alpha = .6f), fontSize = 12.sp)
            }
        }
        Box(
            Modifier.size(68.dp).clip(CircleShape).background(Color.Black.copy(alpha = .68f))
                .clickable(enabled = !loadingVideo, role = Role.Button, onClickLabel = "Play video") {
                    loadingVideo = true
                    scope.launch {
                        val file = withContext(Dispatchers.IO) {
                            Blobs.file(ctx.applicationContext, a.blobHash, chorus.device)
                        }
                        loadingVideo = false
                        if (file != null && file.isFile) {
                            playingFile = file
                        } else {
                            onError("Video unavailable offline or download failed.")
                        }
                    }
                },
            contentAlignment = Alignment.Center,
        ) {
            if (loadingVideo) {
                CircularProgressIndicator(color = Color.White, strokeWidth = 2.dp, modifier = Modifier.size(28.dp))
            } else {
                Text("▶", color = Color.White, fontSize = 26.sp)
            }
        }
    }
}
