package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject

/** Someone a change that waits names, who has more than one to read as then, or nobody: [ids], core's answer. */
internal data class HeldAsked(val member: String, val ids: List<String>, val ended: Boolean)

/** Who it was, and on which layer. */
internal data class HeldPick(val member: String, val layer: String)

/** An entry that stays as it is. */
internal data class HeldKept(val type: String, val id: String, val layer: String)

/**
 * What placing a change goes by: its [item], the [others] of the same change (one a restore made), its [front] (null: an
 * old switch, without one), the time and the [change] as they count, and whom to [ask] about.
 */
internal data class HeldPlacing(val item: String, val others: List<String>, val front: String?, val at: Long, val change: String, val ask: List<HeldAsked>)

/**
 * "Place this change" (IDENTITY §8.5): from who was picked to the ops that take the change's place in the history. It
 * starts from the change as corrected, never from the op's own payload; whom to ask about is core's `heirs`.
 * The web's `held-place.ts` agrees (`fixtures/identity/held/place_trash.json`).
 */
internal object HeldPlace {
    private const val MAX_UNIT = 64
    const val WHO = "Pick who this was."
    const val TOO_LARGE = "This change is too large to place in one go."
    private val OWN = setOf("based_on", "notify")

    /** Those of [heirs] in the order the change names them. */
    fun asked(change: JSONObject?, heirs: JSONObject): List<HeldAsked> = subjects(change).filter { it.first == "member" && heirs.has(it.second) }
        .map { it.second }.distinct().map { id -> heirs.getJSONObject(id).let { HeldAsked(id, it.idsOf("ids"), it.optBoolean("ended")) } }

    fun subjects(change: JSONObject?): List<Pair<String, String>> = named(change).map { it.optString("subject_type") to it.optString("subject_id") }

    /** The parts of a change that name somebody; one that adds, moves or removes somebody names them itself. */
    private fun named(change: JSONObject?): List<JSONObject> = when (change?.optString("action")) {
        "switch" -> change.rowsOf("entries")
        "add" -> listOfNotNull(change.optJSONObject("entry"))
        "remove", "update" -> listOf(change)
        else -> emptyList()
    }

    private fun HeldPlacing.asks(e: JSONObject) = ask.firstOrNull { e.optString("subject_type") == "member" && e.optString("subject_id") == it.member }

    fun kept(p: HeldPlacing): List<HeldKept> = JSONObject(p.change).let(::named).filter { p.asks(it) == null }
        .map { HeldKept(it.optString("subject_type"), it.optString("subject_id"), it.optString("layer_id")) }

    /** A layer is picked only where the change puts somebody on one; a move has its own, a removal none. */
    fun layered(p: HeldPlacing) = JSONObject(p.change).optString("action") in setOf("switch", "add")

    /** Who is picked when it opens: everyone they are now; nobody for a lineage that ended. */
    fun start(p: HeldPlacing): Map<String, List<HeldPick>> = p.ask.associate { a -> a.member to a.ids.map { pick(p, a.member, it) } }

    private fun pick(p: HeldPlacing, member: String, id: String) = HeldPick(id, JSONObject(p.change).let(::named)
        .firstOrNull { it.optString("subject_type") == "member" && it.optString("subject_id") == member }?.optString("layer_id").orEmpty().ifEmpty { "front" })

    /** [rows]: those the sheet lists for [member], from the top. Who is picked stays in that order, however they were
     * ticked: the first may become primary. */
    fun toggle(p: HeldPlacing, picks: Map<String, List<HeldPick>>, member: String, id: String, rows: List<String>): Map<String, List<HeldPick>> {
        val now = picks[member].orEmpty()
        val next = if (now.any { it.member == id }) now.filter { it.member != id } else now + pick(p, member, id)
        return picks + (member to next.sortedBy { rows.indexOf(it.member).takeIf { at -> at >= 0 } ?: rows.size })
    }

    /** Who will be primary, by type and id, as it will be written; null when nobody is. */
    fun primary(p: HeldPlacing, picks: Map<String, List<HeldPick>>): Pair<String, String>? = replacements(p, picks)
        .flatMap(::named).firstOrNull { it.optBoolean("is_primary") }?.let { it.optString("subject_type") to it.optString("subject_id") }

    fun onLayer(picks: Map<String, List<HeldPick>>, member: String, id: String, layer: String): Map<String, List<HeldPick>> =
        picks + (member to picks[member].orEmpty().map { if (it.member == id) it.copy(layer = layer) else it })

    /** Why it can't be written yet: only somebody whose lineage ended can be left out. */
    fun problem(p: HeldPlacing, picks: Map<String, List<HeldPick>>): String? =
        WHO.takeIf { p.ask.any { !it.ended && picks[it.member].isNullOrEmpty() } }

    /** They go as one unit (D-547): were a replacement refused and the answer taken, the change would be nowhere.
     * [configured]: the account has a front system; a replacement needs one, so else Body's comes first (§8.2). */
    fun ops(p: HeldPlacing, picks: Map<String, List<HeldPick>>, account: String, configured: Boolean, next: () -> String): List<RemapOp> {
        check(problem(p, picks) == null) { WHO }
        val changes = replacements(p, picks)
        val needsBody = !configured && changes.isNotEmpty()
        // Count the entire unit before allocating ids. Core enforces sync::MAX_UNIT at the write.
        val size = changes.size + 1 + p.others.size + (if (needsBody) 1 else 0)
        check(size <= MAX_UNIT) { TOO_LARGE }
        val define = if (needsBody) RemapOp(next(), "front.define", account, JSONObject().put("name", "Body")) else null
        val placed = changes.map { RemapOp(next(), "front.change", p.front ?: account, it) }
        fun answer(item: String) = JSONObject().put("review_id", item)
        return listOfNotNull(define) + placed +
            RemapOp(next(), "front.review_resolve", null, answer(p.item).put("resolution", "replaced").put("by", JSONArray(placed.map { it.id }))) +
            // never in `replaces`: a restore's own question is only whether it counts
            p.others.map { RemapOp(next(), "front.review_resolve", null, answer(it).put("resolution", "apply")) }
    }

    private fun replacements(p: HeldPlacing, picks: Map<String, List<HeldPick>>): List<JSONObject> {
        val change = JSONObject(p.change)
        fun written(fields: JSONObject.() -> Unit): JSONObject {
            val out = JSONObject()
            change.keys().forEach { if (it !in OWN && !change.isNull(it)) out.put(it, change.get(it)) }
            out.fields()
            return out.put("effective_at", p.at).put("history_only", true).put("replaces", JSONArray().put(p.item))
        }
        fun JSONObject.now(pick: HeldPick) = JSONObject(toString()).put("subject_id", pick.member).put("layer_id", pick.layer)
        if (change.optString("action") == "switch") {
            val all = entries(p, change, picks, JSONObject::now)
            return if (all.isEmpty() && p.ask.isNotEmpty()) emptyList() else listOf(written { put("entries", JSONArray(all)) })
        }
        val asked = named(change).firstNotNullOfOrNull { p.asks(it) } ?: return listOf(written {})
        return picks[asked.member].orEmpty().distinctBy { it.member }.mapIndexed { i, pick ->
            written {
                // the first alone: each addition as primary takes it from the one before
                if (optString("action") == "add") put("entry", getJSONObject("entry").now(pick).also { if (i > 0) it.put("is_primary", false) })
                else { put("subject_id", pick.member); if (i > 0) remove("is_primary") }
            }
        }
    }

    /** The switch with whoever was picked in the place of the one asked about: everybody once, and one primary at most. */
    private fun entries(p: HeldPlacing, change: JSONObject, picks: Map<String, List<HeldPick>>, now: JSONObject.(HeldPick) -> JSONObject): List<JSONObject> {
        val there = kept(p).filter { it.type == "member" }.mapTo(HashSet()) { it.id }
        val primary = named(change).firstOrNull { it.optBoolean("is_primary") }
        val first = primary?.let { e -> p.asks(e)?.let { picks[it.member].orEmpty().firstOrNull()?.member } ?: e.optString("subject_id").takeIf { _ -> p.asks(e) == null } }
        val type = primary?.optString("subject_type")
        return named(change).flatMap { e ->
            val asked = p.asks(e) ?: return@flatMap listOf(JSONObject(e.toString()))
            picks[asked.member].orEmpty().filter { there.add(it.member) }.map { e.now(it) }
        }.onEach { it.put("is_primary", it.optString("subject_id") == first && it.optString("subject_type") == type) }
    }
}
