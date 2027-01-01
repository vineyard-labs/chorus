package garden.vayne.chorus.data

import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * D-536 / SYNC §6.2: welcome capability acknowledgement, shared fixture
 * `fixtures/welcome_caps/cases.json` with the web `caps.test.ts` and Rust `welcome_caps` tests.
 */
class CapabilityAckTest {
    private val fixture: JSONObject by lazy {
        val dir = File(requireNotNull(System.getProperty("chorus.fixtures")))
        JSONObject(File(dir, "welcome_caps/cases.json").readText())
    }

    private fun strings(a: JSONArray): List<String> = (0 until a.length()).map { a.getString(it) }

    private fun welcome(account: String = "a1", caps: Any? = null, readOnly: Any? = null): JSONObject = JSONObject()
        .put("t", "welcome").put("account_id", account)
        .apply { if (caps != null) put("enabled_caps", caps) }
        .apply { if (readOnly != null) put("read_only", readOnly) }

    private fun readOnlyOf(case: JSONObject): String? =
        if (case.isNull("read_only")) null else case.getString("read_only")

    @Test fun sharedWelcomeCasesParseAndGateIdent4() {
        val server = fixture.getString("server")
        val deviceAccount = fixture.getString("device_account")
        val cases = fixture.getJSONArray("cases")
        assertTrue(cases.length() >= 5)
        for (i in 0 until cases.length()) {
            val c = cases.getJSONObject(i)
            val name = c.getString("name")
            val welcome = c.getJSONObject("welcome")
            val expect = c.getJSONObject("expect")
            assertEquals(name, strings(expect.getJSONArray("welcome_caps")), CapabilityAck.parseEnabledCaps(welcome))
            assertEquals(name, readOnlyOf(expect), CapabilityAck.parseReadOnly(welcome))
            val ack = CapabilityAck()
            ack.welcome(welcome, server, deviceAccount)
            assertEquals(name, strings(expect.getJSONArray("granted_caps")), ack.caps)
            assertEquals(name, expect.getBoolean("ident4"), ack.acknowledges("ident4", server, deviceAccount))
            assertEquals(name, expect.getBoolean("writable"), ack.writable(server, deviceAccount))
            assertEquals(name, readOnlyOf(expect), ack.readOnly(server, deviceAccount))
            assertEquals(
                name,
                expect.getJSONArray("granted_caps").let { g -> strings(g).contains("ident2") },
                ack.acknowledges("ident2", server, deviceAccount),
            )
            // The editor writer gate also needs this build to state the capability: R2c states
            assertEquals(name, expect.getBoolean("ident4") && expect.getBoolean("writable"),
                ack.mayWrite("ident4", server, deviceAccount))
            assertEquals(
                name,
                expect.getJSONArray("granted_caps").let { g -> strings(g).contains("ident2") } && expect.getBoolean("writable"),
                ack.mayWrite("ident2", server, deviceAccount),
            )
            assertEquals(
                name,
                expect.getBoolean("ident4") && expect.getBoolean("writable"),
                ack.mayWrite("ident4", server, deviceAccount, listOf("ident2", "ident4")),
            )
        }
    }

    @Test fun malformedEnabledCapsGrantsNothing() {
        val base = fixture.getString("server")
        val bad = listOf<Any>(
            "ident4",
            7,
            JSONObject().put("ident4", true),
            JSONArray().put("ident4").put(4),
            JSONArray().put(JSONObject.NULL),
        )
        for (caps in bad) {
            val frame = welcome(caps = caps)
            assertTrue(caps.toString(), CapabilityAck.parseEnabledCaps(frame).isEmpty())
            val ack = CapabilityAck()
            ack.welcome(frame, base, "a1")
            assertTrue(caps.toString(), ack.caps.isEmpty())
            assertFalse(caps.toString(), ack.acknowledges("ident4", base, "a1"))
            assertFalse(caps.toString(), ack.mayWrite("ident4", base, "a1", listOf("ident2", "ident4")))
        }
        assertTrue(CapabilityAck.parseEnabledCaps(welcome()).isEmpty())
        assertTrue(CapabilityAck().welcome(welcome(), base, "a1") != null)
        assertTrue(CapabilityAck().welcome(welcome(), base, "a1")!!.caps.isEmpty())
        assertEquals("invalid", CapabilityAck.parseReadOnly(welcome(readOnly = 7)))
        assertNull(CapabilityAck().welcome(null, base, "a1"))
    }

    @Test fun grantReplacesOldStateAndBelongsToServerAndAccount() {
        val base = fixture.getString("server")
        val ack = CapabilityAck()
        val modern = welcome(caps = JSONArray().put("ident2").put("ident4").put("seal1"))
        assertTrue(ack.welcome(modern, base, "a1") != null)
        assertTrue(ack.acknowledges("ident4", base, "a1"))
        assertTrue(ack.acknowledges("ident2", base, "a1"))
        assertFalse(ack.acknowledges("ident4", "http://other.test/api/v1", "a1"))
        assertFalse(ack.acknowledges("ident4", base, "a2"))
        assertFalse(ack.acknowledges("Ident4", base, "a1"))
        assertFalse(ack.acknowledges("ident4m", base, "a1"))
        // A later welcome without the field, or for another account, clears the previous grant.
        ack.welcome(welcome(), base, "a1")
        assertTrue(ack.caps.isEmpty())
        assertFalse(ack.acknowledges("ident4", base, "a1"))
        assertTrue(ack.writable(base, "a1"))
        assertTrue(ack.welcome(modern, base, "a1") != null)
        assertTrue(ack.acknowledges("ident4", base, "a1"))
        ack.welcome(welcome(account = "a2", caps = JSONArray().put("ident4")), base, "a1")
        assertTrue(ack.caps.isEmpty())
        assertFalse(ack.acknowledges("ident4", base, "a1"))
        assertFalse(ack.writable(base, "a1"))
        assertTrue(ack.welcome(modern, base, "a1") != null)
        ack.clear()
        assertTrue(ack.caps.isEmpty())
        assertFalse(ack.acknowledges("ident4", base, "a1"))
    }

    @Test fun readOnlySeparatesServerAckFromWriterGateAndSurvivesOffline() {
        val base = fixture.getString("server")
        for (reason in listOf("suspended", "upgrade_required")) {
            val ack = CapabilityAck()
            val frame = welcome(caps = JSONArray().put("ident2").put("ident4"), readOnly = reason)
            ack.welcome(frame, base, "a1")
            assertTrue(reason, ack.acknowledges("ident4", base, "a1"))
            assertFalse(reason, ack.writable(base, "a1"))
            assertEquals(reason, ack.readOnly(base, "a1"))
            assertFalse(reason, ack.mayWrite("ident4", base, "a1", listOf("ident2", "ident4")))
            val snap = ack.snapshot(base, "a1")
            assertFalse(reason, snap.writable)
            assertTrue(reason, snap.acknowledges("ident4"))
            assertFalse(reason, snap.mayWrite("ident4"))
        }
        val ack = CapabilityAck()
        val writable = welcome(caps = JSONArray().put("ident2").put("ident4"))
        ack.welcome(writable, base, "a1")
        assertTrue(ack.writable(base, "a1"))
        assertTrue(ack.mayWrite("ident4", base, "a1", listOf("ident2", "ident4")))
        assertTrue(ack.mayWrite("ident4", base, "a1"))
        // Going offline keeps the acknowledgement and writable state for this server/account.
        assertTrue(ack.acknowledges("ident4", base, "a1"))
        assertTrue(ack.mayWrite("ident4", base, "a1", listOf("ident2", "ident4")))
        assertFalse(ack.writable(base, "a1", signedOut = true))
        assertFalse(ack.mayWrite("ident4", base, "a1", listOf("ident2", "ident4"), signedOut = true))
        assertFalse(ack.snapshot(base, "a1", signedOut = true).writable)
        assertFalse(ack.snapshot(base, "a1", signedOut = true).mayWrite("ident4"))
        // A read-only change on the same caps replaces the grant state.
        ack.welcome(welcome(caps = JSONArray().put("ident2").put("ident4"), readOnly = "suspended"), base, "a1")
        assertTrue(ack.acknowledges("ident4", base, "a1"))
        assertFalse(ack.writable(base, "a1"))
        assertFalse(ack.mayWrite("ident4", base, "a1", listOf("ident2", "ident4")))
        ack.welcome(writable, base, "a1")
        assertTrue(ack.mayWrite("ident4", base, "a1", listOf("ident2", "ident4")))
    }

    @Test fun welcomeThroughCoreInstallsOnlyAfterLiveAcceptance() {
        val base = fixture.getString("server")
        val ack = CapabilityAck()
        var publishes = 0
        var live = true
        val frame = welcome(caps = JSONArray().put("ident2").put("ident4"))
        ack.welcomeThroughCore(frame, base, "a1", { true }, { publishes++ }, { "ok" }, { live })
        assertTrue(publishes >= 2)
        assertTrue(ack.acknowledges("ident4", base, "a1"))
        // Core accepted but socket/is-live check failed: the old grant stays cleared.
        live = false
        ack.welcomeThroughCore(frame, base, "a1", { true }, { publishes++ }, { "ok" }, { live })
        assertTrue(ack.caps.isEmpty())
        assertFalse(ack.writable(base, "a1"))
        // A stale socket frame does not touch the current grant.
        live = true
        ack.welcomeThroughCore(frame, base, "a1", { true }, { publishes++ }, { "ok" }, { live })
        ack.welcomeThroughCore(frame, base, "a1", { false }, { publishes++ }, { "ok" }, { true })
        assertTrue(ack.acknowledges("ident4", base, "a1"))
    }

    @Test fun realCoreRefusalLeavesNoPriorGrant() {
        val server = fixture.getString("server")
        val deviceAccount = fixture.getString("device_account")
        val cases = fixture.getJSONArray("cases")
        val modern = (0 until cases.length()).map { cases.getJSONObject(it) }.first { c ->
            val expect = c.getJSONObject("expect")
            expect.getBoolean("ident4") && expect.getBoolean("writable")
        }.getJSONObject("welcome")
        val good = modern.toString()
        val bad = JSONObject(good).put("enabled_caps", JSONArray().put("ident4").put(4)).toString()
        val ack = CapabilityAck()
        val id = uniffi.chorus_ffi.newId(1765000000000uL, ByteArray(10).also { it[9] = 1.toByte() })
        uniffi.chorus_ffi.CoreReplica(id, 1u).use { r ->
            ack.welcomeThroughCore(
                JSONObject(good), server, deviceAccount,
                socketCurrent = { true },
                publish = {},
                core = {
                    r.connect("""{"wall":1765000000000,"mono":null,"boot_id":null}""", "test")
                    r.onFrameRecords(good, 1765000000000)
                },
                live = { true },
            )
            assertTrue(ack.acknowledges("ident4", server, deviceAccount))
            assertTrue(ack.mayWrite("ident4", server, deviceAccount, listOf("ident2", "ident4")))
            var refused = false
            try {
                ack.welcomeThroughCore(
                    JSONObject(bad), server, deviceAccount,
                    socketCurrent = { true },
                    publish = {},
                    core = { r.onFrameRecords(bad, 1765000000001) },
                    live = { true },
                )
            } catch (_: Exception) {
                refused = true
            }
            assertTrue("real core must refuse malformed enabled_caps", refused)
            assertTrue("malformed replacement welcome must leave no grant", ack.caps.isEmpty())
            assertFalse(ack.acknowledges("ident4", server, deviceAccount))
            assertFalse(ack.mayWrite("ident4", server, deviceAccount, listOf("ident2", "ident4")))
        }
    }

    // D-562: a server without the two is the way back. The app states them all the same, so it stays writable there.
    @Test fun ident1AndIdent4mAreWrittenOnlyWhereTheServerNamesThem() {
        fun may(vararg enabled: String): List<Boolean> {
            val ack = CapabilityAck()
            ack.welcome(JSONObject().put("account_id", "a").put("enabled_caps", JSONArray(enabled.toList())), "s", "a")
            return listOf(ack.writable("s", "a")) + listOf("ident1", "ident4m", "ident4").map { ack.mayWrite(it, "s", "a") }
        }
        assertEquals(listOf(true, true, true, true), may("ident1", "ident2", "ident3", "ident4", "ident4m", "seal1"))
        assertEquals(listOf(true, false, false, true), may("ident2", "ident3", "ident4", "seal1"))
    }

    @Test fun helloStatesEveryScreenThisBuildHasAndChorusWiresTheGate() {
        assertEquals(listOf("ident1", "ident2", "ident3", "ident4", "ident4m", "access1"), CapabilityAck.STATED_CAPS)
        val id = uniffi.chorus_ffi.newId(1765000000000uL, ByteArray(10).also { it[9] = 1.toByte() })
        uniffi.chorus_ffi.CoreReplica(id, 1u).use { r ->
            r.setCaps(JSONArray(CapabilityAck.STATED_CAPS).toString())
            val hello = JSONObject(r.connect("""{"wall":1765000000000,"mono":null,"boot_id":null}""", "test"))
            assertEquals(setOf("ident1", "ident2", "ident3", "ident4", "ident4m", "access1"), strings(hello.getJSONArray("caps")).toSet())
        }
        val src = requireNotNull(File(requireNotNull(System.getProperty("chorus.manifest"))).parentFile)
            .resolve("kotlin/garden/vayne/chorus/data/Chorus.kt").readText()
        assertTrue(src.contains("r.setCaps(JSONArray(CapabilityAck.STATED_CAPS).toString())"))
        assertTrue(src.contains("capabilityAck.welcomeThroughCore("))
        assertTrue(src.contains("fun mayWriteCapability("))
        assertTrue(src.contains("val capabilities: StateFlow<CapabilityAck.Snapshot>"))
        assertFalse(src.contains("JSONArray().put(\"ident2\")"))
    }
}
