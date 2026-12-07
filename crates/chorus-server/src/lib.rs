//! Chorus server: op log, projections, sync, API (docs/SYNC.md, docs/API.md).

pub mod accounts;
pub mod activity;
pub mod ancestry;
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
pub mod home;
pub mod home_install;
pub mod identity_load;
pub mod import;
pub mod ingest;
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
        let conn = open_and_migrate(&cfg)?;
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

pub fn open_and_migrate(cfg: &config::Config) -> anyhow::Result<Connection> {
    let path = cfg.db_path();
    // a `rebuild` interrupted mid-swap (project::rebuild_swap) left the database set aside
    let aside = project::set_aside_path(&path);
    if !path.exists() && aside.exists() {
        std::fs::rename(&aside, &path)?;
        tracing::warn!("put back the database an interrupted rebuild had set aside");
    }
    let existed = path.exists();
    let mut conn = db::open(&path)?;
    let existing_schema = db::schema_version(&conn)? > 0;
    if existed && existing_schema && db::pending_migrations(&conn)? > 0 {
        // refuse to migrate when this copy cannot be taken (OPS §5)
        backup::capture_pre_migration(cfg, &conn)?;
    }
    db::migrate(&mut conn)?;
    // what an integration-era D7 build kept about its shared pool; never stops the start (D-515)
    backup::forget_obsolete_state(&conn);
    // a purge a stop cut short, or whose scrub didn't finish: before anything reads or copies the
    // file (D-457, D-462). A failure is logged and left for the next attempt: it never stops the
    // server from starting.
    purge::finish_if_pending(cfg, &conn);
    fronts::backfill(&conn)?;
    digests::ensure_rule_version(&conn)?;
    if db::meta(&conn, "instance_id")?.is_none() {
        let id = chorus_core::id::new_id(now_ms() as u64, rand::random());
        db::set_meta(&conn, "instance_id", &id)?;
        db::set_meta(&conn, "epoch", "1")?;
    }
    if project::projection_version(&conn)? < project::PROJECTION_VERSION {
        drop(conn);
        let started = std::time::Instant::now();
        let ops =
            project::rebuild_swap(&path).map_err(|e| anyhow::anyhow!("automatic projection rebuild failed: {e:#}"))?;
        let reopened = db::open(&path)?;
        project::record_projection_version(&reopened)?;
        tracing::info!(
            ops,
            elapsed_ms = started.elapsed().as_millis() as u64,
            version = project::PROJECTION_VERSION,
            "rebuilt projections automatically ({ops} ops in {:.1?})",
            started.elapsed()
        );
        return Ok(reopened);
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

pub mod search_view;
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
            for (index, (_, sql)) in db::MIGRATIONS.iter().enumerate().take(db::MIGRATIONS.len() - 1) {
                conn.execute_batch(sql).unwrap();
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

        let conn = open_and_migrate(&cfg).unwrap();
        assert_eq!(db::pending_migrations(&conn).unwrap(), 0);
        drop(conn);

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
            for (index, (_, sql)) in db::MIGRATIONS.iter().enumerate().take(db::MIGRATIONS.len() - 1) {
                conn.execute_batch(sql).unwrap();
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

        let conn = open_and_migrate(&cfg).unwrap();
        assert_eq!(db::pending_migrations(&conn).unwrap(), 0);
        drop(conn);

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
        ingest::grant(conn, &account, &format!("account:{account}")).unwrap();
        ingest::grant(conn, &account, &scope).unwrap();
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
        let conn = open_and_migrate(&cfg).unwrap();
        assert_eq!(project::projection_version(&conn).unwrap(), project::PROJECTION_VERSION);
        let space = seed_space(&conn);
        drop(conn);

        // Equal version -> no rebuild on reopen: a manual edit to a projection row stays untouched.
        let edit = db::open(&cfg.db_path()).unwrap();
        edit.execute("UPDATE space SET name = 'Tampered' WHERE id = ?1", [&space]).unwrap();
        drop(edit);

        let conn = open_and_migrate(&cfg).unwrap();
        let name: String = conn.query_row("SELECT name FROM space WHERE id = ?1", [&space], |r| r.get(0)).unwrap();
        assert_eq!(name, "Tampered", "equal projection_version must not trigger a rebuild");
    }

    #[test]
    fn old_style_projection_rebuilds_on_open_and_migrate_then_backup_and_restore_succeed() {
        let root = temp_tree("proj-auto-rebuild");
        let cfg = temp_cfg(&root.0);
        let conn = open_and_migrate(&cfg).unwrap();
        let space = seed_space(&conn);
        drop(conn);

        // Simulate an older build's projection: strip `created_by_account_id` from `space.clocks`
        // and remove `projection_version` from `server_meta`.
        let old = db::open(&cfg.db_path()).unwrap();
        let raw_clocks: String =
            old.query_row("SELECT clocks FROM space WHERE id = ?1", [&space], |r| r.get(0)).unwrap();
        let mut clocks: serde_json::Value = serde_json::from_str(&raw_clocks).unwrap();
        assert!(clocks.as_object_mut().unwrap().remove("created_by_account_id").is_some());
        old.execute("UPDATE space SET clocks = ?1 WHERE id = ?2", [clocks.to_string(), space.clone()]).unwrap();
        old.execute("DELETE FROM server_meta WHERE key = ?1", [project::PROJECTION_VERSION_KEY]).unwrap();
        assert_eq!(project::projection_version(&old).unwrap(), 0);
        drop(old);

        let conn = open_and_migrate(&cfg).unwrap();
        assert_eq!(project::projection_version(&conn).unwrap(), project::PROJECTION_VERSION);
        let rebuilt_clocks: String =
            conn.query_row("SELECT clocks FROM space WHERE id = ?1", [&space], |r| r.get(0)).unwrap();
        let rebuilt_json: serde_json::Value = serde_json::from_str(&rebuilt_clocks).unwrap();
        assert!(
            rebuilt_json.get("created_by_account_id").is_some(),
            "auto-rebuild must restore clocks.created_by_account_id: {rebuilt_json}"
        );
        drop(conn);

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

    #[test]
    fn failed_auto_rebuild_refuses_to_start_with_plain_error_and_keeps_pre_migration_copy() {
        let root = temp_tree("proj-rebuild-fail");
        let cfg = temp_cfg(&root.0);
        let old_ver = db::MIGRATIONS.len() - 1;
        {
            let conn = db::open(&cfg.db_path()).unwrap();
            for (_, sql) in &db::MIGRATIONS[..old_ver] {
                conn.execute_batch(sql).unwrap();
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

        let err = open_and_migrate(&cfg).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("automatic projection rebuild failed"), "{msg}");
        assert!(msg.contains("post.create"), "{msg}");

        let pre_copies: Vec<PathBuf> = std::fs::read_dir(cfg.backup_dir())
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("pre-migrate-")))
            .collect();
        assert_eq!(pre_copies.len(), 1, "pre-migration copy must exist when auto-rebuild fails: {pre_copies:?}");
    }
}
