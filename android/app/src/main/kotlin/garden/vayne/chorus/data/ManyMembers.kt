package garden.vayne.chorus.data

/**
 * One action as several of our members at once (D-142): hold a heart, a reaction or a poll option
 * and choose who does it. Each member's part is still its own op (`post.react`, `reaction.add`,
 * `poll.vote`), exactly as if each had tapped it, so nothing new is stored or revealed.
 */
object ManyMembers {
    data class Change(val add: List<String>, val remove: List<String>) {
        val empty get() = add.isEmpty() && remove.isEmpty()
    }

    /** What the person changed in the drawer ([touched]) once [ids] are to have it if they are in [on]; as it is
     * already: no change of theirs (any more). Whoever they left alone stays as they are when it is saved,
     * also if that changed on another device while the drawer was open. */
    fun touch(touched: Map<String, Boolean>, had: Set<String>, ids: Collection<String>, on: Set<String>): Map<String, Boolean> =
        touched - ids.toSet() + ids.filter { (it in on) != (it in had) }.associateWith { it in on }
    /** How [id] shows in the drawer. */
    fun ticked(touched: Map<String, Boolean>, had: Set<String>, id: String): Boolean = touched[id] ?: (id in had)

    /** Who to add and who to take back, in [order], over who has it now. */
    fun change(order: List<String>, had: Set<String>, touched: Map<String, Boolean>): Change =
        Change(order.filter { it !in had && ticked(touched, had, it) }, order.filter { it in had && !ticked(touched, had, it) })

    /**
     * The votes to write when [chosen] (of [members]) should pick [option]: each member whose
     * choice changes, with their whole next choice. Single choice moves a vote to [option];
     * multiple choice adds it beside the others; leaving someone out takes only [option] back.
     */
    fun votes(poll: Poll, state: PollState, parentId: String, members: List<String>, option: String,
        chosen: Set<String>): List<Pair<String, List<String>>> = members.mapNotNull { id ->
        val now = state.choices(parentId, id)
        when {
            id in chosen && option !in now -> id to (if (poll.multiple) now + option else listOf(option))
            id !in chosen && option in now -> id to (now - option)
            else -> null
        }
    }
}
