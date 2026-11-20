package garden.vayne.chorus.data.seal

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.io.File
import java.io.FileOutputStream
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
 * A key that exists but cannot be unwrapped is [SealKeyLostException] and is never replaced; a
 * damaged file is the same failure. The same goes for a key file that has *gone* after a successful
 * registration: [marker] records that this installation had a seal key, so a lost file (a restored
 * app-private copy without the Keystore, a wipe of the directory) is a loss to be re-approved, not a
 * fresh install that mints a new pair under the same alias and strands every grant addressed to the
 * old SPKI.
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

    /**
     * The registration marker: present once this installation has made and saved a seal key. It is
     * what tells a lost key from a first run, because the Keystore alias alone cannot.
     */
    val marker: File = File(file.parentFile, "${file.name}.registered")

    /**
     * `(PKCS#8, SPKI)`: unwrapped from the file, or made, wrapped and saved on first use. A missing
     * file after a registration is [SealKeyLostException], never a new pair.
     */
    fun material(): Pair<ByteArray, ByteArray> = synchronized(LOCK) {
        when {
            file.exists() -> read()
            marker.exists() -> throw SealKeyLostException(
                "the registered seal key file is missing: this device must be approved again",
            )
            else -> make()
        }
    }

    /** Forget the seal key and its wrapper (D-152's erase). A later call makes a new pair. */
    fun eraseAll() {
        synchronized(LOCK) {
            file.delete()
            marker.delete()
            // a temporary file from a write that died; the prefix is this key's alone
            file.parentFile?.listFiles { f -> f.name.startsWith(TEMP_PREFIX) }?.forEach { it.delete() }
            wrapper().erase()
        }
    }

    private fun read(): Pair<ByteArray, ByteArray> {
        val wrapped = file.readBytes()
        if (wrapped.size <= 1 + IV_BYTES + TAG_BITS / 8 || wrapped[0] != VERSION) {
            throw SealKeyLostException("the seal key file is damaged")
        }
        // the wrapper throws SealKeyLostException when its key is missing or invalidated
        val plain = wrapper().open(wrapped.copyOfRange(1, wrapped.size))
        if (plain.size <= SPKI_LEN) throw SealKeyLostException("the seal key file is damaged")
        val spki = plain.copyOfRange(plain.size - SPKI_LEN, plain.size)
        try {
            requireCanonicalSpki(spki)
        } catch (e: IllegalArgumentException) {
            throw SealKeyLostException("the seal key is not a P-256 key this app can use", e)
        }
        return plain.copyOfRange(0, plain.size - SPKI_LEN) to spki
    }

    private fun make(): Pair<ByteArray, ByteArray> {
        val (pkcs8, spki) = generate()
        val wrapped = byteArrayOf(VERSION) + wrapper().seal(pkcs8 + spki)
        val directory = file.parentFile ?: throw IllegalStateException("the seal key has no directory")
        // a name of its own per write: two writers must never share one temporary file
        val temporary = File.createTempFile(TEMP_PREFIX, ".tmp", directory)
        try {
            FileOutputStream(temporary).use { output ->
                output.write(wrapped)
                output.fd.sync()
            }
            check(temporary.renameTo(file)) { "could not save the seal key" }
            // the registration marker comes after the key is in place: its presence means "this
            // installation has a seal key", so a later missing file is a loss, not a first run
            marker.writeBytes(ByteArray(0))
        } finally {
            // after a successful rename the temporary name no longer exists; this only removes a
            // file whose rename failed
            temporary.delete()
        }
        return pkcs8 to spki
    }
}

/**
 * The Keystore's non-exportable AES-256-GCM key that wraps the seal key (§4.1, §4.10). Made on
 * first use, never exported, not tied to user authentication (a screen-lock change does not
 * invalidate it). A key that is gone or will not unwrap is [SealKeyLostException]: the app can then
 * offer to register a new seal key instead of crashing on a provider exception (§5.2).
 */
internal class AndroidWrappingKey(private val alias: String) : WrappingKey {
    companion object {
        /** The one message callers show: this device's seal key must be approved again. */
        const val LOST = "the seal key's wrapping key is missing or was invalidated: this device must be approved again"
    }

    private fun store(): KeyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    override fun seal(plain: ByteArray): ByteArray {
        val store = store()
        val key = (store.getKey(alias, null) as? SecretKey) ?: KeyGenerator.getInstance(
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
