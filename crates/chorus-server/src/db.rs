//! SQLite: open with the documented pragmas and apply migrations (docs/DATA_MODEL.md §1).

use std::path::Path;

use anyhow::Context;
use rusqlite::{Connection, OptionalExtension, params};

mod pool;
#[cfg(test)]
pub(crate) use pool::SNAPSHOTS_TAKEN;
pub use pool::{Db, Guard, WRITER_CACHE_KIB};

/// Forward-only migrations, applied in order. Never edit one that has shipped; add a new one.
///
/// The list is COUNT-tracked: `schema_version` is how many entries this database has run, so an
/// entry may only ever be APPENDED (round 6, Opus 6). D1's provisional five are named from `0034`
/// on, after the integration branch's `0031_notifier_scale` and `0033_scale_indexes`: at merge they
/// are appended after those two and renumbered from its highest number, never interleaved by number.
pub const MIGRATIONS: &[(&str, &str)] = &[
    ("0001_init", include_str!("../migrations/0001_init.sql")),
    ("0002_push_keys", include_str!("../migrations/0002_push_keys.sql")),
    ("0003_follower_history", include_str!("../migrations/0003_follower_history.sql")),
    ("0004_incremental_projections", include_str!("../migrations/0004_incremental_projections.sql")),
    ("0005_op_message_ref", include_str!("../migrations/0005_op_message_ref.sql")),
    ("0006_message_reply_to", include_str!("../migrations/0006_message_reply_to.sql")),
    ("0007_post_search", include_str!("../migrations/0007_post_search.sql")),
    ("0008_export_job", include_str!("../migrations/0008_export_job.sql")),
    ("0009_without_rowid", include_str!("../migrations/0009_without_rowid.sql")),
    ("0010_named_fronts", include_str!("../migrations/0010_named_fronts.sql")),
    ("0011_named_front_lookup", include_str!("../migrations/0011_named_front_lookup.sql")),
    ("0012_front_purpose_bytes", include_str!("../migrations/0012_front_purpose_bytes.sql")),
    ("0013_front_review_resolution", include_str!("../migrations/0013_front_review_resolution.sql")),
    ("0014_follower_front_grants", include_str!("../migrations/0014_follower_front_grants.sql")),
    ("0015_polls", include_str!("../migrations/0015_polls.sql")),
    ("0016_channel_avatar", include_str!("../migrations/0016_channel_avatar.sql")),
    ("0017_post_alerts", include_str!("../migrations/0017_post_alerts.sql")),
    ("0018_post_history_diffs", include_str!("../migrations/0018_post_history_diffs.sql")),
    ("0019_bucket_icon", include_str!("../migrations/0019_bucket_icon.sql")),
    ("0020_blob_holder", include_str!("../migrations/0020_blob_holder.sql")),
    ("0021_member_handles", include_str!("../migrations/0021_member_handles.sql")),
    ("0022_poll_close_nudge", include_str!("../migrations/0022_poll_close_nudge.sql")),
    ("0023_device_wipe_on_signout", include_str!("../migrations/0023_device_wipe_on_signout.sql")),
    ("0024_space_permissions", include_str!("../migrations/0024_space_permissions.sql")),
    ("0025_handover_notes", include_str!("../migrations/0025_handover_notes.sql")),
    ("0026_scope_digest", include_str!("../migrations/0026_scope_digest.sql")),
    ("0027_digest_use_order", include_str!("../migrations/0027_digest_use_order.sql")),
    ("0028_lww_winner_keys", include_str!("../migrations/0028_lww_winner_keys.sql")),
    ("0031_notifier_scale", include_str!("../migrations/0031_notifier_scale.sql")),
    ("0033_scale_indexes", include_str!("../migrations/0033_scale_indexes.sql")),
    ("0034_operator_powers", include_str!("../migrations/0034_operator_powers.sql")),
    ("0035_upload_per_account", include_str!("../migrations/0035_upload_per_account.sql")),
    ("0036_blob_upload_sweep_index", include_str!("../migrations/0036_blob_upload_sweep_index.sql")),
    ("0037_blob_promotion", include_str!("../migrations/0037_blob_promotion.sql")),
    ("0038_blob_cleanup", include_str!("../migrations/0038_blob_cleanup.sql")),
    ("0039_identity_cache", include_str!("../migrations/0039_identity_cache.sql")),
    // E2a (ENCRYPTION §4.8). Reserved as 0041 and renamed to 0040 when E2a merged before ACCESS-1b,
    // which now follows it (NUMBERS.md). Its columns: [`key_root_columns`].
    ("0040_key_root", include_str!("../migrations/0040_key_root.sql")),
    // ACCESS-1b (ACCESS.md §4.6): every channel's recorded root and depth. Reserved as 0040, moved to
    // 0041 because E2a merged first. Its late fill: [`crate::access::chain::fill_roots`].
    ("0041_channel_root", include_str!("../migrations/0041_channel_root.sql")),
    // IDENTITY §3.3 step 1 (I3a, D-520): `remap`, `remap_entry`, `remap_member`. Reserved in
    // NUMBERS.md.
    ("0042_identity_remap", include_str!("../migrations/0042_identity_remap.sql")),
    ("0043_identity_relations", include_str!("../migrations/0043_identity_relations.sql")),
    // IDENTITY §3.6, §5.3 step 2 (R2a1): replay-derived relation provenance + explicit legacy
    // Contains link columns + canonical pref.op_id. Reserved in NUMBERS.md.
    ("0044_rel_prov", include_str!("../migrations/0044_rel_prov.sql")),
    ("0045_time_rules", include_str!("../migrations/0045_time_rules.sql")),
    // I-S2 (SPEC §9, D-119): member-only partial covering index for `access::write::owner::foreign_scope`.
    // Reserved in NUMBERS.md as 0046 after R2b's 0045.
    ("0046_member_scope", include_str!("../migrations/0046_member_scope.sql")),
    ("0047_front_time", include_str!("../migrations/0047_front_time.sql")),
    ("0048_identity_release", include_str!("../migrations/0048_identity_release.sql")),
    ("0049_identity_held", include_str!("../migrations/0049_identity_held.sql")),
    ("0050_space_waits", include_str!("../migrations/0050_space_waits.sql")),
    ("0051_purged_ledger", include_str!("../migrations/0051_purged_ledger.sql")),
    // D-454 (ACCESS §4.4). Filled from the log: [`crate::access::let_in::migrate`].
    ("0052_let_in", include_str!("../migrations/0052_let_in.sql")),
    // D-565, D-566, D-567 (I3x, A2): server-only register of shared simple remaps (`remap_share`,
    // `remap_share_reader`). Reserved as 0054 in NUMBERS.md (0053 was never used).
    ("0054_remap_share", include_str!("../migrations/0054_remap_share.sql")),
    // D-453 (ACCESS §4.5): who lost or regained which chat, and when. Built as 0053, moved to 0055 because
    // 0054 merged first.
    ("0055_access_notice", include_str!("../migrations/0055_access_notice.sql")),
    ("0056_item_attachment_lookup", include_str!("../migrations/0056_item_attachment_lookup.sql")),
];

/// The migration whose `device`/`account` columns [`key_root_columns`] adds.
const KEY_ROOT: &str = "0040_key_root";

/// The migration whose recorded roots [`crate::access::chain::fill_roots`] fills by the walk.
const CHANNEL_ROOT: &str = "0041_channel_root";

/// The migration whose column [`crate::access::let_in::migrate`] adds and fills from the log.
const LET_IN: &str = "0052_let_in";

/// Run one migration's SQL and the steps it needs in Rust, in the caller's transaction.
fn apply(tx: &Connection, name: &str, sql: &str) -> anyhow::Result<()> {
    if name == "0045_time_rules"
        && tx.query_row("SELECT count(*) > 0 FROM pragma_table_info('system') WHERE name = 'time_rules'", [], |r| {
            r.get::<_, bool>(0)
        })?
    {
        return Ok(());
    }
    // 0043 is atomic. A rewound snapshot may already have the entire migration.
    if name == "0043_identity_relations" && tx.table_exists(None, "relation_end")? {
        return Ok(());
    }
    // 0044 is atomic. A rewound snapshot may already have its columns.
    if name == "0044_rel_prov"
        && tx.query_row("SELECT count(*) > 0 FROM pragma_table_info('pref') WHERE name = 'op_id'", [], |r| {
            r.get::<_, bool>(0)
        })?
    {
        return Ok(());
    }
    // 0049 is atomic. A rewound snapshot may already have its column and tables.
    if name == "0049_identity_held"
        && tx.query_row("SELECT count(*) > 0 FROM pragma_table_info('op') WHERE name = 'unproven'", [], |r| {
            r.get::<_, bool>(0)
        })?
    {
        return Ok(());
    }
    // 0050 is one column. A rewound snapshot may already have it.
    if name == "0050_space_waits"
        && tx.query_row(
            "SELECT count(*) > 0 FROM pragma_table_info('space_front_view') WHERE name = 'waits'",
            [],
            |r| r.get::<_, bool>(0),
        )?
    {
        return Ok(());
    }
    if name == LET_IN {
        return crate::access::let_in::migrate(tx, sql).with_context(|| format!("migration {name}"));
    }
    tx.execute_batch(sql).with_context(|| format!("migration {name}"))?;
    if name == "0013_front_review_resolution" {
        crate::project::repair_review_resolutions(tx)?;
    }
    if name == "0018_post_history_diffs" {
        crate::post_history::backfill(tx)?;
    }
    if name == KEY_ROOT {
        key_root_columns(tx)?;
    }
    if name == CHANNEL_ROOT {
        crate::access::chain::fill_roots(tx)?;
    }
    Ok(())
}

/// `0040_key_root`'s new columns (its SQL file says what each holds), each added only if missing so
/// the migration can run again on a database that already has them (a rewound test database): SQLite
/// has no `ADD COLUMN IF NOT EXISTS`, and a table rebuild of `device` or `account` would have to
/// carry every foreign key that points at them.
fn key_root_columns(tx: &Connection) -> anyhow::Result<()> {
    const COLUMNS: &[(&str, &str, &str)] = &[
        ("device", "seal_key", "TEXT"),
        ("device", "seal_alg", "TEXT"),
        // A device enrolls before it registers a seal key (auth.rs `redeem`), and every device
        // enrolled before E2a has none: the registration is the three columns together, all NULL
        // or all set (D-504, Astra's review), and an approval tag only beside a registered key.
        (
            "device",
            "seal_sig",
            "TEXT CHECK ((seal_key IS NULL) = (seal_alg IS NULL) AND (seal_alg IS NULL) = (seal_sig IS NULL))",
        ),
        ("device", "approve", "TEXT CHECK (approve IS NULL OR seal_key IS NOT NULL)"),
        // the capabilities of the device's latest `hello` (ENCRYPTION §9.1): what its REST writes are
        // judged by at the version gate, as its pushes are by the socket's
        ("device", "caps", "TEXT NOT NULL DEFAULT '[]'"),
        ("account", "sealed_at", "INTEGER"),
        ("account", "needs", "TEXT NOT NULL DEFAULT '[]'"),
    ];
    for (table, column, decl) in COLUMNS {
        let present: bool = tx.query_row(
            "SELECT count(*) > 0 FROM pragma_table_info(?1) WHERE name = ?2",
            params![table, column],
            |r| r.get(0),
        )?;
        if !present {
            tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))
                .with_context(|| format!("migration {KEY_ROOT}: {table}.{column}"))?;
        }
    }
    // Everything in the log now was stored before a build checked key records: a `key.*` op among it
    // was kept as an unknown kind, by whoever sent it. None of them ever counts (`keys::admitted`),
    // so a rebuild gives them no authority the live server did not. Written once.
    tx.execute(
        "INSERT OR IGNORE INTO server_meta (key, value) SELECT ?1, coalesce(max(seq), 0) FROM op",
        [crate::keys::ADMITTED_AFTER],
    )?;
    Ok(())
}

/// Open the database at `path` for writing, made if it is missing. One that this program may not use is refused
/// first, untouched ([`crate::held::may_use`], D-556).
pub fn open(path: &Path) -> anyhow::Result<Connection> {
    if path.exists() {
        crate::held::may_use_file(path)?;
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).context("the database's directory could not be created")?;
    }
    open_in_its_folder(path)
}

/// Make a new database in a folder that is there. If the folder is gone that is an error: it is not made again.
pub(crate) fn open_new(path: &Path) -> anyhow::Result<Connection> {
    drop(crate::private_fs::create_private_file(path)?);
    open_in_its_folder(path)
}

fn open_in_its_folder(path: &Path) -> anyhow::Result<Connection> {
    // A fixed category, with SQLite's own text dropped: it can name the configured pathname, which
    // is not for stderr or a log (Astra R6-16).
    let mut conn = Connection::open(path).map_err(|_| anyhow::anyhow!("the database could not be opened"))?;
    pragmas(&mut conn)?;
    Ok(conn)
}

/// Open an existing database file without creating it (`SQLITE_OPEN_CREATE` omitted), if this program may use it.
pub fn open_existing(path: &Path) -> anyhow::Result<Connection> {
    anyhow::ensure!(path.is_file(), "the server database does not exist: start the server once");
    crate::held::may_use_file(path)?;
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let mut conn =
        Connection::open_with_flags(path, flags).map_err(|_| anyhow::anyhow!("the database could not be opened"))?;
    pragmas(&mut conn)?;
    Ok(conn)
}

/// Open the database at `path` only to look at it: nothing in it changes. Without a `-wal` beside it nobody has it
/// open and it is whole, so it is read as it lies and no file appears beside it; with one, what it holds counts.
pub(crate) fn look_at(path: &Path) -> anyhow::Result<Connection> {
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    let opened = if Path::new(&wal).exists() {
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        Connection::open_with_flags(path, flags)
    } else {
        crate::backup::open_immutable_readonly(path)
    };
    opened.map_err(|_| anyhow::anyhow!("the database could not be opened"))
}

pub fn open_memory() -> anyhow::Result<Connection> {
    let mut conn = Connection::open_in_memory()?;
    pragmas(&mut conn)?;
    Ok(conn)
}

fn pragmas(conn: &mut Connection) -> anyhow::Result<()> {
    // projections use a few dozen statement shapes per op mix; keep them all prepared
    conn.set_prepared_statement_cache_capacity(256);
    write_immediately(conn);
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;
         PRAGMA temp_store = MEMORY;
         PRAGMA mmap_size = 268435456;",
    )?;
    Ok(())
}

/// Every transaction a writable connection begins takes the write lock at `BEGIN` (D-519).
///
/// A DEFERRED transaction reads first and takes the write lock at its first write. If another
/// connection holds that lock then (a backup's publish reservation, a purge, an operator command),
/// SQLite answers `SQLITE_BUSY` at once: the busy handler is never called for a read transaction
/// that wants to become a write, so `busy_timeout` cannot help. An IMMEDIATE `BEGIN` waits for the
/// lock under `busy_timeout` like any other. The server has one writer connection (D-164), so taking
/// the lock early costs it nothing. `transaction()` and `unchecked_transaction()` follow this
/// setting; a savepoint opened outside a transaction goes through [`savepoint`].
pub fn write_immediately(conn: &mut Connection) {
    conn.set_transaction_behavior(rusqlite::TransactionBehavior::Immediate);
}

/// Run `work` inside `SAVEPOINT name`: released when it succeeds, rolled back to when it fails.
/// The one way the server opens a savepoint (D-519). Outside a transaction, a bare `SAVEPOINT`
/// begins a DEFERRED one, with the trap [`write_immediately`] describes, so here it is wrapped in
/// `BEGIN IMMEDIATE` … `COMMIT` (or `ROLLBACK`). Inside the caller's transaction it is only the
/// savepoint. When a failure can't be undone there, the caller's transaction is over
/// ([`transaction_is_over`]). `name` is a fixed SQL identifier written by the caller.
pub fn savepoint<T>(conn: &Connection, name: &str, work: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    debug_assert!(name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'), "a savepoint name is an identifier");
    let outer = conn.is_autocommit();
    if outer {
        conn.execute_batch("BEGIN IMMEDIATE")?;
    }
    if let Err(error) = conn.execute_batch(&format!("SAVEPOINT {name}")) {
        if outer {
            let _ = conn.execute_batch("ROLLBACK");
        }
        return Err(error.into());
    }
    let result = work();
    let end = match (&result, outer) {
        (Ok(_), true) => format!("RELEASE {name}; COMMIT"),
        (Ok(_), false) => format!("RELEASE {name}"),
        (Err(_), true) => "ROLLBACK".to_string(),
        (Err(_), false) => format!("ROLLBACK TO {name}; RELEASE {name}"),
    };
    let Err(ending) = conn.execute_batch(&end) else { return result };
    if outer && !conn.is_autocommit() {
        let _ = conn.execute_batch("ROLLBACK");
    }
    // the work's own failure is the one to hear; that it could not be undone comes with it
    let over = TransactionOver(ending.to_string());
    Err(match (result, outer) {
        (Ok(_), true) => ending.into(),
        (Ok(_), false) => anyhow::Error::new(ending).context(over),
        (Err(error), true) => error,
        (Err(error), false) => error.context(over),
    })
}

/// What [`savepoint`] adds to a failure it could not undo by itself.
#[derive(Debug, thiserror::Error)]
#[error("the transaction it was in is over ({0})")]
struct TransactionOver(String);

/// Whether a failure in a [`savepoint`] took the caller's transaction with it. SQLite ends the whole
/// transaction for some failures (a full disk, I/O, no memory), and then each further write would be
/// committed alone: whoever catches such an error passes it on instead of going on with the next thing.
pub fn transaction_is_over(error: &anyhow::Error) -> bool {
    error.downcast_ref::<TransactionOver>().is_some()
}

/// Whether a failure is SQLite saying the database is busy or locked: another connection held it
/// longer than `busy_timeout`. Nothing is wrong with the request or the data; the same work later
/// succeeds. `app::failure` is the one place that turns this into a retry on the wire (D-519).
pub fn is_busy(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::SqliteFailure(f, _))
                if matches!(f.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
        )
    })
}

/// Whether the database has the settings table at all: a new file, or no database of ours, has none.
pub(crate) fn has_server_meta(conn: &Connection) -> anyhow::Result<bool> {
    Ok(conn
        .query_row("SELECT 1 FROM sqlite_master WHERE type='table' AND name='server_meta'", [], |_| Ok(true))
        .optional()?
        .unwrap_or(false))
}

pub fn schema_version(conn: &Connection) -> anyhow::Result<usize> {
    if !has_server_meta(conn)? {
        return Ok(0);
    }
    let v: Option<String> =
        conn.query_row("SELECT value FROM server_meta WHERE key='schema_version'", [], |r| r.get(0)).optional()?;
    Ok(v.and_then(|v| v.parse().ok()).unwrap_or(0))
}

pub fn pending_migrations(conn: &Connection) -> anyhow::Result<usize> {
    Ok(MIGRATIONS.len().saturating_sub(schema_version(conn)?))
}

/// Verify the database's schema version and migration lineage are known to this binary, returning
/// the stored schema version.
pub fn check_migratable(conn: &Connection) -> anyhow::Result<usize> {
    let from = schema_version(conn)?;
    // The version is a count, so a database written by a NEWER build would silently skip whatever
    // this binary does not know (and keeps its data in a state this code cannot read). Refuse it
    // instead of running the wrong entries against it (round 6, Opus 6).
    anyhow::ensure!(
        from <= MIGRATIONS.len(),
        "this database was written by a newer build (schema version {from}, this binary knows {}): refusing to touch it",
        MIGRATIONS.len()
    );
    // The version is a count, so a database built by ANOTHER line (D1's provisional migrations, a
    // lane's renumbered ones) has the right number and the wrong entries: this binary would silently
    // skip exactly the migrations the other line has not got (D1 round 7 finding 7). The last name
    // it applied says which line it came from; a different one (this build may know it at another
    // index) is refused loudly.
    if from > 0
        && let Some(recorded) = meta(conn, "last_migration")?
        && !recorded.is_empty()
        && MIGRATIONS[from - 1].0 != recorded
    {
        // The stored name is database-supplied text: never printed (Astra R6-16). The category
        // keeps the actionable explanation.
        anyhow::bail!(
            "this database was migrated by a different build: refusing to touch it - start it on the \
             build that wrote it, or restore a backup taken by this one"
        );
    }
    Ok(from)
}

/// Apply pending migrations, each in its own transaction. The caller backs up first when the
/// database already holds data (OPS.md §5). Each applied migration is logged at INFO: an upgrade of a
/// database that holds data is worth reading in the log.
pub fn migrate(conn: &mut Connection) -> anyhow::Result<usize> {
    migrate_logged(conn, false)
}

/// [`migrate`] for a database this process just created to fill itself (a rebuild's fresh file, an
/// export's copy): every migration from the first is logged at DEBUG, not INFO. Such a build applies
/// all of them each time, and forty INFO lines per automatic rebuild read like an upgrade that never
/// happened (ns2, deploy 3).
pub fn migrate_new(conn: &mut Connection) -> anyhow::Result<usize> {
    migrate_logged(conn, true)
}

fn migrate_logged(conn: &mut Connection, quiet: bool) -> anyhow::Result<usize> {
    let from = check_migratable(conn)?;
    if from == 0 && conn.path().is_none_or(str::is_empty) {
        let empty: bool = conn.query_row("SELECT count(*) = 0 FROM sqlite_master", [], |r| r.get(0))?;
        if empty {
            return clone_empty_memory(conn);
        }
    }
    migrate_loop(conn, from, quiet)
}

thread_local! {
    static MEMORY_TEMPLATE: std::cell::RefCell<Option<Connection>> = const { std::cell::RefCell::new(None) };
}

fn clone_empty_memory(conn: &mut Connection) -> anyhow::Result<usize> {
    let need_init = MEMORY_TEMPLATE.with(|cell| cell.borrow().is_none());
    if need_init {
        let mut tpl = open_memory()?;
        migrate_loop(&mut tpl, 0, true)?;
        MEMORY_TEMPLATE.with(|cell| {
            *cell.borrow_mut() = Some(tpl);
        });
    }
    MEMORY_TEMPLATE.with(|cell| {
        let borrow = cell.borrow();
        let src = borrow.as_ref().expect("in-memory migration template initialized");
        let backup = rusqlite::backup::Backup::new(src, conn)?;
        backup.run_to_completion(1000, std::time::Duration::ZERO, None)?;
        anyhow::Ok(())
    })?;
    rotate_generation(conn)?;
    Ok(MIGRATIONS.len())
}

fn migrate_loop(conn: &mut Connection, from: usize, quiet: bool) -> anyhow::Result<usize> {
    for (i, (name, sql)) in MIGRATIONS.iter().enumerate().skip(from) {
        let tx = conn.transaction()?;
        apply(&tx, name, sql)?;
        tx.execute(
            "INSERT INTO server_meta(key, value) VALUES ('schema_version', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![(i + 1).to_string()],
        )?;
        tx.execute(
            "INSERT INTO server_meta(key, value) VALUES ('last_migration', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![name],
        )?;
        // D-448 (ACCESS-0): the generation token is written in the same transaction as the schema it
        // belongs to, so a crash can never leave a migrated database without one (Neon, r2 finding 5:
        // a missing token collapsed every cache key to ("", 0, "", 0, "") and served stale answers).
        if i + 1 == MIGRATIONS.len() {
            rotate_generation(&tx)?;
            if from == 0 {
                crate::project::record_projection_version(&tx)?;
            }
        }
        tx.commit()?;
        if quiet {
            tracing::debug!(migration = name, "applied");
        } else {
            tracing::info!(migration = name, "applied");
        }
    }
    // A database already at this build's schema still starts a new identity cache generation: an
    // in-process entry from any earlier run of this binary must never answer (D-448). A database the
    // loop just migrated was rotated above, inside its own transaction.
    if from == MIGRATIONS.len() {
        rotate_generation(conn)?;
    }
    Ok(MIGRATIONS.len() - from)
}

/// One migration's SQL and the schema steps it takes in Rust (`0040`'s [`key_root_columns`], `0041`'s
/// root fill), without 0013's and 0018's data repairs, recording nothing: how a test builds a
/// database "N migrations behind" (`for (name, sql) in &MIGRATIONS[..n]`). A bare `execute_batch`
/// of the SQL is not enough since 0040 added columns in Rust: a later rebuild then fails on a
/// missing `account.sealed_at` (the ACCESS-1b merge found five such loops).
#[doc(hidden)]
pub fn apply_bare(conn: &Connection, name: &str, sql: &str) -> anyhow::Result<()> {
    if name == LET_IN {
        return crate::access::let_in::migrate(conn, sql).with_context(|| format!("migration {name}"));
    }
    conn.execute_batch(sql).with_context(|| format!("migration {name}"))?;
    if name == KEY_ROOT {
        key_root_columns(conn)?;
    }
    if name == CHANNEL_ROOT {
        crate::access::chain::fill_roots(conn)?;
    }
    Ok(())
}

/// Apply migrations up to and including `name`, recording the schema version as `migrate` does
/// (tests that must start from a pre-upgrade schema).
#[cfg(test)]
pub(crate) fn migrate_to(conn: &mut Connection, name: &str) -> anyhow::Result<()> {
    let upto =
        MIGRATIONS.iter().position(|(n, _)| *n == name).ok_or_else(|| anyhow::anyhow!("no migration named {name}"))?;
    for (i, (migration, sql)) in MIGRATIONS.iter().enumerate().take(upto + 1) {
        let tx = conn.transaction()?;
        apply_bare(&tx, migration, sql)?;
        tx.execute(
            "INSERT INTO server_meta(key, value) VALUES ('schema_version', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![(i + 1).to_string()],
        )?;
        tx.commit()?;
    }
    Ok(())
}

pub fn meta(conn: &Connection, key: &str) -> anyhow::Result<Option<String>> {
    Ok(conn.query_row("SELECT value FROM server_meta WHERE key = ?1", [key], |r| r.get(0)).optional()?)
}

pub fn set_meta(conn: &Connection, key: &str, value: &str) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO server_meta(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// The DB-wide identity-cache generation (`docs/ACCESS.md` §4.3, D-448).
pub const GENERATION_KEY: &str = "generation";

/// A fresh random 128-bit token, written to `server_meta.generation`.
///
/// The in-process `identity_cache` LRU keys on `(generation, account_id, config_seq, config_op_id,
/// presence_seq, presence_op_id)` (ACCESS.md §4.3). A random token, never a counter: two in-memory
/// test databases migrated in one process must not share cache entries, and a rebuild, a purge or a
/// restore starts from a token no earlier entry carries. Rotated on [`migrate`], `project::rebuild`,
/// `purge::run` and `backup::restore`.
pub fn rotate_generation(conn: &Connection) -> anyhow::Result<String> {
    let token = format!("{:016x}{:016x}", rand::random::<u64>(), rand::random::<u64>());
    set_meta(conn, GENERATION_KEY, &token)?;
    Ok(token)
}

/// The current generation token (`""` before any migration).
pub fn generation(conn: &Connection) -> anyhow::Result<String> {
    Ok(meta(conn, GENERATION_KEY)?.unwrap_or_default())
}

/// Consistent online copy (backups, pre-migration safety, the restore verifier): the one way a
/// copy of the database is made. `VACUUM INTO` writes the rows of one read snapshot into a fresh,
/// compact file, so no free page, freed cell or WAL frame of the source reaches it (D-457): a
/// row deleted or purged before the copy is not in it, whatever its pages still hold.
pub fn backup_to(conn: &Connection, dest: &Path) -> anyhow::Result<()> {
    // Named for SQLite first: a destination that has no SQLite name must fail before anything is
    // created, or the copy would leave an empty file behind.
    //
    // A bare relative name (`out.db`) has an empty parent, which is no directory to create.
    let target = crate::backup::sqlite_uri(dest, "mode=rw").context("the backup destination has no SQLite name")?;
    if let Some(dir) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    // SQLite accepts an existing empty file, so create it here rather than letting the copy make it
    // with the process's default mode: a copy of the whole database must not be readable by another
    // OS user (D-424; the pre-migration copy is one too).
    let file = crate::private_fs::create_private_file(dest)
        .context("the backup destination already exists or could not be created")?;
    drop(file);
    // The URI was built from the native path, never a lossy string: under a non-UTF-8 parent
    // `to_string_lossy` names a different file, and the copy would then fail its digest (R8-10).
    // The destination exists and is empty, so `mode=rw` (not `rwc`) is right.
    let result = vacuum_into(conn, &target);
    if let Err(error) = result {
        // The file is this call's own (created exclusively above), so it may remove it.
        let _ = std::fs::remove_file(dest);
        return Err(error);
    }
    Ok(())
}

fn vacuum_into(conn: &Connection, target: &str) -> anyhow::Result<()> {
    conn.execute("VACUUM main INTO ?1", [target])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file database in its own directory, a table to write and a second connection that holds
    /// the write lock (as a backup's publish reservation or a purge does) until the returned sender
    /// is used; the holder commits then.
    fn locked_by_another_connection(
        name: &str,
    ) -> (std::path::PathBuf, std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
        let target =
            std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = target.join(format!("db-{name}-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("chorus.db");
        open(&path).unwrap().execute_batch("CREATE TABLE t(n INTEGER)").unwrap();
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let (held, is_held) = std::sync::mpsc::channel::<()>();
        let holder_path = path.clone();
        let holder = std::thread::spawn(move || {
            let other = open(&holder_path).unwrap();
            other.execute_batch("BEGIN IMMEDIATE; INSERT INTO t VALUES (100)").unwrap();
            held.send(()).unwrap();
            let _ = wait.recv();
            other.execute_batch("COMMIT").unwrap();
        });
        is_held.recv().unwrap();
        (path, release, holder)
    }

    fn busy_code(error: &rusqlite::Error) -> bool {
        matches!(error.sqlite_error_code(), Some(rusqlite::ErrorCode::DatabaseBusy))
    }

    /// D-519: a write transaction on a connection from `open` waits for another connection's write
    /// lock (under `busy_timeout`) instead of failing. The control shows the trap it avoids: a
    /// DEFERRED transaction that reads first fails at its first write at once, busy_timeout or not.
    #[test]
    fn a_write_transaction_waits_for_another_connections_write_lock() {
        let (path, release, holder) = locked_by_another_connection("immediate");
        // The trap: DEFERRED, read, then write. SQLite does not call the busy handler for it.
        let mut deferred = open(&path).unwrap();
        deferred.set_transaction_behavior(rusqlite::TransactionBehavior::Deferred);
        let started = std::time::Instant::now();
        let tx = deferred.transaction().unwrap();
        let _: i64 = tx.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap();
        let error = tx.execute("INSERT INTO t VALUES (1)", []).unwrap_err();
        assert!(busy_code(&error), "the upgrade fails as busy: {error}");
        assert!(started.elapsed() < std::time::Duration::from_secs(4), "and at once, not after busy_timeout");
        drop(tx);
        // `open`'s own: IMMEDIATE, so `BEGIN` waits until the other connection commits.
        let mut conn = open(&path).unwrap();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            release.send(()).unwrap();
        });
        let tx = conn.transaction().unwrap();
        let before: i64 = tx.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap();
        tx.execute("INSERT INTO t VALUES (2)", []).unwrap();
        tx.commit().unwrap();
        assert_eq!(before, 1, "it began after the other connection committed");
        releaser.join().unwrap();
        holder.join().unwrap();
        // `unchecked_transaction` too, and the writer `Db` takes whatever connection it is given.
        let conn = open(&path).unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        tx.execute("INSERT INTO t VALUES (3)", []).unwrap();
        tx.commit().unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// D-519: `savepoint` outside a transaction takes the write lock at its start, so the work's
    /// reads and writes wait for another connection's lock rather than failing at the first write.
    #[test]
    fn a_savepoint_outside_a_transaction_waits_for_another_connections_write_lock() {
        let (path, release, holder) = locked_by_another_connection("savepoint");
        let conn = open(&path).unwrap();
        // The trap a bare top-level SAVEPOINT was: a DEFERRED transaction.
        conn.execute_batch("SAVEPOINT bare").unwrap();
        let _: i64 = conn.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap();
        let error = conn.execute("INSERT INTO t VALUES (1)", []).unwrap_err();
        assert!(busy_code(&error), "the bare savepoint's upgrade fails as busy: {error}");
        conn.execute_batch("ROLLBACK TO bare; RELEASE bare").unwrap();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            release.send(()).unwrap();
        });
        let seen = savepoint(&conn, "fill", || {
            let n: i64 = conn.query_row("SELECT count(*) FROM t", [], |r| r.get(0))?;
            conn.execute("INSERT INTO t VALUES (2)", [])?;
            Ok(n)
        })
        .unwrap();
        assert_eq!(seen, 1, "it began after the other connection committed");
        assert!(conn.is_autocommit(), "the transaction it began is committed");
        releaser.join().unwrap();
        holder.join().unwrap();
        // A failing work rolls back everything it began.
        let failed: anyhow::Result<()> = savepoint(&conn, "fill", || {
            conn.execute("INSERT INTO t VALUES (3)", [])?;
            anyhow::bail!("refused")
        });
        assert!(failed.is_err());
        assert!(conn.is_autocommit());
        let n: i64 = conn.query_row("SELECT count(*) FROM t WHERE n = 3", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// Some failures make SQLite roll the whole transaction back, the savepoints with it (here a trigger
    /// that asks for it). The caller hears the failure itself, not "no such savepoint", and that its
    /// transaction is over: what it wrote next would each be committed alone.
    #[test]
    fn a_failure_that_ends_the_callers_transaction_says_so() {
        let mut conn = open_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE t(n INTEGER);
             CREATE TRIGGER fatal BEFORE INSERT ON t WHEN NEW.n = 3 BEGIN SELECT RAISE(ROLLBACK, 'planted'); END",
        )
        .unwrap();
        let tx = conn.transaction().unwrap();
        tx.execute("INSERT INTO t VALUES (1)", []).unwrap();
        let work = || Ok(tx.execute("INSERT INTO t VALUES (3)", [])?);
        let error = savepoint(&tx, "outer_one", || savepoint(&tx, "inner_one", work)).unwrap_err();
        assert!(tx.is_autocommit(), "precondition: SQLite ended it");
        assert!(format!("{error:#}").contains("planted"), "{error:#}");
        assert!(transaction_is_over(&error), "{error:#}");
        drop(tx);
        // one that began its own transaction has only itself to answer for
        let error = savepoint(&conn, "alone", || Ok(conn.execute("INSERT INTO t VALUES (3)", [])?)).unwrap_err();
        assert!(format!("{error:#}").contains("planted") && !transaction_is_over(&error), "{error:#}");
        // and an ordinary failure ends nothing
        let tx = conn.transaction().unwrap();
        let error = savepoint(&tx, "bad", || -> anyhow::Result<()> { anyhow::bail!("refused") }).unwrap_err();
        assert!(!transaction_is_over(&error) && !tx.is_autocommit());
    }

    /// Inside the caller's transaction `savepoint` is only a savepoint: a failure undoes its own
    /// work and leaves the caller's, and nothing is committed before the caller commits.
    #[test]
    fn a_savepoint_inside_a_transaction_keeps_the_callers_work() {
        let mut conn = open_memory().unwrap();
        conn.execute_batch("CREATE TABLE t(n INTEGER)").unwrap();
        let tx = conn.transaction().unwrap();
        tx.execute("INSERT INTO t VALUES (1)", []).unwrap();
        savepoint(&tx, "ok", || Ok(tx.execute("INSERT INTO t VALUES (2)", [])?)).unwrap();
        let failed: anyhow::Result<()> = savepoint(&tx, "bad", || {
            tx.execute("INSERT INTO t VALUES (3)", [])?;
            anyhow::bail!("refused")
        });
        assert!(failed.is_err());
        assert!(!tx.is_autocommit(), "still the caller's transaction");
        tx.rollback().unwrap();
        let n: i64 = conn.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0, "the caller's rollback undoes it all");
        let tx = conn.transaction().unwrap();
        tx.execute("INSERT INTO t VALUES (1)", []).unwrap();
        savepoint(&tx, "ok", || Ok(tx.execute("INSERT INTO t VALUES (2)", [])?)).unwrap();
        let _ = savepoint(&tx, "bad", || -> anyhow::Result<()> {
            tx.execute("INSERT INTO t VALUES (3)", [])?;
            anyhow::bail!("refused")
        });
        tx.commit().unwrap();
        let kept: Vec<i64> = conn
            .prepare("SELECT n FROM t ORDER BY n")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(kept, vec![1, 2]);
    }

    /// Astra R6-16: migration and open diagnostics never echo database-supplied text or the
    /// configured database pathname. A value stored by another build and a path that cannot be
    /// opened both come back as fixed categories, with the actionable explanation kept.
    #[test]
    fn database_diagnostics_never_echo_supplied_text_or_the_configured_path() {
        let target =
            std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = target.join(format!("db-redact-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        let marker = "synthetic-database-marker";

        // a name another build stored as its last migration
        let db = root.join("marked.db");
        let conn = open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE server_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO server_meta (key, value) VALUES ('schema_version', '1');",
        )
        .unwrap();
        set_meta(&conn, "last_migration", &format!("{marker}_migration")).unwrap();
        drop(conn);
        let mut conn = open(&db).unwrap();
        let error = format!("{:#}", migrate(&mut conn).unwrap_err());
        assert!(error.contains("different build") && error.contains("restore a backup"), "{error}");
        assert!(!error.contains(marker), "the stored migration text was echoed: {error}");

        // a configured path that cannot be opened
        let marked_path = root.join(marker);
        std::fs::create_dir(&marked_path).unwrap();
        let error = format!("{:#}", open(&marked_path).unwrap_err());
        assert!(error.contains("could not be opened"), "{error}");
        assert!(!error.contains(marker), "the configured path was echoed: {error}");
    }

    /// A bare relative destination has an empty parent, which is not a directory to create: the copy
    /// must land beside the process, the same way `backup::create` and the restore treat the empty
    /// parent. (`create_dir_all("")` happens to be a no-op in this std, so this pins the intent.)
    #[test]
    fn a_bare_relative_destination_copies_beside_the_process() {
        let conn = open_memory().unwrap();
        conn.execute_batch("CREATE TABLE t (x)").unwrap();
        let name = format!("chorus-backup-to-bare-{:016x}.db", rand::random::<u64>());
        let dest = Path::new(&name);
        assert_eq!(dest.parent(), Some(Path::new("")), "the case under test");
        let result = backup_to(&conn, dest);
        let copied = dest.exists();
        let _ = std::fs::remove_file(dest);
        result.unwrap();
        assert!(copied, "the copy was written beside the process");
    }

    /// The destination's SQLite name is resolved before anything is created: a name SQLite cannot
    /// take must not leave an empty file behind.
    #[cfg(windows)]
    #[test]
    fn a_destination_without_a_sqlite_name_leaves_no_file_behind() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        use std::path::PathBuf;

        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = target.join(format!("db-uri-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        let conn = open_memory().unwrap();
        // a lone surrogate is a path Windows accepts but `Path::to_str` (and so the URI) refuses
        let dest = root.join(OsString::from_wide(&[0xD800]));
        let error = backup_to(&conn, &dest).unwrap_err().to_string();
        assert!(error.contains("no SQLite name"), "{error}");
        assert!(!dest.exists(), "a failed name left an empty file behind");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn attachment_carrier_lookup_seeks_by_file() {
        let mut c = open_memory().unwrap();
        migrate(&mut c).unwrap();
        let plan: String = c.query_row(
            "EXPLAIN QUERY PLAN SELECT owner_id FROM item_attachment WHERE owner_type='message' AND attachment_id=?1",
            ["file"], |row| row.get(3),
        ).unwrap();
        assert!(plan.contains("item_attachment_by_attachment"), "{plan}");
    }

    #[test]
    fn migrates_fresh_and_is_idempotent() {
        let mut c = open_memory().unwrap();
        assert_eq!(schema_version(&c).unwrap(), 0);
        assert_eq!(migrate(&mut c).unwrap(), MIGRATIONS.len());
        assert_eq!(schema_version(&c).unwrap(), MIGRATIONS.len());
        assert_eq!(migrate(&mut c).unwrap(), 0);
        // generated columns and FTS exist
        c.execute("INSERT INTO group_membership(group_id, member_id, added_hlc) VALUES ('g','m','a')", []).unwrap();
        let present: i64 = c.query_row("SELECT is_present FROM group_membership", [], |r| r.get(0)).unwrap();
        assert_eq!(present, 1);
    }

    /// 0040's columns come from Rust (`key_root_columns`): present once, with `needs` defaulting to
    /// an empty JSON array, and running the migration again on a database that has them is harmless.
    #[test]
    fn key_root_columns_are_added_once_and_replay() {
        // an upgraded database: an account and an enrolled device from before E2a
        let mut c = open_memory().unwrap();
        migrate_to(&mut c, "0039_identity_cache").unwrap();
        set_meta(&c, "last_migration", "0039_identity_cache").unwrap();
        c.execute("INSERT INTO account (id, kind, created_at) VALUES ('a', 'person', 0)", []).unwrap();
        c.execute(
            "INSERT INTO device (id, account_id, short_id, name, platform, public_key, created_at)
             VALUES ('old', 'a', 'o', 'n', 'android', 'k', 0)",
            [],
        )
        .unwrap();
        migrate(&mut c).unwrap();
        let old: (Option<String>, Option<String>, Option<String>) = c
            .query_row("SELECT seal_key, seal_alg, seal_sig FROM device WHERE id = 'old'", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .unwrap();
        assert_eq!(old, (None, None, None), "an enrolled device has no seal registration");
        let (needs, sealed): (String, Option<i64>) =
            c.query_row("SELECT needs, sealed_at FROM account", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((needs.as_str(), sealed), ("[]", None));
        for col in ["seal_key", "seal_alg", "seal_sig", "approve"] {
            let n: i64 = c
                .query_row("SELECT count(*) FROM pragma_table_info('device') WHERE name = ?1", [col], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 1, "device.{col}");
        }
        // a device's seal registration is all three columns or none, and a tag needs a key
        c.execute(
            "INSERT INTO device (id, account_id, short_id, name, platform, public_key, created_at)
             VALUES ('d', 'a', 's', 'n', 'web', 'k', 0)",
            [],
        )
        .unwrap();
        for bad in [
            "UPDATE device SET seal_key = 'K'",
            "UPDATE device SET seal_key = 'K', seal_alg = 'p256'",
            "UPDATE device SET seal_alg = 'p256', seal_sig = 'S'",
            "UPDATE device SET approve = 'T'",
        ] {
            assert!(c.execute(bad, []).is_err(), "{bad}");
        }
        c.execute("UPDATE device SET seal_key = 'K', seal_alg = 'p256', seal_sig = 'S', approve = 'T'", []).unwrap();
        let (name, sql) = MIGRATIONS.iter().find(|(n, _)| *n == KEY_ROOT).unwrap();
        let tx = c.transaction().unwrap();
        apply(&tx, name, sql).unwrap();
        tx.commit().unwrap();
    }

    /// IDENTITY I3a: `0042_identity_remap` on a database one migration behind (this line's previous
    /// head is `0040_key_root`), its CHECKs, and the same SQL
    /// run again on a rewound database leaving its rows alone.
    #[test]
    fn identity_remap_tables_arrive_once_and_replay() {
        const REMAP: &str = "0042_identity_remap";
        let mut c = open_memory().unwrap();
        migrate_to(&mut c, "0040_key_root").unwrap();
        set_meta(&c, "last_migration", "0040_key_root").unwrap();
        let tables = |c: &Connection| -> i64 {
            c.query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table'
                 AND name IN ('remap', 'remap_entry', 'remap_member')",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(tables(&c), 0);
        assert!(migrate(&mut c).unwrap() >= 1);
        assert_eq!(tables(&c), 3);
        c.execute(
            "INSERT INTO remap (id, account_id, effective_at, scope, op_id) VALUES ('r', 'a', 1, 'partial', 'o')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO remap_entry (remap_id, entry_id, position, mode, past, counts, handles)
             VALUES ('r', 'e', 0, 'replaced', 'heirs', 'merged', 'keep')",
            [],
        )
        .unwrap();
        for bad in [
            "INSERT INTO remap (id, account_id, scope) VALUES ('s', 'a', 'most')",
            "INSERT INTO remap_entry (remap_id, entry_id, position, mode, past, counts, handles)
             VALUES ('r', 'f', 1, 'merged', 'heirs', 'merged', 'keep')",
            "INSERT INTO remap_member (remap_id, entry_id, side, member_id, position) VALUES ('r', 'e', 'up', 'm', 0)",
        ] {
            assert!(c.execute(bad, []).is_err(), "{bad}");
        }
        let (name, sql) = MIGRATIONS.iter().find(|(n, _)| *n == REMAP).unwrap();
        let tx = c.transaction().unwrap();
        apply(&tx, name, sql).unwrap();
        tx.commit().unwrap();
        let rows: i64 = c.query_row("SELECT count(*) FROM remap_entry", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1, "a replay keeps the rows");
    }

    #[test]
    fn a_database_from_a_newer_build_is_refused() {
        let mut c = open_memory().unwrap();
        migrate(&mut c).unwrap();
        set_meta(&c, "schema_version", &(MIGRATIONS.len() + 1).to_string()).unwrap();
        let error = migrate(&mut c).unwrap_err().to_string();
        assert!(error.contains("newer build"), "{error}");
        assert_eq!(schema_version(&c).unwrap(), MIGRATIONS.len() + 1, "and nothing was run against it");
    }

    /// Round 6 (Opus 6): a database built by round 5's binary has run the same 33 entries (its D1
    /// migrations were 0029/0030/0031/0032/0034). Renumbering them to follow the integration branch
    /// must leave such a database untouched - every object present, every upload still recoverable -
    /// and must apply nothing to it, because the runner counts entries rather than reading names.
    #[test]
    fn a_round_five_database_migrates_and_keeps_its_uploads() {
        let mut c = open_memory().unwrap();
        migrate(&mut c).unwrap();
        assert_eq!(schema_version(&c).unwrap(), MIGRATIONS.len());
        c.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        c.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
             VALUES ('x', 'a', 10, 'image/png', 10, 5, 'verified')",
            [],
        )
        .unwrap();
        c.execute("INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES ('x','a',10,'image/png',5)", [])
            .unwrap();

        assert_eq!(migrate(&mut c).unwrap(), 0, "a round-5 database has nothing pending");
        let state: String = c
            .query_row("SELECT state FROM blob_upload WHERE hash = 'x' AND account_id = 'a'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(state, "verified", "its durable upload state is still there");
        let objects: Vec<String> = c
            .prepare("SELECT name FROM sqlite_master WHERE type IN ('table','index') AND name IN ('blob_upload','blob_promotion','blob_cleanup','blob_upload_sweep')")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(objects.len(), 4, "every D1 object is present: {objects:?}");
    }

    /// The runner counts entries, so a number may only be appended: an interleaved or duplicated
    /// provisional number would make an older database skip a migration it never ran.
    #[test]
    fn migration_numbers_strictly_increase() {
        let mut last = None;
        for (name, _) in MIGRATIONS {
            let number: u32 = name[..4].parse().unwrap_or_else(|_| panic!("migration {name} has no number"));
            if let Some(previous) = last {
                assert!(number > previous, "migration {name} does not follow {previous:04}");
            }
            last = Some(number);
        }
    }

    /// D1 round 7 (finding 7): the version is a count, so a database built by another migration
    /// line has the same number and different entries. A last-migration name this binary does not
    /// know is refused; a database whose recorded name is one of ours (a backup one migration
    /// behind, or a rewound test database) still migrates.
    #[test]
    fn a_database_from_another_migration_line_is_refused() {
        let mut c = open_memory().unwrap();
        migrate(&mut c).unwrap();
        let len = MIGRATIONS.len();
        // D1's own name for the migration its line ended with
        set_meta(&c, "last_migration", "0034_blob_upload_sweep_index").unwrap();
        set_meta(&c, "schema_version", &(len - 1).to_string()).unwrap();
        let error = migrate(&mut c).unwrap_err().to_string();
        assert!(error.contains("different build"), "{error}");
        assert_eq!(schema_version(&c).unwrap(), len - 1, "and nothing was run against it");

        // a database of ours, one migration behind, migrates as before
        set_meta(&c, "last_migration", MIGRATIONS[len - 2].0).unwrap();
        assert_eq!(migrate(&mut c).unwrap(), 1);
        assert_eq!(schema_version(&c).unwrap(), len);
        assert_eq!(meta(&c, "last_migration").unwrap().as_deref(), Some(MIGRATIONS[len - 1].0));
    }

    /// D1 round 8 (finding 8): the recorded name must be the entry at `schema_version - 1`, not
    /// merely one this binary knows. A round-6 database reported 33 entries with the 0038 name, and
    /// the old `any(...)` check accepted it while silently skipping two migrations.
    #[test]
    fn a_database_whose_recorded_name_is_not_its_version_is_refused() {
        let mut c = open_memory().unwrap();
        migrate(&mut c).unwrap();
        let len = MIGRATIONS.len();
        assert!(len >= 2, "the test needs at least two migrations");
        // a name this binary knows, one entry later than the version it reports
        set_meta(&c, "last_migration", MIGRATIONS[len - 1].0).unwrap();
        set_meta(&c, "schema_version", &(len - 2).to_string()).unwrap();
        let error = migrate(&mut c).unwrap_err().to_string();
        assert!(error.contains("different build"), "{error}");
        assert_eq!(schema_version(&c).unwrap(), len - 2, "nothing was run against it");
    }

    /// D-448 (ACCESS-0): the generation token is a fresh random 128-bit value per database and
    /// rotates on every migration run. That is what keeps two in-memory worlds' identity caches
    /// apart, and what makes a rebuild, a purge or a restore start from nothing.
    #[test]
    fn the_generation_token_is_random_and_rotates() {
        let mut a = open_memory().unwrap();
        let mut b = open_memory().unwrap();
        migrate(&mut a).unwrap();
        migrate(&mut b).unwrap();
        let first = generation(&a).unwrap();
        assert_eq!(first.len(), 32, "a 128-bit token as hex: {first:?}");
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()), "{first:?}");
        assert_ne!(first, generation(&b).unwrap(), "two databases share a generation token");
        assert_eq!(generation(&a).unwrap(), first, "reading it changes nothing");
        assert_eq!(migrate(&mut a).unwrap(), 0, "an up-to-date database runs nothing");
        assert_ne!(first, generation(&a).unwrap(), "a migration run rotates the token");
    }

    #[test]
    fn empty_in_memory_migrations_match_schema_and_rotate_generation() {
        let mut a = open_memory().unwrap();
        let mut b = open_memory().unwrap();
        assert_eq!(migrate(&mut a).unwrap(), MIGRATIONS.len());
        assert_eq!(migrate(&mut b).unwrap(), MIGRATIONS.len());

        let objects = |c: &Connection| -> Vec<(String, String, Option<String>)> {
            let mut st = c.prepare("SELECT type, name, sql FROM sqlite_master ORDER BY type, name").unwrap();
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(Result::unwrap).collect()
        };
        assert_eq!(objects(&a), objects(&b));
        assert_eq!(schema_version(&a).unwrap(), MIGRATIONS.len());
        assert_eq!(schema_version(&b).unwrap(), MIGRATIONS.len());
        assert_eq!(meta(&a, "last_migration").unwrap(), meta(&b, "last_migration").unwrap());
        assert_eq!(meta(&a, "projection_version").unwrap(), meta(&b, "projection_version").unwrap());
        assert_eq!(a.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        assert_ne!(generation(&a).unwrap(), generation(&b).unwrap());
    }

    #[test]
    fn backup_copies_data() {
        let dir = std::env::temp_dir().join(format!("chorus-db-test-{}", std::process::id()));
        let mut c = open(&dir.join("a.db")).unwrap();
        migrate(&mut c).unwrap();
        set_meta(&c, "instance_id", "x").unwrap();
        backup_to(&c, &dir.join("b.db")).unwrap();
        let b = open(&dir.join("b.db")).unwrap();
        assert_eq!(meta(&b, "instance_id").unwrap().as_deref(), Some("x"));
        drop((c, b));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A deleted row's bytes stay in the source's free space; the copy is made of rows, so it
    /// has none of them (D-457).
    #[test]
    fn a_copy_carries_no_free_pages() {
        let dir = std::env::temp_dir().join(format!("chorus-db-free-{:016x}", rand::random::<u64>()));
        let mut c = open(&dir.join("a.db")).unwrap();
        migrate(&mut c).unwrap();
        set_meta(&c, "junk", &"zqxfree ".repeat(600)).unwrap();
        c.execute("DELETE FROM server_meta WHERE key = 'junk'", []).unwrap();
        c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
        let has = |p: &Path| std::fs::read(p).unwrap().windows(7).any(|w| w == b"zqxfree");
        assert!(has(&dir.join("a.db")), "the source keeps the deleted bytes");
        backup_to(&c, &dir.join("b.db")).unwrap();
        assert!(!has(&dir.join("b.db")), "the copy has them too");
        drop(c);
        let _ = std::fs::remove_dir_all(dir);
    }
}
