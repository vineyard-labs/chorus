package garden.vayne.chorus.data.seal

import android.content.Context
import garden.vayne.chorus.data.DeviceKey
import java.io.File
import java.security.KeyFactory
import java.security.spec.PKCS8EncodedKeySpec
import java.util.Base64

/**
 * This device's seal key (ENCRYPTION.md §4.1, §4.10): the P-256 key pair ECDH runs with in core.
 *
 * The private half is PKCS#8 wrapped by a non-exportable Android Keystore AES-256-GCM key
 * (`chorus_seal_wrap`, made during enrollment) and kept in `noBackupFilesDir`, the pattern of
 * `DatabaseKey`; the public half rides with it as its 91-byte SPKI, and the wrapped plaintext is
 * `PKCS#8 ‖ SPKI`, so the two can never disagree. [`SealKeyProvider`] holds the file, the lock and
 * the typed failure; this object is the app's entry point. Sign-out erases the key with the copy
 * (D-152, [eraseAll]).
 *
 * §4.1's `seal_sig` is made by the existing device key ([DeviceKey]): the harness signs
 * `"chorus-seal-key\n" + device_id + "\n" + b64(SPKI(seal key))`, the Keystore answers DER, and
 * [derEcdsaToRaw] turns that into the 64 raw bytes the server verifies.
 */
internal object SealKeyStore {
    /** The Keystore key that wraps the seal key's PKCS#8 (§4.1). */
    private const val ALIAS = "chorus_seal_wrap"
    private const val FILE = "chorus-seal-key-v1"

    /**
     * Prepare the SPKI during new-device enrollment. For an existing device, use [spki] and
     * handle key loss through explicit re-approval.
     */
    fun createForEnrollment(context: Context): ByteArray = publicSpki(provider(context).createForEnrollment())

    /** The seal key's private half, PKCS#8, for core's ECIES unwrap (`seal_ecies_unwrap`). */
    fun pkcs8(context: Context): ByteArray = provider(context).material().first

    /** The seal key's public half: the 91-byte SPKI the server is told (§4.1). */
    fun spki(context: Context): ByteArray = publicSpki(provider(context).material())

    private fun publicSpki(pair: Pair<ByteArray, ByteArray>): ByteArray =
        try {
            pair.second
        } finally {
            pair.first.fill(0)
        }

    /** [pkcs8] as base64url without padding, the form core's `seal_ecies_unwrap` takes. */
    fun pkcs8Base64(context: Context): String {
        // the private half is a secret even on its way into text: the array is zeroed afterwards
        val privateHalf = pkcs8(context)
        try {
            return b64url(privateHalf)
        } finally {
            privateHalf.fill(0)
        }
    }

    /**
     * `seal_sig` for this device (§4.1): the device key's ECDSA over the seal key's SPKI, as the
     * 64 bytes `r ‖ s`, base64url without padding.
     */
    fun sealSig(context: Context, deviceId: String): String {
        val message = sealKeyMessage(deviceId, spki(context))
        val der = Base64.getDecoder().decode(DeviceKey.sign(message))
        return b64url(derEcdsaToRaw(der))
    }

    /**
     * Forget the seal key and its wrapper (D-152's erase). Throws
     * nothing for a key that does not exist.
     */
    fun eraseAll(context: Context) {
        provider(context).eraseAll()
    }

    /**
     * The file, the platform wrapper and the generator for this device. A key that exists but
     * cannot be unwrapped throws [SealKeyLostException] rather than making a new pair: wraps
     * addressed to the old SPKI would be unreadable otherwise.
     */
    private fun provider(context: Context) = SealKeyProvider(
        file = File(context.noBackupFilesDir, FILE),
        wrapper = { AndroidWrappingKey(ALIAS) },
        generate = ::generateP256,
    )
}

/** The seal key's SPKI length: a P-256 SubjectPublicKeyInfo with the uncompressed point. */
internal const val SPKI_LEN = 91

/**
 * The fixed DER prefix of a P-256 SPKI: `SEQUENCE { AlgorithmIdentifier { id-ecPublicKey,
 * prime256v1 }, BIT STRING 0x00 0x04 … }` followed by X and Y. Core's `keys::crypto::spki`
 * produces exactly these 27 bytes (§4.9), so a key whose shape differs is refused rather than
 * sent to the server.
 */
internal val CANONICAL_SPKI_PREFIX: ByteArray = byteArrayOf(
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86.toByte(), 0x48, 0xce.toByte(), 0x3d, 0x02, 0x01,
    0x06, 0x08, 0x2a, 0x86.toByte(), 0x48, 0xce.toByte(), 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
    0x04,
)

/** The SPKI when it is the 91-byte uncompressed form core expects; throws otherwise. */
internal fun requireCanonicalSpki(spki: ByteArray): ByteArray {
    require(spki.size == SPKI_LEN) { "a P-256 SPKI is $SPKI_LEN bytes, not ${spki.size}" }
    require(spki.copyOfRange(0, CANONICAL_SPKI_PREFIX.size).contentEquals(CANONICAL_SPKI_PREFIX)) {
        "the SPKI is not a P-256 uncompressed-point key"
    }
    return spki
}

/** The bytes the device key signs for `seal_sig` (§4.1): no trailing newline. */
internal fun sealKeyMessage(deviceId: String, spki: ByteArray): ByteArray =
    "chorus-seal-key\n$deviceId\n${b64url(spki)}".toByteArray(Charsets.UTF_8)

/** Base64url without padding, the form §3.1/§4.9 use for every byte string. */
internal fun b64url(bytes: ByteArray): String = Base64.getUrlEncoder().withoutPadding().encodeToString(bytes)

/**
 * ECDSA DER `SEQUENCE { INTEGER r, INTEGER s }` to the raw `r ‖ s`, 64 bytes (a JCA signature is
 * DER; core and the server take the raw form, §4.1). A leading zero byte is only the sign byte of
 * a positive INTEGER and is dropped; a value shorter than 32 bytes is left-padded with zeros; a
 * value over 32 bytes, a negative INTEGER or anything past the sequence is refused.
 */
internal fun derEcdsaToRaw(der: ByteArray): ByteArray {
    var at = 0
    fun length(): Int {
        require(at < der.size) { "a DER length is missing" }
        val first = der[at++].toInt() and 0xff
        if (first < 0x80) return first
        val count = first and 0x7f
        require(count in 1..2 && at + count <= der.size) { "a DER length is malformed" }
        var value = 0
        repeat(count) { value = (value shl 8) or (der[at++].toInt() and 0xff) }
        return value
    }
    fun integer(): ByteArray {
        require(at < der.size && der[at++] == 0x02.toByte()) { "an ECDSA value is not an INTEGER" }
        val size = length()
        require(at + size <= der.size) { "an ECDSA value runs past the signature" }
        val value = der.copyOfRange(at, at + size)
        at += size
        require(value.isNotEmpty()) { "an ECDSA value is empty" }
        require(value[0].toInt() and 0x80 == 0) { "an ECDSA value is negative" }
        var start = 0
        while (start < value.size && value[start] == 0.toByte()) start++
        val significant = value.copyOfRange(start, value.size)
        require(significant.size <= 32) { "an ECDSA value is over 32 bytes" }
        return ByteArray(32 - significant.size) + significant
    }
    require(der.size >= 8 && der[0] == 0x30.toByte()) { "not an ECDSA signature" }
    at = 1
    val sequence = length()
    require(at + sequence == der.size) { "the ECDSA sequence length is wrong" }
    val r = integer()
    val s = integer()
    require(at == der.size) { "the ECDSA signature has trailing bytes" }
    return r + s
}
