package garden.vayne.chorus.ui

import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.data.FrontScene
import garden.vayne.chorus.data.HeldAsk
import garden.vayne.chorus.data.HeldAsked
import garden.vayne.chorus.data.HeldPick
import garden.vayne.chorus.data.HeldPlace
import garden.vayne.chorus.data.HeldUi
import garden.vayne.chorus.data.HeldWords
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.designsystem.LocalChorusPalette

/** "Place this change" (IDENTITY §8.5): who each of them was, with whoever they are now picked already. */
@Composable
internal fun PlaceHeldDrawer(ask: HeldAsk.Place, words: HeldWords, model: Model, account: String, choose: (HeldAsk) -> Unit, cancel: () -> Unit, confirm: () -> Unit) {
    val p = LocalChorusPalette.current
    val placing = ask.card.placing ?: return
    val problem = HeldPlace.problem(placing, ask.picks)
    val primary = HeldPlace.primary(placing, ask.picks)
    fun picked(next: Map<String, List<HeldPick>>) = choose(ask.copy(picks = next))
    Drawer(cancel, HeldUi.PLACE, footer = {
        problem?.let { Text(it, color = p.ink2, fontSize = 14.sp, lineHeight = 19.sp, modifier = Modifier.padding(horizontal = 4.dp).semantics { liveRegion = LiveRegionMode.Polite }) }
        DrawerButton(HeldUi.PLACE, confirm, enabled = problem == null)
        DrawerButton("Cancel", cancel, ButtonKind.Quiet)
    }) {
        RemapText(ask.card.title, strong = true)
        Text(ask.card.meta, color = p.ink3, fontSize = 13.sp, lineHeight = 18.sp)
        if (placing.ask.isEmpty()) RemapText("There is no one to pick. It goes into your history as it reads here.")
        placing.ask.forEach { a -> key(a.member) {
            WhoWas(a, ask.picks[a.member].orEmpty(), words, model, account, HeldPlace.layered(placing), primary,
                toggle = { id, rows -> picked(HeldPlace.toggle(placing, ask.picks, a.member, id, rows)) },
                onLayer = { id, layer -> picked(HeldPlace.onLayer(ask.picks, a.member, id, layer)) },
                leave = { picked(ask.picks + (a.member to emptyList())) })
        } }
        val kept = HeldPlace.kept(placing)
        if (kept.isNotEmpty() && placing.ask.isNotEmpty()) {
            Heading("Stays as it is")
            kept.forEach { RemapText("${words.subject(it.type, it.id)} (${words.layer(it.layer)})${if (it.type to it.id == primary) " · ${HeldUi.PRIMARY}" else ""}") }
        }
    }
}

@Composable
private fun Heading(text: String) = Text(text, color = LocalChorusPalette.current.accent, fontSize = 13.sp, lineHeight = 18.sp, fontWeight = FontWeight.SemiBold,
    modifier = Modifier.semantics { heading() }.padding(top = 6.dp))

@Composable
private fun WhoWas(asked: HeldAsked, picks: List<HeldPick>, words: HeldWords, model: Model, account: String, layered: Boolean,
    primary: Pair<String, String>?, toggle: (String, List<String>) -> Unit, onLayer: (String, String) -> Unit, leave: () -> Unit) {
    val p = LocalChorusPalette.current
    val who = words.name(asked.member)
    // those picked beside them keep their row when they are unticked, while the sheet is open
    var others by remember { mutableStateOf(picks.map { it.member } - asked.ids.toSet()) }
    var picking by remember { mutableStateOf(false) }
    var layerOf by remember { mutableStateOf<HeldPick?>(null) }
    val layers = FrontScene.layers(model)
    val rows = asked.ids + others
    Heading("Who was $who?")
    Text(HeldUi.recorded(asked, words), color = p.ink2, fontSize = 14.sp, lineHeight = 19.sp)
    FormCard {
        rows.forEach { id -> key(id) {
            val pick = picks.firstOrNull { it.member == id }
            val name = words.name(id)
            RemapOption(name, pick != null, HeldUi.PRIMARY.takeIf { pick != null && primary == "member" to id }, multiple = true) { toggle(id, rows) }
            if (pick != null && layered && layers.size > 1) ChoiceField("Layer of $name", words.layer(pick.layer), Modifier.padding(start = 12.dp, end = 12.dp, bottom = 10.dp)) { layerOf = pick }
        } }
        if (asked.ended) RemapOption("Leave $who out", picks.isEmpty(), choose = leave)
    }
    DrawerButton("Someone else", { picking = true }, ButtonKind.Neutral)
    if (picking) PickSubjects(model, account, rows.mapTo(HashSet()) { "member" to it }, membersOnly = true) { s ->
        picking = false
        if (s != null) { others = others + s.id; toggle(s.id, rows + s.id) }
    }
    layerOf?.let { pick ->
        ChoiceDrawer(true, "Where ${words.name(pick.member)} was", layers, layers.firstOrNull { it.id == pick.layer }, { it.name },
            { onLayer(pick.member, it.id); layerOf = null }, { layerOf = null })
    }
}
