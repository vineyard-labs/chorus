package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.chorus_ffi.CoreReplica
import java.io.File

/**
 * A lost chat is kept and hidden, never deleted (D-453, SYNC §6.5): the cases shared with Rust and web
 * (fixtures/sync/access.json) over the replica database. Every step is saved as `Store.save` does, and every
 * `open` is a new replica made from what the file holds, as `Chorus` makes it.
 */
class LostChatTest {
    @get:Rule val tmp = TemporaryFolder()

    private val fixture = JSONObject(File(System.getProperty("chorus.fixtures"), "sync/access.json").readText())

    private fun objects(a: JSONArray) = (0 until a.length()).map(a::getJSONObject)

    /** One text for equal JSON, whatever the order of its keys. */
    private fun plain(v: Any?): String = when (v) {
        is JSONObject -> v.keySet().sorted().joinToString(prefix = "{", postfix = "}") { "${JSONObject.quote(it)}:${plain(v.get(it))}" }
        is JSONArray -> (0 until v.length()).joinToString(prefix = "[", postfix = "]") { plain(v.get(it)) }
        is String -> JSONObject.quote(v)
        else -> v.toString()
    }

    private fun reopen(f: RoomFile): CoreReplica = CoreReplica.restoreRecords(
        fixture.getString("device_id"), fixture.getInt("node").toUInt(), f.value("meta").orEmpty(), f.opsJson(), f.value("hlc").orEmpty(),
    ).also { it.setCaps(fixture.getJSONArray("caps").toString()) }

    private fun save(f: RoomFile, r: CoreReplica) {
        val packet = RecordPacket.parse(r.takeRecordChanges())
        f.inTransaction {
            for (row in packet.rows) f.putOp(row.id, row.json)
            f.deleteOps(packet.removed)
            packet.meta?.let { f.putValue("meta", it) }
            f.putValue("hlc", packet.hlc)
        }
    }

    private fun shown(r: CoreReplica): List<String> {
        val messages = JSONObject(r.projection()).getJSONObject("rows").optJSONObject("message") ?: return emptyList()
        return messages.keySet().mapNotNull { messages.getJSONObject(it).getJSONObject("fields").opt("text") as? String }.sorted()
    }

    /** Do what [step] says; the frames the core wants sent, if it was asked for any. */
    private fun act(r: CoreReplica, step: JSONObject): List<String>? {
        step.optJSONObject("open")?.optJSONObject("clock")?.let { r.connect(it.toString(), "t") }
        if (step.has("closed")) r.disconnect()
        step.optJSONObject("frame")?.let { return ReplicaKit.strings(r.onFrameRecords(it.toString(), step.getLong("now"))) }
        val new = step.optJSONObject("create") ?: return null
        val random = step.getJSONArray("random").let { a -> ByteArray(a.length()) { a.getInt(it).toByte() } }
        val made = JSONObject(r.createRecords(new.toString(), step.getJSONObject("device").toString(), random))
        return ReplicaKit.strings(made.getJSONArray("frames").toString())
    }

    @Test fun aLostChatIsKeptAndHiddenAndComesBack() {
        objects(fixture.getJSONArray("cases")).forEachIndexed { n, case ->
            RoomFile.create(tmp.newFolder("c$n"), 4).use { f ->
                var r = reopen(f)
                objects(case.getJSONArray("steps")).forEachIndexed { i, step ->
                    val at = "${case.getString("name")}, step $i"
                    if (step.optJSONObject("open")?.optBoolean("again") == true) {
                        r.close()
                        r = reopen(f)
                    }
                    act(r, step)?.let { out ->
                        assertEquals(at, plain(step.getJSONArray("out")), plain(JSONArray(out.map(::JSONObject))))
                    }
                    save(f, r)
                    step.optJSONObject("check")?.let { check ->
                        assertEquals(at, texts(check.getJSONArray("shown")), shown(r))
                        val stored = JSONObject().also { o -> f.ops().forEach { (id, json) -> o.put(id, JSONObject(json).opt("seq") ?: JSONObject.NULL) } }
                        assertEquals(at, plain(check.getJSONObject("stored")), plain(stored))
                        assertEquals(at, plain(check.getJSONObject("lost")), plain(JSONObject(r.lostChats())))
                    }
                }
                r.close()
                // all of it is in the tables a sign-out and an erase clear (`Store.wipe`, `Erase`)
                assertTrue(f.values().map { it.first }.all { it == "meta" || it == "hlc" })
            }
        }
    }

    private fun texts(a: JSONArray) = (0 until a.length()).map(a::getString)
}
