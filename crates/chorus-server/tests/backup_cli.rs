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
            chorus_server::open_and_migrate(&cfg).unwrap()
        } else {
            let conn = db::open(&data.join("chorus.db")).unwrap();
            for (_, sql) in &db::MIGRATIONS[..version] {
                conn.execute_batch(sql).unwrap();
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

#[test]
fn serve_backup_and_purge_refuse_to_switch_away_from_owed_pool_copies() {
    let fixture = Fixture::new();
    let original = fixture.root.join("backups");
    let alternate = fixture.root.join("alternate");
    let empty = fixture.root.join("empty");
    fs::create_dir(&empty).unwrap();
    for args in [&["backup"][..], &["backup", "--to", &toml_path(&alternate)]] {
        let out = fixture.run(args);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    let conn = db::open(&fixture.root.join("data/chorus.db")).unwrap();
    db::set_meta(&conn, &format!("purge_pool_owed:{}", fixture.hash), "0").unwrap();
    let original_blob = blob_path(&original.join("blobs"), &fixture.hash);
    let old_bytes = fs::read(&original_blob).unwrap();
    let alternate_sibling = blob_path(&alternate.join("blobs"), &fixture.hash).with_extension("part-fixture");
    fs::write(&alternate_sibling, b"alternate pool's bytes").unwrap();
    // An unfixed server must return too, so the regression fails without hanging in serve.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    for destination in [&alternate, &empty] {
        fs::write(
            fixture.root.join("chorus.toml"),
            format!(
                "[server]\ndata_dir = '{}'\nlisten = '{}'\n[backup]\ndir = '{}'\n",
                toml_path(&fixture.root.join("data")),
                listener.local_addr().unwrap(),
                toml_path(destination)
            ),
        )
        .unwrap();
        for args in [
            &["serve"][..],
            &["backup"],
            &["backup", "--to", &toml_path(&original)],
            &["purge", "--op", "fixture-op", "--yes"],
        ] {
            let out = fixture.run(args);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{args:?} accepted a pool switch");
            assert!(
                stderr.contains(&*original.to_string_lossy()) && stderr.contains("purge work"),
                "{args:?}: {stderr}"
            );
            assert!(stderr.contains("point backup.dir back") && stderr.contains("then switch"), "{args:?}: {stderr}");
            assert_eq!(chorus_server::purge::pool_owed(&conn).unwrap().as_slice(), std::slice::from_ref(&fixture.hash));
            assert_eq!(fs::read(&original_blob).unwrap(), old_bytes);
            assert_eq!(fs::read(&alternate_sibling).unwrap(), b"alternate pool's bytes");
            assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
        }
    }
}

#[test]
fn backup_and_restore_commands_verify_blobs_and_refuse_overwrite() {
    let fixture = Fixture::new();
    let backup = fixture.run(&["backup"]);
    assert!(backup.status.success(), "{}", String::from_utf8_lossy(&backup.stderr));
    let snapshot = PathBuf::from(String::from_utf8(backup.stdout).unwrap().trim());
    assert!(snapshot.join("manifest.json").is_file());
    assert!(snapshot.join("chorus.db").is_file());
    let saved_blob = blob_path(&fixture.root.join("backups/blobs"), &fixture.hash);
    assert_eq!(fs::read(&saved_blob).unwrap(), b"immutable backup blob");

    let destination = fixture.root.join("restored");
    let restore =
        fixture.run(&["restore", "--from", &snapshot.to_string_lossy(), "--into", &destination.to_string_lossy()]);
    assert!(restore.status.success(), "{}", String::from_utf8_lossy(&restore.stderr));
    let restored = Connection::open(destination.join("chorus.db")).unwrap();
    assert_eq!(db::meta(&restored, "epoch").unwrap().as_deref(), Some("4"));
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
    assert!(String::from_utf8_lossy(&corrupt.stderr).contains("backup blob mismatch"));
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
        .filter(|name| name.starts_with("chorus-") || name.starts_with(".unfinished-"))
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
        chorus_server::ingest::grant(&conn, sys, &acct).unwrap();
        chorus_server::ingest::grant(&conn, sys, &home).unwrap();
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
}

/// A snapshot taken by an older build (here: before migration 0004) restores with this one: the
/// restored copy is migrated before it's verified. The snapshot itself stays as it was.
///
/// The `backup` command refuses a database this build has not migrated (round 4 finding 2), so the
/// snapshot is published through the writer the server's own nightly step uses - an older build's
/// copy is exactly what an upgrade meets.
#[test]
fn restore_migrates_a_snapshot_from_an_older_schema() {
    // Build the actual old schema. Lowering a current database's version would retain later
    // tables and would not exercise a real upgrade (new additive migrations expose this).
    let fixture = Fixture::at_schema(3);
    let mut cfg = chorus_server::config::Config::default();
    cfg.server.data_dir = fixture.root.join("data");
    cfg.backup.dir = Some(fixture.root.join("backups"));
    fs::create_dir_all(cfg.backup_dir()).unwrap();
    fs::write(cfg.backup_dir().join(".chorus-backups"), b"Chorus backups\n").unwrap();
    let snapshot = chorus_server::backup::create(&cfg, None).unwrap();
    let into = fixture.root.join("restored");
    let restored = fixture.run(&["restore", "--from", &snapshot.to_string_lossy(), "--into", &into.to_string_lossy()]);
    assert!(restored.status.success(), "{}", String::from_utf8_lossy(&restored.stderr));
    let conn = Connection::open(into.join("chorus.db")).unwrap();
    assert_eq!(db::schema_version(&conn).unwrap(), db::MIGRATIONS.len());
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

/// A snapshot that verifies but fails while it is applied reports a fixed category: neither text
/// the snapshot's schema supplies nor the destination path reaches stderr (Astra R8-12).
#[test]
fn a_restore_that_fails_while_applying_reports_no_schema_text_or_destination() {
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

    let path_marker = "synthetic-destination-marker";
    let destination = fixture.root.join(format!("restored-{path_marker}"));
    let restore =
        fixture.run(&["restore", "--from", &snapshot.to_string_lossy(), "--into", &destination.to_string_lossy()]);
    assert!(!restore.status.success());
    let stderr = String::from_utf8_lossy(&restore.stderr);
    assert!(!stderr.contains(marker), "schema text reached stderr: {stderr}");
    assert!(!stderr.contains(path_marker), "the destination reached stderr: {stderr}");
    assert!(!destination.exists(), "a failed restore publishes nothing");
}

/// A snapshot that carries schema text of its own must fail the restore and print nothing the
/// snapshot supplied (Astra R8-12).
///
/// `CREATE TABLE … COLLATE <unknown>` is refused at DDL time, so the shape planted here is the one
/// an interrupted or hostile snapshot can leave: a schema row with no b-tree. That row is refused
/// in `stage`, by `db::open` or `integrity_check`, before the rebuild's own copy runs — so this
/// test proves the end-to-end promise (no snapshot text on stderr, nothing published) for whichever
/// check catches it first, not `verify_rebuild`'s redaction on its own. The rebuild copy's fixed
/// categories are pinned by `backup::tests::a_failed_rebuild_copy_reports_one_fixed_category`; a
/// shape whose text SQLite would quote cannot get past the earlier open and integrity checks, so
/// this test cannot be made to reach the rebuild copy.
#[test]
fn a_restore_of_a_snapshot_with_a_broken_schema_row_reports_no_schema_text() {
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
    assert!(!restore.status.success(), "a snapshot whose rebuild copy fails must not restore");
    let stderr = String::from_utf8_lossy(&restore.stderr);
    assert!(!stderr.contains(marker), "schema text reached stderr: {stderr}");
    assert!(!destination.exists(), "a failed restore publishes nothing");
}

/// Astra R2-14: the backup before a migration logs a fixed event, never the configured backup
/// directory (a secret mistakenly put in that path must not reach the service log), and it still
/// writes the copy there.
#[test]
fn the_backup_before_a_migration_logs_no_configured_path() {
    let fixture = Fixture::at_schema(3);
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
    assert!(!stdout.contains(marker) && !stderr.contains(marker), "the path reached the log: {stdout}{stderr}");
    let copies: Vec<_> = fs::read_dir(&backups)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("pre-migrate-"))
        .collect();
    assert_eq!(copies.len(), 1, "the copy was made");
}

/// Astra R2-14: a manual backup whose database copy fails (here: a schema naming a collation this
/// SQLite does not have, which `VACUUM INTO` must create) reports one fixed category, never the
/// schema's text.
#[test]
fn a_backup_whose_copy_fails_reports_no_schema_text() {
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
    assert!(!stderr.contains(marker), "schema text reached stderr: {stderr}");
    assert!(stderr.contains("the database copy failed"), "{stderr}");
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

    // Ordinarily initialize both installations via `migrate` (`open_and_migrate` sets `instance_id`).
    for (toml, label) in [(&toml_a, "A"), (&toml_b, "B")] {
        let out = run(toml, &["migrate"]);
        assert!(out.status.success(), "migrate {label}: {}", String::from_utf8_lossy(&out.stderr));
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
