package garden.vayne.chorus.data.seal

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
/**
 * The keyring's table logic (ENCRYPTION.md §4.10) against an in-memory [SealKeyDao] that answers
 * the same queries. The real table is the Room entity in the SQLCipher database: its SQL and the
 * 1 -> 2 migration are pinned by [SealKeyMigrationTest], and reading it on a device is part of the
 * device check.
 */
class KeyringTest {
    private class FakeDao : SealKeyDao {
        val rows = LinkedHashMap<String, StoredSealKey>()

        override fun put(key: StoredSealKey) {
            rows[key.kid] = key
        }

        override fun get(kid: String): StoredSealKey? = rows[kid]

        override fun getMany(kids: List<String>): List<StoredSealKey> = kids.mapNotNull { rows[it] }.sortedBy { it.kid }

        // SQLite sorts NULL epochs last under DESC, as this does (epochs are 1 or more)
        override fun forRole(role: String): List<StoredSealKey> = rows.values
            .filter { it.role == role }
            .sortedWith(compareByDescending<StoredSealKey> { it.epoch ?: Long.MIN_VALUE }.thenBy { it.kid })

        override fun clear() = rows.clear()
    }

    private fun key(kid: String, role: String = "audience", epoch: Long? = 1, scope: String? = "account:a", secret: Byte = 1) =
        Keyring.Key(kid, role, epoch, scope, byteArrayOf(secret, secret, 0, -1))

    @Test fun putAndGetKeepEveryColumnAndTheSecretBytes() {
        val dao = FakeDao()
        val ring = Keyring(dao)
        val k = key("k1", role = "space", epoch = 3, scope = "space:s", secret = 7)
        ring.put(k)
        assertEquals(k, ring.get("k1"))
        assertTrue(ring.get("k1")!!.secret.contentEquals(byteArrayOf(7, 7, 0, -1)))
        // nullable epoch and scope
        val bare = Keyring.Key("k2", "private", null, null, byteArrayOf())
        ring.put(bare)
        assertEquals(bare, ring.get("k2"))
        assertNull(ring.get("nope"))
    }

    @Test fun aSecondPutOfTheSameKidReplacesIt() {
        val ring = Keyring(FakeDao())
        ring.put(key("k1", secret = 1))
        ring.put(key("k1", secret = 2))
        assertEquals(byteArrayOf(2, 2, 0, -1).toList(), ring.get("k1")!!.secret.toList())
        assertEquals(1, ring.forRole("audience").size)
    }

    @Test fun getAllReturnsOnlyHeldKeysInKidOrder() {
        val ring = Keyring(FakeDao())
        ring.put(key("b"))
        ring.put(key("a"))
        ring.put(key("c"))
        assertEquals(listOf("a", "c"), ring.getAll(listOf("c", "missing", "a")).map { it.kid })
        assertEquals(emptyList<String>(), ring.getAll(emptyList()).map { it.kid })
    }

    /** A dao that records what it is asked, so the chunking and deduplication are visible. */
    private class RecordingDao(private val rows: FakeDao) : SealKeyDao {
        val queries = mutableListOf<List<String>>()
        override fun put(key: StoredSealKey) = rows.put(key)
        override fun get(kid: String): StoredSealKey? = rows.get(kid)
        override fun getMany(kids: List<String>): List<StoredSealKey> {
            queries.add(kids)
            return rows.getMany(kids)
        }
        override fun forRole(role: String): List<StoredSealKey> = rows.forRole(role)
        override fun clear() = rows.clear()
    }

    @Test fun getAllAsksForIdsInChunksOfAtMostFiveHundredWithoutRepeats() {
        // SQLite binds one parameter per id and refuses a statement over its limit: an envelope may
        // name any number of recipients, so the query is split, never truncated
        val rows = FakeDao()
        val dao = RecordingDao(rows)
        val ring = Keyring(dao)
        val kids = (0 until 1201).map { "k%04d".format(it) }
        for (kid in kids) ring.put(key(kid))
        assertEquals(Keyring.MAX_KIDS_PER_QUERY, 500)
        val found = ring.getAll(kids + kids + listOf(""))
        assertEquals(kids.size, found.size)
        assertEquals(kids.sorted(), found.map { it.kid })
        assertEquals(3, dao.queries.size)
        assertTrue(dao.queries.all { it.size <= Keyring.MAX_KIDS_PER_QUERY })
        assertTrue(dao.queries.all { query -> query.toSet().size == query.size })
        assertEquals(kids.toSet(), dao.queries.flatten().toSet())
    }

    @Test fun forRoleIsTheRolesNewestEpochFirst() {
        val ring = Keyring(FakeDao())
        ring.put(key("old", role = "space", epoch = 1))
        ring.put(key("new", role = "space", epoch = 4))
        ring.put(key("unversioned", role = "space", epoch = null))
        ring.put(key("other", role = "audience", epoch = 9))
        assertEquals(listOf("new", "old", "unversioned"), ring.forRole("space").map { it.kid })
        assertEquals(listOf("other"), ring.forRole("audience").map { it.kid })
        assertEquals(emptyList<String>(), ring.forRole("card").map { it.kid })
    }

    @Test fun eraseAllEmptiesTheTable() {
        val dao = FakeDao()
        val ring = Keyring(dao)
        ring.put(key("k1"))
        ring.put(key("k2", role = "space"))
        assertEquals(2, dao.rows.size)
        ring.eraseAll()
        assertTrue(dao.rows.isEmpty())
        assertNull(ring.get("k1"))
        assertEquals(emptyList<String>(), ring.forRole("audience").map { it.kid })
        assertEquals(emptyList<String>(), ring.getAll(listOf("k1", "k2")).map { it.kid })
    }

    @Test fun keysCompareByTheirSecretContentNotByArrayIdentity() {
        assertEquals(key("k1"), key("k1"))
        assertNotEquals(key("k1"), key("k1", secret = 2))
        assertNotEquals(key("k1"), key("k1", role = "space"))
        assertEquals(key("k1").hashCode(), key("k1").hashCode())
    }
}
