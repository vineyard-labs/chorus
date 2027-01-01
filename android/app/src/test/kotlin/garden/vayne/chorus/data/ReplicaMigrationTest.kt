package garden.vayne.chorus.data

import garden.vayne.chorus.data.ReplicaKit.CLOCK
import garden.vayne.chorus.data.ReplicaKit.DEVICE
import garden.vayne.chorus.data.ReplicaKit.NODE
import garden.vayne.chorus.data.ReplicaKit.OTHER
import garden.vayne.chorus.data.ReplicaKit.SPACE
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.chorus_ffi.CoreReplica

/**
 * Room 1 → 2 (D-488 phase 2C): the replica database moves to the core's record-aware contract without
 * touching a row. Version 1 data stays readable as it is (the record reader takes the old rows), an interrupted
 * upgrade leaves version 1 and every row, and nothing is dropped to get there.
 */
class ReplicaMigrationTest {
    @get:Rule val tmp = TemporaryFolder()

    @Test fun version2KeepsVersion1sTablesExactly() {
        val (v1, v2) = RoomSchemas.schema(1) to RoomSchemas.schema(2)
        assertEquals(2, v2.getInt("version"))
        assertEquals(RoomSchemas.tables(v1), RoomSchemas.tables(v2))
        assertEquals(v1.getJSONArray("entities").toString(), v2.getJSONArray("entities").toString())
        // same tables, same identity: Room's check after the step finds exactly what version 1 made
        assertEquals(v1.getString("identityHash"), v2.getString("identityHash"))
        assertEquals(1, MIGRATION_1_2.startVersion)
        assertEquals(2, MIGRATION_1_2.endVersion)
    }

    @Test fun aVersion1FileWithDataUpgradesWithEveryByteKept() {
        RoomFile.create(tmp.root, 1).use { f ->
            val local = writeVersion1Data(f)
            val (ops, values) = f.ops() to f.values()
            assertTrue(ops.size >= 2)

            f.upgrade(MIGRATION_1_2, 2)

            assertEquals(2, f.userVersion())
            assertEquals("the step touches nothing", emptyList<String>(), f.calls)
            assertEquals(ops, f.ops())
            assertEquals(values, f.values())
            // the old rows open through the record reader as they did through the old one
            val (old, records) = reopen(f)
            old.use { o ->
                records.use { r ->
                    assertEquals(o.projection(), r.projection())
                    assertEquals(o.pendingCount(), r.pendingCount())
                    assertEquals("pending", r.opStatus(local))
                    assertTrue(r.projection().contains("from another device"))
                }
            }
        }
    }

    @Test fun anInterruptedUpgradeLeavesVersion1AndItsRows() {
        RoomFile.create(tmp.root, 1).use { f ->
            writeVersion1Data(f)
            val (ops, values) = f.ops() to f.values()
            try {
                f.upgrade(MIGRATION_1_2, 2, failAfterStep = true)
                fail("the upgrade was meant to fail")
            } catch (e: IllegalStateException) {
                assertEquals("the upgrade was interrupted", e.message)
            }
            assertEquals(1, f.userVersion())
            assertEquals(ops, f.ops())
            assertEquals(values, f.values())
            // the next open tries again from the intact version 1
            f.upgrade(MIGRATION_1_2, 2)
            assertEquals(2, f.userVersion())
            assertEquals(ops, f.ops())
            reopen(f).let { (o, r) -> o.close(); r.use { assertNotNull(it.projection()) } }
        }
    }

    /** 3 → 4 (D-453) is only the fence: the tables and every row stay as they are. */
    @Test fun aVersion3FileIsFencedAt4WithEveryByteKept() {
        val (v3, v4) = RoomSchemas.schema(3) to RoomSchemas.schema(4)
        assertEquals(RoomSchemas.tables(v3), RoomSchemas.tables(v4))
        assertEquals(v3.getString("identityHash"), v4.getString("identityHash"))
        RoomFile.create(tmp.root, 3).use { f ->
            writeVersion1Data(f)
            val (ops, values) = f.ops() to f.values()
            f.upgrade(MIGRATION_3_4, 4)
            assertEquals(4, f.userVersion())
            assertEquals("the step touches nothing", emptyList<String>(), f.calls)
            assertEquals(ops, f.ops())
            assertEquals(values, f.values())
        }
    }

    /** An older Chorus must refuse the file, not drop it: no step leads down and nothing may be dropped to open it. */
    @Test fun noOlderChorusOpensTheFile() {
        for (step in listOf(MIGRATION_1_2, garden.vayne.chorus.data.seal.SealKeyMigration.MIGRATION_2_3, MIGRATION_3_4))
            assertEquals(step.startVersion + 1, step.endVersion)
        val store = java.io.File("src/main/kotlin/garden/vayne/chorus/data/Store.kt").readText()
        assertTrue("MIGRATION_3_4)" in store)
        assertTrue("fallbackTo" !in store)
    }

    /** What a version 1 phone holds: a confirmed op from another account, a local write not sent yet, the
     * metadata, the clock, the device record. Written the way version 1's `Store.save` wrote them. Returns
     * the local op's id. */
    private fun writeVersion1Data(f: RoomFile): String {
        f.putValue("device", """{"device_id":"$DEVICE"}""")
        CoreReplica.restore(DEVICE, NODE, ReplicaKit.meta(), "[]", "").use { r ->
            r.connect(CLOCK, "tok")
            r.onFrame(ReplicaKit.welcome("e1", false), 5_000)
            r.onFrame(ReplicaKit.page(SPACE, 3, ReplicaKit.remoteOp(3, OTHER, 3, "from another device").toString()), 5_001)
            oldSave(f, r.takeChanges())
            r.disconnect()
            val local = JSONObject(r.create(ReplicaKit.send(1), """{"now":6000}""", ByteArray(10) { 1 })).getJSONObject("op").getString("id")
            oldSave(f, r.takeChanges())
            return local
        }
    }

    /** Version 1's `Store.save`: every op through `JSONObject.toString()`, the metadata object's text. */
    private fun oldSave(f: RoomFile, changesJson: String) = f.inTransaction {
        val changes = JSONObject(changesJson)
        changes.optJSONArray("ops")?.let { ops ->
            for (i in 0 until ops.length()) {
                val op = ops.getJSONObject(i)
                f.putOp(op.getString("id"), op.toString())
            }
        }
        removedOpIds(changes).takeIf { it.isNotEmpty() }?.let(f::deleteOps)
        if (changes.has("meta") && !changes.isNull("meta")) f.putValue("meta", changes.get("meta").toString())
        f.putValue("hlc", changes.optString("hlc_last", ""))
    }

    /** The old reader and the record reader over the same stored texts. */
    private fun reopen(f: RoomFile): Pair<CoreReplica, CoreReplica> {
        val (meta, rows, hlc) = Triple(f.value("meta").orEmpty(), f.opsJson(), f.value("hlc").orEmpty())
        return CoreReplica.restore(DEVICE, NODE, meta, f.bareOpsJson(), hlc) to CoreReplica.restoreRecords(DEVICE, NODE, meta, rows, hlc)
    }
}
