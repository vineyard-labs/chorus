package garden.vayne.chorus.data

/** One line of Front history's list (F3.7): "10:48 · Amarynthe joined Foxglove · Steering". */
data class StoryLine(val changeId: String, val at: Long, val subjectType: String, val subjectId: String, val text: String, val layerId: String?,
    /** They came in with this change (else they moved, or left). */
    val came: Boolean = false)

/** One state of a front: when it began and who was where. */
data class FrontState(val id: String, val at: Long, val entries: List<Entry>)

/**
 * Turns successive front states into plain sentences. Layer order decides inward/outward and
 * which layer is the front itself; names come from `name`. Nothing is inferred from a layer's name.
 * A name is asked for at the change's own time, since a remap can read it as someone else from then
 * on (IDENTITY §4.2); `reads`: the ids it names, so nobody takes over from, joins or leaves themselves.
 * With a shared lineage two entries can read as some of the same people: the name's last argument is
 * who not to name again (web: `story`).
 */
object FrontStory {
    fun lines(states: List<FrontState>, order: List<String>, outermost: String?, layerName: (String) -> String,
        name: (String, String, Long, Set<Pair<String, String>>) -> String, reads: (String, String, Long) -> List<String> = { _, id, _ -> listOf(id) }): List<StoryLine> {
        val inner = order.firstOrNull()
        val out = ArrayList<StoryLine>()
        var prev = emptyList<Entry>()
        for (s in states.sortedBy { it.at }) {
            val before = prev.associateBy { it.subjectType to it.subjectId }
            val after = s.entries.associateBy { it.subjectType to it.subjectId }
            fun people(e: Entry) = reads(e.subjectType, e.subjectId, s.at).map { e.subjectType to it }
            fun all(list: List<Entry>) = list.flatMap(::people).toSet()
            fun within(e: Entry, here: Set<Pair<String, String>>) = here.containsAll(people(e))
            fun say(e: Entry, but: Set<Pair<String, String>> = emptySet()) = name(e.subjectType, e.subjectId, s.at, but)
            val fronts = all(s.entries.filter { it.level == inner })
            val here = all(s.entries)
            val leftFront = prev.filter { it.level == inner && after[it.subjectType to it.subjectId]?.level != inner && !within(it, fronts) }
            val stayedFront = s.entries.filter { it.level == inner && before[it.subjectType to it.subjectId]?.level == inner }
            val mentioned = HashSet<Pair<String, String>>()
            for (e in s.entries) {
                val key = e.subjectType to e.subjectId
                val was = before[key]
                val who = say(e)
                val beside = stayedFront.firstOrNull { !within(it, all(listOf(e))) || !within(e, all(listOf(it))) }
                val text = when {
                    was?.level == e.level -> null
                    e.level == inner && leftFront.isNotEmpty() && was == null -> {
                        val gone = leftFront.first(); mentioned += gone.subjectType to gone.subjectId
                        "$who took over from ${say(gone, fronts)}"
                    }
                    e.level == inner && was == null && beside != null ->
                        if (within(e, all(listOf(beside)))) "$who joined ${say(beside, all(listOf(e)))}"
                        else "${say(e, all(listOf(beside)))} joined ${say(beside)}"
                    was == null && e.level == inner -> "$who started fronting"
                    was == null && e.level == outermost -> "$who came close"
                    was == null -> "$who ${if (people(e).size > 1) "are" else "is"} ${layerName(e.level).lowercase()}"
                    else -> {
                        val from = order.indexOf(was.level).let { if (it < 0) Int.MAX_VALUE else it }
                        val to = order.indexOf(e.level).let { if (it < 0) Int.MAX_VALUE else it }
                        if (to < from) "$who moved inward" else "$who moved outward"
                    }
                } ?: continue
                out += StoryLine(s.id, s.at, e.subjectType, e.subjectId, text, e.level, came = was == null)
            }
            for (e in prev) {
                val key = e.subjectType to e.subjectId
                if (key in after || key in mentioned || within(e, here)) continue
                out += StoryLine(s.id, s.at, e.subjectType, e.subjectId, "${say(e, here)} left", null)
            }
            prev = s.entries
        }
        return out
    }
}
