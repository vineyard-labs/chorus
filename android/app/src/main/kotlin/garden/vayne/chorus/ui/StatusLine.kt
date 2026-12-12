package garden.vayne.chorus.ui

import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.data.FrontingDisplay
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.designsystem.LocalChorusPalette

/**
 * The status line beside a name (IDENTITY §5.9, slice I1): each of our members' state note that still shows,
 * by member id. The label and the clear-on-leave rule are [FrontingDisplay.statusLines]'s; this only supplies
 * when each member last stopped fronting, over all of our fronts together, so every screen gives one answer for
 * a member (D-527). Worked out off the main thread and once per front change, never per row ([Chorus.lastLeaves]).
 * Ours only: [Model.accountPrefs] holds this account's states, so a friend's member never gets a line from here.
 */
@Composable
fun rememberStatusLines(chorus: Chorus, model: Model): Map<String, String> {
    val statuses = model.accountPrefs.memberStatus
    val revision by chorus.frontHistoryRevision.collectAsState()
    val configured = model.namedFronts != null
    val clears = statuses.values.any { it.clearOnLeave } // the history is read only for a state that could have cleared
    val named by produceState<Map<String, Long>?>(null, revision, configured, clears) {
        value = if (configured && clears) runCatching { chorus.lastLeaves() }.getOrNull() else null
    }
    val legacy = remember(model.frontIntervals, configured, clears) {
        if (configured || !clears) null
        else FrontingDisplay.lastLeaves(model.frontIntervals.filter { it.subjectType == "member" }.map { Triple(it.subjectId, it.startAt, it.endAt) })
    }
    val left = if (configured) named else legacy
    return remember(statuses, model.states, left) { FrontingDisplay.statusLines(statuses, model.states, left) }
}

/** The status line as one quiet, ellipsised line; nothing at all when there is none. */
@Composable
fun StatusLineText(text: String?, modifier: Modifier = Modifier, fontSize: TextUnit = 12.sp, style: TextStyle = TextStyle.Default,
    textAlign: TextAlign? = null) {
    if (text == null) return
    val p = LocalChorusPalette.current
    Text(text, color = p.ink3, fontSize = fontSize, lineHeight = (fontSize.value + 4).sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
        style = style, textAlign = textAlign, modifier = modifier.semantics { contentDescription = "Status: $text" })
}
