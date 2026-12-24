use rusqlite::params;

use super::*;

#[test]
fn rebuild_rejects_new_journal_damage() {
    let tree = test_tree("journal");
    let source = tree.0.join("source.db");
    let copy = tree.0.join("copy.db");
    for path in [&source, &copy] {
        db::migrate(&mut db::open(path).unwrap()).unwrap();
    }
    crate::identity_release::seed_damaged_revision(&db::open(&copy).unwrap());
    assert!(compare_rebuild(&copy, &source).unwrap_err().to_string().contains("identity release"));
    crate::identity_release::seed_damaged_revision(&db::open(&source).unwrap());
    compare_rebuild(&copy, &source).unwrap();
}

fn test_tree(name: &str) -> private_fs::Tree {
    let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let root = private_fs::Tree(target.join(format!("backup-{name}-{:016x}", rand::random::<u64>())));
    fs::create_dir_all(&root.0).unwrap();
    root
}

fn init_server(root: &Path) -> (Config, Connection) {
    let mut cfg = Config::default();
    cfg.server.data_dir = root.join("data");
    cfg.backup.dir = Some(root.join("backups"));
    fs::create_dir_all(&cfg.server.data_dir).unwrap();
    let lock = crate::server_lock::ServerLock::hold(&cfg).unwrap();
    let conn = crate::open_for_server(&cfg, &lock).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('alice','person','alice',0)", []).unwrap();
    (cfg, conn)
}

fn add_blob(cfg: &Config, conn: &Connection, body: &[u8]) -> String {
    let hash = format!("{:x}", Sha256::digest(body));
    let path = crate::blobs::sharded(&cfg.blob_dir(), &hash);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, body).unwrap();
    conn.execute(
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
         VALUES (?1,?2,'application/octet-stream',0,'alice',?2,1)",
        params![hash, body.len() as i64],
    )
    .unwrap();
    hash
}

fn add_op(conn: &Connection, seq: i64, id: &str) {
    conn.execute(
        "INSERT INTO op(seq,id,scope,kind,payload,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at)
         VALUES (?1,?2,'account:alice','noop','{}','0:0:0','alice','alice',0,0,0,0)",
        params![seq, id],
    )
    .unwrap();
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir_recursive(&from, &to);
        } else {
            fs::copy(&from, &to).unwrap();
        }
    }
}

/// SubQ Low (r3): once today's backup exists, the nightly loop's later checks that day read no
/// manifests; a restart (a fresh `done`) looks again.
#[tokio::test]
async fn the_nightly_loop_remembers_that_today_is_done() {
    let root = test_tree("nightly-done");
    let (mut cfg, conn) = init_server(&root.0);
    drop(conn);
    cfg.backup.time = "00:00".into();
    let mut done = None;
    let first = nightly_step(&cfg, &mut done).await.expect("due: a backup is taken");
    let today = done.clone().expect("today is remembered");
    assert!(first.file_name().unwrap().to_string_lossy().starts_with(&format!("chorus-{today}")));
    fs::remove_dir_all(&first).unwrap();
    assert!(nightly_step(&cfg, &mut done).await.is_none(), "a remembered day takes no second backup");
    assert!(nightly_step(&cfg, &mut None).await.is_some(), "a restart looks again");
}

/// A push that holds the writer for longer than the backup waits for its reservation (a remap that moves
/// thousands of switches, D-548) costs that minute's backup and nothing else: nothing half made is
/// published or left behind, the push commits whole, today is not taken for done, and the next minute's
/// step takes a backup with everything in it.
#[tokio::test]
async fn a_backup_that_meets_a_long_push_is_taken_the_minute_after() {
    let root = test_tree("nightly-long-push");
    let (mut cfg, conn) = init_server(&root.0);
    const STARS: &str = "0192f8c2-0000-7000-8000-0000000000f1";
    let scope = format!("account:{STARS}");
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'system','stars',0)", [STARS]).unwrap();
    crate::access::scope::grant(&conn, STARS, &scope).unwrap();
    cfg.backup.time = "00:00".into();
    let backups = root.0.join("backups");
    let named = move |prefix: &str| -> Vec<String> {
        let names = fs::read_dir(&backups).into_iter().flatten().map(|e| e.unwrap().file_name().into_string().unwrap());
        names.filter(|n| n.starts_with(prefix)).collect()
    };
    let look = named.clone();
    let push = std::thread::spawn(move || {
        let wait_until = |staged: bool| {
            let started = std::time::Instant::now();
            while look(STAGING).is_empty() == staged {
                assert!(started.elapsed() < Duration::from_secs(60), "no backup began or ended");
                std::thread::sleep(Duration::from_millis(1));
            }
            started.elapsed()
        };
        // it begins once the backup has, and ends only when the backup gave up
        wait_until(true);
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        let name = serde_json::json!({"name": "Kai"});
        let kai = "0192f8c2-0000-7000-8000-0000000000f2";
        let op = crate::ingest::server_op(&conn, STARS, "member.create", &scope, Some(kai), name, 1000);
        let held = wait_until(false);
        conn.execute_batch("COMMIT").unwrap();
        (held, op.unwrap().op.id)
    });
    let mut done = None;
    let made = nightly_step(&cfg, &mut done).await;
    let (held, op) = push.join().unwrap();
    assert!(held > Duration::from_secs(4), "precondition: the backup waited for its reservation ({held:?})");
    assert_eq!((made, &done), (None, &None), "no backup, and today is still to be done");
    assert_eq!((named(STAGING), named("chorus-")), (vec![], vec![]), "nothing is left or published");
    let live = db::open(&cfg.db_path()).unwrap();
    assert!(db::meta(&live, "last_error").unwrap().unwrap().contains("local nightly backup failed"));
    assert!(crate::oplog::by_id(&live, &op).unwrap().is_some(), "the push committed");

    let snapshot = nightly_step(&cfg, &mut done).await.expect("the next minute's step takes it");
    assert!(done.is_some() && snapshot.join(VERIFIED).exists());
    let copy = open_immutable_readonly(&snapshot.join(DATABASE_NAME)).unwrap();
    assert!(crate::oplog::by_id(&copy, &op).unwrap().is_some(), "with the push in it");
}

#[tokio::test]
async fn projection_mismatch_error_tells_operator_to_run_rebuild_with_server_stopped() {
    let root = test_tree("nightly-mismatch");
    let (mut cfg, conn) = init_server(&root.0);
    conn.execute("INSERT INTO pref(account_id,device_id,key,value,hlc) VALUES ('alice','','stray','true','1-0-0')", [])
        .unwrap();
    drop(conn);

    let err = create(&cfg, None).unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("projection mismatch after rebuild: pref"), "{msg}");
    assert!(msg.contains("run `chorus-server rebuild` with the server stopped"), "{msg}");

    cfg.backup.time = "00:00".into();
    let mut done = None;
    assert!(nightly_step(&cfg, &mut done).await.is_none());
    let check = db::open(&cfg.db_path()).unwrap();
    let last_err = db::meta(&check, "last_error").unwrap().unwrap();
    assert!(last_err.contains("local nightly backup failed"), "{last_err}");
}

/// Neon §2.1 & §3: empty and legacy folders are auto-adopted; foreign non-empty folders (and
/// bare `blobs/` folders) are refused untouched with a plain error; legacy text markers
/// upgrade cleanly preserving `.chorus-pool-id`; future marker formats are refused.
#[test]
fn open_adopts_empty_and_legacy_folders_and_refuses_foreign_ones() {
    let root = test_tree("adopt");

    // 1. Missing directory is created and marked with JSON format 1.
    let fresh = root.0.join("fresh");
    drop(BackupDir::open(&fresh).unwrap());
    let marker: Marker = serde_json::from_slice(&fs::read(fresh.join(MARKER)).unwrap()).unwrap();
    assert_eq!(marker.format, 1);
    assert!(valid_pool_id(&marker.pool_id));

    // 2. Existing empty directory is adopted.
    let empty = root.0.join("empty");
    fs::create_dir(&empty).unwrap();
    drop(BackupDir::open(&empty).unwrap());
    assert!(is_chorus_backup_dir(&empty));

    // 3. Foreign non-empty directory is refused without creating a marker or lock inside it.
    let foreign = root.0.join("foreign");
    fs::create_dir(&foreign).unwrap();
    fs::write(foreign.join("notes.txt"), b"personal notes").unwrap();
    let err = format!("{:#}", BackupDir::open(&foreign).err().expect("foreign dir must fail"));
    assert!(err.contains("notes.txt") && err.contains(&foreign.display().to_string()), "{err}");
    assert!(!foreign.join(MARKER).exists(), "refused dir must not be marked");
    assert!(!foreign.join(LOCK).exists(), "refused dir must not get a lock file");

    // 4. Bare `blobs/` alone is not enough evidence to adopt (legacy sweep would empty it).
    let bare_blobs = root.0.join("bare-blobs");
    fs::create_dir_all(bare_blobs.join(BLOB_POOL)).unwrap();
    assert!(BackupDir::open(&bare_blobs).is_err());
    assert!(!bare_blobs.join(MARKER).exists());

    // 5. Legacy plain-text marker + `.chorus-pool-id` upgrades to JSON preserving the pool_id.
    let legacy = root.0.join("legacy-marker");
    fs::create_dir(&legacy).unwrap();
    let expected_id = "0123456789abcdef0123456789abcdef";
    fs::write(legacy.join(MARKER), b"Chorus backups\n").unwrap();
    fs::write(legacy.join(".chorus-pool-id"), format!("v1:{expected_id}\n")).unwrap();
    drop(BackupDir::open(&legacy).unwrap());
    let upgraded: Marker = serde_json::from_slice(&fs::read(legacy.join(MARKER)).unwrap()).unwrap();
    assert_eq!(upgraded.format, 1);
    assert_eq!(upgraded.pool_id, expected_id);
    assert!(!legacy.join(".chorus-pool-id").exists(), "obsolete .chorus-pool-id is swept");

    // 6. Future marker format is refused with a plain message.
    let future = root.0.join("future-marker");
    fs::create_dir(&future).unwrap();
    fs::write(future.join(MARKER), format!(r#"{{"format":2,"pool_id":"{expected_id}"}}"#)).unwrap();
    let err = format!("{:#}", BackupDir::open(&future).err().expect("future format must fail"));
    assert!(err.contains("marker format 2"), "{err}");
}

/// D-517 / Neon §2.1: symlinks (and Windows junctions) and world-writable backup directories
/// are refused with plain messages.
#[test]
fn open_refuses_symlink_and_world_writable_backup_dirs() {
    let root = test_tree("unsafe-dir");
    let target = root.0.join("real");
    fs::create_dir(&target).unwrap();
    let link = root.0.join("link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &link).unwrap();
    #[cfg(windows)]
    {
        let made =
            std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&target).output().unwrap();
        assert!(made.status.success(), "mklink /J failed");
    }
    let err = format!("{:#}", BackupDir::open(&link).err().expect("symlink/junction must be refused"));
    assert!(err.contains("not a plain directory"), "{err}");
    assert!(!target.join(MARKER).exists(), "symlink target must not be touched");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let open_dir = root.0.join("world-writable");
        fs::create_dir(&open_dir).unwrap();
        fs::set_permissions(&open_dir, fs::Permissions::from_mode(0o777)).unwrap();
        let err = format!("{:#}", BackupDir::open(&open_dir).err().expect("world-writable dir must fail"));
        assert!(err.contains("writable by every user") && err.contains("chmod 700"), "{err}");
    }
}

/// Neon §2.3 & §3: snapshots are self-contained, hard-link verified blobs from the newest
/// verified snapshot, fall back to copying when hard links fail, self-heal bit-rotted backup
/// blobs from live `data/blobs/`, and a single copied snapshot restores standalone.
#[test]
fn snapshots_hard_link_verified_blobs_fall_back_to_copy_and_self_heal() {
    let root = test_tree("hardlink");
    let (cfg, conn) = init_server(&root.0);
    let body = b"hard-linked attachment payload";
    let hash = add_blob(&cfg, &conn, body);
    drop(conn);

    let snap1 = create(&cfg, None).unwrap();
    let blob1 = crate::blobs::sharded(&snap1.join(BLOB_POOL), &hash);
    assert_eq!(fs::read(&blob1).unwrap(), body);
    assert!(is_verified(&snap1));

    let snap2 = create(&cfg, None).unwrap();
    let blob2 = crate::blobs::sharded(&snap2.join(BLOB_POOL), &hash);
    assert_eq!(fs::read(&blob2).unwrap(), body);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m1 = fs::metadata(&blob1).unwrap();
        let m2 = fs::metadata(&blob2).unwrap();
        assert_eq!((m1.dev(), m1.ino()), (m2.dev(), m2.ino()), "snap2 must hard-link snap1's blob");
        assert_eq!(m2.nlink(), 2);
    }

    // Copying a single snapshot folder elsewhere is standalone-restorable with no parent blobs/.
    let standalone = root.0.join("copied-away").join(snap2.file_name().unwrap());
    copy_dir_recursive(&snap2, &standalone);
    let restored = root.0.join("restored-standalone");
    restore(&standalone, &restored).unwrap();
    assert_eq!(fs::read(crate::blobs::sharded(&restored.join(BLOB_POOL), &hash)).unwrap(), body);

    // When hard links fail (EXDEV/EMLINK/unsupported), copy fallback succeeds.
    FAIL_HARD_LINK.set(true);
    let snap3 = create(&cfg, None).unwrap();
    FAIL_HARD_LINK.set(false);
    let blob3 = crate::blobs::sharded(&snap3.join(BLOB_POOL), &hash);
    assert_eq!(fs::read(&blob3).unwrap(), body);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m2 = fs::metadata(&blob2).unwrap();
        let m3 = fs::metadata(&blob3).unwrap();
        assert_ne!(m2.ino(), m3.ino(), "copy fallback must allocate a fresh inode");
    }

    // Corrupt snap3's blob in place: snap4 verifies hash before linking, rejects the corrupt
    // copy, and self-heals by copying clean bytes from live data/blobs/.
    fs::write(&blob3, b"bit-rotted bytes in snap3!!").unwrap();
    let snap4 = create(&cfg, None).unwrap();
    let blob4 = crate::blobs::sharded(&snap4.join(BLOB_POOL), &hash);
    assert_eq!(fs::read(&blob4).unwrap(), body);
    assert!(is_verified(&snap4));
}

/// Neon §2.4 & §3 (D-443): data defects clear `verified.json`; transient infra failures keep
/// `verified.json`; manifest byte and blob count bounds reject oversized manifests.
#[test]
fn check_restorable_clears_verified_on_data_defect_and_keeps_on_infra_error() {
    let root = test_tree("verify-marker");
    let (cfg, conn) = init_server(&root.0);
    let body = b"checked attachment";
    let hash = add_blob(&cfg, &conn, body);
    drop(conn);

    let snap = create(&cfg, None).unwrap();
    assert!(is_verified(&snap));

    // Data defect: corrupt the blob in place -> check fails AND clears verified.json.
    let snap_blob = crate::blobs::sharded(&snap.join(BLOB_POOL), &hash);
    fs::write(&snap_blob, b"corrupted attachment").unwrap();
    assert!(check_restorable(&snap, &cfg.server.data_dir).is_err());
    assert!(!is_verified(&snap), "data defect must clear verified.json");

    // Repair bytes -> check passes and restores verified.json.
    fs::write(&snap_blob, body).unwrap();
    check_restorable(&snap, &cfg.server.data_dir).unwrap();
    assert!(is_verified(&snap));

    // Infra error: pass a regular file as `work` so Scratch::create fails -> verified.json stays.
    let not_a_dir = root.0.join("not-a-dir");
    fs::write(&not_a_dir, b"file").unwrap();
    assert!(check_restorable(&snap, &not_a_dir).is_err());
    assert!(is_verified(&snap), "infra error must preserve verified.json");

    // Manifest bounds: shrinking byte or blob limits via TEST_LIMITS rejects the snapshot.
    let backups = cfg.backup_dir();
    TEST_LIMITS.lock().unwrap().push((backups.clone(), (32, MAX_INNER_MANIFEST_BLOBS)));
    let oversize = check_restorable(&snap, &cfg.server.data_dir).unwrap_err();
    TEST_LIMITS.lock().unwrap().retain(|(p, _)| p != &backups);
    assert!(format!("{oversize:#}").contains("byte limit"), "{oversize:#}");

    TEST_LIMITS.lock().unwrap().push((backups.clone(), (MAX_INNER_MANIFEST_BYTES, 0)));
    let too_many = check_restorable(&snap, &cfg.server.data_dir).unwrap_err();
    TEST_LIMITS.lock().unwrap().retain(|(p, _)| p != &backups);
    assert!(format!("{too_many:#}").contains("too many blobs"), "{too_many:#}");
}

/// Neon §2.4 & §3 (D-484): rotation never deletes the last good backup (even with keep_daily=0
/// or a corrupted newer keeper), keeps same-second ties, enforces blob superset on equal
/// counters, and deleting the last pre-purge snapshot frees its hard-linked blob bytes.
#[test]
fn rotation_keeps_last_good_backup_handles_same_second_tie_and_purged_blob_expiry() {
    let root = test_tree("rotate-rules");
    let (mut cfg, mut conn) = init_server(&root.0);
    cfg.backup.keep_daily = 0; // must clamp to max(1)
    cfg.backup.keep_weekly = 0;
    cfg.backup.keep_monthly = 0;

    let purged_body = b"zqxm-purged-attachment";
    let purged_hash = add_blob(&cfg, &conn, purged_body);
    const SPACE: &str = "0192f8c2-0000-7000-8000-0000000000e1";
    const CHAN: &str = "0192f8c2-0000-7000-8000-0000000000e2";
    const ATT: &str = "0192f8c2-0000-7000-8000-0000000004e1";
    const MSG: &str = "0192f8c2-0000-7000-8000-0000000003e1";
    let scope = format!("space:{SPACE}");
    crate::access::scope::grant(&conn, "alice", &scope).unwrap();
    crate::ingest::server_op(
        &conn,
        "alice",
        "space.create",
        &scope,
        Some(SPACE),
        serde_json::json!({"kind": "internal", "name": "Home"}),
        1000,
    )
    .unwrap();
    crate::ingest::server_op(
        &conn,
        "alice",
        "channel.create",
        &scope,
        Some(CHAN),
        serde_json::json!({"space_id": SPACE, "kind": "text", "name": "general"}),
        1001,
    )
    .unwrap();
    crate::ingest::server_op(
        &conn,
        "alice",
        "attachment.create",
        &scope,
        Some(ATT),
        serde_json::json!({"blob_hash": purged_hash, "filename": "p.bin", "mime": "application/octet-stream", "size": purged_body.len()}),
        1002,
    )
    .unwrap();
    crate::ingest::server_op(
        &conn,
        "alice",
        "message.send",
        &scope,
        Some(MSG),
        serde_json::json!({"channel_id": CHAN, "authors": [], "text": "purged", "entities": [], "attachments": [ATT]}),
        1003,
    )
    .unwrap();

    // Snapshot 1 (day 1, has purged_hash).
    let s1_raw = create(&cfg, None).unwrap();
    let s1 = cfg.backup_dir().join("chorus-20260101-040000-00000001");
    fs::rename(&s1_raw, &s1).unwrap();

    // Snapshot 2 (day 2, strictly newer op, still has purged_hash).
    add_op(&conn, 10, "op-10");
    let s2_raw = create(&cfg, None).unwrap();
    let s2 = cfg.backup_dir().join("chorus-20260102-040000-00000002");
    fs::rename(&s2_raw, &s2).unwrap();

    // Corrupt s2's blob in place (detaching the hard link first so we don't mutate s1's inode):
    // rotation must re-verify s2, invalidate its verified.json, and KEEP s1 instead of losing
    // the last good backup!
    let s2_blob = crate::blobs::sharded(&s2.join(BLOB_POOL), &purged_hash);
    fs::rename(&s2_blob, root.0.join("s2-detached-blob")).unwrap();
    fs::write(&s2_blob, b"corrupted blob bytes!!").unwrap();
    rotate(&cfg).unwrap();
    assert!(!is_verified(&s2), "corrupted keeper loses verified.json");
    assert!(s1.is_dir() && is_verified(&s1), "last good backup s1 must stay");
    fs::remove_dir_all(&s2).unwrap();

    // Same-second tie: two copies with the same stamp and equal counters both stay.
    let tie_a = cfg.backup_dir().join("chorus-20260103-040000-0000000a");
    let tie_b = cfg.backup_dir().join("chorus-20260103-040000-0000000b");
    let fresh = create(&cfg, None).unwrap();
    fs::rename(&fresh, &tie_a).unwrap();
    copy_dir_recursive(&tie_a, &tie_b);
    rotate(&cfg).unwrap();
    // s1 (earlier op) is superseded by tie_b (op-10), while tie_a and tie_b tie in the same second and both stay.
    assert!(!s1.exists(), "older snapshot was superseded by verified op-10 keeper");
    assert!(tie_a.is_dir() && tie_b.is_dir(), "same-second equal-counter copies both stay");

    // Now run a real message purge, take a post-purge snapshot s4 on day 4, and rotate: both
    // tie_a and tie_b rotate out, freeing every copy of purged_hash from the backup directory!
    crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Message(MSG.into()), "rotate-test").unwrap();
    drop(conn);
    let s4_raw = create(&cfg, None).unwrap();
    let s4 = cfg.backup_dir().join("chorus-20260104-040000-00000004");
    fs::rename(&s4_raw, &s4).unwrap();
    rotate(&cfg).unwrap();
    assert!(!tie_a.exists() && !tie_b.exists(), "pre-purge snapshots rotated out");
    assert!(s4.is_dir() && is_verified(&s4), "post-purge snapshot kept");
    assert!(
        !crate::blobs::sharded(&s4.join(BLOB_POOL), &purged_hash).exists(),
        "post-purge snapshot does not carry purged blob"
    );
}

/// Neon §2.4 & §2.5: restoring starts a new history branch, appends to `.chorus-restores`, and
/// rotation on the restored server keeps pre-restore branch snapshots while reporting their
/// count via `kept_from_before_a_restore`.
#[test]
fn restore_starts_new_branch_records_audit_and_rotation_keeps_pre_restore_copies() {
    let root = test_tree("branches");
    let (mut cfg, conn) = init_server(&root.0);
    cfg.backup.keep_daily = 1;
    cfg.backup.keep_weekly = 0;
    cfg.backup.keep_monthly = 0;
    add_op(&conn, 1, "op-1");
    drop(conn);

    let before = create(&cfg, None).unwrap();
    let before_named = cfg.backup_dir().join("chorus-20260101-040000-00000001");
    fs::rename(&before, &before_named).unwrap();

    let restored_data = root.0.join("restored-data");
    restore(&before_named, &restored_data).unwrap();
    let audit = fs::read_to_string(cfg.backup_dir().join(RESTORES)).unwrap();
    assert_eq!(audit.lines().count(), 1, "one JSONL line appended to .chorus-restores: {audit}");

    // Point the server at the restored data dir with the same backup dir.
    let mut restored_cfg = cfg.clone();
    restored_cfg.server.data_dir = restored_data;
    assert_eq!(kept_from_before_a_restore(&restored_cfg), 1);

    let after = create(&restored_cfg, None).unwrap();
    let after_named = restored_cfg.backup_dir().join("chorus-20260102-040000-00000002");
    fs::rename(&after, &after_named).unwrap();
    rotate(&restored_cfg).unwrap();

    assert!(before_named.is_dir(), "pre-restore branch copy must stay untouched");
    assert!(after_named.is_dir(), "live branch copy must stay");
    assert_eq!(kept_from_before_a_restore(&restored_cfg), 1);
}

/// Neon §3 & OPS §5: if pre-migration capture fails, migration is refused and schema stays at
/// the old version; `rotate_pre_migration` keeps newest 2 per `instance_id` and leaves foreign
/// installations' copies untouched.
#[test]
fn pre_migration_capture_refuses_migration_on_failure_and_rotates_to_keep_two() {
    let root = test_tree("pre-migrate-rules");
    let mut cfg = Config::default();
    cfg.server.data_dir = root.0.join("data");
    cfg.backup.dir = Some(root.0.join("backups"));
    fs::create_dir_all(&cfg.server.data_dir).unwrap();
    // Build a DB one migration behind.
    let old_ver = db::MIGRATIONS.len() - 1;
    {
        let conn = db::open(&cfg.db_path()).unwrap();
        for (name, sql) in &db::MIGRATIONS[..old_ver] {
            db::apply_bare(&conn, name, sql).unwrap();
        }
        db::set_meta(&conn, "schema_version", &old_ver.to_string()).unwrap();
        db::set_meta(&conn, "instance_id", "inst-ours").unwrap();
    }
    // Foreign non-empty backup dir -> capture_pre_migration fails -> open_and_migrate refuses!
    fs::create_dir_all(cfg.backup_dir()).unwrap();
    fs::write(cfg.backup_dir().join("foreign.txt"), b"do not touch").unwrap();
    let lock = crate::server_lock::ServerLock::hold(&cfg).unwrap();
    assert!(crate::open_for_server(&cfg, &lock).is_err(), "migration must refuse when pre-migration backup fails");
    drop(lock);
    let check = db::open(&cfg.db_path()).unwrap();
    assert_eq!(db::schema_version(&check).unwrap(), old_ver, "database was not migrated");
    drop(check);

    // Now switch to an empty backup dir: migration succeeds and writes a pre-migrate copy.
    fs::remove_file(cfg.backup_dir().join("foreign.txt")).unwrap();
    let lock = crate::server_lock::ServerLock::hold(&cfg).unwrap();
    let conn = crate::open_for_server(&cfg, &lock).unwrap();
    assert_eq!(db::schema_version(&conn).unwrap(), db::MIGRATIONS.len());

    // Add 3 more copies for inst-ours and 1 copy for another installation.
    let backups = cfg.backup_dir();
    for ms in [1_700_000_000_001u64, 1_700_000_000_002, 1_700_000_000_003] {
        db::backup_to(&conn, &backups.join(format!("{PRE_MIGRATION}{ms}.db"))).unwrap();
    }
    let foreign_copy = backups.join(format!("{PRE_MIGRATION}1600000000000.db"));
    db::backup_to(&conn, &foreign_copy).unwrap();
    {
        let fdb = db::open(&foreign_copy).unwrap();
        db::set_meta(&fdb, "instance_id", "inst-other").unwrap();
    }
    drop(conn);

    let removed = rotate_pre_migration(&cfg).unwrap();
    assert_eq!(removed, 2, "4 copies for inst-ours -> keep 2, remove 2");
    assert!(foreign_copy.is_file(), "other installation's pre-migrate copy must stay");
    let remaining: Vec<_> = fs::read_dir(&backups)
        .unwrap()
        .flatten()
        .filter(|e| is_pre_migration_name(&e.file_name().to_string_lossy()))
        .collect();
    assert_eq!(remaining.len(), KEEP_PRE_MIGRATION + 1);
}

/// Required crash-at-each-step test:
/// 1. Crash during backup staging (`CRASH_BEFORE_PUBLISH`) leaves `.staging-chorus-*`, never
///    listed, swept immediately on next lock acquisition.
/// 2. Crash leaving `.staging-pre-migrate-*.db` is swept immediately on next lock acquisition.
/// 3. Crash leaving `.deleting-chorus-*` is never listed and swept immediately on next lock.
/// 4. Crash leaving `purge_pending` (Neon H1) is finished by `backup::create` before capture so
///    the new snapshot never carries purged blobs.
#[test]
fn crash_recovery_sweeps_staging_deleting_and_finishes_pending_purge() {
    let root = test_tree("crashes");
    let (cfg, mut conn) = init_server(&root.0);
    let body = b"crash-test-attachment";
    let hash = add_blob(&cfg, &conn, body);

    // Step 1: simulate crash right before publishing rename.
    CRASH_BEFORE_PUBLISH.set(true);
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| create(&cfg, None)));
    CRASH_BEFORE_PUBLISH.set(false);
    assert!(panicked.is_err(), "hook must trigger simulated crash");
    let has_staging = || {
        fs::read_dir(cfg.backup_dir()).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with(STAGING))
    };
    assert!(has_staging(), "simulated crash left .staging-chorus-* behind");
    assert!(snapshots(&cfg.backup_dir()).unwrap().is_empty(), "staged snapshot must never be listed");

    // Step 2 & 3: plant crashed pre-migration stage and crashed `.deleting-*` dir.
    let staged_pre = cfg.backup_dir().join(format!("{STAGING}{PRE_MIGRATION}1700000000000.db"));
    fs::write(&staged_pre, b"partial").unwrap();
    let deleting = cfg.backup_dir().join(format!("{DELETING}chorus-20260101-040000-00000001"));
    fs::create_dir(&deleting).unwrap();
    fs::write(deleting.join("chorus.db"), b"doomed").unwrap();

    // Next backup acquires `.chorus-backup.lock`, immediately sweeps all three, and publishes cleanly.
    let snap1 = create(&cfg, None).unwrap();
    assert!(snap1.is_dir() && is_verified(&snap1));
    assert!(!has_staging(), "crashed .staging-* entries must be swept immediately");
    assert!(!staged_pre.exists(), "crashed .staging-pre-migrate-* must be swept immediately");
    assert!(!deleting.exists(), "crashed .deleting-* must be swept immediately");

    // Step 4 (Neon H1): a purge crashes right after commit (step 1), leaving `purge_pending`
    // set and the live blob still on disk while `purge_generation` is already bumped.
    const SPACE: &str = "0192f8c2-0000-7000-8000-0000000000d1";
    const CHAN: &str = "0192f8c2-0000-7000-8000-0000000000c1";
    const ATT: &str = "0192f8c2-0000-7000-8000-000000000401";
    const MSG: &str = "0192f8c2-0000-7000-8000-000000000301";
    let scope = format!("space:{SPACE}");
    crate::access::scope::grant(&conn, "alice", &scope).unwrap();
    crate::ingest::server_op(
        &conn,
        "alice",
        "space.create",
        &scope,
        Some(SPACE),
        serde_json::json!({"kind": "internal", "name": "Home"}),
        1000,
    )
    .unwrap();
    crate::ingest::server_op(
        &conn,
        "alice",
        "channel.create",
        &scope,
        Some(CHAN),
        serde_json::json!({"space_id": SPACE, "kind": "text", "name": "general"}),
        1001,
    )
    .unwrap();
    crate::ingest::server_op(
        &conn,
        "alice",
        "attachment.create",
        &scope,
        Some(ATT),
        serde_json::json!({"blob_hash": hash, "filename": "x.bin", "mime": "application/octet-stream", "size": body.len()}),
        1002,
    )
    .unwrap();
    crate::ingest::server_op(
        &conn,
        "alice",
        "message.send",
        &scope,
        Some(MSG),
        serde_json::json!({"channel_id": CHAN, "authors": [], "text": "secret", "entities": [], "attachments": [ATT]}),
        1003,
    )
    .unwrap();
    crate::purge::crashes_after(1);
    assert!(crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Message(MSG.into()), "crash").is_err());
    assert!(crate::purge::pending(&conn).unwrap(), "purge_pending is left set");
    assert!(crate::blobs::sharded(&cfg.blob_dir(), &hash).is_file(), "live blob still exists before finish_pending");
    drop(conn);

    // `backup::create` runs `purge::finish_pending` before capture -> live blob deleted, new
    // snapshot has zero trace of the purged blob.
    let snap2 = create(&cfg, None).unwrap();
    assert!(!crate::blobs::sharded(&cfg.blob_dir(), &hash).exists(), "create finished pending purge");
    assert!(
        !crate::blobs::sharded(&snap2.join(BLOB_POOL), &hash).exists(),
        "post-purge snapshot must not capture purged blob"
    );
}

/// Neon §4 Starting Point B: integration-era protocol files are swept under lock, `.retiring-*`
/// is left untouched for the operator, and legacy `blobs/` sweep protects blobs referenced by
/// `.retiring-*` while removing unreferenced blobs.
#[test]
fn starting_point_b_sweeps_obsolete_d7_files_and_protects_legacy_recovery_blobs() {
    let root = test_tree("starting-point-b");
    let (cfg, _conn) = init_server(&root.0);
    let backups = cfg.backup_dir();
    fs::create_dir_all(&backups).unwrap();

    let expected_id = "fedcba9876543210fedcba9876543210";
    fs::write(backups.join(MARKER), b"Chorus backups\n").unwrap();
    fs::write(backups.join(".chorus-pool-id"), format!("v1:{expected_id}\n")).unwrap();
    for name in [
        ".chorus-pool",
        ".chorus-capture",
        ".chorus-reclaim-pending",
        ".chorus-pool-id-stage-abc",
        ".unfinished-writer-chorus-20260101-040000-00000001",
        ".unfinished-pre-migrate-1700000000000.db",
    ] {
        fs::write(backups.join(name), b"leftover").unwrap();
    }

    // Plant a parked `.retiring-*` snapshot naming h_keep in legacy `blobs/`, plus an orphan h_drop.
    let h_keep = format!("{:x}", Sha256::digest(b"retiring-kept-blob"));
    let h_drop = format!("{:x}", Sha256::digest(b"orphan-legacy-blob"));
    for (h, bytes) in [(&h_keep, b"retiring-kept-blob".as_slice()), (&h_drop, b"orphan-legacy-blob".as_slice())] {
        let p = crate::blobs::sharded(&backups.join(BLOB_POOL), h);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, bytes).unwrap();
    }
    let retiring = backups.join(".retiring-chorus-20260101-040000-00000001");
    fs::create_dir(&retiring).unwrap();
    let manifest = serde_json::json!({
        "format": 1,
        "created_at_ms": 1_767_225_600_000i64,
        "database_sha256": "0".repeat(64),
        "blobs": [{"hash": h_keep, "size": 18}],
    });
    fs::write(retiring.join(MANIFEST_NAME), serde_json::to_vec(&manifest).unwrap()).unwrap();

    // Take a backup and rotate: obsolete files go, retiring stays, h_keep stays, h_drop goes.
    create(&cfg, None).unwrap();
    rotate(&cfg).unwrap();

    let upgraded: Marker = serde_json::from_slice(&fs::read(backups.join(MARKER)).unwrap()).unwrap();
    assert_eq!(upgraded.pool_id, expected_id);
    for name in [
        ".chorus-pool",
        ".chorus-capture",
        ".chorus-reclaim-pending",
        ".chorus-pool-id",
        ".chorus-pool-id-stage-abc",
        ".unfinished-writer-chorus-20260101-040000-00000001",
        ".unfinished-pre-migrate-1700000000000.db",
    ] {
        assert!(!backups.join(name).exists(), "obsolete {name} must be swept");
    }
    assert!(retiring.is_dir(), "parked .retiring-* must stay for operator inspection");
    assert!(
        crate::blobs::sharded(&backups.join(BLOB_POOL), &h_keep).is_file(),
        "blob named by .retiring-* must stay in legacy pool"
    );
    assert!(
        !crate::blobs::sharded(&backups.join(BLOB_POOL), &h_drop).exists(),
        "unreferenced legacy pool blob must be removed"
    );
}

/// Neon §3 (Opus H1 / Neon B3): no `st_dev`/`st_ino` binding — copying or moving the backup
/// folder to a brand-new path/inode continues working with zero errors.
#[test]
fn moved_or_copied_backup_dir_continues_working_without_errors() {
    let root = test_tree("moved-dir");
    let (mut cfg, conn) = init_server(&root.0);
    let hash = add_blob(&cfg, &conn, b"portable blob");
    drop(conn);

    let snap1 = create(&cfg, None).unwrap();
    let moved = root.0.join("backups-new-disk");
    copy_dir_recursive(&cfg.backup_dir(), &moved);
    cfg.backup.dir = Some(moved.clone());

    let restored1 = root.0.join("restored-from-moved-1");
    restore(&moved.join(snap1.file_name().unwrap()), &restored1).unwrap();
    assert_eq!(fs::read(crate::blobs::sharded(&restored1.join(BLOB_POOL), &hash)).unwrap(), b"portable blob");

    let snap2 = create(&cfg, None).unwrap();
    assert!(snap2.starts_with(&moved));
    rotate(&cfg).unwrap();

    let restored2 = root.0.join("restored-from-moved-2");
    restore(&snap2, &restored2).unwrap();
    assert_eq!(fs::read(crate::blobs::sharded(&restored2.join(BLOB_POOL), &hash)).unwrap(), b"portable blob");
}

/// Opus L2 / Neon §5: repeated backup, failure, rotate, and restore cycles must not leak file
/// descriptors (verified directly via `/proc/self/fd` targets under this test's tree on Linux,
/// which is immune to parallel test threads in the same binary).
#[test]
fn backup_rotate_and_restore_do_not_leak_file_descriptors() {
    let root = test_tree("fd-check");
    let (cfg, conn) = init_server(&root.0);
    add_blob(&cfg, &conn, b"fd-check-payload");
    drop(conn);

    let foreign = root.0.join("foreign");
    fs::create_dir(&foreign).unwrap();
    fs::write(foreign.join("other.txt"), b"x").unwrap();

    #[cfg(target_os = "linux")]
    let leaked_fds = || -> Vec<PathBuf> {
        let prefix = fs::canonicalize(&root.0).unwrap_or_else(|_| root.0.clone());
        fs::read_dir("/proc/self/fd")
            .unwrap()
            .flatten()
            .filter_map(|e| fs::read_link(e.path()).ok())
            .filter(|target| target.starts_with(&prefix))
            .collect()
    };

    for i in 0..3 {
        let _ = create(&cfg, Some(&foreign));
        let snap = create(&cfg, None).unwrap();
        rotate(&cfg).unwrap();
        restore(&snap, &root.0.join(format!("restored-fd-{i}"))).unwrap();
        #[cfg(target_os = "linux")]
        assert!(leaked_fds().is_empty(), "cycle {i} leaked file descriptors: {:?}", leaked_fds());
    }
}

/// Astra (D7 simplified): the old shared pool may be a kept legacy snapshot's only copy, so a
/// truncated or missing manifest stops the sweep instead of shrinking what is kept; restoring
/// the manifest makes the snapshot restorable again. Only `blobs/<aa>/<bb>/<sha256>` names are
/// ever removed: anything else in the pool stays, and so does the pool.
#[test]
fn legacy_pool_sweep_fails_closed_on_an_unreadable_manifest_and_keeps_foreign_files() {
    let root = test_tree("legacy-sweep");
    let (cfg, conn) = init_server(&root.0);
    let body = b"attachment only the shared pool holds";
    let hash = add_blob(&cfg, &conn, body);
    drop(conn);
    let backups = cfg.backup_dir();

    // An older build's snapshot: its attachments only in the shared pool beside it.
    let legacy = create(&cfg, None).unwrap();
    let pool = backups.join(BLOB_POOL);
    fs::rename(legacy.join(BLOB_POOL), &pool).unwrap();
    clear_marker(&legacy).unwrap();
    let kept = crate::blobs::sharded(&pool, &hash);
    assert!(kept.is_file());
    let orphan = crate::blobs::sharded(&pool, &format!("{:x}", Sha256::digest(b"orphan")));
    fs::create_dir_all(orphan.parent().unwrap()).unwrap();
    fs::write(&orphan, b"orphan").unwrap();
    // Not Chorus's: a notes file in a shard, a hash in the wrong shard, a suffixed name, a top-level file.
    let misplaced_hash = format!("{:x}", Sha256::digest(b"misplaced"));
    assert!(!misplaced_hash.starts_with("0000"));
    let foreign = [
        kept.with_file_name("notes.txt"),
        pool.join("00").join("00").join(&misplaced_hash),
        kept.with_file_name(format!("{hash}.bak")),
        pool.join("README"),
    ];
    for file in &foreign {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, b"not a Chorus attachment").unwrap();
    }
    let all_there = |orphan_too: bool| {
        assert!(kept.is_file() && (!orphan_too || orphan.is_file()));
        for file in &foreign {
            assert!(file.is_file(), "{} must stay", file.display());
        }
    };

    // 1. A truncated, then a missing manifest: nothing in the pool is touched.
    let manifest = legacy.join(MANIFEST_NAME);
    let saved = fs::read(&manifest).unwrap();
    fs::write(&manifest, &saved[..saved.len() / 2]).unwrap();
    let dir = BackupDir::open(&backups).unwrap();
    assert_eq!(sweep_legacy_pool(&dir).unwrap(), 0);
    all_there(true);
    fs::remove_file(&manifest).unwrap();
    assert_eq!(sweep_legacy_pool(&dir).unwrap(), 0);
    all_there(true);
    drop(dir);
    fs::write(&manifest, &saved).unwrap();
    check_restorable(&legacy, &cfg.server.data_dir).unwrap();
    let restored = root.0.join("restored");
    restore(&legacy, &restored).unwrap();
    assert_eq!(fs::read(crate::blobs::sharded(&restored.join(BLOB_POOL), &hash)).unwrap(), body);

    // 2. A readable manifest: only the unnamed Chorus attachment goes.
    let dir = BackupDir::open(&backups).unwrap();
    assert_eq!(sweep_legacy_pool(&dir).unwrap(), 1);
    assert!(!orphan.exists());
    all_there(false);

    // The owner renamed the snapshot: a folder of another name that is itself a snapshot still
    // keeps its attachments, and still restores from the pool beside it.
    let renamed = backups.join("kept-by-hand");
    fs::rename(&legacy, &renamed).unwrap();
    assert_eq!(sweep_legacy_pool(&dir).unwrap(), 0);
    assert!(kept.is_file());
    let restored = root.0.join("restored-renamed");
    restore(&renamed, &restored).unwrap();
    assert_eq!(fs::read(crate::blobs::sharded(&restored.join(BLOB_POOL), &hash)).unwrap(), body);

    // Once no snapshot names it, the attachment goes too; the foreign files and the pool stay.
    fs::remove_dir_all(&renamed).unwrap();
    assert_eq!(sweep_legacy_pool(&dir).unwrap(), 1);
    assert!(!kept.exists());
    for file in &foreign {
        assert!(file.is_file(), "{} must stay", file.display());
    }
    assert!(pool.is_dir(), "a pool holding foreign files stays");
}

/// Hydrogen: a snapshot whose rebuilt projections differ from its own is defective, so the check
/// removes its `verified.json` (health and the link sources stop trusting it).
#[test]
fn a_projection_mismatch_removes_verified_json() {
    let root = test_tree("projection-mismatch");
    let (cfg, conn) = init_server(&root.0);
    drop(conn);
    let snap = create(&cfg, None).unwrap();
    {
        let copy = db::open(&snap.join(DATABASE_NAME)).unwrap();
        copy.execute(
            "INSERT INTO pref(account_id,device_id,key,value,hlc) VALUES ('alice','','stray','true','1-0-0')",
            [],
        )
        .unwrap();
    }
    // a consistent manifest and a matching verified.json, as a build that checked less wrote them
    let path = snap.join(MANIFEST_NAME);
    let mut manifest: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["database_sha256"] = serde_json::Value::String(digest(&snap.join(DATABASE_NAME)).unwrap().0);
    fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let (_, checked) = read_manifest_status(&snap).map_err(ManifestError::into_anyhow).unwrap();
    write_marker(&snap, &checked).unwrap();
    assert!(is_verified(&snap));

    let error = check_restorable(&snap, &cfg.server.data_dir).unwrap_err();
    assert!(format!("{error:#}").contains("projection mismatch after rebuild"), "{error:#}");
    assert!(!snap.join(VERIFIED).exists(), "a projection mismatch must remove verified.json");
}

/// D7 M3: a snapshot taken before a `PROJECTION_VERSION` bump (or with no `projection_version`
/// key) used older projection rules, so comparing it against this build's rules would fail and
/// clear its `verified.json`. Staging rebuilds it under current rules instead of comparing, so
/// both `check_restorable` and `restore` succeed and heal the restored database.
#[test]
fn pre_bump_snapshot_rebuilds_on_restore_and_keeps_verified_json() {
    let root = test_tree("pre-bump-restore");
    let (cfg, conn) = init_server(&root.0);
    let now = 1_790_000_000_000i64;
    let space = chorus_core::id::new_id(now as u64, [7; 10]);
    let scope = format!("space:{space}");
    crate::access::scope::grant(&conn, "alice", "account:alice").unwrap();
    crate::access::scope::grant(&conn, "alice", &scope).unwrap();
    crate::ingest::server_op(
        &conn,
        "alice",
        "space.create",
        &scope,
        Some(&space),
        serde_json::json!({"kind": "internal", "name": "Home"}),
        now,
    )
    .unwrap();
    drop(conn);

    let snap = create(&cfg, None).unwrap();
    {
        let copy = db::open(&snap.join(DATABASE_NAME)).unwrap();
        let raw_clocks: String =
            copy.query_row("SELECT clocks FROM space WHERE id = ?1", [&space], |r| r.get(0)).unwrap();
        let mut clocks: serde_json::Value = serde_json::from_str(&raw_clocks).unwrap();
        assert!(clocks.as_object_mut().unwrap().remove("created_by_account_id").is_some());
        copy.execute("UPDATE space SET clocks = ?1 WHERE id = ?2", [clocks.to_string(), space.clone()]).unwrap();
        copy.execute("DELETE FROM server_meta WHERE key = ?1", [crate::project::PROJECTION_VERSION_KEY]).unwrap();
    }
    let path = snap.join(MANIFEST_NAME);
    let mut manifest: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["database_sha256"] = serde_json::Value::String(digest(&snap.join(DATABASE_NAME)).unwrap().0);
    fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let (_, checked) = read_manifest_status(&snap).map_err(ManifestError::into_anyhow).unwrap();
    write_marker(&snap, &checked).unwrap();
    assert!(is_verified(&snap));

    check_restorable(&snap, &cfg.server.data_dir).expect("pre-bump snapshot must still verify");
    assert!(snap.join(VERIFIED).is_file(), "verified.json must stay intact for pre-bump snapshots");

    let restored = root.0.join("restored");
    restore(&snap, &restored).expect("pre-bump snapshot must restore");
    let restored_conn = db::open(&restored.join(DATABASE_NAME)).unwrap();
    assert_eq!(crate::project::projection_version(&restored_conn).unwrap(), crate::project::PROJECTION_VERSION);
    let rebuilt_clocks: String =
        restored_conn.query_row("SELECT clocks FROM space WHERE id = ?1", [&space], |r| r.get(0)).unwrap();
    let json: serde_json::Value = serde_json::from_str(&rebuilt_clocks).unwrap();
    assert!(json.get("created_by_account_id").is_some(), "restore healed clocks: {json}");
}

const KEYED: &str = "0190a1b2-c3d4-7e5f-8a9b-00000000000a"; // the key fixture's account

/// The key fixture's setup root, stored for its account as the log keeps an op.
fn store_setup_root(conn: &Connection) -> chorus_core::op::Op {
    conn.execute("INSERT INTO account (id, kind, created_at) VALUES (?1, 'system', 0)", [KEYED]).unwrap();
    let fixture: serde_json::Value = serde_json::from_str(include_str!("../../../../fixtures/keys/alg.json")).unwrap();
    let mut o = chorus_core::op::Op {
        id: chorus_core::id::new_id(1_790_000_000_000, [9; 10]),
        kind: "key.root".into(),
        v: 1,
        scope: format!("account:{KEYED}"),
        entity_id: None,
        hlc: chorus_core::hlc::Hlc::new(1_790_000_000_000, 0, 1),
        device_at: 1_790_000_000_000,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: chorus_core::time::TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: fixture["bases"]["key.root"].clone(),
        seq: None,
        account_id: Some(KEYED.into()),
        device_id: Some("dev_alpha".into()),
        occurred_at: Some(1_790_000_000_000),
        received_at: Some(1_790_000_000_000),
        unit: Vec::new(),
    };
    o.seq = Some(crate::oplog::insert(conn, &o, false, false).unwrap());
    o
}

fn sealed_state(conn: &Connection) -> (i64, Option<i64>, String) {
    conn.query_row(
        "SELECT (SELECT count(*) FROM key_root), sealed_at, needs FROM account WHERE id = ?1",
        [KEYED],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .unwrap()
}

/// Point a snapshot's manifest and `verified.json` at the database file it now holds.
fn reseal_manifest(snap: &Path) {
    let path = snap.join(MANIFEST_NAME);
    let mut manifest: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["database_sha256"] = serde_json::Value::String(digest(&snap.join(DATABASE_NAME)).unwrap().0);
    fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let (_, checked) = read_manifest_status(snap).map_err(ManifestError::into_anyhow).unwrap();
    write_marker(snap, &checked).unwrap();
}

/// E2a r2 (Astra 5): a `key.*` op an older build stored unchecked has no authority, however well
/// shaped. A snapshot of such a database (an older build's, before `0040_key_root`) restores
/// through this build's migration, and the restored account is plain.
#[test]
fn a_snapshot_from_before_key_checks_restores_with_its_key_ops_powerless() {
    let root = test_tree("legacy-key");
    let (cfg, conn) = init_server(&root.0);
    drop(conn);
    let snap = create(&cfg, None).unwrap();
    // the schema before 0040 (ACCESS-1b's 0041 follows it; a test must not assume 0040 is last)
    let previous =
        db::MIGRATIONS.iter().position(|(n, _)| *n == "0040_key_root").expect("this test needs the schema before 0040");
    let older = root.0.join("older.db");
    {
        let conn = db::open(&older).unwrap();
        for (name, sql) in &db::MIGRATIONS[..previous] {
            db::apply_bare(&conn, name, sql).unwrap();
        }
        db::set_meta(&conn, "schema_version", &previous.to_string()).unwrap();
        store_setup_root(&conn);
        fs::remove_file(snap.join(DATABASE_NAME)).unwrap();
        db::backup_to(&conn, &snap.join(DATABASE_NAME)).unwrap();
    }
    reseal_manifest(&snap);
    let into = root.0.join("restored");
    restore(&snap, &into).unwrap();
    let mut conn = db::open(&into.join(DATABASE_NAME)).unwrap();
    assert_eq!(db::schema_version(&conn).unwrap(), db::MIGRATIONS.len(), "the copy was migrated");
    assert_eq!(sealed_state(&conn), (0, None, "[]".to_string()));
    crate::project::rebuild(&mut conn).unwrap();
    assert_eq!(sealed_state(&conn), (0, None, "[]".to_string()), "nor does a later rebuild seal it");
}

/// E2a r2 (Astra 6, 9): a snapshot whose roots say the account is sealed and whose gate column says
/// it is not would restore with the version gate open; the check compares the derived columns too.
/// An intact one restores sealed, and no Link of it is offered again (it may have been used or
/// rotated away since), while a redeemed one stays redeemed.
#[test]
fn a_restore_verifies_the_account_gate_and_offers_no_snapshot_link_again() {
    let root = test_tree("sealed");
    let (cfg, conn) = init_server(&root.0);
    let key_root = store_setup_root(&conn);
    crate::project::after_insert(&conn, &key_root).unwrap();
    assert_eq!(sealed_state(&conn).2, "[\"seal1\"]");
    for (hash, state) in [("l1", "pending"), ("l2", "redeemed")] {
        conn.execute(
            "INSERT INTO device_link (code_hash, account_id, link, link_kid, state, created_at) VALUES (?1, ?2, 'x', 'k', ?3, 0)",
            params![hash, KEYED, state],
        )
        .unwrap();
    }
    for broken in ["needs = '[]'", "sealed_at = NULL"] {
        conn.execute(&format!("UPDATE account SET {broken} WHERE id = ?1"), [KEYED]).unwrap();
        let error = format!("{:#}", create(&cfg, None).unwrap_err());
        assert!(error.contains("projection mismatch after rebuild: account"), "{broken}: {error}");
        crate::accounts::mark_sealed(&conn, KEYED, &key_root).unwrap();
    }
    let before = sealed_state(&conn);
    drop(conn);
    let snap = create(&cfg, None).unwrap();
    let into = root.0.join("restored");
    restore(&snap, &into).unwrap();
    let conn = db::open(&into.join(DATABASE_NAME)).unwrap();
    assert_eq!(sealed_state(&conn), before, "restored sealed, its gate closed");
    let states: Vec<String> = conn
        .prepare("SELECT state FROM device_link ORDER BY code_hash")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(states, ["expired", "redeemed"]);
}
