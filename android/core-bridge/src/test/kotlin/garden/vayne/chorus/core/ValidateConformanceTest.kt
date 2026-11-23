package garden.vayne.chorus.core

import java.io.File
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import uniffi.chorus_ffi.CoreException
import uniffi.chorus_ffi.validateOp

/** Shared `fixtures/validate/` contract executed through generated Kotlin and the host FFI DLL. */
class ValidateConformanceTest {
    private val root = File(requireNotNull(System.getProperty("chorus.fixtures")), "validate")

    @Test
    fun validateFixturesMatchTheSharedContract() {
        val files = root.listFiles().orEmpty().filter { it.extension == "json" }.sortedBy { it.name }
        assertTrue("No validate conformance fixtures found at $root", files.isNotEmpty())
        for (file in files) {
            val case = JSONObject(file.readText())
            assertEquals(file.name, "validate_op", case.getString("fn"))
            val args = case.getJSONArray("args")
            val raw = args.get(0).let { if (it is String) it else it.toString() }
            val expect = case.get("expect")
            if (expect is JSONObject && expect.optBoolean("error", false)) {
                try {
                    val got = validateOp(raw)
                    fail("${file.name}: expected error, got $got")
                } catch (e: CoreException) {
                    val expectedMessage = expect.optString("message", "")
                    if (expectedMessage.isNotEmpty()) {
                        assertTrue(
                            "${file.name}: expected message containing '$expectedMessage', got '${e.message}'",
                            e.message.orEmpty().contains(expectedMessage)
                        )
                    }
                }
            } else {
                assertEquals(file.name, expect.toString(), validateOp(raw))
            }
        }
    }
}
