package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject
import uniffi.chorus_ffi.containsRowId
import uniffi.chorus_ffi.subsystemLink

/**
 * The seven switches of a subsystem (IDENTITY §5.6): how one reads, and what turning it writes.
 * `fixtures/subsystem_switches` is the contract, shared with web (subsystem-switches.ts). Whether they can be
 * turned at all is core's answer ([link]), never worked out here.
 */
internal object SubsystemSwitches {
    const val CHANGED = "This setting changed. Check it and try again."

    /** One direction of an effect, or of one purpose of `present`. */
    data class Slot(val effect: String, val way: String, val purpose: String? = null)

    /** A row with a list instead of one switch when [list]: each slot is on or off by itself. */
    class Switch(val key: String, private val text: String, val slots: List<Slot>, val list: Boolean = false) {
        constructor(key: String, text: String, vararg slots: Slot) : this(key, text, slots.toList())

        fun label(name: String): String = text.replace("{member}", name)
        fun isOn(on: Set<Slot>): Boolean = on.containsAll(slots)
    }

    val all = listOf(
        Switch("side", "Messages by anyone inside sit on our side", Slot("side", "back")),
        Switch("chat", "A chat with {member} is everyone's inside (they see and speak there)", Slot("see", "back"), Slot("act", "back")),
        Switch("posts", "{member}'s profile lists posts by direct members inside", Slot("posts", "forward")),
        Switch("see", "Chats of everyone inside come with {member}", Slot("see", "forward")),
        Switch("act", "{member} may speak in chats of everyone inside", Slot("act", "forward")),
        Switch("shown", "Everyone inside shows as fronting with {member}", Slot("shown", "back")),
        Switch("present", "Everyone inside counts for {member}'s speakers, @front, reads, alerts",
            RelationMore.purposes.keys.map { Slot("present", "back", it) }, list = true),
    )

    /** One tap: what each slot it is for should be. A list's flip names only what was tapped, so two quick ones add up. */
    class Flip(val switch: Switch, val to: Map<Slot, Boolean>) {
        constructor(switch: Switch, on: Boolean) : this(switch, switch.slots.associateWith { on })

        fun turnsSame(other: Flip) = to.keys == other.to.keys
        fun apply(on: Set<Slot>): Set<Slot> = on - to.filterValues { !it }.keys + to.filterValues { it }.keys
    }

    /** The [flips] still worth writing: of each switch the last, unless the sheet shows that already. A switch for two
     * effects reads as off with one of them on, so on and off again would take that one away if both were written.
     * Those already [sent] stay, and so does the last after one of them. */
    fun settled(on: Set<Slot>, flips: List<Flip>, sent: Set<Flip> = emptySet()): List<Flip> = flips.filterIndexed { i, flip ->
        flip in sent || (flips.drop(i + 1).none { it !in sent && it.turnsSame(flip) } &&
            (flips.any { it in sent && it.turnsSame(flip) } || shown(flip.apply(on)) != shown(on)))
    }

    /** What still waits of [flips] once [done] are as asked: an earlier tap on the same switch is over with them, also
     * one that was held back, or Save would turn on what was turned off again since. */
    fun after(flips: List<Flip>, done: Set<Flip>): List<Flip> = flips.filterIndexed { i, flip ->
        flip !in done && flips.drop(i + 1).none { it in done && it.turnsSame(flip) }
    }

    private fun shown(on: Set<Slot>) = all.flatMap { s -> if (s.list) s.slots.map(on::contains) else listOf(s.isOn(on)) }

    /** What the switches would act on. */
    sealed interface Link {
        data class Group(val id: String) : Link
        /** Another relationship decides it: [ends] as they count now. [group] is the group it links to, null when it is
         * no subsystem link at all but sits where that would be. [removed]: such a one that is gone and still in the
         * way, so there is nothing to open. */
        class Relationship(val id: String, val group: String?, val ends: JSONArray?, val removed: Boolean) : Link
        data object Unlinked : Link
    }

    data class View(val link: Link, val on: Set<Slot>)

    private val TABLES = listOf("relationship_type", "relationship", "pref", "member_group")
    private val PLAIN = listOf("inseparable", "one_shown")
    private const val INHERIT = "inherit"

    /** A row's fields whether or not it is deleted: a pref written after the delete brings the row back as it is. */
    fun raw(p: JSONObject, table: String, id: String): JSONObject? =
        p.optJSONObject("rows")?.optJSONObject(table)?.optJSONObject(id)?.takeIf { it.optBoolean("exists") }?.optJSONObject("fields")

    private fun pref(p: JSONObject, account: String, member: String): JSONObject? {
        val key = "${AccountPrefs.MEMBER_SUBSYSTEM}$member"
        return raw(p, "pref", "||$key") ?: raw(p, "pref", "$account||$key")
    }

    /** The name of the group the pref chose, also when that group is gone. */
    fun groupName(p: JSONObject, account: String, member: String): String =
        pref(p, account, member)?.optString("value")?.let { raw(p, "member_group", it) }?.optString("name").orEmpty()

    /** Core's answer; null while the pref names no group. */
    fun link(p: JSONObject, account: String, member: String, now: Long): Link? {
        val answer = ask(p, account, member, now) ?: return null
        if (answer.has("group")) return Link.Group(answer.getString("group"))
        if (!answer.has("relationship")) return Link.Unlinked
        val id = answer.getString("relationship")
        val ends = deciding(p, account, member, id, now)
        val f = raw(p, "relationship", id)
        val to = ends?.let { a -> List(a.length(), a::getJSONObject) }.orEmpty()
            .firstOrNull { it.optString("role") == "to" && it.optString("kind") == "group" }?.getString("id")
            ?.takeIf { f?.optString("type_id") == typeTemplates(account).getValue("contains").id }
        val group = to?.let { raw(p, "member_group", it)?.optString("name") ?: "a removed group" }
        return Link.Relationship(id, group, ends, group == null && f?.isNull("deleted_at") == false)
    }

    private fun ask(p: JSONObject, account: String, member: String, now: Long): JSONObject? {
        val rows = JSONObject()
        for (table in TABLES) p.optJSONObject("rows")?.optJSONObject(table)?.let { rows.put(table, it) }
        val text = subsystemLink(JSONObject().put("rows", rows).toString(), account, member, now)
        return if (text == "null") null else JSONObject(text)
    }

    /** The ends that row has now. On the link's own row `ends` may be a flip's, so the write that won says it; a row
     * that is only over, or yet to begin, still has the pref's group when the pref would win without its dates. */
    private fun deciding(p: JSONObject, account: String, member: String, id: String, now: Long): JSONArray? {
        val f = raw(p, "relationship", id) ?: return null
        if (id != containsRowId(account, member)) return f.optJSONArray("ends")
        if (!f.isNull("until_at") || !f.isNull("since_at")) {
            val rows = JSONObject()
            for (table in TABLES) p.optJSONObject("rows")?.optJSONObject(table)?.let { rows.put(table, it) }
            val relationships = JSONObject(rows.getJSONObject("relationship").toString())
            relationships.getJSONObject(id).getJSONObject("fields").run { remove("until_at"); remove("since_at") }
            ask(JSONObject().put("rows", rows.put("relationship", relationships)), account, member, now)
                ?.optString("group")?.takeIf { it.isNotEmpty() }?.let { return ends(member, it) }
        }
        return f.optJSONArray("explicit_ends") ?: f.optJSONArray("ends")
    }

    private fun ends(member: String, group: String) = JSONArray()
        .put(JSONObject().put("role", "from").put("kind", "member").put("id", member))
        .put(JSONObject().put("role", "to").put("kind", "group").put("id", group))

    /** What [fields] say about one direction: true, false, NULL, or "inherit" when nothing. */
    private fun side(fields: JSONObject?, slot: Slot): Any {
        var v = fields?.opt(slot.effect)
        if (slot.purpose != null && v is JSONObject) v = v.opt(slot.purpose)
        return when (v) {
            null, INHERIT -> INHERIT
            JSONObject.NULL, is Boolean -> v
            is JSONObject -> v.opt(slot.way) ?: INHERIT
            "off" -> false
            "both", slot.way -> true
            else -> JSONObject.NULL
        }
    }

    /** The stored row while its effects count (written for the pref's group), and the account's own Contains type. */
    private class Sides(p: JSONObject, account: String, member: String, group: String?) {
        val template = typeTemplates(account).getValue("contains")
        val stored = raw(p, "relationship_type", template.id)
        val type: JSONObject = stored ?: template.patches.reduce(RelationMore::merged)
        val row = raw(p, "relationship", containsRowId(account, member))?.takeIf { f ->
            f.optString("type_id") == template.id && f.optJSONArray("ends")?.let { a ->
                (0 until a.length()).any { i -> a.getJSONObject(i).let { it.optString("role") == "to" && it.optString("id") == group } }
            } == true
        }

        fun byType(slot: Slot) = side(type, slot) == true
        fun on(slot: Slot) = side(row, slot).let { if (it == INHERIT) byType(slot) else it == true }
    }

    fun view(p: JSONObject, account: String, member: String, now: Long): View? {
        val link = link(p, account, member, now) ?: return null
        val sides = Sides(p, account, member, pref(p, account, member)?.optString("value"))
        return View(link, all.flatMap { it.slots }.filterTo(LinkedHashSet(), sides::on))
    }

    /** The unit a flip writes, or nothing when it already reads that way. Asks core again whose link is in force:
     * throws [CHANGED], and nothing is written, unless it is still [group]'s. */
    fun plan(p: JSONObject, account: String, member: String, group: String, flip: Flip, now: Long, newId: () -> String): List<DualOp> {
        check(link(p, account, member, now) == Link.Group(group)) { CHANGED }
        val sides = Sides(p, account, member, group)
        val changed = flip.to.filter { (slot, on) -> sides.on(slot) != on }
        // a switch for two effects reads as off with one of them on: turning it off then changes nothing
        if (changed.isEmpty() || (!flip.switch.list && flip.to.keys.all(sides::on) == flip.to.values.all { it })) return emptyList()
        val turned = if (flip.switch.list) changed else flip.to
        fun written(effect: String, purpose: String? = null): Any {
            val pair = listOf("forward", "back").map { way ->
                val slot = Slot(effect, way, purpose)
                val on = turned[slot]
                way to when {
                    on == null -> side(sides.row, slot)
                    on == sides.byType(slot) -> INHERIT
                    on -> true
                    else -> JSONObject.NULL
                }
            }
            return if (pair.all { it.second == INHERIT }) INHERIT else JSONObject().apply { for ((way, v) in pair) put(way, v) }
        }
        val payload = JSONObject().put("form", "v2").put("type_id", sides.template.id).put("ends", ends(member, group))
            .put("visibility", Audience.PRIVATE.toJson())
            .put("migration_source", checkNotNull(pref(p, account, member)).getString("op_id"))
        for (effect in RelationMore.effects.keys) payload.put(effect, when (effect) {
            in PLAIN -> sides.row?.opt(effect) ?: INHERIT
            "present" -> RelationMore.purposes.keys.map { it to written(effect, it) }.let { each ->
                if (each.all { it.second == INHERIT }) INHERIT else JSONObject().apply { for ((purpose, v) in each) put(purpose, v) }
            }
            else -> written(effect)
        })
        return buildList {
            if (sides.stored == null) for (patch in sides.template.patches) add(DualOp(newId(), "reltype.set", sides.template.id, patch))
            add(DualOp(newId(), "relationship.set", containsRowId(account, member), payload))
        }
    }

    /** Why the switches are disabled; null when they can be turned. [other]: who a deciding relationship is with. */
    fun blocked(link: Link, member: String, group: String, other: String): String? = when (link) {
        is Link.Group -> null
        is Link.Relationship -> "$member's relationship with $other decides this. Remove it to use these switches."
        Link.Unlinked -> "$member isn't linked to $group right now. Choose the subsystem again to use these switches."
    }
}
