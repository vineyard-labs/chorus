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

@Composable
internal fun RelationshipTypesDrawer(chorus: Chorus, model: Model, advanced: Boolean, onDismiss: () -> Unit) {
    val account = model.viewerAccountId ?: return
    val owner = chorus.editorOwner
    val templates = remember(account) { typeTemplates(account) }
    val p = LocalChorusPalette.current
    var selected by remember(owner) { mutableStateOf<String?>(null) }
    val id = selected
    if (id == null) {
        Drawer(onDismiss, "Relationship types", footer = {
            DrawerButton("New relationship type", { selected = chorus.newId() })
        }) {
            for (type in model.relationshipTypes) {
                DrawerButton(type.name, { selected = type.id }, ButtonKind.Neutral)
            }
            if (advanced) {
                Text("Starter templates", color = p.ink, fontWeight = FontWeight.Bold)
                for ((key, template) in templates) {
                    DrawerButton(key.replaceFirstChar { it.uppercase() }, { selected = template.id }, ButtonKind.Neutral)
                    Text(starters.getValue(key), color = p.ink3)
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
    var expanded by remember(id) { mutableStateOf(false) }
    var confirming by remember(id, model) { mutableStateOf(false) }
    var impact by remember(id, model, draft) { mutableStateOf<TypeImpact?>(null) }
    LaunchedEffect(id, model, draft) {
        try {
            val snapshot = checkNotNull(chorus.exclusionEditorModel(model, account)?.identityProjection)
            val fields = snapshot.getJSONObject("rows").optJSONObject("relationship_type")
                ?.optJSONObject(id)?.takeIf { it.optBoolean("exists") }?.optJSONObject("fields") ?: JSONObject()
            val current = draft
            if (current == null) {
                draft = template?.let { it.value.draft(it.key, fields) } ?: TypeDraft(id, fields, fields)
            } else if (current.original.toString() != fields.toString()) {
                error = "This type changed on another device. Open it again."
            } else if (current.valid) {
                delay(180)
                impact = withContext(Dispatchers.Default) { model.previewType(account, current) }
            }
        } catch (e: CancellationException) { throw e }
        catch (_: Exception) { error = "Could not check this change. Open the type again." }
    }
    val d = draft
    val preview = impact
    fun save(delete: Boolean = false) {
        if (d == null || busy || preview == null) return
        busy = true
        scope.launch {
            try {
                chorus.saveRelationshipType(owner, model, d, delete)
                close()
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) { error = e.message ?: "Could not save this type." }
            finally { busy = false }
        }
    }
    if (confirming && preview != null) {
        Drawer({ confirming = false }, preview.title, footer = {
            DrawerButton("Save changes", { save() }, enabled = !busy)
            DrawerButton("Back", { confirming = false }, ButtonKind.Quiet)
        }) {
            ImpactLines(preview)
            error?.let { Text(it, color = p.warn) }
        }
        return
    }
    Drawer(close, if (existing || template != null) "Edit relationship type" else "New relationship type",
        if (existing || template != null) null else "Name-only by default. Everyone's chats and fronting stay as they are.", footer = {
            DrawerButton(if (existing || template != null) "Save" else "Create type", {
                if (preview?.review == true) confirming = true else save()
            }, enabled = !busy && preview?.allowed == true && d?.patches()?.isNotEmpty() == true)
            DrawerButton("Cancel", close, ButtonKind.Quiet)
        }) {
        error?.let { Text(it, color = p.warn) }
        if (d == null) return@Drawer
        fun update(next: TypeDraft) { error = null; draft = next }
        @Composable fun field(key: String, label: String, hint: String = "") {
            ChorusField(d.text(key), { update(d.set(key, it.take(60))) }, Modifier.fillMaxWidth(),
                label = { Text(label) }, placeholder = { Text(hint) }, singleLine = true)
        }
        if (d.builtin) Text("Built-in template. You can change how it works, but it can't be deleted.", color = p.ink3)
        field("name", "Name", "e.g. Caretaker, Sibling, Co-host")
        RuleSwitch("Same both ways", d.same) { update(d.symmetric(it)) }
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
        if (advanced) {
            DrawerButton("Effects and rules", { expanded = !expanded }, ButtonKind.Neutral)
            Text(d.summary(), color = p.ink3)
            if (expanded) TypeRules(d, ::update)
        }
        d.problem?.let { Text(it, color = p.warn) }
        if (preview != null && !preview.allowed) {
            Text("Change these relationships before changing the shape: " + preview.blockers.joinToString(), color = p.warn)
        } else if (preview != null && !preview.review) {
            Column(Modifier.fillMaxWidth().background(p.line.copy(alpha = 0.2f)).padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(preview.title, color = p.ink, fontWeight = FontWeight.Bold)
                ImpactLines(preview)
            }
        }
        if (existing && !d.builtin) {
            val count = maxOf(model.relationships.count { it.typeId == id }, preview?.count ?: 0)
            if (count > 0) Text("In use by $count relationships. Remove or change those relationships before deleting this type.", color = p.ink3)
            DrawerButton("Delete", { save(true) }, ButtonKind.Danger, enabled = !busy && preview?.allowed == true && d.canDelete(count))
        }
    }
}

@Composable
private fun ImpactLines(impact: TypeImpact) {
    val p = LocalChorusPalette.current
    for (line in impact.lines) Text(line, color = if (line == impact.warning) p.warn else p.ink)
}

@Composable
internal fun RuleSwitch(label: String, checked: Boolean, change: (Boolean) -> Unit) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Text(label, color = LocalChorusPalette.current.ink, modifier = Modifier.weight(1f))
        ChorusSwitch(checked, change)
    }
}
