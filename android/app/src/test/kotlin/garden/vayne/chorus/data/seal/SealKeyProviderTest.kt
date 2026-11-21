package garden.vayne.chorus.data.seal

import java.io.File
import java.nio.file.Files
import java.util.Collections
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlin.concurrent.thread
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * [SealKeyProvider] away from the Keystore: the file format, the one-time creation, the process-wide
 * lock, the unique temporary name and the typed failure when the wrapping key is gone. The platform
 * half is a plain JCA AES-256-GCM key, which runs here.
 *
 * Not covered here, because it needs a device or an emulator: `AndroidKeyStore` itself (a
 * non-exportable hardware key, `KeyPermanentlyInvalidatedException` after a Keystore reset or a
 * fingerprint enrolment change, `UnrecoverableKeyException`), the app-private directory, and that
 * the Keystore gives a fresh 12-byte IV on every seal. Those platform failures become
 * [SealKeyLostException] through one `catch (GeneralSecurityException)` in
 * [AndroidWrappingKey.open].
 */
class SealKeyProviderTest {
    /** A [WrappingKey] backed by an in-memory AES-256-GCM key: what the Keystore does, minus the key. */
    private class FakeWrapper(private val key: SecretKey = randomKey()) : WrappingKey {
        var erased = false
            private set

        private var present = false

        override fun exists(): Boolean = present

        override fun seal(plain: ByteArray): ByteArray {
            present = true
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, key)
            return cipher.iv + cipher.doFinal(plain)
        }

        override fun open(ivAndCiphertext: ByteArray): ByteArray {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(
                Cipher.DECRYPT_MODE,
                key,
                GCMParameterSpec(SealKeyProvider.TAG_BITS, ivAndCiphertext, 0, SealKeyProvider.IV_BYTES),
            )
            return try {
                cipher.doFinal(
                    ivAndCiphertext,
                    SealKeyProvider.IV_BYTES,
                    ivAndCiphertext.size - SealKeyProvider.IV_BYTES,
                )
            } catch (e: Exception) {
                // the Keystore's version of this: the wrapping key cannot open these bytes
                throw SealKeyLostException(AndroidWrappingKey.LOST, e)
            }
        }

        override fun erase() {
            present = false
            erased = true
        }
    }

    /** A [WrappingKey] whose Keystore key is gone: `getKey(alias, null) == null` on a device. */
    private class MissingWrapper : WrappingKey {
        override fun exists(): Boolean = false

        override fun seal(plain: ByteArray): ByteArray = throw IllegalStateException("no wrapping key to seal with")

        override fun open(ivAndCiphertext: ByteArray): ByteArray = throw SealKeyLostException(AndroidWrappingKey.LOST)

        override fun erase() {}
    }

    private class Generated {
        var count = 0
            private set

        fun next(): Pair<ByteArray, ByteArray> {
            count++
            return generateP256()
        }
    }

    private companion object {
        fun randomKey(): SecretKey = KeyGenerator.getInstance("AES").apply { init(256) }.generateKey()

        fun directory(): File = Files.createTempDirectory("chorus-seal-key").toFile()

        fun provider(directory: File, wrapper: FakeWrapper, generated: Generated = Generated()) =
            SealKeyProvider(File(directory, "chorus-seal-key-v1"), { wrapper }, generated::next) to generated
    }

    @Test fun theFirstCallCreatesWrapsAndSavesTheKeyAndTheSecondReadsItBack() {
        val directory = directory()
        val (provider, generated) = provider(directory, FakeWrapper())
        val (pkcs8, spki) = provider.createForEnrollment()
        assertEquals(1, generated.count)
        assertEquals(SPKI_LEN, spki.size)
        // the file is one byte of version, then iv ‖ ciphertext ‖ tag: never the plaintext
        val bytes = File(directory, "chorus-seal-key-v1").readBytes()
        assertEquals(SealKeyProvider.VERSION, bytes[0])
        assertTrue(bytes.size > 1 + SealKeyProvider.IV_BYTES + 16)
        var leaked = false
        for (i in 0..bytes.size - pkcs8.size) {
            if (bytes.copyOfRange(i, i + pkcs8.size).contentEquals(pkcs8)) leaked = true
        }
        assertFalse("the private half is on disk unwrapped", leaked)
        // and the second call gives the same pair without making another
        val again = provider.material()
        assertArrayEquals(pkcs8, again.first)
        assertArrayEquals(spki, again.second)
        assertEquals(1, generated.count)
        // no temporary file is left behind, and the registration marker sits beside the key
        assertEquals(listOf("chorus-seal-key-v1", "chorus-seal-key-v1.registered"), directory.list()!!.sorted())
    }

    @Test fun firstCallersThroughSeparateProvidersGetOneKeyPair() {
        // `SealKeyStore` builds a provider per call, so the lock has to be shared, not per instance
        val directory = directory()
        val wrapper = FakeWrapper()
        val generated = Generated()
        val pairs = Collections.synchronizedList(mutableListOf<Pair<ByteArray, ByteArray>>())
        val threads = (1..8).map {
            thread {
                val instance = SealKeyProvider(File(directory, "chorus-seal-key-v1"), { wrapper }, generated::next)
                pairs.add(instance.createForEnrollment())
            }
        }
        threads.forEach { it.join() }
        assertEquals(1, generated.count)
        assertEquals(8, pairs.size)
        for (pair in pairs) {
            assertArrayEquals(pairs[0].first, pair.first)
            assertArrayEquals(pairs[0].second, pair.second)
        }
    }

    @Test fun aChangedWrappingKeyIsTypedAndNeverMakesANewKey() {
        val directory = directory()
        val generated = Generated()
        val first = SealKeyProvider(File(directory, "chorus-seal-key-v1"), { FakeWrapper() }, generated::next)
        first.createForEnrollment()
        assertEquals(1, generated.count)
        val file = File(directory, "chorus-seal-key-v1")
        val saved = file.readBytes()

        // the Keystore alias was reset and made again: the file cannot be opened under the new key
        // (the GCM tag fails, which is what AndroidWrappingKey maps to SealKeyLostException), and
        // nothing is written or regenerated
        val after = SealKeyProvider(File(directory, "chorus-seal-key-v1"), { FakeWrapper() }, generated::next)
        val lost = assertThrows(SealKeyLostException::class.java) { after.material() }
        assertTrue(lost.message!!.contains("approved again"))
        assertEquals(1, generated.count)
        assertArrayEquals(saved, file.readBytes())
    }

    @Test fun aMissingWrappingKeyIsTypedAndNeverMakesANewKey() {
        val directory = directory()
        val generated = Generated()
        val first = SealKeyProvider(File(directory, "chorus-seal-key-v1"), { FakeWrapper() }, generated::next)
        first.createForEnrollment()
        val file = File(directory, "chorus-seal-key-v1")
        val saved = file.readBytes()
        assertTrue(first.marker.delete())

        // the wrapped file is still there but the Keystore has no key under the alias (a restored
        // app-private copy without the Keystore, or a hardware reset): typed, never a new pair
        val after = SealKeyProvider(File(directory, "chorus-seal-key-v1"), { MissingWrapper() }, generated::next)
        val lost = assertThrows(SealKeyLostException::class.java) { after.material() }
        assertTrue(lost.message!!.contains("approved again"))
        assertThrows(SealKeyLostException::class.java) { after.createForEnrollment() }
        assertEquals(1, generated.count)
        assertArrayEquals(saved, file.readBytes())
    }

    @Test fun aDamagedFileIsTypedAndNeverReplaced() {
        val directory = directory()
        val (provider, generated) = provider(directory, FakeWrapper())
        provider.createForEnrollment()
        val file = File(directory, "chorus-seal-key-v1")
        // a version this build does not know
        val bytes = file.readBytes()
        bytes[0] = 9
        file.writeBytes(bytes)
        assertThrows(SealKeyLostException::class.java) { provider.material() }
        assertEquals(1, generated.count)
        // and a file cut short
        val truncated = byteArrayOf(SealKeyProvider.VERSION, 1, 2, 3)
        file.writeBytes(truncated)
        assertThrows(SealKeyLostException::class.java) { provider.material() }
        assertThrows(SealKeyLostException::class.java) { provider.createForEnrollment() }
        assertArrayEquals(truncated, file.readBytes())
        assertEquals(1, generated.count)
    }

    @Test fun aStaleTemporaryFileDoesNotGetInTheWay() {
        // the temporary name is made per write, so a file left under the prefix by a write that
        // died is not the one this write renames and cannot be half-written by it
        val directory = directory()
        val stale = File(directory, SealKeyProvider.TEMP_PREFIX + "stale.tmp")
        stale.writeBytes(byteArrayOf(7, 7, 7))
        val (provider, generated) = provider(directory, FakeWrapper())
        val (pkcs8, spki) = provider.createForEnrollment()
        assertEquals(1, generated.count)
        assertTrue(pkcs8.isNotEmpty())
        assertEquals(SPKI_LEN, spki.size)
        assertTrue("the stale temporary file is untouched", stale.exists())
    }

    @Test fun aMissingRegisteredKeyFileRequiresReapproval() {
        val directory = directory()
        val generated = Generated()
        val first = SealKeyProvider(File(directory, "chorus-seal-key-v1"), { FakeWrapper() }, generated::next)
        first.createForEnrollment()
        assertEquals(1, generated.count)
        assertTrue("a registration leaves its marker", first.marker.exists())
        // the wrapped file is gone (a restored app-private copy without the Keystore, a wiped
        // directory) while the Keystore alias may still exist: that is a lost seal key, not a first
        // run, and a new pair would strand every grant addressed to the old SPKI
        assertTrue(File(directory, "chorus-seal-key-v1").delete())
        val after = SealKeyProvider(File(directory, "chorus-seal-key-v1"), { FakeWrapper() }, generated::next)
        val lost = assertThrows(SealKeyLostException::class.java) { after.material() }
        assertTrue(lost.message!!.contains("approved again"))
        assertThrows(SealKeyLostException::class.java) { after.createForEnrollment() }
        assertEquals("the generator must not run on a lost registered key", 1, generated.count)
        assertFalse(File(directory, "chorus-seal-key-v1").exists())
    }

    @Test fun readingALegacyKeyRestoresTheRegistrationMarkerBeforeReturningIt() {
        val directory = directory()
        val wrapper = FakeWrapper()
        val (provider, generated) = provider(directory, wrapper)
        val original = provider.createForEnrollment()
        assertTrue(provider.marker.delete())
        val reopened = SealKeyProvider(File(directory, "chorus-seal-key-v1"), { wrapper }, generated::next)
        assertArrayEquals(original.second, reopened.material().second)
        assertTrue("a readable legacy file regains its marker", reopened.marker.exists())

        assertTrue(File(directory, "chorus-seal-key-v1").delete())
        assertThrows(SealKeyLostException::class.java) { reopened.material() }
        assertEquals(1, generated.count)
    }

    @Test fun lossOfKeyFileAndMarkerWithTheAliasStillPresentRequiresReapproval() {
        val directory = directory()
        val wrapper = FakeWrapper()
        val (provider, generated) = provider(directory, wrapper)
        provider.createForEnrollment()
        val keyFile = File(directory, "chorus-seal-key-v1")
        assertTrue(keyFile.delete())
        assertTrue(provider.marker.delete())

        val reopened = SealKeyProvider(keyFile, { wrapper }, generated::next)
        assertThrows(SealKeyLostException::class.java) { reopened.material() }
        assertThrows(SealKeyLostException::class.java) { reopened.createForEnrollment() }
        assertFalse(keyFile.exists())
        assertEquals(1, generated.count)
    }

    @Test fun lossOfAllLocalEvidenceNeverGeneratesDuringOrdinaryUse() {
        val directory = directory()
        val (provider, generated) = provider(directory, FakeWrapper())
        provider.createForEnrollment()
        val keyFile = File(directory, "chorus-seal-key-v1")
        assertTrue(keyFile.delete())
        assertTrue(provider.marker.delete())

        val reopened = SealKeyProvider(keyFile, { MissingWrapper() }, generated::next)
        assertThrows(SealKeyLostException::class.java) { reopened.material() }
        assertFalse(keyFile.exists())
        assertEquals(1, generated.count)
    }

    @Test fun eraseForgetsTheFileAndTheWrappingKeyBeforeTheNextEnrollment() {
        val directory = directory()
        val wrapper = FakeWrapper()
        val (provider, generated) = provider(directory, wrapper)
        val first = provider.createForEnrollment()
        val stale = File(directory, SealKeyProvider.TEMP_PREFIX + "stale.tmp")
        stale.writeBytes(byteArrayOf(1))
        provider.eraseAll()
        assertFalse(File(directory, "chorus-seal-key-v1").exists())
        assertTrue(wrapper.erased)
        assertFalse(provider.marker.exists())
        assertFalse(stale.exists())
        assertThrows(SealKeyLostException::class.java) { provider.material() }
        // A new enrollment can now install a key.
        val nextWrapper = FakeWrapper()
        val next = SealKeyProvider(File(directory, "chorus-seal-key-v1"), { nextWrapper }, generated::next)
        val second = next.createForEnrollment()
        assertEquals(2, generated.count)
        assertNotEquals(first.second.toList(), second.second.toList())
        assertArrayEquals(second.second, next.material().second)
    }

    @Test fun theWrappedLayoutIsVersionThenIvThenCiphertextAndTag() {
        val wrapper = FakeWrapper()
        val sealed = wrapper.seal(byteArrayOf(1, 2, 3))
        assertEquals(SealKeyProvider.IV_BYTES + 3 + 16, sealed.size)
        assertArrayEquals(byteArrayOf(1, 2, 3), wrapper.open(sealed))
    }
}
