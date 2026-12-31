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
        onDispose { if (!host.isChangingConfigurations) session.forgetDraft() }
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
    val online = status == Status.Live
    val review = LocalHeldReview.current
    var note by remember { mutableStateOf<String?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    // I3x M6: ask GET /remaps/sharing once when the Remap page opens.
    var sharingMode by remember { mutableStateOf<String?>(null) }
    var shareItems by remember { mutableStateOf<List<ShareItem>>(emptyList()) }
    var shareTarget by remember { mutableStateOf<Pair<JSONObject, ShareItem>?>(null) }
    var stopOtherError by remember { mutableStateOf<String?>(null) }
    var stoppingOther by remember { mutableStateOf<String?>(null) }
    val shareScope = rememberCoroutineScope()
    val bucketNames = remember(model.sharingBuckets) { model.sharingBuckets.toMap() }
    LaunchedEffect(owner) {
        val dev = chorus.device ?: return@LaunchedEffect
        val res = RemapShare.fetch(dev, online = chorus.status.value == Status.Live)
        if (res is ShareApiResult.Ok && res.data.mode == "on") {
            sharingMode = "on"
            shareItems = res.data.items
        } else {
            sharingMode = null
            shareItems = emptyList()
        }
    }
    fun updateShareItem(updated: ShareItem, toast: String?) {
        shareItems = shareItems.filterNot { it.remapId == updated.remapId } + updated
        if (toast != null) note = toast
        shareTarget?.let { (r, _) ->
            if (r.getString("id") == updated.remapId) shareTarget = r to updated
        }
    }
    // the status too: going offline changes what core can say about the ones that wait, and brings no new model
    LaunchedEffect(model, creating, reversing, status) {
        if (!creating && reversing == null) try {
            val context = chorus.remapContext()
            held = chorus.heldView()
            gone = context.goneNames
            history = context.history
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
    val shareById = remember(shareItems) { shareItems.associateBy { it.remapId } }
    val remapIds = remember(history) { history.orEmpty().map { it.getString("id") }.toSet() }
    val otherShares = remember(sharingMode, shareItems, remapIds) {
        if (sharingMode == "on") shareItems.filter { it.state == "on" && it.remapId !in remapIds } else emptyList()
    }
    shareTarget?.let { (row, item) ->
        val pair = RemapShare.oneToOneRemap(row)
        val firstEntry = row.rowsOf("entries").firstOrNull()
        val fromName = pair?.let { name(it.first) } ?: firstEntry?.idsOf("from")?.firstOrNull()?.let(::name) ?: "Someone"
        val toName = pair?.let { name(it.second) } ?: firstEntry?.idsOf("to")?.firstOrNull()?.let(::name) ?: "Someone"
        RemapShareDrawer(
            chorus = chorus,
            model = model,
            remapId = row.getString("id"),
            fromName = fromName,
            toName = toName,
            item = item,
            online = online,
            onUpdated = ::updateShareItem,
            onClose = { shareTarget = null },
        )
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
                        val share = if (sharingMode == "on") shareById[row.getString("id")] else null
                        if (share?.state == "on") {
                            Text(
                                RemapShare.sharedWithLine(share.audience, bucketNames),
                                color = LocalChorusPalette.current.ink2,
                                fontSize = 13.sp,
                                lineHeight = 18.sp,
                            )
                        }
                        DrawerButton(if (reversed) "Apply again" else "Reverse", { reversing = row }, ButtonKind.Neutral)
                        if (share?.state == "on") {
                            DrawerButton(RemapShare.SHARING_BUTTON, { shareTarget = row to share }, ButtonKind.Neutral)
                        } else if (share?.canShare == true) {
                            DrawerButton(RemapShare.SHARE_BUTTON, { shareTarget = row to share }, ButtonKind.Neutral)
                        }
                    }
                }
            }
        }
        if (otherShares.isNotEmpty()) {
            SectionLabel(RemapShare.OTHER_HEADING)
            stopOtherError?.let { FormNote(it, warning = true) }
            otherShares.forEach { item ->
                key("other-share:${item.remapId}") {
                    FormCard {
                        Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text(
                                RemapShare.sharedWithLine(item.audience, bucketNames),
                                color = LocalChorusPalette.current.ink2,
                                fontSize = 13.sp,
                                lineHeight = 18.sp,
                            )
                            DrawerButton(
                                RemapShare.STOP_BUTTON,
                                onClick = {
                                    val dev = chorus.device ?: return@DrawerButton
                                    stoppingOther = item.remapId
                                    stopOtherError = null
                                    shareScope.launch {
                                        val res = RemapShare.delete(dev, item.remapId, "the new name", online = online)
                                        stoppingOther = null
                                        when (res) {
                                            is ShareApiResult.Ok -> updateShareItem(res.data, RemapShare.STOPPED)
                                            is ShareApiResult.Err -> stopOtherError = res.message
                                        }
                                    }
                                },
                                kind = ButtonKind.Danger,
                                enabled = stoppingOther != item.remapId,
                            )
                        }
                    }
                }
            }
        }
    }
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
