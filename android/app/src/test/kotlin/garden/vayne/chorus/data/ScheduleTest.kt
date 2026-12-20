package garden.vayne.chorus.data

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class ScheduleTest {
    @Test fun android_time_rules_renewal_timezone_bound() {
        val saved = mutableMapOf<String, String>()
        val fields = JSONObject().put("timezone", "America/New_York")
        val now = 1728000000000L
        val writes = mutableListOf<JSONObject>()
        fun run(ready: Boolean, at: Long = now, account: String = "a") =
            Schedule(saved::get, { k, v -> saved[k] = v }).check(account, ready, fields, at) { writes.add(it) }
        run(false)
        assertTrue(saved.isEmpty())
        run(true)
        val rules = writes.single().getJSONObject("time_rules")
        assertEquals("America/New_York", rules.getString("tz"))
        assertTrue(rules.getJSONArray("transitions").length() >= 5)
        val transitions = rules.getJSONArray("transitions")
        assertTrue((0 until transitions.length()).any {
            val change = transitions.getJSONArray(it)
            change.getLong(0) == java.time.Instant.parse("2024-11-03T06:00:00Z").toEpochMilli() &&
                change.getInt(1) == -300
        })
        assertEquals(86399999L, run(true, now + 1))
        fields.put("timezone", "Bad/Zone")
        run(true)
        assertEquals(86399999L, run(true, now + 1))
        fields.put("timezone", "Asia/Manila")
        run(true)
        run(true, account = "b")
        assertEquals(3, writes.size)
        assertEquals("Asia/Manila", writes.last().getJSONObject("time_rules").getString("tz"))
    }

    @Test fun failedWriteBacksOffAcrossRestart() {
        val saved = mutableMapOf<String, String>()
        fun restart() = Schedule(saved::get, { k, v -> saved[k] = v })
        val now = 1728000000000L
        var writes = 0
        restart().check("a", true, null, now) { writes++; error("storage error") }
        restart().check("a", true, null, now + 86399999) { writes++ }
        assertEquals(1, writes)
        restart().check("a", true, null, now + 86400000) { writes++ }
        assertEquals(2, writes)
    }
}
