package garden.vayne.chorus.data

import java.net.URLEncoder
import kotlinx.coroutines.CancellationException
import org.json.JSONObject

/** One row from `GET /remaps/sharing`, `PUT /remaps/{id}/sharing`, or `DELETE /remaps/{id}/sharing` (I3x A4). */
data class ShareItem(
    val remapId: String,
    val state: String,
    val expect: String,
    val audience: Audience?,
    val readers: String,
    val canShare: Boolean,
    val reason: String?,
    /** The two members as the server names them while it is on. */
    val fromName: String? = null,
    val toName: String? = null,
)

/** Response of `GET /remaps/sharing` (I3x A4, M6). */
data class ShareListResponse(
    val mode: String,
    val items: List<ShareItem>,
)

enum class ShareApiErrorKind { Offline, NoAnswer, Conflict, Error }

sealed class ShareApiResult<out T> {
    data class Ok<T>(val data: T) : ShareApiResult<T>()
    data class Err(
        val kind: ShareApiErrorKind,
        val message: String,
        val status: Int = 0,
        val code: String = "",
        val item: ShareItem? = null,
    ) : ShareApiResult<Nothing>()
}

/**
 * Owner's remap sharing client and exact A13 copy (matches `fixtures/remap_share_copy.json` identically).
 * Tested directly against the fixture in `RemapShareTest`.
 */
object RemapShare {
    // list
    const val SHARE_BUTTON = "Share…"
    const val SHARING_BUTTON = "Sharing…"
    const val SHARED_WITH = "Shared with {audience}"
    const val OTHER_HEADING = "Other shared remaps"
    const val STOP_BUTTON = "Stop sharing"

    // sheet
    const val SHEET_TITLE = "Share this remap"
    val FIVE_LINES = listOf(
        "The people you choose see {to} instead of {from} on messages, posts and fronting. Only the name, no picture.",
        "It works for people who can open both profiles and may see {to} fronting.",
        "They all see it at the same time, after the longest of your sharing delays.",
        "They can tell that {from} became {to}. In a group, others may still see {from}.",
        "Archiving {from} or {to}, or reversing the remap, stops sharing.",
    )
    const val AUDIENCE_LABEL = "Who can see it"
    const val SAVE_BUTTON = "Save"
    const val SAVED = "Sharing saved."
    const val READERS_NONE = "Nobody you chose can see it yet. Check who can open {from}’s and {to}’s profiles."

    // stop
    const val STOP_TITLE = "Stop sharing?"
    const val STOP_BODY = "They see {from} again. An app that is open may show {to} until it loads again. Notifications they already got don’t change."
    const val STOP_CONFIRM = "Stop sharing"
    const val STOP_CANCEL = "Cancel"
    const val STOPPED = "Sharing stopped."

    // errors
    const val OFFLINE_SHARE = "You’re offline. Connect to share this."
    const val OFFLINE_STOP = "You’re offline. They keep seeing {to} until you connect and stop sharing."
    const val NO_ANSWER = "The server didn’t answer. This may not have been saved."
    const val STILL_UNSURE = "Still not sure this was saved. You can check again or stop sharing."
    const val CHECK_AGAIN = "Check again"

    // companions
    const val ARCHIVE_NOTE = "If you share {from}’s remap with friends, that stops. Unarchiving {from} doesn’t start it again."
    const val REVERSE_NOTE = "If you share this remap, sharing stops."
    const val APPLY_AGAIN_NOTE = "It isn’t shared again by itself."
    const val PREVIEW_NOTE = "You can share it afterwards on the Remap page."

    /** Both braces escaped: Android's regex engine refuses a bare `}`, the PC's takes it (`scripts/test_kotlin_regex.py`). */
    private val PLACE = Regex("\\{(\\w+)\\}")

    fun fillCopy(template: String, vars: Map<String, String>): String =
        PLACE.replace(template) { m -> vars[m.groupValues[1]] ?: m.value }

    fun shareFiveLines(from: String, to: String): List<String> =
        FIVE_LINES.map { fillCopy(it, mapOf("from" to from, "to" to to)) }

    fun sharedWithLine(audience: Audience?, bucketNames: Map<String, String> = emptyMap()): String {
        val label = audience?.label(bucketNames) ?: "Only us"
        return fillCopy(SHARED_WITH, mapOf("audience" to label))
    }

    fun readersNoneNote(from: String, to: String): String =
        fillCopy(READERS_NONE, mapOf("from" to from, "to" to to))

    fun stopBody(from: String, to: String): String =
        fillCopy(STOP_BODY, mapOf("from" to from, "to" to to))

    fun offlineStopNote(to: String): String =
        fillCopy(OFFLINE_STOP, mapOf("to" to to))

    fun archiveShareNote(from: String): String =
        fillCopy(ARCHIVE_NOTE, mapOf("from" to from))

    /** One-to-one remap in effect (not reversed, started, no end date, recreated/replaced, past=heirs). */
    fun oneToOneRemap(row: JSONObject, now: Long = System.currentTimeMillis()): Pair<String, String>? {
        if (row.optBoolean("reversed")) return null
        if (!row.isNull("until_at")) return null
        if (row.optLong("effective_at", Long.MAX_VALUE) > now) return null
        val entries = row.optJSONArray("entries") ?: return null
        if (entries.length() != 1) return null
        val e = entries.optJSONObject(0) ?: return null
        val mode = e.optString("mode")
        if (mode != "recreated" && mode != "replaced") return null
        if (e.optString("past") != "heirs") return null
        val from = e.optJSONArray("from") ?: return null
        val to = e.optJSONArray("to") ?: return null
        if (from.length() != 1 || to.length() != 1) return null
        val f = from.optString(0)
        val t = to.optString(0)
        if (f.isBlank() || t.isBlank() || f == t) return null
        return f to t
    }

    /** A13 / M4: archive note only when this device's lineage has a one-to-one remap in effect naming the member. */
    fun archiveRemapShareNote(
        remaps: List<JSONObject>,
        memberId: String,
        name: String,
        now: Long = System.currentTimeMillis(),
    ): String? {
        val hit = remaps.any { row ->
            val pair = oneToOneRemap(row, now)
            pair != null && (pair.first == memberId || pair.second == memberId)
        }
        return if (hit) archiveShareNote(name) else null
    }

    /** Archiving [name] asks first, with the sharing note where it applies. When this device's remaps can't be read
     * nobody can say whether sharing stops, so it says what went wrong ([failed]) and does not [ask]. */
    suspend fun beforeArchive(
        remaps: suspend () -> List<JSONObject>,
        memberId: String,
        name: String,
        failed: (String) -> Unit,
        ask: (note: String?) -> Unit,
    ) {
        val note = try {
            archiveRemapShareNote(remaps(), memberId, name)
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            return failed(e.message ?: e.toString())
        }
        ask(note)
    }

    /** A13: preview note only for a settled one-to-one remap with no end date and past=heirs. */
    internal fun isOneToOnePreview(preview: RemapPreview): Boolean = isOneToOnePreviewJson(preview.result)

    internal fun isOneToOnePreviewJson(result: JSONObject): Boolean {
        if (!result.optBoolean("settled")) return false
        if (!result.isNull("bounded")) return false
        val members = result.optJSONArray("members") ?: return false
        if (members.length() != 1) return false
        val m = members.optJSONObject(0) ?: return false
        val mode = m.optString("mode")
        if (mode != "recreated" && mode != "replaced") return false
        if (m.optString("past") != "heirs") return false
        val from = m.optJSONArray("from") ?: return false
        val to = m.optJSONArray("to") ?: return false
        if (from.length() != 1 || to.length() != 1) return false
        val f = from.optString(0)
        val t = to.optString(0)
        return f.isNotBlank() && t.isNotBlank() && f != t
    }

    fun parseItem(j: JSONObject): ShareItem? {
        val remapId = j.optString("remap_id").takeIf { j.has("remap_id") && !j.isNull("remap_id") && it.isNotEmpty() }
            ?: return null
        val state = j.optString("state").takeIf { it == "on" || it == "off" } ?: "off"
        val expect = j.optString("expect")
        val audience = if (!j.has("audience") || j.isNull("audience")) null else ProfileAudience.of(j.opt("audience"))
        val readers = if (j.optString("readers") == "some") "some" else "none"
        val canShare = j.optBoolean("can_share")
        val reason = j.optString("reason").takeIf { j.has("reason") && !j.isNull("reason") && it.isNotBlank() }
        fun name(key: String) = j.optString(key).takeIf { !j.isNull(key) && it.isNotBlank() }
        return ShareItem(remapId, state, expect, audience, readers, canShare, reason, name("from_name"), name("to_name"))
    }

    fun parseList(j: JSONObject): ShareListResponse? {
        val mode = j.optString("mode").takeIf { it == "on" || it == "off" } ?: return null
        val arr = j.optJSONArray("items") ?: return null
        val items = (0 until arr.length()).mapNotNull { i -> arr.optJSONObject(i)?.let(::parseItem) }
        return ShareListResponse(mode, items)
    }

    private fun encodeId(remapId: String): String = URLEncoder.encode(remapId, "UTF-8")

    private fun apiErrToResult(e: ApiException): ShareApiResult.Err {
        val conflictItem = if (e.status == 409) e.body?.optJSONObject("item")?.let(::parseItem) else null
        if (e.status == 409 && conflictItem != null) {
            return ShareApiResult.Err(
                kind = ShareApiErrorKind.Conflict,
                message = e.message?.ifBlank { null } ?: "This was changed on another device. Here is how it is now.",
                status = 409,
                code = e.code.ifBlank { "sharing_changed" },
                item = conflictItem,
            )
        }
        val msg = e.message?.ifBlank { null }
        if (e.status >= 500 && e.status != 503 && (msg == null || msg == "HTTP ${e.status}")) {
            return ShareApiResult.Err(ShareApiErrorKind.NoAnswer, NO_ANSWER, e.status, e.code)
        }
        return ShareApiResult.Err(ShareApiErrorKind.Error, msg ?: "HTTP ${e.status}", e.status, e.code)
    }

    /** `GET /remaps/sharing` (M6: asked once when the Remap page opens). */
    suspend fun fetch(
        online: Boolean,
        call: suspend (method: String, path: String, body: JSONObject?) -> JSONObject,
    ): ShareApiResult<ShareListResponse> {
        if (!online) return ShareApiResult.Err(ShareApiErrorKind.Offline, OFFLINE_SHARE)
        return try {
            val res = parseList(call("GET", "/remaps/sharing", null))
            if (res == null) ShareApiResult.Err(ShareApiErrorKind.NoAnswer, NO_ANSWER)
            else ShareApiResult.Ok(res)
        } catch (e: CancellationException) {
            throw e
        } catch (e: ApiException) {
            apiErrToResult(e)
        } catch (_: Exception) {
            ShareApiResult.Err(ShareApiErrorKind.NoAnswer, NO_ANSWER)
        }
    }

    /** `PUT /remaps/{id}/sharing` (A3/A4: sends `expect` and `audience`). */
    suspend fun put(
        remapId: String,
        expect: String,
        audience: Audience,
        online: Boolean,
        call: suspend (method: String, path: String, body: JSONObject?) -> JSONObject,
    ): ShareApiResult<ShareItem> {
        if (!online) return ShareApiResult.Err(ShareApiErrorKind.Offline, OFFLINE_SHARE)
        val payload = JSONObject()
            .put("expect", expect)
            .put("audience", audience.toJson())
        return try {
            val item = parseItem(call("PUT", "/remaps/${encodeId(remapId)}/sharing", payload))
            if (item == null) ShareApiResult.Err(ShareApiErrorKind.NoAnswer, NO_ANSWER)
            else ShareApiResult.Ok(item)
        } catch (e: CancellationException) {
            throw e
        } catch (e: ApiException) {
            apiErrToResult(e)
        } catch (_: Exception) {
            ShareApiResult.Err(ShareApiErrorKind.NoAnswer, NO_ANSWER)
        }
    }

    /** `DELETE /remaps/{id}/sharing` (A3: no `expect`; Stop always wins). */
    suspend fun delete(
        remapId: String,
        toName: String,
        online: Boolean,
        call: suspend (method: String, path: String, body: JSONObject?) -> JSONObject,
    ): ShareApiResult<ShareItem> {
        if (!online) return ShareApiResult.Err(ShareApiErrorKind.Offline, offlineStopNote(toName))
        return try {
            val item = parseItem(call("DELETE", "/remaps/${encodeId(remapId)}/sharing", null))
            if (item == null) ShareApiResult.Err(ShareApiErrorKind.NoAnswer, NO_ANSWER)
            else ShareApiResult.Ok(item)
        } catch (e: CancellationException) {
            throw e
        } catch (e: ApiException) {
            apiErrToResult(e)
        } catch (_: Exception) {
            ShareApiResult.Err(ShareApiErrorKind.NoAnswer, NO_ANSWER)
        }
    }
}
