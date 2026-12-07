package garden.vayne.chorus.data.seal

import java.io.File
import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * The parts of [SealKeyStore] that decide bytes without an Android runtime: the DER-to-raw ECDSA
 * conversion (§4.1), the `seal_sig` statement and the canonical SPKI shape. The Keystore half
 * (wrapping, the key file) needs a device or an instrumented test; see the report.
 */
class SealKeyStoreTest {
    private fun integer(value: ByteArray): ByteArray {
        var v = value
        while (v.size > 1 && v[0] == 0.toByte()) v = v.copyOfRange(1, v.size)
        val body = if (v[0].toInt() and 0x80 != 0) byteArrayOf(0) + v else v
        return byteArrayOf(0x02, body.size.toByte()) + body
    }

    private fun der(r: ByteArray, s: ByteArray): ByteArray {
        val body = integer(r) + integer(s)
        return byteArrayOf(0x30, body.size.toByte()) + body
    }

    private fun padded(value: ByteArray): ByteArray = ByteArray(32 - value.size) + value

    @Test fun everyValueIsPaddedTo32Bytes() {
        val r = ByteArray(32) { (it + 1).toByte() }
        val s = ByteArray(32) { (0x40 + it).toByte() }
        assertArrayEquals(r + s, derEcdsaToRaw(der(r, s)))
    }

    @Test fun aLeadingZeroSignByteIsDropped() {
        // r needs the sign byte the Keystore writes when the high bit is set
        val r = byteArrayOf(0x80.toByte()) + ByteArray(31) { 0x11 }
        val s = byteArrayOf(0xff.toByte()) + ByteArray(31) { 0x22 }
        val raw = derEcdsaToRaw(der(r, s))
        assertEquals(64, raw.size)
        assertArrayEquals(r, raw.copyOfRange(0, 32))
        assertArrayEquals(s, raw.copyOfRange(32, 64))
        // the DER itself really carries a 33-byte INTEGER for each
        assertTrue(der(r, s).size > 68)
    }

    @Test fun aShortValueIsLeftPadded() {
        val r = byteArrayOf(0x05)
        val s = byteArrayOf(0x01, 0x02, 0x03)
        val raw = derEcdsaToRaw(der(r, s))
        assertArrayEquals(padded(r), raw.copyOfRange(0, 32))
        assertArrayEquals(padded(s), raw.copyOfRange(32, 64))
    }

    @Test fun oneZeroPaddedAndOneShortTogether() {
        val r = byteArrayOf(0x7f) // still 31 bytes of padding
        val s = byteArrayOf(0x90.toByte()) + ByteArray(31) { 0x33 } // sign byte in DER
        val raw = derEcdsaToRaw(der(r, s))
        assertArrayEquals(padded(r), raw.copyOfRange(0, 32))
        assertArrayEquals(s, raw.copyOfRange(32, 64))
    }

    @Test fun malformedDerIsRefused() {
        val ok = der(ByteArray(32) { 1 }, ByteArray(32) { 2 })
        // not a SEQUENCE
        assertThrows(IllegalArgumentException::class.java) { derEcdsaToRaw(ok.copyOf().also { it[0] = 0x31.toByte() }) }
        // trailing bytes
        assertThrows(IllegalArgumentException::class.java) { derEcdsaToRaw(ok + byteArrayOf(0)) }
        // a negative INTEGER (high bit set, no sign byte)
        val negative = byteArrayOf(0x02, 0x20) + ByteArray(32) { 0x80.toByte() } +
            byteArrayOf(0x02, 0x20) + ByteArray(32) { 0x01 }
        val outer = byteArrayOf(0x30, negative.size.toByte()) + negative
        assertThrows(IllegalArgumentException::class.java) { derEcdsaToRaw(outer) }
        // a value over 32 significant bytes (a leading zero sign byte is fine, a real 33rd byte
        // is not)
        val long = byteArrayOf(0x02, 0x21, 0x01) + ByteArray(32) { 0x44 } +
            byteArrayOf(0x02, 0x01, 0x01)
        val longOuter = byteArrayOf(0x30, long.size.toByte()) + long
        assertThrows(IllegalArgumentException::class.java) { derEcdsaToRaw(longOuter) }
        // a length running past the buffer
        assertThrows(IllegalArgumentException::class.java) { derEcdsaToRaw(byteArrayOf(0x30, 0x40, 0x02, 0x01, 0x01)) }
        // an empty signature
        assertThrows(IllegalArgumentException::class.java) { derEcdsaToRaw(byteArrayOf()) }
    }

    @Test fun theSealSigStatementIsTheOneInTheDesign() {
        val spki = ByteArray(SPKI_LEN) { it.toByte() }
        val message = sealKeyMessage("device_1", spki)
        val text = message.toString(Charsets.UTF_8)
        assertEquals("chorus-seal-key\ndevice_1\n" + b64url(spki), text)
        assertFalse(text.endsWith("\n"))
        assertTrue(text.startsWith("chorus-seal-key\n"))
        // base64url without padding: no '+', '/', '='
        val encoded = text.substringAfterLast('\n')
        assertFalse(encoded.contains('+') || encoded.contains('/') || encoded.contains('='))
    }

    @Test fun theCanonicalSpkiIsTheCoreFixture() {
        val fixtures = File(System.getProperty("chorus.fixtures") ?: "../fixtures")
        val case = JSONObject(File(fixtures, "crypto/keypair_scalar_1.json").readText())
        val spki = java.util.Base64.getUrlDecoder().decode(case.getJSONObject("expect").getString("spki"))
        assertEquals(91, spki.size)
        assertArrayEquals(spki, requireCanonicalSpki(spki.copyOf()))
        // a P-256 SPKI that is not 91 bytes, or whose prefix differs, is refused
        assertThrows(IllegalArgumentException::class.java) { requireCanonicalSpki(spki.copyOf(90)) }
        val changed = spki.copyOf().also { it[26] = 0x03.toByte() }
        assertThrows(IllegalArgumentException::class.java) { requireCanonicalSpki(changed) }
    }
}
