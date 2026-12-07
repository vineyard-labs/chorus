package garden.vayne.chorus.data

import garden.vayne.chorus.data.ReplicaKit.CLOCK
import garden.vayne.chorus.data.ReplicaKit.DEVICE
import garden.vayne.chorus.data.ReplicaKit.ME
import garden.vayne.chorus.data.ReplicaKit.NODE
import garden.vayne.chorus.data.ReplicaKit.OTHER
import garden.vayne.chorus.data.ReplicaKit.SPACE
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.chorus_ffi.CoreException
import uniffi.chorus_ffi.CoreReplica
import java.io.File

/**
 * The Android host on the core's record-aware contract (D-488 phase 2C, relay design §3): what the core writes
 * (a record's `json`, the metadata text, every frame) is stored in Room and sent as the string it is, never
 * read into Kotlin values and written again. The real core, the real [RecordPacket], and the replica database
 * as a real SQLite file ([RoomFile]); the transaction below is `Store.save`'s.
 */
class RecordRowsTest {
    @get:Rule val tmp = TemporaryFolder()

    /** The checked-in receipt fixture (fixtures/server_auth/bytes/v1.json): its first record with its receipt,
     * as the server sends it. Integers past 2^53 and 2^64, -0.0, 1.0, 5e-324, a duplicate key. */
    private val fixture = JSONArray(File(System.getProperty("chorus.fixtures"), "server_auth/bytes/v1.json").readText()).getJSONObject(0)
    private val signature = fixture.getJSONObject("server_auth").getString("signature")
    private val signedRecord: String = run {
        val auth = fixture.getJSONObject("server_auth")
        assertEquals(setOf("v", "suite", "purpose", "key_id", "signature"), auth.keySet())
        // the receipt as the fixture writes it, in its order
        val receipt = """{"v":${auth.getInt("v")},"suite":${JSONObject.quote(auth.getString("suite"))},""" +
            """"purpose":${JSONObject.quote(auth.getString("purpose"))},"key_id":${JSONObject.quote(auth.getString("key_id"))},""" +
            """"signature":${JSONObject.quote(signature)}}"""
        val op = fixture.getString("op_json")
        "${op.dropLast(1)},\"server_auth\":$receipt}"
    }
    private val plainRecord = """{"id":"$PLAIN","kind":"future.client_record","scope":"$FSCOPE","v":9,"hlc":"0000000003e8-0000-00000001","device_at":1000,"seq":11,"payload":{"wide":9007199254740993,"zero":-0.0,"one":1.0}}"""
    /** A page with both, as raw socket text (never built from Kotlin values). */
    private val page = ReplicaKit.page(FSCOPE, 16, plainRecord, signedRecord)

    private fun fresh(): CoreReplica = CoreReplica.restoreRecords(DEVICE, NODE, ReplicaKit.meta(cursors = mapOf(SPACE to 0, FSCOPE to 0)), "[]", "")

    @Test fun aReceiptSurvivesSaveAndReopenByteForByte() {
        RoomFile.create(tmp.root, 2).use { f ->
            fresh().use { r ->
                r.connect(CLOCK, "tok")
                r.onFrameRecords(ReplicaKit.welcome("e1", false, listOf(SPACE, FSCOPE)), 5_000)
                save(f, r.takeRecordChanges())
            }
            val before = Triple(f.value("meta").orEmpty(), f.opsJson(), f.value("hlc").orEmpty())
            val packet = CoreReplica.restoreRecords(DEVICE, NODE, before.first, before.second, before.third).use { r ->
                r.connect(CLOCK, "tok")
                r.onFrameRecords(ReplicaKit.welcome("e1", false, listOf(SPACE, FSCOPE)), 5_000)
                r.onFrameRecords(page, 5_001)
                r.takeRecordChanges()
            }
            save(f, packet)

            // stored as the core wrote it: `json` is the very string of its packet, `meta` the metadata text
            val rows = JSONObject(packet).getJSONArray("ops").let { a -> (0 until a.length()).associate { a.getJSONObject(it).getString("id") to a.getJSONObject(it).getString("json") } }
            val stored = f.ops().toMap()
            assertEquals(rows[SIGNED], stored[SIGNED])
            assertEquals(rows[PLAIN], stored[PLAIN])
            val signed = stored.getValue(SIGNED)
            for (lexeme in listOf("9007199254740993", "18446744073709551615", "-9223372036854775808", "-0.0", "1.0", "5e-324", signature)) {
                assertTrue(lexeme.take(40), signed.contains(lexeme))
            }
            val plain = stored.getValue(PLAIN)
            for (lexeme in listOf("\"wide\":9007199254740993", "\"zero\":-0.0", "\"one\":1.0")) assertTrue(lexeme, plain.contains(lexeme))
            // what the old save did to a row (`JSONObject.toString()`) would not have kept them
            assertNotEquals(plain, JSONObject(plain).toString())
            assertEquals(JSONObject(packet).getString("meta_json"), f.value("meta"))
            assertEquals(16, JSONObject(f.value("meta")!!).getJSONObject("cursors").getInt(FSCOPE))

            // reopened from the file, the records are what a replica that took the page straight from the wire
            // holds: an epoch change rewrites both (demotion), and the rewritten rows are the same bytes
            val reconcile = ReplicaKit.welcome("e2", true, listOf(SPACE, FSCOPE))
            fun demoted(r: CoreReplica): Map<String, String> {
                r.connect(CLOCK, "tok")
                r.onFrameRecords(reconcile, 6_000)
                val a = JSONObject(r.takeRecordChanges()).getJSONArray("ops")
                return (0 until a.length()).associate { a.getJSONObject(it).getString("id") to a.getJSONObject(it).getString("json") }
            }
            val fromDisk = CoreReplica.restoreRecords(DEVICE, NODE, f.value("meta")!!, f.opsJson(), f.value("hlc")!!).use(::demoted)
            val fromWire = CoreReplica.restoreRecords(DEVICE, NODE, before.first, before.second, before.third).use { twin ->
                twin.connect(CLOCK, "tok")
                twin.onFrameRecords(ReplicaKit.welcome("e1", false, listOf(SPACE, FSCOPE)), 5_000)
                twin.onFrameRecords(page, 5_001)
                twin.takeRecordChanges()
                demoted(twin)
            }
            for (id in listOf(SIGNED, PLAIN)) {
                assertNotNull(id, fromDisk[id])
                assertEquals(id, fromWire[id], fromDisk[id])
            }
            assertTrue(fromDisk.getValue(SIGNED).contains(signature))
        }
    }

    /** A phone upgraded from version 1 holds old rows beside new ones; both open, and a save rewrites a row. */
    @Test fun olderRowsAndRecordRowsOpenSideBySide() {
        RoomFile.create(tmp.root, 1).use { f ->
            val old = ReplicaKit.remoteOp(3, OTHER, 3, "an older row")
            val replaced = ReplicaKit.remoteOp(4, OTHER, 4, "replaced by a save")
            f.inTransaction {
                // version 1's save: `JSONObject.toString()` texts and the metadata object's text
                f.putOp(old.getString("id"), old.toString())
                f.putOp(replaced.getString("id"), replaced.toString())
                f.putValue("meta", ReplicaKit.meta(cursors = mapOf(SPACE to 3)))
            }
            f.upgrade(MIGRATION_1_2, 2)
            val newer = ReplicaKit.remoteOp(5, OTHER, 5, "a record row")
            CoreReplica.restoreRecords(DEVICE, NODE, f.value("meta")!!, f.opsJson(), "").use { r ->
                r.connect(CLOCK, "tok")
                r.onFrameRecords(ReplicaKit.welcome("e1", false), 5_000)
                // a repair page carries the same id again with the same body, and a new one
                r.onFrameRecords(ReplicaKit.page(SPACE, 5, replaced.toString(), newer.toString()), 5_001)
                save(f, r.takeRecordChanges())
            }
            assertEquals("the older row is left as it was", old.toString(), f.ops().toMap()[old.getString("id")])
            CoreReplica.restoreRecords(DEVICE, NODE, f.value("meta")!!, f.opsJson(), f.value("hlc")!!).use { r ->
                val shown = r.projection()
                for (text in listOf("an older row", "replaced by a save", "a record row")) assertTrue(text, shown.contains(text))
                assertEquals(5, JSONObject(f.value("meta")!!).getJSONObject("cursors").getInt(SPACE))
            }
        }
    }

    @Test fun aPacketThatIsNotTheRecordContractsWritesNothing() {
        val legacy = CoreReplica.restore(DEVICE, NODE, ReplicaKit.meta(), "[]", "").use { r ->
            r.create(ReplicaKit.send(1), """{"now":6000}""", ByteArray(10) { 1 })
            r.takeChanges()
        }
        val good = fresh().use { r ->
            r.createRecords(ReplicaKit.send(1), """{"now":6000}""", ByteArray(10) { 1 })
            r.takeRecordChanges()
        }
        fun with(edit: (JSONObject) -> Unit) = JSONObject(good).also(edit).toString()
        val refused = listOf(
            legacy,
            with { it.put("v", 3) },
            with { it.put("v", "2") },
            with { it.getJSONArray("ops").getJSONObject(0).put("record_format", 2) },
            with { it.getJSONArray("ops").getJSONObject(0).remove("json") },
            with { it.getJSONArray("ops").getJSONObject(0).put("json", JSONObject()) },
            with { it.getJSONArray("ops").getJSONObject(0).remove("id") },
            with { it.put("meta_json", JSONObject()) },
            with { it.remove("hlc_last") },
        )
        RoomFile.create(tmp.root, 2).use { f ->
            for (packet in refused) {
                try {
                    save(f, packet)
                    fail("saved: $packet")
                } catch (e: RuntimeException) {
                    assertEquals(emptyList<Pair<String, String>>(), f.ops())
                    assertEquals(emptyList<Pair<String, String>>(), f.values())
                }
            }
            save(f, good)
            assertEquals(1, f.ops().size)
        }
    }

    /** The frames go out as the strings the core wrote: no Kotlin JSON layer between the core and the socket. */
    @Test fun framesAreTheCoresWireStringsSentUnchanged() {
        fresh().use { r ->
            val hello = r.connect(CLOCK, "tok")
            assertEquals("hello", JSONObject(hello).getString("t"))
            r.onFrameRecords(ReplicaKit.welcome("e1", false, listOf(SPACE, FSCOPE)), 5_000)
            // this device's own record, confirmed, with numbers a JSON layer rewrites
            val mine = """{"id":"$MINE","kind":"future.client_record","scope":"$FSCOPE","v":9,"hlc":"0000000003e8-0000-0000000a","device_at":1000,"seq":3,"account_id":"$ME","device_id":"$DEVICE","received_at":1000,"occurred_at":1000,"payload":{"wide":9007199254740993,"zero":-0.0,"one":1.0}}"""
            r.onFrameRecords(ReplicaKit.page(FSCOPE, 3, mine), 5_001)
            r.takeRecordChanges()
            r.disconnect()
            r.connect(CLOCK, "tok")
            // a restore: this device sends its copy back, as the core wrote it
            val out = r.onFrameRecords(ReplicaKit.welcome("e2", true, listOf(SPACE, FSCOPE)), 6_000)
            val frames = JSONArray(out)
            val sent = (0 until frames.length()).map { frames.get(it) }
            assertTrue(sent.all { it is String })
            val push = ReplicaKit.strings(out).firstOrNull { it.contains(MINE) } ?: error("no restore push in $out")
            for (lexeme in listOf("\"wide\":9007199254740993", "\"zero\":-0.0", "\"one\":1.0")) assertTrue(lexeme, push.contains(lexeme))
            // the legacy path's `get(i).toString()` of a parsed frame would have rewritten them
            assertNotEquals(push, JSONObject(push).toString())
            // created ops' frames are strings too
            val made = JSONObject(r.createRecords(ReplicaKit.send(2), """{"now":7000}""", ByteArray(10) { 2 }))
            val createFrames = made.getJSONArray("frames")
            assertTrue((0 until createFrames.length()).all { createFrames.get(it) is String })
            assertTrue(JSONArray(r.tickRecords(7_001)).let { a -> (0 until a.length()).all { a.get(it) is String } })
        }
    }

    /**
     * A refused page stops the socket's stream: nothing of it is applied, every later frame of that socket is
     * refused unapplied (`caught` included), and after the reconnect the hello carries the cursor the earlier
     * pages' save committed, also from a replica opened again from the file.
     */
    @Test fun aRefusedFrameStopsTheStreamAndTheNextHelloResumesFromTheSavedCursor() {
        RoomFile.create(tmp.root, 2).use { f ->
            CoreReplica.restoreRecords(DEVICE, NODE, ReplicaKit.meta(), "[]", "").use { r ->
                r.connect(CLOCK, "tok")
                r.onFrameRecords(ReplicaKit.welcome("e1", false), 5_000)
                val ok = ReplicaKit.remoteOp(1, OTHER, 4, "accepted")
                r.onFrameRecords(ReplicaKit.page(SPACE, 4, ok.toString()), 5_001)
                save(f, r.takeRecordChanges())
                assertEquals(4, JSONObject(f.value("meta")!!).getJSONObject("cursors").getInt(SPACE))

                val bad = ReplicaKit.remoteOp(2, OTHER, 5, "refused").apply { remove("id") }
                try {
                    r.onFrameRecords(ReplicaKit.page(SPACE, 5, bad.toString()), 5_002)
                    fail("a row without an id was accepted")
                } catch (_: CoreException) {}
                val later = ReplicaKit.remoteOp(3, OTHER, 6, "after the refusal")
                for (frame in listOf(ReplicaKit.page(SPACE, 6, later.toString()), """{"t":"caught","scope":"$SPACE","digest":{"count":0,"hash":""}}""")) {
                    try {
                        r.onFrameRecords(frame, 5_003)
                        fail("a frame after the refusal was applied: $frame")
                    } catch (_: CoreException) {}
                }
                assertFalse(r.projection().contains("after the refusal"))
                save(f, r.takeRecordChanges())
                assertEquals(4, JSONObject(f.value("meta")!!).getJSONObject("cursors").getInt(SPACE))

                // connecting again: the hello says the saved cursor, and the stream carries on
                val hello = JSONObject(r.connect(CLOCK, "tok"))
                assertEquals(4, hello.getJSONObject("cursors").getInt(SPACE))
                r.onFrameRecords(ReplicaKit.welcome("e1", false), 6_000)
                r.onFrameRecords(ReplicaKit.page(SPACE, 6, later.toString()), 6_001)
                assertTrue(r.projection().contains("after the refusal"))
            }
            CoreReplica.restoreRecords(DEVICE, NODE, f.value("meta")!!, f.opsJson(), f.value("hlc")!!).use { r ->
                assertEquals(4, JSONObject(r.connect(CLOCK, "tok")).getJSONObject("cursors").getInt(SPACE))
            }
        }
    }

    /**
     * r16 medium: a row is handed to core with the key it is stored under, so a damaged row stored under A whose
     * record is B is refused instead of opening as B (beside the real B the first body won, and a removal of B
     * left A to come back at the next start). Matching rows, older ones included, open as before.
     */
    @Test fun aRowWhoseRecordIsAnotherIdsIsRefusedWhenOpened() {
        val a = ReplicaKit.remoteOp(1, OTHER, 4, "stored under its own id")
        val b = ReplicaKit.remoteOp(2, OTHER, 5, "the real b")
        val ok = listOf(StoredOp(a.getString("id"), a.toString()), StoredOp(b.getString("id"), b.toString()))
        CoreReplica.restoreRecords(DEVICE, NODE, ReplicaKit.meta(), savedRowsJson(ok), "").use { r ->
            assertTrue(r.projection().contains("the real b"))
        }
        val damaged = ok + StoredOp("0193a123-4567-7000-8000-0000000000aa", b.toString())
        try {
            CoreReplica.restoreRecords(DEVICE, NODE, ReplicaKit.meta(), savedRowsJson(damaged), "").close()
            fail("a row whose record is another id's was opened")
        } catch (e: CoreException) {
            assertTrue(e.toString(), e.toString().contains("holds the record of"))
        }
        // the text is quoted, never parsed: a record with escapes and wide numbers survives the wrapper
        RoomFile.create(tmp.root, 2).use { f ->
            f.putOp(PLAIN, plainRecord)
            CoreReplica.restoreRecords(DEVICE, NODE, ReplicaKit.meta(cursors = mapOf(SPACE to 0, FSCOPE to 0)), f.opsJson(), "").use { r ->
                val packet = JSONObject(r.takeRecordChanges())
                assertEquals(0, packet.getJSONArray("ops").length())
            }
        }
    }

    /**
     * r16 finding 3: the host routes by the kind core reads ([FrameRoute]). An Ops page with a second `t` read as
     * typing to the host decoder, never reached core, and the caught after it moved the saved cursor past its row; now
     * the envelope is refused before routing, and core refuses it and every later frame of that socket too.
     */
    @Test fun anEnvelopeReadTwoWaysIsRefusedAndTheCaughtAfterItMovesNoSavedCursor() {
        val row = ReplicaKit.remoteOp(1, OTHER, 4, "behind a second selector")
        val page = ReplicaKit.page(SPACE, 4, row.toString())
        val ambiguous = page.dropLast(1) + ""","t":"typing"}"""
        val caught = """{"t":"caught","scope":"$SPACE","to":4,"digest":{"count":0,"xor":"00000000000000000000000000000000"}}"""
        assertEquals(null, FrameRoute.kind(ambiguous))
        assertEquals(null, FrameRoute.kind("""{"t":"pong","t":"ops"}"""))
        assertEquals("ops", FrameRoute.kind(page))
        assertEquals("caught", FrameRoute.kind(caught))
        RoomFile.create(tmp.root, 2).use { f ->
            CoreReplica.restoreRecords(DEVICE, NODE, ReplicaKit.meta(), "[]", "").use { r ->
                r.connect(CLOCK, "tok")
                r.onFrameRecords(ReplicaKit.welcome("e1", false), 5_000)
                save(f, r.takeRecordChanges())
                val before = JSONObject(f.value("meta")!!).getJSONObject("cursors").getInt(SPACE)
                for (frame in listOf(ambiguous, caught)) {
                    try {
                        r.onFrameRecords(frame, 5_001)
                        fail("applied: $frame")
                    } catch (_: CoreException) {}
                }
                save(f, r.takeRecordChanges())
                assertEquals(before, JSONObject(f.value("meta")!!).getJSONObject("cursors").getInt(SPACE))
                assertFalse(r.projection().contains("behind a second selector"))
            }
        }
    }

    /** `Store.save`: the packet read first ([RecordPacket] refuses before anything is written), then one transaction. */
    private fun save(f: RoomFile, changesJson: String) {
        val packet = RecordPacket.parse(changesJson)
        f.inTransaction {
            for (row in packet.rows) f.putOp(row.id, row.json)
            packet.removed.takeIf { it.isNotEmpty() }?.let(f::deleteOps)
            packet.meta?.let { f.putValue("meta", it) }
            f.putValue("hlc", packet.hlc)
        }
    }

    private companion object {
        const val SIGNED = "0193a123-4567-7000-8000-000000000002"
        const val FSCOPE = "space:0193a123-4567-7000-8000-000000000003"
        const val PLAIN = "0193a123-4567-7000-8000-0000000000f1"
        const val MINE = "0193a123-4567-7000-8000-0000000000f2"
    }
}
