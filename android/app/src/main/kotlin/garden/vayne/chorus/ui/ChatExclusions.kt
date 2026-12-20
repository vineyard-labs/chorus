package garden.vayne.chorus.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.Checkbox
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import garden.vayne.chorus.data.ChatChannel
import garden.vayne.chorus.data.ChatExclusions
import garden.vayne.chorus.data.ChatSpace
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.data.DeviceChatRefresh
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.designsystem.LocalChorusPalette
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

/**
 * Invalidate rendered exclusion answers at core's nextExpiryMs and whenever the screen resumes.
 * Compose callers include the returned revision in remember keys so guards are rebuilt and
 * re-resolved against the same model even without a projection change.
 */
@Composable
internal fun rememberDeviceChatRevision(model: Model): Long {
    val revision by DeviceChatRefresh.revision.collectAsState()
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(lifecycle) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) DeviceChatRefresh.resume()
        }
        lifecycle.addObserver(observer)
        onDispose { lifecycle.removeObserver(observer) }
    }
    LaunchedEffect(model) { DeviceChatRefresh.watch(model) }
    return revision
}

/**
 * Chat info > Advanced > Exclude members (IDENTITY §5.7, D-264; R2c). Account preference only:
 * available for all own channels and threads, never manager-gated. Writer controls enable only
 * with the reactive `ident4` capability acknowledgement (D-536).
 */
@Composable
internal fun ChatExclusionsSection(chorus: Chorus, model: Model, channel: ChatChannel, space: ChatSpace) {
    val p = LocalChorusPalette.current
    val caps by chorus.capabilities.collectAsState()
    val canWrite = caps.mayWrite("ident4")
    val accountId = model.viewerAccountId ?: chorus.device?.accountId.orEmpty()
    var open by rememberSaveable(channel.id) { mutableStateOf(false) }
    var editor by remember(model, accountId, open) { mutableStateOf(model.takeIf { it.identityProjection != null }) }
    LaunchedEffect(model, accountId, open) {
        if (open && editor == null) editor = chorus.exclusionEditorModel(model, accountId)
    }
    val revision = rememberDeviceChatRevision(model)
    val actions = rememberCoroutineScope()
    val stored = remember(model, accountId, channel.id, revision) { ChatExclusions.exclusionSelection(model, channel.id) }
    val storedKey = stored.joinToString("\u0000")
    val choices = remember(model, accountId, channel.id, revision) { ChatExclusions.exclusionChoices(model, channel.id) }
    val inherited = remember(model, accountId, channel.id, revision) { ChatExclusions.inheritedExclusions(model, channel.id) }
    val nameOf = remember(model, revision) { ChatExclusions.exclusionNameOf(model) }
    var selected by remember(channel.id, accountId) { mutableStateOf(stored) }
    var synced by remember(channel.id, accountId) { mutableStateOf(storedKey) }
    var dirty by remember(channel.id, accountId) { mutableStateOf(false) }
    var busy by remember(channel.id) { mutableStateOf(false) }
    var error by remember(channel.id) { mutableStateOf<String?>(null) }
    LaunchedEffect(storedKey) {
        if (storedKey != synced) {
            synced = storedKey
            selected = stored
            dirty = false
        }
    }
    val chosen = selected.distinct()
    val inseparable = remember(editor, open, accountId, chosen, revision) {
        if (!open || chosen.isEmpty()) emptyMap()
        else editor?.let { ChatExclusions.deviceInseparable(it, accountId) }.orEmpty()
    }
    val notes = remember(model, accountId, chosen, inseparable, inherited) {
        ChatExclusions.exclusionNotes(chosen, nameOf, inseparable, inherited)
    }
    fun toggle(id: String, checked: Boolean) {
        if (!canWrite) return
        val next = if (checked) (selected + id).distinct() else selected.filter { it != id }
        selected = next
        dirty = next.distinct().sorted() != stored.distinct().sorted()
    }
    Column(Modifier.fillMaxWidth().padding(top = 8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        HorizontalDivider(color = p.line)
        TextButton(onClick = { open = !open }, modifier = Modifier.padding(top = 8.dp)) {
            Text(if (open) "${ChatExclusions.ADVANCED} \u00b7 Hide"
                else "${ChatExclusions.ADVANCED} \u00b7 ${ChatExclusions.HEADING}",
                color = p.accent, fontSize = 13.sp, fontWeight = FontWeight.SemiBold)
        }
        if (open) {
            Text(ChatExclusions.HEADING, color = p.ink, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
            Text(ChatExclusions.exclusionCopy(space.kind), color = p.ink2, fontSize = 13.sp, lineHeight = 18.sp)
            if (choices.isEmpty()) {
                Text(ChatExclusions.NO_MEMBERS, color = p.ink2, fontSize = 13.sp)
            } else {
                for (choice in choices) {
                    val checked = choice.id in selected
                    val muted = choice.deleted || choice.archived
                    Row(Modifier.fillMaxWidth().heightIn(min = 44.dp)
                        .toggleable(checked, enabled = canWrite, role = Role.Checkbox) { toggle(choice.id, it) }
                        .padding(vertical = 2.dp),
                        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Checkbox(checked = checked, onCheckedChange = null, enabled = canWrite)
                        Text(choice.name, color = if (muted || !canWrite) p.ink3 else p.ink, fontSize = 14.sp)
                        if (choice.archived && !choice.deleted) {
                            Text(ChatExclusions.ARCHIVED, color = p.ink3, fontSize = 12.sp)
                        }
                    }
                }
            }
            for (note in notes) Text(note, color = p.ink3, fontSize = 12.sp, lineHeight = 17.sp)
            DrawerButton("Save", onClick = {
                if (!chorus.mayWriteCapability("ident4") || busy) return@DrawerButton
                actions.launch {
                    busy = true
                    error = null
                    try {
                        if (ChatExclusions.save(chorus, channel.id, selected)) dirty = false
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        error = e.message ?: "Could not save exclusions."
                    } finally {
                        busy = false
                    }
                }
            }, enabled = canWrite && editor != null && !busy && dirty, busy = busy)
            error?.let { Text(it, color = p.danger, fontSize = 13.sp) }
        }
    }
}
