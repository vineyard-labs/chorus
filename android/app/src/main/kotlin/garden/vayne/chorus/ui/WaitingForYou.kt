package garden.vayne.chorus.ui

import android.view.View
import android.view.accessibility.AccessibilityNodeInfo
import androidx.compose.foundation.focusGroup
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.boundsInWindow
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
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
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
import androidx.lifecycle.viewModelScope
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.data.FrontScene
import garden.vayne.chorus.data.HeldApp
import garden.vayne.chorus.data.HeldAsk
import garden.vayne.chorus.data.HeldCard
import garden.vayne.chorus.data.HeldDesk
import garden.vayne.chorus.data.HeldKnown
import garden.vayne.chorus.data.HeldQuestion
import garden.vayne.chorus.data.HeldScreen
import garden.vayne.chorus.data.HeldUi
import garden.vayne.chorus.data.HeldWords
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.data.RemapOp
import garden.vayne.chorus.data.Status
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
        { id -> layers.firstOrNull { it.id == id }?.name ?: FrontScene.REMOVED_LAYER },
        { id -> fronts[id]?.takeIf { fronts.size > 1 }?.let(::frontName) },
        model.deviceNames, me, { remapDate(it) }, { remapDate(it, true) })
}

/** The count on the Fronting tab: how many changes wait. Tinted as a warning, so it isn't read as something unread. */
@Composable
internal fun WaitingBadge(count: Int, content: @Composable () -> Unit) {
    val p = LocalChorusPalette.current
    BadgedBox(badge = { Badge(containerColor = p.warn, contentColor = p.onSun) { Text(HeldUi.badge(count).orEmpty()) } }) { content() }
}

/** [HeldDesk] on the real app. */
private class ChorusHeld(private val chorus: Chorus) : HeldApp {
    private val owner = chorus.editorOwner
    override val live get() = chorus.status.value == Status.Live
    override val account get() = chorus.device?.accountId.orEmpty()
    override fun model() = chorus.model.value
    override suspend fun view() = chorus.heldView()
    override suspend fun known() = chorus.remapContext().let { HeldKnown(it.history, it.goneNames) }
    override fun words(model: Model, gone: Map<String, String>) = heldWords(model, chorus.device?.deviceId, gone)
    override suspend fun canErase(item: String) = chorus.canEraseHeld(item)
    override suspend fun save(model: Model, unit: Boolean, plan: (() -> String) -> List<RemapOp>) = chorus.saveHeld(owner, model, unit, plan)
    override suspend fun unit(ops: List<RemapOp>) = chorus.createUnit(ops)
    override suspend fun status(op: String) = chorus.opStatus(op)
    override fun issue(op: String) = chorus.syncIssues.value.firstOrNull { it.id == op }
    override fun newId() = chorus.newId()
}

/** Keeps the desks over a rotation. In memory only: they hold members' names. */
internal class HeldSession : androidx.lifecycle.ViewModel() {
    private var desks: Pair<String, List<HeldDesk>>? = null
    /** The one of "Waiting for you", or of the [trash]. */
    fun desk(owner: String, app: () -> HeldApp, trash: Boolean): HeldDesk {
        val both = desks?.takeIf { it.first == owner }?.second ?: app().let { listOf(HeldDesk(it), HeldDesk(it, trash = true)) }
            .also { desks = owner to it }
        return both[if (trash) 1 else 0]
    }
}

internal fun heldRowContains(center: Offset, visibleInWindow: Rect, windowOrigin: Offset): Boolean =
    center - windowOrigin in visibleInWindow

/** Query the old rows immediately before the desk publishes a shorter list. TalkBack can move
 * independently of input focus, including to a button inside the card. */
internal class HeldRowFocus {
    private val rows = mutableMapOf<String, LayoutCoordinates>()
    private var keyboard: String? = null

    fun holder(root: View): String? {
        val node = root.accessibilityNodeProvider?.findFocus(AccessibilityNodeInfo.FOCUS_ACCESSIBILITY)
            ?: return keyboard
        val bounds = android.graphics.Rect()
        node.getBoundsInScreen(bounds)
        @Suppress("DEPRECATION")
        node.recycle()
        if (bounds.isEmpty) return null
        val center = Offset(bounds.exactCenterX(), bounds.exactCenterY())
        return rows.entries.firstOrNull { (_, coordinates) ->
            if (!coordinates.isAttached) return@firstOrNull false
            // TalkBack reports screen pixels. The window clip excludes the bar and Trash search field.
            val origin = coordinates.localToScreen(Offset.Zero) - coordinates.localToWindow(Offset.Zero)
            heldRowContains(center, coordinates.boundsInWindow(), origin)
        }?.key
    }

    @Composable
    fun row(id: String): Modifier {
        DisposableEffect(id) {
            onDispose {
                rows.remove(id)
                if (keyboard == id) keyboard = null
            }
        }
        return Modifier.onGloballyPositioned { rows[id] = it }.onFocusChanged {
            if (it.hasFocus) keyboard = id else if (keyboard == id) keyboard = null
        }.focusGroup()
    }
}

/** A list of held changes: what its desk shows, where the focus can go, and what a press does. */
internal class HeldPage(val screen: HeldScreen, val rows: HeldRowFocus, val heading: FocusTargetHandle, val card: (String) -> FocusTargetHandle,
    val press: (String, HeldCard?, List<HeldCard>) -> Unit, val leave: () -> Unit)

/** "Waiting for you" on Front history. [leave]: back to the history alone. */
internal class WaitingForYou(val appears: Boolean, val page: HeldPage, val leave: () -> Unit)

/**
 * [link]: when a banner or a row in Notifications led here (0: nothing did), so the section is there even with nothing in
 * it, until [leave].
 */
@Composable
internal fun rememberWaiting(chorus: Chorus, model: Model, link: Long, list: LazyListState, leave: () -> Unit): WaitingForYou {
    val page = rememberHeld(chorus, model, trash = false, list, link)
    return WaitingForYou(page.screen.acted || page.screen.section?.appears(link != 0L) == true, page) { page.leave(); leave() }
}

/** The desk of one of the two lists, with everything it asks. [list]: what the focus scrolls. */
@Composable
internal fun rememberHeld(chorus: Chorus, model: Model, trash: Boolean, list: LazyListState, link: Long = 0, needle: String = ""): HeldPage {
    val view = LocalHeldView.current
    val context = LocalContext.current
    val host = remember(context) {
        generateSequence(context) { (it as? android.content.ContextWrapper)?.baseContext }.filterIsInstance<androidx.activity.ComponentActivity>().first()
    }
    val session = remember(host) { androidx.lifecycle.ViewModelProvider(host)[HeldSession::class.java] }
    val desk = remember(session, chorus.editorOwner) { session.desk(chorus.editorOwner, { ChorusHeld(chorus) }, trash) }
    DisposableEffect(desk) { onDispose { if (!host.isChangingConfigurations) desk.leave() } }
    val screen by desk.screen.collectAsState()
    // the connection says why something can't be deleted
    val status by chorus.status.collectAsState()
    LaunchedEffect(desk, view, model, status) {
        if (view != null) try { desk.show(view, model) } catch (e: CancellationException) { throw e } catch (_: Exception) {}
    }
    LaunchedEffect(desk, link) { desk.linked(link) }
    LaunchedEffect(screen.said) { if (screen.said != null) { delay(10_000); desk.quiet() } }

    val scope = rememberCoroutineScope()
    val heading = remember { FocusTargetHandle() }
    val handles = remember { HashMap<String, FocusTargetHandle>() }
    fun handle(id: String) = handles.getOrPut(id) { FocusTargetHandle() }
    val input = LocalInputModeManager.current
    val focus = LocalFocusManager.current
    val root = LocalView.current
    val rows = remember(desk) { HeldRowFocus() }
    DisposableEffect(desk, root, needle) {
        desk.focusedCard = { rows.holder(root) }
        desk.visibleCard = { !trash || it.matches(needle) }
        onDispose { desk.focusedCard = { null }; desk.visibleCard = { true } }
    }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(screen.focus, screen.ask) {
        val to = screen.focus?.takeIf { screen.ask == null } ?: return@LaunchedEffect
        // not in this effect, which starts again once the desk forgets it
        scope.launch {
            if (to.top) list.scrollToItem(0)
            returnFocus({ to.card?.let(::handle) ?: heading }, focus, root, lifecycle, context,
                keyboard = input.inputMode == InputMode.Keyboard,
                prepareTarget = {
                    val id = to.card ?: return@returnFocus false
                    val key = if (trash) "aside:$id" else "held:$id"
                    if (list.layoutInfo.visibleItemsInfo.any { it.key == key }) return@returnFocus false
                    val items = screen.section?.groups.orEmpty().flatMap { group ->
                        (if (trash) emptyList() else listOf(null)) + group.cards.filter(desk.visibleCard).map { it.opId }
                    }
                    val at = items.indexOf(id)
                    if (at < 0) return@returnFocus false
                    list.scrollToItem(1 + at)
                    true
                })
        }
        desk.focused()
    }
    // on the session, so that a press goes on through a rotation
    fun act(block: suspend () -> Unit) { session.viewModelScope.launch { block() } }

    when (val a = screen.ask) {
        null -> {}
        is HeldAsk.Place -> PlaceHeldDrawer(a, desk.words(model), model, chorus.device?.accountId.orEmpty(), desk::choose, desk::close) { act(desk::confirm) }
        is HeldAsk.More -> MenuDrawer(true, desk::close, a.card.title, a.card.meta) {
            if (a.card.planAll.isNotEmpty()) Column(Modifier.padding(horizontal = 12.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                a.card.planAll.forEach { RemapText(it.replaceFirstChar(Char::uppercase)) }
            }
            if (a.card.upTo.isNotEmpty()) MenuRow(HeldUi.UP_TO, R.drawable.ic_check, enabled = !screen.off(a.card)) { act { desk.press(HeldUi.UP_TO, a.card, emptyList()) } }
            if (a.card.erase.isNotEmpty()) MenuRow(HeldUi.ERASE, R.drawable.ic_delete, danger = true, enabled = !a.card.eraseOff && !screen.off(a.card)) {
                act { desk.press(HeldUi.ERASE, a.card, emptyList()) }
            }
            a.card.whyNot?.let { Column(Modifier.padding(horizontal = 12.dp, vertical = 8.dp)) { RemapText(it) } }
        }
        is HeldAsk.Aside -> HeldConfirm(a.question.copy(lines = if (a.question.choices.isEmpty()) a.question.lines else emptyList()), HeldUi.SET_ASIDE, false,
            desk::close, { act(desk::confirm) }) {
            a.question.choices.forEachIndexed { i, label -> RemapOption(label, a.release == (i == 1), a.question.lines[i]) { desk.choose(a.copy(release = i == 1)) } }
        }
        is HeldAsk.UpTo -> HeldConfirm(HeldUi.upToAsk(a.card), HeldUi.APPLY, false, desk::close, { act(desk::confirm) })
        is HeldAsk.Erase -> HeldConfirm(HeldUi.ERASE_ASK, HeldUi.ERASE, true, desk::close, { act(desk::confirm) })
        is HeldAsk.DiscardAll -> HeldConfirm(HeldUi.DISCARD_ASK, HeldUi.DISCARD_ALL, true, desk::close, { act(desk::confirm) })
    }
    return HeldPage(screen, rows, heading, ::handle, { label, card, cards -> act { desk.press(label, card, cards) } }, desk::leave)
}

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
    val page = w.page
    val section = page.screen.section?.takeIf { w.appears } ?: return
    item(key = "waiting") {
        val p = LocalChorusPalette.current
        Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            HeldHeading(HeldUi.TITLE, page)
            section.banners.forEach { FormNote(it) }
            section.empty?.let {
                Text(it, color = p.ink2, fontSize = 15.sp, lineHeight = 21.sp, modifier = Modifier.padding(horizontal = 4.dp))
                HeldButton("Back to Front history", true, onClick = w.leave)
            }
            section.bulk?.let { bulk ->
                HeldButtons {
                    if (bulk.applyAll) HeldButton(HeldUi.APPLY_ALL, !page.screen.busy, primary = true) { page.press(HeldUi.APPLY_ALL, null, section.cards) }
                    HeldButton(HeldUi.DISCARD_ALL, !page.screen.busy, danger = true) { page.press(HeldUi.DISCARD_ALL, null, section.cards) }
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
                group.apply?.let { HeldButtons { HeldButton(it, !page.screen.busy, group.device) { page.press(it, null, group.cards) } } }
            }
        }
        items(group.cards, key = { "held:${it.opId}" }) { HeldRow(it, page) }
    }
    item(key = "waiting-end") { FormDivider() }
}

@Composable
private fun HeldHeading(text: String, page: HeldPage) = Text(text, color = LocalChorusPalette.current.ink, fontSize = 17.sp, lineHeight = 22.sp, fontWeight = FontWeight.SemiBold,
    modifier = Modifier.semantics { heading() }.focusReturnTarget(page.heading).focusable().padding(horizontal = 4.dp))

/** Trash's "Set-aside changes" (IDENTITY §8.5): [rows], those a search found. The heading stays after a press, for the focus. */
internal fun LazyListScope.setAside(page: HeldPage, rows: List<HeldCard>) {
    val section = page.screen.section ?: return
    if (rows.isEmpty() && !page.screen.acted) return
    fun Modifier.inset() = padding(horizontal = 16.dp).padding(bottom = 10.dp)
    item(key = "aside") {
        Column(Modifier.fillMaxWidth().inset().padding(top = 12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            HeldHeading(HeldUi.ASIDE, page)
            section.banners.forEach { FormNote(it) }
            // the heading is never there alone: a search can leave none of them
            (section.empty ?: HeldUi.NOTHING_HERE.takeIf { rows.isEmpty() })
                ?.let { Text(it, color = LocalChorusPalette.current.ink2, fontSize = 15.sp, lineHeight = 21.sp, modifier = Modifier.padding(horizontal = 4.dp)) }
        }
    }
    items(rows, key = { "aside:${it.opId}" }) { Box(Modifier.inset()) { HeldRow(it, page) } }
}

/** What the last press did, over the list: seen and read out wherever in it one is. The box is there before the words, or
 * a screen reader would not hear them come. */
@Composable
internal fun HeldSaid(page: HeldPage, appears: Boolean, modifier: Modifier = Modifier) {
    val p = LocalChorusPalette.current
    if (appears) Box(modifier.semantics { liveRegion = LiveRegionMode.Polite }) {
        (page.screen.error ?: page.screen.said)?.let {
            Text(it, color = if (page.screen.error == null) p.ink else p.danger, fontSize = 14.sp, lineHeight = 19.sp,
                modifier = Modifier.widthIn(max = 420.dp).clip(RoundedCornerShape(19.dp)).background(p.surface3).padding(horizontal = 16.dp, vertical = 10.dp))
        }
    }
}

@Composable
private fun HeldRow(card: HeldCard, w: HeldPage) {
    val p = LocalChorusPalette.current
    var all by rememberSaveable { mutableStateOf(false) }
    FormCard {
        Column(w.rows.row(card.opId).fillMaxWidth().padding(14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Column(Modifier.fillMaxWidth().focusReturnTarget(w.card(card.opId)).focusable().semantics(mergeDescendants = true) {},
                verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(card.title, color = p.ink, fontSize = 15.sp, lineHeight = 20.sp, fontWeight = FontWeight.SemiBold)
                Text(card.meta, color = p.ink3, fontSize = 13.sp, lineHeight = 18.sp)
                val short = !all && card.changes.size > SHORT
                card.changes.take(if (short) SHORT else card.changes.size).forEach { Text(it, color = p.ink, fontSize = 14.sp, lineHeight = 19.sp) }
                card.plan?.let { Text(it, color = p.ink2, fontSize = 14.sp, lineHeight = 19.sp) }
                card.reasons.forEach { Text(it, color = p.ink2, fontSize = 14.sp, lineHeight = 19.sp) }
                if (card.deleting) Text(HeldUi.DELETING, color = p.ink, fontSize = 14.sp, lineHeight = 19.sp)
                card.problem?.let { Text(it, color = p.danger, fontSize = 14.sp, lineHeight = 19.sp) }
            }
            if (!all && card.changes.size > SHORT) HeldButton("Show all ${card.changes.size}", true, card.title) { all = true }
            HeldButtons {
                card.actions.forEachIndexed { i, label ->
                    HeldButton(label, !w.screen.off(card), card.title, primary = i == 0 && !card.trash) { w.press(label, card, listOf(card)) }
                }
                if (card.more.isNotEmpty() || card.planAll.isNotEmpty() || card.whyNot != null) HeldButton(HeldUi.MORE, !w.screen.shut(card), card.title) { w.press(HeldUi.MORE, card, emptyList()) }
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
