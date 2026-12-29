package garden.vayne.chorus.data

import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale
import org.json.JSONArray
import org.json.JSONObject
import uniffi.chorus_ffi.countGroups
import uniffi.chorus_ffi.lineageResolveMany

/** An author line that differs from what was recorded. [seps]: what goes before each name.
 * [recorded]: the recorded members who read as someone else. [late]: written with the old id after
 * the remap (IDENTITY §4.10, §4.11). */
data class Byline(val ids: List<String>, val seps: List<String>, val recorded: List<String>, val late: Boolean) {
    fun names(name: (String) -> String): String = ids.indices.joinToString("") { seps[it] + name(ids[it]) }

    /** The note under the names (§13.1's fixed words). */
    fun note(name: (String) -> String): String =
        "recorded as ${Lineage.andNames(recorded.map(name))}" + if (late) " before the remap reached this device" else ""
}

/**
 * Whose a record is, and who a member is now (IDENTITY §4.2, slice I3e; web: lineage.ts). The one
 * reader of remap rows and of core's lineage resolver (D-443; LineageTest scans the source).
 *
 * Bound by [Model.parse] on the store thread and kept while the remap rows stand. Core is asked
 * twice, for everyone a change names at every time an answer can change, so no screen calls core
 * for a row. An account with no remaps has none of this. Only our own records are read (§4.8).
 */
class Lineage private constructor(private val rows: String, val me: String, private val maintainers: Map<String, String>, val at: Long, changes: List<Change>,
    private val ask: (String, String, Long, String) -> String, private val count: (String, String, Long) -> String) {
    /** Serialized projected remap tables for core entry points that read lineage alongside another rule. */
    internal val rawRows: String get() = rows
    /** Whether a remap in the way names a maintainer (§4.5): core then answers for the chats. */
    internal val hasMaintainer: Boolean get() = maintainers.isNotEmpty()
    /** One change of a remap that is not reversed. */
    data class Change(val remap: String, val entry: String, val mode: String, val from: List<String>, val to: List<String>,
        val effectiveAt: Long, val untilAt: Long?)
    /** One recorded id; unchanged when their lineage ended, and the record stays as it was. */
    data class Read(val ids: List<String>, val changed: Boolean, val late: Boolean)
    /** §4.5: all kept members in a private chat ended with no live heirs, plus the ending remap id. */
    data class ClosedChat(val memberIds: List<String>, val remapId: String?)
    /** A member's stretch of time; [group] tells apart fronts and layers that run side by side. */
    data class Stretch(val type: String, val id: String, val start: Long, val end: Long?, val group: String)
    /** Votes that count once: their places in the chip, who they count as and whose tap takes them away (§4.9). */
    data class Group(val votes: List<Int>, val heirs: List<String>, val taps: List<String>)
    private class Heirs(val ids: List<String>, val moved: Boolean, val why: List<Pair<String, String>>)

    private val changes = changes.sortedBy { it.effectiveAt }
    private val byEntry = changes.associateBy { it.remap to it.entry }
    /** Everyone a change starts from: any other id reads as itself. */
    private val named: List<String> = changes.flatMap { it.from }.distinct()
    /** The times an answer can change at; between two of them it is the same for every record. */
    private val edges: List<Long> = changes.flatMap { listOfNotNull(it.effectiveAt, it.untilAt) }.distinct().sorted()
    /** The next moment an answer changes on its own: a remap dated later starts, or one ends. */
    val until: Long = edges.firstOrNull { it > at } ?: Long.MAX_VALUE

    private val counted = HashMap<String, List<Group>>()
    private val records: List<Map<String, Read>>
    private val today: Map<String, Heirs>

    init {
        // the moment before the first edge, then each edge: one answer holds until the next
        val times = listOf(edges.first() - 1) + edges
        val all = resolve(times.flatMap { t -> named.map { it to t } }, "record")
        records = times.indices.map { k ->
            named.indices.associate { i -> named[i] to read(named[i], times[k], all[k * named.size + i]) }
        }
        today = named.zip(resolve(named.map { it to at }, "current")).toMap()
    }

    private fun resolve(items: List<Pair<String, Long>>, reading: String): List<Heirs> {
        val input = JSONArray().apply { for ((id, t) in items) put(JSONObject().put("id", id).put("written_at", t)) }
        val out = JSONArray(ask(rows, input.toString(), at, reading))
        return List(out.length()) {
            val h = out.getJSONObject(it)
            val why = h.getJSONArray("why")
            Heirs(strings(h.getJSONArray("ids")), !h.isNull("recorded_as") && !h.getBoolean("ended"),
                (0 until why.length()).mapNotNull { n -> why.getJSONObject(n).optJSONObject("lineage") }
                    .filter { s -> s.getString("from") == items[it].first }.map { s -> s.getString("remap") to s.getString("entry") })
        }
    }

    private fun read(id: String, writtenAt: Long, h: Heirs): Read {
        if (!h.moved) return Read(listOf(id), changed = false, late = false)
        val late = h.why.any { key -> byEntry[key].let { it != null && it.mode in MOVED_ON && writtenAt >= it.effectiveAt } }
        return Read(h.ids, true, late)
    }

    /** §4.2 `Record`: who a record of [id] written at [writtenAt] belongs to. */
    fun record(id: String, writtenAt: Long): Read =
        records[edges.count { it <= writtenAt }][id] ?: Read(listOf(id), changed = false, late = false)

    /** Whether a change starts from [id]: anyone else reads as themselves. */
    fun moved(id: String): Boolean = id in today

    /** §4.9: which votes (member and time) of each chip count as one; only [ReactionCounts] asks, on
     * the store thread. One call to core for all it has not answered yet: the same members at the
     * same stretch of time have one answer. */
    internal fun counts(chips: List<List<Pair<String, Long>>>): List<List<Group>> {
        val keys = chips.map { chip -> chip.joinToString(",") { (id, at) -> "$id@${edges.count { it <= at }}" } }
        val open = LinkedHashMap<String, List<Pair<String, Long>>>()
        keys.forEachIndexed { i, key -> if (key !in counted) open[key] = chips[i] }
        if (open.isNotEmpty()) {
            val input = JSONArray(open.values.map { chip -> JSONArray(chip.map { (id, at) -> JSONArray().put(id).put(at) }) })
            val out = JSONArray(count(rows, input.toString(), at))
            open.keys.forEachIndexed { i, key ->
                val groups = out.getJSONArray(i)
                counted[key] = List(groups.length()) { n ->
                    val g = groups.getJSONObject(n)
                    val votes = g.getJSONArray("votes")
                    Group(List(votes.length()) { votes.getInt(it) }, strings(g.getJSONArray("heirs")), strings(g.getJSONArray("taps")))
                }
            }
        }
        return keys.map { counted.getValue(it) }
    }

    /** Ours, or still waiting to sync. */
    fun ours(account: String?) = account.isNullOrEmpty() || account == me

    /** The author line of one of our records, or null when it reads as recorded (or isn't ours). */
    fun byline(account: String?, authors: List<String>, at: Long): Byline? {
        if (!ours(account) || authors.none { it in today }) return null
        val reads = authors.map { record(it, at) }
        val changed = authors.indices.filter { reads[it].changed }
        if (changed.isEmpty()) return null
        val seen = HashSet<String>()
        val groups = reads.map { r -> r.ids.filter(seen::add) }.filter { it.isNotEmpty() }
        return Byline(groups.flatten(),
            groups.flatMapIndexed { k, g -> g.indices.map { if (it > 0) between(it, g.size) else if (k > 0) " & " else "" } },
            changed.map { authors[it] }, changed.all { reads[it].late })
    }

    /** One subject of a switch at [at]: the same line as an author's. */
    fun subject(type: String, id: String, at: Long): Byline? = if (type == "member") byline(me, listOf(id), at) else null

    /** Who a mention of [id] written at [writtenAt] reads as; null when it reads as itself. */
    fun mention(id: String, writtenAt: Long, name: (String) -> String): String? =
        record(id, writtenAt).takeIf { it.changed }?.let { r -> "Reads as ${andNames(r.ids.map(name))}" }

    /** Front time by whom it belongs to: each stretch is cut where a remap changes who it reads as,
     * and each part counts for everyone it reads as, never twice for one person at one time.
     * [single]: a part that reads as several stays with the recorded member, so nobody counts as
     * fronting beside their own lineage. */
    fun <T> spans(list: List<T>, single: Boolean = false, stretch: (T) -> Stretch, part: (T, String, Long, Long?) -> T): List<T> {
        if (list.none { stretch(it).let { s -> s.type == "member" && s.id in today } }) return list
        val out = ArrayList<Pair<Stretch, T>>()
        val moved = HashSet<Pair<String, String>>()
        for (row in list) {
            val s = stretch(row)
            if (s.type != "member" || s.id !in today) { out += s to row; continue }
            val end = s.end ?: at
            val cuts = ArrayList<Pair<Long, Read>>()
            for (start in listOf(s.start) + edges.filter { it > s.start && it < end }) {
                val read = record(s.id, start)
                // another member's remap is no cut in this one's time
                if (cuts.lastOrNull()?.second?.ids != read.ids) cuts += start to read
            }
            cuts.forEachIndexed { i, (start, read) ->
                for (id in if (single && read.ids.size > 1) listOf(s.id) else read.ids) {
                    val p = s.copy(id = id, start = start, end = cuts.getOrNull(i + 1)?.first ?: s.end)
                    if (read.changed) moved += p.group to id
                    out += p to part(row, id, p.start, p.end)
                }
            }
        }
        if (moved.isEmpty()) return out.map { it.second }
        // someone's own time and time that came to them can overlap: the later one starts where the other ends
        val latest = HashMap<Pair<String, String>, Long>()
        return out.sortedBy { it.first.start }.mapNotNull { (s, row) ->
            val key = s.group to s.id
            if (s.type != "member" || key !in moved) return@mapNotNull row
            val start = maxOf(s.start, latest[key] ?: Long.MIN_VALUE)
            val end = s.end ?: Long.MAX_VALUE
            if (start >= end) return@mapNotNull null
            latest[key] = end
            if (start == s.start) row else part(row, s.id, start, s.end)
        }
    }

    fun fronts(list: List<FrontInterval>, single: Boolean = false): List<FrontInterval> = spans(list, single,
        { Stretch(it.subjectType, it.subjectId, it.startAt, it.endAt, it.level) },
        { row, id, start, end -> row.copy(subjectId = id, startAt = start, endAt = end) })

    fun named(list: List<NamedFrontInterval>, single: Boolean = false): List<NamedFrontInterval> = spans(list, single,
        { Stretch(it.presence.subjectType, it.presence.subjectId, it.startAt, it.endAt, "${it.frontId}|${it.presence.layerId}") },
        { row, id, start, end -> row.copy(presence = row.presence.copy(subjectId = id), startAt = start, endAt = end) })

    /** Read marks (§4.4): an heir has read as far as the furthest of their own and their lineage's. */
    fun marks(marks: List<ReadMark>): List<ReadMark> {
        val best = LinkedHashMap<String, ReadMark>()
        for (m in marks) for (member in record(m.member, m.at).ids) {
            val cur = best[member]
            if (cur == null || ReadTracking.compare(m.at, m.id, cur.at, cur.id) > 0) best[member] = m.copy(member = member)
        }
        return best.values.toList()
    }

    /** §4.2 `Current`: who [id] is now; nobody when their lineage ended. */
    fun current(id: String): List<String> = today[id]?.ids ?: listOf(id)

    /** §4.2 `Current` over a list, preserving first-seen order without duplicates. */
    fun currentIds(ids: Iterable<String>): List<String> = ids.flatMap(::current).distinct()

    /** Remap id that ended [id]'s lineage when no current heir remains (`closed_for_us` notice link). */
    fun endedBy(id: String): String? = today[id]?.takeIf { it.ids.isEmpty() }?.why?.lastOrNull()?.first

    /** §4.5: who keeps a chat open, from core's reasons ([why]): the maintainer each named remap has, as they read now. */
    internal fun maintainersIn(why: List<JSONObject>): List<String> = why.mapNotNull { it.optJSONObject("maintainer") }
        .flatMap { maintainers[it.getString("remap")]?.let(::current).orEmpty() }.distinct()

    /** §4.5: when all of our kept members in a chat ended with no live heirs, return them and the ending remap id. It
     * knows nothing of a maintainer: only [ChatManage.privateChatState] asks it, and answers everyone else. */
    fun closedFor(mine: List<String>): ClosedChat? {
        val uniq = mine.distinct()
        if (uniq.isEmpty() || uniq.any { current(it).isNotEmpty() }) return null
        return ClosedChat(uniq, uniq.firstNotNullOfOrNull(::endedBy))
    }

    /** The change that last moved [id] on, when it is in force. */
    private fun last(id: String): Change? = today[id]?.why?.lastOrNull()?.let(byEntry::get)

    /** The quiet line beside a member who is resting, in an unknown state or ended, unless someone
     * else's lineage has come to them since. */
    fun marker(id: String): String? {
        val e = last(id) ?: return null
        val words = when (e.mode) { "dormant" -> "dormant since"; "unknown" -> "unknown since"; "ended" -> "lineage ended"; else -> return null }
        if (named.any { it != id && id in current(it) && last(it)!!.effectiveAt > e.effectiveAt }) return null
        return "$words ${date(e.effectiveAt)}"
    }

    /** What has happened to [id] so far, oldest first, as their profile says it: the remap and its line. */
    fun lines(id: String, name: (String) -> String): List<Pair<String, String>> = changes
        .filter { it.effectiveAt <= at && (id in it.from || id in it.to) }
        .mapNotNull { e -> line(e, id, name)?.let { e.remap to it } }

    companion object {
        private val MOVED_ON = setOf("recreated", "replaced")

        /** §4.5 closure wording: `"<name> is no longer present"` or `"<A> and <B> are no longer present"`. */
        fun closedLine(memberIds: List<String>, name: (String) -> String): String =
            "${andNames(memberIds.map(name))} ${if (memberIds.size == 1) "is" else "are"} no longer present"

        /** §4.5, for Chat info: "Kept open by Moss after Kai's remap." [by] is who the maintainer reads as now. */
        fun keptOpenLine(by: List<String>, ended: List<String>, name: (String) -> String): String =
            "Kept open by ${andNames(by.map(name))} after ${andNames(ended.map(name))}'s remap."

        /** Expand member entries in a front/presence pool through `Current` lineage, OR-ing `isPrimary`. */
        fun resolveEntries(lineage: Lineage?, entries: List<Entry>): List<Entry> {
            if (lineage == null) return entries
            val byKey = LinkedHashMap<String, Entry>()
            for (e in entries) {
                if (e.subjectType != "member") {
                    byKey["${e.subjectType}:${e.subjectId}"] = e
                    continue
                }
                for (id in lineage.current(e.subjectId)) {
                    val prev = byKey["member:$id"]
                    byKey["member:$id"] = if (prev != null) prev.copy(isPrimary = prev.isPrimary || e.isPrimary)
                    else e.copy(subjectId = id)
                }
            }
            return byKey.values.toList()
        }

        internal val remapTables = listOf("remap", "remap_entry", "remap_member")

        /** Puts the remap rows as they stand beside [into]'s, for a caller that hands them to core with
         * others ([Duals]): no other file names them (access_choke_point.rs). */
        internal fun remapRows(p: JSONObject, into: JSONObject): JSONObject = into.also {
            for (t in remapTables)
                it.getJSONObject("rows").put(t, p.optJSONObject("rows")?.optJSONObject(t) ?: JSONObject())
        }

        /** The account's lineage over this projection, or null when no remap is in the way. [previous]
         * still stands while the rows are the same and no remap has started or ended since. */
        fun of(p: JSONObject, me: String, now: Long, previous: Lineage? = null,
            count: (String, String, Long) -> String = ::countGroups,
            ask: (String, String, Long, String) -> String = ::lineageResolveMany): Lineage? {
            val tables = p.optJSONObject("rows") ?: return null
            val all = tables.optJSONObject("remap") ?: return null
            fun rows(table: JSONObject?): List<Pair<String, JSONObject>> = table?.keys()?.asSequence()?.sorted()
                ?.mapNotNull { id -> table.optJSONObject(id)?.takeIf { it.optBoolean("exists") }?.let { id to it.getJSONObject("fields") } }
                ?.toList().orEmpty()
            // as core's `from_projection` reads them: our account's, with a create
            val live = rows(all).filter { (_, f) -> f.optString("account_id") == me && f.isNull("reversed_at") }.toMap()
            if (live.isEmpty()) return null
            fun of(table: String) = rows(tables.optJSONObject(table)).map { it.second }.filter { it.optString("remap_id") in live }
            val entries = of("remap_entry")
            val sides = of("remap_member")
            val text = JSONObject()
                .put("remaps", JSONArray(live.map { (id, f) -> JSONObject().put("id", id).put("effective_at", f.optLong("effective_at"))
                    .put("until_at", f.opt("until_at") ?: JSONObject.NULL).put("scope", f.optString("scope"))
                    .put("root_id", f.opt("root_id") ?: JSONObject.NULL).put("maintainer_id", f.opt("maintainer_id") ?: JSONObject.NULL)
                    .put("visibility", JSONObject.NULL).put("companion_ids", JSONArray()).put("reversed_at", JSONObject.NULL)
                    .put("hlc", f.optString("hlc")) }))
                .put("entries", JSONArray(entries)).put("members", JSONArray(sides)).toString()
            if (previous != null && previous.me == me && previous.rows == text && now >= previous.at && now < previous.until) return previous
            val changes = entries.map { f ->
                val remap = f.getString("remap_id"); val entry = f.getString("entry_id"); val r = live.getValue(remap)
                fun side(which: String) = sides.filter { it.optString("remap_id") == remap && it.optString("entry_id") == entry && it.optString("side") == which }
                    .sortedBy { it.optInt("position") }.map { it.getString("member_id") }
                Change(remap, entry, f.optString("mode"), side("from"), side("to"), r.optLong("effective_at"),
                    if (r.isNull("until_at")) null else r.getLong("until_at"))
            }
            if (changes.none { it.from.isNotEmpty() }) return null
            val maintainers = live.filterValues { !it.isNull("maintainer_id") && it.optString("maintainer_id").isNotEmpty() }
                .mapValues { (_, f) -> f.getString("maintainer_id") }
            return Lineage(text, me, maintainers, now, changes, ask, count)
        }

        private fun strings(a: JSONArray): List<String> = List(a.length()) { a.getString(it) }

        /** What goes before name [i] of [n]: "Wren", "Wren and Ember", "Ember, Ash and Kit". */
        private fun between(i: Int, n: Int): String = if (i == 0) "" else if (i == n - 1) " and " else ", "
        fun andNames(names: List<String>): String = names.indices.joinToString("") { between(it, names.size) + names[it] }

        /** "1 Dec 2026", as the remap screen writes a date. */
        fun date(at: Long, zone: ZoneId = ZoneId.systemDefault()): String =
            Instant.ofEpochMilli(at).atZone(zone).format(DateTimeFormatter.ofPattern("d MMM yyyy", Locale.getDefault()))

        /** One change as the profile of [me] says it. Null for a mode this version does not know:
         * core leaves such a remap out too. */
        fun line(e: Change, me: String, name: (String) -> String): String? {
            val on = date(e.effectiveAt)
            val until = e.untilAt?.let { ", until ${date(it)}" }.orEmpty()
            val from = andNames(e.from.map(name))
            val to = andNames(e.to.map(name))
            return when (e.mode) {
                "dormant" -> "Dormant since $on$until"
                "unknown" -> "Unknown since $on$until"
                "ended" -> "Lineage ended $on$until"
                "shared" -> "Shares a lineage with ${andNames((e.from + e.to).distinct().filter { it != me }.map(name))} since $on$until"
                "recreated", "replaced" -> when {
                    e.from == listOf(me) -> "Became $to on $on$until"
                    // the heir's own side; with an end it says both days
                    e.from.size == 1 && e.to.size == 1 && until.isEmpty() -> "Was $from until $on"
                    else -> "$from became $to on $on$until"
                }
                else -> null
            }
        }
    }
}

// Our records as they read, for screens and rules that name or compare authors. Without a remap, the row's own list.
fun Model.byline(m: ChatMessage): Byline? = lineage?.byline(m.accountId, m.authors, m.occurredAt)
fun Model.byline(post: JournalPost): Byline? = lineage?.byline(post.accountId, post.authors, post.occurredAt)
fun Model.authorIds(m: ChatMessage): List<String> = byline(m)?.ids ?: m.authors
fun Model.authorIds(post: JournalPost): List<String> = byline(post)?.ids ?: post.authors
/** Who to write to about one of our messages: whoever it reads as that we still have, someone current first.
 * Null when nobody is left, or that is [self], or someone who is [self] now: nobody has a chat with themselves (web: `privateWith`). */
fun Model.privateWith(m: ChatMessage, self: String?): String? {
    val ids = authorIds(m).filter { member(it) != null }
    fun here(id: String) = lineage?.current(id)?.contains(id) ?: true
    val to = ids.firstOrNull(::here) ?: ids.firstOrNull()
    return to?.takeUnless { self == null || it == self || !here(it) && self in lineage!!.current(it) }
}
fun Model.asRead(m: ChatMessage): ChatMessage = byline(m)?.let { m.copy(authors = it.ids) } ?: m
fun Model.asRead(list: List<ChatMessage>): List<ChatMessage> = if (lineage == null) list else list.map { asRead(it) }
/** Our members' read marks in a chat, through lineage. */
fun Model.marksRead(channelId: String?): List<ReadMark> = readMarks[channelId].orEmpty().let { lineage?.marks(it) ?: it }

fun Model.memberName(id: String): String = member(id)?.shownName ?: goneNames[id] ?: "Someone"
fun Model.authorText(m: ChatMessage, name: (String) -> String): String = byline(m)?.names(name) ?: m.authors.joinToString(" & ", transform = name)
/** What a message carries from elsewhere (a forward, a quote): read through our remaps only when the message is ours. */
fun Model.byline(holder: ChatMessage, item: ForwardItem): Byline? = lineage?.byline(holder.accountId, item.authors, item.occurredAt)
/** What a mention inside one of our records says it reads as; null when the account has no remap, or it isn't ours. */
fun Model.mentionReads(account: String?, at: Long): ((String) -> String?)? =
    lineage?.takeIf { it.ours(account) }?.let { l -> { id -> l.mention(id, at, this::memberName) } }
/** A post's names, or null when none of its authors is known here. */
fun Model.authorNames(post: JournalPost): String? = byline(post)?.names(this::memberName)
    ?: post.authors.mapNotNull { member(it)?.shownName }.joinToString(" & ").ifBlank { null }

/** Who a switch at [at] shows: each person once. */
fun Model.readFront(entries: List<Entry>, at: Long): List<Entry> = lineage?.let { l -> entries
    .flatMap { e -> (l.subject(e.subjectType, e.subjectId, at)?.ids ?: listOf(e.subjectId)).map { e.copy(subjectId = it) } }
    .distinctBy { it.subjectType to it.subjectId } } ?: entries
/** One switch subject's name at [at]: "Ember", or "Wren and Ember" for several heirs. [but]: who not to name again. */
fun Model.subjectName(type: String, id: String, at: Long, but: Set<Pair<String, String>> = emptySet()): String? =
    lineage?.subject(type, id, at)?.let { by -> Lineage.andNames(by.ids.filter { type to it !in but }.map(this::memberName)) } ?: subject(type, id)?.name
