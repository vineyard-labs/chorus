package garden.vayne.chorus.data.seal

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Nothing the sealing keys live in is backed up or transferred off the device (ENCRYPTION.md §4.1,
 * §4.10; D-152).
 *
 * Two places hold them: the copy's SQLCipher database, whose `seal_keys` table is the keyring, and
 * the wrapped seal key file in `noBackupFilesDir`. The manifest sets `android:allowBackup="false"`,
 * which turns off Auto Backup, device-to-device transfer and `adb backup` for the whole app, so the
 * database (and every file in it) is out; `noBackupFilesDir` is excluded from backup by the platform
 * even if backup were on. This test pins the manifest attribute and the source's use of
 * `noBackupFilesDir` — it does not run a backup, so a runtime proof still needs a device.
 */
class SealBackupExclusionsTest {
    private fun manifest(): String {
        val path = System.getProperty("chorus.manifest") ?: "src/main/AndroidManifest.xml"
        val file = File(path).takeIf { it.isFile } ?: File("app/$path")
        assertTrue("the app manifest is at $path", file.isFile)
        return file.readText()
    }

    @Test fun theAppAllowsNoBackupAtAll() {
        val text = manifest()
        assertTrue(
            "android:allowBackup=\"false\" keeps the keyring's database and the wrapped seal key off\n$text",
            Regex("""android:allowBackup\s*=\s*"false"""").containsMatchIn(text),
        )
        assertFalse(
            "a backup rule would only matter if backup were on; it must not be",
            Regex("""android:(fullBackupContent|dataExtractionRules)\s*=""").containsMatchIn(text),
        )
    }

    @Test fun theSealKeyFileLivesOutsideAnyBackupEvenIfBackupWereTurnedOn() {
        // `noBackupFilesDir` is the platform's own exclusion list; the seal key is read and written
        // only through SealKeyStore, which names it there
        val source = File("src/main/kotlin/garden/vayne/chorus/data/seal/SealKeyStore.kt")
            .takeIf { it.isFile } ?: File("app/src/main/kotlin/garden/vayne/chorus/data/seal/SealKeyStore.kt")
        assertTrue("SealKeyStore.kt is at the module's source root", source.isFile)
        val text = source.readText()
        assertTrue(
            "the wrapped seal key is read and written in noBackupFilesDir only",
            text.contains("File(context.noBackupFilesDir,"),
        )
        assertFalse("the seal key file must not sit in filesDir", text.contains("context.filesDir"))
    }
}
