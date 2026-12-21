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
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.platform.LocalView
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.data.DualDraft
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
    // the draft holds the duals that came along as they were at Next and the picker snapshot
    // (without usual), so Back restores picks/removals without resetting "Usually shown"
    var draft by remember { mutableStateOf(DualDraft.of(start, id)) }
    var picked by remember { mutableStateOf(emptyList<String>()) }
    var share by remember { mutableStateOf(true) }
    var given by remember { mutableStateOf<Long?>(null) }
    var more by remember { mutableStateOf(false) }
    var picking by remember { mutableStateOf(false) }
    var ending by remember { mutableStateOf(false) }
    var removing by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }

    // who is in it: every stored end it keeps, the duals it takes the place of, and who was picked
    val ends = draft.ends
    val from = draft.from
    val first = draft.first
    val ordered = draft.ordered
    fun showable(e: End) = DualDraft.showable(e)
    val everyone = ends.filter { !it.twin }.map(::endName)
    val change = if (ordered.size < 2) DualEdit.Change.NONE else DualEdit.changeOf(from, ordered.map { it.id })
    val active = draft.active
    val already = draft.brought.filter { it in active }
    val before = remember { start?.members.orEmpty().toSet() }
    val offer = DualEdit.subsystemOffer(model, active, if (start != null) active.filter { it !in before } else active)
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
    fun settle() {
        val next = draft.settle(picked, duals)
        error = next.error
        next.draft?.let { draft = it; step = Step.Settle }
    }
    fun addMore() { error = null; draft = draft.keep(); picked = emptyList(); step = Step.Pick }
    fun back() {
        error = null
        when {
            step == Step.Settle && start == null -> { draft = draft.back(); step = Step.Pick }
            step == Step.Pick && start != null -> { draft = draft.back(); picked = emptyList(); step = Step.Settle }
            else -> onClose()
        }
    }
    val reviewDevices = rememberReviewDevices(chorus)
    val capabilities by chorus.capabilities.collectAsState()
    val canReplace = change != DualEdit.Change.REPLACE || capabilities.mayWrite("ident4")
    fun plannedDraft(now: Long) = DualEdit.Draft(from, ordered.map { it.id }, given, given ?: now,
            (offer as? DualEdit.Offer.Share)?.takeIf { share && it.members.isNotEmpty() }?.let { DualEdit.Share(it.group, it.members) })
    fun save() {
        if (change == DualEdit.Change.REPLACE && !chorus.mayWriteCapability("ident4")) return
        val now = System.currentTimeMillis()
        if (ordered.size < 2) { error = DualEdit.PICK_ONE; return }
        given?.let { at -> DualEdit.dateProblem(at, if (change == DualEdit.Change.REPLACE) from else emptyList(), now) }?.let { error = it; return }
        val held = draft
        val plan = plannedDraft(now)
        write(held::stale) { DualEdit.write(it, plan) }
    }

    val title = if (start != null) "Dual of ${Lineage.andNames(start.ends.filter { !it.twin }.map(::endName))}" else "${name(id)}'s dual"
    Drawer({ if (!busy) onClose() }, title, if (step == Step.Pick) "Who are the alternates?" else null, dismissible = !busy, footer = {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            DrawerButton(if (step == Step.Pick) (if (start != null) "Back" else "Cancel") else if (start != null) "Cancel" else "Back",
                ::back, ButtonKind.Quiet, enabled = !busy, modifier = Modifier.weight(1f))
            if (step == Step.Pick) DrawerButton("Next", ::settle, modifier = Modifier.weight(2f))
            else DrawerButton("Save", ::save, enabled = canReplace, busy = busy, modifier = Modifier.weight(2f))
        }
    }) {
        if (step == Step.Pick) {
            val taken = draft.taken
            val account = chorus.device?.accountId
            val choices = model.ownMembers.filter { !it.archived && it.id !in taken && (it.createdByAccountId == null || it.createdByAccountId == account) }
            FormCard {
                for (m in choices) {
                    val on = m.id in picked
                    val others = duals?.of(m.id).orEmpty().flatMap { it.members }.filter { it != m.id }.distinct()
                    Row(Modifier.fillMaxWidth().heightIn(min = 52.dp).toggleable(on, role = Role.Checkbox) {
                        picked = if (on) picked - m.id else picked + m.id
                        error = null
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
                val others = draft.joined.flatMap { it.members }.distinct().filter { it !in already && it in active }
                FormNote(DualEdit.alreadyText(already.map(::name), others.map(::name), everyone.size), R.drawable.ic_switch_arrows)
            }
            SectionLabel("Usually shown")
            FormCard {
                ends.forEachIndexed { i, e ->
                    if (i > 0) FormDivider()
                    val m = model.member(Duals.faceOf(e))
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Row(Modifier.weight(1f).heightIn(min = 52.dp).selectable(e == first, enabled = showable(e), role = Role.RadioButton) { draft = draft.choose(e) }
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
                        if (removable) BarIcon(R.drawable.ic_close, "Take ${endName(e)} out of the dual", p.ink3, 18.dp) { draft = draft.takeOut(e) }
                    }
                }
            }
            if (start != null) MenuRow("Add an alternate", R.drawable.ic_plus_circle, onClick = ::addMore)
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
            if (!canReplace) Text(garden.vayne.chorus.data.RelationMore.OFFLINE, color = p.danger)
            DualSummary(chorus, model, from, ordered.map { it.id }, given)
            if (ordered.size >= 2) RelationshipWarnings(chorus, reviewDevices, model.identityProjection, draft, given, share) {
                val writer = chorus.dualWriter(model.identityProjection, checkNotNull(chorus.device).accountId)
                DualEdit.write(writer, plannedDraft(System.currentTimeMillis()))
            }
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
    if (removing && start != null) RemoveDual(model, start, busy, error, { removing = false; error = null }) { r ->
        write({ r.problem(it, ::name) }) { r.ops(it) }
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
        FormCard { FormValueRow("Ended on", at?.let { remapDate(it, true) } ?: "Not set") { picking = true } }
        Text("Leave it empty for now.", color = p.ink3, fontSize = 13.sp)
        if (error != null) Text(error, color = p.danger, fontSize = 15.sp)
    }
    if (picking) DateTimeDrawer(at ?: System.currentTimeMillis(), { at = it; picking = false }, { picking = false }, "Ended on",
        latest = System.currentTimeMillis())
}

/** "Remove this dual?", with the duals it took the place of, ticked, to bring back: what it offers is
 * held from when it opened ([DualEdit.Removal]). */
@Composable
private fun RemoveDual(model: Model, d: Dual, busy: Boolean, error: String?, onDismiss: () -> Unit, onRemove: (DualEdit.Removal) -> Unit) {
    val p = LocalChorusPalette.current
    var removal by remember(d) { mutableStateOf(DualEdit.Removal.open(model.duals, d)) }
    ConfirmDrawer("Remove this dual?", "It goes as if it was never recorded. Their switches, posts and messages don't change.", "Remove",
        { onRemove(removal) }, onDismiss, danger = true, busy = busy) {
        for (b in removal.offered) FormCard {
            ToggleRow("Bring back the dual of ${Lineage.andNames(b.ends.filter { !it.twin }.map { Duals.endName(it, model::memberName) })}", removal.ticked(b)) {
                removal = removal.tick(b, it)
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
    // the Ended line that opened the menu, kept while "Remove it" takes the menu's place: when either
    // closes, focus goes back to it (web: Sheet.svelte's return chain)
    var opener by remember { mutableStateOf<String?>(null) }
    val returns = remember { HashMap<String, FocusTargetHandle>() }
    val input = LocalInputModeManager.current
    val context = LocalContext.current
    val focusManager = LocalFocusManager.current
    val view = LocalView.current
    val lifecycle = LocalLifecycleOwner.current.lifecycle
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
    @Composable fun Line(title: String, lines: List<String>, ended: Boolean, label: String?, focus: FocusTargetHandle? = null, onClick: (() -> Unit)?) {
        Row(Modifier.fillMaxWidth().focusReturnTarget(focus)
            .then(if (onClick != null) Modifier.clickable(role = Role.Button, onClickLabel = label, onClick = onClick) else Modifier)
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
        if (showEnded) for (e in ended) key(Duals.key(e)) {
            val k = Duals.key(e)
            val title = Lineage.andNames(e.who.map { endName(it.end) })
            fun span(since: Long?) = if (since == null) "until ${Lineage.date(e.until)}" else "${Lineage.date(since)} to ${Lineage.date(e.until)}"
            val said = if (e.who.map { it.since }.distinct().size == 1) listOf(span(e.who[0].since))
                else e.who.map { "${endName(it.end)}, ${span(it.since)}" }
            val focus = remember { FocusTargetHandle() }
            val actionable = e.dual != null && !e.wentOn
            DisposableEffect(k, actionable) {
                if (actionable) returns[k] = focus else returns.remove(k)
                onDispose { if (returns[k] === focus) returns.remove(k) }
            }
            // only an entry with rows of this member's own that ended then has anything to act on
            Line(title, said, true, "Edit the ended dual with $title", if (actionable) focus else null,
                if (!actionable) null else ({ error = null; opener = k; past = e }))
        }
    }
    LaunchedEffect(past == null, member.id) {
        val k = opener
        if (past != null || k == null) return@LaunchedEffect
        opener = null
        returnFocus({ returns[k] }, focusManager, view, lifecycle, context, input.inputMode == InputMode.Keyboard,
            stillActive = { past == null })
    }
    past?.let { e ->
        val dual = e.dual ?: return@let
        val title = Lineage.andNames(e.who.map { endName(it.end) })
        if (!forgetting) MenuDrawer(true, { past = null }, "Dual with $title", "until ${Lineage.date(e.until)}") {
            MenuRow("Bring it back", R.drawable.ic_restore, "As if it had not ended", enabled = !busy) {
                write({ DualEdit.changedSince(it, listOf(dual)) ?: DualEdit.blockedBy(it, listOf(dual), null, null, ::name) }) { DualEdit.revive(it, dual) }
            }
            MenuRow("Remove it, it was a mistake", R.drawable.ic_delete, danger = true, enabled = !busy) { error = null; forgetting = true }
            if (error != null) Text(error.orEmpty(), color = p.danger, fontSize = 15.sp, modifier = Modifier.padding(12.dp))
        }
        else RemoveDual(model, dual, busy, error, { past = null; forgetting = false; error = null }) { r ->
            write({ r.problem(it, ::name) }) { r.ops(it) }
        }
    }
}
