package garden.vayne.chorus.data

import garden.vayne.chorus.data.Duals.Dual
import org.json.JSONArray
import org.json.JSONObject

/** One op of a dual's batch (web: `DualOp`). */
data class DualOp(val id: String, val kind: String, val entity: String?, val payload: JSONObject) {
    fun json(account: String): JSONObject = JSONObject().put("id", id).put("kind", kind).put("scope", "account:$account")
        .put("entity_id", entity ?: JSONObject.NULL).put("payload", payload)
}

/**
 * What making, changing and ending a dual writes (IDENTITY §5.4.1, §5.5; slice D1c; web: dual-edit.ts).
 * Pure: ids and the time come in, ops come out, written by the sheet as one batch. Web builds the same ops.
 */
object DualEdit {
    const val MAX_ENDS = 32
    const val PICK_ONE = "Pick at least one alternate."
    const val CHANGED = "This dual changed on another device. Open it again."
    const val TOO_MANY = "A dual can have up to $MAX_ENDS alternates."

    /** Core's Dual type for the account: its id and the two `reltype.set` patches (v1, v2). */
    class Template(val id: String, val patches: List<JSONObject>) {
        companion object {
            fun parse(json: String): Template = JSONObject(json).let { t ->
                Template(t.getString("id"), t.getJSONArray("patches").let { a -> List(a.length()) { a.getJSONObject(it) } })
            }
        }
    }
    private val ids = java.util.concurrent.ConcurrentHashMap<String, String>()
    /** The account's Dual type id: a plain relationship never uses it. */
    fun typeId(account: String?): String? = account?.let { a -> ids.getOrPut(a) { Template.parse(uniffi.chorus_ffi.dualTemplate(a)).id } }
    fun typeId(chorus: Chorus): String? = typeId(chorus.device?.accountId)
    class Writer(val account: String, val template: Template, val hasType: Boolean, val newId: () -> String)

    class Draft(
        /** The duals this one is made from: none for a new one, several when someone picked already had one. */
        val from: List<Dual>,
        /** Stored ids, the one usually shown first. */
        val ends: List<String>,
        /** A new dual's start, when one was given. */
        val since: Long? = null,
        /** When a change to an existing one takes effect; now when none was given. */
        val at: Long,
        /** Members to link to a subsystem group the others already have (D-521). */
        val share: Share? = null,
    )
    data class Share(val group: String, val members: List<String>)
    enum class Change { NEW, NONE, ORDER, REPLACE }

    private fun op(w: Writer, kind: String, entity: String?, payload: JSONObject) = DualOp(w.newId(), kind, entity, payload)
    private fun same(a: List<String>, b: List<String>) = a.size == b.size && a.all { it in b }
    private fun peers(ids: List<String>) = JSONArray(ids.map { JSONObject().put("role", "peer").put("kind", "member").put("id", it) })

    /** NONE: nothing about the dual itself changes; ORDER: only who is usually shown, an edit in place;
     * REPLACE: who is in it changes, so the old rows end and a fresh one starts (§5.5). */
    fun changeOf(from: List<Dual>, ends: List<String>): Change {
        val dual = from.firstOrNull() ?: return Change.NEW
        if (from.size > 1 || !same(ends, dual.ends.map { it.id })) return Change.REPLACE
        if (ends[0] == dual.ends[0].id || dual.members.firstOrNull() == dual.ends.firstOrNull { it.id == ends[0] }?.now?.firstOrNull()) return Change.NONE
        // the leading row decides: reordering it is enough when it names them
        return if (ends[0] in dual.rows[0].ends) Change.ORDER else Change.REPLACE
    }

    /** Preview and save share the complete successor, including explicit nulls. */
    private fun newRow(typeId: String, d: Draft): JSONObject {
        val rows = d.from.flatMap { it.rows }
        val since = if (rows.isEmpty()) d.since else d.at
        val until = d.from.firstOrNull()?.until
        val row = JSONObject().put("visibility", JSONObject().put("mode", "private"))
        for ((k, v) in d.from.firstOrNull()?.keeps.orEmpty()) row.put(k, v)
        row.put("form", "v2").put("type_id", typeId).put("ends", peers(d.ends))
        if (since != null) row.put("since_at", since)
        if (until != null && until > d.at) row.put("until_at", until)
        if (rows.isNotEmpty()) row.put("supersedes", rows[0].id)
        return row
    }

    private fun reordered(lead: Duals.Held, d: Draft) = peers(listOf(d.ends[0]) + lead.ends.filter { it != d.ends[0] })

    fun summary(snapshot: JSONObject?, typeId: String, d: Draft): Pair<String, JSONObject> {
        val change = changeOf(d.from, d.ends)
        if (change == Change.NEW || change == Change.REPLACE) return "draft" to newRow(typeId, d)
        val lead = d.from.first().rows.first()
        val row = JSONObject(checkNotNull(RelationMore.fields(snapshot, lead.id)).toString())
        if (change == Change.ORDER) row.put("ends", reordered(lead, d))
        return lead.id to row
    }

    fun write(w: Writer, d: Draft): List<DualOp> {
        require(d.ends.distinct().size >= 2) { "A dual has at least two alternates." }
        val ops = ArrayList<DualOp>()
        val change = changeOf(d.from, d.ends)
        val rows = d.from.flatMap { it.rows }
        if (change == Change.NEW || change == Change.REPLACE) {
            if (!w.hasType) for (patch in w.template.patches) ops += op(w, "reltype.set", w.template.id, patch)
            for (r in rows) ops += op(w, "relationship.set", r.id, JSONObject().put("until_at", d.at))
            ops += op(w, "relationship.set", w.newId(), newRow(w.template.id, d))
        } else if (change == Change.ORDER) {
            val lead = rows[0]
            ops += op(w, "relationship.set", lead.id, JSONObject().put("ends", reordered(lead, d)))
        }
        for (m in d.share?.members.orEmpty()) ops += op(w, "pref.set", null, Subsystems.payload(m, d.share!!.group))
        return ops
    }

    /** They stopped being a dual at [at]: every row of it ends then, and stays as the record. */
    fun end(w: Writer, d: Dual, at: Long): List<DualOp> = d.rows.map { op(w, "relationship.set", it.id, JSONObject().put("until_at", at)) }
    /** An end that was a mistake. */
    fun revive(w: Writer, d: Dual): List<DualOp> = d.rows.map { op(w, "relationship.set", it.id, JSONObject().put("until_at", JSONObject.NULL)) }
    /** The dual was a mistake: its own rows go, as Trash would (tombstones), and no other. The ones it
     * took the place of come back where asked ([back]), until it ended itself. */
    fun remove(w: Writer, d: Dual, back: List<Dual> = emptyList()): List<DualOp> =
        d.rows.map { op(w, "relationship.delete", it.id, JSONObject()) } +
            back.flatMap { b -> b.rows.map { op(w, "relationship.set", it.id, JSONObject().put("until_at", d.until ?: JSONObject.NULL)) } }

    /** "Remove this dual?" as it was when it opened (web: DualRemove.svelte): [target] and the duals it
     * took the place of, held as they were then, so a change synced meanwhile never swaps what is
     * offered or what a tick means. Remove checks the held rows against the latest ones and is refused
     * when any it would write to changed. */
    class Removal private constructor(val target: Dual, val offered: List<Dual>, private val left: Set<String>) {
        fun ticked(d: Dual): Boolean = key(d) !in left
        fun tick(d: Dual, on: Boolean): Removal = Removal(target, offered, if (on) left - key(d) else left + key(d))
        /** The ones that come back with it. */
        val back: List<Dual> get() = offered.filter(::ticked)
        fun problem(latest: Duals?, name: (String) -> String): String? =
            changedSince(latest, listOf(target) + back) ?: blockedBy(latest, back, target.until, target, name)
        fun ops(w: Writer): List<DualOp> = remove(w, target, back)

        companion object {
            /** Everything offered is ticked at first. */
            fun open(duals: Duals?, target: Dual): Removal = Removal(target, duals?.before(target).orEmpty(), emptySet())
            private fun key(d: Dual) = d.rows.map { it.id }.sorted().joinToString(",")
        }
    }

    /** Why these duals can't be written to, asked of the latest rows right before any write: one of
     * them changed or went, or one of [members] is now in a dual that is not among them. */
    fun changedSince(latest: Duals?, on: List<Dual>, members: List<String> = emptyList()): String? =
        if (on.all { latest?.stands(it) == true } && members.all { m -> latest?.of(m).orEmpty().all { d -> on.any { Duals.sameRows(it, d) } } }) null
        else CHANGED
    /** Why these ended ones can't come back, or null: a dual in force holds one of their members. */
    fun blockedBy(latest: Duals?, back: List<Dual>, until: Long?, gone: Dual?, name: (String) -> String): String? {
        for (d in back) {
            val way = latest?.inTheWay(d, until, gone) ?: continue
            return "${name(way.member)} already has a dual with ${Lineage.andNames(way.others.map(name))}. End that one first."
        }
        return null
    }

    /** Why [at] can't be when these duals change or end, or null. */
    fun dateProblem(at: Long, from: List<Dual>, now: Long): String? {
        if (at > now) return "Choose a date that isn't in the future."
        val start = from.flatMap { d -> d.rows.map { it.since ?: Long.MIN_VALUE } }.maxOrNull() ?: Long.MIN_VALUE
        return if (at <= start) "This dual started on ${Lineage.date(start)}. Choose a later date." else null
    }

    sealed class Offer {
        data class Share(val group: String, val owner: String, val members: List<String>, val blocked: List<String>) : Offer()
        data object Several : Offer()
    }
    /** One subsystem for all of them (D-521), when somebody just added has none and the others agree on one. */
    fun subsystemOffer(model: Model, members: List<String>, added: List<String>): Offer? {
        if (added.isEmpty()) return null
        val groups = members.associateWith { Subsystems.groupOf(model, it)?.id }
        val distinct = groups.values.filterNotNull().distinct()
        if (distinct.isEmpty()) return null
        if (distinct.size > 1) return Offer.Several
        val group = distinct[0]
        val isNew = members.any { it in added && groups[it] != null } // they brought the subsystem: everyone else may share it
        val without = members.filter { groups[it] == null && (isNew || it in added) }
        if (without.isEmpty()) return null
        val inside = model.membership[group].orEmpty()
        val ok = ArrayList<String>()
        val blocked = ArrayList<String>()
        for (m in without) {
            // two people inside it can't both hold it: each would be inside the other
            val twice = m in inside && (members.filter { groups[it] != null } + ok).any { it in inside }
            (if (twice || Subsystems.linkLoops(model, m, group)) blocked else ok) += m
        }
        return Offer.Share(group, members.first { groups[it] != null }, ok, blocked)
    }

    /** All of them contain one and the same subsystem. */
    fun shareOne(model: Model, members: List<String>): Boolean {
        val groups = members.map { Subsystems.groupOf(model, it)?.id }
        return groups.size > 1 && groups[0] != null && groups.all { it == groups[0] }
    }

    /** "San Tiago shares Foxglove's subsystem". */
    fun sharesText(who: List<String>, owner: String): String = "${Lineage.andNames(who)} ${if (who.size == 1) "shares" else "share"} $owner's subsystem"
    /** Said before saving a change that ends something. */
    fun replaceText(who: List<String>, at: Long?): String = (if (at == null) "The dual as it was ends now, and one with ${Lineage.andNames(who)} starts."
        else "The dual as it was ends on ${Lineage.date(at)}, and one with ${Lineage.andNames(who)} starts then.") + " The old one stays in their records."
    /** The remap sheet's words for a Dual row (never "a subsystem link"): gained, through [via] when
     * that is someone else; lost; resting, with its [reason] ("one side has nobody left."). */
    fun gainText(heir: String, others: String, via: String?): String = "$heir becomes a dual of $others${via?.let { ", through $it" }.orEmpty()}."
    fun lossText(who: String, others: String): String = "$who is no longer a dual of $others."
    fun restsText(names: String, reason: String): String = "The dual of $names rests: $reason"

    /** "San Tiago already has a dual with Kai. All three become alternates of each other." */
    fun alreadyText(who: List<String>, others: List<String>, total: Int): String =
        "${Lineage.andNames(who)} already ${if (who.size == 1) "has" else "have"} a dual${if (others.isEmpty()) "" else " with ${Lineage.andNames(others)}"}. " +
            "${when (total) { 2 -> "Both"; 3 -> "All three"; else -> "All of them" }} become alternates of each other."
}
