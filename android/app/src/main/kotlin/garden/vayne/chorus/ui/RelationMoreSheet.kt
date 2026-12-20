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

@Composable
internal fun AdvancedRelationships(model: Model, member: String, edit: (String) -> Unit) {
    val rows = remember(model, member) {
        model.relationships.mapNotNull { link ->
            val f = RelationMore.fields(model.identityProjection, link.id) ?: return@mapNotNull null
            val ends = f.optJSONArray("ends") ?: return@mapNotNull null
            val people = List(ends.length()) { ends.getJSONObject(it) }
            if (people.none { it.optString("id") == member || it.optString("kind") == "group" &&
                    member in model.membership[it.optString("id")].orEmpty() }) return@mapNotNull null
            val names = people.joinToString { e ->
                val id = e.getString("id")
                model.groups.find { it.id == id }?.name ?: model.memberName(id)
            }
            link.id to "${model.relationshipTypes.find { it.id == link.typeId }?.name ?: "Relationship"} · $names"
        }
    }
    if (rows.isEmpty()) return
    var open by remember { mutableStateOf(false) }
    DrawerButton("Advanced", { open = !open }, ButtonKind.Quiet)
    if (open) for ((id, name) in rows) FormValueRow(name, "More") { edit(id) }
}

@Composable
internal fun DualSummary(chorus: Chorus, model: Model, id: String?, ends: List<String>, since: Long?) {
    val account = chorus.device?.accountId ?: return
    val lines by produceState<List<String>>(emptyList(), model, id, ends, since) {
        value = emptyList()
        value = try {
            withContext(Dispatchers.Default) {
                val row = id?.let { RelationMore.fields(model.identityProjection, it) }
                val draft = JSONObject(row?.toString() ?: "{}").put("type_id", DualEdit.typeId(account))
                    .put("ends", JSONArray(ends.map { JSONObject().put("role", "peer").put("kind", "member").put("id", it) }))
                if (since != null) draft.put("since_at", since)
                RelationMore.preview(model, account, id ?: "draft", draft, System.currentTimeMillis(), dual = true)
            }
        } catch (e: CancellationException) { throw e }
        catch (_: Exception) { listOf("Couldn't check this dual's effects.") }
    }
    for (line in lines) Text(line, color = LocalChorusPalette.current.ink2)
}

@Composable
private fun Choice(label: String, current: String, choices: Map<String, String>, select: (String) -> Unit) {
    var open by remember { mutableStateOf(false) }
    FormValueRow(label, choices[current] ?: current) { open = true }
    MenuDrawer(open, { open = false }, label) {
        for ((key, name) in choices) MenuRow(name, selected = current == key) { open = false; select(key) }
    }
}

@Composable
private fun Overrides(f: JSONObject, type: String, directional: Boolean, put: (String, Any) -> Unit) {
    val common = linkedMapOf("inherit" to "Follows \"$type\"", "null" to "Clear (defer to lower priority)", "off" to "Off")
    val directions = if (directional) mapOf("forward" to "From → To", "back" to "To → From", "custom" to "By direction") else emptyMap()
    @Composable fun sides(value: JSONObject, update: (JSONObject) -> Unit) {
        for ((key, title) in mapOf("forward" to "From → To", "back" to "To → From")) {
            Choice(title, value.opt(key)?.toString() ?: "inherit", common - "off" + mapOf("false" to "Off", "true" to "On")) {
                update(RelationMore.withDirection(value, key, when (it) {
                    "null" -> JSONObject.NULL
                    "true" -> true
                    "false" -> false
                    else -> "inherit"
                }))
            }
        }
    }
    val scopes = mapOf("fronts" to "Our front card and switcher", "lists" to "Our member lists", "others" to "Friends and shared spaces")
    for ((key, name) in RelationMore.effects) {
        val raw = f.opt(key)
        val choices = when (key) {
            "inseparable" -> common + ("true" to "On")
            "one_shown" -> common + ("scopes" to "Choose where")
            "present" -> common + ("purposes" to "Choose purposes")
            else -> common + directions + ("both" to "Both ways")
        }
        val current = when {
            raw === null -> "inherit"
            raw == false -> "off"
            key == "one_shown" && raw is JSONObject -> "scopes"
            key == "present" && raw is JSONObject && !raw.has("forward") && !raw.has("back") -> "purposes"
            raw is JSONObject -> "custom"
            else -> raw.toString()
        }
        Choice(name, current, choices) { v ->
            put(key, when (v) {
                "null" -> JSONObject.NULL
                "true" -> true
                "off" -> if (key == "inseparable") false else v
                "scopes" -> JSONObject().put("scopes", JSONArray().put("fronts"))
                "purposes" -> JSONObject()
                "custom" -> JSONObject().put("forward", "inherit").put("back", "inherit")
                else -> v
            })
        }
        if (current == "custom") sides(f.getJSONObject(key)) { put(key, it) }
        if (current == "purposes") {
            val map = f.getJSONObject(key)
            for ((purpose, title) in RelationMore.purposes) {
                val pair = map.optJSONObject(purpose)
                fun update(value: Any) = put(key, JSONObject(map.toString()).put(purpose, value))
                Choice(title, if (pair != null) "custom" else map.opt(purpose)?.toString() ?: "inherit",
                    common + directions + ("both" to "Both ways")) {
                    update(when (it) {
                        "null" -> JSONObject.NULL
                        "custom" -> JSONObject().put("forward", "inherit").put("back", "inherit")
                        else -> it
                    })
                }
                if (pair != null) sides(pair, ::update)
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
        if (key == "see_messages" && current !in common) Text("Opens messages restricted to specific members. Only applies inside your system.")
    }
}

@Composable
private fun ConditionBuilder(model: Model, account: String, condition: Any?, change: (Any) -> Unit) {
    var building by remember { mutableStateOf(false) }
    val people = model.active.associate { it.id to it.shownName } + model.groups.associate { it.id to it.name }
    val fronts = mapOf(account to "Body") + model.namedFronts?.channelChoices.orEmpty().associate { it.id to it.name }
    val layers = model.namedFronts?.liveLayers.orEmpty().associate { it.id to it.name }
        .ifEmpty { mapOf("front" to "Front", "cocon" to "Co-conscious", "present" to "Present") }
    val days = listOf("Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun")
    fun describe(c: Any): String {
        if (c !is JSONObject) return if (c == true) "Always" else "Never"
        for (op in listOf("all", "any")) c.optJSONArray(op)?.let { a ->
            return (0 until a.length()).joinToString(if (op == "all") " and " else " or ", "(", ")") { describe(a.get(it)) }
        }
        c.opt("not")?.let { return "Not (${describe(it)})" }
        c.optJSONObject("present")?.let { p ->
            val who = p.optJSONObject("who")
            val id = who?.optString("member")?.ifEmpty { who.optString("group") }
            val a = p.optJSONArray("layers")
            val selected = (0 until (a?.length() ?: 0)).joinToString { layers[a?.optString(it)] ?: "Unknown layer" }
            return "${people[id] ?: "Someone"} is in ${fronts[p.optString("front", account)] ?: "Unknown front"} (${selected.ifEmpty { "All layers" }})"
        }
        c.optJSONObject("time")?.let { t ->
            val a = t.optJSONArray("days")
            val selected = (0 until (a?.length() ?: 0)).joinToString { days[a!!.getInt(it) - 1] }
            return "Between ${t.optString("from")} and ${t.optString("to")} on ${selected.ifEmpty { "every day" }} (system time)"
        }
        return c.toString()
    }
    if (condition != null) {
        Text(describe(condition))
        DrawerButton("Clear condition", { change(JSONObject.NULL) }, ButtonKind.Quiet)
    }
    DrawerButton("Only active when…", { building = !building }, ButtonKind.Neutral)
    if (!building) return
    var mode by remember { mutableStateOf("present") }
    var who by remember { mutableStateOf(people.keys.firstOrNull().orEmpty()) }
    var front by remember { mutableStateOf(account) }
    var selected by remember { mutableStateOf(emptyList<String>()) }
    var from by remember { mutableStateOf("09:00") }
    var to by remember { mutableStateOf("17:00") }
    var on by remember { mutableStateOf((1..7).toList()) }
    var negate by remember { mutableStateOf(false) }
    var join by remember { mutableStateOf("all") }
    Choice("Condition", mode, mapOf("present" to "Presence", "time" to "Time")) { mode = it }
    if (mode == "present") {
        Choice("Member or group", who, people) { who = it }
        Choice("Front", front, fronts) { front = it }
        Text("Layers · leave empty for all")
        for ((key, name) in layers) ToggleRow(name, key in selected) { selected = if (it) selected + key else selected - key }
    } else {
        ChorusField(from, { from = it }, label = { Text("From (HH:MM)") })
        ChorusField(to, { to = it }, label = { Text("To (HH:MM)") })
        days.forEachIndexed { i, day -> ToggleRow(day, i + 1 in on) { on = if (it) on + (i + 1) else on - (i + 1) } }
    }
    ToggleRow("Not", negate) { negate = it }
    if (condition != null) Choice("Combine", join, mapOf("all" to "And", "any" to "Or", "replace" to "Replace")) { join = it }
    val clock = Regex("(?:[01][0-9]|2[0-3]):[0-5][0-9]")
    DrawerButton("Apply condition", {
        val leaf = if (mode == "time") RelationMore.time(from, to, on.sorted())
            else RelationMore.presence(if (model.member(who) == null) "group" else "member", who, front, selected)
        val clause = if (negate) JSONObject().put("not", leaf) else leaf
        change(if (condition == null || join == "replace") clause else JSONObject().put(join, JSONArray().put(condition).put(clause)))
        building = false
    }, enabled = if (mode == "time") clock.matches(from) && clock.matches(to) && on.isNotEmpty() else who.isNotBlank())
}

@Composable
internal fun RelationMoreSheet(chorus: Chorus, model: Model, member: String, id: String, pendingNote: String?,
                              close: () -> Unit, saved: () -> Unit) {
    val account = chorus.device?.accountId ?: return
    val p = LocalChorusPalette.current
    val scope = rememberCoroutineScope()
    val original = remember(id) { RelationMore.fields(model.identityProjection, id) } ?: return
    val typeId = original.getString("type_id")
    val type = model.relationshipTypes.find { it.id == typeId }
    val typeFields = RelationMore.fields(model.identityProjection, typeId, "relationship_type")
    val directional = typeFields?.optBoolean("directional", type?.symmetric != true) ?: true
    var patch by remember { mutableStateOf(JSONObject().apply {
        if (pendingNote != null) put("note", pendingNote.trim().ifEmpty { null } ?: JSONObject.NULL)
    }) }
    fun put(key: String, value: Any) { patch = JSONObject(patch.toString()).put(key, value) }
    val f = remember(patch) { RelationMore.merged(original, patch) }
    var priority by remember { mutableStateOf(if (f.isNull("priority")) "" else f.optString("priority")) }
    var date by remember { mutableStateOf<String?>(null) }
    var record by remember { mutableStateOf(false) }
    var share by remember { mutableStateOf(false) }
    var audience by remember { mutableStateOf(Audience.PRIVATE) }
    var note by remember { mutableStateOf("${model.memberName(member)} · ${type?.name ?: "Relationship"} changed.") }
    var author by remember { mutableStateOf(member) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var review by remember(model.identityProjection, patch, record) { mutableStateOf<List<String>?>(null) }
    val revision = patch
    fun submit() {
        busy = true
        error = null
        scope.launch {
            try {
                val now = System.currentTimeMillis()
                require(priority.isEmpty() || (priority.toIntOrNull() ?: 1001) in -1000..1000) { "Use a priority from -1000 to 1000." }
                val since = if (record) now else f.optLong("since_at", Long.MIN_VALUE)
                require(since < f.optLong("until_at", Long.MAX_VALUE)) { "End the relationship after it starts." }
                val changed = "This relationship changed on another device. Open it again."
                check(RelationMore.fields(model.identityProjection, id).toString() == original.toString()) { changed }
                val lines = withContext(Dispatchers.Default) { RelationMore.preview(model, account, id, f, now, record = record) }
                if (patch !== revision) return@launch
                if (review != lines) {
                    review = lines
                } else {
                    chorus.saveRelationshipBatch { live, owner, at ->
                        check(owner == account && RelationMore.fields(live, id).toString() == original.toString() &&
                            RelationMore.fields(live, typeId, "relationship_type").toString() == typeFields.toString()) { changed }
                        val journal = if (record && share) PostCompose.payload(model, account, "note", author, note,
                            "", "", audience.mode, "", "", bucketIds = audience.buckets) else null
                        RelationMore.plan(id, original, patch, record, at, journal, chorus::newId)
                    }
                    saved()
                }
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) { error = e.message ?: "Couldn't check this relationship." }
            finally { busy = false }
        }
    }
    Drawer(close, if (review == null) "More" else "Review changes", type?.name, dismissible = !busy, footer = {
        error?.let { Text(it, color = p.danger) }
        DrawerButton(if (review == null) "Review changes" else "Save changes", ::submit,
            enabled = !busy && (patch.length() > 0 || record), busy = busy)
        if (review != null) DrawerButton("Back", { review = null; error = null }, ButtonKind.Quiet, enabled = !busy)
    }) {
        if (review != null) {
            for (line in review.orEmpty()) Text(line, color = p.ink)
        } else {
            ToggleRow("Uncertain", !f.optBoolean("certain", true)) { put("certain", !it) }
            ConditionBuilder(model, account, f.opt("condition").takeUnless { f.isNull("condition") }) { put("condition", it) }
            for ((key, title) in mapOf("since_at" to "Since", "until_at" to "Until")) {
                if (record && key == "since_at") continue
                FormValueRow(title, if (f.isNull(key)) "Not set" else remapDate(f.getLong(key), true)) { date = key }
                if (!f.isNull(key)) DrawerButton("Clear $title", { put(key, JSONObject.NULL) }, ButtonKind.Quiet)
            }
            ChorusField(priority, { priority = it; put("priority", it.toIntOrNull() ?: JSONObject.NULL) },
                Modifier.fillMaxWidth(), label = { Text("Priority") })
            Text("Effect overrides for this relationship", color = p.ink)
            Overrides(f, type?.name ?: "Relationship", directional, ::put)
            ToggleRow("Update in place", !record, "Fixes a mistake. History reads as the updated relationship.") { record = false }
            ToggleRow("Record a change from now", record,
                "Ends the current relationship now and starts a new one, keeping earlier history as it was.") { record = true }
            if (record) {
                ToggleRow("Share a note to Journal", share) { share = it }
                if (share) {
                    Choice("Author", author, model.active.associate { it.id to it.shownName }) { author = it }
                    ChorusField(note, { note = it }, Modifier.fillMaxWidth(), label = { Text("Note") })
                    AudienceChip("Journal", audience, true, model.sharingBuckets, { audience = it ?: Audience.PRIVATE }, looks = model.bucketLooks)
                }
            }
        }
    }
    date?.let { key ->
        DateTimeDrawer(f.optLong(key, System.currentTimeMillis()), { put(key, it); date = null }, { date = null })
    }
}
