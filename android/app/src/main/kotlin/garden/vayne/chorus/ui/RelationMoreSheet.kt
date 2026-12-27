package garden.vayne.chorus.ui

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import garden.vayne.chorus.data.*
import garden.vayne.chorus.designsystem.LocalChorusPalette
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject

private suspend fun fetchReviewDevices(chorus: Chorus): JSONObject? = try {
    chorus.authedCall("GET", "/me")
} catch (e: CancellationException) { throw e }
catch (_: Exception) { null }

internal class ReviewDevices(val me: JSONObject, val token: String)

/** Who this account's devices are, asked once; empty when they couldn't be, null until that is known. */
@Composable
internal fun rememberReviewSnapshot(chorus: Chorus): ReviewDevices? {
    val enabled by chorus.enabledCaps.collectAsState()
    val device = chorus.device?.deviceId ?: return null
    val snapshot by produceState<ReviewDevices?>(null, device, enabled) {
        val me = if (RelationMore.reviewDevicesEnabled(enabled)) fetchReviewDevices(chorus) else null
        value = ReviewDevices(me ?: JSONObject(), chorus.newId())
    }
    return snapshot
}

/** A new plan must get its own warning result before Save becomes available.
 * A failed device lookup is advisory, as in the other editors. */
@Composable
internal fun reviewedPlan(chorus: Chorus, plan: List<DualOp>): Boolean {
    val review = rememberReviewSnapshot(chorus) ?: return false
    var lines by remember(review, plan) { mutableStateOf<List<String>?>(null) }
    LaunchedEffect(review, plan) {
        lines = if (!review.me.has("account")) emptyList() else try {
            chorus.relationshipWarnings(review.me, review.token, plan)
        } catch (e: CancellationException) { throw e }
        catch (_: Exception) { emptyList() }
    }
    for (line in lines.orEmpty()) Text(line, color = LocalChorusPalette.current.warn)
    return lines != null
}

/** Fetch once per open sheet. Offline and incomplete drafts never prevent saving. */
@Composable
internal fun rememberReviewDevices(chorus: Chorus): ReviewDevices? {
    val enabled by chorus.enabledCaps.collectAsState()
    val device = chorus.device?.deviceId ?: return null
    if (!RelationMore.reviewDevicesEnabled(enabled)) return null
    val me by produceState<JSONObject?>(null, device) {
        value = fetchReviewDevices(chorus)
    }
    return remember(me) { me?.let { ReviewDevices(it, chorus.newId()) } }
}

@Composable
internal fun RelationshipWarnings(chorus: Chorus, me: ReviewDevices?, vararg keys: Any?, plan: () -> List<DualOp>) {
    val snapshot = me ?: return
    var lines by remember(snapshot, *keys) { mutableStateOf(emptyList<String>()) }
    LaunchedEffect(snapshot, *keys) {
        try {
            kotlinx.coroutines.delay(180)
            lines = withContext(Dispatchers.Default) { chorus.relationshipWarnings(snapshot.me, snapshot.token, plan()) }
        } catch (e: CancellationException) { throw e }
        catch (_: Exception) { lines = emptyList() }
    }
    for (line in lines) Text(line, color = LocalChorusPalette.current.warn)
}

@Composable
internal fun AdvancedRelationships(rows: List<RelationMore.PairRow>, edit: (String) -> Unit) {
    val ended = rows.filter { it.ended }
    val more = rows.filter { it.explicit && !it.ended }
    if (more.isNotEmpty()) {
        var open by remember { mutableStateOf(false) }
        DrawerButton("Advanced", { open = !open }, ButtonKind.Quiet)
        if (open) for (row in more) FormValueRow("${row.type} · ${row.title}", "More") { edit(row.id) }
    }
    if (ended.isNotEmpty()) {
        Text("Ended")
        for (row in ended) Text(listOfNotNull(row.type, row.title,
            row.since?.let { remapDate(it) }, row.until?.let { remapDate(it) }).joinToString(" · "))
    }
}

@Composable
internal fun DualSummary(chorus: Chorus, model: Model, from: List<Duals.Dual>, ends: List<String>, since: Long?) {
    val account = chorus.device?.accountId ?: return
    var open by remember { mutableStateOf(false) }
    DrawerButton("What this dual does", { open = !open }, ButtonKind.Neutral)
    if (!open) return
    val lines by produceState<List<String>>(emptyList(), model.identityProjection ?: model.authorshipProjection,
        from, ends, since, account) {
        value = try {
            withContext(Dispatchers.Default) {
                val now = System.currentTimeMillis()
                val draft = DualEdit.Draft(from, ends, since, since ?: now)
                val (id, row) = DualEdit.summary(model.identityProjection, checkNotNull(DualEdit.typeId(account)), draft)
                RelationMore.preview(model, account, id, row, now, dual = true)
            }
        } catch (e: CancellationException) { throw e }
        catch (_: Exception) { listOf(RelationMore.FAILED) }
    }
    for (line in lines) Text(line, color = LocalChorusPalette.current.ink2)
}

@Composable
private fun Choice(label: String, current: String, choices: Map<String, String>, select: (String) -> Unit) {
    var open by remember { mutableStateOf(false) }
    FormValueRow(label, choices[current] ?: if (current == "custom") "Different each way" else "One way") { open = true }
    MenuDrawer(open, { open = false }, label) {
        for ((key, name) in choices) MenuRow(name, selected = current == key) { open = false; select(key) }
    }
}

@Composable
private fun Overrides(f: JSONObject, type: String, sides: List<String>?, words: Words, put: (String, Any) -> Unit) {
    val common = linkedMapOf("inherit" to "Follows \"$type\"", "null" to "Clear (defer to lower priority)", "off" to "Off")
    val directions = if (sides != null) mapOf("forward" to "${sides[0]} → ${sides[1]}",
        "back" to "${sides[1]} → ${sides[0]}") else emptyMap()
    val scopes = mapOf("fronts" to "Our ${words.front} card and switcher", "lists" to "Our member lists", "others" to "Friends and shared spaces")
    for ((key, name) in RelationMore.effects) {
        when (key) {
            "see" -> Text("Chats & speaking")
            "present" -> Text("${words.fronting.replaceFirstChar { it.uppercase() }} & presence")
            "side" -> Text("Display")
        }
        val raw = f.opt(key)
        val choices = when (key) {
            "inseparable" -> common + ("true" to "Both ways")
            "one_shown" -> common + ("scopes" to "Choose where")
            "present" -> common + ("purposes" to "Choose for each")
            else -> common + directions + ("both" to "Both ways")
        }
        val current = when {
            raw === null -> "inherit"
            raw == false -> "off"
            key == "one_shown" && raw is JSONObject -> "scopes"
            key == "present" && raw is JSONObject && !raw.has("forward") && !raw.has("back") -> "purposes"
            raw is JSONObject -> RelationMore.direction(raw)
            else -> raw.toString()
        }
        Choice(name.replace("fronting", words.fronting), current, choices) { v ->
            put(key, when (v) {
                "null" -> JSONObject.NULL
                "true" -> true
                "off" -> if (key == "inseparable") false else v
                "scopes" -> JSONObject().put("scopes", JSONArray().put("fronts").put("lists"))
                "purposes" -> JSONObject()
                else -> v
            })
        }
        if (current == "purposes") {
            val map = f.getJSONObject(key)
            for ((purpose, title) in RelationMore.purposes) {
                fun update(value: Any) = put(key, JSONObject(map.toString()).put(purpose, value))
                Choice(title, RelationMore.direction(map.opt(purpose)),
                    common + directions + ("both" to "Both ways")) {
                    update(when (it) {
                        "null" -> JSONObject.NULL
                        else -> it
                    })
                }
            }
            Text("Never changes what friends see or when switch alerts go out.")
        }
        if (current == "scopes") {
            val a = f.getJSONObject(key).getJSONArray("scopes")
            val selected = List(a.length()) { a.getString(it) }
            for ((scope, label) in scopes) ToggleRow(label, scope in selected) {
                val next = if (it) selected + scope else selected - scope
                put(key, if (next.isEmpty()) "off" else JSONObject().put("scopes", JSONArray(next)))
            }
            if ("others" in selected) Text("Updates at your next normal reveal, never right when you switch.")
        }
        if (key == "see_messages" && current !in common) Text("Opens messages restricted to specific members. Only applies inside your ${words.system}.")
    }
}

@Composable
private fun ConditionBuilder(model: Model, account: String, nodes: List<JSONObject>?, change: (List<JSONObject>) -> Unit) {
    Text("Only active when…")
    if (nodes == null) {
        Text("This condition has parts that can't be changed here. It stays as it is unless you remove it.")
        DrawerButton("Remove condition", { change(emptyList()) }, ButtonKind.Quiet)
        return
    }
    val people = mapOf("" to "Choose someone") + model.ownActive.associate { it.id to it.shownName } +
        model.groups.associate { it.id to it.name }
    val fronts = mapOf(account to "Body") + model.namedFronts?.channelChoices.orEmpty().associate { it.id to it.name }
    val layers = model.namedFronts?.liveLayers.orEmpty().associate { it.id to it.name }
        .ifEmpty { mapOf("front" to "Front", "cocon" to "Co-conscious", "present" to "Present") }
    val days = listOf("Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun")
    if (nodes.isEmpty()) Text("Always active.")
    if (nodes.size > 1) Text("All of these have to be true.")
    for ((index, node) in nodes.withIndex()) {
        fun replace(next: JSONObject) = change(nodes.toMutableList().apply { set(index, next) })
        val p = node.optJSONObject("present")
        if (p != null) {
            val subject = p.getJSONObject("who")
            val who = subject.optString("member", subject.optString("group"))
            val front = p.optString("front", account)
            val selected = p.optJSONArray("layers")?.let { a -> List(a.length()) { a.getString(it) } }.orEmpty()
            fun update(id: String = who, at: String = front, ids: List<String> = selected) =
                replace(RelationMore.presence(if (model.groups.any { it.id == id }) "group" else "member",
                    id, if (at == account) "" else at, ids))
            Choice("Who", who, people) { update(id = it) }
            Choice("Is in", front, fronts) { update(at = it) }
            ToggleRow("Any layer", selected.isEmpty()) { update(ids = emptyList()) }
            for ((key, name) in layers) ToggleRow(name, key in selected) { update(ids = if (it) selected + key else selected - key) }
            for (key in selected.filterNot(layers::containsKey)) {
                ToggleRow(garden.vayne.chorus.data.FrontScene.REMOVED_LAYER, true) { update(ids = selected - key) }
            }
        } else {
            val time = node.getJSONObject("time")
            val from = time.optString("from")
            val to = time.optString("to")
            val on = time.optJSONArray("days")?.let { a -> List(a.length()) { a.getInt(it) } } ?: (1..7).toList()
            ChorusField(from, { replace(RelationMore.time(it, to, on)) }, label = { Text("Between") })
            ChorusField(to, { replace(RelationMore.time(from, it, on)) }, label = { Text("And") })
            Text("(${model.words.system} time)")
            days.forEachIndexed { i, day -> ToggleRow(day, i + 1 in on) {
                replace(RelationMore.time(from, to, (if (it) on + (i + 1) else on - (i + 1)).sorted()))
            } }
        }
        DrawerButton("Remove condition", { change(nodes.filterIndexed { i, _ -> i != index }) }, ButtonKind.Quiet)
    }
    if (nodes.size < 16) {
        DrawerButton("Add who is here", { change(nodes + RelationMore.presence("member", "", "", emptyList())) }, ButtonKind.Neutral)
        DrawerButton("Add a time", { change(nodes + RelationMore.time("09:00", "17:00", (1..7).toList())) }, ButtonKind.Neutral)
    }
}

@Composable
internal fun RelationMoreSheet(chorus: Chorus, model: Model, member: String, id: String, pendingNote: String?,
                              close: () -> Unit, saved: () -> Unit) {
    val account = chorus.device?.accountId ?: return
    val p = LocalChorusPalette.current
    val scope = rememberCoroutineScope()
    val original = remember(id) { RelationMore.fields(model.identityProjection, id) } ?: return
    val typeId = original.getString("type_id")
    val typeFields = RelationMore.fields(model.identityProjection, typeId, "relationship_type")
    var draft by remember { mutableStateOf(JSONObject().apply {
        if (pendingNote != null) put("note", pendingNote.trim().ifEmpty { null } ?: JSONObject.NULL)
    }) }
    val pair = remember(model.identityProjection, id, member) {
        RelationMore.pairs(model, member, System.currentTimeMillis()).find { it.id == id && !it.ended }
    }
    if (pair == null) {
        Drawer(close, RelationMore.CHANGED) { DrawerButton("Cancel", close) }
        return
    }
    var nodes by remember { mutableStateOf(RelationMore.clauses(original.opt("condition"))) }
    val problem = RelationMore.problem(nodes)
    fun put(key: String, value: Any) {
        draft = JSONObject(draft.toString()).put(key, value)
    }
    val patch = remember(draft) {
        JSONObject().apply {
            for (key in draft.keys()) if (!RelationMore.unchanged(original, key, draft.get(key))) this.put(key, draft.get(key))
        }
    }
    val f = remember(draft) { RelationMore.merged(original, draft) }
    val reviewDevices = rememberReviewDevices(chorus)
    val dirty = patch.length() > 0
    val current = dirty && remember(original) { RelationMore.canRecord(original, System.currentTimeMillis(), true) }
    var fresh by remember(current) { mutableStateOf(false) }
    val record = fresh && current
    val authors = MemberDirectory.frontingIds(model).filter { it in model.ownMemberIds }
        .ifEmpty { listOf(pair.firstId).filter { it in model.ownMemberIds } }
    var share by remember { mutableStateOf(false) }
    var audience by remember { mutableStateOf(Audience.PRIVATE) }
    var note by remember { mutableStateOf("${pair.everyone}'s relationship changed: ${pair.type}.") }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    val caps by chorus.capabilities.collectAsState()
    val allowed = caps.mayWrite("ident4")
    var review by remember(model.identityProjection, patch, record) { mutableStateOf<List<String>?>(null) }
    val revision = patch
    val latestRevision by rememberUpdatedState(patch)
    suspend fun preview() = withContext(Dispatchers.Default) {
        RelationMore.preview(model, account, id, f, System.currentTimeMillis(), record = record)
    }
    LaunchedEffect(model.identityProjection, patch, record) {
        error = null
        if (problem == null) try {
            review = preview()
        } catch (e: CancellationException) { throw e }
        catch (e: Exception) { error = if (e.message == RelationMore.BLOCKED) RelationMore.BLOCKED else RelationMore.FAILED }
    }
    fun plannedOps(at: Long): List<DualOp> {
        val journal = if (record && share && authors.isNotEmpty() && note.isNotBlank()) PostCompose.payload(model, account, "note",
            authors.first(), note, "", "", audience.mode, "", "",
            bucketIds = audience.buckets, authorIds = authors) else null
        return RelationMore.plan(id, original, revision, record, at, journal, chorus::newId)
    }
    fun submit() {
        if (busy || !chorus.mayWriteCapability("ident4") || !dirty || review == null) return
        busy = true
        error = null
        scope.launch {
            try {
                val lines = preview()
                if (latestRevision !== revision || fresh != record) return@launch
                if (!RelationMore.canCommit(chorus.mayWriteCapability("ident4"), review, lines)) {
                    review = lines
                    return@launch
                }
                chorus.saveRelationshipBatch { live, owner, at ->
                    check(owner == account) { RelationMore.CHANGED }
                    RelationMore.checkWrite(chorus.mayWriteCapability("ident4"), original, RelationMore.fields(live, id),
                        typeFields, RelationMore.fields(live, typeId, "relationship_type"))
                    check(current == RelationMore.canRecord(original, at, dirty)) { RelationMore.MOVED }
                    plannedOps(at)
                }
                saved()
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) { error = e.message ?: RelationMore.FAILED }
            finally { busy = false }
        }
    }
    Drawer(close, pair.title, pair.type, dismissible = !busy, footer = {
        (if (!allowed) RelationMore.OFFLINE else problem ?: error)?.let { Text(it, color = p.danger) }
        DrawerButton("Save", ::submit, enabled = allowed && !busy && dirty && review != null && problem == null, busy = busy)
        DrawerButton("Cancel", close, ButtonKind.Quiet, enabled = !busy)
    }) {
        ToggleRow("Uncertain", !f.optBoolean("certain", true)) { put("certain", !it) }
        ConditionBuilder(model, account, nodes) { next ->
            nodes = next
            put("condition", when (next.size) {
                0 -> JSONObject.NULL
                1 -> next.first()
                else -> JSONObject().put("all", JSONArray(next))
            })
        }
        Text("Effect overrides for this relationship", color = p.ink)
        Overrides(f, pair.type, pair.sides, model.words, ::put)
        if (dirty) RelationshipWarnings(chorus, reviewDevices, revision, record, model.identityProjection, share, note, audience) {
            plannedOps(System.currentTimeMillis())
        }
        for (line in review.orEmpty()) {
            Text(line, color = p.ink)
        }
        if (current) {
            ToggleRow("Update in place", !record, "Fixes a mistake. History reads as the updated relationship.") { fresh = false }
            ToggleRow("Record a change from now", record,
                "Ends the current relationship now and starts a new one, keeping earlier history as it was.") { fresh = true }
        }
        if (record) {
            if (authors.isNotEmpty()) ToggleRow("Share a note to Journal", share) { share = it }
            if (share) {
                ChorusField(note, { note = it }, Modifier.fillMaxWidth(), label = { Text("Note") })
                AudienceChip("Note", audience, true, model.sharingBuckets, { audience = it ?: Audience.PRIVATE }, looks = model.bucketLooks)
            }
        }
    }
}
