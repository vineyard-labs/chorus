package garden.vayne.chorus.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.wrapContentSize
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.animation.*
import androidx.compose.foundation.lazy.LazyListState
import garden.vayne.chorus.data.ChatMessage
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.data.ChatPresentation
import garden.vayne.chorus.data.ChatSpace
import garden.vayne.chorus.data.SpaceInfo
import garden.vayne.chorus.designsystem.LocalChorusPalette
import java.text.DateFormat
import java.util.Date

// The small pieces the chat pane and its timeline are labelled with.

internal fun spaceLabel(space: ChatSpace, info: SpaceInfo?, me: String): String = when (space.kind) {
    "internal" -> if (space.name.isBlank() || space.name.equals("Home", ignoreCase = true)) "Home" else "Home · ${space.name}"
    "dm" -> "DM · ${info?.accounts?.firstOrNull { it.id != me }?.shownName ?: "Direct message"}"
    else -> space.name
}

@Composable
internal fun ChatChip(label: String, selected: Boolean, action: () -> Unit) {
    val p = LocalChorusPalette.current
    Text(label, color = if (selected) p.accent else p.ink2, fontSize = 14.sp, lineHeight = 20.sp,
        modifier = Modifier.background(if (selected) p.surface2 else p.surface, RoundedCornerShape(20.dp))
            .clickable(onClick = action).heightIn(min = 48.dp).wrapContentSize(Alignment.Center).padding(horizontal = 12.dp, vertical = 8.dp))
}

/** "Foxglove started fronting · 10:30" between messages in our own chats. */
@Composable
private fun FrontLine(line: ChatPresentation.FrontEvent) {
    val p = LocalChorusPalette.current
    Box(Modifier.fillMaxWidth().padding(vertical = 6.dp), contentAlignment = Alignment.Center) {
        Text(if (line.divider) line.text else line.text + " · " + DateFormat.getTimeInstance(DateFormat.SHORT).format(Date(line.at)),
            color = if (line.divider) p.accent else p.ink3, fontSize = 12.sp, lineHeight = 16.sp, textAlign = TextAlign.Center,
            modifier = Modifier.background(p.surface, RoundedCornerShape(20.dp)).padding(horizontal = 12.dp, vertical = 4.dp))
    }
}

@Composable
internal fun TimelineMarker(marker: ChatPresentation.TimelineMarker) {
    val event = marker.event
    if (event != null) FrontLine(event)
    else {
        val p = LocalChorusPalette.current
        Box(Modifier.fillMaxWidth().padding(vertical = 12.dp), contentAlignment = Alignment.Center) {
            Text(ChatPresentation.dateLabel(marker.at), color = p.ink3, fontSize = 12.sp, lineHeight = 16.sp,
                modifier = Modifier.background(p.surface, RoundedCornerShape(20.dp)).padding(horizontal = 12.dp, vertical = 4.dp))
        }
    }
}

internal fun notifyLabel(level: String) = when (level) { "all" -> "All messages"; "mentions" -> "Mentions only"; else -> "Off (muted)" }

@Composable
internal fun ScrollingChatDate(state: LazyListState, messages: List<ChatMessage>, motion: Boolean, modifier: Modifier) {
    val at by remember(state, messages) {
        derivedStateOf {
            val top = state.layoutInfo.visibleItemsInfo.lastOrNull { it.index < messages.size }
            top?.let { messages[messages.lastIndex - it.index].occurredAt }
        }
    }
    val p = LocalChorusPalette.current
    AnimatedVisibility(state.isScrollInProgress && at != null, modifier.padding(top = 6.dp),
        enter = if (motion) fadeIn(ChorusMotion.tween(true, ChorusMotion.Quick)) else EnterTransition.None,
        exit = if (motion) fadeOut(ChorusMotion.tween(true)) else ExitTransition.None) {
        at?.let {
            Text(ChatPresentation.dateLabel(it), color = p.ink2, fontSize = 12.sp, lineHeight = 16.sp,
                modifier = Modifier.background(p.surface2.copy(alpha = .94f), RoundedCornerShape(16.dp))
                    .padding(horizontal = 12.dp, vertical = 5.dp))
        }
    }
}
