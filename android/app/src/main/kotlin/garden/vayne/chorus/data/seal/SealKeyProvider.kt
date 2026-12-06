package garden.vayne.chorus.data.seal

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.security.GeneralSecurityException
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.SecureRandom
import java.security.spec.ECGenParameterSpec
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * The seal key on disk cannot be read back on this device: the Keystore key that wraps it is
 * missing, was invalidated (`KeyPermanentlyInvalidatedException`, `UnrecoverableKeyException`) or
 * will not unwrap the file (`AEADBadTagException`), or the file itself is damaged. The seal key is
 * **not** reset — a new pair would strand every wrap addressed to the old SPKI — so the app must
 * send the person through approval of a new seal key (ENCRYPTION.md §4.1, §5.2). This is the one
 * typed failure [SealKeyStore] raises for a key that exists, and it never hides a silent
 * regeneration.
 */
internal class SealKeyLostException(message: String, cause: Throwable? = null) : IllegalStateException(message, cause)

/**
 * The platform half of the wrapped seal key: AES-256-GCM under the device's non-exportable Keystore
 * key ([AndroidWrappingKey] on a device, a plain JCA key in the JVM tests). [seal] gets a fresh IV
 * from the cipher, so the same plaintext never seals twice to the same bytes.
 */
internal interface WrappingKey {
    /** Whether the wrapping alias exists, even if its key can no longer be used. */
    fun exists(): Boolean

    /** `iv ‖ ciphertext ‖ tag` for `plain`. */
    fun seal(plain: ByteArray): ByteArray

    /** The plaintext of `iv ‖ ciphertext ‖ tag`; [SealKeyLostException] when the key is gone. */
    fun open(ivAndCiphertext: ByteArray): ByteArray

    /** Delete the wrapping key (D-152's erase). */
    fun erase()
}

/**
 * The seal key's material and its file (ENCRYPTION.md §4.1, §4.10).
 *
 * The file is `VERSION ‖ iv ‖ AES-256-GCM(PKCS#8 ‖ SPKI)`, written to a temporary file of its own
 * name, synced and renamed into place, so a crash leaves either the old key or the new one, never
 * half a key. The private half never exists on disk unwrapped.
 *
 * [material] and [eraseAll] run under one process-wide lock: two first callers (two threads asking
 * for the SPKI and the PKCS#8 at once) must get the *same* key pair, not two, and an erase must not
 * interleave with a write. The lock is the companion's, so every instance shares it. A second
 * process is excluded by the platform: the app's sealing runs in one process.
 *
 * Reading never generates a key. Enrollment may create one if there is no key file, registration
 * marker or wrapping alias. A surviving marker or alias with no file is evidence of key loss.
 */
internal class SealKeyProvider(
    private val file: File,
    private val wrapper: () -> WrappingKey,
    private val generate: () -> Pair<ByteArray, ByteArray>,
) {
    companion object {
        /** The file's format version, its first byte. */
        const val VERSION: Byte = 1

        /** A GCM IV in bytes; the tag is [TAG_BITS] bits. */
        const val IV_BYTES = 12
        const val TAG_BITS = 128

        /** The prefix of a temporary file. Each write makes its own name below it. */
        const val TEMP_PREFIX = "chorus-seal-key-v1."

        /** One lock for every instance: the key pair is made once, whatever the caller count. */
        private val LOCK = Any()
    }

    /** Kept alongside the key so loss of the wrapping alias cannot make enrollment start over. */
    val marker: File = File(file.parentFile, "${file.name}.registered")

    /** Read the existing (PKCS#8, SPKI). An absent file always raises [SealKeyLostException]. */
    fun material(): Pair<ByteArray, ByteArray> = synchronized(LOCK) {
        if (!file.exists()) throw missing()
        readAndMark()
    }

    /** Call during new-device enrollment. A partially lost identity still requires re-approval. */
    fun createForEnrollment(): Pair<ByteArray, ByteArray> = synchronized(LOCK) {
        if (file.exists()) return@synchronized readAndMark()
        val wrappingKey = wrapper()
        if (marker.exists() || wrappingKey.exists()) throw missing()
        make(wrappingKey)
    }

    private fun missing() = SealKeyLostException("the seal key file is missing: this device must be approved again")

    /** Forget the seal key and its wrapper (D-152's erase). */
    fun eraseAll() = synchronized(LOCK) {
        delete(file)
        // A temporary file from an interrupted write. Keep the marker until everything else is gone.
        file.parentFile?.listFiles { f ->
            f.name.startsWith(TEMP_PREFIX) && f.name.endsWith(".tmp")
        }?.forEach(::delete)
        wrapper().erase()
        delete(marker)
    }

    private fun delete(path: File) {
        check(path.delete() || !path.exists()) { "could not remove ${path.name}" }
    }

    private fun readAndMark(): Pair<ByteArray, ByteArray> {
        val material = read()
        ensureMarker()
        return material
    }

    private fun ensureMarker() {
        try {
            if (!marker.isFile && !marker.createNewFile()) {
                throw SealKeyLostException("could not record the existing seal key")
            }
        } catch (e: IOException) {
            throw SealKeyLostException("could not record the existing seal key", e)
        }
    }

    private fun read(): Pair<ByteArray, ByteArray> {
        val wrapped = try {
            file.readBytes()
        } catch (e: IOException) {
            throw SealKeyLostException("the seal key file could not be read", e)
        }
        if (wrapped.size <= 1 + IV_BYTES + TAG_BITS / 8 || wrapped[0] != VERSION) {
            throw SealKeyLostException("the seal key file is damaged")
        }
        // the wrapper throws SealKeyLostException when its key is missing or invalidated
        val plain = wrapper().open(wrapped.copyOfRange(1, wrapped.size))
        try {
            if (plain.size <= SPKI_LEN) throw SealKeyLostException("the seal key file is damaged")
            val spki = plain.copyOfRange(plain.size - SPKI_LEN, plain.size)
            try {
                requireCanonicalSpki(spki)
            } catch (e: IllegalArgumentException) {
                throw SealKeyLostException("the seal key is not a P-256 key this app can use", e)
            }
            return plain.copyOfRange(0, plain.size - SPKI_LEN) to spki
        } finally {
            // the joined PKCS#8 ‖ SPKI is the private key: only the two copies leave this scope
            plain.fill(0)
        }
    }

    private fun make(wrappingKey: WrappingKey): Pair<ByteArray, ByteArray> {
        val (pkcs8, spki) = generate()
        val material = pkcs8 + spki
        val wrapped = try {
            byteArrayOf(VERSION) + wrappingKey.seal(material)
        } finally {
            // the joined PKCS#8 ‖ SPKI is a secret too: the caller keeps only the two halves
            material.fill(0)
        }
        val directory = file.parentFile ?: throw IllegalStateException("the seal key has no directory")
        // a name of its own per write: two writers must never share one temporary file
        val temporary = File.createTempFile(TEMP_PREFIX, ".tmp", directory)
        try {
            FileOutputStream(temporary).use { output ->
                output.write(wrapped)
                output.fd.sync()
            }
            check(temporary.renameTo(file)) { "could not save the seal key" }
            ensureMarker()
        } finally {
            // after a successful rename the temporary name no longer exists; this only removes a
            // file whose rename failed
            temporary.delete()
        }
        return pkcs8 to spki
    }
}

/**
 * The Keystore's non-exportable AES-256-GCM key that wraps the seal key (§4.1, §4.10). Created during
 * enrollment and never exported. It does not require user authentication (a screen-lock change does not
 * invalidate it). A key that is gone or will not unwrap is [SealKeyLostException]: the app can then
 * offer to register a new seal key instead of crashing on a provider exception (§5.2).
 */
internal class AndroidWrappingKey(private val alias: String) : WrappingKey {
    companion object {
        /** The one message callers show: this device's seal key must be approved again. */
        const val LOST = "the seal key's wrapping key is missing or was invalidated: this device must be approved again"
    }

    private fun store(): KeyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    override fun exists(): Boolean = try {
        store().containsAlias(alias)
    } catch (e: GeneralSecurityException) {
        throw SealKeyLostException(LOST, e)
    } catch (e: IOException) {
        throw SealKeyLostException(LOST, e)
    }

    override fun seal(plain: ByteArray): ByteArray {
        val store = store()
        check(!store.containsAlias(alias)) { "the seal key wrapping alias already exists" }
        val key = KeyGenerator.getInstance(
            KeyProperties.KEY_ALGORITHM_AES,
            "AndroidKeyStore",
        ).run {
            init(
                KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setKeySize(256)
                    .build(),
            )
            generateKey()
        }
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, key)
        check(cipher.iv.size == SealKeyProvider.IV_BYTES) { "the Keystore gave an IV of ${cipher.iv.size} bytes" }
        return cipher.iv + cipher.doFinal(plain)
    }

    override fun open(ivAndCiphertext: ByteArray): ByteArray {
        // a Keystore key that is gone, reset or invalidated (KeyPermanentlyInvalidatedException and
        // UnrecoverableKeyException are both GeneralSecurityExceptions) means the wraps addressed
        // to this key's SPKI can no longer be opened here
        val key = try {
            store().getKey(alias, null) as? SecretKey ?: throw SealKeyLostException(LOST)
        } catch (e: GeneralSecurityException) {
            throw SealKeyLostException(LOST, e)
        } catch (e: IOException) {
            throw SealKeyLostException(LOST, e)
        }
        return try {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(
                Cipher.DECRYPT_MODE,
                key,
                GCMParameterSpec(SealKeyProvider.TAG_BITS, ivAndCiphertext, 0, SealKeyProvider.IV_BYTES),
            )
            cipher.doFinal(ivAndCiphertext, SealKeyProvider.IV_BYTES, ivAndCiphertext.size - SealKeyProvider.IV_BYTES)
        } catch (e: GeneralSecurityException) {
            // AEADBadTagException: the file was not wrapped by this key
            throw SealKeyLostException(LOST, e)
        }
    }

    override fun erase() {
        store().deleteEntry(alias)
    }
}

/** A fresh software P-256 key pair (as §4.1 says), as `(PKCS#8, SPKI)` with the canonical SPKI. */
internal fun generateP256(): Pair<ByteArray, ByteArray> {
    val generator = KeyPairGenerator.getInstance("EC").apply {
        initialize(ECGenParameterSpec("secp256r1"), SecureRandom())
    }
    val pair = generator.generateKeyPair()
    val pkcs8 = pair.private.encoded ?: error("the seal key has no PKCS#8 form")
    val spki = requireCanonicalSpki(pair.public.encoded ?: error("the seal key has no SPKI form"))
    return pkcs8 to spki
}
