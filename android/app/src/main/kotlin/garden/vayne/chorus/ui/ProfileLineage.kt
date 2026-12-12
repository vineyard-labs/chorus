package garden.vayne.chorus.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.data.memberName
import garden.vayne.chorus.designsystem.LocalChorusPalette
import garden.vayne.chorus.designsystem.R

/** The profile's Lineage (IDENTITY §4.2, slice I3e), folded under More: what each remap did to this
 * member, oldest first, each opening that remap ([LocalOpenRemap]). Nothing at all without one. */
@Composable
internal fun ProfileLineage(model: Model, memberId: String) {
    val lines = remember(model.lineage, model.members, memberId) { model.lineage?.lines(memberId, model::memberName).orEmpty() }
    if (lines.isEmpty()) return
    val p = LocalChorusPalette.current
    val open = LocalOpenRemap.current
    var shown by rememberSaveable(memberId) { mutableStateOf(false) }
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(Modifier.fillMaxWidth().clickable(role = Role.Button) { shown = !shown }.semantics { stateDescription = if (shown) "Expanded" else "Collapsed" }
            .heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically) {
            Text("More", color = p.ink2, fontSize = 14.sp, fontWeight = FontWeight.SemiBold, modifier = Modifier.weight(1f))
            Glyph(R.drawable.ic_chevron_down, p.ink3, 18.dp, modifier = Modifier.rotate(if (shown) 180f else 0f))
        }
        if (!shown) return@Column
        SectionLabel("Lineage")
        FormCard {
            lines.forEachIndexed { i, (remap, text) ->
                if (i > 0) FormDivider()
                Row(Modifier.fillMaxWidth().then(if (open == null) Modifier else Modifier.clickable(role = Role.Button, onClickLabel = "Open remap") { open(remap) })
                    .heightIn(min = 48.dp).padding(horizontal = 14.dp, vertical = 10.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text(text, color = p.ink, fontSize = 15.sp, lineHeight = 20.sp, modifier = Modifier.weight(1f))
                    if (open != null) Glyph(R.drawable.ic_chevron_right, p.ink3, 18.dp)
                }
            }
        }
    }
}

/** "dormant since 1 Dec 2026", quiet, under the status line: apart from it, and both can show. */
@Composable
internal fun LineageMarker(model: Model, memberId: String, fontSize: TextUnit, style: TextStyle = TextStyle.Default) {
    val text = model.lineage?.marker(memberId) ?: return
    Text(text, color = LocalChorusPalette.current.ink3, fontSize = fontSize, lineHeight = (fontSize.value + 4).sp, maxLines = 1,
        overflow = TextOverflow.Ellipsis, style = style)
}
