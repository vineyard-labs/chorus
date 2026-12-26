package garden.vayne.chorus.data

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.mapLatest
import org.json.JSONObject

/** What the cards take from the app beside core's answer: names, the device this is, and how it writes a date. */
internal class HeldWords(
    val name: (String) -> String,
    /** Whoever a front entry names, by type: a member, a subsystem or a state. */
    val subject: (String, String) -> String = { _, id -> name(id) },
    val layer: (String) -> String = { it },
    /** The front a switch is on, where there is more than one. */
    val front: (String) -> String? = { null },
    val devices: Map<String, String> = emptyMap(),
    val me: String? = null,
    val date: (Long) -> String,
    val time: (Long) -> String = date,
) {
    fun device(id: String?): String = id?.let { devices[it] ?: if (it == me) "This device" else null } ?: "Another device"
}

/** One change that waits. [items]: its review items, which a press answers together. */
internal data class HeldCard(
    val opId: String, val deviceId: String?, val at: Long,
    /** What it is ("Switch to Kit (Fronting)", "Remap from 3 Nov 2026, 10:48"), a remap's changes under it, and what else it would do. */
    val title: String, val changes: List<String>, val plan: String?, val planAll: List<String>,
    /** The device, the front and the time. */
    val meta: String,
    val reasons: List<String>, val items: List<String>,
    /** It can't just be applied: someone has to say who this was. */
    val placing: HeldPlacing?,
    /** The switches "Apply up to this remap" moves to Trash, with the front of each (null: an old switch, without one). */
    val upTo: List<Pair<String, String?>>,
    /** Every item of it, when core lets it be deleted for good; else empty. */
    val erase: List<String>,
    val aside: HeldQuestion?,
    /** Its buttons are there and can't be pressed. */
    val disabled: Boolean, val eraseOff: Boolean,
    /** "Delete forever" was pressed and it is still here: the server says when it is gone. */
    val deleting: Boolean = false,
    /** Why it couldn't be deleted. */
    val problem: String? = null,
    /** It was set aside: a row in Trash. */
    val trash: Boolean = false,
    /** In Trash: what "More" says where it can't be deleted for good. */
    val whyNot: String? = null,
) {
    val place get() = placing != null

    /** What the card says of the change itself. Whether it can be deleted goes by the connection, and says nothing about it. */
    val change get() = copy(erase = emptyList(), eraseOff = false, deleting = false, problem = null, whyNot = null)

    val actions get() = if (trash) listOf(HeldUi.RESTORE) else listOf(if (place) HeldUi.PLACE else HeldUi.APPLY, HeldUi.SET_ASIDE)
    val more get() = listOfNotNull(HeldUi.UP_TO.takeIf { upTo.isNotEmpty() }, HeldUi.ERASE.takeIf { erase.isNotEmpty() })

    /** For Trash's search: [needle] in lower case. */
    fun matches(needle: String) = (listOf(title, meta) + changes + reasons).any { needle in it.lowercase() }
}

/** What a press asks first: a [title], and either [choices] (each with its line) or [lines] alone. */
internal data class HeldQuestion(val title: String, val lines: List<String>, val choices: List<String> = emptyList())

internal data class HeldGroup(val device: String, val apply: String?, val cards: List<HeldCard>)

internal data class HeldBulk(val applyAll: Boolean, val note: String?)

internal data class HeldSection(val banners: List<String>, val empty: String?, val bulk: HeldBulk?, val groups: List<HeldGroup>,
    val quarantined: Boolean) {
    val cards get() = groups.flatMap { it.cards }

    /** Not for "checking" alone: it would come and go at every start. [linked]: a link leads here. */
    fun appears(linked: Boolean) = cards.isNotEmpty() || quarantined || linked && (banners.isNotEmpty() || empty != null)
}

/**
 * "Waiting for you" (IDENTITY §8.5): the one place that turns core's `heldView` into what the badge, the rows and the
 * cards say, and a press into its ops (D-443). Which change waits, and why, core says; nothing here decides it again.
 * `HeldDesk` does the pressing.
 * The web's `held-ui.ts` agrees (`fixtures/identity/held/ui_cards.json`).
 */
internal object HeldUi {
    const val APPLY = "Apply"
    const val PLACE = "Place this change"
    const val SET_ASIDE = "Set aside"
    const val UP_TO = "Apply up to this remap"
    const val ERASE = "Delete forever"
    const val APPLY_ALL = "Apply all"
    const val DISCARD_ALL = "Discard all"
    const val MORE = "More"
    const val RESTORE = "Restore"
    const val ASIDE = "Set-aside changes"
    const val ASIDE_EMPTY = "Nothing set aside."
    private const val RETURNS = "Returns to Waiting for you in Front history."
    const val STILL_ASIDE = "Not saved. It's still in Trash."
    const val TITLE = "Waiting for you"
    const val QUARANTINED = "Held changes need a repair on your server. Ask whoever runs it. Your own front history still works here."
    const val PAUSED = "Held changes are paused on your server. What you chose here is saved and sent when it goes on."
    const val EMPTY = "Nothing waiting for you."
    const val SAVED = "Saved on this device. Your server checks it when you're online."
    const val SAVING = "Saving…"
    const val DELETING = "Deleting…"
    const val DELETED = "Deleted forever."
    const val CONNECT = "Connect to your server to delete forever."
    const val CHECKING = "Checking with your server."
    val NOT_ERASABLE = setOf(NOT_ERASED, CONNECT, CHECKING)
    const val REFUSED = "Not saved. Look at it again in Waiting for you."
    /** The remap sheet's words, for one change among several. */
    const val CHANGED = "Something changed while you were looking. Nothing was changed; check it over again."
    const val ASIDE_TITLE = "Set this remap aside?"
    const val NOT_ERASED = "It became part of your history on another device."
    const val ERASED_ELSEWHERE = "This change was deleted forever on another device."
    const val NOTHING_HERE = "Nothing here"
    const val PRIMARY = "Primary"
    val DISCARD_ASK = HeldQuestion("Discard all waiting changes?", listOf("Keep the last online state and set these aside in Trash?"))
    val ERASE_ASK = HeldQuestion("Delete this unsaved change forever?", listOf("This can't be undone. It was never part of your history."))
    private const val GENERAL = "Waiting for your review before applying."
    private const val RESTORED = "Recovered after a restore. Waiting for you to check."

    /** Core's answer, asked again with every new [model] and every new [status]: going offline brings no new model, and
     * still makes the list one that may be short. The same answer isn't given twice: every chat message is a new model. */
    @OptIn(ExperimentalCoroutinesApi::class)
    fun watch(model: Flow<*>, status: Flow<*>, read: suspend () -> JSONObject?): Flow<JSONObject?> =
        combine(model, status) { _, _ -> }.mapLatest {
            try { read() ?: JSONObject() } catch (e: kotlinx.coroutines.CancellationException) { throw e } catch (_: Exception) { null }
        }.filterNotNull().distinctUntilChanged { a, b -> a.toString() == b.toString() }

    // ── how many, on the tab, over the front, in Notifications ──

    private fun JSONObject?.says(flag: String) = this?.optBoolean(flag) == true

    private fun JSONObject.op(id: String): JSONObject? = optJSONObject("ops")?.optJSONObject(id)

    private fun JSONObject.state(id: String): String? = optJSONObject("outcomes")?.optJSONObject(id)?.optString("state")

    /** The changes that wait, as core says; none without held review. */
    fun waiting(view: JSONObject?): List<String> = within(view, "waiting")

    /** Those that were set aside. */
    fun trashed(view: JSONObject?): List<String> = within(view, "trash")

    private fun within(view: JSONObject?, state: String): List<String> = if (!view.says("on")) emptyList() else
        view?.optJSONObject("outcomes")?.keys()?.asSequence()?.filter { view.state(it) == state }?.sorted()?.toList().orEmpty()

    fun badge(n: Int): String? = if (n <= 0) null else if (n > 99) "99+" else "$n"

    fun badgeLabel(n: Int): String? = if (n <= 0) null else "Fronting, $n waiting for you"

    fun frontBanner(n: Int): String? = if (n <= 0) null else "$n ${changes(n)} waiting for you"

    private fun changes(n: Int) = if (n == 1) "change" else "changes"

    /** The one row in Notifications: how many, and from which device when it is one. No names. */
    fun notification(view: JSONObject?, words: HeldWords): String? {
        val ids = waiting(view)
        if (ids.isEmpty()) return null
        val devices = ids.map { view?.op(it)?.device() }.distinct()
        val from = if (devices.size == 1) " from ${quiet(words.device(devices.single()))}" else ""
        return "${ids.size} ${changes(ids.size)}$from ${if (ids.size == 1) "is" else "are"} waiting for you"
    }

    /** When the newest of them counts, to order the row by. */
    fun newest(view: JSONObject?): Long = waiting(view).maxOfOrNull { view?.op(it)?.optLong("at") ?: 0 } ?: 0

    private fun JSONObject.device(): String? = if (isNull("device_id")) null else optString("device_id")

    /** A name of ours in the middle of a sentence. */
    private fun quiet(device: String) = if (device == "This device" || device == "Another device") device.lowercase() else device

    private fun applyLabel(device: String) = when (device) {
        "This device" -> "Apply this device's"
        "Another device" -> "Apply the other device's"
        else -> "Apply $device's"
    }

    // ── the section ──

    /** [erasable]: the items core's `canEraseHeld` says yes to. [remaps]: `remaps()`'s rows, to date a reversal. */
    fun section(view: JSONObject?, words: HeldWords, erasable: Set<String> = emptySet(), remaps: List<JSONObject> = emptyList()): HeldSection {
        if (view == null || !view.says("on")) return HeldSection(emptyList(), null, null, emptyList(), false)
        val quarantined = view.says("quarantined")
        val items = view.rowsOf("items").groupBy { it.optString("op_id") }
        val cards = waiting(view).map { card(view, it, items[it].orEmpty(), words, erasable, remaps) }
        val open = cards.filter { !it.deleting }
        val toPlace = open.count { it.place }
        val byDevice = cards.groupBy { it.deviceId }.values.map { g -> g.sortedWith(compareBy({ it.at }, { it.opId })) }
            .sortedWith(compareByDescending<List<HeldCard>> { it.last().at }.thenBy { it.last().opId })
        val names = byDevice.map { words.device(it.first().deviceId) }
        return HeldSection(
            listOfNotNull(QUARANTINED.takeIf { quarantined }, PAUSED.takeIf { view.says("paused") && !quarantined }, CHECKING_HELD.takeIf { view.says("checking") }),
            EMPTY.takeIf { cards.isEmpty() && !quarantined && !view.says("checking") },
            if (open.size < 2 || quarantined) null else HeldBulk(toPlace < open.size,
                when (toPlace) { 0 -> null; 1 -> "1 needs placing first."; else -> "$toPlace need placing first." }),
            byDevice.zip(names) { g, device ->
                // two devices of one name, or without any: told apart by when each last changed something
                HeldGroup(if (names.count { it == device } > 1) "$device · ${words.time(g.last().at)}" else device,
                    applyLabel(device).takeIf { byDevice.size > 1 && !quarantined && g.any { c -> !c.place && !c.deleting } }, g)
            },
            quarantined)
    }

    /** Trash's "Set-aside changes", the newest first: what core says was set aside. [live]: connected to the server. */
    fun trash(view: JSONObject?, words: HeldWords, erasable: Set<String> = emptySet(), live: Boolean = true, remaps: List<JSONObject> = emptyList()): HeldSection {
        if (view == null || !view.says("on")) return HeldSection(emptyList(), null, null, emptyList(), false)
        val items = view.rowsOf("items").groupBy { it.optString("op_id") }
        val rows = trashed(view).map { id ->
            val c = card(view, id, items[id].orEmpty(), words, erasable, remaps, trash = true)
            c.copy(reasons = c.reasons + RETURNS, whyNot = if (c.erase.isEmpty() && !c.disabled) whyNot(view, id, items[id].orEmpty(), live) else null)
        }.sortedWith(compareByDescending<HeldCard> { it.at }.thenBy { it.opId })
        val quarantined = view.says("quarantined")
        return HeldSection(if (rows.isEmpty()) emptyList() else listOfNotNull(QUARANTINED.takeIf { quarantined }, PAUSED.takeIf { view.says("paused") && !quarantined }),
            if (rows.isNotEmpty()) null else if (view.says("checking")) CHECKING_HELD else ASIDE_EMPTY, null, if (rows.isEmpty()) emptyList() else listOf(HeldGroup(ASIDE, null, rows)), quarantined)
    }

    /** What will never change comes first: connecting doesn't help there. */
    private fun whyNot(view: JSONObject, id: String, items: List<JSONObject>, live: Boolean): String? {
        val op = view.op(id)
        return when {
            op?.rowsOf("unpacked").orEmpty().isNotEmpty() -> "Can't be deleted forever: its edits were already handled."
            op?.optJSONObject("payload")?.idsOf("companion_ids").orEmpty().isNotEmpty() -> "Can't be deleted forever: it created members."
            // whether it ever counted isn't known any more: nothing to say about it
            items.any { it.optString("reason") == "restored" } -> null
            !live -> CONNECT
            view.says("checking") -> CHECKING
            else -> null
        }
    }

    /** What Trash says with nothing to list: [heldView] is core's answer, [section] what was made of it, [any] whether
     * something is there that isn't shown. Null: nothing yet, for the moment until both are here. */
    fun trashEmpty(heldView: JSONObject?, section: HeldSection?, any: Boolean): String? = when {
        any -> NOTHING_HERE
        heldView == null || heldView.says("on") && section == null -> null
        heldView.says("on") && heldView.says("checking") -> CHECKING_HELD
        else -> "Trash is empty"
    }

    /** Every item of it is answered, whichever of them core still waits for: it doesn't say which, and answering one again
     * changes nothing. Only who it was isn't asked twice. Out of [trash] come only those that were set aside. */
    private fun card(view: JSONObject, id: String, all: List<JSONObject>, words: HeldWords, erasable: Set<String>, remaps: List<JSONObject>,
        trash: Boolean = false): HeldCard {
        val op = view.op(id)
        // with the server until it is gone, or refused
        val erase = op?.optJSONObject("erase")
        val refused = erase?.optJSONObject("refused")
        val payload = op?.optJSONObject("payload") ?: JSONObject()
        val items = if (trash) all.filter { it.optString("resolution") == "discard" } else all.filter { it.optString("resolution") != "replaced" }
        val lineage = items.firstOrNull { it.optString("reason") == "lineage" }
        // a correction is in the item's change, never in the op's own payload
        val change = lineage?.optJSONObject("change") ?: op?.optJSONObject("change")
        val at = op?.optLong("at") ?: 0
        val placing = lineage?.let { l ->
            HeldPlacing(l.optString("item_id"), items.filter { it !== l }.map { it.optString("item_id") }, if (l.isNull("front_id")) null else l.optString("front_id"),
                l.optLong("at", at), (l.optJSONObject("change") ?: JSONObject()).toString(), HeldPlace.asked(change, l.optJSONObject("heirs") ?: JSONObject()))
        }
        val remap = op?.optString("kind") == "remap.create"
        val clashes = items.filter { it.optString("reason") == "late" }.flatMap { it.idsOf("detail") }.mapNotNull { view.op(it) }
        val switches = clashes.filter { it.optString("kind").startsWith("front.") && !it.optBoolean("retracted") && view.state(it.optString("id")) != "trash" }
        val plan = if (remap) planLines(payload, words) else emptyList()
        return HeldCard(id, op?.device(), at, title(op, change, words, view, remaps),
            if (remap) payload.rowsOf("entries").map { RemapChange.read(it).line(words.name) } else emptyList(),
            planLine(payload, plan), plan.takeIf { it.size > PLAN_SHORT }.orEmpty(),
            listOfNotNull(words.device(op?.device()), op?.takeIf { it.optString("kind").startsWith("front.") && !it.isNull("entity_id") }
                ?.let { words.front(it.optString("entity_id")) }, words.time(at).takeIf { op != null }).joinToString(" · "),
            reasons(items, payload, clashes.filter { it.optString("kind") == "remap.create" }, switches, placing, words),
            items.map { it.optString("item_id") }, placing,
            if (trash) emptyList() else switches.map { it.optString("id") to if (it.optString("kind") == "front.change") it.optString("entity_id") else null },
            all.map { it.optString("item_id") }.takeIf { it.isNotEmpty() && erasable.containsAll(it) }.orEmpty(),
            if (!trash && remap && items.any { it.optString("reason") == "late" }) aside(payload, op?.rowsOf("unpacked").orEmpty()) else null,
            disabled = view.says("quarantined"), eraseOff = view.says("quarantined") || view.says("paused"),
            deleting = erase != null && refused == null, problem = refused?.let(::eraseRefused), trash = trash)
    }

    private fun reasons(items: List<JSONObject>, remap: JSONObject, remaps: List<JSONObject>, switches: List<JSONObject>, placing: HeldPlacing?,
        words: HeldWords): List<String> {
        val lines = items.flatMap { item ->
            when (item.optString("reason")) {
                "late" -> listOfNotNull(
                    if (remaps.isEmpty()) null else "Sent offline at the same time as another remap${over("touching", item, remap, remaps, words)}.",
                    if (switches.isEmpty()) null else "Sent offline for ${words.date(remap.optLong("effective_at"))}, before ${switches.size} " +
                        "${if (switches.size == 1) "switch" else "switches"}${over("naming", item, remap, switches, words)}.")
                "lineage" -> placing?.ask.orEmpty().map { recorded(it, words) }
                "restored" -> listOf(RESTORED)
                else -> emptyList()
            }.ifEmpty { listOf(GENERAL) }
        }.distinct()
        return lines.ifEmpty { listOf(GENERAL) }
    }

    fun recorded(asked: HeldAsked, words: HeldWords): String {
        val who = words.name(asked.member)
        return when {
            asked.ended -> "Recorded as $who after $who's lineage ended."
            asked.ids.size > 1 -> "Recorded as $who after $who became ${namesOf(asked.ids.map(words.name))}."
            else -> "Recorded as $who. Check who this was."
        }
    }

    /** Whom the remap and [others] clash over, as core has it, in the order the remap names them; nothing when it names
     * nobody (any more). */
    private fun over(verb: String, item: JSONObject, remap: JSONObject, others: List<JSONObject>, words: HeldWords): String {
        val whom = others.flatMapTo(HashSet()) { item.optJSONObject("over")?.idsOf(it.optString("id")).orEmpty() }
        val entries = remap.rowsOf("entries")
        val order = entries.flatMap { it.idsOf("from") } + entries.flatMap { it.idsOf("to") }
        return if (whom.isEmpty()) "" else " $verb ${namesOf(order.distinct().filter { it in whom }.map(words.name))}"
    }

    private fun title(op: JSONObject?, change: JSONObject?, words: HeldWords, view: JSONObject, remaps: List<JSONObject>): String {
        val payload = op?.optJSONObject("payload") ?: JSONObject()
        fun who(e: JSONObject) = words.subject(e.optString("subject_type"), e.optString("subject_id"))
        fun placed(e: JSONObject) = "${who(e)} (${words.layer(e.optString("layer_id"))})"
        return when {
            op == null -> "A change"
            op.optString("kind") == "remap.create" -> "Remap from ${words.time(payload.optLong("effective_at"))}" +
                if (payload.isNull("until_at")) "" else " until ${words.time(payload.optLong("until_at"))}"
            op.optString("kind") == "remap.reverse" -> {
                val about = op.optString("entity_id")
                val ops = view.optJSONObject("ops")
                val row = remaps.firstOrNull { it.optString("id") == about }
                    ?: ops?.keys()?.asSequence()?.map(ops::getJSONObject)?.firstOrNull { it.optString("kind") == "remap.create" && it.optString("entity_id") == about }
                        ?.optJSONObject("payload")
                (if (payload.optBoolean("reversed")) "Reverse" else "Apply") + if (row == null) " a remap" else " remap from ${words.date(row.optLong("effective_at"))}"
            }
            else -> when (change?.optString("action")) {
                "switch" -> "Switch to " + namesOf(change.rowsOf("entries").map(::placed)).ifEmpty { "no one" }
                "add" -> "Add ${placed(change.getJSONObject("entry"))}"
                "remove" -> "Remove ${who(change)}"
                "update" -> if (change.isNull("layer_id")) "Change ${who(change)}" else "Move ${who(change)} to ${words.layer(change.optString("layer_id"))}"
                else -> "A change to a front"
            }
        }
    }

    // ── what a remap would do beside its changes ──

    private const val PLAN_SHORT = 4

    private fun planLines(payload: JSONObject, words: HeldWords): List<String> {
        val plan = payload.optJSONObject("plan") ?: return emptyList()
        val trash = plan.optJSONArray("trash")?.length() ?: 0
        return plan.rowsOf("edits").map { e ->
            val p = e.optJSONObject("payload") ?: JSONObject()
            when (e.optString("kind")) {
                "member.archive" -> "archive ${words.name(e.optString("entity_id"))}"
                "handle.move" -> "move @${p.optString("handle")} to ${words.name(p.optString("to"))}"
                "group.add_member" -> "add ${words.name(p.optString("member_id"))} to ${words.subject("group", e.optString("entity_id"))}"
                else -> "another edit"
            }
        } + listOfNotNull(if (trash == 0) null else "move $trash ${if (trash == 1) "switch" else "switches"} to Trash")
    }

    /** One line: what it is while that is short, else how many of each. */
    private fun planLine(payload: JSONObject, all: List<String>): String? {
        if (all.isEmpty()) return null
        if (all.size <= PLAN_SHORT) return "Also: ${all.joinToString()}."
        val plan = payload.getJSONObject("plan")
        val edits = plan.rowsOf("edits").groupingBy { it.optString("kind") }.eachCount()
        fun count(n: Int?, one: String, many: String) = if (n == null || n == 0) null else "$n ${if (n == 1) one else many}"
        return "Also: " + listOfNotNull(count(edits["member.archive"], "archive", "archives"), count(edits["handle.move"], "handle move", "handle moves"),
            count(edits["group.add_member"], "group change", "group changes"),
            count(plan.optJSONArray("trash")?.length(), "switch to Trash", "switches to Trash")).joinToString() + "."
    }

    private fun aside(payload: JSONObject, unpacked: List<JSONObject>): HeldQuestion? = when {
        payload.optJSONObject("plan")?.rowsOf("edits").isNullOrEmpty() -> null
        unpacked.isNotEmpty() -> HeldQuestion(ASIDE_TITLE, listOf("Edits already made stay as they are."))
        else -> HeldQuestion(ASIDE_TITLE, listOf(
            "Nothing in this remap's plan is made." + if (payload.idsOf("companion_ids").isEmpty()) "" else " New members it created stay.",
            "Archives, handle moves and group changes only. Switches stay as they are."),
            listOf("Keep these edits aside", "Make these edits anyway"))
    }

    fun upToAsk(card: HeldCard): HeldQuestion {
        val one = card.upTo.size == 1
        return HeldQuestion("Apply remap and move ${if (one) "1 switch" else "${card.upTo.size} switches"} to Trash?",
            listOf("You can bring ${if (one) "it" else "them"} back in Front history, under Saved entries."))
    }

    // ── what a press writes ──

    private fun answer(item: String, resolution: String, next: () -> String, companions: String? = null) = RemapOp(next(), "front.review_resolve", null,
        JSONObject().put("review_id", item).put("resolution", resolution).also { p -> companions?.let { p.put("companion_action", it) } })

    /** Of [cards], those that can be applied as they are; the ones to place stay. */
    fun apply(cards: List<HeldCard>, next: () -> String): List<RemapOp> =
        cards.filter { !it.place }.flatMap { c -> c.items.map { answer(it, "apply", next) } }

    /** [release]: "Make these edits anyway". Only the remap's own item can carry it. */
    fun setAside(cards: List<HeldCard>, next: () -> String, release: Boolean = false): List<RemapOp> =
        cards.flatMap { c -> c.items.map { answer(it, "discard", next, "release".takeIf { _ -> release && '#' !in it }) } }

    /** Back to waiting: every item that was set aside. */
    fun restore(card: HeldCard, next: () -> String): List<RemapOp> = card.items.map { answer(it, "hold", next) }

    const val TOO_MANY_SWITCHES = "Too many switches to move to Trash in one go."

    fun applyUpTo(card: HeldCard, next: () -> String): List<RemapOp> {
        check(card.items.size + card.upTo.size <= HeldPlace.MAX_UNIT) { TOO_MANY_SWITCHES }
        return apply(listOf(card), next) + card.upTo.map { (id, front) ->
            val op = next()
            if (front == null) RemapOp(op, "front.retract", op, JSONObject().put("target_op_id", id))
            else RemapOp(op, "front.change", front, JSONObject().put("action", "retract").put("target_op_id", id))
        }
    }

    /** All of them or none: they go as one unit when there are more than one (D-547). */
    fun erase(card: HeldCard, next: () -> String): List<RemapOp> = card.erase.map { answer(it, "erase", next) }

    /** Said of a press that is saved here; nothing claims that it is done before the server has it. */
    fun said(press: String, live: Boolean, paused: Boolean = false): String = if (!live) SAVED else if (paused) PAUSED else SAVING

    /** What became of the [changes] after a press, or of the card that left while More was open.
     * Null leaves the result to the lists. Only More reports every outcome, including uncertainty. */
    fun became(press: String, view: JSONObject, changes: Set<String>): String? {
        val states = changes.map { view.state(it) }
        if (states.isEmpty()) return null
        if (canConfirmAbsence(view) && states.all { it == null || it == "erased" }) {
            return if (press == ERASE) DELETED else ERASED_ELSEWHERE
        }
        val expected = when (press) {
            SET_ASIDE, DISCARD_ALL -> "trash"
            RESTORE -> "waiting"
            PLACE -> "replaced"
            MORE, ERASE -> null
            else -> "applied"
        }
        val outcome = states.first()
        if (states.any { it != outcome } || expected != null && outcome != expected) return null
        return when (outcome) {
            "trash" -> "Set aside in Trash.".takeUnless { press == ERASE }
            "waiting" -> "Back in Waiting for you.".takeUnless { press == ERASE }
            "applied", "replaced" -> if (expected == null) NOT_ERASED else "Applied."
            else -> CHANGED.takeIf { press == MORE }
        }
    }

    fun canConfirmAbsence(view: JSONObject) = view.says("on") && !view.says("checking") && !view.says("quarantined")

    /** What the card says when the server refused to delete it. */
    private fun eraseRefused(why: JSONObject): String = if (why.optString("code") == SyncIssues.APPLIED) NOT_ERASED
        else SyncIssues.reason(why.optString("code"), why.optString("message")).replaceFirst("Not saved", "Not deleted")

    /** Why a change can't be deleted for good after all, asked at the press; null: it only changed. */
    fun notErased(view: JSONObject?, id: String, live: Boolean): String? = when {
        view?.state(id) in setOf("applied", "replaced") -> NOT_ERASED
        !live -> CONNECT
        view.says("checking") -> CHECKING
        else -> null
    }

    /** Where the focus goes once [gone] left: the next card, else the heading (null). */
    fun focusAfter(before: List<String>, gone: Set<String>, now: List<String>): String? {
        val at = before.indexOfLast { it in gone }
        return before.drop(at + 1).firstOrNull { it in now }
    }
}
