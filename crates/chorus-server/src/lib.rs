//! Chorus server: op log, projections, sync, API (docs/SYNC.md, docs/API.md).

pub mod access;
pub mod accounts;
pub mod activity;
pub mod api_data;
pub mod api_fronts;
pub mod api_journal;
pub mod api_reads;
pub mod api_writes;
pub mod app;
pub mod auth;
pub mod backup;
pub mod blobs;
pub mod config;
pub mod data_locations;
pub mod db;
pub mod digests;
pub mod disk;
pub mod drain;
pub mod export_job;
pub mod exports;
pub mod fcm;
pub mod feeds;
pub mod follows;
pub mod fronts;
pub mod handles;
pub mod handover;
pub mod health;
pub mod held;
pub mod home;
pub mod home_install;
pub mod identity_release;

pub mod import;
pub mod ingest;
pub mod keys;
pub mod messages;
pub mod metrics;
pub mod notifier;
pub mod oplog;
pub mod perms;
pub mod polls;
pub mod post_alerts;
pub mod post_history;
pub mod posts;
/// Owner-private files, directories and restore staging, shared by backups and the restore's checks.
mod private_fs;
pub mod profiles;
pub mod project;
pub mod purge;
pub mod push;
pub mod qr;
pub mod ratelimit;
pub mod receipts;
pub mod reconcile;
pub mod remap;
pub mod search;
pub mod seed;
pub mod spaces;
pub mod tls;
pub mod visibility;
pub mod webhooks;
pub mod zip;

use rusqlite::Connection;

/// Open the database, backing it up before any pending migration (docs/OPS.md §5).
/// Run the server from `config` until stopped, starting again whenever Chorus Home's settings
/// page changed the file (home.rs). What the Windows service runs (home_install.rs).
pub fn serve_until_stopped(config: &std::path::Path) -> anyhow::Result<()> {
    loop {
        let cfg = config::Config::load(Some(config))?;
        // Chorus Home runs this as a Windows service (round 4 finding 7): the idle service must
        // hold `.server.lock` too, or an online purge cannot see it. Dropped at the end of each
        // run, before a Home-triggered restart takes it again.
        let _server_lock = server_lock::ServerLock::hold(&cfg)?;
        let conn = open_for_server(&cfg, &_server_lock)?;
        auth::backfill_self_members(&conn, now_ms())?;
        handover::backfill(&conn, now_ms())?;
        let runtime = cfg.server.runtime()?;
        let state = app::Shared::new(conn, cfg)?;
        // a fresh runtime each time: dropping it ends the last run's background tasks
        runtime.block_on(app::serve(state))?;
        if !home::take_restart() {
            return Ok(());
        }
    }
}

/// Open the database on server startup while holding `.server.lock` (M1), running any pending
/// schema migrations and automatically rebuilding projections if `projection_version` is behind.
pub fn open_for_server(cfg: &config::Config, lock: &server_lock::ServerLock) -> anyhow::Result<Connection> {
    let conn = open_and_migrate(cfg, Some(lock), true, true, None)?;
    if held::review_paused(&conn)? {
        tracing::warn!("Held review is paused. Run held resume when ready.");
    }
    // Last: over final checkpoints and projections, and only where a server is about to serve (D-548).
    // A failure is logged, and the plans wait: it never stops the server from starting.
    if let Err(e) = remap::plan::catch_up(&conn, now_ms(), remap::plan::Budget::default()) {
        tracing::error!(error = %format!("{e:#}"), "remaps' plans were not looked at");
    }
    Ok(conn)
}

/// Open the database for `chorus-server rebuild` while holding `.server.lock`. When `in_place` is
/// false and `projection_version` is behind, runs the one-time swapped rebuild here and returns
/// `Some(ops)` so the CLI does not rebuild a second time.
pub fn open_for_rebuild(
    cfg: &config::Config,
    lock: &server_lock::ServerLock,
    in_place: bool,
) -> anyhow::Result<(Connection, Option<u64>)> {
    let mut rebuilt = None;
    let conn = open_and_migrate(cfg, Some(lock), false, !in_place, Some(&mut rebuilt))?;
    Ok((conn, rebuilt))
}

/// Whether this program may use the data directory (or backup) `dir`: its database, and the one an interrupted
/// rebuild set aside, need no newer program ([`held::may_use`], D-556) and no newer schema. Only reads. Returns
/// how many databases there are to use.
pub fn may_use_data(dir: &std::path::Path) -> anyhow::Result<usize> {
    let mut cfg = config::Config::default();
    cfg.server.data_dir = dir.to_path_buf();
    let mut found = 0;
    for file in [cfg.db_path(), project::set_aside_path(&cfg.db_path())] {
        if file.exists() {
            let conn = db::look_at(&file)?;
            held::may_use(&conn, &file)?;
            db::check_migratable(&conn)?;
            found += 1;
        }
    }
    Ok(found)
}

/// D-443 choke point: open the live database for a CLI command that does not hold `.server.lock`
/// (`check`, `backup`, `export`, `purge`, and [`open_for_cli`]). Refuses when
/// `chorus.db.before-rebuild` is present, when the file is missing, when `schema_version == 0`
/// (uninitialized), when `projection_version` is behind [`project::PROJECTION_VERSION`], or when held review runs in
/// this program and has not begun on the data (D-558). Never creates a missing database file and never migrates or
/// rebuilds it.
pub fn open_live_existing(cfg: &config::Config) -> anyhow::Result<Connection> {
    let path = cfg.db_path();
    // Only a holder of `.server.lock` may touch `chorus.db.before-rebuild`, so a CLI command can
    // never race a running server's swap or create an empty database over an interrupted swap.
    let aside = project::set_aside_path(&path);
    anyhow::ensure!(!aside.exists(), "{} (a rebuild left {} behind)", project::NEEDS_REBUILD_MESSAGE, aside.display());
    let conn = db::open_existing(&path)?;
    anyhow::ensure!(db::schema_version(&conn)? > 0, "the server database is not initialized: start the server once");
    anyhow::ensure!(
        project::projection_version(&conn)? >= project::PROJECTION_VERSION,
        "{}",
        project::NEEDS_REBUILD_MESSAGE
    );
    held::must_have_begun(&conn)?;
    Ok(conn)
}

/// Open an existing database for CLI commands that do not hold `.server.lock` (`invite`, `account`,
/// `migrate`, `import-account`, `reconcile-*`). Routes through [`open_live_existing`] and applies
/// any pending migrations that do not bump [`project::PROJECTION_VERSION`].
pub fn open_for_cli(cfg: &config::Config) -> anyhow::Result<Connection> {
    open_and_migrate(cfg, None, false, false, None)
}

fn open_and_migrate(
    cfg: &config::Config,
    lock: Option<&server_lock::ServerLock>,
    create_db: bool,
    auto_rebuild: bool,
    rebuilt_ops: Option<&mut Option<u64>>,
) -> anyhow::Result<Connection> {
    let path = cfg.db_path();
    let (mut conn, existed, existing_schema) = if lock.is_some() {
        project::recover_set_aside(&path)?;
        let existed = path.exists();
        let conn = if create_db { db::open(&path)? } else { db::open_existing(&path)? };
        if !create_db {
            held::must_have_begun(&conn)?; // `rebuild` is a command: only a server begins it (D-558)
        }
        let existing_schema = db::schema_version(&conn)? > 0;
        (conn, existed, existing_schema)
    } else {
        (open_live_existing(cfg)?, true, true)
    };
    let pending = db::pending_migrations(&conn)?;
    let needs_rebuild = lock.is_some()
        && existed
        && existing_schema
        && project::projection_version(&conn)? < project::PROJECTION_VERSION;
    if existed && existing_schema && (pending > 0 || needs_rebuild) {
        // refuse to migrate or auto-rebuild when this copy cannot be taken (OPS §5, H1)
        backup::capture_pre_migration(cfg, &conn)?;
    }
    let finish_startup = |c: &Connection| -> anyhow::Result<()> {
        // what an integration-era D7 build kept about its shared pool; never stops the start (D-515)
        backup::forget_obsolete_state(c);
        // a purge a stop cut short, or whose scrub didn't finish: before anything reads or copies the
        // file (D-457, D-462). A failure is logged and left for the next attempt: it never stops the
        // server from starting.
        purge::finish_if_pending(cfg, c);
        // D-558: the first start with held review on writes its key, or refuses. A rebuild that is swapped in before
        // or after this keeps what is written here.
        held::begin(c, &path)?;
        // I2a2a (D-544): validate held-evidence integrity and detect missing checkpoints on every
        // serving open before reads or writes, even when PROJECTION_VERSION matches and no rebuild runs.
        held::validate_all(c)?;
        fronts::backfill(c)?;
        digests::ensure_rule_version(c)?;
        // D-536: a release that enables a capability backfills `account.needs` once, atomically
        accounts::ensure_release_needs(c)?;
        // R2f2b: what external viewers saw of the relations before the release journal began is
        // its baseline, seeded once and atomically, so deploying takes nothing away (§15.25)
        identity_release::activate(c, now_ms())?;
        if db::meta(c, "instance_id")?.is_none() {
            let id = chorus_core::id::new_id(now_ms() as u64, rand::random());
            db::set_meta(c, "instance_id", &id)?;
            db::set_meta(c, "epoch", "1")?;
        }
        Ok(())
    };
    let run_auto_rebuild = |rebuilt_ops: Option<&mut Option<u64>>| -> anyhow::Result<Connection> {
        let started = std::time::Instant::now();
        let ops =
            project::rebuild_swap(&path).map_err(|e| anyhow::anyhow!("automatic projection rebuild failed: {e:#}"))?;
        let reopened = db::open(&path)?;
        debug_assert_eq!(project::projection_version(&reopened).unwrap_or(0), project::PROJECTION_VERSION);
        if let Some(slot) = rebuilt_ops {
            *slot = Some(ops);
        }
        tracing::info!(
            ops,
            elapsed_ms = started.elapsed().as_millis() as u64,
            version = project::PROJECTION_VERSION,
            "rebuilt projections automatically ({ops} ops in {:.1?})",
            started.elapsed()
        );
        Ok(reopened)
    };
    if pending == 0 && auto_rebuild && lock.is_some() && needs_rebuild {
        db::check_migratable(&conn)?;
        drop(conn);
        let reopened = run_auto_rebuild(rebuilt_ops)?;
        finish_startup(&reopened)?;
        return Ok(reopened);
    }
    db::migrate(&mut conn)?;
    finish_startup(&conn)?;
    if auto_rebuild && lock.is_some() && project::projection_version(&conn)? < project::PROJECTION_VERSION {
        drop(conn);
        return run_auto_rebuild(rebuilt_ops);
    }
    Ok(conn)
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Lowercase hex (hashes, signatures, secrets).
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub mod server_lock;
pub mod space_fronts;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// H2 (R8-5): the pre-migration copy is the whole database in plaintext. It, and the backup root
    /// it lands in, must not be readable by another OS user, even when an older build (or a readable
    /// `--to` parent) left that root open.
    #[test]
    fn a_pre_migration_copy_and_its_backup_root_are_owner_only() {
        // A root another account can read, as ProgramData gives a Chorus Home install.
        #[cfg(windows)]
        let root = crate::private_fs::windows::tests::shared_parent();
        #[cfg(not(windows))]
        let root = {
            let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
            crate::private_fs::Tree(target.join(format!("pre-migrate-{:016x}", rand::random::<u64>())))
        };
        std::fs::create_dir_all(&root.0).unwrap();
        let mut cfg = config::Config::default();
        cfg.server.data_dir = root.0.join("data");
        // A database one migration behind: what any upgrade from an older build finds.
        {
            let conn = db::open(&cfg.db_path()).unwrap();
            for (index, (name, sql)) in db::MIGRATIONS.iter().enumerate().take(db::MIGRATIONS.len() - 1) {
                db::apply_bare(&conn, name, sql).unwrap();
                conn.execute(
                    "INSERT INTO server_meta(key, value) VALUES ('schema_version', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    [(index + 1).to_string()],
                )
                .unwrap();
            }
        }
        let backups = cfg.backup_dir();
        std::fs::create_dir_all(&backups).unwrap();
        std::fs::write(backups.join(backup::MARKER), b"Chorus backups\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&backups, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(windows)]
        {
            assert!(
                crate::private_fs::windows::tests::readable_by_authenticated_users(&backups),
                "the fixture is a readable backup root"
            );
        }

        let lock = server_lock::ServerLock::hold(&cfg).unwrap();
        let conn = open_for_server(&cfg, &lock).unwrap();
        assert_eq!(db::pending_migrations(&conn).unwrap(), 0);
        drop(conn);
        drop(lock);

        let copies: Vec<PathBuf> = std::fs::read_dir(&backups)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("pre-migrate-")))
            .collect();
        assert_eq!(copies.len(), 1, "one pre-migration copy: {copies:?}");
        assert!(copies[0].is_file());
        assert!(
            std::fs::read_dir(&backups)
                .unwrap()
                .flatten()
                .all(|entry| !entry.file_name().to_string_lossy().starts_with(backup::STAGING)),
            "the copy is only published under its final name once it is whole (Astra R6-11)"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                std::fs::symlink_metadata(&backups).unwrap().mode() & 0o777,
                0o700,
                "an existing backup root is tightened"
            );
            assert_eq!(
                std::fs::symlink_metadata(&copies[0]).unwrap().mode() & 0o777,
                0o600,
                "the pre-migration copy is owner-only"
            );
        }
        #[cfg(windows)]
        {
            use crate::private_fs::windows::tests::readable_by_authenticated_users as readable;
            assert!(!readable(&backups), "an existing backup root is tightened");
            assert!(!readable(&copies[0]), "the pre-migration copy is owner-only");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_pre_migration_copy_tightens_a_root_with_inherit_only_read_ace() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("pre-migrate-io-{:016x}", rand::random::<u64>())));
        std::fs::create_dir_all(&root.0).unwrap();
        let mut cfg = config::Config::default();
        cfg.server.data_dir = root.0.join("data");
        {
            let conn = db::open(&cfg.db_path()).unwrap();
            for (index, (name, sql)) in db::MIGRATIONS.iter().enumerate().take(db::MIGRATIONS.len() - 1) {
                db::apply_bare(&conn, name, sql).unwrap();
                conn.execute(
                    "INSERT INTO server_meta(key, value) VALUES ('schema_version', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    [(index + 1).to_string()],
                )
                .unwrap();
            }
        }
        let backups = cfg.backup_dir();
        std::fs::create_dir_all(&backups).unwrap();
        std::fs::write(backups.join(backup::MARKER), b"Chorus backups\n").unwrap();
        let user = crate::private_fs::windows::tests::current_user_sid();
        crate::private_fs::windows::tests::set_dacl(&backups, &format!("D:P(A;OICI;FA;;;{user})(A;OIIO;FR;;;AU)"));

        let lock = server_lock::ServerLock::hold(&cfg).unwrap();
        let conn = open_for_server(&cfg, &lock).unwrap();
        assert_eq!(db::pending_migrations(&conn).unwrap(), 0);
        drop(conn);
        drop(lock);

        let copies: Vec<PathBuf> = std::fs::read_dir(&backups)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("pre-migrate-")))
            .collect();
        assert_eq!(copies.len(), 1, "one pre-migration copy: {copies:?}");
        assert!(!crate::private_fs::windows::tests::readable_by_authenticated_users(&copies[0]));
        let probe = backups.join("inherited-check");
        std::fs::write(&probe, b"x").unwrap();
        assert!(
            !crate::private_fs::windows::tests::readable_by_authenticated_users(&probe),
            "backups root itself must be tightened so inherited children are not readable"
        );
    }

    fn temp_tree(name: &str) -> crate::private_fs::Tree {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("{name}-{:016x}", rand::random::<u64>())));
        std::fs::create_dir_all(&root.0).unwrap();
        root
    }

    fn temp_cfg(root: &std::path::Path) -> config::Config {
        let mut cfg = config::Config::default();
        cfg.server.data_dir = root.join("data");
        cfg.backup.dir = Some(root.join("backups"));
        std::fs::create_dir_all(&cfg.server.data_dir).unwrap();
        cfg
    }

    fn seed_space(conn: &Connection) -> String {
        let now = 1_790_000_000_000i64;
        let account = chorus_core::id::new_id(now as u64, [1; 10]);
        let space = chorus_core::id::new_id(now as u64, [2; 10]);
        let scope = format!("space:{space}");
        conn.execute(
            "INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'system', 'lanterns', 0)",
            [&account],
        )
        .unwrap();
        crate::access::scope::grant(conn, &account, &format!("account:{account}")).unwrap();
        crate::access::scope::grant(conn, &account, &scope).unwrap();
        ingest::server_op(
            conn,
            &account,
            "space.create",
            &scope,
            Some(&space),
            serde_json::json!({"kind": "internal", "name": "Home"}),
            now,
        )
        .unwrap();
        space
    }

    #[test]
    fn fresh_database_records_projection_version_and_does_not_rebuild() {
        let root = temp_tree("proj-fresh");
        let cfg = temp_cfg(&root.0);
        let lock = server_lock::ServerLock::hold(&cfg).unwrap();
        let conn = open_for_server(&cfg, &lock).unwrap();
        assert_eq!(project::projection_version(&conn).unwrap(), project::PROJECTION_VERSION);
        let space = seed_space(&conn);
        drop(conn);

        // Equal version -> no rebuild on reopen: a manual edit to a projection row stays untouched.
        let edit = db::open(&cfg.db_path()).unwrap();
        edit.execute("UPDATE space SET name = 'Tampered' WHERE id = ?1", [&space]).unwrap();
        drop(edit);

        let conn = open_for_server(&cfg, &lock).unwrap();
        let name: String = conn.query_row("SELECT name FROM space WHERE id = ?1", [&space], |r| r.get(0)).unwrap();
        assert_eq!(name, "Tampered", "equal projection_version must not trigger a rebuild");
    }

    fn pre_migration_copies(cfg: &config::Config) -> Vec<PathBuf> {
        std::fs::read_dir(cfg.backup_dir())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("pre-migrate-")))
            .collect()
    }

    #[test]
    fn old_style_projection_rebuilds_on_open_and_migrate_then_backup_and_restore_succeed() {
        let root = temp_tree("proj-auto-rebuild");
        let cfg = temp_cfg(&root.0);
        let lock = server_lock::ServerLock::hold(&cfg).unwrap();
        let conn = open_for_server(&cfg, &lock).unwrap();
        let space = seed_space(&conn);
        drop(conn);

        // Simulate an older build's projection at the current schema (ns2's exact deploy-2 state):
        // strip `created_by_account_id` from `space.clocks` and remove `projection_version` from `server_meta`.
        let old = db::open(&cfg.db_path()).unwrap();
        let raw_clocks: String =
            old.query_row("SELECT clocks FROM space WHERE id = ?1", [&space], |r| r.get(0)).unwrap();
        let mut clocks: serde_json::Value = serde_json::from_str(&raw_clocks).unwrap();
        assert!(clocks.as_object_mut().unwrap().remove("created_by_account_id").is_some());
        old.execute("UPDATE space SET clocks = ?1 WHERE id = ?2", [clocks.to_string(), space.clone()]).unwrap();
        old.execute("DELETE FROM server_meta WHERE key = ?1", [project::PROJECTION_VERSION_KEY]).unwrap();
        assert_eq!(project::projection_version(&old).unwrap(), 0);
        assert_eq!(db::pending_migrations(&old).unwrap(), 0);
        drop(old);

        let conn = open_for_server(&cfg, &lock).unwrap();
        assert_eq!(project::projection_version(&conn).unwrap(), project::PROJECTION_VERSION);
        let rebuilt_clocks: String =
            conn.query_row("SELECT clocks FROM space WHERE id = ?1", [&space], |r| r.get(0)).unwrap();
        let rebuilt_json: serde_json::Value = serde_json::from_str(&rebuilt_clocks).unwrap();
        assert!(
            rebuilt_json.get("created_by_account_id").is_some(),
            "auto-rebuild must restore clocks.created_by_account_id: {rebuilt_json}"
        );
        drop(conn);

        // H1: rebuilding at the current schema (0 pending migrations) must write one pre-migrate copy
        // holding the pre-rebuild state (projection_version 0 and stripped clocks).
        let pre = pre_migration_copies(&cfg);
        assert_eq!(pre.len(), 1, "H1: current-schema auto-rebuild must take one pre-migrate copy: {pre:?}");
        let pre_conn = backup::open_immutable_readonly(&pre[0]).unwrap();
        assert_eq!(project::projection_version(&pre_conn).unwrap(), 0);
        let pre_clocks: String =
            pre_conn.query_row("SELECT clocks FROM space WHERE id = ?1", [&space], |r| r.get(0)).unwrap();
        assert!(serde_json::from_str::<serde_json::Value>(&pre_clocks).unwrap().get("created_by_account_id").is_none());
        drop(pre_conn);

        // Now backup succeeds and is kept, and restore still works.
        let snapshot = backup::create(&cfg, None).unwrap();
        assert!(snapshot.join("verified.json").is_file());
        let restored = root.0.join("restored");
        backup::restore(&snapshot, &restored).unwrap();
        let restored_conn = db::open(&restored.join("chorus.db")).unwrap();
        assert_eq!(project::projection_version(&restored_conn).unwrap(), project::PROJECTION_VERSION);
        let restored_clocks: String =
            restored_conn.query_row("SELECT clocks FROM space WHERE id = ?1", [&space], |r| r.get(0)).unwrap();
        assert_eq!(restored_clocks, rebuilt_clocks);
    }

    /// Seed an account with a valid log holding two relationship rows whose boolean conditions are
    /// `true` and `false`, through the server's normal op path. Returns the account and row ids.
    pub(super) fn seed_boolean_condition_relationships(conn: &Connection) -> (String, String, String) {
        let now = 1_790_000_000_000i64;
        let account = chorus_core::id::new_id(now as u64, [21; 10]);
        let member1 = chorus_core::id::new_id(now as u64, [22; 10]);
        let member2 = chorus_core::id::new_id(now as u64, [23; 10]);
        let reltype = chorus_core::id::new_id(now as u64, [24; 10]);
        let row_true = chorus_core::id::new_id(now as u64, [25; 10]);
        let row_false = chorus_core::id::new_id(now as u64, [26; 10]);
        let scope = format!("account:{account}");
        conn.execute(
            "INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'system', 'condupgrade', 0)",
            [&account],
        )
        .unwrap();
        crate::access::scope::grant(conn, &account, &scope).unwrap();
        let acct = account.clone();
        let mut step = 0i64;
        let mut push = |kind: &str, entity: &str, payload: serde_json::Value| {
            step += 1;
            ingest::server_op(conn, &acct, kind, &scope, Some(entity), payload, now + step).unwrap();
        };
        push("member.create", &member1, serde_json::json!({"name": "M1"}));
        push("member.create", &member2, serde_json::json!({"name": "M2"}));
        push("reltype.set", &reltype, serde_json::json!({"name": "Allies", "is_symmetric": true}));
        let ends = serde_json::json!([
            {"role": "peer", "kind": "member", "id": member1},
            {"role": "peer", "kind": "member", "id": member2}
        ]);
        push(
            "relationship.set",
            &row_true,
            serde_json::json!({"form": "v2", "type_id": reltype, "ends": ends, "condition": true}),
        );
        push(
            "relationship.set",
            &row_false,
            serde_json::json!({"form": "v2", "type_id": reltype, "ends": ends, "condition": false}),
        );
        (account, row_true, row_false)
    }

    /// R2b upgrade: a parent-v4 database stamped `projection_version = 4` holds numeric text
    /// `'1'`/`'0'` for boolean conditions, which decode as JSON numbers and leave rows inactive.
    /// Ordinary server startup must see the stale version, rebuild from the valid log before
    /// serving, and store/load the booleans as `Value::Bool` again.
    #[test]
    fn parent_v4_numeric_boolean_conditions_reproject_on_startup() {
        let root = temp_tree("proj-v4-conditions");
        let cfg = temp_cfg(&root.0);
        let lock = server_lock::ServerLock::hold(&cfg).unwrap();
        let (account, row_true, row_false) = {
            let conn = open_for_server(&cfg, &lock).unwrap();
            let (account, row_true, row_false) = seed_boolean_condition_relationships(&conn);
            // Emulate the parent-4 projection: bound booleans land in the TEXT-affinity condition
            // column as numeric text '1'/'0', stamped projection version 4.
            conn.execute("UPDATE relationship SET condition = 1 WHERE id = ?1", [&row_true]).unwrap();
            conn.execute("UPDATE relationship SET condition = 0 WHERE id = ?1", [&row_false]).unwrap();
            db::set_meta(&conn, project::PROJECTION_VERSION_KEY, "4").unwrap();
            assert_eq!(project::projection_version(&conn).unwrap(), 4);
            for (id, expected) in [(&row_true, "1"), (&row_false, "0")] {
                let stored: (String, String) = conn
                    .query_row("SELECT typeof(condition), condition FROM relationship WHERE id = ?1", [id], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })
                    .unwrap();
                assert_eq!(stored, ("text".into(), expected.into()), "parent-v4 numeric storage shape");
            }
            let stale = crate::access::identity::load(&conn, &account, 1_790_000_000_100).unwrap();
            let stale_row = stale.config.relations.iter().find(|r| r.id == row_true).expect("row loads");
            assert_eq!(
                stale_row.condition,
                Some(serde_json::json!(1)),
                "parent-v4 storage decodes as a number, not boolean true"
            );
            (account, row_true, row_false)
        };

        // Ordinary startup repairs the projections from the valid log before serving.
        let conn = open_for_server(&cfg, &lock).unwrap();
        assert_eq!(project::projection_version(&conn).unwrap(), project::PROJECTION_VERSION);
        let at = 1_790_000_000_100;
        for (id, text, condition) in
            [(&row_true, "true", serde_json::Value::Bool(true)), (&row_false, "false", serde_json::Value::Bool(false))]
        {
            let stored: (String, String) = conn
                .query_row("SELECT typeof(condition), condition FROM relationship WHERE id = ?1", [id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .unwrap();
            assert_eq!(stored, ("text".into(), text.into()), "startup reprojects the boolean as JSON text");
            let loaded = crate::access::identity::load(&conn, &account, at).unwrap();
            let row = loaded.config.relations.iter().find(|r| r.id == *id).expect("row loads");
            assert_eq!(row.condition, Some(condition), "the SQL loader recovers the boolean after upgrade");
        }
        let loaded = crate::access::identity::load(&conn, &account, at).unwrap();
        let (rows, _) = chorus_core::identity::expand::row_views(&loaded.config, at);
        let live: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        assert!(live.contains(&row_true.as_str()), "true condition is active after the upgrade rebuild");
        assert!(!live.contains(&row_false.as_str()), "false condition stays inactive after the upgrade rebuild");
    }

    #[test]
    fn failed_auto_rebuild_refuses_to_start_with_plain_error_and_keeps_pre_migration_copy() {
        let root = temp_tree("proj-rebuild-fail");
        let cfg = temp_cfg(&root.0);
        let old_ver = db::MIGRATIONS.len() - 1;
        {
            let conn = db::open(&cfg.db_path()).unwrap();
            for (name, sql) in &db::MIGRATIONS[..old_ver] {
                db::apply_bare(&conn, name, sql).unwrap();
            }
            db::set_meta(&conn, "schema_version", &old_ver.to_string()).unwrap();
            db::set_meta(&conn, "last_migration", db::MIGRATIONS[old_ver - 1].0).unwrap();
            db::set_meta(&conn, "instance_id", "test-instance").unwrap();
            // A stranded post_revision row without a post.create op makes rebuild_swap fail cleanly.
            conn.execute(
                "INSERT INTO post_revision(post_id, rev, title, text, entities, edited_at, hlc) VALUES ('missing-post', 1, NULL, 'hi', '[]', 0, '1:0:0')",
                [],
            )
            .unwrap();
        }

        let lock = server_lock::ServerLock::hold(&cfg).unwrap();
        let err = open_for_server(&cfg, &lock).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("automatic projection rebuild failed"), "{msg}");
        assert!(msg.contains("post.create"), "{msg}");

        let pre_copies = pre_migration_copies(&cfg);
        assert_eq!(pre_copies.len(), 1, "pre-migration copy must exist when auto-rebuild fails: {pre_copies:?}");
        assert!(!cfg.db_path().with_extension("db.rebuild").exists(), "failed rebuild leaves no .db.rebuild");
        assert!(!project::set_aside_path(&cfg.db_path()).exists(), "failed rebuild leaves no .before-rebuild");
        let reopened = db::open(&cfg.db_path()).unwrap();
        let ops: i64 = reopened.query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap();
        assert_eq!(ops, 0, "original chorus.db remains openable with its op count unchanged");
    }

    #[test]
    fn failed_auto_rebuild_at_current_schema_keeps_pre_migration_copy_and_original_db() {
        let root = temp_tree("proj-rebuild-fail-cur");
        let cfg = temp_cfg(&root.0);
        let lock = server_lock::ServerLock::hold(&cfg).unwrap();
        {
            let conn = open_for_server(&cfg, &lock).unwrap();
            let _space = seed_space(&conn);
            conn.execute("DELETE FROM server_meta WHERE key = ?1", [project::PROJECTION_VERSION_KEY]).unwrap();
            conn.execute(
                "INSERT INTO post_revision(post_id, rev, title, text, entities, edited_at, hlc) VALUES ('missing-post', 1, NULL, 'hi', '[]', 0, '1:0:0')",
                [],
            )
            .unwrap();
        }
        assert!(pre_migration_copies(&cfg).is_empty());

        let err = open_for_server(&cfg, &lock).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("automatic projection rebuild failed"), "{msg}");
        assert_eq!(pre_migration_copies(&cfg).len(), 1, "H1: current-schema failure must keep pre-migrate copy");
        assert!(!cfg.db_path().with_extension("db.rebuild").exists());
        assert!(!project::set_aside_path(&cfg.db_path()).exists());
        let reopened = db::open(&cfg.db_path()).unwrap();
        let ops: i64 = reopened.query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap();
        assert_eq!(ops, 1, "original chorus.db still opens with its op count unchanged");
    }

    #[test]
    fn open_for_cli_refuses_old_projection_version_without_rebuilding_or_copying() {
        let root = temp_tree("proj-cli-refuse");
        let cfg = temp_cfg(&root.0);
        {
            let lock = server_lock::ServerLock::hold(&cfg).unwrap();
            let conn = open_for_server(&cfg, &lock).unwrap();
            let _ = seed_space(&conn);
            conn.execute("DELETE FROM server_meta WHERE key = ?1", [project::PROJECTION_VERSION_KEY]).unwrap();
        }
        let err = open_for_cli(&cfg).unwrap_err();
        let msg = format!("{err:#}");
        assert_eq!(msg, project::NEEDS_REBUILD_MESSAGE);
        assert!(pre_migration_copies(&cfg).is_empty(), "refused CLI open must not take a pre-migrate copy");
        let check = db::open(&cfg.db_path()).unwrap();
        assert_eq!(project::projection_version(&check).unwrap(), 0, "refused CLI open must not stamp or rebuild");
    }

    #[test]
    fn leftover_before_rebuild_file_is_kept_aside_with_timestamp_and_unblocks_start() {
        let root = temp_tree("proj-leftover-aside");
        let cfg = temp_cfg(&root.0);
        let lock = server_lock::ServerLock::hold(&cfg).unwrap();
        let conn = open_for_server(&cfg, &lock).unwrap();
        let space = seed_space(&conn);
        drop(conn);

        // Simulate an interrupted swap after rename(fresh, path) and before remove_file(aside).
        let aside = project::set_aside_path(&cfg.db_path());
        std::fs::copy(cfg.db_path(), &aside).unwrap();

        let conn = open_for_server(&cfg, &lock).unwrap();
        let name: String = conn.query_row("SELECT name FROM space WHERE id = ?1", [&space], |r| r.get(0)).unwrap();
        assert_eq!(name, "Home");
        drop(conn);

        assert!(!aside.exists(), "chorus.db.before-rebuild must be moved aside on start");
        let kept: Vec<PathBuf> = std::fs::read_dir(&cfg.server.data_dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("chorus.db.before-rebuild-")))
            .collect();
        assert_eq!(kept.len(), 1, "expected one timestamped aside copy: {kept:?}");

        // A later rebuild_swap is never blocked by the handled leftover.
        project::rebuild_swap(&cfg.db_path()).expect("rebuild_swap succeeds after leftover aside was handled");
        assert!(!aside.exists());
    }

    #[test]
    fn open_for_cli_fails_when_database_is_missing_and_creates_nothing() {
        let root = temp_tree("proj-cli-missing");
        let cfg = temp_cfg(&root.0);
        assert!(!cfg.db_path().exists());
        let err = open_for_cli(&cfg).unwrap_err();
        assert!(err.to_string().contains("does not exist"), "{err}");
        assert!(!cfg.db_path().exists(), "open_for_cli must not create a missing chorus.db");
    }

    #[test]
    fn open_for_rebuild_reports_single_auto_rebuild() {
        let root = temp_tree("proj-open-rebuild");
        let cfg = temp_cfg(&root.0);
        let lock = server_lock::ServerLock::hold(&cfg).unwrap();
        {
            let conn = open_for_server(&cfg, &lock).unwrap();
            let _ = seed_space(&conn);
            conn.execute("DELETE FROM server_meta WHERE key = ?1", [project::PROJECTION_VERSION_KEY]).unwrap();
        }
        let (conn, rebuilt) = open_for_rebuild(&cfg, &lock, false).unwrap();
        assert_eq!(rebuilt, Some(1), "open_for_rebuild reports the 1 re-projected op");
        assert_eq!(project::projection_version(&conn).unwrap(), project::PROJECTION_VERSION);
    }

    #[test]
    fn open_live_existing_enforces_leftover_missing_schema0_and_projection_version() {
        let root = temp_tree("proj-open-live-existing");
        let cfg = temp_cfg(&root.0);
        let db_path = cfg.db_path();
        let aside = project::set_aside_path(&db_path);

        // 1. Missing database -> refuses without creating chorus.db.
        let err = open_live_existing(&cfg).unwrap_err().to_string();
        assert!(err.contains("does not exist"), "{err}");
        assert!(!db_path.exists());

        // 2. Schema 0 -> refuses without migrating or stamping.
        std::fs::create_dir_all(&cfg.server.data_dir).unwrap();
        {
            let c = Connection::open(&db_path).unwrap();
            c.execute_batch("CREATE TABLE unrelated (x INT);").unwrap();
        }
        let err = open_live_existing(&cfg).unwrap_err().to_string();
        assert!(err.contains("not initialized"), "{err}");

        // 3. Initialized database with behind projection_version -> refuses with NEEDS_REBUILD_MESSAGE.
        std::fs::remove_file(&db_path).unwrap();
        {
            let lock = server_lock::ServerLock::hold(&cfg).unwrap();
            let conn = open_for_server(&cfg, &lock).unwrap();
            conn.execute("DELETE FROM server_meta WHERE key = ?1", [project::PROJECTION_VERSION_KEY]).unwrap();
        }
        let err = open_live_existing(&cfg).unwrap_err().to_string();
        assert_eq!(err, project::NEEDS_REBUILD_MESSAGE);

        // 4. Leftover aside present -> refuses with NEEDS_REBUILD_MESSAGE + aside filename.
        std::fs::copy(&db_path, &aside).unwrap();
        let err = open_live_existing(&cfg).unwrap_err().to_string();
        assert!(err.contains(project::NEEDS_REBUILD_MESSAGE) && err.contains("before-rebuild"), "{err}");

        // 5. Leftover aside cleared and projection_version current -> opens cleanly.
        std::fs::remove_file(&aside).unwrap();
        {
            let lock = server_lock::ServerLock::hold(&cfg).unwrap();
            let _ = open_for_server(&cfg, &lock).unwrap();
        }
        let conn = open_live_existing(&cfg).unwrap();
        assert_eq!(project::projection_version(&conn).unwrap(), project::PROJECTION_VERSION);
    }

    #[test]
    fn repeated_failed_auto_rebuild_reuses_pre_migration_copy_until_db_changes() {
        let root = temp_tree("proj-reuse-copy");
        let cfg = temp_cfg(&root.0);
        let lock = server_lock::ServerLock::hold(&cfg).unwrap();
        {
            let conn = open_for_server(&cfg, &lock).unwrap();
            let _ = seed_space(&conn);
            conn.execute("DELETE FROM server_meta WHERE key = ?1", [project::PROJECTION_VERSION_KEY]).unwrap();
            conn.execute(
                "INSERT INTO post_revision(post_id, rev, title, text, entities, edited_at, hlc) VALUES ('missing-post', 1, NULL, 'hi', '[]', 0, '1:0:0')",
                [],
            )
            .unwrap();
        }

        // First failed start captures one pre-migrate copy.
        open_for_server(&cfg, &lock).unwrap_err();
        let first = pre_migration_copies(&cfg);
        assert_eq!(first.len(), 1, "first failed start creates one copy: {first:?}");

        // Second and third failed starts on the unchanged DB reuse the exact same copy.
        open_for_server(&cfg, &lock).unwrap_err();
        open_for_server(&cfg, &lock).unwrap_err();
        let after = pre_migration_copies(&cfg);
        assert_eq!(after, first, "unchanged DB on repeated failed starts must reuse the existing copy");

        // Changing the DB invalidates reuse and captures a fresh copy on the next failed start.
        std::thread::sleep(std::time::Duration::from_millis(20));
        {
            let edit = db::open(&cfg.db_path()).unwrap();
            edit.execute(
                "INSERT INTO post_revision(post_id, rev, title, text, entities, edited_at, hlc) VALUES ('missing-post-2', 1, NULL, 'hi', '[]', 0, '2:0:0')",
                [],
            )
            .unwrap();
        }
        open_for_server(&cfg, &lock).unwrap_err();
        let updated = pre_migration_copies(&cfg);
        assert_eq!(updated.len(), 2, "modifying chorus.db must trigger a fresh pre-migrate copy: {updated:?}");
    }
}
