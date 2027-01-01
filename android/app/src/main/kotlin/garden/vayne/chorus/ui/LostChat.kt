package garden.vayne.chorus.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.data.ChatOrganize
import garden.vayne.chorus.data.LostChats
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.designsystem.LocalChorusPalette
import garden.vayne.chorus.designsystem.R

/** A lost chat's disc in the list, faded (D-453). */
internal fun Modifier.lost(row: ChatListRow): Modifier = if (row.lost != null) alpha(0.5f) else this

/** Off this device's list (D-568): nothing held of the chat goes, and it is listed again if it comes back. */
@Composable
internal fun RemoveLostRow(onClick: () -> Unit) = MenuRow("Remove from list", R.drawable.ic_close, subtitle = "On this device", onClick = onClick)

/** How the opened lost chat is headed, and whether it has a row to take off the list. */
internal data class LostHead(val title: String, val removable: Boolean)

internal fun lostHead(open: LostChats.Opened, model: Model, viewingAs: String?, accountId: String, rows: List<ChatListRow>): LostHead {
    val c = open.channel
    val row = rows.firstOrNull { it.channel.id == open.id }
    val visible = model.lost.names?.let { ChatOrganize.shown(it, viewingAs, accountId)(open.id) } == true
    val title = when {
        c == null -> "Chat" // its name never came here
        c.kind == "thread" -> "Thread"
        !visible -> if (open.back) "Chat" else "Private chat" // not this reader's to know of now (D-097, D-098)
        else -> row?.title ?: open.space?.takeIf { it.kind == "dm" }?.name ?: c.name
    }
    return LostHead(title, row != null && !open.back)
}

/** A chat this account can't view any more (D-453), opened: since when, and nothing to read, write or mark here. */
@Composable
internal fun LostChatPane(head: LostHead, since: Long, modifier: Modifier = Modifier, onBack: (() -> Unit)?, onRemove: () -> Unit) {
    val p = LocalChorusPalette.current
    var menu by remember { mutableStateOf(false) }
    Column(modifier) {
        Row(Modifier.fillMaxWidth().background(p.surface).heightIn(min = 56.dp), verticalAlignment = Alignment.CenterVertically) {
            if (onBack != null) ChatIconButton(R.drawable.ic_back, "Back to chats", onBack)
            Text(head.title, color = p.ink3, fontWeight = FontWeight.SemiBold, fontSize = 16.sp, lineHeight = 22.sp, maxLines = 1,
                overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f).padding(horizontal = 8.dp))
            if (head.removable) ChatIconButton(R.drawable.ic_more, "Conversation options") { menu = true }
        }
        HorizontalDivider(color = p.line)
        Box(Modifier.fillMaxSize().padding(24.dp), contentAlignment = Alignment.Center) {
            Text(LostChats.line(since), color = p.ink3, fontSize = 14.sp, lineHeight = 20.sp, textAlign = TextAlign.Center)
        }
    }
    MenuDrawer(menu, { menu = false }, head.title) { RemoveLostRow { menu = false; onRemove() } }
}
