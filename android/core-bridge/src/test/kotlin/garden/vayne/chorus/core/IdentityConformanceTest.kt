package garden.vayne.chorus.core

import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.json.JSONTokener
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.chorus_ffi.identityResolve
import uniffi.chorus_ffi.identityPreviewType
import uniffi.chorus_ffi.identityPreviewRelation
import uniffi.chorus_ffi.lineageResolve
import uniffi.chorus_ffi.countGroups
import uniffi.chorus_ffi.lineageResolveMany
import uniffi.chorus_ffi.remapPreview

/**
 * IDENTITY §11.5: the identity call cases (fixtures/identity/<area>/<file>.json, every case with a
 * `call`) and resolver cases (no `call`) through generated Kotlin and the real host DLL, the same
 * vectors chorus-core's tests/identity.rs and the web's identity.test.ts run. Resolver cases now
 * run through `identityResolve` too, with the same fixture-to-wire mapping as Rust conformance.
 */
class IdentityConformanceTest {
    @Test fun sharedScheduleRenewal() {
        val cases = JSONArray(File(root.parentFile, "schedule/renewal.json").readText())
        for (i in 0 until cases.length()) {
            val c = cases.getJSONObject(i)
            val actual = uniffi.chorus_ffi.maybeRenewTimeRules(c.getJSONObject("input").toString())
            assertEquals(normalized(c.getJSONObject("expected")), normalized(JSONObject(actual)))
        }
    }

    @Test
    fun previewBridgeMatrix() {
        val cases = JSONArray(File(root.parentFile, "identity_preview/cases.json").readText())
        for (i in 0 until cases.length()) {
            val c = cases.getJSONObject(i)
            val call = if (c.getString("kind") == "type") ::identityPreviewType else ::identityPreviewRelation
            val result = JSONObject(call(c.get("cfg").toString(), c.get("moment").toString(), c.get("change").toString()))
            val expected = c.getJSONObject("expect")
            for (key in expected.keys()) assertEquals(key, expected.get(key).toString(), result.get(key).toString())
        }
    }

    private val root = File(requireNotNull(System.getProperty("chorus.fixtures")), "identity")
    private val dtoKeys = listOf(
        "counted", "chatAccess", "maySpeak", "side", "profilePosts", "audience", "listed", "shown",
        "hiddenLists", "hiddenFronts", "dualGroups", "closedCycles", "nextExpiryMs",
    )

    private fun fixtureFiles(dir: File = root): List<File> = dir.walkTopDown()
        .onEnter { it.name != "held" && it.name != "records" }
        .onFail { _, error -> throw error }
        .filter {
                    it.isFile && it.extension == "json" &&
                        it.name != "dual_groups.json" &&
                        it.name != "release_plan.json" &&
                        it.name != "one_shown_external.json"
                }
        .sortedBy { it.relativeTo(dir).invariantSeparatorsPath }
        .toList()

    @Test
    fun deviceChatVectors() {
        val cases = JSONArray(File(root.parentFile, "device_chat/cases.json").readText())
        assertTrue(cases.length() >= 26)
        for (i in 0 until cases.length()) {
            val c = cases.getJSONObject(i)
            val name = c.getString("name")
            val dto = JSONObject(identityResolve(c.getJSONObject("cfg").toString(), c.getJSONObject("moment").toString()))
            assertEquals(name, c.getBoolean("visible"), dto.getJSONObject("chatAccess").getBoolean("visible"))
            assertEquals(name, c.getBoolean("speak"), dto.getBoolean("maySpeak"))
            assertEquals(name, c.opt("recorded"), dto.opt("recordedAllowed"))
        }
    }

    @Test
    fun nestedResolverFixturesRunButDedicatedSuitesStaySeparate() {
        val temp = org.junit.rules.TemporaryFolder()
        temp.create()
        try {
            temp.newFolder("access", "nested")
            temp.newFolder("access", "nested", "held")
            temp.newFolder("access", "nested", "records")
            val included = temp.newFile("access/nested/new.json")
            temp.newFile("access/nested/held/ledger.json")
            temp.newFile("access/nested/records/remap.json")
            temp.newFile("access/nested/dual_groups.json")
            assertEquals(listOf(included), fixtureFiles(temp.root))
        } finally {
            temp.delete()
        }
    }

    @Test
    fun identityCallCasesMatchTheSharedContract() {
        val calls = mutableMapOf<String, Int>()
        for (file in fixtureFiles()) {
            val cases = JSONObject(file.readText()).getJSONArray("cases")
            for (i in 0 until cases.length()) {
                val case = cases.getJSONObject(i)
                val call = case.optString("call").takeIf { it.isNotEmpty() } ?: continue
                val input = case.getJSONObject("input")
                fun text(key: String): String = input.get(key).let { if (it is String) it else it.toString() }
                val result = when (call) {
                    "lineage_resolve" -> lineageResolve(
                        text("rows"), input.getString("id"), input.optLong("written_at", 0),
                        input.getLong("at"), input.getString("reading"),
                    )
                    "lineage_resolve_many" -> lineageResolveMany(
                        text("rows"), text("items"), input.getLong("at"), input.getString("reading"),
                    )
                    "count_groups" -> countGroups(text("rows"), text("chips"), input.getLong("at"))
                    "remap_preview" -> remapPreview(input.toString())
                    else -> error("Unsupported identity call: $call")
                }
                calls[call] = (calls[call] ?: 0) + 1
                assertEquals(
                    "${file.parentFile?.name}/${file.name}: ${case.getString("name")}",
                    normalized(case.get("expect")), normalized(JSONTokener(result).nextValue()),
                )
            }
        }
        for (call in listOf("lineage_resolve", "lineage_resolve_many", "count_groups", "remap_preview")) {
            assertTrue("No $call cases found under $root", (calls[call] ?: 0) > 0)
        }
    }

    @Test
    fun wasm_and_ffi_resolver_conformance() {
        var cases = 0
        var queries = 0
        val seenFiles = mutableSetOf<String>()
        for (file in fixtureFiles()) {
            val data = JSONObject(file.readText())
            val list = data.getJSONArray("cases")
            for (i in 0 until list.length()) {
                val case = list.getJSONObject(i)
                if (case.has("call")) continue
                cases += 1
                seenFiles += file.name
                queries += checkResolverCase(file, case)
            }
        }
        assertTrue("No resolver cases found under $root", cases >= 116)
        assertTrue("Expected the resolver query calls", queries >= 302)
        assertTrue("contains fixtures missing", seenFiles.any { it in setOf("order.json", "transitive.json") })
        assertTrue("effects/conditions.json missing", seenFiles.contains("conditions.json"))
    }

    private fun baseMoment(case: JSONObject): JSONObject {
        val moment = JSONObject()
        moment.put("at", case.optLong("at", 0))
        moment.put(
            "presence",
            if (case.has("presence") && !case.isNull("presence")) case.get("presence")
            else JSONObject().put("layers", JSONObject()).put("fronts", JSONObject()),
        )
        moment.put(
            "reader",
            if (case.has("reader") && !case.isNull("reader")) case.get("reader") else JSONObject.NULL,
        )
        moment.put(
            "chats",
            if (case.has("chats") && !case.isNull("chats")) case.get("chats") else JSONObject(),
        )
        return moment
    }

    private fun checkResolverCase(file: File, case: JSONObject): Int {
        val cfg = JSONObject().put("config", case.get("config"))
        val expect = case.getJSONObject("expect")
        val counted = expect.getJSONObject("counted")
        val label = "${file.parentFile?.name}/${file.name}: ${case.getString("name")}"
        val dto = JSONTokener(identityResolve(cfg.toString(), baseMoment(case).toString())).nextValue() as JSONObject
        val gotKeys = dto.keys().asSequence().toMutableList()
        gotKeys.sort()
        assertEquals("$label: DTO keys", dtoKeys.sorted(), gotKeys)
        assertEquals("$label: counted", normalized(counted), normalized(dto.get("counted")))
        assertEquals("$label: closedCycles", normalized(expect.opt("closed") ?: JSONArray()), normalized(dto.get("closedCycles")))
        assertEquals(
            "$label: shown",
            normalized(orDefault(counted, "shown", JSONArray())),
            normalized(dto.get("shown")),
        )
        assertEquals(
            "$label: hiddenLists",
            normalized(orDefault(counted, "hidden_lists", JSONArray())),
            normalized(dto.get("hiddenLists")),
        )
        assertEquals(
            "$label: hiddenFronts",
            normalized(orDefault(counted, "hidden_fronts", JSONObject())),
            normalized(dto.get("hiddenFronts")),
        )
        val edges = counted.optJSONObject("edges")
        val listed = if (edges != null) orDefault(edges, "listed", JSONArray()) else JSONArray()
        assertEquals("$label: listed", normalized(listed), normalized(dto.get("listed")))
        assertTrue("$label: dualGroups is an array", dto.get("dualGroups") is JSONArray)
        val expiry = dto.get("nextExpiryMs")
        assertTrue("$label: nextExpiryMs is integer/null", expiry == JSONObject.NULL || expiry is Number)
        for (key in listOf("chatAccess", "maySpeak", "side", "profilePosts", "audience")) {
            assertEquals("$label: $key without query", null, normalized(dto.get(key)))
        }
        val list = expect.optJSONArray("queries") ?: JSONArray()
        for (i in 0 until list.length()) {
            val q = list.getJSONObject(i)
            checkQuery(label, cfg, case, q)
        }
        return list.length()
    }

    private fun checkQuery(label: String, cfg: JSONObject, case: JSONObject, q: JSONObject) {
        val moment = baseMoment(case)
        val query = JSONObject()
        val call = q.getString("call")
        val outputKey: String
        val nullKeys: List<String>
        when (call) {
            "chat" -> {
                query.put("channel", q.opt("channel") ?: JSONObject.NULL)
                if (q.has("reader") && !q.isNull("reader")) moment.put("reader", q.get("reader"))
                outputKey = "chatAccess"
                nullKeys = listOf("maySpeak", "side", "profilePosts", "audience")
            }
            "may_speak" -> {
                query.put("channel", q.opt("channel") ?: JSONObject.NULL)
                query.put("member", q.opt("member") ?: JSONObject.NULL)
                // channel + member also request chatAccess and profilePosts; side/audience are absent.
                outputKey = "maySpeak"
                nullKeys = listOf("side", "audience")
            }
            "side" -> {
                query.put("speakers", q.optJSONArray("speakers") ?: JSONArray())
                outputKey = "side"
                nullKeys = listOf("chatAccess", "maySpeak", "profilePosts", "audience")
            }
            "profile_posts" -> {
                query.put("member", q.opt("member") ?: JSONObject.NULL)
                outputKey = "profilePosts"
                nullKeys = listOf("chatAccess", "maySpeak", "side", "audience")
            }
            "audience" -> {
                query.put(
                    "listed",
                    if (q.has("listed") && !q.isNull("listed")) q.get("listed") else JSONObject.NULL,
                )
                outputKey = "audience"
                nullKeys = listOf("chatAccess", "maySpeak", "side", "profilePosts")
            }
            else -> error("Unsupported identity query: $call")
        }
        moment.put("query", query)
        val dto = JSONTokener(identityResolve(cfg.toString(), moment.toString())).nextValue() as JSONObject
        assertEquals("$label: query $call", normalized(q.get("expect")), normalized(dto.get(outputKey)))
        for (key in nullKeys) {
            assertEquals("$label: query $call unrequested $key", null, normalized(dto.get(key)))
        }
    }

    private fun orDefault(obj: JSONObject, key: String, fallback: Any): Any =
        if (obj.has(key) && !obj.isNull(key)) obj.get(key) else fallback

    private fun normalized(value: Any?): Any? = when (value) {
        null, JSONObject.NULL -> null
        is JSONObject -> value.keys().asSequence().sorted().associateWith { normalized(value.get(it)) }
        is JSONArray -> (0 until value.length()).map { normalized(value.get(it)) }
        else -> value
    }
}
