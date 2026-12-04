package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject
import uniffi.chorus_ffi.CoreReplica

/** A phone enrolled as device d1 (node 10) of account a1, subscribed to [SPACE], with the real core. */
internal object ReplicaKit {
    const val ME = "0192f8c2-0000-7000-8000-0000000000a1"
    const val OTHER = "0192f8c2-0000-7000-8000-0000000000a2"
    const val SPACE = "space:0192f8c2-0000-7000-8000-0000000000d1"
    const val CHANNEL = "0192f8c2-0000-7000-8000-0000000000c1"
    const val DEVICE = "d1"
    val NODE = 10u

    fun meta(epoch: String = "e1", cursors: Map<String, Int> = mapOf(SPACE to 0)): String = JSONObject().put("epoch", epoch)
        .put("scopes", JSONArray(cursors.keys.toList())).put("cursors", JSONObject(cursors)).put("account", ME).toString()

    fun welcome(epoch: String, reconcile: Boolean, scopes: List<String> = listOf(SPACE)): String = JSONObject().put("t", "welcome")
        .put("server_time", 5_000).put("epoch", epoch).put("account_id", ME).put("offset_ms", 0).put("scopes", JSONArray(scopes))
        .put("max_seq", JSONObject()).put("reconcile", reconcile).put("core_min", "0.0.0").toString()

    const val CLOCK = """{"wall":5000}"""

    fun send(n: Int, text: String = "m$n"): String = JSONObject().put("kind", "message.send").put("scope", SPACE)
        .put("entity_id", "0192f8c2-0000-7000-8000-0000000000e$n")
        .put("payload", JSONObject().put("channel_id", CHANNEL).put("text", text).put("authors", JSONArray()))
        .put("member_id", JSONObject.NULL).put("user_time", JSONObject.NULL).toString()

    /** An op device `dev-n` of [author] wrote, confirmed by the server at [seq], as a page carries it. */
    fun remoteOp(n: Int, author: String, seq: Int, text: String = "m$n"): JSONObject =
        CoreReplica.restore("dev-$n", n.toUInt(), "", "", "").use { r ->
            JSONObject(r.create(send(n, text), """{"now":${1000 + n}}""", ByteArray(10) { n.toByte() })).getJSONObject("op")
                .put("seq", seq).put("account_id", author).put("device_id", "dev-$n").put("received_at", 1000 + n).put("occurred_at", 1000 + n)
        }

    fun page(scope: String, to: Int, vararg records: String): String = """{"t":"ops","scope":"$scope","ops":[${records.joinToString(",")}],"to":$to}"""

    /** Wire strings out of a record-contract frame list. */
    fun strings(frames: String): List<String> = JSONArray(frames).let { a -> (0 until a.length()).map(a::getString) }
}
