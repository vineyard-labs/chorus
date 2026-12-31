package garden.vayne.chorus.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.Alignment
import garden.vayne.chorus.designsystem.R
import garden.vayne.chorus.designsystem.LocalChorusPalette
import androidx.compose.ui.unit.dp
import garden.vayne.chorus.data.*
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

@Composable
internal fun MessageEditComposer(chorus: Chorus, model: Model, id: String, viewingAs: String? = null,
    ancestors: Map<String, ChatMessage> = emptyMap(), onDone: () -> Unit) {
    val account = chorus.device?.accountId
    val owner = chorus.editorOwner
    val actions = rememberCoroutineScope()
    val editor = rememberDurableEditor(chorus, "message-edit:$id", MessageEditorDraft::encode, MessageEditorDraft::decode) {
        MessageEditorDraft.open(requireNotNull(model.chatMessages.values.flatten().find { it.id == id }) { "This message is unavailable. Reopen Edit." })
    }
    val draft = editor.value
    if (draft == null) { DraftLoading(editor.error, editor::retry, onDone); return }
    val original = draft.original
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    val controllers = draft.parts.mapIndexed { i, part -> rememberRichEditor(editor, part, "part:$i") { saved, history ->
        saved.copy(parts = saved.parts.toMutableList().apply { set(i, history) })
    } }
    fun close() {
        if (!busy) try { editor.finish(); onDone() }
        catch (e: Exception) { error = "Could not discard this draft. Try again." }
    }
    fun save() {
        val currentAccount = chorus.device?.accountId
        val current = ChatOrganize.actionMessage(chorus.model.value, original.id, viewingAs, currentAccount.orEmpty())
        if (currentAccount == null || original.accountId != currentAccount || current == null || current.text != original.text ||
            current.entities != original.entities || current.segments != original.segments || current.accountId != currentAccount) {
            error = "The message changed. Close Edit and reopen it."
            return
        }
        busy = true; error = null
        controllers.forEach { it.capture() }
        val snapshot = requireNotNull(editor.value)
        actions.launch {
            try {
                val payload = withContext(Dispatchers.Default) {
                    ChatEdit.payload(original, snapshot.parts.map { it.current.text }, ChatEdit.names(original, model), snapshot.parts.map { it.legacyState() })
                }
                check(chorus.device?.accountId == account) { "The account changed. Reopen Edit in its account." }
                chorus.sendValidated(expectedEditorOwner = owner) { latest, acct ->
                    check(acct == account) { "The account changed. Reopen Edit in its account." }
                    val op = ChatExclusions.editOpNow(latest, acct, original, payload, viewingAs,
                        now = System.currentTimeMillis(), ancestors = ancestors, turn = this)
                        ?: throw IllegalStateException("This message is no longer available. Close Edit and reopen it.")
                    listOf(op) to Unit
                }
                editor.finish(); onDone()
            } catch (e: kotlinx.coroutines.CancellationException) { throw e }
            catch (e: Exception) { error = e.message ?: "Could not edit the message." }
            finally { busy = false }
        }
    }
    val p = LocalChorusPalette.current
    androidx.activity.compose.BackHandler { close() }
    Column(Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text("Edit message", color = p.accent, style = MaterialTheme.typography.labelMedium)
                Text(spoilerPreview(ChatPresentation.preview(original)), color = p.ink2, maxLines = 1,
                    overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
            }
            ChatIconButton(R.drawable.ic_close, "Cancel edit", ::close)
            IconButton(onClick = ::save, enabled = !busy && controllers.any { it.value.text.isNotBlank() }) {
                ChatIcon(R.drawable.ic_check, "Save edit", tint = p.accent)
            }
        }
        Column(Modifier.heightIn(max = 220.dp).verticalScroll(rememberScrollState())) {
            for ((i, controller) in controllers.withIndex()) {
                RichEditorField(controller, if (controllers.size == 1) "Message" else "Part ${i + 1} · " +
                    original.segments[i].authors.joinToString(" & ") { model.member(it)?.shownName ?: "Someone" },
                    enabled = !busy, minLines = 1, maxLines = 4, formatting = true)
            }
        }
        (error ?: editor.error)?.let { FormNote(it, warning = true) }
    }
}
