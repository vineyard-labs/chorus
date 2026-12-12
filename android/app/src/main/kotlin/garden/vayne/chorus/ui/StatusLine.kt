package garden.vayne.chorus.ui

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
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
 * by member id, as it reads in [frontId]'s front (Body's by default). The label and the clear-on-leave rule
 * are [FrontingDisplay.statusLineFor]'s; this only supplies the stretch each member has been in the front
 * ([rememberSince]). Ours only: [Model.accountPrefs] holds this account's states, so a friend's member never
 * gets a line from here.
 */
@Composable
fun rememberStatusLines(chorus: Chorus, model: Model, frontId: String? = null): Map<String, String> {
    val id = frontId ?: model.namedFronts?.bodyId?.takeIf { it.isNotEmpty() } ?: chorus.device?.accountId.orEmpty()
    val since = rememberSince(chorus, model, id)
    return remember(model.accountPrefs.memberStatus, model.states, since) {
        FrontingDisplay.statusLines(model.accountPrefs.memberStatus, model.states, since)
    }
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
