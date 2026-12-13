package garden.vayne.chorus.data

import garden.vayne.chorus.data.Duals.Dual
import garden.vayne.chorus.data.Duals.End

/**
 * The dual sheet's draft (IDENTITY §5.4.1, slice D1c round 2; web: DualSheet.svelte's list, from and
 * brought). Pure and immutable: the sheet holds one, and the one before "Add an alternate" for Back.
 *
 * Next takes in, as they are at that moment, every dual of whoever was picked, and every stored end
 * of each, even two that read as one person now ([Duals.twins] rests one). From then on the draft
 * never reads the rows again: Save checks the duals it holds against the latest ([stale]), so a dual
 * that changed or ended elsewhere is refused, not quietly rewritten. Taking someone out removes that
 * end only; a dual that came along leaves the draft only when none of its ends is left.
 */
class DualDraft private constructor(
    /** The dual the sheet opened on, or null for a new one. */
    val start: Dual?,
    /** Every stored end it keeps, in order. */
    private val list: List<End>,
    /** The duals it takes the place of, as they were when taken in: [start] first. */
    val from: List<Dual>,
    /** Who was picked whose dual came along. */
    val brought: List<String>,
    /** The end usually shown, when it can be. */
    val usual: String,
) {
    /** Next, from the picker: the draft, or why not. */
    class Settled(val draft: DualDraft?, val error: String?)

    val ends: List<End> = Duals.twins(list)
    /** The duals that came along. */
    val joined: List<Dual> get() = from.filter { it !== start }
    val active: List<String> get() = ends.flatMap { it.now }.distinct()
    val first: End? get() = ends.firstOrNull { it.id == usual && showable(it) } ?: ends.firstOrNull(::showable) ?: ends.firstOrNull()
    /** Stored ids to write, the one usually shown first. */
    val ordered: List<End> get() = listOfNotNull(first) + ends.filter { it != first }
    /** Who the picker leaves out: everyone in it already, as stored and as they are now. */
    val taken: Set<String> get() = list.flatMapTo(HashSet()) { listOf(it.id) + it.now }

    /** [picked] and every dual of theirs in [duals], held as they are now. */
    fun settle(picked: List<String>, duals: Duals?): Settled {
        if (picked.isEmpty()) return Settled(null, DualEdit.PICK_ONE)
        val l = list.toMutableList(); val f = from.toMutableList(); val b = brought.toMutableList()
        fun here(m: String) = l.any { m in it.now }
        for (m in picked) {
            for (d in duals?.of(m).orEmpty()) {
                if (f.any { Duals.sameRows(it, d) }) continue
                f += d; b += m
                for (e in d.ends) if (l.none { it.id == e.id }) l += End(e.id, e.now)
            }
            if (!here(m) && l.none { it.id == m }) l += End(m, listOf(m))
        }
        if (l.size > DualEdit.MAX_ENDS) return Settled(null, DualEdit.TOO_MANY)
        return Settled(DualDraft(start, l, f, b, usual), null)
    }
    /** One end out; a dual that came along goes only when none of it is left. */
    fun takeOut(e: End): DualDraft {
        val l = list.filter { it.id != e.id }
        return DualDraft(start, l, from.filter { d -> d === start || d.ends.any { x -> l.any { it.id == x.id } } }, brought, usual)
    }
    fun choose(e: End) = DualDraft(start, list, from, brought, e.id)
    /** Why Save can't write this, asked of the latest rows: a dual it holds changed or ended, or
     * someone in it gained a dual meanwhile. */
    fun stale(latest: Duals?): String? = DualEdit.changedSince(latest, from, active)

    companion object {
        fun of(start: Dual?, id: String) = DualDraft(start, start?.ends ?: listOf(End(id, listOf(id))), listOfNotNull(start), emptyList(),
            start?.let { s -> (s.ends.firstOrNull { !it.twin && s.members.firstOrNull() in it.now } ?: s.ends[0]).id } ?: id)
        fun showable(e: End) = e.now.isNotEmpty() && !e.twin
    }
}
