package garden.vayne.chorus.data

import java.time.Instant
import java.time.ZoneId
import org.json.JSONArray
import org.json.JSONObject
import uniffi.chorus_ffi.maybeRenewTimeRules

/** Called on the replica dispatcher. Core chooses coverage, validates and binds the patch. */
internal class Schedule(private val read: (String) -> String?, private val save: (String, String) -> Unit,
    private val clear: (String) -> Unit = {}) {
    private val attempts = mutableMapOf<String, JSONObject>()
    private val day = 86_400_000L

    fun check(account: String, ready: Boolean, fields: JSONObject?, now: Long, write: (JSONObject) -> Unit): Long {
        if (!ready) return day
        val key = "schedule:$account"
        val zone = fields?.opt("timezone") as? String ?: "Etc/UTC"
        val old = fields?.optJSONObject("time_rules")
        val clock = old?.opt("tz_clock") as? String
        val last = attempts[key] ?: runCatching { read(key)?.let { JSONObject(it) } }.getOrNull()
        if (last != null && last.optString("zone") == zone && last.opt("clock") == clock) {
            val retry = last.optLong("retry") - now
            if (last.has("until") && old?.optString("tz") == zone && old.optLong("covered_until") >= last.getLong("until")) {
                attempts.remove(key)
                runCatching { clear(key) }
            } else if (retry > 0) return minOf(day, retry)
        }
        fun remember(until: Long? = null) {
            val attempt = JSONObject().put("zone", zone).put("clock", clock).put("retry", now + day).put("until", until)
            attempts[key] = attempt
            runCatching { save(key, attempt.toString()) }
        }
        return try {
            val input = JSONObject().put("now", now).put("timezone", fields?.opt("timezone")).put("time_rules", old)
            val plan = JSONObject(maybeRenewTimeRules(input.toString()))
            if (!plan.has("tz")) return plan.getLong("delay")
            val rules = ZoneId.of(plan.getString("tz")).rules
            var at = Instant.ofEpochMilli(plan.getLong("start"))
            val end = Instant.ofEpochMilli(plan.getLong("end"))
            val transitions = JSONArray()
            while (at < end) {
                transitions.put(JSONArray().put(at.toEpochMilli()).put(rules.getOffset(at).totalSeconds / 60))
                at = rules.nextTransition(at)?.instant ?: break
            }
            val result = JSONObject(maybeRenewTimeRules(input.put("transitions", transitions).toString()))
            val patch = result.getJSONObject("payload")
            remember(patch.getJSONObject("time_rules").getLong("covered_until"))
            write(patch)
            result.getLong("delay")
        } catch (_: Exception) {
            remember()
            day
        }
    }
}

internal class ScheduleGate {
    @Volatile var socket: Long? = null
        private set

    fun reset() { socket = null }
    fun caught(current: Long, scope: String?, accountScope: String) {
        if (scope == accountScope) socket = current
    }
    fun ready(current: Long, writable: Boolean) = current == socket && writable
}
