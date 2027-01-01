package garden.vayne.chorus.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.Alignment
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.sp
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.viewModelScope
import garden.vayne.chorus.data.*
import garden.vayne.chorus.designsystem.LocalChorusPalette
import garden.vayne.chorus.designsystem.R
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.json.JSONObject
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter

internal fun remapDate(time: Long, clock: Boolean = false): String =
    Instant.ofEpochMilli(time).atZone(ZoneId.systemDefault())
        .format(DateTimeFormatter.ofPattern(if (clock) "d MMM yyyy, HH:mm" else "d MMM yyyy"))

@Composable
internal fun RemapText(text: String, strong: Boolean = false) {
    Text(text, color = LocalChorusPalette.current.ink, fontWeight = if (strong) FontWeight.SemiBold else FontWeight.Normal)
}

@Composable
internal fun RemapOption(label: String, on: Boolean, detail: String? = null, multiple: Boolean = false, choose: () -> Unit) {
    val action = if (multiple) Modifier.toggleable(on, role = Role.Checkbox) { choose() }
        else Modifier.selectable(on, role = Role.RadioButton, onClick = choose)
    Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).then(action).padding(horizontal = 12.dp, vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        if (multiple) CheckMark(on) else Radio(on)
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            RemapText(label)
            detail?.let { Text(it, color = LocalChorusPalette.current.ink3, fontSize = 13.sp, lineHeight = 18.sp) }
        }
    }
}

@Composable
internal fun RemapChoices(choices: List<Pair<String, String>>, selected: String?, choose: (String) -> Unit) {
    FormCard {
        choices.forEach { (value, label) -> RemapOption(label, selected == value) { choose(value) } }
    }
}

@Composable
internal fun RemapSheet(chorus: Chorus, model: Model, at: String? = null, close: () -> Unit) {
    // the remap a profile's Lineage line points at takes the reader there once, not again after Reverse
    val pointed = remember(at) { FocusTargetHandle() }
    var arrived by remember(at) { mutableStateOf(false) }
    val owner = remember { chorus.editorOwner }
    val context = androidx.compose.ui.platform.LocalContext.current
    val host = remember(context) {
        generateSequence(context) { (it as? android.content.ContextWrapper)?.baseContext }
            .filterIsInstance<androidx.activity.ComponentActivity>().first()
    }
    val session = remember(host) { androidx.lifecycle.ViewModelProvider(host)[RemapSession::class.java] }
    DisposableEffect(host) {
        onDispose { if (!host.isChangingConfigurations) session.pageClosed() }
    }
    if (owner != chorus.editorOwner || model.isPerson) {
        LaunchedEffect(Unit) { close() }
        return
    }
    var creating by remember { mutableStateOf(session.owner == owner && session.draft != null) }
    var reversing by remember { mutableStateOf<JSONObject?>(null) }
    var history by remember { mutableStateOf<List<JSONObject>?>(null) }
    var gone by remember { mutableStateOf(emptyMap<String, String>()) }
    var held by remember { mutableStateOf<JSONObject?>(null) }
    val status by chorus.status.collectAsState()
    val review = LocalHeldReview.current
    var note by remember { mutableStateOf<String?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    val upToDate by chorus.upToDate.collectAsState()
    // I3x M6: GET /remaps/sharing when the page opens (or the line comes up, for a page opened without it),
    // and once more after a change of ours has arrived
    val sharing = remember(session, owner) {
        session.sharing(owner) {
            val mine = { chorus.device?.takeIf { chorus.editorOwner == owner } }
            RemapSharePage(online = { mine() != null && chorus.status.value == Status.Live }) { method, path, body ->
                val dev = mine() ?: throw java.io.IOException("the account changed")
                Api.call(method, dev.base, path, body, dev.session)
            }
        }
    }
    var shareTarget by remember { mutableStateOf<Pair<String, ShareNames>?>(null) }
    var stopping by remember { mutableStateOf<Pair<String, ShareNames>?>(null) }
    val bucketNames = remember(model.sharingBuckets) { model.sharingBuckets.toMap() }
    // the status too: going offline changes what core can say about the ones that wait, and brings no new model
    // and so does the server taking what was sent: then it can be asked about sharing
    LaunchedEffect(model, creating, reversing, status, upToDate) {
        if (!creating && reversing == null) try {
            val context = chorus.remapContext()
            held = chorus.heldView()
            gone = context.goneNames
            history = context.history
            if (sharing.observe(context.history, status == Status.Live)) session.viewModelScope.launch { sharing.refresh() }
        } catch (e: CancellationException) { throw e }
        catch (e: Exception) { error = "Nothing was changed. ${e.message}" }
    }
    if (creating) {
        RemapEditor(chorus, model, owner, session) { recorded ->
            session.forgetDraft()
            note = recorded
            creating = false
        }
        return
    }
    reversing?.let { row ->
        ReverseRemap(chorus, owner, model, row) { reversing = null }
        return
    }
    fun name(id: String) = model.member(id)?.shownName ?: gone[id] ?: "Someone"
    val remapIds = remember(history) { history.orEmpty().map { it.getString("id") }.toSet() }
    shareTarget?.let { (id, names) ->
        RemapShareDrawer(model, sharing, session.viewModelScope, id, names, onToast = { note = it }) {
            sharing.closed(id)
            shareTarget = null
        }
    }
    stopping?.let { (id, names) ->
        RemapShareStop(sharing, session.viewModelScope, id, names, onStopped = { note = RemapShare.STOPPED }) { stopping = null }
    }
    Drawer(close, "Remap", footer = { DrawerButton("New remap", { session.forgetDraft(); creating = true }) }) {
        RemapText("Record when members change: who went dormant, who was created again, who took over. Nothing already written is changed.")
        note?.let { FormNote(it) }
        error?.let { FormNote(it, warning = true) }
        waitingRemapsLine(waitingRemaps(held))?.let { WaitingRow(it, review?.let { open -> { close(); open() } }) }
        if (history?.isEmpty() == true) emptyRemaps(held)?.let { RemapText(it) }
        history.orEmpty().forEach { row ->
            key(row.getString("id")) {
                val reversed = row.optBoolean("reversed")
                val entries = row.rowsOf("entries")
                var all by remember { mutableStateOf(false) }
                val here = row.getString("id") == at
                val focus = androidx.compose.ui.platform.LocalFocusManager.current
                val view = androidx.compose.ui.platform.LocalView.current
                val lifecycle = androidx.lifecycle.compose.LocalLifecycleOwner.current.lifecycle
                if (here) LaunchedEffect(at) {
                    if (arrived) return@LaunchedEffect
                    returnFocus({ pointed }, focus, view, lifecycle, context, keyboard = true,
                        alwaysFirst = true, delayMs = 1_200L, onFirst = { arrived = true })
                }
                FormCard(if (!here) Modifier else Modifier.border(1.dp, LocalChorusPalette.current.accent, RoundedCornerShape(16.dp))
                    .semantics { contentDescription = "Remap, ${remapDate(row.getLong("effective_at"))}" }
                    .focusReturnTarget(pointed).focusable()) {
                    Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        RemapText(remapDate(row.getLong("effective_at"), true) +
                            if (row.isNull("until_at")) "" else " until ${remapDate(row.getLong("until_at"), true)}", true)
                        RemapText(when (row.getString("scope")) {
                            "full" -> "Everyone"
                            "local" -> "Inside ${name(row.getString("root"))}"
                            else -> "Some members"
                        })
                        val short = !all && entries.size > 5
                        entries.take(if (short) 4 else entries.size).forEach { RemapText(RemapChange.read(it).line(::name)) }
                        if (short) DrawerButton("Show all ${entries.size}", { all = true }, ButtonKind.Quiet)
                        if (reversed) FormNote("Reversed")
                        if (waitsForEdits(row)) FormNote("Waiting to apply edits")
                        val id = row.getString("id")
                        sharing.shown(id)?.let { share ->
                            Text(
                                RemapShare.sharedWithLine(share.audience, bucketNames),
                                color = LocalChorusPalette.current.ink2,
                                fontSize = 13.sp,
                                lineHeight = 18.sp,
                            )
                        }
                        DrawerButton(if (reversed) "Apply again" else "Reverse", { reversing = row }, ButtonKind.Neutral)
                        sharing.button(id)?.let { label ->
                            DrawerButton(label, { shareTarget = id to shareNames(row, ::name) }, ButtonKind.Neutral)
                        }
                    }
                }
            }
        }
        // not before this device's own list is read: every share would be another one
        val otherShares = if (history == null) emptyList() else sharing.others(remapIds)
        if (otherShares.isNotEmpty()) SectionLabel(RemapShare.OTHER_HEADING)
        otherShares.forEach { (item, names) ->
            key("other-share:${item.remapId}") {
                FormCard {
                    Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        RemapText("${names.from} → ${names.to}")
                        if (item.state == "on") {
                            Text(
                                RemapShare.sharedWithLine(item.audience, bucketNames),
                                color = LocalChorusPalette.current.ink2,
                                fontSize = 13.sp,
                                lineHeight = 18.sp,
                            )
                        }
                        RemapShareSaid(sharing, session.viewModelScope, item.remapId)
                        DrawerButton(
                            RemapShare.STOP_BUTTON,
                            onClick = { stopping = item.remapId to names },
                            kind = ButtonKind.Danger,
                            enabled = sharing.busy(item.remapId) != RemapSharePage.Busy.Stop,
                        )
                    }
                }
            }
        }
    }
}

/** Who a card's share is about: the pair it can be shared as, or else its first change. */
private fun shareNames(row: JSONObject, name: (String) -> String): ShareNames {
    val pair = RemapShare.oneToOneRemap(row)
    val entry = row.rowsOf("entries").firstOrNull()
    fun of(id: String?) = id?.let(name) ?: "Someone"
    return ShareNames(of(pair?.first ?: entry?.idsOf("from")?.firstOrNull()), of(pair?.second ?: entry?.idsOf("to")?.firstOrNull()))
}

/** Opens Front history at Waiting for you; null where nothing can. */
internal val LocalHeldReview = staticCompositionLocalOf<(() -> Unit)?> { null }

/** "2 changes waiting for you · Review": the quiet row over what waits, wherever that is shown. */
@Composable
internal fun WaitingRow(line: String, open: (() -> Unit)?, modifier: Modifier = Modifier) {
    val p = LocalChorusPalette.current
    Row(modifier.fillMaxWidth().heightIn(min = 48.dp).clip(RoundedCornerShape(12.dp)).background(p.surface2)
        .clickable(enabled = open != null, role = Role.Button) { open?.invoke() }.padding(horizontal = 12.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        Glyph(R.drawable.ic_alert, p.warn, 18.dp)
        Text("$line · Review", color = p.ink, fontSize = 14.sp, lineHeight = 19.sp, modifier = Modifier.weight(1f))
        Glyph(R.drawable.ic_chevron_right, p.ink3, 18.dp)
    }
}

/** Freeze exactly the question shown until confirmation. The model can change
 * underneath the drawer as other devices sync. */
internal data class ReverseQuestion(val apply: Boolean, val archived: List<Member>, val passed: Boolean = false) {
    fun defaults() = archived.filter(::onlyUs).map { it.id }
}

private fun onlyUs(m: Member) = m.visibility?.let { JSONObject(it).optString("mode") == "private" } ?: true

/** What the remap did beside its changes: its companions, and what the server made of its plan. */
private fun JSONObject.besides() = rowsOf("companions") + madeEdits(this)

private fun JSONObject.companionMembers(model: Model, kind: String) = besides()
    .filter { it.getString("kind") == kind }
    .mapNotNull { model.member(it.optString("entity_id")) }
    .filter { it.id in model.ownMemberIds }.distinctBy { it.id }

internal fun reverseQuestion(row: JSONObject, model: Model) = ReverseQuestion(row.optBoolean("reversed"),
    row.companionMembers(model, "member.archive").filter { it.archived },
    row.besides().any { it.optString("kind") in listOf("member.set", "group.add_member", "handle.move") })

@Composable
private fun ReverseRemap(chorus: Chorus, owner: String, model: Model, row: JSONObject, close: () -> Unit) {
    var question by remember(row) { mutableStateOf(reverseQuestion(row, model)) }
    val (apply, archived, passed) = question
    val scope = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    val created = row.companionMembers(model, "member.create")
    var ticks by remember(question) { mutableStateOf(question.defaults()) }
    Drawer(close, if (apply) "Apply this remap again?" else "Reverse this remap?", dismissible = !busy, footer = {
        DrawerButton(if (apply) "Apply again" else "Reverse", {
            busy = true
            scope.launch {
                try {
                    val id = row.getString("id")
                    val current = chorus.model.value
                    val latest = chorus.remapContext().history.firstOrNull { it.getString("id") == id }
                    if (latest == null || reverseQuestion(latest, current) != question) {
                        if (latest != null) question = reverseQuestion(latest, current)
                        error = RemapDraft.CHANGED
                        return@launch
                    }
                    chorus.saveRemap(owner, current) { next -> reverseRemap(id, !apply, if (apply) emptyList() else ticks, next) }
                    close()
                } catch (e: CancellationException) { throw e }
                catch (e: Exception) { error = if (e.message == RemapDraft.CHANGED) RemapDraft.CHANGED else "Nothing was changed. ${e.message}" }
                finally { busy = false }
            }
        }, enabled = !busy)
        DrawerButton("Cancel", close, ButtonKind.Quiet, enabled = !busy)
    }) {
        if (apply) {
            RemapText("Members read the way it says again, from ${remapDate(row.getLong("effective_at"))}. Nothing else changes.")
            RemapText(RemapShare.APPLY_AGAIN_NOTE)
        } else {
            RemapText("Everyone reads as they did before it. Nothing written since is lost.")
            if (created.isNotEmpty()) RemapText(namesOf(created.map { it.shownName }) +
                if (created.size == 1) " stays, as an ordinary member." else " stay, as ordinary members.")
            if (passed) RemapText("Passed handles and group changes stay as they are.")
            RemapText(RemapShare.REVERSE_NOTE)
            archived.forEach { m ->
                ToggleRow("Unarchive ${m.shownName}", m.id in ticks, enabled = !busy) {
                    ticks = if (it) ticks + m.id else ticks - m.id
                }
                if (!onlyUs(m)) FormNote("Friends who can see ${m.shownName} will see ${m.shownName} again as soon as you confirm.")
            }
        }
        error?.let { FormNote(it, warning = true) }
    }
}
