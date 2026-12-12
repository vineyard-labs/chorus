package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.chorus_ffi.CoreReplica
import java.io.File

/**
 * IDENTITY §11.2, the upgrade recovery: the state an older build saved after the server refused it
 * `upgrade_required`, put in the replica database as `Store.save` writes it and reopened as `Chorus` opens it.
 * The cases are shared with Rust and web (fixtures/upgrade_recovery/).
 */
class UpgradeRecoveryTest {
    @get:Rule val tmp = TemporaryFolder()

    private val fixture = JSONObject(File(System.getProperty("chorus.fixtures"), "upgrade_recovery/saved_by_60da0ba6.json").readText())
    private val saved = fixture.getJSONObject("saved")
    private val rows: Map<String, String> = objects(saved.getJSONArray("rows")).associate { it.getString("id") to it.getString("json") }

    private fun objects(a: JSONArray) = (0 until a.length()).map(a::getJSONObject)
    private fun texts(a: JSONArray) = (0 until a.length()).map(a::getString)

    /** The op's own fields; what only the server stamps is null or absent. */
    private fun written(o: JSONObject): String = JSONObject().also { out ->
        o.keySet().sorted().filter { !o.isNull(it) }.forEach { out.put(it, o.get(it)) }
    }.toString()

    @Test fun whatAnOlderBuildWasRefusedIsSentOnceTheNeedsAreMet() {
        objects(fixture.getJSONArray("cases")).forEachIndexed { n, case ->
            val name = case.getString("name")
            RoomFile.create(tmp.newFolder("c$n"), 2).use { f ->
                f.inTransaction {
                    rows.forEach(f::putOp)
                    f.putValue("meta", saved.getString("meta"))
                    f.putValue("hlc", saved.getString("hlc"))
                }
                CoreReplica.restoreRecords("d1", 10u, f.value("meta").orEmpty(), f.opsJson(), f.value("hlc").orEmpty()).use { r ->
                    r.setCaps(case.getJSONArray("caps").toString())
                    r.connect("""{"wall":$NOW}""", "tok")
                    val frames = ArrayDeque(ReplicaKit.strings(r.onFrameRecords(case.getJSONObject("welcome").toString(), NOW)))
                    val pushed = mutableListOf<JSONObject>()
                    while (frames.isNotEmpty()) {
                        val frame = JSONObject(frames.removeFirst())
                        if (frame.getString("t") != "push") continue
                        val results = JSONArray()
                        for (o in objects(frame.getJSONArray("ops"))) {
                            pushed += o
                            results.put(JSONObject().put("id", o.getString("id")).put("seq", 100 + pushed.size)
                                .put("occurred_at", o.getLong("device_at")).put("received_at", NOW).put("error", JSONObject.NULL))
                        }
                        val ack = JSONObject().put("t", "ack").put("batch", frame.getString("batch")).put("results", results)
                        frames += ReplicaKit.strings(r.onFrameRecords(ack.toString(), NOW))
                    }
                    assertEquals(name, texts(case.getJSONArray("pushed")), pushed.map { it.getString("id") })
                    for (o in pushed) assertEquals(name, written(JSONObject(rows.getValue(o.getString("id")))), written(o))
                    assertEquals(name, texts(case.getJSONArray("issues")), objects(JSONArray(r.syncIssues())).map { it.getString("id") })
                }
            }
        }
    }

    private companion object { const val NOW = 1_765_600_000_000L }
}
