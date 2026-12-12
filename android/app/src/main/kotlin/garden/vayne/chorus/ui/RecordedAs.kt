package garden.vayne.chorus.ui

import androidx.compose.foundation.clickable
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.data.Byline
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.data.memberName
import garden.vayne.chorus.designsystem.LocalChorusPalette

/** Opens a member's profile from anywhere; null where there is nowhere to open it. */
internal val LocalOpenProfile = staticCompositionLocalOf<((String) -> Unit)?> { null }

/** Opens Members › Remap at one remap. Null until the remap screen is here to open (slice I3c). */
internal val LocalOpenRemap = staticCompositionLocalOf<((String) -> Unit)?> { null }

/** "recorded as Wren", small, under a name that reads as someone else (IDENTITY §4.2, §13.1). A tap
 * opens the recorded member; with several, a choice of whom. */
@Composable
internal fun RecordedAs(by: Byline, model: Model, modifier: Modifier = Modifier, open: ((String) -> Unit)? = LocalOpenProfile.current) {
    val p = LocalChorusPalette.current
    var choosing by remember { mutableStateOf(false) }
    Text(by.note(model::memberName), color = p.ink3, fontSize = 12.sp, lineHeight = 16.sp,
        modifier = if (open == null) modifier else modifier.clickable(role = Role.Button, onClickLabel = "Open profile") {
            if (by.recorded.size > 1) choosing = true else open(by.recorded.single())
        })
    if (open != null) MenuDrawer(choosing, { choosing = false }, "Open a profile") {
        by.recorded.forEach { id ->
            MenuRow(model.memberName(id), leading = { model.member(id)?.let { ChatAvatar(it, 36.dp) } }) { choosing = false; open(id) }
        }
    }
}
