package garden.vayne.chorus.ui

import androidx.compose.foundation.layout.*
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import garden.vayne.chorus.data.TypeDraft
import garden.vayne.chorus.data.purposes
import garden.vayne.chorus.designsystem.LocalChorusPalette
import org.json.JSONArray
import org.json.JSONObject

internal fun TypeDraft.summary() = buildList {
    fun on(key: String) = text(key) !in listOf("", "off")
    if (on("see")) add("Sees chats")
    if (on("act")) add("Speaks")
    if (on("see_messages")) add("Reads kept messages")
    if (fields.optBoolean("inseparable")) add("Excluded together")
    if (purposes.keys.any { fields.optJSONObject("present")?.optString(it).orEmpty() !in listOf("", "off") })
        add("Counts as present")
    if (fields.optJSONObject("one_shown") != null) add("One shown at a time")
    if (on("shown")) add("Shown fronting")
    if (on("side")) add("Same side")
    if (on("listed")) add("Listed")
    if (on("posts")) add("Shows posts")
    if (isNotEmpty()) add("Priority " + text("priority").ifEmpty { "0" })
}.joinToString(" · ").ifEmpty { "Off" }

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun TypeRules(d: TypeDraft, enabled: Boolean, update: (TypeDraft) -> Unit) {
    val p = LocalChorusPalette.current
    @Composable fun heading(label: String) = Text(label, color = p.ink, fontWeight = FontWeight.Bold)
    @Composable fun choices(label: String, options: Map<String, String>, value: String, select: (String) -> Unit) {
        Text(label, color = p.ink)
        FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            for ((key, title) in options) PickChip(title, key == value, enabled = enabled) { select(key) }
        }
    }
    @Composable fun flag(key: String, label: String, hint: String) {
        RuleSwitch(label, d.fields.optBoolean(key), enabled) { update(d.set(key, it)) }
        Text(hint, color = p.ink3)
    }
    val ways = buildMap {
        put("off", "Off")
        if (d.directional) {
            put("forward", "From → To")
            put("back", "To → From")
        }
        put("both", "Both ways")
    }
    @Composable fun effect(key: String, label: String, hint: String) {
        choices(label, ways, d.text(key).ifEmpty { "off" }) { update(d.set(key, it)) }
        Text(hint, color = p.ink3)
    }
    heading("Shape")
    choices("Who it connects", mapOf("pair" to "Pair (two ends)", "group" to "Group (two or more)"),
        d.text("arity").ifEmpty { "group" }) { update(d.set("arity", it)) }
    choices("Direction", mapOf("same" to "Same both ways", "one" to "One way (from → to)"),
        if (d.directional) "one" else "same") { update(d.withDirection(it == "one")) }
    for (role in d.roles) {
        heading(if (d.directional) "Allowed ends · " + role.replaceFirstChar { it.uppercase() } else "Allowed ends")
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            for ((kind, title) in mapOf("member" to "Members", "group" to "Groups")) {
                val kinds = d.kinds(role)
                PickChip(title, kind in kinds, enabled = enabled) {
                    val ends = JSONObject()
                    for (r in d.roles) ends.put(r, JSONArray(d.kinds(r)))
                    ends.put(role, JSONArray(if (kind in kinds) kinds - kind else kinds + kind))
                    update(d.set("ends", ends).set("directional", d.directional))
                }
            }
        }
    }
    flag("transitive", "Applies along chains", "If A connects to B and B to C, A also reaches C.")
    if (d.directional) flag("reciprocal", "Both sides must list each other", "Only acts when a relationship exists in both directions.")
    choices("One per member", buildMap {
        put("false", "Off")
        put("true", "Every end")
        if (d.directional) {
            put("from", "From end only")
            put("to", "To end only")
        }
    }, d.text("exclusive").ifEmpty { "false" }) { update(d.set("exclusive", it.toBooleanStrictOrNull() ?: it)) }
    Text("If two rows claim the same end, the older one wins and the newer one is set aside.", color = p.ink3)

    heading("Effects")
    heading("Chats & speaking")
    effect("see", "See private chats", "From sees To's private chats while From is here.")
    effect("act", "Speak in private chats", "From can speak in private chats kept to To.")
    effect("see_messages", "Read messages kept to them", "From can read messages restricted to To while From is fronting or co-conscious.")
    if (d.text("see_messages") !in listOf("", "off"))
        Text("Opens messages restricted to specific members. Only applies inside your system.", color = p.warn)
    flag("inseparable", "Excluded together", "Excluding one from a chat also excludes the other.")
    heading("Fronting & presence")
    heading("Count as present for…")
    for ((key, label) in purposes) {
        val present = d.fields.optJSONObject("present")
        choices(label, ways, present?.optString(key).orEmpty().ifEmpty { "off" }) {
            update(d.withPurpose(key, it))
        }
    }
    Text("Never changes what friends see or when switch alerts go out.", color = p.ink3)
    heading("Show only one at a time")
    val array = d.fields.optJSONObject("one_shown")?.optJSONArray("scopes") ?: JSONArray()
    val scopes = List(array.length()) { array.getString(it) }
    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        for ((key, label) in mapOf("fronts" to "Our front card and switcher", "lists" to "Our member lists",
            "others" to "Friends and shared spaces")) {
            PickChip(label, key in scopes, enabled = enabled) {
                val next = if (key in scopes) scopes - key else scopes + key
                update(d.set("one_shown", if (next.isEmpty()) "off" else JSONObject().put("scopes", JSONArray(next))))
            }
        }
    }
    if ("others" in scopes) Text("Updates at your next normal reveal, never right when you switch.", color = p.ink3)
    effect("shown", "Show as fronting with them", "Shows From beside To on your own front card (\"with To\"). Friends never see this.")
    heading("Display")
    effect("side", "Same side in chat", "From's messages sit on your side when To is speaking.")
    effect("listed", "List beside their name", "Shows \"${d.text("name")}: From\" on To's profile and front card.")
    effect("posts", "Show their posts on profile", "From's profile lists To's posts beside its own on your devices.")
    ChorusField(if (d.fields.has("priority")) d.text("priority") else "0", { update(d.set("priority", it)) },
        Modifier.fillMaxWidth(), enabled = enabled, label = { Text("Priority") }, singleLine = true)
    Text("When two relationships disagree on an effect, the higher number wins. Equivalent is 30, Dual is 25, Overseer is 10, Contains is 0.", color = p.ink3)
}
