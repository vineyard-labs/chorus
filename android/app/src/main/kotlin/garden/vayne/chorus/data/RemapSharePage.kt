package garden.vayne.chorus.data

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.json.JSONObject

internal data class ShareNotice(val kind: ShareApiErrorKind, val message: String)
internal data class ShareNames(val from: String, val to: String)
internal data class OtherShare(val item: ShareItem, val names: ShareNames)

/**
 * What the Remap page knows about sharing while it is open (I3x A13, M6; the web's `RemapSharePage`): one
 * holder for the list, the drawer and "Other shared remaps", so closing a drawer forgets nothing. One per
 * page and account.
 *
 * A write nobody answered stays unresolved until a Stop is answered or the server's revision is another
 * one: a delayed PUT carries the old revision, so an unchanged "off" says nothing about it
 * (crates/chorus-server/src/remap/share.rs).
 */
internal class RemapSharePage(
    private val online: () -> Boolean,
    private val call: suspend (method: String, path: String, body: JSONObject?) -> JSONObject,
) {
    enum class Busy { Save, Stop, Check }

    /** A write without an answer: the revision it was sent over, and what it was about. */
    private data class Unresolved(val expect: String, val item: ShareItem, val names: ShareNames)

    /** "off": the server says sharing is switched off; null: it could not be asked. Neither offers sharing. */
    var mode by mutableStateOf<String?>(null)
        private set
    private var items by mutableStateOf(emptyMap<String, ShareItem>())
    private var unresolved by mutableStateOf(emptyMap<String, Unresolved>())
    private var notices by mutableStateOf(emptyMap<String, ShareNotice>())
    private var working by mutableStateOf(emptyMap<String, Busy>())

    /** Counts every write that starts or ends: a list read across one is older than what we know. */
    private var writes = 0
    private var reading = false
    private var again = false
    private var opened = false

    /** Each remap as it was when the server was last asked, and those with a change not yet taken. */
    private val asked = mutableMapOf<String, Boolean>()
    private val changing = mutableSetOf<String>()

    fun item(id: String): ShareItem? = items[id] ?: unresolved[id]?.item
    fun isUnresolved(id: String) = id in unresolved
    fun busy(id: String): Busy? = working[id]
    fun notice(id: String): ShareNotice? = notices[id] ?: if (isUnresolved(id)) NO_ANSWER else null
    fun canCheck(id: String) = isUnresolved(id) || notices[id]?.kind == ShareApiErrorKind.NoAnswer
    fun canStop(id: String) = item(id)?.state == "on" || isUnresolved(id)
    fun canSave(id: String) = mode != OFF && item(id)?.canShare == true

    /** The share a card tells about: none while the server can't be asked or has sharing off. */
    fun shown(id: String): ShareItem? = if (mode == ON) items[id]?.takeIf { it.state == "on" } else null

    /** The sharing button of a remap's card, or none. */
    fun button(id: String): String? = when {
        shown(id) != null || isUnresolved(id) -> RemapShare.SHARING_BUTTON
        mode == ON && canSave(id) -> RemapShare.SHARE_BUTTON
        else -> null
    }

    /** Shares to list apart: their remap is not in [here], this device's own list. */
    fun others(here: Set<String>): List<OtherShare> = (items.keys + unresolved.keys).filter { it !in here }
        .filter { shown(it) != null || isUnresolved(it) }
        .map { id ->
            val item = checkNotNull(item(id))
            val known = unresolved[id]?.names
            OtherShare(item, ShareNames(item.fromName ?: known?.from ?: NOBODY, item.toName ?: known?.to ?: NOBODY))
        }

    /** Whether to ask now ([refresh]): when the page opens, and again once the server has a remap made,
     * reversed or applied again here (that counts as opening it anew). Until then its answer would be from
     * before the change. */
    fun observe(remaps: List<JSONObject>, live: Boolean): Boolean {
        var due = !opened
        for (r in remaps) {
            val id = r.getString("id")
            if (r.optBoolean("pending")) changing += id
            else if (id in changing || (opened && asked[id] != r.optBoolean("reversed"))) {
                if (live) due = true else changing += id
            }
        }
        if (!due) return false
        opened = true
        for (r in remaps) if (!r.optBoolean("pending")) {
            asked[r.getString("id")] = r.optBoolean("reversed")
            changing -= r.getString("id")
        }
        return true
    }

    suspend fun refresh() {
        if (reading) {
            again = true
            return
        }
        reading = true
        try {
            do {
                again = false
                val at = writes
                val res = RemapShare.fetch(online(), call)
                when {
                    at != writes -> again = true
                    res is ShareApiResult.Ok -> accept(res.data)
                    res is ShareApiResult.Err -> mode = if (res.code == SWITCHED_OFF) OFF else null
                }
            } while (again)
        } finally {
            reading = false
        }
    }

    /** True once it is saved. */
    suspend fun save(id: String, audience: Audience, names: ShareNames): Boolean =
        write(id, Busy.Save, names) { RemapShare.put(id, it.expect, audience, online(), call) }

    /** True once it is stopped. */
    suspend fun stop(id: String, names: ShareNames): Boolean =
        write(id, Busy.Stop, names) { RemapShare.delete(id, names.to, online(), call) }

    suspend fun check(id: String) {
        if (busy(id) != null) return
        working = working + (id to Busy.Check)
        val at = writes
        val res = try { RemapShare.fetch(online(), call) } finally { done(id, Busy.Check) }
        if (at != writes) return // a Stop since then knows better
        when (res) {
            is ShareApiResult.Err -> {
                if (res.code == SWITCHED_OFF) mode = OFF
                notices = notices + (id to ShareNotice(res.kind, res.message))
            }
            is ShareApiResult.Ok -> {
                accept(res.data)
                notices = if (id in items) notices - id else notices + (id to NO_ANSWER)
            }
        }
    }

    /** The drawer of [id] closes: what it said goes, what nobody answered stays. */
    fun closed(id: String) { notices = notices - id }

    private fun done(id: String, what: Busy) { if (busy(id) == what) working = working - id }

    private fun accept(list: ShareListResponse) {
        mode = list.mode
        items = list.items.associateBy { it.remapId }
        list.items.forEach(::settle)
    }

    /** What [item] says ends an unresolved write only when its revision is another one. */
    private fun settle(item: ShareItem) {
        val open = unresolved[item.remapId] ?: return
        if (open.expect != item.expect) unresolved = unresolved - item.remapId
    }

    private fun take(item: ShareItem) {
        items = items + (item.remapId to item)
        settle(item)
    }

    private suspend fun write(
        id: String, what: Busy, names: ShareNames, send: suspend (was: ShareItem) -> ShareApiResult<ShareItem>,
    ): Boolean {
        val was = item(id) ?: return false
        // Stop stays possible beside a Save or a check that hangs: it always wins (A3)
        if (busy(id) == Busy.Stop || (what == Busy.Save && busy(id) != null)) return false
        working = working + (id to what)
        notices = notices - id
        writes++
        var res: ShareApiResult<ShareItem>? = null
        try {
            res = send(was)
        } finally {
            writes++
            done(id, what)
            // the screen went away mid-write: whether it arrived is as open as without an answer
            if (res == null) unanswered(id, was, names)
        }
        // a Stop answered meanwhile, or a read that already knows better: only our own success still counts
        val now = item(id)?.expect ?: was.expect
        if (what == Busy.Save && now != was.expect && (res as? ShareApiResult.Ok)?.data?.expect != now) return false
        when (res) {
            is ShareApiResult.Ok -> {
                if (what == Busy.Stop) unresolved = unresolved - id
                take(res.data)
                return true
            }
            is ShareApiResult.Err -> {
                res.item?.let(::take)
                if (res.code == SWITCHED_OFF) mode = OFF
                // the remap is not there any more: nothing is shared, and a late write finds nothing either
                if (what == Busy.Stop && res.status == 404) unresolved = unresolved - id
                if (res.kind == ShareApiErrorKind.NoAnswer) unanswered(id, was, names)
                else notices = notices + (id to ShareNotice(res.kind, res.message))
            }
        }
        return false
    }

    private fun unanswered(id: String, was: ShareItem, names: ShareNames) {
        val item = item(id) ?: was
        unresolved = unresolved + (id to Unresolved(item.expect, item, names))
    }

    private companion object {
        const val ON = "on"
        const val OFF = "off"
        const val SWITCHED_OFF = "not_on_this_server_yet"
        const val NOBODY = "Someone"
        val NO_ANSWER = ShareNotice(ShareApiErrorKind.NoAnswer, RemapShare.NO_ANSWER)
    }
}
