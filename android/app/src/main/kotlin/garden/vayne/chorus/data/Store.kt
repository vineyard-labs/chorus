package garden.vayne.chorus.data

import android.content.Context
import android.database.Cursor
import android.database.sqlite.SQLiteDatabase
import androidx.room.Room
import garden.vayne.chorus.data.seal.Keyring
import garden.vayne.chorus.data.seal.SealKeyMigration
import org.json.JSONObject

/**
 * Room over SQLCipher stores the op replica and engine metadata. Every write from `takeChanges`
 * is one database transaction. The old plaintext prototype is copied and checked before removal.
 */
class Store(private val ctx: Context) {
    private val opened = lazy(LazyThreadSafetyMode.SYNCHRONIZED) {
        val file = ctx.getDatabasePath(SECURE_NAME)
        val passphrase = DatabaseKey.passphrase(ctx, file)
        System.loadLibrary("sqlcipher")
        val db = Room.databaseBuilder(ctx, ReplicaDatabase::class.java, SECURE_NAME)
            .openHelperFactory(net.zetetic.database.sqlcipher.SupportOpenHelperFactory(passphrase, null, true))
            .setJournalMode(androidx.room.RoomDatabase.JournalMode.WRITE_AHEAD_LOGGING)
            // 1 → 2 the record-aware contract (D-488), 2 → 3 the sealing keyring's table (ENCRYPTION §4.10),
            // 3 → 4 the rows of lost chats (D-453).
            // No destructive fallback: a version this build can't open stops here and keeps the file.
            .addMigrations(MIGRATION_1_2, SealKeyMigration.MIGRATION_2_3, MIGRATION_3_4)
            .build()
        db.openHelper.writableDatabase // verify the passphrase before reading or migrating anything
        migrateLegacy(db)
        DatabaseKey.markInitialized(ctx)
        db
    }
    private val database: ReplicaDatabase by opened

    /** Close the database (before [Erase] deletes its files); this Store is not used again. */
    fun close() {
        if (opened.isInitialized()) opened.value.close()
    }

    private val dao: ReplicaDao get() = database.replicaDao()

    fun get(key: String): String? = dao.get(key)

    fun put(key: String, value: String) {
        dao.put(StoredValue(key, value))
    }

    fun remove(key: String) = dao.deleteValue(key)
    /** CursorWindow is bounded independently of Binder. Read a large draft in one transaction,
     * in bounded binary chunks, so several long chat drafts cannot exceed a cursor row limit. */
    internal fun editorDraft(key: String): String? = database.runInTransaction(java.util.concurrent.Callable {
        val output = java.io.ByteArrayOutputStream()
        val chunkSize = 128 * 1024
        while (true) {
            val chunk = dao.valueChunk(key, output.size() + 1, chunkSize) ?: return@Callable null
            output.write(chunk)
            if (chunk.size < chunkSize) break
        }
        output.toString(Charsets.UTF_8.name())
    })
    internal fun editorDrafts(): List<StoredValue> = dao.editorDraftKeys().mapNotNull { key -> editorDraft(key)?.let { StoredValue(key, it) } }

    /** Every stored record for `CoreReplica.restoreRecords` ([savedRowsJson]): each with the key it is stored
     * under, so core refuses a row whose record is another id's. Stable order makes startup reproducible. */
    fun opsJson(): String = savedRowsJson(dao.ops())

    internal fun hasCreatedPost(accountId: String, postId: String): Boolean = dao.hasCreatedPost("account:$accountId", postId)

    /** Persist the core's record packet ([RecordPacket]) in one transaction; a packet it refuses writes nothing. */
    fun save(changesJson: String) {
        val packet = RecordPacket.parse(changesJson)
        database.runInTransaction {
            for (row in packet.rows) dao.put(row)
            packet.removed.takeIf { it.isNotEmpty() }?.let(dao::deleteOps)
            packet.meta?.let { dao.put(StoredValue("meta", it)) }
            dao.put(StoredValue("hlc", packet.hlc))
        }
    }

    /** Forget the local replica only on explicit sign-out. The server's op log remains intact. */
    fun wipe() {
        database.runInTransaction {
            dao.clearOps()
            dao.clearValues()
        }
    }

    /**
     * The sealing keyring (ENCRYPTION.md §4.10), in this database: nothing calls it yet, and
     * `wipe()` leaves the table as it leaves every other row (sign-out erases the whole database).
     */
    internal fun sealKeys(): Keyring = Keyring(database.sealKeyDao())

    private fun migrateLegacy(secure: ReplicaDatabase) {
        val file = ctx.getDatabasePath(LEGACY_NAME)
        if (!file.exists()) return
        val legacy = SQLiteDatabase.openDatabase(file.path, null, SQLiteDatabase.OPEN_READONLY)
        try {
            if (secure.replicaDao().get(MIGRATED) != "1") {
                // If an earlier run copied everything but crashed before marking completion,
                // compare it. Never overwrite a secure replica that differs from the old one.
                val hasSecureRows = secure.replicaDao().opCount() > 0 || secure.replicaDao().valueCount() > 0
                if (hasSecureRows) {
                    check(sameRows(legacy, secure)) { "The existing encrypted replica differs from the legacy database." }
                } else {
                    secure.runInTransaction {
                        legacy.rawQuery("SELECT id, json FROM ops", null).use { rows ->
                            while (rows.moveToNext()) secure.replicaDao().put(StoredOp(rows.getString(0), rows.getString(1)))
                        }
                        legacy.rawQuery("SELECT k, v FROM kv", null).use { rows ->
                            while (rows.moveToNext()) secure.replicaDao().put(StoredValue(rows.getString(0), rows.getString(1)))
                        }
                    }
                    check(sameRows(legacy, secure)) { "The encrypted copy did not match the legacy database." }
                }
                secure.replicaDao().put(StoredValue(MIGRATED, "1"))
            }
        } finally {
            legacy.close()
        }
        // The verified encrypted copy is the backup. Context.deleteDatabase removes WAL/SHM too.
        check(ctx.deleteDatabase(LEGACY_NAME) && !file.exists()) {
            "Could not remove the plaintext legacy database after migration."
        }
    }

    private fun sameRows(legacy: SQLiteDatabase, secure: ReplicaDatabase): Boolean {
        val encrypted = secure.openHelper.readableDatabase
        val pairs = listOf(
            "SELECT id, json FROM ops ORDER BY id" to "SELECT id, json FROM ops ORDER BY id",
            "SELECT k, v FROM kv ORDER BY k" to "SELECT k, v FROM kv WHERE k <> '$MIGRATED' ORDER BY k",
        )
        return pairs.all { (oldSql, newSql) ->
            legacy.rawQuery(oldSql, null).use { old ->
                encrypted.query(newSql).use { current -> sameCursor(old, current) }
            }
        }
    }

    private fun sameCursor(a: Cursor, b: Cursor): Boolean {
        while (true) {
            val nextA = a.moveToNext()
            val nextB = b.moveToNext()
            if (nextA != nextB) return false
            if (!nextA) return true
            if (a.getString(0) != b.getString(0) || a.getString(1) != b.getString(1)) return false
        }
    }

    internal companion object {
        /** The database files a fresh install doesn't have (D-152's erase). */
        val NAMES = listOf("chorus.db", "chorus-secure.db")
        const val LEGACY_NAME = "chorus.db"
        const val SECURE_NAME = "chorus-secure.db"
        const val MIGRATED = "__chorus_legacy_migrated__"
    }
}

internal fun removedOpIds(changes: JSONObject): List<String> =
    changes.optJSONArray("removed")?.let { ids ->
        (0 until ids.length()).map(ids::getString)
    } ?: emptyList()

/**
 * What Room keeps of the core's record-aware change packet (D-488 phase 2C, SYNC §7.3):
 * `{"v":2,"ops":[{"id","record_format":1,"json"}],"removed":[…],"meta_json"?,"hlc_last","local_ids":[…]}`.
 * A row is stored as `StoredOp(id, json)` with `json` the string the core wrote, and `meta_json` is the metadata
 * text: neither is read into Kotlin values and written again, so a receipt and every number keep their bytes.
 * `local_ids` is read by nothing: Android has no journal or handoff of unsaved writes (a failed save stops the
 * phone at `StorageError` and the next start reads the disk).
 */
/**
 * Stored rows as `CoreReplica.restoreRecords` reads them: each the core's saved-row wrapper
 * `{"id": key, "record_format": 1, "json": text}`, the text quoted as a string and never parsed. Without the key
 * a row stored under A whose record is B reached core as B alone: beside a real B the first body was kept, and
 * removals of B left A to come back at the next start (r16 medium). A row an older Chorus wrote (its
 * `JSONObject` text) is a bare record inside the wrapper, as before.
 */
internal fun savedRowsJson(rows: List<StoredOp>): String = rows.joinToString(prefix = "[", postfix = "]") {
    """{"id":${JSONObject.quote(it.id)},"record_format":1,"json":${JSONObject.quote(it.json)}}"""
}

internal class RecordPacket(val rows: List<StoredOp>, val removed: List<String>, val meta: String?, val hlc: String) {
    companion object {
        /** Refuses anything but a version 2 packet of format 1 rows, before anything is written. */
        fun parse(changesJson: String): RecordPacket {
            val c = JSONObject(changesJson)
            require(c.opt("v") == 2) { "not a record packet (v ${c.opt("v")}); nothing was saved" }
            val ops = c.getJSONArray("ops")
            val rows = (0 until ops.length()).map { i ->
                val row = ops.getJSONObject(i)
                require(row.opt("record_format") == 1) { "unsupported saved row format ${row.opt("record_format")}" }
                val id = row.opt("id") as? String ?: error("a saved row without an id")
                val json = row.opt("json") as? String ?: error("saved row $id without its record text")
                StoredOp(id, json)
            }
            val meta = if (c.has("meta_json") && !c.isNull("meta_json")) c.get("meta_json") as? String ?: error("metadata that is not text") else null
            val hlc = c.opt("hlc_last") as? String ?: error("a packet without its clock")
            return RecordPacket(rows, removedOpIds(c), meta, hlc)
        }
    }
}
