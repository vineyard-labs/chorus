package garden.vayne.chorus.data

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.json.JSONObject

internal data class ShareNotice(val kind: ShareApiErrorKind, val message: String)
internal data class ShareNames(val from: String, val to: String)
internal data class OtherShare(val item: ShareItem, val names: ShareNames)

/** The share drawer that is open: what it is about, and who is chosen in it. */
internal class ShareDrawer(val id: String, val names: ShareNames, item: ShareItem?) {
    var audience by mutableStateOf(sharedWith(item) ?: Audience("friends"))
    private var seen = item?.expect

    /** Another revision came (saved, a conflict, a check): show who it is shared with now. */
    fun follow(item: ShareItem?) {
        if (seen == item?.expect) return
        seen = item?.expect
        sharedWith(item)?.let { audience = it }
    }

    private fun sharedWith(item: ShareItem?): Audience? = item?.audience?.takeIf { it.mode != "private" }
}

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

    /** A write without an answer: the revision it was sent over, what it was about, and whether Check again has
     * since found nothing that settles it. */
    private data class Unresolved(val expect: String, val item: ShareItem, val names: ShareNames, val checked: Boolean = false)

    /** "off": the server says sharing is switched off; null: it could not be asked. Neither offers sharing. */
    var mode by mutableStateOf<String?>(null)
        private set
    private var items by mutableStateOf(emptyMap<String, ShareItem>())
    private var unresolved by mutableStateOf(emptyMap<String, Unresolved>())
    private var notices by mutableStateOf(emptyMap<String, ShareNotice>())
    private var working by mutableStateOf(emptyMap<String, Busy>())

    /** Counts every list taken in and every write that starts or ends. A list asked for before one of them may
     * be older than what we know, in whatever order the answers come: it is asked for again. */
    private var news = 0
    private var reading = false
    private var again = false
    private var opened = false
    private var live = false

    /** Each remap as it was when the server was last asked, and those with a change not yet taken. */
    private val asked = mutableMapOf<String, Boolean>()
    private val changing = mutableSetOf<String>()

    /** Here and not in the screen: switching between light and dark, or turning the phone, makes the screen anew. */
    var drawer by mutableStateOf<ShareDrawer?>(null)
        private set

    fun openDrawer(id: String, names: ShareNames) { drawer = ShareDrawer(id, names, item(id)) }

    /** What the drawer said goes, what nobody answered stays. */
    fun closeDrawer() {
        drawer?.let { notices = notices - it.id }
        drawer = null
    }

    fun item(id: String): ShareItem? = items[id] ?: unresolved[id]?.item
    fun isUnresolved(id: String) = id in unresolved
    fun busy(id: String): Busy? = working[id]
    fun notice(id: String): ShareNotice? = notices[id] ?: unresolved[id]?.let { if (it.checked) STILL_UNSURE else NO_ANSWER }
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

    /** Whether to ask now ([refresh]): when the page opens, when the connection comes up and the server could
     * not be asked before, and again once the server has a remap made, reversed or applied again here (that
     * counts as opening it anew). Until then its answer would be from before the change. */
    fun observe(remaps: List<JSONObject>, live: Boolean): Boolean {
        var due = !opened || (live && !this.live && mode == null)
        this.live = live
        for (r in remaps) {
            val id = r.getString("id")
            if (r.optBoolean("pending")) changing += id
            else if (id in changing || (opened && asked[id] != r.optBoolean("reversed"))) {
                if (live) due = true else changing += id
            }
        }
        // one that is gone from here may be gone from the server too, and its names with it
        val gone = (asked.keys + changing) - remaps.map { it.getString("id") }.toSet()
        if (gone.isNotEmpty() && live) due = true
        if (!due) return false
        opened = true
        asked -= gone
        changing -= gone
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
                val at = news
                val res = RemapShare.fetch(online(), call)
                when {
                    at != news -> again = true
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
        val res = try {
            var at: Int
            var read: ShareApiResult<ShareListResponse>
            do {
                at = news
                read = RemapShare.fetch(online(), call)
                if (busy(id) != Busy.Check) return // a Stop since then knows better
            } while (at != news)
            read
        } finally {
            done(id, Busy.Check)
        }
        when (res) {
            is ShareApiResult.Err -> {
                if (res.code == SWITCHED_OFF) mode = OFF
                notices = notices + (id to ShareNotice(res.kind, res.message))
            }
            is ShareApiResult.Ok -> {
                accept(res.data)
                val open = unresolved[id]
                if (open != null) unresolved = unresolved + (id to open.copy(checked = true))
                notices = if (open != null || id in items) notices - id else notices + (id to NO_ANSWER)
            }
        }
    }

    private fun done(id: String, what: Busy) { if (busy(id) == what) working = working - id }

    private fun accept(list: ShareListResponse) {
        news++
        mode = list.mode
        items = list.items.associateBy { it.remapId }
        list.items.forEach(::settle)
        // what the server does not list it has not got: Stop stays for an open write, but nothing it was about
        notices = notices.filterKeys { it in items }
        unresolved = unresolved.mapValues { (id, open) ->
            if (id in items) open
            else open.copy(item = ShareItem(id, "off", open.expect, null, "none", false, null), names = ShareNames(NOBODY, NOBODY))
        }
    }

    /** What [item] says ends an unresolved write only when its revision is another one. While it is on, the
     * names are the server's: none for a member who is gone. */
    private fun settle(item: ShareItem) {
        val open = unresolved[item.remapId] ?: return
        if (open.expect != item.expect) unresolved = unresolved - item.remapId
        else if (item.state == "on") {
            val names = ShareNames(item.fromName ?: NOBODY, item.toName ?: NOBODY)
            unresolved = unresolved + (item.remapId to open.copy(item = item, names = names))
        }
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
        news++
        var res: ShareApiResult<ShareItem>? = null
        try {
            res = send(was)
        } finally {
            news++
            done(id, what)
            // the screen went away mid-write: whether it arrived is as open as without an answer
            if (res == null) unanswered(id, what, was, names)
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
                if (res.code == NOT_FOUND) {
                    items = items - id
                    unresolved = unresolved - id
                }
                // nor is it open when a list read meanwhile does not have it
                if (res.kind == ShareApiErrorKind.NoAnswer && item(id) != null) unanswered(id, what, was, names)
                else notices = notices + (id to ShareNotice(res.kind, res.message))
            }
        }
        return false
    }

    private fun unanswered(id: String, what: Busy, was: ShareItem, names: ShareNames) {
        val item = item(id) ?: return
        // another revision meanwhile: a Save over the old one is refused, and "off" says the Stop arrived
        if (item.expect != was.expect && (what == Busy.Save || item.state == "off")) return
        unresolved = unresolved + (id to Unresolved(item.expect, item, unresolved[id]?.names ?: names))
    }

    private companion object {
        const val ON = "on"
        const val OFF = "off"
        const val SWITCHED_OFF = "not_on_this_server_yet"
        const val NOT_FOUND = "not_found"
        const val NOBODY = "Someone"
        val NO_ANSWER = ShareNotice(ShareApiErrorKind.NoAnswer, RemapShare.NO_ANSWER)
        val STILL_UNSURE = ShareNotice(ShareApiErrorKind.NoAnswer, RemapShare.STILL_UNSURE)
    }
}
