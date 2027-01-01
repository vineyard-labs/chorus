package garden.vayne.chorus.data

import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import uniffi.chorus_ffi.CoreReplica

/** The two halves of stating `ident3` (IDENTITY §11.1, I2a2c step 10): against a server that doesn't acknowledge it (release
 * A, and every one before) a phone that states it writes and sends what it did before; against one that does, the turn-on
 * goes first, and a change goes through waiting, Trash and deletion. Web's `held-release.test.ts` says the same. */
class HeldReleaseTest {
    private val scope = "account:${ReplicaKit.ME}"
    private fun uuid(n: Int) = "0192f8c2-0000-7000-8000-0000000005%02d".format(n)
    private val kit = uuid(1)
    private val moss = uuid(2)
    private val kb = uuid(3)

    private fun remap(n: Int, to: String, companions: List<String> = emptyList()) = RemapOp(uuid(n), "remap.create", uuid(n + 30), JSONObject()
        .put("effective_at", 1000).put("scope", "partial").put("visibility", JSONObject().put("mode", "private")).put("companion_ids", JSONArray(companions))
        .put("entries", JSONArray().put(JSONObject().put("id", uuid(n + 60)).put("from", JSONArray().put(kit)).put("to", JSONArray().put(to))
            .put("mode", "replaced").put("past", "heirs").put("counts", "merged").put("handles", "keep"))))

    private fun switchTo(n: Int, who: String) = RemapOp(uuid(n), "front.change", ReplicaKit.ME, JSONObject().put("action", "switch").put("effective_at", 4_000)
        .put("entries", JSONArray().put(JSONObject().put("subject_type", "member").put("subject_id", who).put("layer_id", "front"))))

    /** One of everything that held review keeps back, as written before the app was connected. */
    private fun queue() = listOf(RemapOp(uuid(10), "member.create", kb, JSONObject().put("name", "Kb")), RemapOp(uuid(11), "member.archive", kit),
        remap(12, kb, listOf(uuid(10), uuid(11))), switchTo(13, kb), RemapOp(uuid(14), "remap.reverse", uuid(29), JSONObject().put("reversed", true)))

    private fun welcome(enabled: List<String>) = JSONObject(ReplicaKit.welcome("e1", false, listOf(scope))).put("enabled_caps", JSONArray(enabled))

    private fun begin() = CoreReplica.restoreRecords(ReplicaKit.DEVICE, ReplicaKit.NODE, ReplicaKit.meta(cursors = mapOf(scope to 0)), "[]", "")

    private fun CoreReplica.write(ops: List<RemapOp>, now: Int, unit: Boolean = false): List<String> {
        val json = JSONArray(ops.map { it.json(ReplicaKit.ME) }).toString()
        val clock = """{"now":$now,"tz_offset_min":0}"""
        return ReplicaKit.strings(JSONObject(if (unit) createUnit(json, clock) else createBatch(json, clock)).getJSONArray("frames").toString())
    }

    private fun CoreReplica.hello(stated: List<String>): List<String> {
        setCaps(JSONArray(stated).toString())
        return JSONObject(connect(ReplicaKit.CLOCK, "tok")).getJSONArray("caps").let { a -> (0 until a.length()).map(a::getString) }
    }

    private fun mayPlan(r: CoreReplica, enabled: List<String>): Boolean {
        val ack = CapabilityAck().also { it.welcome(welcome(enabled), "https://chorus", ReplicaKit.ME) }
        return remapPlanMode(JSONObject(r.heldView()), ack.mayWrite("ident3", "https://chorus", ReplicaKit.ME))
    }

    /** All a phone stating [stated] sends, saves and shows once it meets a server acknowledging [enabled]. */
    private fun meets(stated: List<String>, enabled: List<String>): List<Any> = begin().use { r ->
        queue().forEachIndexed { i, o -> r.write(listOf(o), 4_000 + i) }
        r.hello(stated)
        val sent = ReplicaKit.strings(r.onFrameRecords(welcome(enabled).toString(), 5_000))
        listOf(sent, r.takeRecordChanges(), r.projection(), r.syncIssues(), r.heldView(), r.deferredCount(), mayPlan(r, enabled))
    }

    private fun pushes(frames: List<String>) = frames.map(::JSONObject).filter { it.getString("t") == "push" }

    @Test fun cap_off_outbox_unchanged() {
        val before = meets(listOf("ident2", "ident4"), RELEASE_A)
        val now = meets(CapabilityAck.STATED_CAPS, RELEASE_A)
        assertEquals(before, now)
        @Suppress("UNCHECKED_CAST") val sent = now[0] as List<String>
        assertEquals(queue().map { it.id }, pushes(sent).flatMap { it.rowsOf("ops") }.map { it.getString("id") })
        assertFalse(JSONObject(now[4] as String).getBoolean("on"))
        assertEquals(false, now[6])
        assertEquals("an older server names nothing at all", before[0], meets(CapabilityAck.STATED_CAPS, emptyList())[0])
        // the same queue is held back once the server says it, so the above compares something
        val on = meets(CapabilityAck.STATED_CAPS, HELD_ON)
        assertNotEquals(before[0], on[0])
        assertEquals(true, on[6])
    }

    @Test fun nothingButTheHelloAndTheGrantReadsWhatThisBuildStates() {
        val src = requireNotNull(File(requireNotNull(System.getProperty("chorus.manifest"))).parentFile).resolve("kotlin/garden/vayne/chorus")
        val reading = src.walkTopDown().filter { it.extension == "kt" && Regex("""\b(STATED_CAPS|statedCaps)\b""").containsMatchIn(it.readText()) }
        assertEquals(listOf("CapabilityAck.kt", "Chorus.kt"), reading.map { it.name }.sorted().toList())
    }

    @Test fun android_held_waiting_trash_erase_and_holds_on_barrier() = begin().use { r ->
        r.write(listOf(switchTo(13, moss)), 4_000)
        assertEquals(setOf("ident1", "ident2", "ident3", "ident4", "ident4m", "access1"), r.hello(CapabilityAck.STATED_CAPS).toSet())
        val out = ReplicaKit.strings(r.onFrameRecords(welcome(HELD_ON).toString(), 5_000)).toMutableList()
        assertTrue(mayPlan(r, HELD_ON))
        var seq = 0
        var turnOn: String? = null
        var erased = emptyList<String>()
        val late = remap(22, kb)
        fun take(frame: JSONObject) { out += ReplicaKit.strings(r.onFrameRecords(frame.toString(), 6_000)) }
        /** Evidence up to [seq], as the server sends it: what it holds, never what was decided about it. */
        fun evidence() = take(JSONObject().put("t", "held_evidence").put("snapshot", "s$seq-${erased.size}").put("chunk", 0)
            .put("head", JSONObject().put("account_id", ReplicaKit.ME).put("epoch", "e1").put("covered", seq).put("through_seq", seq)
                .also { h -> turnOn?.let { h.put("t_held_op", it).put("t_held", 1) } })
            .put("items", JSONObject().also { items ->
                if (seq > 3 && erased.isEmpty()) items.put("held:${late.id}", JSONObject().put("op_id", late.id).put("kind", "remap.create").put("reason", "late")
                    .put("detail", JSONArray().put(uuid(21))).put("decided_by", late.id))
            }).put("erased", JSONArray(erased)))
        /** The one push since the last look, taken by the server. */
        fun taken(): List<JSONObject> {
            val push = pushes(out).single()
            out.clear()
            val ops = push.rowsOf("ops")
            take(JSONObject().put("t", "ack").put("batch", push.getString("batch")).put("results", JSONArray(ops.map {
                JSONObject().put("id", it.getString("id")).put("seq", ++seq).put("received_at", 6_000).put("occurred_at", 6_000)
            })))
            return ops
        }

        // the barrier: nothing before the server said whether another device turned it on, then the turn-on alone
        assertEquals(emptyList<JSONObject>(), pushes(out))
        evidence()
        take(JSONObject().put("t", "caught").put("scope", scope).put("to", 0).put("digest", JSONObject().put("count", 0).put("xor", "0".repeat(32))))
        val on = taken().single()
        assertEquals("pref.set", on.getString("kind"))
        assertTrue(on.getJSONObject("payload").similar(JSONObject("""{"device":"","key":"identity.holds_on","value":true}""")))
        turnOn = on.getString("id")
        assertEquals(listOf(uuid(13)), taken().map { it.getString("id") })

        // waiting: two devices remapped Kit at the same time
        val theirs = listOf(remap(21, moss), late).mapIndexed { i, o ->
            CoreReplica.restore("phone", (20 + i).toUInt(), "", "", "").use { p ->
                JSONObject(p.create(o.json(ReplicaKit.ME).put("member_id", JSONObject.NULL).put("user_time", JSONObject.NULL).toString(), """{"now":5000}""",
                    ByteArray(10) { (i + 1).toByte() })).getJSONObject("op").put("id", o.id).put("seq", ++seq).put("seen_seq", 2)
                    .put("account_id", ReplicaKit.ME).put("device_id", "phone").put("received_at", 5_500).put("occurred_at", 5_500)
            }
        }
        evidence()
        take(JSONObject(ReplicaKit.page(scope, seq, *theirs.map { it.toString() }.toTypedArray())))
        val words = HeldWords({ mapOf(kit to "Kit", moss to "Moss", kb to "Kb")[it] ?: it }, devices = mapOf("phone" to "Phone"), date = { "3 Nov" })
        fun erasable(v: JSONObject) = v.rowsOf("items").map { it.getString("item_id") }.filter(r::canEraseHeld).toSet()
        fun waiting() = JSONObject(r.heldView()).let { HeldUi.section(it, words, erasable(it)).cards }
        fun trash() = JSONObject(r.heldView()).let { HeldUi.trash(it, words, erasable(it)).cards }
        assertEquals(listOf(late.id), waiting().map { it.opId })
        assertEquals(emptyList<HeldCard>(), trash())

        // Trash
        var n = 80
        out += r.write(HeldUi.setAside(waiting(), { uuid(n++) }), 7_000)
        assertEquals(listOf("discard"), taken().map { it.getJSONObject("payload").getString("resolution") })
        evidence()
        assertEquals(emptyList<HeldCard>(), waiting())
        assertEquals(listOf(late.id), trash().map { it.opId })
        assertNull(trash().single().whyNot)

        // deleted for good: only once the server says so, and from what is saved too
        r.takeRecordChanges()
        out += r.write(HeldUi.erase(trash().single()) { uuid(n++) }, 8_000, unit = true)
        assertEquals("still there", listOf(late.id), JSONObject(r.heldView()).rowsOf("items").map { it.getString("op_id") })
        assertEquals(listOf("erase"), taken().map { it.getJSONObject("payload").getString("resolution") })
        erased = listOf(late.id)
        evidence()
        assertEquals(emptyList<HeldCard>(), waiting() + trash())
        assertEquals("[]", r.syncIssues())
        assertEquals(0uL, r.pendingCount())
        val saved = JSONObject(r.takeRecordChanges()).rowsOf("ops").map { JSONObject(it.getString("json")) }.last { it.getString("id") == late.id }
        assertTrue(saved.getJSONObject("payload").similar(JSONObject("""{"purged":true,"held_erase":true}""")))
        assertEquals("nothing else was sent", emptyList<JSONObject>(), pushes(out))
    }

    private companion object {
        /** What release A's server acknowledges (`ENABLED_CAPS_FOR_RELEASE`), and what one with held review on does. */
        val RELEASE_A = listOf("ident2", "ident4", "seal1")
        val HELD_ON = listOf("ident2", "ident3", "ident4", "seal1")
    }
}
