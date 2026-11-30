package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.chorus_ffi.CoreReplica

/**
 * One device-side read rule (SYNC §6.5, Kimi r8–r10 finding 4): *Sync issues* on the phone
 * (`Chorus.refreshIssues`, which shows, copies and retries `CoreReplica.syncIssues()`) must not
 * show another account's restore copy the server refused for good. It was never confirmed, so the
 * phone may not show it anywhere (D-468 C); it stays in storage. This account's own refusal is
 * listed as before.
 */
class RefusedRestoreCopyTest {
    private val me = "0192f8c2-0000-7000-8000-0000000000a1"
    private val other = "0192f8c2-0000-7000-8000-0000000000a2"
    private val space = "space:0192f8c2-0000-7000-8000-0000000000d1"
    private val channel = "0192f8c2-0000-7000-8000-0000000000c1"

    private fun op(n: Int, author: String, seq: Int, text: String): JSONObject =
        CoreReplica.restore("dev-$n", n.toUInt(), "", "", "").use { r ->
            val made = JSONObject(r.create(
                JSONObject().put("kind", "message.send").put("scope", space)
                    .put("entity_id", "0192f8c2-0000-7000-8000-0000000000e$n")
                    .put("payload", JSONObject().put("channel_id", channel).put("text", text).put("authors", JSONArray()))
                    .toString(),
                """{"now":${1000 + n}}""", ByteArray(10) { n.toByte() })).getJSONObject("op")
            made.put("seq", seq).put("account_id", author).put("device_id", "dev-$n")
                .put("received_at", 1000 + n).put("occurred_at", 1000 + n)
        }

    private fun welcome(epoch: String, reconcile: Boolean) = JSONObject().put("t", "welcome").put("server_time", 5_000)
        .put("epoch", epoch).put("account_id", me).put("offset_ms", 0).put("scopes", JSONArray(listOf(space)))
        .put("max_seq", JSONObject()).put("reconcile", reconcile).put("core_min", "0.0.0").toString()

    @Test fun aRefusedRestoreCopyOfAnotherAccountIsNotInSyncIssues() {
        val u = op(1, other, 1, "another account's words")
        val o = op(2, me, 2, "mine")
        val meta = JSONObject().put("epoch", "e1").put("scopes", JSONArray(listOf(space)))
            .put("cursors", JSONObject().put(space, 2)).put("account", me).toString()
        CoreReplica.restore("dev-2", 2U, meta, JSONArray(listOf(u, o)).toString(), "").use { r ->
            r.connect("""{"wall":5000}""", "tok")
            val out = JSONArray(r.onFrame(welcome("e2", true), 5_000))
            val push = (0 until out.length()).map(out::getJSONObject).first { it.optString("t") == "push" && it.optBoolean("restore") }
            val refused = JSONArray((0 until push.getJSONArray("ops").length()).map { i ->
                val id = push.getJSONArray("ops").getJSONObject(i).getString("id")
                JSONObject().put("id", id).put("error", JSONObject().put("code", "forbidden").put("message", "not yours to restore").put("retry", false))
            })
            r.onFrame(JSONObject().put("t", "ack").put("batch", push.getString("batch")).put("results", refused).toString(), 5_001)
            val issues = JSONArray(r.syncIssues())
            val ids = (0 until issues.length()).map { issues.getJSONObject(it).getString("id") }
            assertTrue("this account's own refusal is listed: $ids", o.getString("id") in ids)
            assertFalse("another account's refused copy is not: $ids", u.getString("id") in ids)
            assertFalse(issues.toString().contains("another account's words"))
            assertEquals("unknown", r.opStatus(u.getString("id")))
            assertFalse(r.projection().contains(u.getString("entity_id")))
            assertEquals("[]", r.revisions(u.getString("entity_id")))
            // hidden, not deleted: nothing asks storage to remove it
            val removed = JSONObject(r.takeChanges()).optJSONArray("removed") ?: JSONArray()
            assertFalse(removed.toString().contains(u.getString("id")))
        }
    }
}
