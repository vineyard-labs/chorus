package garden.vayne.chorus.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.runtime.collectAsState
import garden.vayne.chorus.data.DualOp
import garden.vayne.chorus.data.Group
import garden.vayne.chorus.data.memberName
import org.json.JSONArray
import garden.vayne.chorus.data.Api
import garden.vayne.chorus.data.Audience
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.data.DualEdit
import garden.vayne.chorus.data.Duals
import garden.vayne.chorus.data.LocalRelationships
import garden.vayne.chorus.data.Member
import garden.vayne.chorus.data.MemberDms
import garden.vayne.chorus.data.MemberRelationship
import garden.vayne.chorus.data.RelationMore
import garden.vayne.chorus.data.RelationshipRow
import garden.vayne.chorus.data.SubsystemSwitches
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.data.ProfileAudience
import garden.vayne.chorus.designsystem.LocalChorusPalette
import garden.vayne.chorus.designsystem.R
import kotlinx.coroutines.launch
import org.json.JSONObject

private const val GROUP_VISIBILITY = "Friends can see a group here only if they can see the group and everyone in it."

/**
 * F6.5: [member]'s relationships: those inside our system (with a Message button) and with people
 * elsewhere, each with its type and note; "+" adds one. Everything is the local projection and
 * queued ops; only the names of other systems' members come from the server.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun RelationshipsScreen(chorus: Chorus, model: Model, member: Member?, onClose: () -> Unit,
    onMessage: ((String, String) -> Unit)?, onOpenProfile: (String) -> Unit, group: Group? = null) {
    val source = member?.id ?: requireNotNull(group).id
    val caps by chorus.capabilities.collectAsState()
    val writable = caps.mayWrite("ident4")
    val p = LocalChorusPalette.current
    val actions = rememberCoroutineScope()
    var remote by remember { mutableStateOf<Map<String, String>>(emptyMap()) }
    var tab by rememberSaveable { mutableStateOf(0) }
    var adding by rememberSaveable { mutableStateOf(false) }
    // Add › Dual or Relationship (IDENTITY §5.4.1); a dual opens its own sheet
    var addMenu by rememberSaveable { mutableStateOf(false) }
    var dualOpen by remember { mutableStateOf<Pair<Duals.Dual?, Int>?>(null) }
    val mine = model.duals?.of(source).orEmpty()
    var editing by rememberSaveable { mutableStateOf<String?>(null) }
    var advancedRow by rememberSaveable { mutableStateOf<String?>(null) }
    var pendingNote by rememberSaveable { mutableStateOf<String?>(null) }
    var typesOpen by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(chorus.device?.session) {
        if (group != null) return@LaunchedEffect
        try {
            val dev = checkNotNull(chorus.device)
            val rows = Api.call("GET", dev.base, "/relationship-targets", null, dev.session).getJSONArray("items")
            remote = List(rows.length()) { i -> rows.getJSONObject(i).let { row -> row.getString("id") to
                row.optString("display_name").takeUnless { row.isNull("display_name") || it.isBlank() }.orEmpty().ifBlank { row.optString("name") } } }.toMap()
        } catch (e: kotlinx.coroutines.CancellationException) { throw e } catch (_: Exception) { }
    }
    val (rows, pairs) = remember(model, source, remote) { LocalRelationships.view(model, source, System.currentTimeMillis(), remote) }
    val inside = rows.filter { it.inside }
    val outside = rows.filter { !it.inside }
    val shown = if (tab == 0) inside else outside
    fun write(kind: String, id: String, payload: JSONObject, after: () -> Unit = {}) {
        if (busy) return
        busy = true; error = null
        actions.launch {
            try { chorus.create(kind, id, payload); after() }
            catch (e: kotlinx.coroutines.CancellationException) { throw e }
            catch (e: Exception) { error = e.message ?: "Could not update relationships." }
            finally { busy = false }
        }
    }
    fun add() { error = null; if (group == null) addMenu = true else adding = true }
    fun message(other: String) {
        val speaker = member?.takeIf { !it.archived } ?: return
        actions.launch {
            try { val (space, channel) = MemberDms.open(chorus, speaker, other); onMessage?.invoke(space, channel) }
            catch (e: kotlinx.coroutines.CancellationException) { throw e }
            catch (e: Exception) { error = e.message ?: "Could not start the message." }
        }
    }
    Column(Modifier.fillMaxSize().background(p.bg)) {
        Row(Modifier.fillMaxWidth().background(p.surface).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            ChatIconButton(R.drawable.ic_back, "Back", onClose)
            Column(Modifier.weight(1f).padding(horizontal = 8.dp)) {
                Text("Relationships", color = p.ink, style = MaterialTheme.typography.titleMedium)
                Text("${member?.shownName ?: group?.name} · ${inside.size + mine.size} inside" +
                    if (group != null) "" else ", ${outside.size} ${if (outside.size == 1) "friend" else "friends"}",
                    color = p.ink3, style = MaterialTheme.typography.bodySmall, maxLines = 1)
            }
            ChatIconButton(R.drawable.ic_plus_circle, "Add relationship", ::add)
        }
        // a group is only ever related to our own
        if (group == null) UnderlineTabs(listOf("Inside our system" to 0, "Friends" to 0), tab) { tab = it }
        if (error != null) Text(error.orEmpty(), color = p.danger, modifier = Modifier.padding(16.dp))
        LazyColumn(Modifier.weight(1f).fillMaxWidth()) {
            if (tab == 0 && member != null && model.duals != null) item(key = "duals") { Column { DualLines(chorus, model, member) { dualOpen = it to 0 } } }
            if (tab == 0) item { AdvancedRelationships(pairs) { advancedRow = it } }
            if (shown.isEmpty() && (tab != 0 || mine.isEmpty())) item { EmptyState(R.drawable.ic_users, "No relationships yet", action = "Add relationship", onAction = ::add) }
            items(shown, key = { it.id }) { row ->
                Row(Modifier.fillMaxWidth().clickable(role = Role.Button, onClickLabel = "Edit") { error = null; editing = row.id }.padding(horizontal = 16.dp, vertical = 12.dp),
                    horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    val other = row.otherId?.let { model.member(it) }
                    if (other != null) ChatAvatar(other, 48.dp)
                    else Avatar(row.name.take(1).uppercase(), "#7A93B8", 48.dp, ring = false)
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text(row.name, color = p.ink, fontWeight = FontWeight.SemiBold, fontSize = 16.sp)
                        row.otherId?.let { id -> model.handle(id) }?.let { Text("@$it", color = p.ink3, fontSize = 13.sp) }
                        Row(Modifier.clip(CircleShape).background(if (row.inside) p.accentSoft else p.surface3)
                            .padding(horizontal = 10.dp, vertical = 4.dp), verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                            if (!row.inside) Glyph(R.drawable.ic_globe, p.ink2, 13.dp)
                            Text(row.type, color = if (row.inside) p.accent else p.ink, fontSize = 12.sp, fontWeight = FontWeight.Medium)
                        }
                        if (pairs.any { it.id == row.id && it.uncertain }) Text("Uncertain", color = p.ink3)
                        row.note?.let { Text(it, color = p.ink2, fontSize = 14.sp, lineHeight = 20.sp) }
                    }
                    if (row.inside && other != null) Row(Modifier.clip(CircleShape).border(1.dp, p.line, CircleShape)
                        .clickable(role = Role.Button) { if (onMessage != null) message(other.id) else onOpenProfile(other.id) }
                        .padding(horizontal = 16.dp, vertical = 8.dp)) {
                        Text(if (onMessage != null) "Message" else "View", color = p.ink, fontSize = 14.sp, fontWeight = FontWeight.Medium)
                    }
                }
                androidx.compose.material3.HorizontalDivider(color = p.line, thickness = .5.dp)
            }
            item {
                Row(Modifier.fillMaxWidth().padding(16.dp).clip(RoundedCornerShape(14.dp)).border(1.dp, p.line, RoundedCornerShape(14.dp))
                    .clickable(role = Role.Button, onClick = ::add).padding(vertical = 16.dp),
                    horizontalArrangement = Arrangement.Center, verticalAlignment = Alignment.CenterVertically) {
                    Glyph(R.drawable.ic_user_plus, p.accent, 20.dp)
                    Text("Add relationship", color = p.accent, fontWeight = FontWeight.Medium, modifier = Modifier.padding(start = 8.dp))
                }
            }
        }
    }
    MenuDrawer(addMenu, { addMenu = false }, "Add") {
        MenuRow("Dual", R.drawable.ic_switch_arrows, "Alternates of each other: one shows at a time") { addMenu = false; dualOpen = mine.firstOrNull() to 0 }
        MenuRow("Relationship", R.drawable.ic_users, "Someone here, a friend, or someone outside Chorus") { addMenu = false; adding = true }
    }
    dualOpen?.let { (d, _) -> DualSheet(chorus, model, source, d) { dualOpen = null } }
    if (adding) AddRelationshipDrawer(chorus, model, source, group != null, remote, busy, error, writable,
        onAdvanced = { ops, needs ->
            busy = true; error = null
            actions.launch {
                try {
                    chorus.saveRelationshipBatch { _, _, _ ->
                        check(!needs || chorus.mayWriteCapability("ident4")) { RelationMore.OFFLINE }
                        ops
                    }
                    adding = false
                } catch (e: kotlinx.coroutines.CancellationException) { throw e }
                catch (e: Exception) { error = e.message ?: "Could not update relationships." }
                finally { busy = false }
            }
        }, onDismiss = { adding = false }, onTypes = { typesOpen = true }) { id, payload ->
        write("relationship.set", id, payload) { adding = false }
    }
    editing?.let { id ->
        val raw = model.relationships.find { it.id == id }
        val row = rows.find { it.id == id }
        if (raw == null || row == null) { editing = null; return@let }
        RelationshipEditor(model, raw, row, pairs, busy, error, writable, onMore = { note -> pendingNote = note; advancedRow = id },
            onWrite = ::write) { editing = null }
    }
    advancedRow?.let { id ->
        fun dismiss() { advancedRow = null; pendingNote = null }
        RelationMoreSheet(chorus, model, source, id, pendingNote, ::dismiss, { dismiss(); editing = null })
    }
    if (typesOpen) RelationshipTypesDrawer(chorus, model, advanced = false) { typesOpen = false }
}

/** One relationship: its note, who can see it, More, and Remove. */
@Composable
private fun RelationshipEditor(model: Model, raw: MemberRelationship, row: RelationshipRow, pairs: List<RelationMore.PairRow>, busy: Boolean,
    error: String?, writable: Boolean, onMore: ((String?) -> Unit)?, onWrite: (String, String, JSONObject, () -> Unit) -> Unit, onClose: () -> Unit) {
    val p = LocalChorusPalette.current
    val id = raw.id
    val stored = RelationMore.fields(model.identityProjection, id)
    val v2 = stored?.optString("form") == "v2"
    // only what needs ident4 waits for it (core says which): never Remove, never a plain edit
    val locked = row.needs && !writable
    fun patch(key: String, value: Any) = JSONObject().put(key, value).apply { if (v2) put("form", "v2") }
    var note by remember(id) { mutableStateOf(raw.note.orEmpty()) }
    var confirm by remember(id) { mutableStateOf(false) }
    Drawer(onClose, row.name, row.type, footer = {
        DrawerButton("Save", { onWrite("relationship.set", id, patch("note", note.trim().ifBlank { null } ?: JSONObject.NULL), onClose) }, enabled = !locked, busy = busy)
        DrawerButton("Remove relationship", { confirm = true }, ButtonKind.Quiet)
    }) {
        error?.let { Text(it, color = p.danger) }
        if (locked) Text(RelationMore.OFFLINE)
        if (row.groups) Text(GROUP_VISIBILITY)
        ChorusField(note, { note = it.take(300) }, label = { Text("Note") }, modifier = Modifier.fillMaxWidth())
        if (onMore != null && pairs.any { it.id == id && !it.ended }) DrawerButton("More", {
            onMore(note.takeIf { it != raw.note.orEmpty() })
        }, ButtonKind.Neutral)
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("Who can see it", color = p.ink2, modifier = Modifier.weight(1f))
            AudienceChip("Relationship", ProfileAudience.of(ProfileAudience.parse(raw.visibility)), true, model.sharingBuckets,
                onChange = { a -> onWrite("relationship.set", id, patch("visibility", (a ?: Audience.PRIVATE).toJson())) {} },
                enabled = !busy && !locked, looks = model.bucketLooks)
        }
    }
    if (confirm) ConfirmDrawer("Remove this relationship?", null, "Remove", {
        confirm = false; onWrite("relationship.delete", id, JSONObject(), onClose)
    }, { confirm = false }, danger = true)
}

/**
 * The relationship that decides [member]'s subsystem link, opened from the subsystem sheet. One the Relationships list
 * shows opens as it does there. Any other (the link's own row, one that is over, one between others) can be removed.
 */
@Composable
internal fun DecidingRelationship(chorus: Chorus, model: Model, member: String, link: SubsystemSwitches.Link.Relationship, onClose: () -> Unit) {
    val caps by chorus.capabilities.collectAsState()
    val actions = rememberCoroutineScope()
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    fun write(kind: String, id: String, payload: JSONObject, after: () -> Unit) {
        if (busy) return
        busy = true; error = null
        actions.launch {
            try { chorus.create(kind, id, payload); after() }
            catch (e: kotlinx.coroutines.CancellationException) { throw e }
            catch (e: Exception) { error = e.message ?: "Could not update relationships." }
            finally { busy = false }
        }
    }
    val (rows, pairs) = remember(model, member) { LocalRelationships.view(model, member, System.currentTimeMillis()) }
    val listed = rows.find { it.id == link.id }
    val raw = model.relationships.find { it.id == link.id }
    if (listed != null && raw != null) {
        RelationshipEditor(model, raw, listed, pairs, busy, error, caps.mayWrite("ident4"), null, ::write, onClose)
        return
    }
    val row = remember(model, link, member) { LocalRelationships.deciding(model, link, member) }
    var confirm by remember { mutableStateOf(false) }
    Drawer(onClose, row?.name ?: "someone", row?.type, dismissible = !busy, footer = {
        DrawerButton("Remove relationship", { confirm = true }, ButtonKind.Quiet, busy = busy)
    }) {
        error?.let { Text(it, color = LocalChorusPalette.current.danger) }
        row?.note?.let { Text(it, color = LocalChorusPalette.current.ink2) }
    }
    if (confirm) ConfirmDrawer("Remove this relationship?", null, "Remove", {
        confirm = false; write("relationship.delete", link.id, JSONObject(), onClose)
    }, { confirm = false }, danger = true)
}

/** Type, person, note and audience: one drawer; new types are made from the type row. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun AddRelationshipDrawer(chorus: Chorus, model: Model, source: String, group: Boolean, remote: Map<String, String>, busy: Boolean,
    error: String?, writable: Boolean, onAdvanced: (List<DualOp>, Boolean) -> Unit,
    onDismiss: () -> Unit, onTypes: () -> Unit, onSave: (String, JSONObject) -> Unit) {
    val p = LocalChorusPalette.current
    // Dual and Contains have dedicated editors. Keep both out of ordinary pairs.
    val types = LocalRelationships.pickerTypes(model.relationshipTypes, chorus.device?.accountId)
    var typeId by remember { mutableStateOf(types.firstOrNull()?.id.orEmpty()) }
    var target by remember { mutableStateOf("") }
    var external by remember { mutableStateOf(false) }
    var label by remember { mutableStateOf("") }
    var note by remember { mutableStateOf("") }
    var audience by remember { mutableStateOf(Audience.PRIVATE) }
    val account = chorus.device?.accountId
    val people = model.active.filter { it.id != source && (it.createdByAccountId == null || it.createdByAccountId == account) }.map { it.id to it.shownName } +
        remote.filterKeys { id -> model.member(id) == null && id != source }.map { it.key to it.value }
    @Composable fun Chip(text: String, on: Boolean, onClick: () -> Unit) {
        Text(text, color = if (on) p.accent else p.ink, fontSize = 14.sp, fontWeight = FontWeight.Medium,
            modifier = Modifier.clip(CircleShape).background(if (on) p.accentSoft else p.surface3).clickable(role = Role.RadioButton, onClick = onClick)
                .padding(horizontal = 14.dp, vertical = 8.dp))
    }
    var advanced by remember { mutableStateOf(group) }
    // the devices are asked for once, the first time Advanced opens, and kept while this drawer is up
    var reviewed by remember { mutableStateOf(group) }
    val devices = if (reviewed) rememberReviewDevices(chorus) else null
    var reverse by remember(typeId) { mutableStateOf(false) }
    var selected by remember(typeId, reverse) { mutableStateOf(emptyList<Pair<String, String>>()) }
    val fields = RelationMore.fields(model.identityProjection ?: model.authorshipProjection, typeId, "relationship_type")
    val result = if (!advanced || typeId.isBlank()) JSONObject() else {
        val input = JSONObject().put("account", account.orEmpty()).put("type", fields)
            .put("type_id", typeId).put("kind", if (group) "group" else "member").put("id", source)
            .put("swap", reverse).put("visibility", audience.toJson()).put("note", note.trim().ifBlank { null } ?: JSONObject.NULL)
            .put("targets", JSONArray().apply { selected.forEach { (kind, id) -> put(JSONObject().put("kind", kind).put("id", id)) } })
        JSONObject(uniffi.chorus_ffi.relationshipPicker(input.toString()))
    }
    fun plan(): List<DualOp> {
        val entity = chorus.newId()
        val patches = result.getJSONArray("patches")
        return (0 until patches.length()).map { DualOp(chorus.newId(), "relationship.set", entity, patches.getJSONObject(it)) }
    }
    val needs = LocalRelationships.needsIdent4(result)
    val blocked = advanced && needs && !writable
    val ready = if (advanced) !blocked && result.has("patches") else typeId.isNotBlank() && (if (external) label.isNotBlank() else target.isNotBlank())
    Drawer(onDismiss, "Add relationship", footer = {
        DrawerButton("Add relationship", {
            if (advanced) onAdvanced(plan(), needs) else {
                val to = if (external) null else target
                onSave(chorus.newId(), LocalRelationships.linkPayload(source, typeId, to, label.trim().takeIf { external && it.isNotBlank() },
                    note.trim().ifBlank { null }, audience))
            }
        }, enabled = ready, busy = busy)
    }) {
        if (error != null) Text(error, color = p.danger)
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            for (type in types) Chip(type.name, type.id == typeId) { typeId = type.id }
            Row(Modifier.clip(CircleShape).border(1.dp, p.line, CircleShape).clickable(role = Role.Button, onClick = onTypes)
                .padding(horizontal = 12.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                Glyph(R.drawable.ic_plus_circle, p.accent, 16.dp)
                Text(if (model.relationshipTypes.none { it.id != DualEdit.typeId(chorus) }) "New type" else "Types", color = p.accent, fontSize = 14.sp, modifier = Modifier.padding(start = 6.dp))
            }
        }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (!group) Chip("Advanced", advanced) { advanced = !advanced; reviewed = true }
            if (advanced) {
                val kinds = result.optJSONArray("kinds") ?: JSONArray()
                val name = model.group(source)?.name ?: model.memberName(source)
                when (result.optString("role")) {
                    "from" -> Text("From · $name")
                    "to" -> Text("To · $name")
                }
                if (result.optBoolean("swappable")) Chip("Swap direction", reverse) { reverse = !reverse }
                val choices = people.filter { it.first in model.ownMemberIds }.map { Triple("member", it.first, it.second) } +
                    model.groups.filter { it.id != source }.map { Triple("group", it.id, it.name) }
                val open = choices.filter { (kind) -> (0 until kinds.length()).any { kinds.getString(it) == kind } }
                if (open.isEmpty() && typeId.isNotBlank()) Text("No matching members or groups.")
                for ((kind, id, name) in open) {
                    val item = kind to id
                    Chip(name, item in selected) {
                        selected = when {
                            item in selected -> selected - item
                            !result.optBoolean("many") -> listOf(item)
                            result.optInt("left") > 0 -> selected + item
                            else -> selected
                        }
                    }
                }
            } else {
                for ((id, name) in people) Chip(name, !external && id == target) { external = false; target = id }
                Chip("Outside Chorus", external) { external = true }
            }
        }
        if (advanced && result.optBoolean("groups")) Text(GROUP_VISIBILITY)
        if (advanced && ready) RelationshipWarnings(chorus, devices, result.toString(), model.identityProjection) { plan() }
        if (blocked) Text(RelationMore.OFFLINE)
        if (!advanced && external) ChorusField(label, { label = it.take(100) }, label = { Text("Name") }, singleLine = true, modifier = Modifier.fillMaxWidth())
        ChorusField(note, { note = it.take(300) }, label = { Text("Note") }, modifier = Modifier.fillMaxWidth())
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("Who can see it", color = p.ink2, modifier = Modifier.weight(1f))
            AudienceChip("New relationship", audience, true, model.sharingBuckets, onChange = { audience = it ?: Audience.PRIVATE },
                enabled = !busy, looks = model.bucketLooks)
        }
    }
}
