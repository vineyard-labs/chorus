package garden.vayne.chorus.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.data.DualEdit
import garden.vayne.chorus.data.DualOp
import garden.vayne.chorus.data.Duals
import garden.vayne.chorus.data.Duals.Dual
import garden.vayne.chorus.data.Duals.End
import garden.vayne.chorus.data.Lineage
import garden.vayne.chorus.data.Member
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.data.memberName
import garden.vayne.chorus.designsystem.LocalChorusPalette
import garden.vayne.chorus.designsystem.R
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

/*
 * Duals (IDENTITY §5.4.1, slice D1c; web: DualSheet.svelte, DualSwap.svelte): making, changing and
 * ending one, and "⇄" beside the alternate a list or a front shows. Nothing is written before Save,
 * End, Remove or Bring it back; each writes one batch (DualEdit), checked against the rows as they
 * are that moment. The words are the web's (identity-dual-words.md).
 */

/** "⇄ San Tiago" under the one shown: opens the others, so everyone stays reachable. [sub]: the line
 * under a name in the menu; [onPick]: what a name does. A 48 dp target, read as one button. */
@Composable
internal fun DualSwap(name: String, others: List<Member>, sub: ((Member) -> String?)? = null, onPick: (Member) -> Unit) {
    if (others.isEmpty()) return
    val p = LocalChorusPalette.current
    var open by remember { mutableStateOf(false) }
    val said = "${Lineage.andNames(others.map { it.shownName })}, ${if (others.size == 1) "alternate" else "alternates"} of $name"
    Row(Modifier.heightIn(min = 48.dp).widthIn(min = 48.dp).clip(CircleShape).clickable(role = Role.Button) { open = true }
        .clearAndSetSemantics { contentDescription = said; role = Role.Button; onClick { open = true; true } }
        .padding(horizontal = 6.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        Glyph(R.drawable.ic_switch_arrows, p.ink3, 14.dp)
        Text(others[0].shownName + if (others.size > 1) " +${others.size - 1}" else "", color = p.ink3, fontSize = 13.sp,
            maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
    MenuDrawer(open, { open = false }, "$name's alternates") {
        for (m in others) MenuRow(m.shownName, subtitle = sub?.invoke(m), leading = { ChatAvatar(m, 36.dp, label = "") }) { open = false; onPick(m) }
    }
}

private enum class Step { Pick, Settle }

/** Make a dual for [id] ([dual] null), or change, end or remove [dual]. */
@Composable
internal fun DualSheet(chorus: Chorus, model: Model, id: String, dual: Dual?, onClose: () -> Unit) {
    val p = LocalChorusPalette.current
    val scope = rememberCoroutineScope()
    val start = remember { dual }
    val duals = model.duals
    fun name(m: String) = model.memberName(m)
    fun endName(e: End) = Duals.endName(e, ::name)
    var step by remember { mutableStateOf(if (start == null) Step.Pick else Step.Settle) }
    var picked by remember { mutableStateOf(emptyList<String>()) }
    var removed by remember { mutableStateOf(emptyList<String>()) }
    var usual by remember { mutableStateOf(start?.let { s -> (s.ends.firstOrNull { s.members.firstOrNull() in it.now } ?: s.ends[0]).id } ?: id) }
    // what Back from "Add an alternate" puts back
    var before by remember { mutableStateOf<Triple<List<String>, List<String>, String>?>(null) }
    var share by remember { mutableStateOf(true) }
    var given by remember { mutableStateOf<Long?>(null) }
    var more by remember { mutableStateOf(false) }
    var later by remember { mutableStateOf(false) }
    var picking by remember { mutableStateOf(false) }
    var ending by remember { mutableStateOf(false) }
    var removing by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }

    // who is in it: what it had, whoever was picked, and the alternates they already had
    val joined = picked.flatMap { duals?.of(it).orEmpty() }.distinctBy { it.id }.filter { it.id != start?.id }
    val from = listOfNotNull(start) + joined
    val ends = run {
        val out = start?.ends?.toMutableList() ?: mutableListOf(End(id, listOf(id)))
        fun here(now: List<String>) = now.isNotEmpty() && now.all { m -> out.any { m in it.now } }
        for (e in joined.flatMap { it.ends }) if (!here(e.now) && out.none { it.id == e.id }) out += e
        for (m in picked) if (!here(listOf(m))) out += End(m, listOf(m))
        out.filter { it.id !in removed }
    }
    fun showable(e: End) = e.now.isNotEmpty() && !e.twin
    val first = ends.firstOrNull { it.id == usual && showable(it) } ?: ends.firstOrNull(::showable) ?: ends.firstOrNull()
    val ordered = listOfNotNull(first) + ends.filter { it != first }
    val everyone = ends.filter { !it.twin }.map(::endName)
    val change = if (ordered.size < 2) DualEdit.Change.NONE else DualEdit.changeOf(from, ordered.map { it.id })
    val already = joined.filter { d -> picked.any { it in d.members } }
    val active = ends.flatMap { it.now }.distinct()
    val offer = DualEdit.subsystemOffer(model, active, if (start != null) picked else active)
    val together = DualEdit.shareOne(model, active)

    fun write(problem: (Duals?) -> String?, plan: (DualEdit.Writer) -> List<DualOp>) {
        if (busy) return
        busy = true; error = null
        scope.launch {
            try { chorus.saveDual(problem, plan); onClose() }
            catch (e: CancellationException) { throw e }
            catch (e: Exception) { error = e.message ?: DualEdit.CHANGED }
            finally { busy = false }
        }
    }
    /** The sheet's own rows, and nobody named in it has gained a dual meanwhile. */
    fun stale(latest: Duals?): String? = DualEdit.changedSince(latest, from)
        ?: DualEdit.CHANGED.takeIf { latest?.newSince(active, from) == true }
    fun settle() {
        error = when {
            start == null && picked.isEmpty() -> DualEdit.PICK_ONE
            ends.size > DualEdit.MAX_ENDS -> DualEdit.TOO_MANY
            ends.size < 2 -> DualEdit.PICK_ONE
            else -> null
        }
        if (error == null) { step = Step.Settle; before = null }
    }
    fun back() {
        error = null
        when {
            step == Step.Settle && start == null -> step = Step.Pick
            step == Step.Pick && start != null -> {
                before?.let { (a, b, c) -> picked = a; removed = b; usual = c }
                before = null
                step = Step.Settle
            }
            else -> onClose()
        }
    }
    fun takeOut(e: End) {
        picked = picked - e.id
        if (start?.ends?.any { it.id == e.id } == true || joined.any { d -> d.ends.any { it.id == e.id } }) removed = removed + e.id
    }
    fun save() {
        val now = System.currentTimeMillis()
        if (ordered.size < 2) { error = DualEdit.PICK_ONE; return }
        given?.let { at -> DualEdit.dateProblem(at, if (change == DualEdit.Change.REPLACE) from else emptyList(), now) }?.let { error = it; return }
        val draft = DualEdit.Draft(from, ordered.map { it.id }, given, given ?: now,
            (offer as? DualEdit.Offer.Share)?.takeIf { share && it.members.isNotEmpty() }?.let { DualEdit.Share(it.group, it.members) })
        write(::stale) { DualEdit.write(it, draft) }
    }

    val title = if (start != null) "Dual of ${Lineage.andNames(start.ends.filter { !it.twin }.map(::endName))}" else "${name(id)}'s dual"
    Drawer({ if (!busy) onClose() }, title, if (step == Step.Pick) "Who are the alternates?" else null, dismissible = !busy, footer = {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            DrawerButton(if (step == Step.Pick) (if (start != null) "Back" else "Cancel") else if (start != null) "Cancel" else "Back",
                ::back, ButtonKind.Quiet, enabled = !busy, modifier = Modifier.weight(1f))
            if (step == Step.Pick) DrawerButton("Next", ::settle, modifier = Modifier.weight(2f))
            else DrawerButton("Save", ::save, busy = busy, modifier = Modifier.weight(2f))
        }
    }) {
        if (step == Step.Pick) {
            val taken = if (start != null) ends.filter { it.id !in picked }.flatMap { it.now }.toSet() else setOf(id)
            val account = chorus.device?.accountId
            val choices = model.ownMembers.filter { !it.archived && it.id !in taken && (it.createdByAccountId == null || it.createdByAccountId == account) }
            FormCard {
                for (m in choices) {
                    val on = m.id in picked
                    val others = duals?.of(m.id).orEmpty().flatMap { it.members }.filter { it != m.id }.distinct()
                    Row(Modifier.fillMaxWidth().heightIn(min = 52.dp).toggleable(on, role = Role.Checkbox) {
                        picked = if (on) picked - m.id else picked + m.id
                        removed = removed - m.id; error = null
                    }.padding(horizontal = 12.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        CheckMark(on)
                        ChatAvatar(m, 36.dp, label = "")
                        Column(Modifier.weight(1f)) {
                            Text(m.shownName, color = p.ink, fontSize = 15.sp)
                            if (others.isNotEmpty()) Text("Dual of ${Lineage.andNames(others.map(::name))}", color = p.ink3, fontSize = 13.sp)
                        }
                    }
                }
            }
        } else {
            Text("Lists and the front card show one of them: whoever is fronting, or else the one usually shown. History always shows who it really was.",
                color = p.ink3, fontSize = 13.sp, lineHeight = 18.sp)
            if (already.isNotEmpty()) {
                val who = picked.filter { m -> already.any { m in it.members } }
                val others = already.flatMap { it.members }.distinct().filter { it !in who }
                FormNote(DualEdit.alreadyText(who.map(::name), others.map(::name), ends.size), R.drawable.ic_switch_arrows)
            }
            SectionLabel("Usually shown")
            FormCard {
                ends.forEachIndexed { i, e ->
                    if (i > 0) FormDivider()
                    val m = model.member(e.now.firstOrNull() ?: e.id)
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Row(Modifier.weight(1f).heightIn(min = 52.dp).selectable(e == first, enabled = showable(e), role = Role.RadioButton) { usual = e.id }
                            .padding(horizontal = 12.dp, vertical = 6.dp), verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                            if (m != null) ChatAvatar(m, 36.dp, label = "")
                            Column(Modifier.weight(1f)) {
                                Text(endName(e), color = if (showable(e)) p.ink else p.ink3, fontSize = 15.sp)
                                Duals.endNote(e, ::name) { model.member(it)?.archived == true }?.let { Text(it, color = p.ink3, fontSize = 12.sp) }
                            }
                            Radio(e == first)
                        }
                        val removable = ends.size > 2 && (start != null || e.id != id)
                        if (removable) BarIcon(R.drawable.ic_close, "Take ${endName(e)} out of the dual", p.ink3, 18.dp) { takeOut(e) }
                    }
                }
            }
            if (start != null) MenuRow("Add an alternate", R.drawable.ic_plus_circle) {
                error = null; before = Triple(picked, removed, usual); step = Step.Pick
            }
            when (offer) {
                is DualEdit.Offer.Share -> {
                    if (offer.members.isNotEmpty()) FormCard { ToggleRow(DualEdit.sharesText(offer.members.map(::name), name(offer.owner)), share) { share = it } }
                    for (m in offer.blocked) Text("${name(m)} can't share ${name(offer.owner)}'s subsystem: ${name(m)} is inside someone in it.",
                        color = p.ink3, fontSize = 13.sp, lineHeight = 18.sp)
                }
                DualEdit.Offer.Several -> Text("Each keeps their own subsystem.", color = p.ink3, fontSize = 13.sp, lineHeight = 18.sp)
                null -> {}
            }
            if (change == DualEdit.Change.NEW || change == DualEdit.Change.REPLACE) {
                DrawerButton("More", { more = !more }, ButtonKind.Neutral)
                if (more) {
                    val label = if (change == DualEdit.Change.NEW) "Since" else "Changes on"
                    FormCard { FormValueRow(label, given?.let { remapDate(it, true) } ?: "Not set") { picking = true } }
                    Text(if (change == DualEdit.Change.NEW) "Leave it empty if they always were." else "Leave it empty for now.", color = p.ink3, fontSize = 13.sp)
                    if (given != null) MenuRow("Clear", R.drawable.ic_close) { given = null }
                }
            }
            DrawerButton("Coming in a later update", { later = !later }, ButtonKind.Neutral)
            if (later) Text(DualEdit.laterText(everyone), color = p.ink3, fontSize = 13.sp, lineHeight = 18.sp)
            if (start != null) {
                FormDivider()
                MenuRow("End this dual", R.drawable.ic_clock) { error = null; ending = true }
                MenuRow("Remove it, it was a mistake", R.drawable.ic_delete, danger = true) { error = null; removing = true }
            }
            if (change == DualEdit.Change.REPLACE) Text(DualEdit.replaceText(everyone, given), color = p.ink, fontSize = 15.sp, lineHeight = 21.sp)
        }
        if (error != null && !ending && !removing) Text(error.orEmpty(), color = p.danger, fontSize = 15.sp)
    }
    if (picking) DateTimeDrawer(given ?: System.currentTimeMillis(), { given = it; picking = false }, { picking = false },
        if (change == DualEdit.Change.NEW) "Since" else "Changes on", latest = System.currentTimeMillis())
    if (ending && start != null) EndDual(model, start, together, busy, error, { ending = false; error = null }) { at ->
        val now = System.currentTimeMillis()
        val wrong = DualEdit.dateProblem(at ?: now, listOf(start), now)
        if (wrong != null) error = wrong
        else write({ DualEdit.changedSince(it, listOf(start)) }) { DualEdit.end(it, start, at ?: now) }
    }
    if (removing && start != null) RemoveDual(model, start, busy, error, { removing = false; error = null }) { back ->
        write({ DualEdit.changedSince(it, listOf(start) + back) ?: DualEdit.blockedBy(it, back, start.until, start, ::name) }) { DualEdit.remove(it, start, back) }
    }
}

/** "End this dual?": dated, or now. */
@Composable
private fun EndDual(model: Model, d: Dual, together: Boolean, busy: Boolean, error: String?, onDismiss: () -> Unit, onEnd: (Long?) -> Unit) {
    val p = LocalChorusPalette.current
    var at by remember { mutableStateOf<Long?>(null) }
    var picking by remember { mutableStateOf(false) }
    val who = Lineage.andNames(d.ends.filter { !it.twin }.map { Duals.endName(it, model::memberName) })
    ConfirmDrawer("End this dual?", "$who are listed separately again. That they were a dual until then stays in their records." +
        if (together) " They still share a subsystem." else "", "End dual", { onEnd(at) }, onDismiss, busy = busy, icon = R.drawable.ic_clock) {
        SectionLabel("Ended on")
        FormCard { FormValueRow("Ended on", at?.let { remapDate(it, true) } ?: "Not set") { picking = true } }
        Text("Leave it empty for now.", color = p.ink3, fontSize = 13.sp)
        if (error != null) Text(error, color = p.danger, fontSize = 15.sp)
    }
    if (picking) DateTimeDrawer(at ?: System.currentTimeMillis(), { at = it; picking = false }, { picking = false }, "Ended on",
        latest = System.currentTimeMillis())
}

/** "Remove this dual?", with the duals it took the place of, ticked, to bring back. */
@Composable
private fun RemoveDual(model: Model, d: Dual, busy: Boolean, error: String?, onDismiss: () -> Unit, onRemove: (List<Dual>) -> Unit) {
    val p = LocalChorusPalette.current
    val earlier = remember(d) { model.duals?.before(d).orEmpty() }
    var kept by remember { mutableStateOf(earlier.map { it.id }.toSet()) }
    ConfirmDrawer("Remove this dual?", "It goes as if it was never recorded. Their switches, posts and messages don't change.", "Remove",
        { onRemove(earlier.filter { it.id in kept }) }, onDismiss, danger = true, busy = busy) {
        for (b in earlier) FormCard {
            ToggleRow("Bring back the dual of ${Lineage.andNames(b.ends.filter { !it.twin }.map { Duals.endName(it, model::memberName) })}", b.id in kept) {
                kept = if (it) kept + b.id else kept - b.id
            }
        }
        if (error != null) Text(error, color = p.danger, fontSize = 15.sp)
    }
}

/**
 * The member page's duals (IDENTITY §5.4.1): one line per dual naming the others, with since when
 * each has been an alternate, and under "Ended" those who stopped. [onEdit] opens the sheet.
 */
@Composable
internal fun DualLines(chorus: Chorus, model: Model, member: Member, onEdit: (Dual) -> Unit) {
    val p = LocalChorusPalette.current
    val duals = model.duals ?: return
    val scope = rememberCoroutineScope()
    fun name(m: String) = model.memberName(m)
    fun endName(e: End) = Duals.endName(e, ::name)
    var showEnded by remember { mutableStateOf(false) }
    var past by remember { mutableStateOf<Duals.Past?>(null) }
    var forgetting by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    fun write(problem: (Duals?) -> String?, plan: (DualEdit.Writer) -> List<DualOp>) {
        if (busy) return
        busy = true; error = null
        scope.launch {
            try { chorus.saveDual(problem, plan); past = null; forgetting = false }
            catch (e: CancellationException) { throw e }
            catch (e: Exception) { error = e.message ?: DualEdit.CHANGED }
            finally { busy = false }
        }
    }
    @Composable fun Line(title: String, lines: List<String>, ended: Boolean, label: String?, onClick: (() -> Unit)?) {
        Row(Modifier.fillMaxWidth().then(if (onClick != null) Modifier.clickable(role = Role.Button, onClickLabel = label, onClick = onClick) else Modifier)
            .padding(horizontal = 16.dp, vertical = 12.dp), horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(title, color = p.ink, fontSize = 16.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold)
                Text("Dual", color = if (ended) p.ink else p.accent, fontSize = 12.sp, fontWeight = androidx.compose.ui.text.font.FontWeight.Medium,
                    modifier = Modifier.clip(CircleShape).background(if (ended) p.surface3 else p.accentSoft).padding(horizontal = 10.dp, vertical = 4.dp))
                for (l in lines) Text(l, color = p.ink3, fontSize = 13.sp, lineHeight = 18.sp)
            }
            if (onClick != null) Glyph(R.drawable.ic_more_vert, p.ink3, 18.dp)
        }
        androidx.compose.material3.HorizontalDivider(color = p.line, thickness = .5.dp)
    }
    for (d in duals.of(member.id)) {
        val with = duals.with(d, member.id)
        val title = Lineage.andNames(with.map { endName(it.end) })
        val lines = ArrayList<String>()
        if (with.map { it.since }.distinct().size == 1) with.firstOrNull()?.since?.let { lines += "since ${Lineage.date(it)}" }
        else for (w in with) lines += endName(w.end) + (w.since?.let { ", since ${Lineage.date(it)}" } ?: "")
        for (w in with) if (w.end.twin) lines += "${name(w.end.id)} reads as ${Lineage.andNames(w.end.now.map(::name))} now"
        val resting = with.filter { it.end.now.isEmpty() && model.member(it.end.id)?.archived == true }.map { name(it.end.id) }
        if (resting.isNotEmpty()) lines += "${Lineage.andNames(resting)} ${if (resting.size == 1) "is" else "are"} archived"
        Line(title, lines, false, "Edit the dual with $title") { onEdit(d) }
    }
    val ended = duals.past(member.id)
    if (ended.isNotEmpty()) {
        MenuRow("Ended", R.drawable.ic_chevron_down) { showEnded = !showEnded }
        if (showEnded) for (e in ended) {
            val title = Lineage.andNames(e.who.map { endName(it.end) })
            fun span(since: Long?) = if (since == null) "until ${Lineage.date(e.until)}" else "${Lineage.date(since)} to ${Lineage.date(e.until)}"
            val lines = if (e.who.map { it.since }.distinct().size == 1) listOf(span(e.who[0].since))
                else e.who.map { "${endName(it.end)}, ${span(it.since)}" }
            Line(title, lines, true, "Edit the ended dual with $title", if (e.wentOn) null else ({ error = null; past = e }))
        }
    }
    past?.let { e ->
        val title = Lineage.andNames(e.who.map { endName(it.end) })
        if (!forgetting) MenuDrawer(true, { past = null }, "Dual with $title", "until ${Lineage.date(e.until)}") {
            MenuRow("Bring it back", R.drawable.ic_restore, "As if it had not ended", enabled = !busy) {
                write({ DualEdit.changedSince(it, listOf(e.dual)) ?: DualEdit.blockedBy(it, listOf(e.dual), null, null, ::name) }) { DualEdit.revive(it, e.dual) }
            }
            MenuRow("Remove it, it was a mistake", R.drawable.ic_delete, danger = true, enabled = !busy) { forgetting = true }
            if (error != null) Text(error.orEmpty(), color = p.danger, fontSize = 15.sp, modifier = Modifier.padding(12.dp))
        }
        else RemoveDual(model, e.dual, busy, error, { past = null; forgetting = false; error = null }) { back ->
            write({ DualEdit.changedSince(it, listOf(e.dual) + back) ?: DualEdit.blockedBy(it, back, e.dual.until, e.dual, ::name) }) { DualEdit.remove(it, e.dual, back) }
        }
    }
}
