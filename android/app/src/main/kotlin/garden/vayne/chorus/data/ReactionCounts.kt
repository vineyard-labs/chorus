package garden.vayne.chorus.data

import org.json.JSONObject

/** One count: the members it was recorded with, and who they count as (nobody: as recorded). */
data class Counted(val ids: List<String>, val heirs: List<String> = emptyList())

/** A count of a post's reactions, with the name "who reacted" shows. */
data class PostCount(val emoji: String, val counted: Counted, val name: String)

/**
 * What a chip counts, who it says reacted and what a tap on it does (D-564, IDENTITY §4.9; web:
 * reaction-count.ts). Members who count as one after a remap are one count, on our own devices
 * only. Core decides who belongs together; [of] asks it on the store thread for every chip at
 * once, so no screen calls core. An account with no remap has [EACH]: everyone counts.
 */
class ReactionCounts private constructor(private val lineage: Lineage?, private val chips: Map<Pair<String, String>, Map<String, Counted>>) {
    /** The counts of [emoji] on [target]. [who]: everyone recorded under it, other accounts'
     * reactors too; each of those is a count of their own. */
    fun counts(target: String, emoji: String, who: List<String>): List<Counted> {
        val of = chips[target to emoji] ?: return who.map { Counted(listOf(it)) }
        val seen = HashSet<Counted>()
        return who.mapNotNull { id ->
            val one = of[id] ?: return@mapNotNull Counted(listOf(id))
            if (seen.add(one)) one.copy(ids = who.filter { it in one.ids }) else null
        }
    }

    fun counts(target: String, reaction: ChatReaction): List<Counted> = counts(target, reaction.emoji, reaction.memberIds)

    /** A message's reactions, the most counted first. */
    fun sorted(target: String, reactions: List<ChatReaction>): List<ChatReaction> = if (chips.isEmpty()) reactions
        else reactions.sortedWith(compareByDescending<ChatReaction> { counts(target, it).size }.thenBy { it.emoji })

    /** A post's reactions as they count, in the order they came; one without its member (D-154) by itself. */
    fun post(target: String, reactions: List<PostReaction>, nameOf: (String) -> String): List<PostCount> {
        val named = reactions.mapNotNull { r -> r.memberId?.let { it to r.memberName } }.toMap()
        val counts = reactions.groupBy({ it.emoji }, { it.memberId }).mapValues { (emoji, who) -> counts(target, emoji, who.filterNotNull()) }
        return reactions.mapNotNull { r ->
            val id = r.memberId ?: return@mapNotNull PostCount(r.emoji, Counted(emptyList()), r.memberName)
            counts.getValue(r.emoji).firstOrNull { it.ids.first() == id }
                ?.let { c -> PostCount(r.emoji, c, name(c) { named[it] ?: nameOf(it) }) }
        }
    }

    /** The count [speaker] is part of: they reacted, or a reaction of theirs would count with it. */
    fun mine(counts: List<Counted>, speaker: String?): Counted? {
        if (speaker == null) return null
        val now = lineage?.let { it.record(speaker, it.at).ids }.orEmpty()
        return counts.firstOrNull { speaker in it.ids } ?: counts.firstOrNull { c -> c.heirs.any { it in now } }
    }

    /** A tap by [speaker]: their count goes, with everyone's reaction in it, or theirs is added. */
    fun tap(counts: List<Counted>, speaker: String): ManyMembers.Change =
        mine(counts, speaker)?.let { ManyMembers.Change(emptyList(), it.ids) } ?: ManyMembers.Change(listOf(speaker), emptyList())

    companion object {
        val EACH = ReactionCounts(null, emptyMap())

        /** "Wren", or "Ember (from Wren and Kai)" for a count that is somebody else's now. */
        fun name(c: Counted, nameOf: (String) -> String): String {
            val recorded = Lineage.andNames(c.ids.map(nameOf))
            return if (c.heirs.isEmpty() || c.heirs == c.ids) recorded else "${Lineage.andNames(c.heirs.map(nameOf))} (from $recorded)"
        }

        fun of(p: JSONObject, lineage: Lineage?): ReactionCounts {
            val set = p.optJSONObject("sets")?.optJSONObject("reaction")
            if (lineage == null || set == null) return EACH
            val times = p.optJSONObject("rows")?.optJSONObject("reaction_at")
            val chips = LinkedHashMap<Pair<String, String>, ArrayList<Pair<String, Long>>>()
            for (key in set.keys()) {
                if (!set.optBoolean(key)) continue
                val at = times?.optJSONObject(key)?.optJSONObject("fields")?.takeIf { it.has("at") }?.getLong("at") ?: continue
                val r = runCatching { JSONObject(key.substringAfter('|')) }.getOrNull() ?: continue
                chips.getOrPut(r.optString("target_id") to r.optString("emoji")) { ArrayList() }.add(r.optString("member_id") to at)
            }
            // nobody a change starts from: everyone there reads as recorded
            val open = chips.filterValues { votes -> votes.any { lineage.moved(it.first) } }.mapValues { (_, votes) -> votes.sortedBy { it.first } }
            val groups = lineage.counts(open.values.toList())
            return ReactionCounts(lineage, open.entries.withIndex().associate { (i, chip) ->
                chip.key to groups[i].flatMap { g ->
                    val one = Counted(g.votes.map { chip.value[it].first }, g.heirs)
                    one.ids.map { it to one }
                }.toMap()
            })
        }
    }
}
