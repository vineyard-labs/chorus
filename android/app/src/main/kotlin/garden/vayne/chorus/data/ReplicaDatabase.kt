package garden.vayne.chorus.data

import androidx.room.Dao
import androidx.room.Database
import androidx.room.Entity
import androidx.room.Insert
import androidx.room.OnConflictStrategy
import androidx.room.PrimaryKey
import androidx.room.Query
import androidx.room.RoomDatabase
import androidx.room.migration.Migration
import androidx.sqlite.db.SupportSQLiteDatabase
import garden.vayne.chorus.data.seal.SealKeyDao
import garden.vayne.chorus.data.seal.StoredSealKey

/** Durable input to the pure Rust replica. The projected UI model is rebuilt from these ops. */
@Entity(tableName = "ops")
data class StoredOp(@PrimaryKey val id: String, val json: String)

@Entity(tableName = "kv")
data class StoredValue(@PrimaryKey val k: String, val v: String)

@Dao
interface ReplicaDao {
    @Query("SELECT v FROM kv WHERE k = :key")
    fun get(key: String): String?

    /** Every stored row with the key it is stored under (core checks the record is that key's). */
    @Query("SELECT id, json FROM ops ORDER BY id")
    fun ops(): List<StoredOp>

    @Query("SELECT COUNT(*) FROM ops")
    fun opCount(): Int

    @Query("SELECT EXISTS(SELECT 1 FROM ops WHERE json_extract(json, '$.kind') = 'post.create' AND json_extract(json, '$.scope') = :scope AND json_extract(json, '$.entity_id') = :postId)")
    fun hasCreatedPost(scope: String, postId: String): Boolean

    @Query("SELECT COUNT(*) FROM kv")
    fun valueCount(): Int

    @Insert(onConflict = OnConflictStrategy.REPLACE)
    fun put(op: StoredOp)

    @Insert(onConflict = OnConflictStrategy.REPLACE)
    fun put(value: StoredValue)

    @Query("DELETE FROM ops")
    fun clearOps()

    @Query("DELETE FROM ops WHERE id IN (:ids)")
    fun deleteOps(ids: List<String>)

    @Query("DELETE FROM kv")
    fun clearValues()

    @Query("DELETE FROM kv WHERE k = :key")
    fun deleteValue(key: String)

    @Query("SELECT k FROM kv WHERE k LIKE 'editor-draft-v1:%'")
    fun editorDraftKeys(): List<String>

    @Query("SELECT substr(CAST(v AS BLOB), :start, :length) FROM kv WHERE k = :key")
    fun valueChunk(key: String, start: Int, length: Int): ByteArray?
}

/**
 * Version 2 is the core's record-aware contract (D-488 phase 2C): `ops.json` is the record text Rust wrote and
 * `kv["meta"]` its metadata text, both stored as given. The tables are the same as version 1's.
 * Version 3 adds the sealing keyring's table `seal_keys` (ENCRYPTION.md §4.10); 2 → 3 is
 * [garden.vayne.chorus.data.seal.SealKeyMigration.MIGRATION_2_3]. The ops and values are untouched.
 * Version 4: a saved row may be of a chat this account lost (D-453, SYNC.md §6.5 "A lost chat"), which 3 would show
 * again, offer to the server or let go of. Nothing is stated to a server (`access1`) before this fence.
 */
@Database(entities = [StoredOp::class, StoredValue::class, StoredSealKey::class], version = 4, exportSchema = true)
abstract class ReplicaDatabase : RoomDatabase() {
    abstract fun replicaDao(): ReplicaDao
    abstract fun sealKeyDao(): SealKeyDao
}

/**
 * Room 1 → 2 changes nothing: same tables, and every row an older Chorus wrote (its `JSONObject` text of a
 * record, its metadata object's text) is a bare record the core's record reader takes as it is, until a save
 * rewrites it. The version is the fence: an older Chorus has no 2 → 1 step and no destructive fallback, so it
 * refuses to open this file and leaves it as it is. Room runs the step inside the open helper's upgrade
 * transaction, so a failure leaves version 1 and its rows. Never add a destructive fallback here.
 */
internal val MIGRATION_1_2 = object : Migration(1, 2) {
    override fun migrate(db: SupportSQLiteDatabase) = Unit
}

/** Room 3 → 4 changes nothing either: the version alone keeps an older Chorus from the rows of a lost chat (D-453). */
internal val MIGRATION_3_4 = object : Migration(3, 4) {
    override fun migrate(db: SupportSQLiteDatabase) = Unit
}
