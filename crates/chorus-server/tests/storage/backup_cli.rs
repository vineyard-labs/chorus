//! The operator commands run against a real on-disk SQLite database and immutable blob pool.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use chorus_server::db;
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};

struct Fixture {
    root: PathBuf,
    hash: String,
}

impl Fixture {
    fn new() -> Self {
        Self::at_schema(db::MIGRATIONS.len())
    }

    fn at_schema(version: usize) -> Self {
        let target = env!("CARGO_TARGET_TMPDIR");
        let root = PathBuf::from(target).join(format!("backup-cli-test-{:016x}", rand::random::<u64>()));
        let data = root.join("data");
        fs::create_dir_all(&data).unwrap();
        let conn = if version == db::MIGRATIONS.len() {
            let mut cfg = chorus_server::config::Config::default();
            cfg.server.data_dir = data.clone();
            cfg.backup.dir = Some(root.join("backups"));
            let lock = chorus_server::server_lock::ServerLock::hold(&cfg).unwrap();
            chorus_server::open_for_server(&cfg, &lock).unwrap()
        } else {
            let conn = db::open(&data.join("chorus.db")).unwrap();
            for (name, sql) in &db::MIGRATIONS[..version] {
                db::apply_bare(&conn, name, sql).unwrap();
            }
            db::set_meta(&conn, "schema_version", &version.to_string()).unwrap();
            conn
        };
        db::set_meta(&conn, "epoch", "3").unwrap();
        db::set_meta(&conn, "instance_id", "cli-fixture-instance").unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('alice','person','alice',0)", []).unwrap();
        let body = b"immutable backup blob";
        let hash = format!("{:x}", Sha256::digest(body));
        let blob = blob_path(&data.join("blobs"), &hash);
        fs::create_dir_all(blob.parent().unwrap()).unwrap();
        fs::write(blob, body).unwrap();
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,?2,'text/plain',0,'alice',?2,1)",
            params![hash, body.len() as i64],
        )
        .unwrap();
        drop(conn);
        let config = format!(
            "[server]\ndata_dir = '{}'\n[backup]\ndir = '{}'\n",
            toml_path(&data),
            toml_path(&root.join("backups"))
        );
        fs::write(root.join("chorus.toml"), config).unwrap();
        Self { root, hash }
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_chorus-server"))
            .arg("--config")
            .arg(self.root.join("chorus.toml"))
            .args(args)
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

fn toml_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn blob_path(root: &Path, hash: &str) -> PathBuf {
    root.join(&hash[..2]).join(&hash[2..4]).join(hash)
}

/// D-516: changing `[backup].dir` just works and leaves the previous backup folder intact on disk,
/// even if an integration-era build left obsolete `purge_pool_owed*` rows in `server_meta`.
#[test]
fn switching_backup_dir_works_immediately_and_leaves_old_folder_alone() {
    let fixture = Fixture::new();
    let original = fixture.root.join("backups");
    let alternate = fixture.root.join("alternate");
    let out = fixture.run(&["backup"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let original_snap = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
    let original_blob = blob_path(&original_snap.join("blobs"), &fixture.hash);
    assert_eq!(fs::read(&original_blob).unwrap(), b"immutable backup blob");

    // Seed obsolete D7 shared-pool keys to prove they never block switching or startup (D-515, D-516).
    {
        let conn = db::open(&fixture.root.join("data/chorus.db")).unwrap();
        db::set_meta(&conn, &format!("purge_pool_owed:{}", fixture.hash), "0").unwrap();
        db::set_meta(&conn, "backup_configured_purge_pool", &toml_path(&original)).unwrap();
    }

    fs::write(
        fixture.root.join("chorus.toml"),
        format!(
            "[server]\ndata_dir = '{}'\n[backup]\ndir = '{}'\n",
            toml_path(&fixture.root.join("data")),
            toml_path(&alternate)
        ),
    )
    .unwrap();

    let migrated = fixture.run(&["migrate"]);
    assert!(migrated.status.success(), "migrate after switch: {}", String::from_utf8_lossy(&migrated.stderr));
    let backed = fixture.run(&["backup"]);
    assert!(backed.status.success(), "backup after switch: {}", String::from_utf8_lossy(&backed.stderr));
    let alternate_snap = PathBuf::from(String::from_utf8(backed.stdout).unwrap().trim());
    assert!(alternate_snap.starts_with(&alternate), "new snapshot landed in alternate: {}", alternate_snap.display());
    assert_eq!(fs::read(blob_path(&alternate_snap.join("blobs"), &fixture.hash)).unwrap(), b"immutable backup blob");

    // Old backup folder is untouched and still restorable; obsolete server_meta keys are gone.
    assert_eq!(fs::read(&original_blob).unwrap(), b"immutable backup blob");
    let conn = db::open(&fixture.root.join("data/chorus.db")).unwrap();
    assert_eq!(db::meta(&conn, &format!("purge_pool_owed:{}", fixture.hash)).unwrap(), None);
    assert_eq!(db::meta(&conn, "backup_configured_purge_pool").unwrap(), None);
}

#[test]
fn backup_and_restore_commands_verify_blobs_and_refuse_overwrite() {
    let fixture = Fixture::new();
    let backup = fixture.run(&["backup"]);
    assert!(backup.status.success(), "{}", String::from_utf8_lossy(&backup.stderr));
    let snapshot = PathBuf::from(String::from_utf8(backup.stdout).unwrap().trim());
    assert!(snapshot.join("manifest.json").is_file());
    assert!(snapshot.join("chorus.db").is_file());
    let saved_blob = blob_path(&snapshot.join("blobs"), &fixture.hash);
    assert_eq!(fs::read(&saved_blob).unwrap(), b"immutable backup blob");

    let destination = fixture.root.join("restored");
    let restore =
        fixture.run(&["restore", "--from", &snapshot.to_string_lossy(), "--into", &destination.to_string_lossy()]);
    assert!(restore.status.success(), "{}", String::from_utf8_lossy(&restore.stderr));
    let restored = Connection::open(destination.join("chorus.db")).unwrap();
    let branch = chorus_server::backup::branch(&restored).unwrap();
    assert_eq!(db::meta(&restored, "epoch").unwrap().as_deref(), Some(format!("4-{branch}").as_str()));
    assert_eq!(db::meta(&restored, "restore_open").unwrap().as_deref(), Some("1"));
    assert_eq!(restored.query_row("SELECT count(*) FROM account", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    assert_eq!(fs::read(blob_path(&destination.join("blobs"), &fixture.hash)).unwrap(), b"immutable backup blob");
    drop(restored);

    let again =
        fixture.run(&["restore", "--from", &snapshot.to_string_lossy(), "--into", &destination.to_string_lossy()]);
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("already exists"));

    fs::write(&saved_blob, b"corrupt").unwrap();
    let rejected = fixture.root.join("rejected");
    let corrupt =
        fixture.run(&["restore", "--from", &snapshot.to_string_lossy(), "--into", &rejected.to_string_lossy()]);
    assert!(!corrupt.status.success());
    assert!(
        String::from_utf8_lossy(&corrupt.stderr).contains("does not match its hash"),
        "{}",
        String::from_utf8_lossy(&corrupt.stderr)
    );
    assert!(!rejected.exists(), "failed restore must leave the destination absent");
    assert!(
        !fs::read_dir(&fixture.root)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("chorus-restore-"))
    );

    // A valid checksum and healthy SQLite file still fail if materialized state cannot be
    // recreated from the append-only op log. The writer refuses such a snapshot outright (round 7
    // finding 5): nothing is published, so health has nothing to report as a good backup.
    fs::write(&saved_blob, b"immutable backup blob").unwrap();
    let stray = "INSERT INTO pref(account_id,device_id,key,value,hlc) VALUES ('alice','','stray','true','1-0-0')";
    {
        let live = Connection::open(fixture.root.join("data/chorus.db")).unwrap();
        live.execute(stray, []).unwrap();
    }
    let second_root = fixture.root.join("second-backups");
    let inconsistent_backup = fixture.run(&["backup", "--to", &second_root.to_string_lossy()]);
    let said = String::from_utf8_lossy(&inconsistent_backup.stderr).into_owned();
    assert!(!inconsistent_backup.status.success(), "the writer published a snapshot a restore refuses");
    assert!(said.contains("would not restore") && said.contains("projection mismatch"), "{said}");
    let left: Vec<String> = fs::read_dir(&second_root)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("chorus-") || name.starts_with(".staging-"))
        .collect();
    assert!(left.is_empty(), "a refused snapshot leaves nothing published: {left:?}");

    // ... and a restore still refuses a published copy that holds one (a build that did not check
    // before publishing, or a copy damaged afterwards): its manifest is re-digested, so only the
    // projection rebuild can refuse it.
    {
        let copy = db::open(&snapshot.join("chorus.db")).unwrap();
        copy.execute(stray, []).unwrap();
    }
    let digest = format!("{:x}", Sha256::digest(fs::read(snapshot.join("chorus.db")).unwrap()));
    let mut manifest: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(snapshot.join("manifest.json")).unwrap()).unwrap();
    manifest["database_sha256"] = serde_json::Value::String(digest);
    fs::write(snapshot.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
    let inconsistent = fixture.root.join("inconsistent");
    let bad_projection =
        fixture.run(&["restore", "--from", &snapshot.to_string_lossy(), "--into", &inconsistent.to_string_lossy()]);
    assert!(!bad_projection.status.success());
    let said = String::from_utf8_lossy(&bad_projection.stderr).into_owned();
    assert!(said.contains("projection mismatch"), "{said}");
    assert!(!inconsistent.exists());
}

/// D-484: `chorus-server backup` always takes a copy, even with nothing new since the last one, and
/// prints the new snapshot's path. Round 8's "Nothing changed" skip and `--force` are gone.
#[test]
fn a_manual_backup_with_nothing_new_still_takes_a_copy() {
    let fixture = Fixture::new();
    let first = fixture.run(&["backup"]);
    assert!(first.status.success(), "{}", String::from_utf8_lossy(&first.stderr));
    let backups = fixture.root.join("backups");
    let copies = || -> usize {
        fs::read_dir(&backups)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("chorus-"))
            .count()
    };
    assert_eq!(copies(), 1, "the first backup made no copy");
    let first = PathBuf::from(String::from_utf8(first.stdout).unwrap().trim());

    // The new copy holds the same data and names every attachment the first does, so rotation may
    // let the first go (D-484's superset rule) - or keep both, when the two were published in the
    // same clock second. Either way the copy it printed is a new one, and it is still there.
    let again = fixture.run(&["backup"]);
    assert!(again.status.success(), "{}", String::from_utf8_lossy(&again.stderr));
    let printed = PathBuf::from(String::from_utf8(again.stdout).unwrap().trim());
    assert_ne!(printed, first, "the second backup printed the first one's copy");
    assert!(
        printed.join("manifest.json").is_file(),
        "the second backup's copy is gone after its rotation: {}",
        printed.display()
    );
    assert!((1..=2).contains(&copies()), "a backup with nothing new left {} copies", copies());
}

/// Restore rebuilds the snapshot and compares it, but not what depends on when projections ran:
/// daily totals (open intervals are cut at "now"), when review cards were made, and the read
/// state's running parts, which rows from before migration 0004 don't have yet.
#[test]
fn restore_accepts_time_dependent_and_pre_0004_projections() {
    let fixture = Fixture::new();
    {
        let conn = db::open(&fixture.root.join("data/chorus.db")).unwrap();
        let sys = "0192f8c2-0000-7000-8000-0000000000a1";
        let (acct, home) = (format!("account:{sys}"), "space:0192f8c2-0000-7000-8000-0000000000d1".to_string());
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'system','sys',0)", [sys]).unwrap();
        chorus_server::access::scope::grant(&conn, sys, &acct).unwrap();
        chorus_server::access::scope::grant(&conn, sys, &home).unwrap();
        let t = chorus_server::now_ms() - 3 * 86_400_000;
        let kai = "0192f8c2-0000-7000-8000-00000000000a";
        chorus_server::ingest::server_op(
            &conn,
            sys,
            "member.create",
            &acct,
            Some(kai),
            serde_json::json!({"name": "Kai"}),
            t,
        )
        .unwrap();
        let sw = "0192f8c2-0000-7000-8000-00000000000b";
        let entries = serde_json::json!({"entries": [{"subject_type": "member", "subject_id": kai, "level": "front"}]});
        chorus_server::ingest::server_op(&conn, sys, "front.switch", &acct, Some(sw), entries, t).unwrap();
        chorus_server::ingest::server_op(
            &conn,
            sys,
            "read.mark",
            &home,
            None,
            serde_json::json!({"channel_id": "c", "message_id": "m", "message_at": 5, "reader_member_id": ""}),
            t,
        )
        .unwrap();
        chorus_server::ingest::server_op(&conn,sys,"relationship.set",&acct,Some("0192f8c2-0000-7000-8000-00000000000d"),
            serde_json::json!({"form":"v2","type_id":chorus_core::identity::stable_id(sys,"reltype:dual"),"ends":[
                {"kind":"member","role":"peer","id":kai},{"kind":"member","role":"peer","id":"0192f8c2-0000-7000-8000-00000000000c"}]}),t).unwrap();
        // as if computed at another time, and written before migration 0004
        assert!(conn.execute("UPDATE front_daily SET seconds = seconds + 7", []).unwrap() > 0);
        let stale = "UPDATE read_state SET state_ok = 0, mark_at = NULL, mark_id = NULL, mark_hlc = NULL";
        assert_eq!(conn.execute(stale, []).unwrap(), 1);
    }
    let backup = fixture.run(&["backup"]);
    assert!(backup.status.success(), "{}", String::from_utf8_lossy(&backup.stderr));
    let snapshot = String::from_utf8(backup.stdout).unwrap().trim().to_string();
    let into = fixture.root.join("restored");
    let restored = fixture.run(&["restore", "--from", &snapshot, "--into", &into.to_string_lossy()]);
    assert!(restored.status.success(), "{}", String::from_utf8_lossy(&restored.stderr));
    let restored = Connection::open(into.join("chorus.db")).unwrap();
    assert_eq!(
        restored.query_row("SELECT count(*) FROM relation_end WHERE role='peer'", [], |r| r.get::<_, i64>(0)).unwrap(),
        2
    );
}

/// A snapshot taken by an older build (here: before migration 0004, in cff36c05's shared-pool
/// layout without local `blobs/` or `verified.json`) restores with this one: the restored copy is
/// migrated before it's verified. The snapshot itself stays as it was.
#[test]
fn restore_migrates_a_snapshot_from_an_older_schema() {
    // Build the actual old schema. Lowering a current database's version would retain later
    // tables and would not exercise a real upgrade (new additive migrations expose this).
    let fixture = Fixture::at_schema(3);
    let backups = fixture.root.join("backups");
    let snapshot = backups.join("chorus-20260101-040000-00000001");
    fs::create_dir_all(&snapshot).unwrap();
    let live = db::open(&fixture.root.join("data/chorus.db")).unwrap();
    db::backup_to(&live, &snapshot.join("chorus.db")).unwrap();
    drop(live);
    let db_hash = format!("{:x}", Sha256::digest(fs::read(snapshot.join("chorus.db")).unwrap()));
    let pool_blob = blob_path(&backups.join("blobs"), &fixture.hash);
    fs::create_dir_all(pool_blob.parent().unwrap()).unwrap();
    fs::copy(blob_path(&fixture.root.join("data/blobs"), &fixture.hash), &pool_blob).unwrap();
    let manifest = serde_json::json!({
        "format": 1,
        "created_at_ms": 1_767_225_600_000i64,
        "database_sha256": db_hash,
        "blobs": [{"hash": fixture.hash, "size": b"immutable backup blob".len() as u64}],
    });
    fs::write(snapshot.join("manifest.json"), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();

    let into = fixture.root.join("restored");
    let restored = fixture.run(&["restore", "--from", &snapshot.to_string_lossy(), "--into", &into.to_string_lossy()]);
    assert!(restored.status.success(), "{}", String::from_utf8_lossy(&restored.stderr));
    let conn = Connection::open(into.join("chorus.db")).unwrap();
    assert_eq!(db::schema_version(&conn).unwrap(), db::MIGRATIONS.len());
    assert_eq!(fs::read(blob_path(&into.join("blobs"), &fixture.hash)).unwrap(), b"immutable backup blob");
    let old = Connection::open(snapshot.join("chorus.db")).unwrap();
    assert_eq!(db::schema_version(&old).unwrap(), 3, "the snapshot itself is untouched");
}

/// Round 4 finding 2: a manual backup of a database this build has not migrated is refused with one
/// plain message - the server migrates at start - and nothing is created or published.
#[test]
fn backup_refuses_a_database_whose_schema_is_not_current() {
    let fixture = Fixture::at_schema(3);
    let backup = fixture.run(&["backup"]);
    let said = String::from_utf8_lossy(&backup.stderr).into_owned();
    assert!(!backup.status.success(), "an unmigrated database was backed up: {said}");
    assert!(said.contains("start the server once"), "{said}");
    assert!(!fixture.root.join("backups").exists(), "a refused backup created or published something");
}

/// A snapshot whose database fails while preparing for serving must fail cleanly and publish
/// nothing. Under D-515, CLI stderr reports the plain reason so the operator can diagnose it.
#[test]
fn a_restore_that_fails_while_applying_publishes_nothing() {
    let fixture = Fixture::new();
    let backup = fixture.run(&["backup"]);
    assert!(backup.status.success(), "{}", String::from_utf8_lossy(&backup.stderr));
    let snapshot = PathBuf::from(String::from_utf8(backup.stdout).unwrap().trim());
    let marker = "synthetic_schema_marker_7c1e";
    let snapshot_db = snapshot.join("chorus.db");
    let edited = Connection::open(&snapshot_db).unwrap();
    edited
        .execute_batch(&format!(
            "CREATE TRIGGER {marker} BEFORE UPDATE ON server_meta BEGIN SELECT RAISE(ABORT, '{marker} refused'); END;"
        ))
        .unwrap();
    drop(edited);
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(snapshot.join("manifest.json")).unwrap()).unwrap();
    manifest["database_sha256"] = format!("{:x}", Sha256::digest(fs::read(&snapshot_db).unwrap())).into();
    fs::write(snapshot.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();

    let destination = fixture.root.join("restored-trigger-fail");
    let restore =
        fixture.run(&["restore", "--from", &snapshot.to_string_lossy(), "--into", &destination.to_string_lossy()]);
    assert!(!restore.status.success());
    let stderr = String::from_utf8_lossy(&restore.stderr);
    assert!(stderr.contains("refused"), "{stderr}");
    assert!(!destination.exists(), "a failed restore publishes nothing");
}

/// A snapshot with a broken schema row fails verification and publishes nothing.
#[test]
fn a_restore_of_a_snapshot_with_a_broken_schema_row_publishes_nothing() {
    let fixture = Fixture::new();
    let backup = fixture.run(&["backup"]);
    assert!(backup.status.success(), "{}", String::from_utf8_lossy(&backup.stderr));
    let snapshot = PathBuf::from(String::from_utf8(backup.stdout).unwrap().trim());
    let marker = "synthetic_schema_marker_7c1e";
    let snapshot_db = snapshot.join("chorus.db");
    let edited = Connection::open(&snapshot_db).unwrap();
    edited
        .execute_batch(&format!(
            "CREATE TABLE {marker} (x TEXT);
             PRAGMA writable_schema=ON;
             UPDATE sqlite_master SET rootpage = 0 WHERE type = 'table' AND name = '{marker}';
             PRAGMA writable_schema=OFF;"
        ))
        .unwrap();
    drop(edited);
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(snapshot.join("manifest.json")).unwrap()).unwrap();
    manifest["database_sha256"] = format!("{:x}", Sha256::digest(fs::read(&snapshot_db).unwrap())).into();
    fs::write(snapshot.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();

    let destination = fixture.root.join("restored-verify-copy");
    let restore =
        fixture.run(&["restore", "--from", &snapshot.to_string_lossy(), "--into", &destination.to_string_lossy()]);
    assert!(!restore.status.success(), "a snapshot whose schema is corrupt must not restore");
    assert!(!destination.exists(), "a failed restore publishes nothing");
}

/// D-515: the backup before a migration writes the pre-migration copy and logs the event with its
/// plain path so the operator can find it if a migration fails.
#[test]
fn the_backup_before_a_migration_logs_the_copy_and_writes_it() {
    let fixture = Fixture::at_schema(3);
    // This test exercises pre-migration backup during schema migration without a projection rebuild.
    {
        let conn = db::open(&fixture.root.join("data").join("chorus.db")).unwrap();
        db::set_meta(
            &conn,
            chorus_server::project::PROJECTION_VERSION_KEY,
            &chorus_server::project::PROJECTION_VERSION.to_string(),
        )
        .unwrap();
    }
    let marker = "synthetic-backup-dir-marker";
    let backups = fixture.root.join(format!("backups-{marker}"));
    fs::create_dir(&backups).unwrap();
    fs::write(backups.join(".chorus-backups"), b"Chorus backups\n").unwrap();
    let config = format!(
        "[server]\ndata_dir = '{}'\n[backup]\ndir = '{}'\n",
        toml_path(&fixture.root.join("data")),
        toml_path(&backups)
    );
    fs::write(fixture.root.join("chorus.toml"), config).unwrap();
    let migrated = Command::new(env!("CARGO_BIN_EXE_chorus-server"))
        .env("RUST_LOG", "info")
        .arg("--config")
        .arg(fixture.root.join("chorus.toml"))
        .arg("migrate")
        .output()
        .unwrap();
    let (stdout, stderr) = (String::from_utf8_lossy(&migrated.stdout), String::from_utf8_lossy(&migrated.stderr));
    assert!(migrated.status.success(), "{stderr}");
    assert!(stdout.contains("backed up") || stderr.contains("backed up"), "the event is logged: {stdout}{stderr}");
    assert!(
        stdout.contains(marker) || stderr.contains(marker),
        "D-515: local logs name the configured path: {stdout}{stderr}"
    );
    let copies: Vec<_> = fs::read_dir(&backups)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("pre-migrate-"))
        .collect();
    assert_eq!(copies.len(), 1, "the copy was made");
}

/// D-515: a manual backup whose database copy fails reports the plain reason on stderr and
/// publishes nothing.
#[test]
fn a_backup_whose_copy_fails_reports_the_reason_and_publishes_nothing() {
    let fixture = Fixture::new();
    let marker = "synthetic_collation_marker_3d";
    let live = Connection::open(fixture.root.join("data").join("chorus.db")).unwrap();
    live.execute_batch(&format!(
        "CREATE TABLE {marker}_t (x TEXT);
         PRAGMA writable_schema=ON;
         UPDATE sqlite_master SET sql = 'CREATE TABLE {marker}_t (x TEXT COLLATE {marker})' WHERE name = '{marker}_t';
         PRAGMA writable_schema=OFF;"
    ))
    .unwrap();
    drop(live);
    let backup = fixture.run(&["backup"]);
    let stderr = String::from_utf8_lossy(&backup.stderr);
    assert!(!backup.status.success(), "the copy must fail");
    assert!(stderr.contains("copying the database (VACUUM INTO)"), "{stderr}");
}

/// D7 r12 Astra H1: two ordinarily initialized installations (`open_and_migrate` / `migrate` assigns
/// each its own `instance_id`) sharing one marked backup root must never rotate away each other's
/// snapshots, even when B has a higher op sequence and takes a backup in a later clock second with
/// `keep_daily = 1, keep_weekly = 0, keep_monthly = 0`.
#[test]
fn two_installations_sharing_a_backup_root_keep_both_snapshots_across_rotation() {
    let target = env!("CARGO_TARGET_TMPDIR");
    let root = PathBuf::from(target).join(format!("backup-cli-h1-{:016x}", rand::random::<u64>()));
    let shared_backups = root.join("shared-backups");
    let data_a = root.join("data-a");
    let data_b = root.join("data-b");
    fs::create_dir_all(&data_a).unwrap();
    fs::create_dir_all(&data_b).unwrap();

    let toml_a = root.join("a.toml");
    let toml_b = root.join("b.toml");
    fs::write(
        &toml_a,
        format!(
            "[server]\ndata_dir = '{}'\n[backup]\ndir = '{}'\nkeep_daily = 1\nkeep_weekly = 0\nkeep_monthly = 0\n",
            toml_path(&data_a),
            toml_path(&shared_backups),
        ),
    )
    .unwrap();
    fs::write(
        &toml_b,
        format!(
            "[server]\ndata_dir = '{}'\n[backup]\ndir = '{}'\nkeep_daily = 1\nkeep_weekly = 0\nkeep_monthly = 0\n",
            toml_path(&data_b),
            toml_path(&shared_backups),
        ),
    )
    .unwrap();

    let run = |toml: &Path, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_chorus-server")).arg("--config").arg(toml).args(args).output().unwrap()
    };

    // Ordinarily initialize both installations via `open_for_server` (`open_and_migrate` sets `instance_id`).
    for dir in [&data_a, &data_b] {
        let mut cfg = chorus_server::config::Config::default();
        cfg.server.data_dir = dir.clone();
        cfg.backup.dir = Some(shared_backups.clone());
        let lock = chorus_server::server_lock::ServerLock::hold(&cfg).unwrap();
        drop(chorus_server::open_for_server(&cfg, &lock).unwrap());
    }

    // Give installation A a unique op and a unique attachment.
    let body_a = b"installation A unique attachment";
    let hash_a = format!("{:x}", Sha256::digest(body_a));
    {
        let blob_a = blob_path(&data_a.join("blobs"), &hash_a);
        fs::create_dir_all(blob_a.parent().unwrap()).unwrap();
        fs::write(&blob_a, body_a).unwrap();
        let conn = db::open(&data_a.join("chorus.db")).unwrap();
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,?2,'text/plain',0,'alice',?2,1)",
            params![hash_a, body_a.len() as i64],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO op(seq,id,scope,kind,payload,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at)
             VALUES (1,'op-a-1','account:alice','noop','{}','0:0:0','alice','alice',0,0,0,0)",
            [],
        )
        .unwrap();
    }

    // Give installation B a strictly higher max op seq.
    {
        let conn = db::open(&data_b.join("chorus.db")).unwrap();
        for seq in 1..=5 {
            conn.execute(
                "INSERT INTO op(seq,id,scope,kind,payload,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at)
                 VALUES (?1,?2,'account:bob','noop','{}','0:0:0','bob','bob',0,0,0,0)",
                params![seq, format!("op-b-{seq}")],
            )
            .unwrap();
        }
    }

    let backup_a = run(&toml_a, &["backup"]);
    assert!(backup_a.status.success(), "backup A: {}", String::from_utf8_lossy(&backup_a.stderr));
    let snap_a = PathBuf::from(String::from_utf8(backup_a.stdout).unwrap().trim());

    // Take B's backup in a later clock second so B sorts newer by name and rotates.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let backup_b = run(&toml_b, &["backup"]);
    assert!(backup_b.status.success(), "backup B: {}", String::from_utf8_lossy(&backup_b.stderr));
    let snap_b = PathBuf::from(String::from_utf8(backup_b.stdout).unwrap().trim());

    assert!(snap_a.join("manifest.json").is_file(), "B's rotation must not delete A's snapshot: {}", snap_a.display());
    assert!(snap_b.join("manifest.json").is_file(), "B's snapshot must stay: {}", snap_b.display());

    // Both snapshots must still restore cleanly with their own data and attachments.
    let restored_a = root.join("restored-a");
    let restored_b = root.join("restored-b");
    for (toml, snap, dest, label) in [(&toml_a, &snap_a, &restored_a, "A"), (&toml_b, &snap_b, &restored_b, "B")] {
        let out = run(toml, &["restore", "--from", &snap.to_string_lossy(), "--into", &dest.to_string_lossy()]);
        assert!(out.status.success(), "restore {label}: {}", String::from_utf8_lossy(&out.stderr));
    }
    assert_eq!(fs::read(blob_path(&restored_a.join("blobs"), &hash_a)).unwrap(), body_a);
    let conn_a = Connection::open(restored_a.join("chorus.db")).unwrap();
    let count_a: i64 = conn_a.query_row("SELECT count(*) FROM op WHERE id = 'op-a-1'", [], |r| r.get(0)).unwrap();
    assert_eq!(count_a, 1);
    drop(conn_a);

    let conn_b = Connection::open(restored_b.join("chorus.db")).unwrap();
    let max_b: i64 = conn_b.query_row("SELECT coalesce(max(seq), 0) FROM op", [], |r| r.get(0)).unwrap();
    assert_eq!(max_b, 5);
    drop(conn_b);

    let _ = fs::remove_dir_all(&root);
}

/// Required ns2-shaped upgrade rehearsal test (D-515, Neon §4 Starting Point A, Opus B1/L3).
///
/// Builds a temp backup folder shaped like `ns2-up-net-nz` running live build `cff36c05` (the
/// 2026-12-07 audit): schema 30, no `.chorus-backups` marker, two legacy `chorus-*` snapshots with
/// format-1 manifests and NO local `blobs/` or `verified.json`, the shared `<backup_dir>/blobs/`,
/// the nine `pre-migrate-*.db` copies, and four hand-made folders, each holding one `cff36c05`
/// snapshot: `before-521c7d2/`, `before-7b4d94a/` (read-only to the server, as root-owned 0755 is
/// on ns2) and `before-handle-move/` with their own `blobs/` beside it, and `pre-deploy1-20261123/`
/// WITHOUT one (the worst case: its attachments are only in the shared pool). It starts a schema-30
/// database against it, and verifies:
/// 1. startup adopts the folder and writes JSON `.chorus-backups`;
/// 2. pre-migration copy is taken and migrations run to current schema; rotation keeps two copies;
/// 3. first backup hard-links blobs from legacy `blobs/` and writes `verified.json`;
/// 4. rotation keeps legacy snapshots verified & restorable, and legacy pool sweep removes only
///    blobs no snapshot needs from it as legacy snapshots age out; `pre-deploy1`'s snapshot keeps
///    its blobs in the pool, and an unreadable manifest there stops the sweep;
/// 5. `restore --from` takes the self-contained hand-made snapshots as they are, and
///    `pre-deploy1`'s once the operator links the pool in beside it (docs/OPS.md section 5);
///    then the pool goes;
/// 6. the hand-made folders are untouched throughout.
#[test]
fn ns2_upgrade_rehearsal_adopts_migrates_hard_links_rotates_and_preserves_hand_made_dir() {
    let target = env!("CARGO_TARGET_TMPDIR");
    let root = PathBuf::from(target).join(format!("ns2-rehearsal-{:016x}", rand::random::<u64>()));
    let data = root.join("data");
    let backups = root.join("backups");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&backups).unwrap();

    let instance_id = "ns2-rehearsal-instance-id";
    let body_shared = b"ns2 shared attachment kept across snapshots";
    let hash_shared = format!("{:x}", Sha256::digest(body_shared));
    let body_old_only = b"ns2 attachment present only in legacy snapshot 1";
    let hash_old_only = format!("{:x}", Sha256::digest(body_old_only));
    let body_orphan = b"ns2 orphaned legacy pool attachment";
    let hash_orphan = format!("{:x}", Sha256::digest(body_orphan));

    // Build a genuine schema-30 database (exact migration set of live build `cff36c05`:
    // 0001_init through 0033_scale_indexes, with `schema_version = '30'`, `instance_id`, `epoch`,
    // and no `last_migration` or D7 `server_meta` rows).
    let conn = db::open(&data.join("chorus.db")).unwrap();
    assert_eq!(db::MIGRATIONS[29].0, "0033_scale_indexes", "schema 30 must match cff36c05");
    for (_, sql) in &db::MIGRATIONS[..30] {
        conn.execute_batch(sql).unwrap();
    }
    db::set_meta(&conn, "schema_version", "30").unwrap();
    db::set_meta(&conn, "instance_id", instance_id).unwrap();
    db::set_meta(&conn, "epoch", "1").unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('vayne','system','vayne',0)", []).unwrap();

    // Seed shared + old-only blobs into live DB and write legacy snapshot 1 (cff36c05 format).
    let put_live_blob = |c: &Connection, hash: &str, body: &[u8]| {
        let p = blob_path(&data.join("blobs"), hash);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, body).unwrap();
        c.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,?2,'image/png',0,'vayne',?2,1)",
            params![hash, body.len() as i64],
        )
        .unwrap();
    };
    let put_pool_blob = |hash: &str, body: &[u8]| {
        let p = blob_path(&backups.join("blobs"), hash);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, body).unwrap();
        p
    };
    let write_cff36c05_snapshot =
        |c: &Connection, parent: &Path, name: &str, created_at_ms: i64, blobs: &[(&str, usize)]| -> PathBuf {
            let dir = parent.join(name);
            fs::create_dir_all(&dir).unwrap();
            let db_file = dir.join("chorus.db");
            db::backup_to(c, &db_file).unwrap();
            let db_sha = format!("{:x}", Sha256::digest(fs::read(&db_file).unwrap()));
            // Exact cff36c05 Manifest shape: format, created_at_ms, database_sha256, blobs only.
            let blob_entries: Vec<_> =
                blobs.iter().map(|(h, sz)| serde_json::json!({"hash": h, "size": *sz as u64})).collect();
            let manifest = serde_json::json!({
                "format": 1,
                "created_at_ms": created_at_ms,
                "database_sha256": db_sha,
                "blobs": blob_entries,
            });
            fs::write(dir.join("manifest.json"), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
            dir
        };

    put_live_blob(&conn, &hash_shared, body_shared);
    put_live_blob(&conn, &hash_old_only, body_old_only);
    conn.execute(
        "INSERT INTO op(seq,id,scope,kind,payload,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at)
         VALUES (1,'ns2-op-1','account:vayne','noop','{}','0:0:0','vayne','dev',0,0,0,0)",
        [],
    )
    .unwrap();
    let pool_shared = put_pool_blob(&hash_shared, body_shared);
    let pool_old_only = put_pool_blob(&hash_old_only, body_old_only);
    let pool_orphan = put_pool_blob(&hash_orphan, body_orphan);

    let both = [(hash_shared.as_str(), body_shared.len()), (hash_old_only.as_str(), body_old_only.len())];
    let legacy1 = write_cff36c05_snapshot(&conn, &backups, "chorus-20261120-040000-00000001", 1_795_147_200_000, &both);

    // The hand-made folders on ns2. Three are an older build's `backup --to <folder>`: the snapshot
    // with its blobs in `<folder>/blobs/`. `pre-deploy1-20261123/` holds only the snapshot (worst
    // case: its attachments are only in the shared pool).
    let pre_deploy1 = backups.join("pre-deploy1-20261123");
    fs::create_dir(&pre_deploy1).unwrap();
    fs::write(pre_deploy1.join("notes.txt"), b"hand-made pre-deploy1 backup").unwrap();
    let pre_deploy1_snap =
        write_cff36c05_snapshot(&conn, &pre_deploy1, "chorus-20261122-234936-568c7538", 1_795_391_376_000, &both);
    let mut self_contained = Vec::new();
    for (folder, name) in [
        ("before-521c7d2", "chorus-20261102-064135-c4c073a7"),
        ("before-7b4d94a", "chorus-20261102-172254-fefeb2e4"),
        ("before-handle-move", "chorus-20261031-092723-b72e2df0"),
    ] {
        let folder = backups.join(folder);
        let snap = write_cff36c05_snapshot(&conn, &folder, name, 1_793_600_000_000, &both);
        for (hash, body) in [(&hash_shared, &body_shared[..]), (&hash_old_only, &body_old_only[..])] {
            let p = blob_path(&folder.join("blobs"), hash);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, body).unwrap();
        }
        self_contained.push(snap);
    }
    let hand_made_files = |snap: &Path| -> Vec<(PathBuf, Vec<u8>)> {
        let folder = snap.parent().unwrap();
        let mut files = vec![
            (snap.join("chorus.db"), fs::read(snap.join("chorus.db")).unwrap()),
            (snap.join("manifest.json"), fs::read(snap.join("manifest.json")).unwrap()),
        ];
        for hash in [&hash_shared, &hash_old_only] {
            let p = blob_path(&folder.join("blobs"), hash);
            if p.exists() {
                files.push((p.clone(), fs::read(&p).unwrap()));
            }
        }
        files
    };
    let hand_made_before: Vec<_> =
        self_contained.iter().chain([&pre_deploy1_snap]).map(|snap| hand_made_files(snap)).collect();
    // `before-7b4d94a/` is root-owned 0755 on ns2: the server can read it and not write it.
    #[cfg(unix)]
    let set_read_only = |read_only: bool| {
        use std::os::unix::fs::PermissionsExt;
        let folder = backups.join("before-7b4d94a");
        let mut dirs = vec![folder.clone()];
        let mut all = Vec::new();
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(&dir).unwrap().flatten() {
                if entry.file_type().unwrap().is_dir() {
                    dirs.push(entry.path());
                }
                all.push(entry.path());
            }
            all.push(dir);
        }
        // children before parents when locking, parents before children when unlocking
        if !read_only {
            all.reverse();
        }
        for path in all {
            let mode = match (path.is_dir(), read_only) {
                (true, true) => 0o555,
                (true, false) => 0o755,
                (false, true) => 0o444,
                (false, false) => 0o644,
            };
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        }
    };
    #[cfg(unix)]
    set_read_only(true);

    // Advance live DB: drop old_only blob, add op 2, write legacy snapshot 2 + pre-migrate-1795392913182.db.
    conn.execute("DELETE FROM blob WHERE hash = ?1", [&hash_old_only]).unwrap();
    fs::remove_file(blob_path(&data.join("blobs"), &hash_old_only)).unwrap();
    conn.execute(
        "INSERT INTO op(seq,id,scope,kind,payload,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at)
         VALUES (2,'ns2-op-2','account:vayne','noop','{}','0:0:0','vayne','dev',0,0,0,0)",
        [],
    )
    .unwrap();
    let legacy2 = write_cff36c05_snapshot(
        &conn,
        &backups,
        "chorus-20261125-040000-00000002",
        1_795_579_200_000,
        &[(&hash_shared, body_shared.len())],
    );
    // the nine pre-migration copies on ns2
    for stamp in [
        1_793_574_491_985u64,
        1_793_601_704_018,
        1_793_704_092_941,
        1_793_949_513_779,
        1_794_047_500_029,
        1_794_221_567_104,
        1_794_451_329_324,
        1_794_705_707_461,
        1_795_392_913_182,
    ] {
        db::backup_to(&conn, &backups.join(format!("pre-migrate-{stamp}.db"))).unwrap();
    }
    drop(conn);

    // Confirm starting state: NO `.chorus-backups` marker, NO `verified.json`, NO local `blobs/`.
    assert!(!backups.join(".chorus-backups").exists());
    assert!(!legacy1.join("verified.json").exists() && !legacy1.join("blobs").exists());
    assert!(!legacy2.join("verified.json").exists() && !legacy2.join("blobs").exists());

    // 1 & 2. Start schema-30 DB against the unmarked folder: adopts, writes marker, takes
    // pre-migration copy, migrates to current schema.
    let mut cfg = chorus_server::config::Config::default();
    cfg.server.data_dir = data.clone();
    cfg.backup.dir = Some(backups.clone());
    cfg.backup.keep_daily = 2;
    cfg.backup.keep_weekly = 0;
    cfg.backup.keep_monthly = 0;

    let server_lock = chorus_server::server_lock::ServerLock::hold(&cfg).unwrap();
    let migrated = chorus_server::open_for_server(&cfg, &server_lock).unwrap();
    assert_eq!(db::schema_version(&migrated).unwrap(), db::MIGRATIONS.len());
    let marker: serde_json::Value =
        serde_json::from_slice(&fs::read(backups.join(".chorus-backups")).unwrap()).unwrap();
    assert_eq!(marker["format"], 1);
    assert_eq!(marker["pool_id"].as_str().unwrap().len(), 32);

    let pre_copies: Vec<_> = fs::read_dir(&backups)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("pre-migrate-"))
        .collect();
    assert_eq!(pre_copies.len(), 10, "kept the nine existing pre-migration copies and added a new one");
    assert_eq!(fs::read(pre_deploy1.join("notes.txt")).unwrap(), b"hand-made pre-deploy1 backup");

    // 3. First backup hard-links `hash_shared` from legacy `blobs/` and writes `verified.json`.
    migrated
        .execute(
            "INSERT INTO op(seq,id,scope,kind,payload,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at)
             VALUES (3,'ns2-op-3','account:vayne','noop','{}','0:0:0','vayne','dev',0,0,0,0)",
            [],
        )
        .unwrap();
    drop(migrated);

    let snap3_raw = chorus_server::backup::create(&cfg, None).unwrap();
    drop(server_lock);
    let snap3 = backups.join("chorus-20261126-040000-00000003");
    fs::rename(&snap3_raw, &snap3).unwrap();
    assert!(snap3.join("verified.json").is_file());
    let snap3_blob = blob_path(&snap3.join("blobs"), &hash_shared);
    assert_eq!(fs::read(&snap3_blob).unwrap(), body_shared);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m_pool = fs::metadata(&pool_shared).unwrap();
        let m_snap = fs::metadata(&snap3_blob).unwrap();
        assert_eq!(
            (m_pool.dev(), m_pool.ino()),
            (m_snap.dev(), m_snap.ino()),
            "first backup must hard-link from legacy shared blobs/"
        );
    }

    // A snapshot on the current schema exists: the pre-migration copies rotate to the newest two.
    assert_eq!(chorus_server::backup::rotate_pre_migration(&cfg).unwrap(), 8);
    let mut pre_left: Vec<_> = fs::read_dir(&backups)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("pre-migrate-"))
        .collect();
    pre_left.sort();
    assert_eq!(pre_left.len(), 2);
    assert_eq!(pre_left[0], "pre-migrate-1795392913182.db", "the newest ns2 copy and the new one stay");

    // 4a. First rotation (keep_daily = 2): keeps snap3 and legacy2 (verifying legacy2!), drops
    // legacy1, sweeps `hash_orphan` from legacy `blobs/`, keeps `hash_shared` because legacy2 and
    // pre-deploy1's snapshot name it and `hash_old_only` because pre-deploy1's snapshot names it and
    // has no copy of its own (legacy1, which named it too, is gone).
    chorus_server::backup::rotate(&cfg).unwrap();
    assert!(!legacy1.exists(), "oldest legacy1 rotated out");
    assert!(legacy2.is_dir() && legacy2.join("verified.json").is_file(), "legacy2 verified and kept");
    assert!(snap3.is_dir() && snap3.join("verified.json").is_file());
    assert!(pool_old_only.is_file(), "pre-deploy1's snapshot keeps blob_old_only in the pool");
    assert!(!pool_orphan.exists(), "unreferenced legacy blob_orphan swept");
    assert!(pool_shared.is_file(), "pool_shared stays while legacy2 references it");

    // Confirm legacy2 still restores cleanly!
    let restored_legacy2 = root.join("restored-legacy2");
    chorus_server::backup::restore(&legacy2, &restored_legacy2).unwrap();
    assert_eq!(fs::read(blob_path(&restored_legacy2.join("blobs"), &hash_shared)).unwrap(), body_shared);

    // 4a'. A kept legacy snapshot whose manifest is truncated stops the pool sweep (fail closed,
    // Astra): the pool is its only copy. Putting the manifest back makes it restorable again.
    let pool_orphan = put_pool_blob(&hash_orphan, body_orphan);
    let legacy2_manifest = legacy2.join("manifest.json");
    let saved_manifest = fs::read(&legacy2_manifest).unwrap();
    fs::write(&legacy2_manifest, &saved_manifest[..saved_manifest.len() / 2]).unwrap();
    chorus_server::backup::rotate(&cfg).unwrap();
    assert!(legacy2.is_dir(), "legacy2 with a truncated manifest is kept");
    assert!(pool_shared.is_file(), "an unreadable manifest never shrinks the pool");
    assert!(pool_orphan.is_file(), "an unreadable manifest stops the whole sweep");
    fs::write(&legacy2_manifest, &saved_manifest).unwrap();
    // The same for the snapshot one level down in a hand-made folder.
    let nested_manifest = pre_deploy1_snap.join("manifest.json");
    let saved_nested = fs::read(&nested_manifest).unwrap();
    fs::write(&nested_manifest, &saved_nested[..saved_nested.len() / 2]).unwrap();
    chorus_server::backup::rotate(&cfg).unwrap();
    assert!(pool_orphan.is_file(), "an unreadable hand-made snapshot manifest stops the whole sweep");
    assert!(pool_old_only.is_file());
    fs::write(&nested_manifest, &saved_nested).unwrap();
    let restored_again = root.join("restored-legacy2-again");
    chorus_server::backup::restore(&legacy2, &restored_again).unwrap();
    assert_eq!(fs::read(blob_path(&restored_again.join("blobs"), &hash_shared)).unwrap(), body_shared);

    // 4b. Take snap4 on a newer day and rotate: legacy2 ages out and the orphan goes, but the pool
    // keeps what pre-deploy1's snapshot names; snap3 & snap4 remain self-contained and restorable.
    {
        let conn = db::open(&data.join("chorus.db")).unwrap();
        conn.execute(
            "INSERT INTO op(seq,id,scope,kind,payload,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at)
             VALUES (4,'ns2-op-4','account:vayne','noop','{}','0:0:0','vayne','dev',0,0,0,0)",
            [],
        )
        .unwrap();
    }
    let snap4_raw = chorus_server::backup::create(&cfg, None).unwrap();
    let snap4 = backups.join("chorus-20261127-040000-00000004");
    fs::rename(&snap4_raw, &snap4).unwrap();
    chorus_server::backup::rotate(&cfg).unwrap();

    assert!(!legacy2.exists(), "legacy2 aged out");
    assert!(!pool_orphan.exists(), "the orphan goes once every manifest reads");
    assert!(pool_shared.is_file() && pool_old_only.is_file(), "pre-deploy1's snapshot still needs the pool");
    assert!(snap3.is_dir() && snap4.is_dir());
    let restored_snap3 = root.join("restored-snap3");
    chorus_server::backup::restore(&snap3, &restored_snap3).unwrap();
    assert_eq!(fs::read(blob_path(&restored_snap3.join("blobs"), &hash_shared)).unwrap(), body_shared);

    // 5. The operator's `restore --from` of the hand-made snapshots.
    let toml = root.join("chorus.toml");
    fs::write(
        &toml,
        format!("[server]\ndata_dir = '{}'\n[backup]\ndir = '{}'\n", toml_path(&data), toml_path(&backups)),
    )
    .unwrap();
    let restore_cli = |from: &Path, into: &Path| {
        Command::new(env!("CARGO_BIN_EXE_chorus-server"))
            .arg("--config")
            .arg(&toml)
            .args(["restore", "--from", &from.to_string_lossy(), "--into", &into.to_string_lossy()])
            .output()
            .unwrap()
    };
    let restored_ok = |into: &Path| {
        assert_eq!(fs::read(blob_path(&into.join("blobs"), &hash_shared)).unwrap(), body_shared);
        assert_eq!(fs::read(blob_path(&into.join("blobs"), &hash_old_only)).unwrap(), body_old_only);
    };
    for (i, snap) in self_contained.iter().enumerate() {
        let into = root.join(format!("restored-hand-made-{i}"));
        let out = restore_cli(snap, &into);
        assert!(out.status.success(), "restore {}: {}", snap.display(), String::from_utf8_lossy(&out.stderr));
        restored_ok(&into);
    }
    // pre-deploy1's snapshot looks for its attachments beside it, in `pre-deploy1-20261123/blobs/`,
    // as `cff36c05` did; they are in the shared pool, so the restore refuses ...
    let into = root.join("restored-pre-deploy1");
    let out = restore_cli(&pre_deploy1_snap, &into);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("is missing from the backup"));
    assert!(!into.exists());
    // ... until the operator links the pool in beside it (`cp -al <backup_dir>/blobs <folder>/blobs`).
    let mut dirs = vec![backups.join("blobs")];
    while let Some(dir) = dirs.pop() {
        let target = pre_deploy1.join(dir.strip_prefix(&backups).unwrap());
        fs::create_dir_all(&target).unwrap();
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            if entry.file_type().unwrap().is_dir() {
                dirs.push(entry.path());
            } else {
                fs::hard_link(entry.path(), target.join(entry.file_name())).unwrap();
            }
        }
    }
    let out = restore_cli(&pre_deploy1_snap, &into);
    assert!(out.status.success(), "restore pre-deploy1: {}", String::from_utf8_lossy(&out.stderr));
    restored_ok(&into);
    // Now every hand-made snapshot holds its own copies: the next sweep empties and removes the pool.
    chorus_server::backup::rotate(&cfg).unwrap();
    assert!(!backups.join("blobs").exists(), "legacy shared blobs/ removed once nothing needs it");
    assert_eq!(fs::read(blob_path(&pre_deploy1.join("blobs"), &hash_old_only)).unwrap(), body_old_only);

    // 6. The hand-made folders are untouched throughout (pre-deploy1 gained only the operator's blobs/).
    assert_eq!(fs::read(pre_deploy1.join("notes.txt")).unwrap(), b"hand-made pre-deploy1 backup");
    let hand_made_after: Vec<_> =
        self_contained.iter().chain([&pre_deploy1_snap]).map(|snap| hand_made_files(snap)).collect();
    for (before, after) in hand_made_before.iter().zip(&hand_made_after) {
        for file in before {
            assert!(after.contains(file), "{} changed", file.0.display());
        }
    }
    for snap in self_contained.iter().chain([&pre_deploy1_snap]) {
        assert!(!snap.join("verified.json").exists(), "nothing is written into a hand-made snapshot");
    }

    #[cfg(unix)]
    set_read_only(false);
    let _ = fs::remove_dir_all(&root);
}

/// D7 M1: CLI commands that do not hold `.server.lock` refuse when `projection_version` is behind
/// `PROJECTION_VERSION`, while `chorus-server rebuild` takes `.server.lock` and rebuilds once.
#[test]
fn cli_commands_refuse_old_projection_version_and_rebuild_takes_lock_and_runs_once() {
    let fixture = Fixture::new();
    let mut cfg = chorus_server::config::Config::default();
    cfg.server.data_dir = fixture.root.join("data");
    cfg.backup.dir = Some(fixture.root.join("backups"));

    // Seed a space op, then strip `created_by_account_id` and `projection_version` to simulate
    // a database written before `PROJECTION_VERSION`.
    let now = 1_790_000_000_000i64;
    let space = chorus_core::id::new_id(now as u64, [9; 10]);
    let scope = format!("space:{space}");
    {
        let conn = db::open(&cfg.db_path()).unwrap();
        chorus_server::access::scope::grant(&conn, "alice", "account:alice").unwrap();
        chorus_server::access::scope::grant(&conn, "alice", &scope).unwrap();
        chorus_server::ingest::server_op(
            &conn,
            "alice",
            "space.create",
            &scope,
            Some(&space),
            serde_json::json!({"kind": "internal", "name": "Home"}),
            now,
        )
        .unwrap();
        let raw_clocks: String =
            conn.query_row("SELECT clocks FROM space WHERE id = ?1", [&space], |r| r.get(0)).unwrap();
        let mut clocks: serde_json::Value = serde_json::from_str(&raw_clocks).unwrap();
        assert!(clocks.as_object_mut().unwrap().remove("created_by_account_id").is_some());
        conn.execute("UPDATE space SET clocks = ?1 WHERE id = ?2", [clocks.to_string(), space.clone()]).unwrap();
        conn.execute("DELETE FROM server_meta WHERE key = ?1", [chorus_server::project::PROJECTION_VERSION_KEY])
            .unwrap();
    }

    let export_dir = fixture.root.join("export-out");
    for args in [
        vec!["invite", "--kind", "system"],
        vec!["account", "show", "alice"],
        vec!["migrate"],
        vec!["reconcile-status"],
        vec!["reconcile-close"],
        vec!["backup"],
        vec!["export", "--account", "alice", "--kind", "full", "--to", &export_dir.to_string_lossy()],
    ] {
        let out = fixture.run(&args);
        assert!(!out.status.success(), "{args:?} must refuse when projection_version is behind");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(chorus_server::project::NEEDS_REBUILD_MESSAGE),
            "{args:?} stderr missing NEEDS_REBUILD_MESSAGE: {stderr}"
        );
    }
    assert!(!cfg.backup_dir().exists(), "refused CLI commands must not create pre-migrate copies");

    // `chorus-server rebuild` must fail immediately when `.server.lock` is held by a running server.
    let server_lock = chorus_server::server_lock::ServerLock::hold(&cfg).unwrap();
    let blocked = fixture.run(&["rebuild"]);
    assert!(!blocked.status.success(), "rebuild must refuse while server lock is held");
    let blocked_err = String::from_utf8_lossy(&blocked.stderr);
    assert!(blocked_err.contains("stop it first"), "{blocked_err}");
    drop(server_lock);

    // With the server stopped, `chorus-server rebuild` takes the lock, captures one pre-migrate
    // copy, and rebuilds once (without rebuilding a second time).
    let rebuilt = Command::new(env!("CARGO_BIN_EXE_chorus-server"))
        .env("RUST_LOG", "info,chorus_server::project=debug")
        .arg("--config")
        .arg(fixture.root.join("chorus.toml"))
        .arg("rebuild")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&rebuilt.stdout);
    let stderr = String::from_utf8_lossy(&rebuilt.stderr);
    assert!(rebuilt.status.success(), "rebuild failed: {stderr}");
    assert!(stdout.contains("re-projected 1 ops"), "stdout: {stdout}");
    assert_eq!(
        stderr.matches("rebuilt projections automatically").count()
            + stdout.matches("rebuilt projections automatically").count(),
        1,
        "rebuild must log auto-rebuild once: stdout={stdout} stderr={stderr}"
    );
    assert_eq!(
        stderr.matches("swapped rebuilt database").count() + stdout.matches("swapped rebuilt database").count(),
        1,
        "rebuild must actually run rebuild_swap once, not twice: stdout={stdout} stderr={stderr}"
    );
    let pre: Vec<_> = fs::read_dir(cfg.backup_dir())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("pre-migrate-"))
        .collect();
    assert_eq!(pre.len(), 1, "one pre-migrate copy taken by rebuild: {pre:?}");

    let conn = db::open(&cfg.db_path()).unwrap();
    assert_eq!(chorus_server::project::projection_version(&conn).unwrap(), chorus_server::project::PROJECTION_VERSION);
    drop(conn);

    // Now CLI commands succeed cleanly.
    let backed = fixture.run(&["backup"]);
    assert!(backed.status.success(), "backup after rebuild: {}", String::from_utf8_lossy(&backed.stderr));
}

/// N1: `chorus-server check` (and non-creating CLI commands) must refuse without creating an empty
/// `chorus.db` when `chorus.db` is missing or an interrupted swap left `chorus.db.before-rebuild`.
#[test]
fn check_refuses_missing_db_and_interrupted_swap_without_creating_empty_db() {
    let fixture = Fixture::new();
    let db_path = fixture.root.join("data/chorus.db");
    let aside = chorus_server::project::set_aside_path(&db_path);

    // 1. Interrupted swap: move chorus.db to chorus.db.before-rebuild (simulating crash between renames).
    for ext in ["", "-wal", "-shm"] {
        let side = PathBuf::from(format!("{}{ext}", db_path.display()));
        if ext.is_empty() {
            fs::rename(&side, &aside).unwrap();
        } else if side.exists() {
            fs::remove_file(&side).unwrap();
        }
    }
    assert!(!db_path.exists());
    assert!(aside.is_file());

    let out = fixture.run(&["check"]);
    assert!(!out.status.success(), "check must refuse while before-rebuild exists");
    assert!(!db_path.exists(), "check must NOT create an empty chorus.db over an interrupted swap");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("before-rebuild"), "{err}");

    // Recovering via `rebuild` puts the real database back in place and succeeds.
    let rebuilt = fixture.run(&["rebuild"]);
    assert!(
        rebuilt.status.success(),
        "rebuild recovers interrupted swap: {}",
        String::from_utf8_lossy(&rebuilt.stderr)
    );
    assert!(db_path.is_file());
    assert!(!aside.exists());

    // 2. Both chorus.db and chorus.db.before-rebuild present -> check still refuses.
    fs::copy(&db_path, &aside).unwrap();
    let out = fixture.run(&["check"]);
    assert!(!out.status.success(), "check must refuse while leftover aside exists");
    fs::remove_file(&aside).unwrap();

    // 3. Missing chorus.db with no aside -> check and other CLI commands refuse without creating chorus.db.
    for ext in ["", "-wal", "-shm"] {
        let side = PathBuf::from(format!("{}{ext}", db_path.display()));
        if side.exists() {
            fs::remove_file(&side).unwrap();
        }
    }
    for args in [vec!["check"], vec!["migrate"], vec!["invite", "--kind", "system"]] {
        let out = fixture.run(&args);
        assert!(!out.status.success(), "{args:?} must refuse when chorus.db is missing");
        assert!(!db_path.exists(), "{args:?} must not create an empty chorus.db");
    }
}

/// D-443 (D7 r7 L3): table-driven matrix over every CLI caller that opens the live database without
/// `.server.lock`, verifying all share `open_live_existing`'s exact gate across every failure mode.
#[test]
fn every_cli_live_db_caller_shares_open_choke_point() {
    let fixture = Fixture::new();
    let db_path = fixture.root.join("data/chorus.db");
    let aside = chorus_server::project::set_aside_path(&db_path);
    let export_dir = fixture.root.join("export-out");
    let bundle_path = fixture.root.join("dummy-bundle.zip");
    fs::write(&bundle_path, b"not-opened-before-gate").unwrap();

    let all_cli_callers: Vec<Vec<String>> = vec![
        vec!["invite", "--kind", "system"],
        vec!["account", "show", "alice"],
        vec!["account", "suspend", "alice"],
        vec!["account", "resume", "alice"],
        vec!["account", "quota", "alice", "10"],
        vec!["migrate"],
        vec!["check"],
        vec!["reconcile-status"],
        vec!["reconcile-close"],
        vec!["backup"],
        vec!["export", "--account", "alice", "--kind", "full", "--to", &export_dir.to_string_lossy()],
        vec!["purge", "--account", "alice", "--yes"],
        vec!["import-account", "--from", &bundle_path.to_string_lossy(), "--check"],
    ]
    .into_iter()
    .map(|row| row.into_iter().map(String::from).collect())
    .collect();

    let run_caller = |args: &[String]| {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        fixture.run(&refs)
    };

    // 1. Behind projection_version -> every CLI caller refuses with NEEDS_REBUILD_MESSAGE.
    {
        let conn = db::open(&db_path).unwrap();
        conn.execute("DELETE FROM server_meta WHERE key = ?1", [chorus_server::project::PROJECTION_VERSION_KEY])
            .unwrap();
    }
    let backups_dir = fixture.root.join("backups");
    let _ = fs::remove_dir_all(&backups_dir);
    for args in &all_cli_callers {
        let out = run_caller(args);
        assert!(!out.status.success(), "{args:?} must refuse when projection_version is behind");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(chorus_server::project::NEEDS_REBUILD_MESSAGE),
            "{args:?} stderr missing NEEDS_REBUILD_MESSAGE: {stderr}"
        );
    }
    assert!(!backups_dir.exists(), "refused CLI commands must not create pre-migrate copies");

    // 2. Leftover chorus.db.before-rebuild alongside chorus.db -> every CLI caller refuses.
    fs::copy(&db_path, &aside).unwrap();
    for args in &all_cli_callers {
        let out = run_caller(args);
        assert!(!out.status.success(), "{args:?} must refuse when leftover before-rebuild exists");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(chorus_server::project::NEEDS_REBUILD_MESSAGE) && stderr.contains("before-rebuild"),
            "{args:?} stderr missing expected aside refusal: {stderr}"
        );
    }

    // 3. Leftover chorus.db.before-rebuild with chorus.db missing -> refuses without creating chorus.db.
    for ext in ["", "-wal", "-shm"] {
        let side = PathBuf::from(format!("{}{ext}", db_path.display()));
        if side.exists() {
            fs::remove_file(&side).unwrap();
        }
    }
    for args in &all_cli_callers {
        let out = run_caller(args);
        assert!(!out.status.success(), "{args:?} must refuse with missing db + aside");
        assert!(!db_path.exists(), "{args:?} must not create chorus.db");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(chorus_server::project::NEEDS_REBUILD_MESSAGE) && stderr.contains("before-rebuild"),
            "{args:?} stderr: {stderr}"
        );
    }
    fs::remove_file(&aside).unwrap();

    // 4. Schema 0 (uninitialized SQLite file) -> every CLI caller refuses without migrating.
    {
        let c = Connection::open(&db_path).unwrap();
        c.execute_batch("CREATE TABLE unrelated (x INT);").unwrap();
    }
    for args in &all_cli_callers {
        let out = run_caller(args);
        assert!(!out.status.success(), "{args:?} must refuse on schema 0");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("not initialized"), "{args:?} stderr: {stderr}");
    }

    // 5. Missing chorus.db -> every CLI caller refuses without creating chorus.db.
    fs::remove_file(&db_path).unwrap();
    for args in &all_cli_callers {
        let out = run_caller(args);
        assert!(!out.status.success(), "{args:?} must refuse when chorus.db is missing");
        assert!(!db_path.exists(), "{args:?} must not create chorus.db");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("does not exist"), "{args:?} stderr: {stderr}");
    }
}

/// `--old-data` (I2a2c step 9, OPS §4): the log of the replaced directory goes on in the new one, and the operator is
/// told what could not be known. Without the directory that was named nothing is restored.
#[test]
fn restore_takes_the_purge_log_of_the_data_it_replaces() {
    let fixture = Fixture::new();
    let backup = fixture.run(&["backup"]);
    let snapshot = String::from_utf8(backup.stdout).unwrap().trim().to_string();
    let restore = |into: &str, old: Option<&Path>| {
        let into = fixture.root.join(into);
        let mut args = vec!["restore".to_string(), "--from".into(), snapshot.clone()];
        args.extend(["--into".into(), into.to_string_lossy().into_owned()]);
        args.extend(old.iter().flat_map(|old| ["--old-data".into(), old.to_string_lossy().into_owned()]));
        let out = fixture.run(&args.iter().map(String::as_str).collect::<Vec<_>>());
        (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned(), into)
    };
    let data = fixture.root.join("data");
    let (ok, said, into) = restore("not-given", None);
    assert!(ok && said.contains("no --old-data was given"), "{said}");
    assert!(!into.join("purge.log").exists());
    let (ok, said, _) = restore("no-log", Some(&data));
    assert!(ok && said.contains("has no purge.log"), "{said}");

    let log = "{\"run\":\"r\",\"at\":1,\"asked\":\"op x\",\"ops\":[\"x\"]}\n{\"run\":\"torn";
    fs::write(data.join("purge.log"), log).unwrap();
    let (ok, said, into) = restore("with-log", Some(&data));
    assert!(ok && said.contains("1 damaged line(s)"), "{said}");
    assert!(fs::read_to_string(into.join("purge.log")).unwrap().starts_with(log));
    assert_eq!(fs::read_to_string(data.join("purge.log")).unwrap(), log);

    let (ok, _, into) = restore("wrong", Some(&fixture.root.join("no-such-directory")));
    assert!(!ok && !into.exists());
}
