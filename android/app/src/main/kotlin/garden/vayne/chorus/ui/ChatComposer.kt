package garden.vayne.chorus.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.data.ChatAside
import garden.vayne.chorus.data.ChatMentions
import garden.vayne.chorus.data.ChatMessage
import garden.vayne.chorus.data.ChatPresentation
import garden.vayne.chorus.data.ForeignAuthor
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.data.SpaceAccount
import garden.vayne.chorus.data.authorText
import garden.vayne.chorus.data.memberName
import garden.vayne.chorus.designsystem.LocalChorusPalette
import garden.vayne.chorus.designsystem.R

@Composable
internal fun ChatUndoDeleteBar(undoDelete: ChatMessage?, onUndo: (ChatMessage) -> Unit) {
    val p = LocalChorusPalette.current
    Presence(undoDelete) { gone ->
        Row(Modifier.fillMaxWidth().background(p.surface2).padding(start = 16.dp), verticalAlignment = Alignment.CenterVertically) {
            Text("Message deleted", color = p.ink, fontSize = 14.sp, lineHeight = 20.sp, modifier = Modifier.weight(1f))
            TextButton(onClick = { onUndo(gone) }) { Text("Undo") }
        }
    }
}

@Composable
internal fun ChatSelectionBar(
    chosen: Collection<String>?,
    messages: List<ChatMessage>,
    onCancel: () -> Unit,
    onQuote: (List<ChatMessage>) -> Unit,
    onForward: (List<ChatMessage>) -> Unit,
) {
    val p = LocalChorusPalette.current
    Presence(chosen) { selected ->
        val picked = messages.filter { it.id in selected }
        Row(Modifier.fillMaxWidth().background(p.surface2).padding(horizontal = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            ChatIconButton(R.drawable.ic_close, "Cancel selection", onCancel)
            Text("${picked.size} selected", color = p.ink, fontSize = 15.sp, modifier = Modifier.weight(1f))
            TextButton(enabled = picked.isNotEmpty(), onClick = { onQuote(picked) }) { Text("Quote") }
            TextButton(enabled = picked.isNotEmpty(), onClick = { onForward(picked) }) { Text("Forward") }
        }
    }
}

@Composable
internal fun ChatAsideBar(
    on: Boolean,
    systemName: String?,
    accounts: List<SpaceAccount>?,
    onToggle: (Boolean) -> Unit,
) {
    val p = LocalChorusPalette.current
    Row(Modifier.fillMaxWidth().background(if (on) p.accentSoft else p.surface).heightIn(min = 44.dp).padding(start = 16.dp, end = 12.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        ChatIcon(if (on) R.drawable.ic_lock else R.drawable.ic_globe, tint = if (on) p.accent else p.ink3)
        Text(if (on) ChatAside.on(systemName) else ChatAside.everyone(accounts),
            color = if (on) p.accent else p.ink3, fontSize = 13.sp, lineHeight = 18.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f))
        Row(Modifier.clip(RoundedCornerShape(16.dp)).background(if (on) p.accent else Color.Transparent)
            .then(if (on) Modifier else Modifier.border(1.dp, p.line, RoundedCornerShape(16.dp)))
            .toggleable(on, role = Role.Switch, onValueChange = onToggle)
            .heightIn(min = 32.dp).padding(horizontal = 12.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            Icon(painterResource(R.drawable.ic_lock), null, Modifier.size(14.dp), tint = if (on) p.onAccent else p.ink)
            Text("Aside", color = if (on) p.onAccent else p.ink, fontSize = 13.sp, lineHeight = 18.sp, fontWeight = FontWeight.SemiBold)
        }
    }
}

@Composable
internal fun ChatMentionSuggestions(
    matches: List<ChatMentions.Choice>,
    model: Model,
    mentionLayers: Map<String, String?>,
    onPick: (ChatMentions.Choice) -> Unit,
) {
    val p = LocalChorusPalette.current
    Column(Modifier.fillMaxWidth()) {
        for (choice in matches.take(4)) androidx.compose.runtime.key(choice.type, choice.id) {
            Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(10.dp))
                .clickable(onClickLabel = "Mention ${choice.name}") { onPick(choice) }
                .heightIn(min = 48.dp).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                val who = choice.id?.let(model::member)
                if (who != null) ChatAvatar(who, 32.dp)
                else Box(Modifier.size(32.dp).background(if (choice.type == "front") p.accentSoft else p.surface3, CircleShape),
                    contentAlignment = Alignment.Center) {
                    Text(if (choice.type == "front") "@" else choice.name.take(1).uppercase(), color = if (choice.type == "front") p.accent else p.ink2,
                        fontSize = 14.sp, fontWeight = FontWeight.SemiBold)
                }
                Text("@" + choice.name, color = p.ink, fontSize = 15.sp, lineHeight = 20.sp, fontWeight = FontWeight.SemiBold,
                    maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                val caption = when (choice.type) {
                    "member" -> choice.id?.let(mentionLayers::get) ?: choice.handle?.let { "@$it" }
                    "front" -> "whoever fronts when it arrives"
                    else -> null
                }
                caption?.let { Text(it, color = p.ink3, fontSize = 12.sp, lineHeight = 16.sp, maxLines = 1) }
            }
        }
        HorizontalDivider(color = p.line)
    }
}

@Composable
internal fun ChatQuoteBanner(
    quoting: List<ChatMessage>,
    quotePart: IntRange?,
    model: Model,
    nameOf: (String) -> String,
    onCancel: () -> Unit,
) {
    val p = LocalChorusPalette.current
    Presence(quoting.takeIf { it.isNotEmpty() }) { quoted ->
        Row(Modifier.fillMaxWidth().background(p.surface2, RoundedCornerShape(10.dp)).padding(start = 12.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            ChatIcon(R.drawable.ic_format_quote, tint = p.accent)
            Column(Modifier.weight(1f).padding(vertical = 8.dp)) {
                Text(if (quoted.size == 1) "Quote " + model.authorText(quoted[0], nameOf) else "Quote ${quoted.size} messages",
                    color = p.accent, fontSize = 13.sp, lineHeight = 18.sp)
                Text(spoilerPreview(quotePart?.let { r -> quoted.singleOrNull()?.text?.let { t -> "“" + t.substring(r.first.coerceAtMost(t.length), (r.last + 1).coerceAtMost(t.length)) + "”" } }
                    ?: quoted.joinToString(" · ") { ChatPresentation.preview(it) }), color = p.ink3, fontSize = 13.sp, lineHeight = 18.sp, maxLines = 2)
            }
            ChatIconButton(R.drawable.ic_close, "Cancel quote", onCancel)
        }
    }
}

@Composable
internal fun ChatReplyBanner(
    target: ChatMessage?,
    replyTo: String?,
    carriedReplyId: String?,
    model: Model,
    shownAuthors: Map<String, ForeignAuthor>,
    onCancel: () -> Unit,
) {
    val p = LocalChorusPalette.current
    Presence(target) { msg ->
        Row(Modifier.fillMaxWidth().background(p.surface2, RoundedCornerShape(10.dp)).padding(start = 12.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            ChatIcon(R.drawable.ic_reply, tint = p.accent)
            Column(Modifier.weight(1f).padding(vertical = 8.dp)) {
                val name = model.authorText(msg) { model.member(it)?.shownName ?: shownAuthors[it]?.name ?: model.memberName(it) }
                Text(if (carriedReplyId == replyTo) "Reply to $name · from another chat" else "Reply to $name", color = p.accent, fontSize = 13.sp, lineHeight = 18.sp)
                Text(spoilerPreview(ChatPresentation.preview(msg)), color = p.ink3, fontSize = 13.sp, lineHeight = 18.sp, maxLines = 2)
            }
            ChatIconButton(R.drawable.ic_close, "Cancel reply", onCancel)
        }
    }
    if (target == null && replyTo != null) {
        TextButton(onClick = onCancel) { Text("Reply target unavailable · Cancel") }
    }
}

@Composable
internal fun ChatSpeakerRow(
    roomSpeakers: List<String>,
    selectedId: String?,
    model: Model,
    onPick: (String) -> Unit,
) {
    val p = LocalChorusPalette.current
    if (roomSpeakers.size > 1) LazyRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        items(roomSpeakers, key = { it }) { id ->
            val m = model.member(id) ?: return@items
            val on = id == selectedId
            Row(Modifier.clip(RoundedCornerShape(20.dp)).background(if (on) p.accentSoft else p.surface2)
                .selectable(on, role = Role.RadioButton) { onPick(id) }
                .heightIn(min = 40.dp).padding(start = 4.dp, end = 12.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                ChatAvatar(m, 28.dp)
                Text(m.shownName, color = if (on) p.ink else p.ink2, fontSize = 13.sp, lineHeight = 18.sp)
            }
        }
    }
}
