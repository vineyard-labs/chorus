package garden.vayne.chorus.data

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.withContext
import org.json.JSONObject

/** What the held-changes screens need of the app: core's answers, and the ways to write. */
internal interface HeldApp {
    val live: Boolean
    val account: String
    fun model(): Model
    suspend fun view(): JSONObject?
    /** `remaps()` and the names of who was deleted. */
    suspend fun known(): HeldKnown
    fun words(model: Model, gone: Map<String, String>): HeldWords
    suspend fun canErase(item: String): Boolean
    /** Written only while [model] is still the newest one; else it throws [RemapDraft.CHANGED]. [unit]: the server takes
     * all of it or none. */
    suspend fun save(model: Model, unit: Boolean, plan: (next: () -> String) -> List<RemapOp>)
    /** The server takes all of them or none. */
    suspend fun unit(ops: List<RemapOp>)
    /** `confirmed`, `pending`, `refused` or `unknown`. */
    suspend fun status(op: String): String
    fun issue(op: String): SyncIssue?
    fun newId(): String
}

internal class HeldKnown(val remaps: List<JSONObject> = emptyList(), val gone: Map<String, String> = emptyMap())

/** What a press asks before it writes: each about the cards as they were when it was opened. */
internal sealed interface HeldAsk {
    data class Aside(val card: HeldCard, val question: HeldQuestion, val release: Boolean = false) : HeldAsk
    data class UpTo(val card: HeldCard) : HeldAsk
    /** Who each of them was: [picks] by the member asked about. */
    data class Place(val card: HeldCard, val picks: Map<String, List<HeldPick>>) : HeldAsk
    data class Erase(val card: HeldCard) : HeldAsk
    data class More(val card: HeldCard) : HeldAsk
    data class DiscardAll(val cards: List<HeldCard>) : HeldAsk
}

/** Where the focus goes now: a [card], else the heading. [top]: the list goes back to its start first. */
internal data class HeldFocus(val card: String? = null, val top: Boolean = false)

internal data class HeldScreen(
    val section: HeldSection? = null,
    val ask: HeldAsk? = null,
    /** Being written. */
    val busy: Boolean = false,
    /** Something was pressed: the heading stays until the page is left, for the focus and for what is said. */
    val acted: Boolean = false,
    val said: String? = null, val error: String? = null,
    val focus: HeldFocus? = null,
) {
    /** Nothing of it can be opened or pressed. */
    fun shut(card: HeldCard) = busy || card.deleting

    fun off(card: HeldCard) = shut(card) || card.disabled
}

/**
 * The state of "Waiting for you", or of the [trash]'s "Set-aside changes", and what a press on it does, without a screen:
 * it outlives a rotation, and the tests press it. Used from one thread.
 */
internal class HeldDesk(private val app: HeldApp, private val trash: Boolean = false) {
    private val state = MutableStateFlow(HeldScreen())
    val screen: StateFlow<HeldScreen> = state
    var focusedCard: () -> String? = { null }
    var visibleCard: (HeldCard) -> Boolean = { true }

    private class Seen(val view: JSONObject, val people: Set<String>, val known: HeldKnown, val erasable: Set<String>)
    private class Sent(val press: String, val ops: List<String>, val changes: Set<String>)

    private var seen: Seen? = null
    /** The last answer that was handed in, and the newest one: after a press it is read here at once, and until the next
     * is handed in the last one still has the card in it. */
    private var given: JSONObject? = null
    private var newest: JSONObject? = null
    private var sent: Sent? = null
    /** The cards before a press, and which of them it was about. */
    private var left: Pair<List<String>, Set<String>>? = null
    /** Those seen here as being deleted. */
    private val going = HashSet<String>()
    private var link = 0L
    private var arrived = 0L
    private var turn = 0

    /** Core's answer [view] and the names of [model]: called again with each new one. */
    suspend fun show(view: JSONObject, model: Model) {
        if (view !== given) newest = view
        given = view
        show(model)
    }

    private suspend fun show(model: Model) {
        val mine = ++turn
        // put back by a refusal, core's answer can be word for word the one before the press, and isn't handed in again
        if (sent?.ops?.any { app.status(it) == "refused" } == true) app.view()?.let { newest = it }
        val view = newest ?: return
        val section = read(view, model)
        val tell = sent?.let { said(it, view) }
        if (mine != turn) return
        val now = section.cards.mapTo(HashSet()) { it.opId }
        val previous = state.value
        val before = previous.section?.cards.orEmpty().map { it.opId }
        val holder = if (previous.ask == null && before.any { it !in now }) focusedCard()?.takeIf { it in before && it !in now } else null
        val looked = (previous.ask as? HeldAsk.More)?.card?.opId?.takeIf { it !in now }
        if (looked != null) going.remove(looked)
        gone(view)
        val refused = section.cards.firstOrNull { it.problem != null && going.remove(it.opId) }
        section.cards.filter { it.deleting }.forEach { going += it.opId }
        state.update { it.copy(section = section) }
        tell?.invoke()
        if (refused != null) state.update { it.copy(said = null, error = refused.problem) }
        val departed = left?.takeIf { (_, about) -> now.none { it in about } }
        if (looked != null) {
            state.update { it.copy(ask = null, error = HeldUi.became(HeldUi.MORE, view, setOf(looked)), said = null) }
            onward(before, setOf(looked), section)
        } else if (departed != null) {
            left = null
            onward(departed.first, departed.second, section)
        } else if (holder != null) {
            onward(before, setOf(holder), section)
        }
        arrive()
    }

    private fun onward(before: List<String>, about: Set<String>, section: HeldSection) {
        val next = HeldUi.focusAfter(before, about, section.cards.filter(visibleCard).map { it.opId })
        state.update { it.copy(focus = HeldFocus(next, top = next == null), acted = true) }
    }

    /** A banner or a row in Notifications led here, the time [at] (0: nothing did). Once: not again after a rotation. */
    fun linked(at: Long) { link = at; arrive() }

    private fun arrive() {
        if (link == 0L || link == arrived || state.value.section?.appears(true) != true) return
        arrived = link
        state.update { it.copy(focus = HeldFocus(top = true)) }
    }

    fun focused() = state.update { it.copy(focus = null) }

    /** What was said has been there long enough. Why something was not done stays until the next press, or until the page
     * is left: it stands nowhere else. */
    fun quiet() {
        if (state.value.said == HeldUi.SAVING) return
        sent = null
        state.update { it.copy(said = null) }
    }

    /** The page is left. */
    fun leave() {
        sent = null; left = null; going.clear()
        state.update { HeldScreen(it.section, busy = it.busy) }
    }

    suspend fun press(label: String, card: HeldCard?, cards: List<HeldCard>) {
        val now = state.value
        if (now.busy) return
        // More keeps the card as it was when opened. Check the current row before acting on it.
        val listed = now.section?.cards.orEmpty().associateBy { it.opId }
        val current = card?.let { listed[it.opId] }
        if (card != null && (current == null || if (label == HeldUi.MORE) now.shut(current) else now.off(current))) {
            if ((now.ask as? HeldAsk.More)?.card?.opId == card.opId) {
                state.update { it.copy(ask = null, focus = back(now.ask), error = HeldUi.CHANGED, acted = true) }
            }
            return
        }
        val open = cards.filter { !now.off(it) && listed[it.opId]?.let(now::off) == false }
        fun ask(a: HeldAsk) = state.update { it.copy(ask = a, error = null) }
        when (label) {
            HeldUi.PLACE -> card?.placing?.let { ask(HeldAsk.Place(card, HeldPlace.start(it))) }
            HeldUi.RESTORE -> card?.let { c -> write(label, listOf(c), { l, n -> HeldUi.restore(l.single(), n) }) }
            HeldUi.SET_ASIDE -> card?.let { c -> c.aside?.let { ask(HeldAsk.Aside(c, it)) } ?: write(label, listOf(c), { l, n -> HeldUi.setAside(l, n) }) }
            HeldUi.DISCARD_ALL -> ask(HeldAsk.DiscardAll(open))
            HeldUi.MORE -> card?.let { ask(HeldAsk.More(it)) }
            HeldUi.UP_TO -> card?.let { ask(HeldAsk.UpTo(it)) }
            HeldUi.ERASE -> card?.let { ask(HeldAsk.Erase(it)) }
            else -> write(label, open.filter { !it.place }, HeldUi::apply)
        }
    }

    /** As the cards were made: also with the names of who was deleted. */
    fun words(model: Model): HeldWords = app.words(model, seen?.known?.gone.orEmpty())

    fun choose(ask: HeldAsk) = state.update { it.copy(ask = ask) }

    /** The question goes, and the focus back to what it was asked about. */
    fun close() = state.update { it.copy(ask = null, focus = back(it.ask)) }

    private fun back(ask: HeldAsk?) = HeldFocus(when (ask) {
        is HeldAsk.Aside -> ask.card.opId
        is HeldAsk.UpTo -> ask.card.opId
        is HeldAsk.Place -> ask.card.opId
        is HeldAsk.Erase -> ask.card.opId
        is HeldAsk.More -> ask.card.opId
        is HeldAsk.DiscardAll, null -> null
    }?.takeIf { id -> state.value.section?.cards?.any { it.opId == id } == true })

    suspend fun confirm() {
        val ask = state.value.ask ?: return
        if (ask is HeldAsk.Place && HeldPlace.problem(ask.card.placing!!, ask.picks) != null) return
        state.update { it.copy(ask = null) }
        when (ask) {
            is HeldAsk.Aside -> write(HeldUi.SET_ASIDE, listOf(ask.card), { l, n -> HeldUi.setAside(l, n, ask.release) }, back(ask))
            is HeldAsk.UpTo -> write(HeldUi.UP_TO, listOf(ask.card), { l, n -> HeldUi.applyUpTo(l.single(), n) }, back(ask), unit = true)
            is HeldAsk.Place -> write(HeldUi.PLACE, listOf(ask.card), { l, n ->
                HeldPlace.ops(l.single().placing!!, ask.picks, app.account, app.model().namedFronts != null, n)
            }, back(ask), unit = true)
            is HeldAsk.DiscardAll -> write(HeldUi.DISCARD_ALL, ask.cards, { l, n -> HeldUi.setAside(l, n) }, back(ask))
            is HeldAsk.Erase -> erase(ask.card)
            is HeldAsk.More -> {}
        }
    }

    /** Write [ops] of [cards], as they were shown. What came meanwhile and doesn't change them doesn't matter, as in the
     * remap sheet: look again, unless the model never holds still. */
    private suspend fun write(press: String, cards: List<HeldCard>, ops: (List<HeldCard>, () -> String) -> List<RemapOp>, back: HeldFocus? = null,
        unit: Boolean = false) {
        if (cards.isEmpty()) return
        attempt(back ?: HeldFocus(cards.singleOrNull()?.opId)) {
            var written = emptyList<String>()
            for (last in 3 downTo 0) {
                val model = app.model()
                val latest = read(app.view() ?: JSONObject(), model, compare = true).cards.associateBy { it.opId }
                check(cards.all { !it.disabled && latest[it.opId]?.change == it.change }) { RemapDraft.CHANGED }
                if (last > 0 && model !== app.model()) continue
                try { app.save(model, unit) { next -> ops(cards, next).also { l -> written = l.map { it.id } } } }
                catch (e: IllegalStateException) { if (last > 0 && e.message == RemapDraft.CHANGED && model !== app.model()) continue else throw e }
                break
            }
            val about = cards.mapTo(HashSet()) { it.opId }
            sent = Sent(press, written, about)
            left = state.value.section?.cards.orEmpty().map { it.opId } to about
        }
    }

    /** Asked again at the press: it may have been applied on another device since (M7). */
    private suspend fun erase(card: HeldCard) = attempt(HeldFocus(card.opId)) {
        val view = app.view() ?: JSONObject()
        val able = !view.optBoolean("quarantined") && !view.optBoolean("paused") && card.erase.isNotEmpty() && card.erase.all { app.canErase(it) }
        check(able) { HeldUi.notErased(view, card.opId, app.live) ?: RemapDraft.CHANGED }
        val ops = HeldUi.erase(card, app::newId)
        app.unit(ops)
        state.update { it.copy(said = HeldUi.DELETING, focus = HeldFocus(card.opId)) }
    }

    private suspend fun attempt(back: HeldFocus, act: suspend () -> Unit) {
        state.update { it.copy(busy = true, error = null, said = null) }
        sent = null
        try {
            act()
            // seen here at once, whatever the next model brings
            app.view()?.let { newest = it }
            show(app.model())
        } catch (e: CancellationException) { throw e }
        catch (e: Exception) {
            val why = when (e.message) {
                RemapDraft.CHANGED -> HeldUi.CHANGED
                HeldPlace.TOO_LARGE, HeldUi.TOO_MANY_SWITCHES -> e.message
                in HeldUi.NOT_ERASABLE -> e.message
                else -> "Nothing was changed. ${e.message.orEmpty()}".trim()
            }
            state.update { it.copy(error = why, focus = back) }
        } finally { state.update { it.copy(busy = false, acted = true) } }
    }

    /** [compare]: only to see whether the cards are still what they were. */
    private suspend fun read(view: JSONObject, model: Model, compare: Boolean = false): HeldSection {
        val ids = (if (trash) HeldUi.trashed(view) else HeldUi.waiting(view)).toHashSet()
        val people = model.members.mapTo(HashSet()) { it.id }
        val s = seen?.takeIf { it.view === view && it.people == people } ?: Seen(view, people,
            if (ids.isEmpty()) HeldKnown() else app.known(),
            // each is a question to core about the whole log: only of what is listed, only for a new answer, and not to compare cards
            if (compare) emptySet() else view.rowsOf("items").filter { it.optString("op_id") in ids }.map { it.optString("item_id") }
                .filterTo(HashSet()) { app.canErase(it) })
        if (!compare) seen = s
        val live = app.live
        return withContext(Dispatchers.Default) {
            val words = app.words(model, s.known.gone)
            if (trash) HeldUi.trash(view, words, s.erasable, live, s.known.remaps)
            else HeldUi.section(view, words, s.erasable, s.known.remaps)
        }
    }

    /** What to say of the last press; the server's answer to it ends it. */
    private suspend fun said(s: Sent, view: JSONObject): () -> Unit {
        val at = s.ops.map { app.status(it) }
        val why = when {
            s.ops.any { app.issue(it)?.code == SyncIssues.ERASED } -> HeldUi.ERASED_ELSEWHERE
            trash -> HeldUi.STILL_ASIDE
            else -> HeldUi.REFUSED
        }
        if ("refused" in at) return {
            sent = null; left = null
            state.update { it.copy(error = why, said = null) }
        }
        val taken = "pending" !in at
        return {
            if (taken) sent = null
            state.update { it.copy(said = if (taken) HeldUi.became(s.press, view, s.changes) else HeldUi.said(s.press, app.live, view.optBoolean("paused"))) }
        }
    }

    /** Those that were being deleted here and are here no more: deleted, or something else came first. While core can't
     * tell, neither can this. */
    private fun gone(view: JSONObject) {
        if (!HeldUi.canConfirmAbsence(view) || state.value.busy) return
        for (id in going.toList()) {
            val words = HeldUi.became(HeldUi.ERASE, view, setOf(id)) ?: continue
            going.remove(id)
            state.update { if (words == HeldUi.DELETED) it.copy(said = words, error = null, acted = true)
                else it.copy(said = null, error = words, acted = true) }
        }
    }
}
