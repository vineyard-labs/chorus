package garden.vayne.chorus.data.seal

import androidx.room.migration.Migration
import androidx.sqlite.db.SupportSQLiteDatabase

/**
 * The replica database's 2 → 3 migration (ENCRYPTION.md §4.10): the sealing keyring's table joins
 * the ops and values in the same SQLCipher database, so it is protected like the replica and goes
 * with it when the database is deleted (D-152).
 *
 * [SQL] is the exact `CREATE TABLE` Room's schema export gives the entity
 * (`app/schemas/garden.vayne.chorus.data.ReplicaDatabase/3.json`), and
 * [SealKeyMigrationTest] checks the two against each other, so the migration cannot drift from the
 * entity.
 *
 * Version 2 is the record-aware contract (D-488, `MIGRATION_1_2`, no table change), so the keyring
 * is version 3. `IF NOT EXISTS` keeps the step safe on a file that already has the table (a lane E
 * debug build numbered it 2 before the merge): the step adds nothing there and Room's check passes.
 */
internal object SealKeyMigration {
    const val SQL = "CREATE TABLE IF NOT EXISTS `seal_keys` (`kid` TEXT NOT NULL, `role` TEXT NOT NULL, " +
        "`epoch` INTEGER, `scope` TEXT, `secret` BLOB NOT NULL, PRIMARY KEY(`kid`))"

    val MIGRATION_2_3: Migration = object : Migration(2, 3) {
        override fun migrate(db: SupportSQLiteDatabase) {
            db.execSQL(SQL)
        }
    }
}
