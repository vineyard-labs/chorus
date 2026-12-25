package garden.vayne.chorus.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Badge
import androidx.compose.material3.BadgedBox
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.input.InputMode
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalInputModeManager
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.LocalLifecycleOwner
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.data.FrontScene
import garden.vayne.chorus.data.HeldCard
import garden.vayne.chorus.data.HeldQuestion
import garden.vayne.chorus.data.HeldSection
import garden.vayne.chorus.data.HeldUi
import garden.vayne.chorus.data.HeldWords
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.data.RemapDraft
import garden.vayne.chorus.data.RemapOp
import garden.vayne.chorus.data.Status
import garden.vayne.chorus.data.rowsOf
import garden.vayne.chorus.designsystem.LocalChorusPalette
import garden.vayne.chorus.designsystem.R
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.json.JSONObject

/** Core's `heldView`, read once for the whole app (`HeldUi.watch`); null until it is known. */
internal val LocalHeldView = compositionLocalOf<JSONObject?> { null }

/** The names of [model] in the cards' sentences; [gone] names who was deleted. */
internal fun heldWords(model: Model, me: String?, gone: Map<String, String> = emptyMap()): HeldWords {
    val layers = FrontScene.layers(model)
    val fronts = model.namedFronts?.fronts.orEmpty().filterValues { !it.deleted }
    fun name(id: String) = model.member(id)?.shownName ?: gone[id] ?: "Someone"
    return HeldWords(::name, { type, id -> if (type == "member") name(id) else model.subject(type, id)?.name ?: if (type == "group") "a group" else "Someone" },
        { id -> layers.firstOrNull { it.id == id }?.name ?: id }, { id -> fronts[id]?.takeIf { fronts.size > 1 }?.let(::frontName) },
        model.deviceNames, me, { remapDate(it) }, { remapDate(it, true) })
}

/** The count on the Fronting tab: how many changes wait. Tinted as a warning, so it isn't read as something unread. */
@Composable
internal fun WaitingBadge(count: Int, content: @Composable () -> Unit) {
    val p = LocalChorusPalette.current
    BadgedBox(badge = { Badge(containerColor = p.warn, contentColor = p.onSun) { Text(HeldUi.badge(count).orEmpty()) } }) { content() }
}

/** What a press asks before it writes. */
private sealed interface HeldAsk {
    data class Aside(val card: HeldCard, val question: HeldQuestion) : HeldAsk
    data class UpTo(val card: HeldCard) : HeldAsk
    data class Erase(val card: HeldCard) : HeldAsk
    data class More(val card: HeldCard) : HeldAsk
    data object DiscardAll : HeldAsk
}

/** "Waiting for you" on Front history: the page's state, the drawers of its cards and what a press writes. */
internal class WaitingForYou(val appears: Boolean, val section: HeldSection?, val busy: Boolean, val said: String?, val error: String?,
    val canPlace: Boolean, val heading: FocusTargetHandle, val card: (String) -> FocusTargetHandle,
    val press: (String, HeldCard?, List<HeldCard>) -> Unit, val leave: () -> Unit)

/**
 * [linked]: a banner or a row in Notifications led here, so the section is there even with nothing in it, until [leave].
 * [place] opens the sheet that asks who a change was about; null until there is one (slice S3).
 */
@Composable
internal fun rememberWaiting(chorus: Chorus, model: Model, linked: Boolean, list: LazyListState, leave: () -> Unit,
    place: ((HeldCard) -> Unit)? = null): WaitingForYou {
    val view = LocalHeldView.current
    val me = chorus.device?.deviceId
    suspend fun read(held: JSONObject, current: Model): HeldSection {
        val known = if (HeldUi.waiting(held).isEmpty()) null else chorus.remapContext()
        val erasable = if (known == null) emptySet() else held.rowsOf("items").map { it.getString("item_id") }.filterTo(HashSet()) { chorus.canEraseHeld(it) }
        return HeldUi.section(held, heldWords(current, me, known?.goneNames.orEmpty()), erasable, known?.history.orEmpty())
    }
    val section by produceState<HeldSection?>(null, view, model) {
        value = view?.let {
            try { read(it, model) } catch (e: CancellationException) { throw e } catch (_: Exception) { null }
        }
    }
    // after a press the heading stays until the page is left: the focus returns to it when the last card goes
    var acted by remember { mutableStateOf(false) }
    var said by remember { mutableStateOf<String?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    var ask by remember { mutableStateOf<HeldAsk?>(null) }
    val scope = rememberCoroutineScope()
    val heading = remember { FocusTargetHandle() }
    val handles = remember { HashMap<String, FocusTargetHandle>() }
    fun handle(id: String) = handles.getOrPut(id) { FocusTargetHandle() }

    // who was there before a press, and who it was about: the focus goes on once they are gone
    var left by remember { mutableStateOf<Pair<List<String>, Set<String>>?>(null) }
    var returnTo by remember { mutableStateOf<String?>(null) }
    val input = LocalInputModeManager.current
    val context = LocalContext.current
    val focus = LocalFocusManager.current
    val root = LocalView.current
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    suspend fun focusOn(target: FocusTargetHandle) =
        returnFocus({ target }, focus, root, lifecycle, context, input.inputMode == InputMode.Keyboard)
    val now = section?.cards?.map { it.opId }
    LaunchedEffect(left, now) {
        val (before, gone) = left ?: return@LaunchedEffect
        if (now == null || now.any { it in gone }) return@LaunchedEffect
        left = null
        val next = HeldUi.focusAfter(before, gone, now)
        // not in this effect, which starts again now that `left` is done with
        scope.launch {
            if (next == null) list.scrollToItem(0)
            focusOn(if (next == null) heading else handle(next))
        }
    }
    LaunchedEffect(returnTo, ask) {
        val id = returnTo ?: return@LaunchedEffect
        if (ask != null) return@LaunchedEffect
        returnTo = null
        scope.launch { focusOn(if (id.isEmpty()) heading else handle(id)) }
    }
    val appears = section?.appears(linked || acted) == true
    LaunchedEffect(linked, appears) { if (linked && appears) focusOn(heading) }
    LaunchedEffect(said) { if (said != null) { delay(10_000); said = null } }

    /** Write what [press] does to [cards], as they were shown: a card that changed meanwhile is looked at again first. */
    fun write(press: String, cards: List<HeldCard>, ops: (List<HeldCard>, () -> String) -> List<RemapOp>) {
        if (busy) return
        busy = true; error = null; said = null
        scope.launch {
            try {
                val current = chorus.model.value
                val held = chorus.heldView() ?: JSONObject()
                val latest = read(held, current).cards.associateBy { it.opId }
                // whether it can be deleted goes by the connection, and says nothing about the change
                fun HeldCard.asked() = copy(erase = emptyList(), eraseOff = false)
                check(cards.isNotEmpty() && cards.none { it.disabled } && cards.all { latest[it.opId]?.asked() == it.asked() }) { RemapDraft.CHANGED }
                chorus.saveRemap(chorus.editorOwner, current) { next -> ops(cards, next) }
                acted = true
                left = section?.cards.orEmpty().map { it.opId } to cards.mapTo(HashSet()) { it.opId }
                said = HeldUi.said(press, chorus.status.value == Status.Live, held.optBoolean("paused"))
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) { error = if (e.message == RemapDraft.CHANGED) CHANGED else "Nothing was changed. ${e.message.orEmpty()}".trim() }
            finally { busy = false }
        }
    }

    /** Asked again at the press: it may have been applied on another device since (M7). */
    fun erase(card: HeldCard) {
        if (busy) return
        busy = true; error = null; said = null
        scope.launch {
            try {
                val held = chorus.heldView() ?: JSONObject()
                val able = !held.optBoolean("quarantined") && !held.optBoolean("paused") && card.erase.isNotEmpty() && card.erase.all { chorus.canEraseHeld(it) }
                if (!able) {
                    acted = true
                    error = HeldUi.notErased(held, card.opId, chorus.status.value == Status.Live) ?: CHANGED
                    return@launch
                }
                val ops = HeldUi.erase(card, chorus::newId)
                if (ops.size == 1) chorus.create(ops.single().kind, null, ops.single().payload) else chorus.createUnit(ops)
                acted = true
                left = section?.cards.orEmpty().map { it.opId } to setOf(card.opId)
                said = HeldUi.said(HeldUi.ERASE, chorus.status.value == Status.Live)
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) { error = "Nothing was changed. ${e.message.orEmpty()}".trim() }
            finally { busy = false }
        }
    }

    fun press(label: String, card: HeldCard?, cards: List<HeldCard>) {
        when (label) {
            HeldUi.PLACE -> card?.let { place?.invoke(it) }
            HeldUi.SET_ASIDE -> card?.let { c -> c.aside?.let { ask = HeldAsk.Aside(c, it) } ?: write(label, listOf(c), { l, n -> HeldUi.setAside(l, n) }) }
            HeldUi.DISCARD_ALL -> ask = HeldAsk.DiscardAll
            MORE -> card?.let { ask = HeldAsk.More(it) }
            else -> write(label, cards.filter { !it.place }, HeldUi::apply)
        }
    }

    fun back(card: HeldCard?) { returnTo = card?.opId.orEmpty(); ask = null }
    when (val a = ask) {
        null -> {}
        is HeldAsk.More -> MenuDrawer(true, { back(a.card) }, a.card.title, a.card.meta) {
            if (a.card.planAll.isNotEmpty()) Column(Modifier.padding(horizontal = 12.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                a.card.planAll.forEach { RemapText(it.replaceFirstChar(Char::uppercase)) }
            }
            if (a.card.upTo.isNotEmpty()) MenuRow(HeldUi.UP_TO, R.drawable.ic_check, enabled = !a.card.disabled && !busy) { ask = HeldAsk.UpTo(a.card) }
            if (a.card.erase.isNotEmpty()) MenuRow(HeldUi.ERASE, R.drawable.ic_delete, danger = true, enabled = !a.card.eraseOff && !busy) { ask = HeldAsk.Erase(a.card) }
        }
        is HeldAsk.Aside -> {
            var release by remember(a) { mutableStateOf(false) }
            HeldConfirm(a.question.copy(lines = if (a.question.choices.isEmpty()) a.question.lines else emptyList()), HeldUi.SET_ASIDE, false, { back(a.card) },
                { ask = null; write(HeldUi.SET_ASIDE, listOf(a.card)) { l, n -> HeldUi.setAside(l, n, release) } }) {
                a.question.choices.forEachIndexed { i, label -> RemapOption(label, release == (i == 1), a.question.lines[i]) { release = i == 1 } }
            }
        }
        is HeldAsk.UpTo -> HeldConfirm(HeldUi.upToAsk(a.card), HeldUi.APPLY, false, { back(a.card) },
            { ask = null; write(HeldUi.UP_TO, listOf(a.card)) { l, n -> HeldUi.applyUpTo(l.single(), n) } })
        is HeldAsk.Erase -> HeldConfirm(HeldUi.ERASE_ASK, HeldUi.ERASE, true, { back(a.card) }, { ask = null; erase(a.card) })
        HeldAsk.DiscardAll -> HeldConfirm(HeldUi.DISCARD_ASK, HeldUi.DISCARD_ALL, true, { back(null) },
            { ask = null; write(HeldUi.DISCARD_ALL, section?.cards.orEmpty()) { l, n -> HeldUi.setAside(l, n) } })
    }
    return WaitingForYou(appears, section, busy, said, error, place != null, heading, ::handle, ::press) { acted = false; said = null; error = null; leave() }
}

private const val MORE = "More"

/** The remap sheet's words, for one change among several. */
private const val CHANGED = "Something changed while you were looking. Nothing was changed; check it over again."

@Composable
private fun HeldConfirm(question: HeldQuestion, button: String, danger: Boolean, cancel: () -> Unit, confirm: () -> Unit, choices: @Composable () -> Unit = {}) {
    Drawer(cancel, question.title, footer = {
        DrawerButton(button, confirm, if (danger) ButtonKind.Danger else ButtonKind.Primary)
        DrawerButton("Cancel", cancel, ButtonKind.Quiet)
    }) {
        question.lines.forEach { RemapText(it) }
        choices()
    }
}

/** The section at the top of Front history (IDENTITY §8.5): banners, the buttons for all of them, then the cards by device. */
internal fun LazyListScope.waitingForYou(w: WaitingForYou) {
    val section = w.section?.takeIf { w.appears } ?: return
    item(key = "waiting") {
        val p = LocalChorusPalette.current
        Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text(HeldUi.TITLE, color = p.ink, fontSize = 17.sp, lineHeight = 22.sp, fontWeight = FontWeight.SemiBold,
                modifier = Modifier.semantics { heading() }.focusReturnTarget(w.heading).focusable().padding(horizontal = 4.dp))
            section.banners.forEach { FormNote(it) }
            section.empty?.let {
                Text(it, color = p.ink2, fontSize = 15.sp, lineHeight = 21.sp, modifier = Modifier.padding(horizontal = 4.dp))
                HeldButton("Back to Front history", true, onClick = w.leave)
            }
            section.bulk?.let { bulk ->
                HeldButtons {
                    if (bulk.applyAll) HeldButton(HeldUi.APPLY_ALL, !w.busy, primary = true) { w.press(HeldUi.APPLY_ALL, null, section.cards) }
                    HeldButton(HeldUi.DISCARD_ALL, !w.busy, danger = true) { w.press(HeldUi.DISCARD_ALL, null, section.cards) }
                }
                bulk.note?.let { Text(it, color = p.ink3, fontSize = 13.sp, lineHeight = 18.sp, modifier = Modifier.padding(horizontal = 4.dp)) }
            }
        }
    }
    section.groups.forEachIndexed { i, group ->
        item(key = "waiting-device:$i") {
            val p = LocalChorusPalette.current
            Column(Modifier.fillMaxWidth().padding(top = 6.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(group.device, color = p.accent, fontSize = 13.sp, lineHeight = 18.sp, fontWeight = FontWeight.SemiBold,
                    modifier = Modifier.semantics { heading() }.padding(horizontal = 4.dp))
                group.apply?.let { HeldButtons { HeldButton(it, !w.busy) { w.press(it, null, group.cards) } } }
            }
        }
        items(group.cards, key = { "held:${it.opId}" }) { WaitingCard(it, w) }
    }
    item(key = "waiting-end") { FormDivider() }
}

/** What the last press did, over the list: seen and read out wherever in it one is. The box is there before the words, or
 * a screen reader would not hear them come. */
@Composable
internal fun WaitingSaid(w: WaitingForYou, modifier: Modifier = Modifier) {
    val p = LocalChorusPalette.current
    if (w.appears) Box(modifier.semantics { liveRegion = LiveRegionMode.Polite }) {
        (w.error ?: w.said)?.let {
            Text(it, color = if (w.error == null) p.ink else p.danger, fontSize = 14.sp, lineHeight = 19.sp,
                modifier = Modifier.widthIn(max = 420.dp).clip(RoundedCornerShape(19.dp)).background(p.surface3).padding(horizontal = 16.dp, vertical = 10.dp))
        }
    }
}

@Composable
private fun WaitingCard(card: HeldCard, w: WaitingForYou) {
    val p = LocalChorusPalette.current
    var all by rememberSaveable { mutableStateOf(false) }
    FormCard {
        Column(Modifier.fillMaxWidth().padding(14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Column(Modifier.fillMaxWidth().focusReturnTarget(w.card(card.opId)).focusable().semantics(mergeDescendants = true) {},
                verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(card.title, color = p.ink, fontSize = 15.sp, lineHeight = 20.sp, fontWeight = FontWeight.SemiBold)
                Text(card.meta, color = p.ink3, fontSize = 13.sp, lineHeight = 18.sp)
                val short = !all && card.changes.size > SHORT
                card.changes.take(if (short) SHORT else card.changes.size).forEach { Text(it, color = p.ink, fontSize = 14.sp, lineHeight = 19.sp) }
                card.plan?.let { Text(it, color = p.ink2, fontSize = 14.sp, lineHeight = 19.sp) }
                card.reasons.forEach { Text(it, color = p.ink2, fontSize = 14.sp, lineHeight = 19.sp) }
            }
            if (!all && card.changes.size > SHORT) HeldButton("Show all ${card.changes.size}", true, card.title) { all = true }
            HeldButtons {
                card.actions.forEachIndexed { i, label ->
                    // a change to place waits for the sheet that asks who it was
                    HeldButton(label, !card.disabled && !w.busy && (label != HeldUi.PLACE || w.canPlace), card.title, primary = i == 0) {
                        w.press(label, card, listOf(card))
                    }
                }
                if (card.more.isNotEmpty() || card.planAll.isNotEmpty()) HeldButton(MORE, !w.busy, card.title) { w.press(MORE, card, emptyList()) }
            }
        }
    }
}

private const val SHORT = 4

/** Side by side while they fit; under each other with large text or on a small screen. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun HeldButtons(content: @Composable () -> Unit) =
    FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) { content() }

/** [about]: the change it belongs to, so that "Apply" says what it applies to a screen reader. */
@Composable
private fun HeldButton(label: String, enabled: Boolean, about: String? = null, primary: Boolean = false, danger: Boolean = false, onClick: () -> Unit) {
    val p = LocalChorusPalette.current
    val ink = when { !enabled -> p.ink3; primary -> p.onAccent; danger -> p.danger; else -> p.ink }
    Box(Modifier.heightIn(min = 48.dp).clip(RoundedCornerShape(24.dp)).background(if (primary && enabled) p.accent else p.surface2)
        .clickable(enabled = enabled, role = Role.Button, onClick = onClick)
        .then(if (about == null) Modifier else Modifier.semantics { contentDescription = "$label, $about" })
        .padding(horizontal = 16.dp, vertical = 10.dp), contentAlignment = Alignment.Center) {
        Text(label, color = ink, fontSize = 14.sp, lineHeight = 19.sp, fontWeight = FontWeight.Medium)
    }
}
