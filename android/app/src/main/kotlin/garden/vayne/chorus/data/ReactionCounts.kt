package garden.vayne.chorus.data

import org.json.JSONObject

/** One count: the members it was recorded with, who they count as (nobody: as recorded) and whose tap
 * takes it away. [name]: what the server calls somebody who isn't ours. */
data class Counted(val ids: List<String>, val heirs: List<String> = emptyList(), val taps: List<String> = emptyList(),
    val name: String? = null)

/** One emoji on one message or post, with at least one count. */
data class Chip(val emoji: String, val counts: List<Counted>)

/**
 * The one list of what is shown under a message or post (D-564, IDENTITY §4.9; web:
 * reaction-count.ts): what a chip counts, who it says reacted and what a tap on it does are all
 * read from it. Members who count as one after a remap are one count, on our own devices only.
 *
 * Whose a reaction is, is decided first, by the reacting member's account: only our own go to core,
 * in one call on the store thread for every chip ([of]), and core says who counts together and
 * whose tap takes a count away. Another account's is always a count of its own.
 */
class ReactionCounts private constructor(private val own: Set<String>, private val here: Map<String, Map<String, Here>>) {
    /** [decided]: everyone whose reaction was given or taken back here. */
    private class Here(val counts: List<Counted>, val decided: Set<String>)
    private val shown = here.mapValues { (_, emojis) -> emojis.mapNotNull { (emoji, h) -> h.counts.takeIf { it.isNotEmpty() }?.let { Chip(emoji, it) } } }

    /** The chips of a message or post. What was decided here about a member wins over what the server
     * lists ([served]); what only the server has follows it, each a count of its own. */
    fun chips(target: String, served: List<PostReaction> = emptyList()): List<Chip> {
        val ours = shown[target].orEmpty()
        if (served.isEmpty()) return ours
        val out = LinkedHashMap<String, MutableList<Counted>>()
        for (c in ours) out[c.emoji] = c.counts.toMutableList()
        val seen = HashSet<Pair<String, String>>()
        for (r in served) {
            val id = r.memberId
            // one this reader may not see comes without its member (D-154): it still counts, as "Someone"
            val one = if (id == null) Counted(emptyList(), name = r.memberName) else {
                if (here[target]?.get(r.emoji)?.decided?.contains(id) == true || !seen.add(r.emoji to id)) continue
                if (id in own) Counted(listOf(id), taps = listOf(id)) else Counted(listOf(id), name = r.memberName)
            }
            out.getOrPut(r.emoji) { ArrayList() }.add(one)
        }
        return out.map { (emoji, counts) -> Chip(emoji, counts) }
    }

    /** Who every reaction here was recorded with, one entry for each. */
    val recorded: List<String> get() = here.values.flatMap { emojis -> emojis.values.flatMap { recordedIn(it.counts) } }

    companion object {
        val NONE = ReactionCounts(emptySet(), emptyMap())

        fun of(p: JSONObject, lineage: Lineage?, accountId: String): ReactionCounts {
            val set = p.optJSONObject("sets")?.optJSONObject("reaction") ?: return NONE
            val times = p.optJSONObject("rows")?.optJSONObject("reaction_at")
            val own = ownMemberIds(p.optJSONObject("rows")?.optJSONObject("member"), accountId, deleted = true)
            class Chosen { val decided = HashSet<String>(); val kept = ArrayList<Pair<String, Long?>>() }
            val targets = HashMap<String, java.util.TreeMap<String, Chosen>>()
            val messages = HashSet<String>()
            for (key in set.keys()) {
                val bar = key.indexOf('|')
                if (bar < 0) continue
                val target = key.substring(0, bar)
                val r = runCatching { JSONObject(key.substring(bar + 1)) }.getOrNull() ?: continue
                fun text(k: String) = (r.opt(k) as? String)?.takeIf { it.isNotBlank() }
                val type = text("target_type")
                if (type != "message" && type != "post" || text("target_id") != target) continue
                val member = text("member_id") ?: continue
                val chosen = targets.getOrPut(target) { java.util.TreeMap() }.getOrPut(text("emoji") ?: continue) { Chosen() }
                if (type == "message") messages.add(target)
                chosen.decided.add(member)
                if (set.optBoolean(key)) chosen.kept.add(member to
                    times?.optJSONObject(key)?.optJSONObject("fields")?.takeIf { it.has("at") && !it.isNull("at") }?.getLong("at"))
            }
            val all = targets.values.flatMap { it.values }
            for (c in all) c.kept.sortBy { it.first }
            val votes = if (lineage == null) emptyMap() else all.associateWith { c ->
                c.kept.mapNotNull { (id, at) -> if (at != null && id in own) id to at else null } }.filterValues { it.isNotEmpty() }
            val groups = lineage?.takeIf { votes.isNotEmpty() }?.counts(votes.values.toList()).orEmpty()
            val merged = votes.entries.withIndex().associate { (i, chip) ->
                chip.key to groups[i].flatMap { g ->
                    val one = Counted(g.votes.map { chip.value[it].first }, g.heirs, g.taps)
                    one.ids.map { it to one }
                }.toMap()
            }
            return ReactionCounts(own, targets.mapValues { (target, emojis) ->
                val chips = emojis.map { (emoji, c) ->
                    // each at the place of its first member
                    emoji to Here(c.kept.map { (id, _) -> merged[c]?.get(id) ?: Counted(listOf(id), taps = listOf(id).filter(own::contains)) }.distinct(), c.decided)
                }
                // a message shows the most counted first
                (if (target in messages) chips.sortedByDescending { it.second.counts.size } else chips).toMap()
            })
        }

        fun countsOf(chips: List<Chip>, emoji: String): List<Counted> = chips.firstOrNull { it.emoji == emoji }?.counts.orEmpty()

        /** Everyone recorded under it. */
        fun recordedIn(counts: List<Counted>): List<String> = counts.flatMap { it.ids }

        /** "Wren", or "Ember (from Wren and Kai)" for a count that is somebody else's now. */
        fun name(c: Counted, nameOf: (String) -> String): String {
            if (c.name != null) return c.name
            val recorded = Lineage.andNames(c.ids.map(nameOf))
            return if (c.heirs.isEmpty() || c.heirs == c.ids) recorded else "${Lineage.andNames(c.heirs.map(nameOf))} (from $recorded)"
        }

        /** The count a tap by [speaker] takes away; none: it adds theirs. */
        fun countOf(counts: List<Counted>, speaker: String?): Counted? = if (speaker == null) null
            else counts.firstOrNull { speaker in it.ids } ?: counts.firstOrNull { speaker in it.taps }

        /** A tap by [speaker]: their count goes, with everyone's reaction in it, or theirs is added. */
        fun tap(counts: List<Counted>, speaker: String): ManyMembers.Change =
            countOf(counts, speaker)?.let { ManyMembers.Change(emptyList(), it.ids) } ?: ManyMembers.Change(listOf(speaker), emptyList())

        /** What is left to do of [asked] when the question about it is answered and [counts] moved on:
         * a tap that was to add never takes anything away instead. */
        fun confirmed(asked: ManyMembers.Change, tap: Boolean, counts: List<Counted>): ManyMembers.Change {
            if (tap) return if (asked.add.any { countOf(counts, it) != null }) ManyMembers.Change(emptyList(), emptyList()) else asked
            val now = recordedIn(counts).toSet()
            return ManyMembers.Change(asked.add.filter { it !in now }, asked.remove.filter { it in now })
        }
    }
}
