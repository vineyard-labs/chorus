package garden.vayne.chorus.data

import org.json.JSONObject
import uniffi.chorus_ffi.identityShown

/**
 * Duals (IDENTITY §5.4.1, slice D1c; web: duals.ts): who is an alternate of whom, and which of them
 * a list or a front shows. The one file that asks core's `identityShown` and reads Dual rows (D-443;
 * DualsTest scans the source). Core decides the groups and who rests; nothing here rebuilds them.
 *
 * Bound by [Model.parse] on the store thread and kept while the rows it read stand, like [Lineage].
 * An account with no Dual rows has none of this and core is not asked. Display only: search, pickers,
 * the switcher, records and access never ask here.
 */
class Duals private constructor(private val input: String, private val rows: List<Row>, p: JSONObject, val me: String, val at: Long,
    lineage: Lineage?, ask: (String, String, Long) -> String) {
    /** One Dual row as it is stored. */
    class Row internal constructor(val id: String, internal val fields: JSONObject, val ends: List<String>, val since: Long?, val until: Long?) {
        val held get() = Held(id, ends, since, until)
    }
    /** A row as it stands: what a write is checked against ([stands]). */
    data class Held(val id: String, val ends: List<String>, val since: Long?, val until: Long?)
    /** One alternate as the rows store them, and who that is now: an heir, two heirs, or nobody while
     * they are archived. Every stored end is here, so an edit loses none. [twin]: reads as someone
     * another end already is, so this one rests. */
    data class End(val id: String, val now: List<String>, val twin: Boolean = false)
    /** One dual: a group core gives, a single row that rests because fewer than two are active, or the
     * connected rows that ended at one moment. */
    data class Dual(
        /** Its rows, leading first: every change is made to all of them. */
        val rows: List<Held>,
        /** Everyone in it, in end order. */
        val ends: List<End>,
        /** The active ones, the usually shown first. */
        val members: List<String>,
        val until: Long?,
        /** What the leading row says besides who and when: its replacement keeps it. */
        val keeps: Map<String, Any>,
    ) {
        val id: String get() = rows[0].id
    }
    /** An alternate of one member, and since when they have been (null: as far as we know, always). */
    data class With(val end: End, val since: Long?)
    /** Alternates of one member until [until]. [dual]: the rows of theirs that ended then, the only ones
     * Bring it back and Remove act on; null when only someone else's row ended that interval, so the
     * entry has no actions. [wentOn]: a dual of theirs is still going on from that moment, so there is
     * nothing to bring back. */
    data class Past(val who: List<With>, val until: Long, val dual: Dual?, val wentOn: Boolean)
    /** A dual in force in the way of bringing one back: one member they share, and the others there. */
    data class Way(val member: String, val others: List<String>)
    /** [id] and one other person were alternates from [since] to [until]; [end] names them, [seq] keeps
     * the order the intervals began in. */
    private class Span(var end: End, val since: Long?, var until: Long, val seq: Int)

    private val resting: Set<String>
    private val fronts: Map<String, Set<String>>
    /** member → everyone in their group as core gives it. */
    private val group = HashMap<String, List<String>>()
    private val active: Set<String>
    /** Who an id reads as, active or not. */
    private val reads: (String) -> List<String> = { id -> lineage?.current(id) ?: listOf(id) }
    /** Every dual in force, core's groups first. */
    val live: List<Dual>
    /** Every set of rows that ended at one moment and hold one another's members, latest first. */
    val ended: List<Dual>
    /** The next moment an answer changes on its own: a dual starts or ends, or a remap does. */
    val until: Long

    init {
        val members = p.optJSONObject("rows")?.optJSONObject("member")
        active = members?.keys()?.asSequence()?.filter { id ->
            val m = members.optJSONObject(id)?.takeIf { it.optBoolean("exists") }?.optJSONObject("fields")
            m != null && m.isNull("archived_at") && m.isNull("deleted_at")
        }?.toHashSet().orEmpty()
        val byId = rows.associateBy { it.id }
        val current = rows.filter { (it.since ?: Long.MIN_VALUE) <= at && at < (it.until ?: Long.MAX_VALUE) }
        val shown = if (current.isEmpty()) JSONObject() else JSONObject(ask(input, me, at))
        resting = shown.idsOf("hidden_lists").toSet()
        val hidden = shown.optJSONObject("hidden_fronts") ?: JSONObject()
        fronts = hidden.keys().asSequence().associateWith { hidden.idsOf(it).toSet() }
        val groups = shown.rowsOf("groups")
        for (g in groups) for (m in g.idsOf("members")) group[m] = g.idsOf("members")
        val grouped = groups.flatMap { it.idsOf("rows") }.toSet()
        live = groups.map { g -> dual(g.idsOf("rows").mapNotNull(byId::get), g.idsOf("members")) } +
            current.filter { it.id !in grouped }.map { dual(listOf(it)) }
        // rows that ended at one moment and share someone are one entry, and come back together
        ended = rows.filter { it.until != null && it.until <= at }.groupBy { it.until!! }.entries.sortedByDescending { it.key }
            .flatMap { (_, them) -> cluster(them).map { dual(it) } }
        until = (rows.flatMap { listOfNotNull(it.since, it.until) }.filter { it > at } + (lineage?.until ?: Long.MAX_VALUE)).min()
    }

    private fun now(id: String): List<String> = reads(id).filter { it in active }

    /** [rows] in sets that hold one another's members, joined through anyone they share. */
    private fun cluster(rows: List<Row>): List<List<Row>> {
        val sets = ArrayList<List<Row>>()
        for (r in rows) {
            val mine = sets.filter { s -> s.any { share(it.held, r.held) } }
            sets.removeAll(mine)
            sets += mine.flatten() + r
        }
        return sets
    }

    private fun share(a: Held, b: Held): Boolean {
        val there = b.ends.flatMapTo(HashSet(), reads)
        return a.ends.any { id -> reads(id).any { it in there } }
    }

    private fun dual(rows: List<Row>, members: List<String>? = null): Dual {
        val ends = twins(rows.flatMap { it.ends }.distinct().map { End(it, now(it)) })
        val lead = rows[0]
        return Dual(rows.map { it.held }, ends, members ?: ends.flatMap { it.now }.distinct(), lead.until,
            // an explicit null is a choice (D-537: "defer"), never the same as absent ("follows the type")
            KEPT.filter { lead.fields.has(it) }.associateWith { lead.fields.get(it) })
    }

    /** The duals in force that name [id], as they are now. */
    fun of(id: String): List<Dual> = live.filter { selfIn(it, id) != null }

    /** Who the others in [d] are to [id], and since when each has been their alternate. */
    fun with(d: Dual, id: String): List<With> {
        val spans = spans(id)
        return others(d, id).map { end -> With(end, spans[who(end.id, id)]?.firstOrNull { it.until > at }?.since) }
    }
    /** Those who were alternates of [id] and stopped, latest first: every interval that ended, even
     * when the row that ended it does not hold [id] or combined rows ended apart. */
    fun past(id: String): List<Past> =
        spans(id).values.flatten().filter { it.until <= at }.groupBy { it.until }.entries.sortedByDescending { it.key }.map { (until, them) ->
            val dual = ended.firstOrNull { it.until == until && selfIn(it, id) != null }
            Past(them.sortedBy { it.seq }.map { With(it.end, it.since) }, until, dual, dual != null && continues(dual))
        }
    /** A dual that started where [dual] ended, or went on from one that did, is still in force. */
    private fun continues(dual: Dual): Boolean {
        val seen = dual.rows.mapTo(HashSet()) { it.id }
        val queue = ArrayDeque(listOf(dual.until!! to dual.rows))
        while (queue.isNotEmpty()) {
            val (until, from) = queue.removeFirst()
            for (r in rows) {
                if (r.id in seen || r.since != until || from.none { share(it, r.held) }) continue
                if ((r.until ?: Long.MAX_VALUE) > at) return true
                seen += r.id
                r.until?.let { queue += it to listOf(r.held) }
            }
        }
        return false
    }
    /** One key for a person across rows; an end that reads as [id] themselves goes by who was recorded. */
    private fun who(stored: String, id: String): String {
        val reads = reads(stored)
        return if (id in reads) stored else reads.sorted().joinToString(",")
    }
    /** When [id] and each other person were alternates, in one row or in rows combined, with intervals
     * that touch joined up: a sweep over every moment a row starts or ends. */
    private fun spans(id: String): Map<String, List<Span>> {
        val out = HashMap<String, MutableList<Span>>()
        var seq = 0
        fun start(r: Row) = r.since ?: Long.MIN_VALUE
        fun end(r: Row) = r.until ?: Long.MAX_VALUE
        val active = rows.filter { start(it) <= at && start(it) < end(it) }
        val points = active.flatMap { listOf(start(it), end(it)) }.distinct().sorted()
        for (i in 0 until points.size - 1) {
            val t0 = points[i]; val t1 = points[i + 1]
            for (g in cluster(active.filter { start(it) <= t0 && t1 <= end(it) })) {
                val raw = g.flatMap { it.ends }.distinct()
                val selfId = if (id in raw) id else raw.firstOrNull { id in reads(it) } ?: continue
                val ends = twins(raw.map { End(it, now(it)) })
                val self = ends.first { it.id == selfId }
                for (e in ends) {
                    if (e === self || (e.twin && id !in e.now)) continue
                    val list = out.getOrPut(who(e.id, id)) { ArrayList() }
                    val last = list.lastOrNull()
                    if (last != null && t0 <= last.until) {
                        last.until = maxOf(last.until, t1)
                        if (!e.twin && e.id in e.now) last.end = e
                    } else list += Span(e, if (t0 == Long.MIN_VALUE) null else t0, t1, ++seq)
                }
            }
        }
        return out
    }

    /** The ended duals [d] took the place of: they ended when it started and hold one of its members. */
    fun before(d: Dual): List<Dual> = ended.filter { b ->
        d.rows.any { r -> r.since == b.until && b.rows.any { x -> x.id != r.id && share(x, r) } }
    }
    /** The dual on screen is still exactly what the rows say. */
    fun stands(d: Dual): Boolean = (live + ended).any { sameRows(it, d) }
    /** A dual in force, other than [gone], that [d] would overlap if it went on until [until]. */
    fun inTheWay(d: Dual, until: Long?, gone: Dual? = null): Way? {
        val mine = (d.rows + gone?.rows.orEmpty()).mapTo(HashSet()) { it.id }
        val r = rows.firstOrNull { x -> x.id !in mine && (x.until ?: Long.MAX_VALUE) > at && (x.since ?: Long.MIN_VALUE) < (until ?: Long.MAX_VALUE) &&
            d.rows.any { share(x.held, it) } } ?: return null
        val here = d.rows.flatMap { it.ends }.flatMapTo(HashSet(), reads)
        val people = r.ends.flatMap(reads).distinct()
        val member = people.first { it in here }
        return Way(member, people.filter { it != member })
    }

    /** Alternates of each other where lists show one: two heirs of one alternate both show (D-532). */
    private fun alternates(a: String, b: String) = a != b && b in group[a].orEmpty() && (a in resting || b in resting)

    /** A list of ours with one of each dual: an alternate rests only where the one shown is there too,
     * so nobody is missing from a list that holds just them. */
    fun <T> list(rows: List<T>, hidden: Set<String> = resting, id: (T) -> String): List<T> {
        if (hidden.isEmpty()) return rows
        val here = rows.mapTo(HashSet(), id)
        return rows.filter { r -> id(r) !in hidden || group[id(r)]?.none { it in here && it !in hidden } == true }
    }
    /** Who "⇄" opens beside [id] in a list: the ones resting, or for someone who rests, who shows. */
    fun swaps(id: String): List<String> {
        val rests = id in resting
        return group[id].orEmpty().filter { it != id && (it in resting) != rests }
    }

    /** A front's entries with one of each dual (stored ids: a front can still name who they were). */
    fun front(front: String, entries: List<Entry>): List<Entry> {
        val rest = fronts[front] ?: return entries
        return entries.filter { it.subjectType != "member" || it.subjectId !in rest }
    }
    /** Who is also on this front, resting behind [stored]. */
    fun frontSwaps(front: String, stored: String): List<String> {
        val rest = fronts[front]
        if (rest == null || stored in rest) return emptyList()
        val group = now(stored).flatMap { group[it].orEmpty() }
        return rest.filter { id -> now(id).any { it in group } }
    }
    /** Away on a front: not someone whose alternate is here, and one of each dual. */
    fun <T> away(rows: List<T>, entries: List<Entry>, id: (T) -> String): List<T> {
        val stored = entries.filter { it.subjectType == "member" }.mapTo(HashSet()) { it.subjectId }
        val here = stored.flatMap(::now)
        return list(rows.filter { r -> id(r) !in stored && here.none { alternates(it, id(r)) } }, id = id)
    }

    companion object {
        /** §3.2's fields of a v2 row besides who is in it and when. */
        private val KEPT = listOf("certain", "priority", "condition", "note", "to_label", "visibility", "see", "act", "side", "shown", "listed", "posts",
            "see_messages", "inseparable", "one_shown", "present")
        /** The rows core's device reader wants beside the remaps, and nothing more (no messages). */
        private val TABLES = listOf("member", "member_group", "relationship_type", "relationship", "pref")

        /** [ends] with two stored ids that are one person now marked: the one who still goes by their
         * own id stands for both, and the other rests ([End.twin]). */
        fun twins(ends: List<End>): List<End> {
            val out = ends.map { it.copy(twin = false) }.toMutableList()
            val seen = HashSet<String>()
            for (own in listOf(true, false)) for (i in out.indices) {
                val e = out[i]
                if (e.now.isEmpty() || (e.id in e.now) != own) continue
                if (seen.containsAll(e.now)) out[i] = e.copy(twin = true)
                seen += e.now
            }
            return out
        }
        /** Which Ended entry this is, the same after the rows are read again: its own rows, or when it has
         * none, when it ended and who it names. */
        fun key(p: Past): String = p.dual?.rows?.map { it.id }?.sorted()?.joinToString(",") ?: "${p.until}:${p.who.joinToString(",") { it.end.id }}"
        /** The same rows, as they stand (ids, ends, start, end). */
        fun sameRows(a: Dual, b: Dual): Boolean = a.rows.sortedBy { it.id } == b.rows.sortedBy { it.id }
        /** Whose face an end shows: who they are now, or who was recorded while the end rests. */
        fun faceOf(e: End): String = if (e.twin || e.now.isEmpty()) e.id else e.now[0]
        /** The end [id] is, if they are in it: their own, or the one they stand for. */
        fun selfIn(d: Dual, id: String): End? =
            d.ends.firstOrNull { it.id == id && (it.now.isEmpty() || id in it.now) } ?: d.ends.firstOrNull { id in it.now }
        /** Everyone else in it, each person once; an end that only reads as [id] is named as recorded. */
        fun others(d: Dual, id: String): List<End> {
            val self = selfIn(d, id)
            return d.ends.filter { it != self && (!it.twin || id in it.now) }
        }
        /** An alternate by name: who they are now, or who was recorded while the end rests. */
        fun endName(e: End, name: (String) -> String): String = Lineage.andNames((if (e.twin || e.now.isEmpty()) listOf(e.id) else e.now).map(name))
        /** The line under that name, or null. */
        fun endNote(e: End, name: (String) -> String, archived: (String) -> Boolean): String? = when {
            e.twin -> "Reads as ${Lineage.andNames(e.now.map(name))}"
            e.now.isEmpty() -> if (archived(e.id)) "Archived" else null
            e.id in e.now -> null
            else -> "recorded as ${name(e.id)}"
        }

        /** Our live Dual rows, whatever their dates; none without asking core anything. */
        private fun read(p: JSONObject, me: String): List<Row> {
            val all = p.optJSONObject("rows") ?: return emptyList()
            fun rows(table: String): List<Pair<String, JSONObject>> = all.optJSONObject(table)?.let { t ->
                t.keys().asSequence().mapNotNull { id -> t.optJSONObject(id)?.takeIf { it.optBoolean("exists") }?.optJSONObject("fields")?.let { id to it } }
                    .filter { (_, f) -> f.isNull("account_id") || f.optString("account_id").let { it.isEmpty() || it == me } }.toList()
            }.orEmpty()
            val relations = rows("relationship")
            if (relations.isEmpty()) return emptyList()
            val types = rows("relationship_type").filter { (_, f) -> f.optString("template") == "dual" }.map { it.first }.toSet()
            if (types.isEmpty()) return emptyList()
            return relations.filter { (_, f) -> f.isNull("deleted_at") && f.optString("type_id") in types && f.optJSONArray("ends") != null }
                .map { (id, f) ->
                    fun time(k: String) = (f.opt(k) as? Number)?.toLong()
                    Row(id, f, f.rowsOf("ends").filter { it.optString("kind") == "member" }.map { it.optString("id") }.filter { it.isNotEmpty() },
                        time("since_at"), time("until_at"))
                }.sortedBy { it.id }
        }

        /** The account's duals over this projection, or null when it has none. [previous] still stands
         * while the rows core read are the same and no dual or remap has started or ended since. */
        fun of(p: JSONObject, me: String, now: Long, lineage: Lineage?, previous: Duals? = null,
            ask: (String, String, Long) -> String = ::identityShown): Duals? {
            val rows = read(p, me)
            if (rows.isEmpty()) return null
            val named = p.optJSONObject("front_systems")?.optJSONObject(me)
            val tables = JSONObject()
            for (t in TABLES) tables.put(t, p.optJSONObject("rows")?.optJSONObject(t) ?: JSONObject())
            val input = Lineage.remapRows(p, JSONObject().put("rows", tables))
                .put("sets", JSONObject().put("group_membership", p.optJSONObject("sets")?.optJSONObject("group_membership") ?: JSONObject()))
                .put(if (named != null) "front_systems" else "fronts", JSONObject().put(me,
                    if (named != null) JSONObject().put("resolved", named.opt("resolved"))
                    else JSONObject().put("current", p.optJSONObject("fronts")?.optJSONObject(me)?.opt("current") ?: org.json.JSONArray())))
                .toString()
            if (previous != null && previous.me == me && previous.input == input && now >= previous.at && now < previous.until) return previous
            return Duals(input, rows, p, me, now, lineage, ask)
        }
    }
}

/** A front's entries as it shows: one of each dual. Who is really on it stays in [entries]. */
fun Model.onFront(frontId: String, entries: List<Entry>): List<Entry> =
    if (acting) shownEntries(frontId, entries) else duals?.front(frontId, entries) ?: entries
/** The Body as it shows. */
val Model.shownCurrent: List<Entry> get() = onFront(viewerAccountId ?: duals?.me.orEmpty(), current)
/** A list of ours as it shows: one of each dual. Search and pickers keep everyone. */
fun Model.listed(members: List<Member>): List<Member> {
    val hidden = countedAnswer()?.ids("hiddenLists") ?: return duals?.list(members) { it.id } ?: members
    return duals?.list(members, hidden) { it.id } ?: members.filterNot { it.id in hidden }
}
/** Who "⇄" opens beside [id] in a list of ours. */
fun Model.dualSwaps(id: String): List<Member> = duals?.swaps(id)?.mapNotNull(::member).orEmpty()
/** Who "⇄" opens beside [id] on [front]: the others on it. */
fun Model.frontSwaps(front: String, id: String): List<Member> = duals?.frontSwaps(front, id)?.mapNotNull(::member).orEmpty()
