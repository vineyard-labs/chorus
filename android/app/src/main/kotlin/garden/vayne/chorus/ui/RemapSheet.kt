package garden.vayne.chorus.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import garden.vayne.chorus.data.*
import garden.vayne.chorus.designsystem.LocalChorusPalette
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.json.JSONObject
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.time.ZoneId

internal enum class RemapStep { Scope, Changes, Who, Mode, Heirs, When, Preview, Export, Confirm }

/** Kept only in memory. A rotation or a trip to the document picker must not lose a draft,
 * and member names must never go in the activity saved-state bundle. */
internal class RemapSession : androidx.lifecycle.ViewModel() {
    var owner: String? = null
    var draft by mutableStateOf<RemapDraft?>(null)
    var change by mutableStateOf<RemapChange?>(null)
    var step by mutableStateOf(RemapStep.Scope)
    var now by mutableStateOf(true)
    var input by mutableStateOf("")
    var exported by mutableStateOf(false)
    fun leaveHeirs() { input = "" }

    private var sharing: Pair<String, RemapSharePage>? = null

    /** What the open Remap page knows of sharing: it goes with the page, not with a phone that is turned. */
    fun sharing(owner: String, open: () -> RemapSharePage): RemapSharePage =
        sharing?.takeIf { it.first == owner }?.second ?: open().also { sharing = owner to it }

    fun pageClosed() {
        forgetDraft()
        sharing = null
    }

    fun forgetDraft() {
        draft = null
        change = null
        owner = null
        step = RemapStep.Scope
        now = true
        input = ""
        exported = false
    }
}

@Composable
internal fun RemapEditor(chorus: Chorus, model: Model, owner: String, session: RemapSession, close: (String?) -> Unit) {
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    val online by chorus.upToDate.collectAsState()
    val chatRefresh = rememberDeviceChatRevision(model)
    val reviewShown = remember(model, chatRefresh) { ChatOrganize.shown(model) }
    // §4.5: the maintainer. Without `ident4m` nobody is offered and none is written.
    val caps by chorus.capabilities.collectAsState()
    val mayKeep = caps.mayWrite("ident4m")
    var step by remember { mutableStateOf(session.step.coerceAtMost(RemapStep.Preview)) }
    var draft by remember { mutableStateOf(session.draft ?: RemapDraft(chorus.newId())) }
    var change by remember { mutableStateOf(session.change ?: RemapChange(chorus.newId())) }
    var discard by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var now by remember { mutableStateOf(session.now) }
    SideEffect {
        session.owner = owner
        session.step = step
        session.draft = draft
        session.change = change
        session.now = now
    }
    var preview by remember { mutableStateOf<RemapPreview?>(null) }
    var reviewedDraft by remember { mutableStateOf<RemapDraft?>(null) }
    var retry by remember { mutableIntStateOf(0) }
    var failed by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    var exporting by remember { mutableStateOf(false) }
    val exported = session.exported
    var exportFailed by remember { mutableStateOf(false) }
    val save = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/zip")) { uri ->
        if (uri != null) scope.launch(start = kotlinx.coroutines.CoroutineStart.UNDISPATCHED) {
            exporting = true
            exportFailed = false
            try {
                chorus.saveRemapExport(owner, context.contentResolver, uri)
                session.exported = true
            } catch (e: CancellationException) { throw e }
            catch (_: Exception) { exportFailed = true }
            finally { exporting = false }
        }
    }
    fun go(to: RemapStep) {
        error = null
        if (to == RemapStep.Preview) {
            preview = null
            reviewedDraft = null
        }
        if (step == RemapStep.Heirs) session.leaveHeirs()
        step = to
    }
    fun dismiss() {
        if (draft.changes.isEmpty() && change.from.isEmpty() && session.input.isEmpty()) close(null) else discard = true
    }
    fun name(id: String) = draft.name(model, id)
    fun names(ids: List<String>) = draft.names(model, ids)
    fun back() {
        when (step) {
            RemapStep.Scope -> dismiss()
            RemapStep.Changes -> go(RemapStep.Scope)
            RemapStep.Who -> go(if (draft.changes.isEmpty()) RemapStep.Scope else RemapStep.Changes)
            RemapStep.Mode -> go(RemapStep.Who)
            RemapStep.Heirs -> go(RemapStep.Mode)
            RemapStep.When -> go(RemapStep.Changes)
            RemapStep.Preview -> go(RemapStep.When)
            RemapStep.Export -> go(RemapStep.Preview)
            RemapStep.Confirm -> go(RemapStep.Export)
        }
    }
    fun edit(c: RemapChange = RemapChange(chorus.newId())) {
        session.input = ""
        change = c
        go(RemapStep.Who)
    }
    fun finishChange() {
        val changes = if (draft.changes.any { it.id == change.id })
            draft.changes.map { if (it.id == change.id) change else it } else draft.changes + change
        draft = draft.withChanges(changes)
        go(RemapStep.Changes)
    }
    suspend fun checkPreview(d: RemapDraft, snapshot: Model): RemapPreview {
        val source = chorus.remapContext(includeHistory = true)
        return withContext(Dispatchers.Default) { source.preview(snapshot, d, System.currentTimeMillis()) }
    }
    // a rotation just after the save brings the draft back; its remap must not be sent twice
    suspend fun alreadySaved() = chorus.remapContext().history.any { it.getString("id") == draft.id } ||
        chorus.heldView()?.optJSONObject("ops")?.let { ops ->
            ops.keys().asSequence().any { ops.getJSONObject(it).optString("entity_id") == draft.id }
        } == true
    LaunchedEffect(step, draft, retry, mayKeep) {
        if (step != RemapStep.Preview) return@LaunchedEffect
        val request = draft
        reviewedDraft = null
        failed = null
        try {
            if (alreadySaved()) return@LaunchedEffect close(RECORDED)
            val checked = checkPreview(request.asWritten(model, mayKeep), model)
            if (draft == request) {
                preview = checked
                reviewedDraft = request
            }
        }
        catch (e: CancellationException) { throw e }
        catch (e: Exception) { failed = e.message.orEmpty() }
    }
    fun record() {
        if (busy) return
        busy = true
        scope.launch {
            try {
                val connected = online
                var plan = false
                val reviewed = checkNotNull(preview)
                if (alreadySaved()) return@launch close(RECORDED)
                // A message arriving meanwhile changes the model but not the answer: look again
                // and go back only when the answer differs, or the model never holds still.
                for (left in 3 downTo 0) {
                    val current = chorus.model.value
                    fun written() = draft.asWritten(current, chorus.mayWriteCapability("ident4m"))
                    val toWrite = written()
                    val fresh = checkPreview(toWrite, current)
                    check(draft.problem(current) == null && fresh.settled && fresh.sameAs(reviewed, draft)) { RemapDraft.CHANGED }
                    if (left > 0 && current !== chorus.model.value) continue
                    val held = chorus.heldView()
                    chorus.saveRemap(owner, current) { next ->
                        val planMode = remapPlanMode(held, chorus.mayWriteCapability("ident3"))
                        check(written() == toWrite) { RemapDraft.CHANGED }
                        toWrite.offeredBy(fresh).batch(current, fresh, planMode, next).also { plan = planned(it.last { op -> op.entity == draft.id }.payload) }
                    }
                    break
                }
                close(recordedLine(connected, plan))
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) {
                if (e.message == RemapDraft.CHANGED) {
                    go(RemapStep.Preview)
                    error = RemapDraft.CHANGED
                } else error = "Nothing was changed. ${e.message}"
            }
            finally { busy = false }
        }
    }
    fun next() {
        when (step) {
            RemapStep.Scope -> if (draft.changes.isEmpty()) go(RemapStep.Who) else go(RemapStep.Changes)
            RemapStep.Changes -> {
                val problem = draft.copy(until = null).problem(model)
                if (problem == null) go(RemapStep.When) else error = problem
            }
            RemapStep.Who -> go(RemapStep.Mode)
            RemapStep.Mode -> if (change.mode?.hasHeirs == true) go(RemapStep.Heirs) else finishChange()
            RemapStep.Heirs -> finishChange()
            RemapStep.When -> {
                if (now) draft = draft.copy(start = System.currentTimeMillis())
                val problem = draft.problem(model)
                // what to do with later switches was answered for the old date
                draft = draft.copy(trash = emptySet())
                if (problem == null) go(RemapStep.Preview) else error = problem
            }
            RemapStep.Preview -> go(RemapStep.Export)
            RemapStep.Export -> if (exported) go(RemapStep.Confirm) else save.launch("chorus-export.zip")
            RemapStep.Confirm -> record()
        }
    }
    val question = when (step) {
        RemapStep.Scope -> "What changed?"
        RemapStep.Changes, RemapStep.Who -> "Who changed?"
        RemapStep.Mode -> "What happened to ${names(change.from)}?"
        RemapStep.Heirs -> when (change.mode) {
            ChangeMode.recreated -> "Who are they now?"
            ChangeMode.shared -> "Who shares with them?"
            else -> "Who takes over?"
        }
        RemapStep.When -> "When?"
        RemapStep.Preview -> "Check it over"
        RemapStep.Export -> "Save an export first?"
        RemapStep.Confirm -> "Record this remap?"
    }
    val button = when (step) {
        RemapStep.When -> "Preview"
        RemapStep.Heirs -> "Done"
        RemapStep.Mode -> if (change.mode?.hasHeirs == false) "Done" else "Next"
        RemapStep.Export -> when {
            exported || exporting -> "Next"
            exportFailed -> "Try again"
            else -> "Save a full export first"
        }
        RemapStep.Confirm -> if (busy) "Recording…" else "Record remap"
        else -> "Next"
    }
    val enabled = when (step) {
        RemapStep.Scope -> draft.scope != "local" || draft.root != null
        RemapStep.Changes -> draft.changes.isNotEmpty() && draft.missing(model).isEmpty()
        RemapStep.Who -> change.from.isNotEmpty()
        RemapStep.Mode -> change.mode != null
        RemapStep.Heirs -> change.to.isNotEmpty() && session.input.isBlank()
        RemapStep.Preview -> reviewedDraft == draft && preview?.settled == true
        RemapStep.Export -> exported || (online && !exporting)
        else -> true
    }
    // Back and a swipe can hide the Material sheet before onDismissRequest. Recreate
    // it on Keep editing, with the same draft and step.
    if (!discard) key(step) {
        val config = LocalConfiguration.current
        val compact = config.screenWidthDp / LocalDensity.current.fontScale < 285 ||
            config.screenHeightDp / LocalDensity.current.fontScale < 420
        val actions: @Composable ColumnScope.() -> Unit = {
            error?.let { FormNote(it, warning = true) }
            // down here, so an answer does not push the rows under the finger
            if (step == RemapStep.Preview && preview != null && failed == null && reviewedDraft != draft)
                FormNote("Working out what changes…")
            if (step == RemapStep.Export)
                DrawerButton("Continue without", { go(RemapStep.Confirm) }, ButtonKind.Neutral, enabled = !exporting)
            val previous = if (step == RemapStep.Scope) "Cancel" else "Back"
            val showNext = step != RemapStep.Preview || enabled
            if (compact) {
                if (showNext) DrawerButton(button, ::next, enabled = enabled && !busy)
                DrawerButton(previous, ::back, ButtonKind.Quiet, enabled = !busy && !exporting)
            } else Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                DrawerButton(previous, ::back, ButtonKind.Quiet, enabled = !busy && !exporting, modifier = Modifier.weight(1f))
                if (showNext) DrawerButton(button, ::next, enabled = enabled && !busy, modifier = Modifier.weight(2f))
            }
        }
        // Keep long member lists and large text out of the two-line header.
        val inlineQuestion = compact || step == RemapStep.Mode
        Drawer(::dismiss, "New remap", question.takeUnless { inlineQuestion }, dismissible = !busy,
            scroll = false, footer = if (compact) null else actions) {
            val picker = remember { MemberFilter() }
            LazyColumn(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                if (inlineQuestion) item { RemapText(question, true) }
                when (step) {
                    RemapStep.Scope -> {
                        block {
                            listOf(Triple("partial", "Some members", "One or more members changed."),
                                Triple("local", "Inside a subsystem", "Only members inside one subsystem changed."),
                                Triple("full", "Everyone", "The whole system changed. Every member is named.")).forEach { (id, label, line) ->
                                RemapOption(label, draft.scope == id, line) {
                                    if (draft.scope != id) {
                                        draft = draft.copy(scope = id, root = null)
                                        change = RemapChange(chorus.newId())
                                    }
                                }
                            }
                        }
                        if (draft.scope == "local") {
                            item { RemapText("Which subsystem?", true) }
                            val holders = model.ownActive.filter { Subsystems.groupOf(model, it.id) != null }
                            if (holders.isEmpty()) item { RemapText("No one here has a subsystem yet.") }
                            pickMembers(picker, holders, listOfNotNull(draft.root), false, {
                                "${Subsystems.including(model, listOf(it.id), model.ownMemberIds, lineage = null).size - 1} members inside"
                            }) {
                                if (draft.root != it) {
                                    draft = draft.copy(root = it)
                                    change = RemapChange(chorus.newId())
                                }
                            }
                            draft.root?.let { root ->
                                item { RemapText("Inside ${name(root)}", true) }
                                val tree = draft.inside(model)
                                remapRows(tree) { id ->
                                    RemapText(name(id))
                                    Subsystems.containers(model, id).filter { it.id in model.ownMemberIds && it.id != root && it.id !in tree }
                                        .forEach { FormNote("Also inside ${it.shownName}") }
                                }
                            }
                        }
                    }
                    RemapStep.Changes -> {
                        remapRows(draft.changes) { c ->
                            FormCard {
                                Column(Modifier.padding(12.dp)) {
                                    RemapText(c.line(::name), true)
                                    DrawerButton("Edit ${names(c.from)}'s change", { edit(c) }, ButtonKind.Quiet)
                                    DrawerButton("Remove ${names(c.from)}'s change", {
                                        change = RemapChange(chorus.newId())
                                        draft = draft.withChanges(draft.changes - c)
                                    }, ButtonKind.Quiet)
                                }
                            }
                        }
                        block {
                            if (draft.missing(model).isNotEmpty()) FormNote("Still to name: ${names(draft.missing(model))}.")
                            DrawerButton("Add a change", { edit() }, ButtonKind.Neutral)
                        }
                        val keepers = if (mayKeep) draft.maintainerChoices(model) else emptyList()
                        if (keepers.isNotEmpty()) {
                            block {
                                SectionLabel("Temporary maintainer (optional)")
                                FormNote("Keeps private chats open instead of closing them. Doesn't take over relationships.")
                            }
                            pickMembers(picker, keepers, listOfNotNull(draft.maintainer)) { id ->
                                draft = draft.copy(maintainer = id.takeIf { it != draft.maintainer })
                            }
                        }
                    }
                    RemapStep.Who -> {
                        item { RemapText("Pick several only if the same thing happened to all of them.") }
                        val used = draft.changes.filter { it.id != change.id }.flatMap { it.from }.toSet()
                        val inside = if (draft.scope == "local") draft.inside(model).toSet() else null
                        val choices = model.ownMembers.filter { it.id !in used && (inside == null || it.id in inside) }
                        if (draft.scope == "full") block {
                            DrawerButton("Pick everyone left", {
                                change = change.copy(from = (change.from + draft.missing(model)).distinct(), to = emptyList(), pass = null)
                            }, ButtonKind.Neutral)
                        }
                        pickMembers(picker, choices, change.from) { id ->
                            change = change.copy(from = change.from.toggle(id), to = change.to - id, pass = null)
                        }
                    }
                    RemapStep.Mode -> ChangeMode.entries.forEach { mode ->
                        block {
                            RemapOption(mode.label, mode == change.mode, mode.explanation) {
                                change = change.withMode(mode)
                            }
                        }
                    }
                    RemapStep.Heirs -> {
                        val input = session.input
                        block {
                            RemapText("New member", true)
                            ChorusField(input, { session.input = it }, Modifier.fillMaxWidth(), placeholder = { Text("Name") }, singleLine = true)
                            DrawerButton("Add", {
                                val id = chorus.newId()
                                draft = draft.copy(newNames = draft.newNames + (id to input.trim()))
                                change = change.copy(to = change.to + id)
                                session.input = ""
                            }, ButtonKind.Neutral, enabled = input.isNotBlank())
                        }
                        fun pick(id: String) {
                            change = change.copy(to = change.to.toggle(id), pass = change.pass?.takeUnless { it == id })
                        }
                        remapRows(draft.newNames.entries.toList()) { (id, label) ->
                            RemapOption(label, id in change.to, "New, visible to only us", multiple = true) { pick(id) }
                        }
                        item { RemapText("Or someone who is here", true) }
                        pickMembers(picker, model.ownActive.filter { it.id !in change.from }, change.to, pick = ::pick)
                        if (change.to.isNotEmpty()) block {
                            MoreRemap {
                                RemapText("Earlier records show", true)
                                RemapChoices(change.pastChoices(::name), change.past) { change = change.copy(past = it) }
                                val claimed = change.from.mapNotNull(model::member).filter { it.handles.isNotEmpty() }
                                if (claimed.isNotEmpty()) {
                                    RemapText("Handles", true)
                                    RemapText(claimed.flatMap { it.handles }.joinToString { "@$it" })
                                    RemapChoices(listOf("" to "Keep on ${namesOf(claimed.map { it.shownName })}") +
                                        change.to.map { it to "Pass to ${name(it)}" }, change.pass.orEmpty()) {
                                        change = change.copy(pass = it.ifEmpty { null })
                                    }
                                }
                            }
                        }
                    }
                    RemapStep.When -> block {
                        RemapChoices(listOf("now" to "Now", "other" to "Another time"), if (now) "now" else "other") {
                            now = it == "now"
                            if (!now && draft.start == 0L) draft = draft.copy(start = System.currentTimeMillis())
                        }
                        if (!now) {
                            RemapTime("Another time", draft.start) { draft = draft.copy(start = it) }
                            FormNote("It can be in the past.")
                        }
                        MoreRemap {
                            ToggleRow("Ends on", draft.until != null) {
                                draft = draft.copy(until = if (it) (if (now) System.currentTimeMillis() else draft.start) + 86400000 else null)
                            }
                            draft.until?.let { end -> RemapTime("Ends on", end) { draft = draft.copy(until = it) } }
                            FormNote("Leave it empty if it doesn't end.")
                        }
                    }
                    RemapStep.Preview -> {
                        val p = preview
                        when {
                            failed != null -> block {
                                RemapText("The preview didn't work", true)
                                FormNote("Nothing was changed. Try again, or go back and check the changes.", warning = true)
                                DrawerButton("Try again", { retry++ })
                                FormNote(failed.orEmpty())
                            }
                            p == null -> item { FormNote("Working out what changes…") }
                            else -> remapReview(model, draft, p, reviewShown) { draft = it }
                        }
                    }
                    RemapStep.Export -> block {
                        RemapText("A full export is a copy of everything, kept outside Chorus. It's there if you ever want to look back.")
                        if (exporting) FormNote("You can go on when the export is saved.")
                        if (!online && !exported) FormNote("The export needs a connection. You can continue without it.")
                        if (exportFailed) FormNote("The export didn't finish. Nothing was changed.", warning = true)
                    }
                    RemapStep.Confirm -> {
                        val p = checkNotNull(preview)
                        remapRows(draft.changes) { RemapText(it.line(::name), true) }
                        block {
                            RemapText(remapDate(draft.start, true) + (draft.until?.let { " until ${remapDate(it, true)}" } ?: ""))
                            if (p.created.isNotEmpty()) RemapText("${names(p.created)} will be created.")
                            if (p.archived.isNotEmpty()) RemapText("${names(p.archived)} will be archived.")
                            val count = p.countedSwitches(draft.trash).size
                            if (count > 0) RemapText(if (count == 1) "1 switch will move to Trash." else "$count switches will move to Trash.")
                            FormNote("You can reverse a remap later.")
                            val written = draft.asWritten(model, mayKeep)
                            if (written.maintainer != null) RelationshipWarnings(chorus, rememberReviewDevices(chorus), written) {
                                written.warningOps(chorus.newId())
                            }
                        }
                    }
                }
                if (compact) block(actions)
            }
        }
    }
    if (discard) Drawer({ discard = false }, "Discard this remap?") {
        RemapText("Nothing has been recorded.")
        DrawerButton("Discard", { close(null) }, ButtonKind.Danger)
        DrawerButton("Keep editing", { discard = false }, ButtonKind.Quiet)
    }
}

private const val RECORDED = "Remap recorded."

/** What the list says after recording; [plan]: the remap has edits or moves to Trash that the server makes. */
internal fun recordedLine(connected: Boolean, plan: Boolean): String = when {
    connected -> RECORDED
    plan -> "Remap recorded on this device. Its archives, handles and moves to Trash happen when you're online."
    else -> "Remap recorded on this device. Your other devices get it when you're online."
}

private fun List<String>.toggle(id: String) = if (id in this) this - id else this + id

@Composable
internal fun MoreRemap(content: @Composable () -> Unit) {
    var open by androidx.compose.runtime.saveable.rememberSaveable { mutableStateOf(false) }
    DrawerButton("More", { open = !open }, ButtonKind.Neutral)
    if (open) content()
}

/** Keep a single scroll surface for the whole step, including actions at large font sizes. */
internal fun LazyListScope.block(content: @Composable ColumnScope.() -> Unit) {
    item { Column(verticalArrangement = Arrangement.spacedBy(10.dp), content = content) }
}

/** Rows that hold state (a "Show all") need a key: rows above them come and go with the answers. */
internal fun <T> LazyListScope.remapRows(rows: List<T>, key: ((T) -> Any)? = null, content: @Composable (T) -> Unit) {
    items(rows, key) { row -> Column(verticalArrangement = Arrangement.spacedBy(10.dp)) { content(row) } }
}

private class MemberFilter {
    var query by mutableStateOf("")
    var archived by mutableStateOf(false)
}

private fun LazyListScope.pickMembers(filter: MemberFilter, members: List<Member>, picked: List<String>,
    multiple: Boolean = true, subtitle: (Member) -> String? = { null }, pick: (String) -> Unit) {
    val query = filter.query.takeIf { members.size > 8 }.orEmpty()
    if (members.size > 8) item { SearchField(query, { filter.query = it }, "Search members") }
    val matches = members.filter { it.shownName.contains(query, true) || it.name.contains(query, true) }
    if (matches.isEmpty() && query.isNotEmpty()) item { RemapText("No one matches.") }
    val (archived, active) = matches.partition { it.archived }
    val selected = picked.toSet()
    fun rows(list: List<Member>) = items(list, key = { "member:${it.id}" }) { m ->
        RemapOption(m.shownName, m.id in selected, subtitle(m), multiple) { pick(m.id) }
    }
    rows(active)
    if (archived.isNotEmpty()) {
        item { DrawerButton("Archived", { filter.archived = !filter.archived }, ButtonKind.Neutral) }
        if (filter.archived) rows(archived)
    }
}

@Composable
private fun RemapTime(label: String, value: Long, save: (Long) -> Unit) {
    val zone = ZoneId.systemDefault()
    var picking by remember { mutableStateOf(false) }
    FormValueRow(label, remapDate(value, true)) { picking = true }
    FormNote(zone.id)
    if (picking) DateTimeDrawer(value, onPick = { save(it); picking = false }, onDismiss = { picking = false }, title = label)
}
