package garden.vayne.chorus.data.seal

import androidx.room.migration.Migration
import androidx.sqlite.db.SupportSQLiteDatabase

/**
 * The replica database's 1 → 2 migration (ENCRYPTION.md §4.10): the sealing keyring's table joins
 * the ops and values in the same SQLCipher database, so it is protected like the replica and goes
 * with it when the database is deleted (D-152).
 *
 * [SQL] is the exact `CREATE TABLE` Room's schema export gives the entity
 * (`app/schemas/garden.vayne.chorus.data.ReplicaDatabase/2.json`), and
 * [SealKeyMigrationTest] checks the two against each other, so the migration cannot drift from the
 * entity.
 */
internal object SealKeyMigration {
    const val SQL = "CREATE TABLE IF NOT EXISTS `seal_keys` (`kid` TEXT NOT NULL, `role` TEXT NOT NULL, " +
        "`epoch` INTEGER, `scope` TEXT, `secret` BLOB NOT NULL, PRIMARY KEY(`kid`))"

    val MIGRATION_1_2: Migration = object : Migration(1, 2) {
        override fun migrate(db: SupportSQLiteDatabase) {
            db.execSQL(SQL)
        }
    }
}
