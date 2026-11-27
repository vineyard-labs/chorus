//! Online SQLite snapshots, immutable blob copies, retention and non-overwriting restore.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, ensure};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::data_locations::{self, InBackup};
use crate::{config::Config, db, now_ms};

#[derive(Debug, Serialize, Deserialize)]
struct BlobEntry {
    hash: String,
    size: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    format: u32,
    created_at_ms: i64,
    database_sha256: String,
    blobs: Vec<BlobEntry>,
}

fn digest(path: &Path) -> anyhow::Result<(String, u64)> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size += n as u64;
    }
    Ok((format!("{:x}", hasher.finalize()), size))
}

fn blob_path(root: &Path, hash: &str) -> anyhow::Result<PathBuf> {
    ensure!(crate::blobs::valid_hash(hash), "invalid blob hash in manifest");
    Ok(crate::blobs::sharded(root, hash))
}

fn local_stamp() -> anyhow::Result<(String, String)> {
    let conn = Connection::open_in_memory()?;
    Ok(conn.query_row(
        "SELECT strftime('%Y%m%d-%H%M%S','now','localtime'), strftime('%H:%M','now','localtime')",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn safe_remove_snapshot(root: &Path, snapshot: &Path) -> anyhow::Result<()> {
    let root = root.canonicalize()?;
    let snapshot = snapshot.canonicalize()?;
    ensure!(
        snapshot.parent() == Some(root.as_path())
            && snapshot.file_name().is_some_and(|n| n.to_string_lossy().starts_with("chorus-")),
        "refusing to remove snapshot outside backup directory"
    );
    fs::remove_dir_all(snapshot)?;
    Ok(())
}

/// The complete files the copied database names, into the shared pool under `root`.
fn copy_blobs(cfg: &Config, root: &Path, database: &Path) -> anyhow::Result<Vec<BlobEntry>> {
    let copied = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = copied.prepare("SELECT hash, size FROM blob WHERE is_complete = 1 ORDER BY hash")?;
    let rows = stmt.query_map([], |r| Ok(BlobEntry { hash: r.get(0)?, size: r.get::<_, i64>(1)? as u64 }))?;
    let mut blobs = Vec::new();
    for row in rows {
        let entry = row?;
        let source = blob_path(&cfg.blob_dir(), &entry.hash)?;
        let target = blob_path(&root.join("blobs"), &entry.hash)?;
        let (actual_hash, actual_size) = digest(&source)?;
        ensure!(actual_hash == entry.hash && actual_size == entry.size, "source blob mismatch: {}", entry.hash);
        if target.exists() {
            let (existing_hash, existing_size) = digest(&target)?;
            ensure!(existing_hash == entry.hash && existing_size == entry.size, "backup blob mismatch: {}", entry.hash);
        } else {
            fs::create_dir_all(target.parent().unwrap())?;
            let part = target.with_extension(format!("part-{:08x}", rand::random::<u32>()));
            fs::copy(&source, &part)?;
            let (copied_hash, copied_size) = digest(&part)?;
            ensure!(
                copied_hash == entry.hash && copied_size == entry.size,
                "blob changed during backup: {}",
                entry.hash
            );
            fs::rename(part, target)?;
        }
        blobs.push(entry);
    }
    Ok(blobs)
}

/// The purge counter (`server_meta.purge_generation`): a purge increments it inside its transaction,
/// so a copy holding a lower value was taken before that purge committed (D-461's sibling rule for
/// backups: M1, round 2). A database error propagates rather than reading as `0`, which would make a
/// stale copy look current (round 3 finding 11).
fn generation(conn: &Connection) -> anyhow::Result<i64> {
    Ok(db::meta(conn, "purge_generation")?.and_then(|v| v.parse().ok()).unwrap_or(0))
}

/// Is `copy` (a database copy) as new as `live`? False when a purge committed while the copy was
/// being made, so the copy may hold rows the purge erased: it must not be published (M1).
pub fn copy_is_current(copy: &Path, live: &Connection) -> anyhow::Result<bool> {
    let copied = Connection::open_with_flags(copy, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    Ok(generation(&copied)? == generation(live)?)
}

/// What [`take`] runs after the database copy and before any blob (tests only): a stand-in for a
/// purge committing exactly there.
type AfterDbCopy = Box<dyn Fn(&Path)>;

thread_local! {
    /// Tests only (`tests/purge_stores.rs` is an integration test, so this is in every build): what
    /// to do after `VACUUM INTO` and before any blob is copied, to stand in for a purge committing
    /// exactly there. Unarmed it does nothing.
    static AFTER_DB_COPY: std::cell::RefCell<Option<AfterDbCopy>> =
        const { std::cell::RefCell::new(None) };
}

/// Arm (or disarm with `None`) what [`take`] runs after the database copy and before it copies any
/// blob (round 3 finding 11's test).
#[doc(hidden)]
pub fn after_db_copy(f: Option<AfterDbCopy>) {
    AFTER_DB_COPY.with(|c| *c.borrow_mut() = f);
}

/// Create one self-describing snapshot directory inside `to` (or configured `backup.dir`).
/// The DB copy is a `VACUUM INTO`; blobs are copied by content hash. A snapshot a purge overlapped
/// is discarded and taken once more (M1). The overlap is checked right after the database copy -
/// before a single blob is copied into the shared pool - and again after the blobs (round 3
/// finding 11).
pub fn create(cfg: &Config, to: Option<&Path>) -> anyhow::Result<PathBuf> {
    ensure!(cfg.db_path().is_file(), "database does not exist: {}", cfg.db_path().display());
    let root = to.map(Path::to_path_buf).unwrap_or_else(|| cfg.backup_dir());
    fs::create_dir_all(&root)?;
    for attempt in 0..2 {
        let Some(snapshot) = take(cfg, &root)? else {
            // a purge committed while the copy was made: nothing of it was copied to the pool and
            // nothing was published; take it again once.
            if attempt == 0 {
                tracing::warn!("a purge committed while the backup was taken; taking the snapshot again");
            }
            continue;
        };
        let live = db::open(&cfg.db_path())?;
        if copy_is_current(&snapshot.join("chorus.db"), &live)? {
            return Ok(snapshot);
        }
        // a purge committed while the blobs were copied: the snapshot predates it and kept what it
        // erased. Nothing of it is published; take it again once.
        safe_remove_snapshot(&root, &snapshot)?;
        if attempt == 0 {
            tracing::warn!("a purge committed while the backup was taken; taking the snapshot again");
        }
    }
    anyhow::bail!("a purge kept committing while the backup was taken; no snapshot was kept")
}

fn take(cfg: &Config, root: &Path) -> anyhow::Result<Option<PathBuf>> {
    let (stamp, _) = local_stamp()?;
    let snapshot = root.join(format!("chorus-{stamp}-{:08x}", rand::random::<u32>()));
    fs::create_dir(&snapshot)?;
    let result = (|| -> anyhow::Result<bool> {
        // what a backup takes is what data_locations says it takes, in its order (the database
        // first: the files to copy are the ones its copy names)
        let database = snapshot.join("chorus.db");
        let mut database_sha256 = String::new();
        let mut blobs = Vec::new();
        for loc in data_locations::FILES {
            match loc.backup {
                InBackup::Database => {
                    let source = db::open(&cfg.db_path())?;
                    db::backup_to(&source, &database)?;
                    AFTER_DB_COPY.with(|c| {
                        if let Some(f) = c.borrow().as_ref() {
                            f(&cfg.db_path());
                        }
                    });
                    // A purge that committed while VACUUM INTO took its snapshot makes this copy
                    // stale: discard it before copying a single blob into the shared pool, which
                    // nothing would ever clean up (round 3 finding 11).
                    if !copy_is_current(&database, &source)? {
                        return Ok(false);
                    }
                    database_sha256 = digest(&database)?.0;
                }
                InBackup::Blobs => blobs = copy_blobs(cfg, root, &database)?,
                InBackup::No(_) => {}
            }
        }
        let manifest = Manifest { format: 1, created_at_ms: now_ms(), database_sha256, blobs };
        let mut file = File::create(snapshot.join("manifest.json"))?;
        file.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
        file.sync_all()?;
        Ok(true)
    })();
    match result {
        Ok(true) => Ok(Some(snapshot)),
        Ok(false) => {
            safe_remove_snapshot(root, &snapshot)?;
            Ok(None)
        }
        Err(error) => {
            safe_remove_snapshot(root, &snapshot)?;
            Err(error)
        }
    }
}

/// `space`'s authoritative columns: every column a rebuild reproduces exactly.
///
/// `chats_seq` and `chats_op_id` are excluded: they are the identity cache's invalidation counters
/// (`docs/ACCESS.md` §4.3), bumped by the live projector in the op's own transaction and reset to
/// `(0, '')` by a rebuild. One list, so `verify_rebuild` and the ingest fuzz snapshot cannot drift
/// apart (Neon, ACCESS-0 r2 finding 4), and a unit test compares it with `PRAGMA table_info(space)`
/// so a new `space` column cannot quietly go uncompared (Opus, ACCESS-0 r3 finding N3).
pub const SPACE_AUTHORITATIVE_COLS: &str =
    "id, kind, owner_account_id, name, icon, color, description, settings, roles,
            created_at, deleted_at, clocks, roles_hlc, roles_op";

fn verify_rebuild(database: &Path) -> anyhow::Result<()> {
    let verify = database.with_extension("verify.db");
    let result = (|| -> anyhow::Result<()> {
        let source = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db::backup_to(&source, &verify)?;
        let mut rebuilt = db::open(&verify)?;
        crate::project::rebuild(&mut rebuilt)?;
        rebuilt.execute("ATTACH DATABASE ?1 AS source", [database.to_string_lossy().as_ref()])?;
        for table in data_locations::projections() {
            // What a rebuild must reproduce exactly. Daily totals cut open intervals at "now" and
            // review cards stamp when they were made, so those depend on when they ran; the read
            // state's running parts are bookkeeping (migration 0004), not the position itself.
            let cols = match *table {
                "front_daily" => continue,
                // A lazy cache may be empty after rebuild; restore clears it after validating
                // the authoritative projections rather than requiring identical cache warmth.
                "scope_digest" => continue,
                // ACCESS-0: invalidation counters, not an answer: a rebuild starts them at their
                // defaults (0/''), so only the authoritative columns are compared.
                "identity_cache" => continue,
                "space" => SPACE_AUTHORITATIVE_COLS,
                "front_review" => "id, account_id, switch_a, switch_b, resolution, resolved_at",
                "read_state" => "channel_id, account_id, reader_member_id, last_read_message_id, last_read_message_at",
                _ => "*",
            };
            let differs: bool = rebuilt.query_row(
                &format!(
                    "SELECT EXISTS(SELECT {cols} FROM main.{table} EXCEPT SELECT {cols} FROM source.{table}) \
                          OR EXISTS(SELECT {cols} FROM source.{table} EXCEPT SELECT {cols} FROM main.{table})"
                ),
                [],
                |r| r.get(0),
            )?;
            ensure!(!differs, "projection mismatch after rebuild: {table}");
        }
        drop(rebuilt);
        Ok(())
    })();
    if verify.exists() {
        fs::remove_file(&verify)?;
    }
    result
}

/// Restore into a new directory. A failed verification leaves `into` untouched.
pub fn restore(from: &Path, into: &Path) -> anyhow::Result<()> {
    ensure!(from.is_dir(), "backup directory does not exist: {}", from.display());
    ensure!(!into.exists(), "restore destination already exists: {}", into.display());
    let parent = into.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let staging = parent.join(format!("chorus-restore-{:08x}", rand::random::<u32>()));
    fs::create_dir(&staging)?;
    let result = (|| -> anyhow::Result<()> {
        let manifest: Manifest = serde_json::from_slice(&fs::read(from.join("manifest.json"))?)?;
        ensure!(manifest.format == 1, "unsupported backup manifest format");
        let database = staging.join("chorus.db");
        // back what the backup took (data_locations), each to its place in the new data directory
        for loc in data_locations::FILES {
            match loc.backup {
                InBackup::Database => {
                    let source_db = from.join("chorus.db");
                    ensure!(digest(&source_db)?.0 == manifest.database_sha256, "database checksum mismatch");
                    fs::copy(&source_db, &database)?;
                }
                InBackup::Blobs => {
                    for entry in &manifest.blobs {
                        let source = blob_path(&from.parent().unwrap_or(from).join("blobs"), &entry.hash)?;
                        let target = blob_path(&staging.join("blobs"), &entry.hash)?;
                        let (hash, size) = digest(&source)?;
                        ensure!(hash == entry.hash && size == entry.size, "backup blob mismatch: {}", entry.hash);
                        fs::create_dir_all(target.parent().unwrap())?;
                        fs::copy(source, target)?;
                    }
                }
                InBackup::No(_) => {}
            }
        }
        let mut conn = db::open(&database)?;
        let integrity: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        ensure!(integrity == "ok", "SQLite integrity check failed: {integrity}");
        // a snapshot from an older build: bring the copy (never the snapshot) to this schema
        // first, so the rebuild below and the server that opens it agree on the tables
        db::migrate(&mut conn)?;
        verify_rebuild(&database)?;
        let epoch = db::meta(&conn, "epoch")?.and_then(|s| s.parse::<u64>().ok()).unwrap_or(1) + 1;
        db::set_meta(&conn, "epoch", &epoch.to_string())?;
        // ACCESS-0 (D-448): a restored copy starts a fresh identity cache generation, so no
        // in-process entry warmed against the source database can answer for it.
        db::rotate_generation(&conn)?;
        crate::reconcile::start(&conn, crate::now_ms())?;
        drop(conn);
        ensure!(!into.exists(), "restore destination appeared during verification");
        fs::rename(&staging, into)?;
        Ok(())
    })();
    if let Err(error) = result {
        safe_remove_snapshot(parent, &staging)?;
        return Err(error);
    }
    Ok(())
}

fn valid_time(time: &str) -> bool {
    let Some((hour, minute)) = time.split_once(':') else { return false };
    hour.len() == 2
        && minute.len() == 2
        && hour.parse::<u8>().is_ok_and(|h| h < 24)
        && minute.parse::<u8>().is_ok_and(|m| m < 60)
}

fn day_number(date: &str) -> Option<i64> {
    if date.len() != 8 {
        return None;
    }
    let y: i64 = date[..4].parse().ok()?;
    let m: i64 = date[4..6].parse().ok()?;
    let d: i64 = date[6..8].parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    Some(era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468)
}

fn snapshots(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut found: Vec<PathBuf> = fs::read_dir(root)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("chorus-"))
                && p.join("manifest.json").is_file()
        })
        .collect();
    found.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    Ok(found)
}

/// Keep the newest snapshot for each day, Monday-based week and month up to each configured count.
pub fn rotate(cfg: &Config) -> anyhow::Result<()> {
    let root = cfg.backup_dir();
    let mut days = HashSet::new();
    let mut weeks = HashSet::new();
    let mut months = HashSet::new();
    for path in snapshots(&root)? {
        let name = path.file_name().unwrap().to_string_lossy();
        let date = name.get(7..15).unwrap_or("");
        let Some(day) = day_number(date) else { continue };
        let week = (day + 3).div_euclid(7);
        let month = &date[..6];
        let daily = !days.contains(date) && days.len() < cfg.backup.keep_daily.max(1) as usize;
        let weekly = !weeks.contains(&week) && weeks.len() < cfg.backup.keep_weekly as usize;
        let monthly = !months.contains(month) && months.len() < cfg.backup.keep_monthly as usize;
        if daily || weekly || monthly {
            days.insert(date.to_string());
            weeks.insert(week);
            months.insert(month.to_string());
        } else {
            safe_remove_snapshot(&root, &path)?;
        }
    }
    Ok(())
}

/// Pre-migration snapshots kept once a nightly snapshot on the current schema exists: the newest
/// two. They held the database as it was before an upgrade; a purge cannot reach them, so every one
/// older than the purge keeps its content until rotation removes it (M4, M5).
pub const KEEP_PRE_MIGRATION: usize = 2;

/// Delete all but the newest [`KEEP_PRE_MIGRATION`] pre-migration snapshots. Called after a nightly
/// snapshot has been taken on the current schema: from that point the old databases are a rollback
/// aid for one or two upgrades, not an archive that keeps everything purged for ever (M4).
pub fn rotate_pre_migration(cfg: &Config) -> anyhow::Result<usize> {
    let root = cfg.backup_dir();
    let Ok(entries) = fs::read_dir(&root) else { return Ok(0) };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name().is_some_and(|n| {
                    let n = n.to_string_lossy();
                    n.starts_with("pre-migrate-") && n.ends_with(".db")
                })
        })
        .collect();
    // `pre-migrate-<unix ms>.db`: the name sorts by age
    found.sort();
    let mut removed = 0;
    while found.len() > KEEP_PRE_MIGRATION {
        let oldest = found.remove(0);
        if fs::remove_file(&oldest).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// The snapshots that exist now and so predate a purge about to run: nightly snapshots and
/// pre-migration databases. A purge never writes them; each one also holds a copy of its target
/// until rotation removes it (M4). The CLI prints this before it asks to go on.
pub fn snapshots_before_purge(cfg: &Config) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let root = cfg.backup_dir();
    let mut nightly = Vec::new();
    let mut pre = Vec::new();
    for path in fs::read_dir(&root).into_iter().flatten().flatten().map(|e| e.path()) {
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        if path.is_dir() && name.starts_with("chorus-") {
            nightly.push(path);
        } else if name.starts_with("pre-migrate-") && name.ends_with(".db") {
            pre.push(path);
        }
    }
    nightly.sort();
    pre.sort();
    (nightly, pre)
}

/// Check once a minute; missed backup time is caught up when `serve` starts later that day.
pub fn start_nightly(cfg: Config) -> anyhow::Result<()> {
    ensure!(valid_time(&cfg.backup.time), "backup.time must be HH:MM");
    tokio::spawn(async move {
        loop {
            let cfg = cfg.clone();
            let error_cfg = cfg.clone();
            if let Err(error) = tokio::task::spawn_blocking(move || {
                let (stamp, time) = local_stamp()?;
                let date = &stamp[..8];
                if time >= cfg.backup.time
                    && !snapshots(&cfg.backup_dir())?.iter().any(|p| {
                        p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&format!("chorus-{date}")))
                    })
                {
                    let snapshot = create(&cfg, None)?;
                    tracing::info!(backup = %snapshot.display(), "nightly backup complete");
                    rotate(&cfg)?;
                    // a nightly snapshot on the current schema exists: the pre-migration databases
                    // are a rollback aid for the newest upgrades only (M4)
                    let old = rotate_pre_migration(&cfg)?;
                    if old > 0 {
                        tracing::info!(removed = old, "rotated old pre-migration snapshots");
                    }
                }
                Ok::<_, anyhow::Error>(())
            })
            .await
            .unwrap_or_else(|e| Err(e.into()))
            {
                tracing::error!(error = %error, "nightly backup failed");
                if let Ok(conn) = db::open(&error_cfg.db_path()) {
                    let detail = serde_json::json!({"source":"backup","at":now_ms(),"message":error.to_string()});
                    let _ = db::set_meta(&conn, "last_error", &detail.to_string());
                }
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ACCESS-0 (Opus r3 finding N3): `SPACE_AUTHORITATIVE_COLS` is the column list `verify_rebuild`
    /// and the ingest fuzz snapshot compare, so a `space` column that is not in it would silently go
    /// uncompared. The list is checked against the schema: every `space` column except the two
    /// identity-cache counters must be there, and nothing else may be.
    #[test]
    fn the_authoritative_space_columns_are_exactly_the_schemas() {
        let mut c = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut c).unwrap();
        let listed: Vec<String> = SPACE_AUTHORITATIVE_COLS.split(',').map(|col| col.trim().to_string()).collect();
        let mut st = c.prepare("PRAGMA table_info(space)").unwrap();
        let mut want: Vec<String> =
            st.query_map([], |r| r.get::<_, String>(1)).unwrap().collect::<Result<_, _>>().unwrap();
        // the invalidation counters are the one legitimate difference (D-448)
        want.retain(|col| col != "chats_seq" && col != "chats_op_id");
        assert_eq!(listed, want, "SPACE_AUTHORITATIVE_COLS must list every authoritative space column");
    }

    /// M4 (round 2): pre-migration snapshots are a rollback aid for the newest upgrades, not an
    /// archive: once a nightly snapshot on the current schema exists the oldest of them rotate away
    /// (the newest two stay), so a purge's target does not live on in every one ever written.
    #[test]
    fn a_nightly_snapshot_rotates_old_pre_migration_ones() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = target.join(format!("backup-premigrate-test-{:016x}", rand::random::<u64>()));
        fs::create_dir_all(&root).unwrap();
        for stamp in 1..=4 {
            fs::write(root.join(format!("pre-migrate-{stamp:013}.db")), b"old").unwrap();
        }
        // the newest two stay
        fs::write(root.join("pre-migrate-0000000000005.db"), b"old").unwrap();
        fs::write(root.join("chorus-20260101-040000-00000001.tmp"), b"not a snapshot").unwrap();
        let mut cfg = Config::default();
        cfg.backup.dir = Some(root.clone());
        let removed = rotate_pre_migration(&cfg).unwrap();
        assert_eq!(removed, 3, "everything but the newest two went");
        let left: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("pre-migrate-"))
            .collect();
        assert_eq!(left.len(), 2, "{left:?}");
        assert!(root.join("chorus-20260101-040000-00000001.tmp").exists(), "and nothing else is touched");
        let (nightly, pre) = snapshots_before_purge(&cfg);
        assert!(nightly.is_empty() && pre.len() == 2, "a purge is told what predates it");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rotation_keeps_configured_daily_count_and_never_touches_blob_pool() {
        // unit tests get no CARGO_TARGET_TMPDIR; the owner's C: is nearly full, so prefer the target dir
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = target.join(format!("backup-rotation-test-{:016x}", rand::random::<u64>()));
        fs::create_dir_all(root.join("blobs")).unwrap();
        fs::write(root.join("blobs/keep"), b"immutable").unwrap();
        for day in 1..=4 {
            let snapshot = root.join(format!("chorus-202601{day:02}-040000-00000001"));
            fs::create_dir(&snapshot).unwrap();
            fs::write(snapshot.join("manifest.json"), b"{}").unwrap();
        }
        let mut cfg = Config::default();
        cfg.backup.dir = Some(root.clone());
        cfg.backup.keep_daily = 2;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        rotate(&cfg).unwrap();
        assert!(!root.join("chorus-20260101-040000-00000001").exists());
        assert!(!root.join("chorus-20260102-040000-00000001").exists());
        assert!(root.join("chorus-20260103-040000-00000001").exists());
        assert!(root.join("chorus-20260104-040000-00000001").exists());
        assert_eq!(fs::read(root.join("blobs/keep")).unwrap(), b"immutable");
        fs::remove_dir_all(root).unwrap();
    }
}
