package garden.vayne.chorus.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import garden.vayne.chorus.data.*
import garden.vayne.chorus.designsystem.LocalChorusPalette
import kotlinx.coroutines.*
import org.json.JSONObject

private val starters = mapOf(
    "dual" to "Alternates of one another. Only one shows at a time; they share chats, speaking, @front, reads and alerts.",
    "contains" to "A subsystem and the members inside it. Parts see and speak in the subsystem's chats.",
    "equivalent" to "Treated as the same member everywhere, including chats, @front, reads, alerts and exclusions.",
    "overseer" to "Looks over another member or group. Sees their chats and is listed beside them, without speaking for them.",
)

internal class TypeEditorState(val showRules: Boolean, writable: Boolean, preview: TypeImpact?, references: Int) {
    val rulesEnabled = showRules && writable
    private val total = preview?.count ?: 0
    private val used = maxOf(total, references)
    val canDelete = used == 0 && preview?.allowed == true
    val canReview = preview?.allowed == true && preview.review
    val conflict = when (val n = preview?.blockers?.size ?: 0) {
        0 -> null
        1 -> "1 relationship doesn't fit this shape. Change or remove it first."
        else -> "$n relationships don't fit this shape. Change or remove them first."
    }
    private fun count(n: Int) = if (n == 1) "1 relationship" else "$n relationships"
    val inUse = if (used == 0) null else
        "In use by ${count(used)}. Remove or change those relationships before deleting this type."
    val applyLabel = if (total == 0) "Save changes" else "Apply to ${count(total)}"
}

@Composable
internal fun RelationshipTypesDrawer(chorus: Chorus, model: Model, advanced: Boolean, onDismiss: () -> Unit) {
    val account = model.viewerAccountId ?: return
    val owner = chorus.editorOwner
    val templates = remember(account) { typeTemplates(account) }
    val p = LocalChorusPalette.current
    var selected by remember(owner) { mutableStateOf<String?>(null) }
    val caps by chorus.capabilities.collectAsState()
    val writable = caps.mayWrite("ident4") && chorus.mayWriteCapability("ident4")
    val id = selected
    if (id == null) {
        Drawer(onDismiss, if (advanced) "Relationships" else "Relationship types", footer = {
            DrawerButton("New relationship type", { selected = chorus.newId() })
        }) {
            if (advanced) {
                Text("Starter templates", color = p.ink, fontWeight = FontWeight.Bold)
                for ((key, template) in templates) {
                    DrawerButton(key.replaceFirstChar { it.uppercase() }, { selected = template.id }, ButtonKind.Neutral)
                    Text(starters.getValue(key), color = p.ink3)
                }
                Text("Your types", color = p.ink, fontWeight = FontWeight.Bold)
            }
            for (type in model.relationshipTypes) {
                if (advanced && templates.values.any { it.id == type.id }) continue
                Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                    Text(type.name, color = p.ink, modifier = Modifier.weight(1f))
                    ChoiceChip("Edit", { selected = type.id })
                }
            }
        }
        return
    }

    val template = templates.entries.find { it.value.id == id }
    val existing = model.relationshipTypes.any { it.id == id }
    val close: () -> Unit = { selected = null }
    val scope = rememberCoroutineScope()
    var draft by remember(id) { mutableStateOf<TypeDraft?>(null) }
    var error by remember(id) { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    var needsAdvanced by remember(id) { mutableStateOf(false) }
    var expanded by remember(id) { mutableStateOf(false) }
    val inputs = model.typeEditorKey
    var confirming by remember(id, inputs, draft) { mutableStateOf(false) }
    var impact by remember(id, inputs, draft) { mutableStateOf<TypeImpact?>(null) }
    var pendingConflict by remember(id, inputs, draft) { mutableStateOf(false) }
    LaunchedEffect(id, inputs, draft) {
        try {
            val live = chorus.typeEditorModel(model, account) ?: return@LaunchedEffect
            val fields = live.typeFields(id)
            val current = draft
            if (current == null) {
                draft = template?.let { it.value.draft(it.key, fields) } ?: TypeDraft(id, fields, fields)
            } else if (current.original.toString() != fields.toString()) {
                if (current.original.has("name") && !fields.has("name")) return@LaunchedEffect
                if (current.conflict(fields) == null) draft = current.rebase(fields)
                else {
                    // Keep the opening shape until Save acknowledges the conflict. Auto-rebasing
                    // here would let the first tap overwrite the other device's changes.
                    pendingConflict = true
                }
            } else if (current.valid) {
                delay(180)
                impact = withContext(Dispatchers.Default) { live.previewType(account, current) }
            }
        } catch (e: CancellationException) { throw e }
        catch (_: Exception) {
            // No write was attempted. Keep Save disabled until a fresh preview succeeds.
            impact = null
        }
    }
    val d = draft
    val reviewDevices = rememberReviewDevices(chorus)
    val preview = impact
    val state = TypeEditorState(advanced, writable, preview, LocalRelationships.usesOfType(model.relationships, id))
    val patches = d?.patches().orEmpty()
    val canSave = !busy && !needsAdvanced && (pendingConflict || (preview?.allowed == true && patches.isNotEmpty() &&
        (writable || d?.requiresIdent4(patches) == false)))
    fun save(delete: Boolean = false) {
        if (d == null || busy || (preview == null && !pendingConflict)) return
        error = null
        busy = true
        scope.launch {
            try {
                when (val result = chorus.saveRelationshipType(owner, d, delete, preview.takeIf { confirming }, advanced)) {
                    is TypePlan.Write -> close()
                    is TypePlan.Changed -> {
                        needsAdvanced = result.hidden
                        confirming = false
                        error = result.message
                        draft = result.resume
                    }
                    is TypePlan.Review -> {
                        impact = result.impact
                        confirming = true
                    }
                    is TypePlan.Blocked -> {
                        confirming = false
                        impact = result.impact
                    }
                    TypePlan.Refused -> confirming = false
                }
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) { error = "Could not save that. Try again." }
            finally { busy = false }
        }
    }
    val warningOps = { patches.map { DualOp(chorus.newId(), "reltype.set", id, it) } }
    if (confirming && state.canReview && preview != null) {
        Drawer({ confirming = false }, preview.title, footer = {
            DrawerButton(state.applyLabel, { save() }, enabled = canSave)
            DrawerButton("Back", { confirming = false }, ButtonKind.Quiet)
        }) {
            ImpactLines(preview)
            RelationshipWarnings(chorus, reviewDevices, inputs, draft, plan = warningOps)
            error?.let { Text(it, color = p.warn) }
        }
        return
    }
    Drawer(close, if (existing || template != null) "Edit relationship type" else "New relationship type",
        if (existing || template != null) null else "Name-only by default. Everyone's chats and fronting stay as they are.", footer = {
            DrawerButton(if (existing || template != null) "Save" else "Create type", {
                save()
            }, enabled = canSave)
            DrawerButton("Cancel", close, ButtonKind.Quiet)
        }) {
        error?.let { Text(it, color = p.warn) }
        if (d == null) return@Drawer
        fun update(next: TypeDraft) { if (!needsAdvanced) error = null; draft = next }
        @Composable fun field(key: String, label: String, hint: String = "") {
            ChorusField(d.text(key), { update(d.set(key, it.take(60))) }, Modifier.fillMaxWidth(),
                label = { Text(label) }, placeholder = { Text(hint) }, singleLine = true)
        }
        if (d.builtin) Text("Built-in template. You can change how it works, but it can't be deleted.", color = p.ink3)
        field("name", "Name", "e.g. Caretaker, Sibling, Co-host")
        RuleSwitch("Same both ways", d.same) { update(d.symmetric(it, basic = !advanced)) }
        if (!d.same) {
            Text("Use different names each way, like Mentor and Apprentice.", color = p.ink3)
            field("inverse_name", "Inverse name", "e.g. Apprentice")
        }
        field("color", "Colour", "#B38ACB")
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            for (hex in listOf("#B38ACB", "#D98A93", "#60AB98", "#699DD7", "#D8A359")) {
                Box(Modifier.size(36.dp).background(Color(android.graphics.Color.parseColor(hex)), CircleShape)
                    .clickable { update(d.set("color", hex)) })
            }
        }
        field("icon", "Icon")
        if (state.showRules) {
            DrawerButton("Effects and rules", { expanded = !expanded }, ButtonKind.Neutral)
            Text(d.summary(), color = p.ink3)
            if (expanded) TypeRules(d, state.rulesEnabled, ::update)
        }
        d.problem?.let { Text(it, color = p.warn) }
        if (state.conflict != null) {
            Text(state.conflict, color = p.warn)
        } else if (preview != null && !preview.review) {
            Column(Modifier.fillMaxWidth().background(p.line.copy(alpha = 0.2f)).padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(preview.title, color = p.ink, fontWeight = FontWeight.Bold)
                ImpactLines(preview)
                RelationshipWarnings(chorus, reviewDevices, inputs, draft, plan = warningOps)
            }
        }
        if (existing && !d.builtin) {
            state.inUse?.let { Text(it, color = p.ink3) }
            DrawerButton("Delete", { save(true) }, ButtonKind.Danger, enabled = !busy && state.canDelete)
        }
    }
}

@Composable
private fun ImpactLines(impact: TypeImpact) {
    val p = LocalChorusPalette.current
    for (line in impact.lines) Text(line, color = if (line == impact.warning) p.warn else p.ink)
}

@Composable
internal fun RuleSwitch(label: String, checked: Boolean, enabled: Boolean = true, change: (Boolean) -> Unit) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Text(label, color = LocalChorusPalette.current.ink, modifier = Modifier.weight(1f))
        ChorusSwitch(checked, change, enabled = enabled)
    }
}
