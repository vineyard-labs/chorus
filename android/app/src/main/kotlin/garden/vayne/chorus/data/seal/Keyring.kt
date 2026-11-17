package garden.vayne.chorus.data.seal

import androidx.room.Dao
import androidx.room.Entity
import androidx.room.Insert
import androidx.room.OnConflictStrategy
import androidx.room.PrimaryKey
import androidx.room.Query

/**
 * One key the keyring holds (ENCRYPTION.md §4.10): its id, what it is for, the epoch and scope it
 * belongs to, and its secret bytes. The table lives in the app's SQLCipher database, protected
 * like the replica, so the keyring is a cache that survives a restart and is erased with the copy
 * (D-152). Everything in it but other accounts' pins (§4.7) can be rebuilt from the root and the
 * log (§4.10).
 */
@Entity(tableName = "seal_keys")
data class StoredSealKey(
    @PrimaryKey val kid: String,
    val role: String,
    val epoch: Long?,
    val scope: String?,
    val secret: ByteArray,
)

@Dao
interface SealKeyDao {
    @Insert(onConflict = OnConflictStrategy.REPLACE)
    fun put(key: StoredSealKey)

    @Query("SELECT * FROM seal_keys WHERE kid = :kid")
    fun get(kid: String): StoredSealKey?

    @Query("SELECT * FROM seal_keys WHERE kid IN (:kids) ORDER BY kid")
    fun getMany(kids: List<String>): List<StoredSealKey>

    @Query("SELECT * FROM seal_keys WHERE role = :role ORDER BY epoch DESC, kid")
    fun forRole(role: String): List<StoredSealKey>

    @Query("DELETE FROM seal_keys")
    fun clear()
}

/**
 * The device's keyring (§4.10): key id, role, epoch, scope and secret, in the replica's database.
 * Nothing calls it yet; the sealing engine (E3) and sign-out's erase (D-152) come later. A `role`
 * is one of the core's key roles (`private`, `audience`, `space`, `item`, `file`, `card`), the
 * `scope` is the account or space the key is for, and the secret is what core's HKDF labels take.
 */
internal class Keyring(private val dao: SealKeyDao) {
    companion object {
        /**
         * How many ids one `IN (…)` may carry: SQLite binds one variable per id and refuses a
         * statement over its limit (999 on older Android builds, 32766 on newer), and an envelope
         * may name any number of recipients. The query is split, not truncated.
         */
        const val MAX_KIDS_PER_QUERY = 500
    }

    data class Key(val kid: String, val role: String, val epoch: Long?, val scope: String?, val secret: ByteArray) {
        override fun equals(other: Any?): Boolean = other is Key &&
            kid == other.kid && role == other.role && epoch == other.epoch && scope == other.scope &&
            secret.contentEquals(other.secret)

        override fun hashCode(): Int {
            var h = kid.hashCode()
            h = 31 * h + role.hashCode()
            h = 31 * h + (epoch?.hashCode() ?: 0)
            h = 31 * h + (scope?.hashCode() ?: 0)
            h = 31 * h + secret.contentHashCode()
            return h
        }
    }

    fun put(key: Key) = dao.put(StoredSealKey(key.kid, key.role, key.epoch, key.scope, key.secret))

    fun get(kid: String): Key? = dao.get(kid)?.toKey()

    /**
     * The keys among `kids` this device holds, in key-id order; ids it doesn't know are left out.
     * The ids are deduplicated and asked for in chunks of [MAX_KIDS_PER_QUERY], so a list of any
     * length is one query per chunk rather than one statement over SQLite's variable limit.
     */
    fun getAll(kids: Collection<String>): List<Key> = kids
        .asSequence()
        .filter(String::isNotEmpty)
        .distinct()
        .toList()
        .chunked(MAX_KIDS_PER_QUERY)
        .flatMap { dao.getMany(it) }
        .sortedBy { it.kid }
        .map { it.toKey() }

    /** Every key of one role, newest epoch first (a role's current key is the first). */
    fun forRole(role: String): List<Key> = dao.forRole(role).map { it.toKey() }

    /** Forget every key (D-152's erase). */
    fun eraseAll() = dao.clear()

    private fun StoredSealKey.toKey() = Key(kid, role, epoch, scope, secret)
}
