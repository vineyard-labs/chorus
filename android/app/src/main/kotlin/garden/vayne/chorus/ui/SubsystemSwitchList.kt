package garden.vayne.chorus.ui

import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.data.LocalRelationships
import garden.vayne.chorus.data.Member
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.data.RelationMore
import garden.vayne.chorus.data.SubsystemSwitches
import garden.vayne.chorus.data.SubsystemSwitches.Flip
import garden.vayne.chorus.data.SubsystemSwitches.Link
import garden.vayne.chorus.designsystem.LocalChorusPalette
import kotlinx.coroutines.launch

/** The subsystem sheet's Advanced › More (IDENTITY §5.6). Without both capabilities the sheet has no Advanced at all. */
@Composable
internal fun SubsystemAdvanced(chorus: Chorus, model: Model, member: Member) {
    val caps by chorus.capabilities.collectAsState()
    if (!caps.mayWrite("ident1") || !caps.mayWrite("ident4")) return
    var open by rememberSaveable(member.id) { mutableStateOf(false) }
    DrawerButton("Advanced", { open = !open }, ButtonKind.Quiet)
    if (!open) return
    SectionLabel("More")
    SubsystemSwitchList(chorus, model, member)
}

/**
 * What [member] being a subsystem does. Opening it writes nothing. A tap is written at once, except the first one that
 * would leave one of our devices behind: that is said first, and it waits for Save with any taps after it.
 */
@Composable
private fun SubsystemSwitchList(chorus: Chorus, model: Model, member: Member) {
    val account = model.viewerAccountId ?: return
    val projection = model.identityProjection ?: model.authorshipProjection ?: return
    var asOf by remember { mutableLongStateOf(0L) }
    val view = remember(model, member.id, asOf) {
        SubsystemSwitches.view(projection, account, member.id, maxOf(asOf, System.currentTimeMillis()))
    } ?: return
    val devices = rememberReviewSnapshot(chorus)
    val palette = LocalChorusPalette.current
    val actions = rememberCoroutineScope()
    val group = (view.link as? Link.Group)?.id
    // Taps not in the model yet: on their way, or not agreed to. They and their question are for [group]: another one, or
    // none that can be turned, and they are forgotten, also when the link comes back.
    var waiting by remember(account, member.id, group) { mutableStateOf(emptyList<Flip>()) }
    // those of them that are on their way: they can't be taken back
    var sent by remember(account, member.id, group) { mutableStateOf(emptySet<Flip>()) }
    // shown until Save or Cancel; [ask] also after a write that failed
    var warnings by remember(account, member.id, group) { mutableStateOf(emptyList<String>()) }
    var ask by remember(account, member.id, group) { mutableStateOf(false) }
    var error by remember(account, member.id, group) { mutableStateOf<String?>(null) }
    var opened by remember(member.id) { mutableStateOf<Link.Relationship?>(null) }
    val latest by rememberUpdatedState(view.on)
    val on = waiting.fold(view.on) { state, flip -> flip.apply(state) }

    fun clear() { waiting = emptyList(); warnings = emptyList(); ask = false; error = null }
    fun settle() { waiting = SubsystemSwitches.settled(latest, waiting, sent) }
    fun send(flips: List<Flip>, accepted: Boolean) {
        val review = devices ?: return
        val to = group ?: return
        sent = sent + flips
        val result = chorus.turnSubsystemSwitches(account, member.id, to, flips, review.me, review.token, accepted)
        actions.launch {
            val answer = result.await()
            sent = sent - flips.toSet()
            answer.onSuccess { lines ->
                if (lines.isEmpty()) waiting = SubsystemSwitches.after(waiting, flips.toSet()) else settle()
                if (waiting.isEmpty()) clear() else if (lines.isNotEmpty()) { warnings = lines; ask = true }
            }.onFailure {
                // the link or the account is another one now: the sheet shows which, and nothing was written
                if (it.message == SubsystemSwitches.CHANGED) { clear(); asOf = System.currentTimeMillis() }
                else { error = it.message ?: "Could not change ${member.shownName}. Try again."; ask = true }
            }
        }
    }
    fun tap(flip: Flip) {
        if (group == null) return
        error = null
        val unsent = ask || devices == null
        waiting = waiting + flip
        if (!unsent) send(listOf(flip), false)
        // tapped back again before anything was written
        else { settle(); if (waiting.isEmpty()) clear() }
    }
    // taps made before the devices were known
    LaunchedEffect(devices) { if (devices != null && waiting.isNotEmpty() && !ask) send(waiting, false) }

    val deciding = view.link as? Link.Relationship
    val other = remember(model, deciding) { deciding?.let { it.group ?: LocalRelationships.deciding(model, it, member.id)?.name } } ?: "someone"
    SubsystemSwitches.blocked(view.link, member.shownName, SubsystemSwitches.groupName(projection, account, member.id), other)?.let { FormNote(it) }
    if (deciding != null && !deciding.removed) DrawerButton("Open relationship", { opened = deciding }, ButtonKind.Neutral)
    FormCard {
        SubsystemSwitches.all.forEachIndexed { i, s ->
            if (i > 0) FormDivider()
            val label = s.label(member.shownName)
            if (!s.list) ToggleRow(label, s.isOn(on), enabled = group != null) { tap(Flip(s, it)) }
            else {
                Text(label, color = palette.ink, fontSize = 15.sp, lineHeight = 20.sp,
                    modifier = Modifier.padding(start = 16.dp, end = 16.dp, top = 12.dp).semantics { heading() })
                for (slot in s.slots) ToggleRow(RelationMore.purposes.getValue(slot.purpose!!), slot in on, enabled = group != null) { tap(Flip(s, mapOf(slot to it))) }
            }
        }
    }
    if (ask || (devices == null && waiting.isNotEmpty())) {
        for (line in warnings) Text(line, color = palette.warn)
        error?.let { FormNote(it, warning = true) }
        DrawerButton("Save", { settle(); warnings = emptyList(); ask = false; error = null; send(waiting, true) }, enabled = ask && group != null)
        DrawerButton("Cancel", { clear() }, ButtonKind.Quiet)
    }
    opened?.let { link -> DecidingRelationship(chorus, model, member.id, link) { opened = null } }
}
