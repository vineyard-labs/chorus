package garden.vayne.chorus.data

import androidx.room.migration.Migration
import androidx.sqlite.db.SupportSQLiteDatabase
import org.json.JSONObject
import java.io.File
import java.lang.reflect.Proxy
import java.sql.Connection
import java.sql.DriverManager

/**
 * The replica database as a real SQLite file on the JVM (Room itself needs a device). Tables, setup queries and
 * version come from Room's exported schema (`app/schemas`), so the file is the one Room made at that version.
 * [upgrade] runs a [Migration] the way the open helper does: one transaction holding the step, Room's check of
 * the tables against the new schema, its identity row and the new `user_version`; any failure rolls all of it
 * back. SQLCipher is SQLite with encrypted pages, so what a row holds is the same.
 */
internal class RoomFile private constructor(val file: File, val conn: Connection) : AutoCloseable {
    override fun close() = conn.close()

    fun userVersion(): Int = conn.createStatement().use { s -> s.executeQuery("PRAGMA user_version").use { it.next(); it.getInt(1) } }

    /** `(id, json)` in the DAO's order (`opJson` reads `ORDER BY id`). */
    fun ops(): List<Pair<String, String>> = rows("SELECT id, json FROM ops ORDER BY id")
    fun values(): List<Pair<String, String>> = rows("SELECT k, v FROM kv ORDER BY k")
    fun value(k: String): String? = values().firstOrNull { it.first == k }?.second

    /** `Store.opsJson`: each stored text in its key's wrapper ([savedRowsJson]), never parsed. */
    fun opsJson(): String = savedRowsJson(ops().map { StoredOp(it.first, it.second) })

    /** Version 1's `Store.opsJson`: the stored texts joined, for the legacy reader. */
    fun bareOpsJson(): String = ops().joinToString(prefix = "[", postfix = "]") { it.second }

    private fun rows(sql: String): List<Pair<String, String>> = conn.createStatement().use { s ->
        s.executeQuery(sql).use { r -> buildList { while (r.next()) add(r.getString(1) to r.getString(2)) } }
    }

    /** `@Insert(onConflict = REPLACE)` of the DAO. */
    fun putOp(id: String, json: String) = put("INSERT OR REPLACE INTO ops (id, json) VALUES (?, ?)", id, json)
    fun putValue(k: String, v: String) = put("INSERT OR REPLACE INTO kv (k, v) VALUES (?, ?)", k, v)
    fun deleteOps(ids: List<String>) = ids.forEach { id ->
        conn.prepareStatement("DELETE FROM ops WHERE id = ?").use { it.setString(1, id); it.executeUpdate() }
    }

    private fun put(sql: String, a: String, b: String) {
        conn.prepareStatement(sql).use { it.setString(1, a); it.setString(2, b); it.executeUpdate() }
    }

    /** `runInTransaction`: all or nothing. */
    fun <T> inTransaction(block: () -> T): T {
        conn.autoCommit = false
        try {
            return block().also { conn.commit() }
        } catch (e: Throwable) {
            conn.rollback()
            throw e
        } finally {
            conn.autoCommit = true
        }
    }

    /** Open at [to] from the file's version, as Room's open helper does; [failAfterStep] stands for anything
     * that throws once the step ran (Room's table check, the identity write, the process dying). */
    fun upgrade(migration: Migration, to: Int, failAfterStep: Boolean = false) {
        val target = RoomSchemas.schema(to)
        inTransaction {
            check(userVersion() == migration.startVersion && migration.endVersion == to) { "no step from ${userVersion()} to $to" }
            migration.migrate(supportDb())
            RoomSchemas.check(this, target)
            if (failAfterStep) error("the upgrade was interrupted")
            exec(target.getJSONArray("setupQueries"))
            conn.createStatement().use { it.execute("PRAGMA user_version = $to") }
        }
    }

    private fun exec(sqls: org.json.JSONArray) = conn.createStatement().use { s ->
        for (i in 0 until sqls.length()) s.execute(sqls.getString(i))
    }

    /**
     * The `SupportSQLiteDatabase` a migration step gets, over this connection. It does what a step may need
     * (`execSQL`) and fails loudly on anything else, so a step that does more says so here first. Every call is
     * recorded in [calls].
     */
    val calls = mutableListOf<String>()

    private fun supportDb(): SupportSQLiteDatabase = Proxy.newProxyInstance(
        SupportSQLiteDatabase::class.java.classLoader, arrayOf(SupportSQLiteDatabase::class.java),
    ) { _, method, args ->
        calls += method.name
        when (method.name) {
            "execSQL" -> {
                require(args.size == 1) { "execSQL with bind arguments: extend RoomFile.supportDb" }
                conn.createStatement().use { it.execute(args[0] as String) }
                null
            }
            "toString" -> "RoomFile(${file.name})"
            "hashCode" -> System.identityHashCode(this)
            "equals" -> false
            else -> throw UnsupportedOperationException("${method.name}: extend RoomFile.supportDb")
        }
    } as SupportSQLiteDatabase

    companion object {
        /** A new file made by Room at [version] (its `onCreate`), empty. */
        fun create(dir: File, version: Int): RoomFile {
            val file = File(dir, "chorus-secure-v$version.db")
            val f = RoomFile(file, DriverManager.getConnection("jdbc:sqlite:${file.absolutePath}"))
            val schema = RoomSchemas.schema(version)
            f.inTransaction {
                val entities = schema.getJSONArray("entities")
                f.conn.createStatement().use { s ->
                    for (i in 0 until entities.length()) {
                        val e = entities.getJSONObject(i)
                        s.execute(e.getString("createSql").replace("\${TABLE_NAME}", e.getString("tableName")))
                    }
                }
                f.exec(schema.getJSONArray("setupQueries"))
                f.conn.createStatement().use { it.execute("PRAGMA user_version = $version") }
            }
            return f
        }
    }
}

/** Room's exported schemas of [ReplicaDatabase] (`app/schemas`, written by kapt at each build). */
internal object RoomSchemas {
    private val dir = File(System.getProperty("chorus.roomSchemas") ?: "schemas", "garden.vayne.chorus.data.ReplicaDatabase")

    fun schema(version: Int): JSONObject = JSONObject(File(dir, "$version.json").readText()).getJSONObject("database")

    /** The tables as Room's post-migration check reads them (`TableInfo`): columns, affinity, not null, key.
     * Room's export leaves `notNull` out of a nullable column (`seal_keys.epoch`, `.scope`). */
    fun tables(schema: JSONObject): Map<String, List<String>> {
        val entities = schema.getJSONArray("entities")
        return (0 until entities.length()).associate { i ->
            val e = entities.getJSONObject(i)
            val key = e.getJSONObject("primaryKey").getJSONArray("columnNames").let { k -> (0 until k.length()).map(k::getString) }
            val fields = e.getJSONArray("fields")
            e.getString("tableName") to (0 until fields.length()).map { n ->
                val f = fields.getJSONObject(n)
                val col = f.getString("columnName")
                "$col ${f.getString("affinity")} notNull=${f.optBoolean("notNull", false)} pk=${key.indexOf(col) + 1}"
            }.sorted()
        }
    }

    /** Throws as Room does when the file's tables are not [schema]'s. */
    fun check(f: RoomFile, schema: JSONObject) {
        for ((table, want) in tables(schema)) {
            val have = f.conn.createStatement().use { s ->
                s.executeQuery("PRAGMA table_info(`$table`)").use { r ->
                    buildList {
                        while (r.next()) add("${r.getString("name")} ${r.getString("type")} notNull=${r.getInt("notnull") == 1} pk=${r.getInt("pk")}")
                    }
                }
            }.sorted()
            check(have == want) { "Migration didn't properly handle: $table\n Expected: $want\n Found: $have" }
        }
    }
}
