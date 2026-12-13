package garden.vayne.chorus.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.Button
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.InspectionDialogContent
import garden.vayne.chorus.data.AccountPrefs
import garden.vayne.chorus.data.ChatChannel
import garden.vayne.chorus.data.ChatForward
import garden.vayne.chorus.data.ChatMessage
import garden.vayne.chorus.data.ChatOrganize
import garden.vayne.chorus.data.ChatSpace
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.data.SpaceInfo
import garden.vayne.chorus.designsystem.LocalChorusPalette
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import org.json.JSONObject

@Composable
internal fun ReadAsSheet(
    model: Model,
    viewingAs: String?,
    onSelect: (String?) -> Unit,
    onDismiss: () -> Unit,
) {
    val p = LocalChorusPalette.current
    var readerQuery by rememberSaveable { mutableStateOf("") }
    val readers = remember(model.active, readerQuery) {
        model.active.filter { member -> listOf(member.shownName, member.name, *member.sigils.toTypedArray()).any { it.contains(readerQuery.trim(), ignoreCase = true) } }
    }
    ChorusSheet(onDismissRequest = onDismiss, containerColor = p.surface, skipPartiallyExpanded = true) {
        InspectionDialogContent {
            Column(Modifier.fillMaxWidth().fillMaxHeight(0.85f).imePadding().padding(horizontal = 20.dp)) {
                Text("Read as…", style = MaterialTheme.typography.titleLarge)
                ChorusField(value = readerQuery, onValueChange = { readerQuery = it },
                    label = { Text("Search members") }, singleLine = true,
                    modifier = Modifier.fillMaxWidth().padding(vertical = 12.dp))
                LazyColumn(Modifier.fillMaxWidth().weight(1f).selectableGroup()) {
                    item(key = "everyone") {
                        ListItem(
                            colors = ListItemDefaults.colors(containerColor = p.surface),
                            headlineContent = { Text("Everyone present") },
                            trailingContent = { RadioButton(selected = viewingAs == null, onClick = null) },
                            modifier = Modifier.fillMaxWidth().selectable(selected = viewingAs == null, role = Role.RadioButton) { onSelect(null); onDismiss() })
                    }
                    items(readers, key = { it.id }) { member ->
                        ListItem(
                            colors = ListItemDefaults.colors(containerColor = p.surface),
                            leadingContent = { Avatar(member.glyph, member.color, 36.dp, avatarBlob = member.avatarBlob) },
                            headlineContent = { Text(member.shownName) },
                            trailingContent = { RadioButton(selected = viewingAs == member.id, onClick = null) },
                            modifier = Modifier.fillMaxWidth().selectable(selected = viewingAs == member.id, role = Role.RadioButton) { onSelect(member.id); onDismiss() })
                    }
                    if (readers.isEmpty()) item { Text("No matching members", Modifier.padding(16.dp)) }
                }
                TextButton(onClick = onDismiss, modifier = Modifier.align(Alignment.End)) { Text("Done") }
            }
        }
    }
}

@Composable
internal fun QuotePickerSheet(
    message: ChatMessage,
    onQuoteAll: () -> Unit,
    onQuoteSelection: (IntRange) -> Unit,
    onDismiss: () -> Unit,
) {
    val p = LocalChorusPalette.current
    var picked by remember(message.id) { mutableStateOf(TextFieldValue(message.text)) }
    ChorusSheet(onDismissRequest = onDismiss, containerColor = p.surface) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 20.dp).padding(bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text("Quote", color = p.ink, fontSize = 20.sp, lineHeight = 26.sp, fontWeight = FontWeight.SemiBold)
            BasicTextField(picked, { next -> picked = next.copy(text = message.text) }, readOnly = true,
                textStyle = MaterialTheme.typography.bodyLarge.copy(color = p.ink),
                modifier = Modifier.fillMaxWidth().heightIn(max = 320.dp).background(p.surface2, RoundedCornerShape(12.dp)).padding(12.dp)
                    .semantics { contentDescription = "Message text to quote from" })
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                TextButton(onClick = onQuoteAll) { Text("Quote all") }
                val sel = picked.selection
                Button(enabled = !sel.collapsed, onClick = {
                    onQuoteSelection(ChatForward.safeRange(message.text, sel.min until sel.max))
                }) { Text("Quote selection") }
            }
        }
    }
}

internal fun chatForwardWarning(
    source: ChatSpace?,
    from: ChatChannel?,
    items: List<ChatMessage>,
    row: ChatListRow,
    model: Model,
    directory: Map<String, SpaceInfo>,
    me: String,
): Pair<String, String>? {
    if (source == null || from == null) return null
    if (items.none { ChatForward.asksFirst(source, row.space.id, row.channel.id, from.id, it, ChatOrganize.restricted(model, from.id)) }) return null
    val sourceName = when (source.kind) {
        "internal" -> model.systemName?.takeIf { it.isNotBlank() } ?: source.name.ifBlank { "this chat" }
        "dm" -> "this chat"
        else -> source.name.ifBlank { "this chat" }
    }
    val audience = if (row.space.kind == "internal") emptyList() else directory[row.space.id]?.accounts?.filter { it.id != me }?.map { it.shownName }.orEmpty()
    return ChatForward.warning(sourceName, audience, row.title)
}

@Composable
internal fun RemoveChatConfirmDrawer(
    row: ChatListRow,
    model: Model,
    chorus: Chorus,
    actions: CoroutineScope,
    selectedChannel: String,
    savePins: (List<String>) -> Unit,
    onClearedSelected: () -> Unit,
    onError: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    // our own channels and members' DMs are deleted for the system; a DM with another account or a
    // shared channel is only cleared for us (they keep it; it comes back when someone writes)
    val own = row.space.kind == "internal"
    val name = if (row.channel.special != null) row.title else if (row.channel.isMemberDm) "this chat" else if (row.space.kind == "dm") "your chat with ${row.title}" else "#${row.title}"
    // Handover and Notes are tombstoned like any channel and come back from Trash (D-162)
    ConfirmDrawer(if (row.channel.special != null) "Move $name to Trash?" else if (own) "Delete $name?" else "Clear $name?",
        if (own) null else "It comes back if someone writes.",
        if (row.channel.special != null) "Move to Trash" else if (own) "Delete" else "Clear", danger = true, onDismiss = onDismiss, onConfirm = {
            onDismiss()
            actions.launch {
                try {
                    if (own) chorus.create("channel.delete", row.channel.id, JSONObject(), scope = "space:${row.space.id}")
                    else chorus.create("pref.set", null, AccountPrefs.payload(ChatOrganize.HIDDEN + row.channel.id,
                        maxOf(System.currentTimeMillis(), row.latest?.occurredAt ?: 0L)))
                    if (row.channel.id in model.accountPrefs.chatPins) {
                        savePins(model.accountPrefs.chatPins - row.channel.id)
                    }
                    if (selectedChannel == row.channel.id) onClearedSelected()
                } catch (e: Exception) { onError(e.message ?: "Could not remove the chat.") }
            }
        })
}
