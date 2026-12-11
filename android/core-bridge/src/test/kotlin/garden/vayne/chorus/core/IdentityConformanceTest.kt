package garden.vayne.chorus.core

import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.json.JSONTokener
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.chorus_ffi.lineageResolve
import uniffi.chorus_ffi.lineageResolveMany
import uniffi.chorus_ffi.remapPreview

/**
 * IDENTITY §11.5: the identity call cases (fixtures/identity/<area>/<file>.json, every case with a
 * `call`) through generated Kotlin and the real host DLL, the same vectors chorus-core's
 * tests/identity.rs and the web's identity.test.ts run. Resolver cases (no `call`) are Rust-only
 * until the bridge exports the whole resolver.
 */
class IdentityConformanceTest {
    private val root = File(requireNotNull(System.getProperty("chorus.fixtures")), "identity")

    @Test
    fun identityCallCasesMatchTheSharedContract() {
        val files = root.listFiles().orEmpty().filter { it.isDirectory }.sortedBy { it.name }.flatMap { area ->
            area.listFiles().orEmpty().filter { it.extension == "json" }.sortedBy { it.name }
        }
        val calls = mutableMapOf<String, Int>()
        for (file in files) {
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
        for (call in listOf("lineage_resolve", "lineage_resolve_many", "remap_preview")) {
            assertTrue("No $call cases found under $root", (calls[call] ?: 0) > 0)
        }
    }

    private fun normalized(value: Any?): Any? = when (value) {
        null, JSONObject.NULL -> null
        is JSONObject -> value.keys().asSequence().sorted().associateWith { normalized(value.get(it)) }
        is JSONArray -> (0 until value.length()).map { normalized(value.get(it)) }
        else -> value
    }
}
