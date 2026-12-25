package garden.vayne.chorus.data

import org.json.JSONArray

/** One local message the server asked this device to send later (D-076). */
data class HeldMessage(val opId: String, val messageId: String, val until: Long)

object HeldMessages {
    fun parse(json: String): List<HeldMessage> {
        val rows = JSONArray(json)
        return (0 until rows.length()).mapNotNull { index ->
            val row = rows.optJSONObject(index) ?: return@mapNotNull null
            val op = row.optString("id")
            val entity = if (row.isNull("entity_id")) "" else row.optString("entity_id")
            if (op.isBlank() || entity.isBlank() || !row.has("until")) null
            else HeldMessage(op, entity, row.getLong("until"))
        }.sortedWith(compareBy<HeldMessage> { it.until }.thenBy { it.opId })
    }

    /** When to wake for the soonest op the server asked for later, a message or not (an answer to a held change
     * names no entity); null when nothing waits. */
    fun nextWakeAt(json: String): Long? {
        val rows = JSONArray(json)
        return (0 until rows.length()).mapNotNull { rows.optJSONObject(it) }
            .filter { it.has("until") }.minOfOrNull { it.getLong("until") }
    }

    /**
     * Whether a bounded background sync may release its socket: core is [settled] (no catch-up,
     * check, repair or restore copy left, D-467) and nothing on this connection can move what is still
     * [pending] ([deferred], from core): slow mode, a paused review, an op another connection must take.
     */
    fun caughtUp(settled: Boolean, pending: ULong, deferred: ULong): Boolean = settled && pending == deferred
}
