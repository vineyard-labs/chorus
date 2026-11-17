package garden.vayne.chorus.core

import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.json.JSONTokener
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.chorus_ffi.CoreException
import uniffi.chorus_ffi.sealAd
import uniffi.chorus_ffi.sealApprove
import uniffi.chorus_ffi.sealApproveCheck
import uniffi.chorus_ffi.sealApproveCode
import uniffi.chorus_ffi.sealApproveCodeDecode
import uniffi.chorus_ffi.sealBound
import uniffi.chorus_ffi.sealClasses
import uniffi.chorus_ffi.sealClassify
import uniffi.chorus_ffi.sealCoordinates
import uniffi.chorus_ffi.sealDeviceMac
import uniffi.chorus_ffi.sealDeviceMacCheck
import uniffi.chorus_ffi.sealEciesUnwrap
import uniffi.chorus_ffi.sealEciesWrap
import uniffi.chorus_ffi.sealEnvelopeCheck
import uniffi.chorus_ffi.sealFileOpen
import uniffi.chorus_ffi.sealFilePlan
import uniffi.chorus_ffi.sealFileSeal
import uniffi.chorus_ffi.sealFingerprint
import uniffi.chorus_ffi.sealHkdf
import uniffi.chorus_ffi.sealIsPaddedLen
import uniffi.chorus_ffi.sealKeypair
import uniffi.chorus_ffi.sealKid
import uniffi.chorus_ffi.sealKidPublic
import uniffi.chorus_ffi.sealLinked
import uniffi.chorus_ffi.sealLinkedCheck
import uniffi.chorus_ffi.sealLinkedStatement
import uniffi.chorus_ffi.sealMac
import uniffi.chorus_ffi.sealMacStatement
import uniffi.chorus_ffi.sealMacVerify
import uniffi.chorus_ffi.sealOpen
import uniffi.chorus_ffi.sealPad
import uniffi.chorus_ffi.sealPaddedLen
import uniffi.chorus_ffi.sealProof
import uniffi.chorus_ffi.sealProofCheck
import uniffi.chorus_ffi.sealRecoveryCode
import uniffi.chorus_ffi.sealRecoveryCodeDecode
import uniffi.chorus_ffi.sealRecoveryMac
import uniffi.chorus_ffi.sealRecoveryMacCheck
import uniffi.chorus_ffi.sealRecoverySecret
import uniffi.chorus_ffi.sealRecoverySecretDecode
import uniffi.chorus_ffi.sealRequest
import uniffi.chorus_ffi.sealRequestCheck
import uniffi.chorus_ffi.sealRootFields
import uniffi.chorus_ffi.sealRootMac
import uniffi.chorus_ffi.sealRootMacCheck
import uniffi.chorus_ffi.sealRootSig
import uniffi.chorus_ffi.sealRootSigCheck
import uniffi.chorus_ffi.sealSeal
import uniffi.chorus_ffi.sealSealMulti
import uniffi.chorus_ffi.sealSealSig
import uniffi.chorus_ffi.sealSealSigCheck
import uniffi.chorus_ffi.sealSealSigInput
import uniffi.chorus_ffi.sealShamirCombine
import uniffi.chorus_ffi.sealShamirSplit
import uniffi.chorus_ffi.sealSigStatement
import uniffi.chorus_ffi.sealSign
import uniffi.chorus_ffi.sealTokenMac
import uniffi.chorus_ffi.sealTokenMacCheck
import uniffi.chorus_ffi.sealUnpad
import uniffi.chorus_ffi.sealUnwrap
import uniffi.chorus_ffi.sealVerify
import uniffi.chorus_ffi.sealWrap
import uniffi.chorus_ffi.sealWrapAd

/**
 * `fixtures/crypto/` (docs/ENCRYPTION.md §3, §4.9) through the generated Kotlin and the real host
 * library: every `*.json` there is read at test time, the function its `fn` names is called through
 * the UniFFI binding with the arguments in `args`, and the answer must be exactly `expect` — the
 * parsed value for a success, the stable error code for a refusal.
 *
 * The table below is the whole mapping from a fixture's `fn` to a binding; a case whose `fn` has no
 * entry fails instead of being skipped. Byte strings are base64url text, so nothing here decodes
 * them: one wrong argument type or one binding wired to the wrong entry point shows up as a diff.
 */
class SealConformanceTest {
    private val root = File(requireNotNull(System.getProperty("chorus.fixtures")))
    private val crypto = File(root, "crypto")

    /** A string argument; a JSON object or array argument is its JSON text (as core's harness does). */
    private fun JSONArray.text(i: Int): String = get(i).let { if (it is String) it else it.toString() }

    /** A `u32` argument; UniFFI's Kotlin binding takes `UInt` for one. */
    private fun JSONArray.uint(i: Int): UInt = getLong(i).toUInt()

    /** `fn` → the binding call, in the argument order of `fixtures/crypto/README.md`. */
    private val calls: Map<String, (JSONArray) -> String> = mapOf(
        "seal_padded_len" to { a -> sealPaddedLen(a.uint(0)) },
        "seal_is_padded_len" to { a -> sealIsPaddedLen(a.uint(0)) },
        "seal_pad" to { a -> sealPad(a.text(0)) },
        "seal_unpad" to { a -> sealUnpad(a.text(0)) },
        "seal_ad" to { a -> sealAd(a.text(0)) },
        "seal_envelope_check" to { a -> sealEnvelopeCheck(a.text(0)) },
        "seal_wrap_ad" to { a -> sealWrapAd(a.text(0), a.text(1), a.text(2)) },
        "seal_mac_statement" to { a -> sealMacStatement(a.text(0), a.text(1), a.text(2)) },
        "seal_sig_statement" to { a -> sealSigStatement(a.text(0), a.text(1), a.uint(2), a.text(3)) },
        "seal_kid_public" to { a -> sealKidPublic(a.text(0)) },
        "seal_recovery_code" to { a -> sealRecoveryCode(a.text(0)) },
        "seal_recovery_code_decode" to { a -> sealRecoveryCodeDecode(a.text(0)) },
        "seal_shamir_split" to { a -> sealShamirSplit(a.text(0), a.uint(1), a.uint(2), a.text(3)) },
        "seal_shamir_combine" to { a -> sealShamirCombine(a.text(0)) },
        "seal_file_plan" to { a -> sealFilePlan(a.uint(0), a.text(1)) },
        "seal_classes" to { a -> sealClasses(a.text(0)) },
        "seal_classify" to { a -> sealClassify(a.text(0)) },
        "seal_coordinates" to { a -> sealCoordinates(a.text(0), a.text(1)) },
        "seal_bound" to { a -> sealBound(a.text(0), a.text(1), a.text(2)) },
        "seal_root_fields" to { a -> sealRootFields(a.text(0)) },
        "seal_linked_statement" to { a -> sealLinkedStatement(a.text(0)) },
        "seal_seal_sig_input" to { a -> sealSealSigInput(a.text(0)) },
        "seal_recovery_secret" to { a -> sealRecoverySecret(a.text(0)) },
        "seal_recovery_secret_decode" to { a -> sealRecoverySecretDecode(a.text(0)) },
        "seal_approve_code" to { a -> sealApproveCode(a.text(0)) },
        "seal_approve_code_decode" to { a -> sealApproveCodeDecode(a.text(0)) },
        "seal_fingerprint" to { a -> sealFingerprint(a.text(0)) },
        "seal_root_mac" to { a -> sealRootMac(a.text(0)) },
        "seal_root_mac_check" to { a -> sealRootMacCheck(a.text(0)) },
        "seal_root_sig" to { a -> sealRootSig(a.text(0)) },
        "seal_root_sig_check" to { a -> sealRootSigCheck(a.text(0)) },
        "seal_device_mac" to { a -> sealDeviceMac(a.text(0)) },
        "seal_device_mac_check" to { a -> sealDeviceMacCheck(a.text(0)) },
        "seal_linked" to { a -> sealLinked(a.text(0)) },
        "seal_linked_check" to { a -> sealLinkedCheck(a.text(0)) },
        "seal_seal_sig" to { a -> sealSealSig(a.text(0)) },
        "seal_seal_sig_check" to { a -> sealSealSigCheck(a.text(0)) },
        "seal_token_mac" to { a -> sealTokenMac(a.text(0)) },
        "seal_token_mac_check" to { a -> sealTokenMacCheck(a.text(0)) },
        "seal_recovery_mac" to { a -> sealRecoveryMac(a.text(0)) },
        "seal_recovery_mac_check" to { a -> sealRecoveryMacCheck(a.text(0)) },
        "seal_approve" to { a -> sealApprove(a.text(0)) },
        "seal_approve_check" to { a -> sealApproveCheck(a.text(0)) },
        "seal_request" to { a -> sealRequest(a.text(0)) },
        "seal_request_check" to { a -> sealRequestCheck(a.text(0)) },
        "seal_proof" to { a -> sealProof(a.text(0)) },
        "seal_proof_check" to { a -> sealProofCheck(a.text(0)) },
        "seal_hkdf" to { a -> sealHkdf(a.text(0), a.text(1)) },
        "seal_kid" to { a -> sealKid(a.text(0)) },
        "seal_keypair" to { a -> sealKeypair(a.text(0)) },
        "seal_seal" to { a -> sealSeal(a.text(0)) },
        "seal_seal_multi" to { a -> sealSealMulti(a.text(0)) },
        "seal_open" to { a -> sealOpen(a.text(0)) },
        "seal_wrap" to { a -> sealWrap(a.text(0)) },
        "seal_unwrap" to { a -> sealUnwrap(a.text(0)) },
        "seal_ecies_wrap" to { a -> sealEciesWrap(a.text(0)) },
        "seal_ecies_unwrap" to { a -> sealEciesUnwrap(a.text(0)) },
        "seal_mac" to { a -> sealMac(a.text(0), a.text(1)) },
        "seal_mac_verify" to { a -> sealMacVerify(a.text(0), a.text(1), a.text(2)) },
        "seal_sign" to { a -> sealSign(a.text(0), a.text(1)) },
        "seal_verify" to { a -> sealVerify(a.text(0), a.text(1), a.text(2)) },
        "seal_file_seal" to { a -> sealFileSeal(a.text(0)) },
        "seal_file_open" to { a -> sealFileOpen(a.text(0)) },
    )

    /**
     * `fn`s core computes but UniFFI has no binding for yet: the whole-op entry points of
     * ENCRYPTION.md §3.3 and §8.2 (`seal_op_plan`, `seal_op_finish`, `seal_op_open`,
     * `seal_op_check`), whose exports come with E1d. The Rust run is their contract until then.
     */
    private val CORE_ONLY = setOf("seal_op_plan", "seal_op_finish", "seal_op_open", "seal_op_check")

    @Test
    fun sealingFixturesMatchTheSharedContract() {
        val files = crypto.listFiles().orEmpty().filter { it.extension == "json" }.sortedBy { it.name }
        assertTrue("No sealing fixtures found at $crypto", files.isNotEmpty())
        var run = 0
        var passed = 0
        var coreOnly = 0
        val failures = mutableListOf<String>()
        for (file in files) {
            val case = JSONObject(file.readText())
            val fn = case.getString("fn")
            val args = case.getJSONArray("args")
            run++
            // Core computes these, but UniFFI has no binding for them yet (E1d): the Rust run
            // (`cargo test -p chorus-core --features seal --test fixtures`) is their contract until
            // then. Named, and still counted below, so a new vector with no binding fails here
            // instead of being skipped silently.
            if (fn in CORE_ONLY) {
                coreOnly++
                continue
            }
            val call = calls[fn] ?: error("${file.name}: no binding is wired for the fixture fn `$fn`")
            val expect = case.get("expect")
            val refusal = (expect as? JSONObject)?.optBoolean("error") == true
            val result = runCatching { call(args) }
            val problem =
                if (refusal) problemOfRefusal(expect as JSONObject, result) else problemOfAnswer(expect, result)
            if (problem == null) passed++ else failures += "${file.name}: $problem"
        }
        assertTrue("${failures.size} of $run sealing case(s) failed:\n${failures.joinToString("\n")}", failures.isEmpty())
        assertEquals("every found fixture was run", files.size, run)
        println(
            "SealConformanceTest: $run cases ($coreOnly core-only), $passed passed " +
                "(${files.size} files in fixtures/crypto)",
        )
    }

    /** `null` when `result` answered exactly `expect`, else why it did not. */
    private fun problemOfAnswer(expect: Any?, result: Result<String>): String? {
        val thrown = result.exceptionOrNull()
        if (thrown != null) return "expected an answer, threw ${thrown::class.java.simpleName}: ${thrown.message}"
        val text = result.getOrThrow()
        val answered = runCatching { JSONTokener(text).nextValue() }.getOrElse { return "answered non-JSON `$text`" }
        val want = normalized(expect)
        val got = normalized(answered)
        return if (want == got) null else "expected $want, got $got"
    }

    /**
     * `null` when the call refused with exactly the code in `expect.message`. A refusal reaches
     * Kotlin as `CoreException.Invalid`; `reason` is the core's stable code and UniFFI renders the
     * message as `reason=<code>`, so the code is compared there, exactly and not as a substring.
     */
    private fun problemOfRefusal(expect: JSONObject, result: Result<String>): String? {
        val code = expect.getString("message")
        val thrown = result.exceptionOrNull() ?: return "expected the error $code, answered ${result.getOrNull()}"
        if (thrown !is CoreException.Invalid) return "expected the error $code, threw $thrown"
        if (thrown.reason != code) return "expected the error $code, got ${thrown.reason}"
        if (thrown.message != "reason=$code") return "expected the error $code, message is ${thrown.message}"
        return null
    }

    /** Parsed JSON as plain Kotlin values, so key order cannot matter and every value must match. */
    private fun normalized(value: Any?): Any? = when (value) {
        null, JSONObject.NULL -> null
        is JSONObject -> value.keys().asSequence().sorted().associateWith { normalized(value.get(it)) }
        is JSONArray -> (0 until value.length()).map { normalized(value.get(it)) }
        else -> value
    }
}
