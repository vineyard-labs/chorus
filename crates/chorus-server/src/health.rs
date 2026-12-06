//! Admin-only operational snapshot. File sizes and backup metadata come from the configured
//! data directory; database counts come from the already-open SQLite connection.

use std::fs;

use rusqlite::Connection;
use serde_json::{Value, json};

use crate::{config::Config, db};

/// The newest local snapshot a restore has accepted (it carries the marker the writer's check left
/// for its exact manifest, `backup::is_verified`), whose size total does not overflow. A snapshot
/// without that marker - damaged after publication, or never checked - is skipped, so it cannot hide
/// the others. What the size total counts is `backup`'s answer (D-443 (a), H4), not this module's
/// idea of it.
pub(crate) fn latest_backup(cfg: &Config) -> anyhow::Result<Option<Value>> {
    // Snapshot names start with their local stamp, so the listing is newest first.
    for path in crate::backup::live_branch_snapshots(cfg)? {
        let Ok(snapshot) = crate::backup::Snapshot::open(&path) else { continue };
        let Ok(size) = snapshot.content_bytes() else { continue };
        return Ok(Some(json!({"at": snapshot.manifest().created_at_ms, "size_bytes": size})));
    }
    Ok(None)
}

/// The restore window (SYNC.md §7.3, D-067): open until it's closed or times out, and which
/// signed-in devices have come back since the restore. Closed, it lists no devices.
pub fn restore_window(conn: &Connection, now: i64) -> anyhow::Result<Value> {
    let Some(closes_at) = crate::reconcile::closes_at(conn, now)? else {
        return Ok(json!({"open": false, "closes_at": null, "devices": []}));
    };
    let devices: Vec<Value> = crate::reconcile::devices(conn)?
        .into_iter()
        .map(|d| {
            json!({
                "account": d.account,
                "name": d.name,
                "platform": d.platform,
                "last_seen_at": d.last_seen_at,
                "back_at": d.back_at,
            })
        })
        .collect();
    Ok(json!({"open": true, "closes_at": closes_at, "devices": devices}))
}

/// The database part of `/admin/health`: the counts and the restore-window state, no file IO. A
/// caller that must not hold a guard during the disk scan can take exactly this much.
pub fn snapshot_db(conn: &Connection, connected_devices: usize) -> anyhow::Result<Value> {
    let op_count: i64 = crate::oplog::applied_count(conn)?;
    let pending_notifications: i64 = conn.query_row(
        // handovers waiting for the next switch (D-132) aren't a backlog
        "SELECT count(*) FROM notification WHERE delivered_at IS NULL AND cancelled_at IS NULL AND due_at < 9223372036854775807",
        [],
        |r| r.get(0),
    )?;
    let last_error =
        db::meta(conn, "last_error")?.and_then(|raw| serde_json::from_str::<Value>(&raw).ok()).map(|raw| {
            let (source, message) = match raw.get("source").and_then(Value::as_str) {
                Some("backup") => ("backup", "local nightly backup failed"),
                // A fenced pool published the night's backup; what needs the owner's check is the
                // recovery entries, and they are named below (round 14b M1).
                Some("backup_rotation") => ("backup", "backup rotation is blocked by snapshot recovery"),
                _ => ("internal", "an internal server error occurred"),
            };
            let at = raw.get("at").and_then(Value::as_i64);
            let mut reported = json!({"source": source, "at": at, "message": message});
            if let Some(entries) = raw.get("entries").and_then(Value::as_array) {
                // Only the recovery names this build writes: a name that is not one is not echoed.
                let names: Vec<&str> = entries
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|name| crate::backup::is_retirement_recovery_name(name))
                    .collect();
                reported["entries"] = json!(names);
            }
            reported
        });
    Ok(json!({
        "op_count": op_count,
        "connected_devices": connected_devices,
        "pending_notifications": pending_notifications,
        "suspended_accounts": crate::accounts::suspended_count(conn)?,
        "purge": crate::purge::state(conn)?,
        "last_error": last_error,
        "restore_window": restore_window(conn, crate::now_ms())?,
    }))
}

/// The file part of `/admin/health`. It needs no database at all, so it can run with no guard held.
/// Every syscall (`metadata`, the `/proc` read, `statvfs`) runs inside one blocking task: on a
/// network share any of them can block for a while, and they must never stall an async worker that
/// serves every other request (`disk.rs`).
pub async fn snapshot_disk(cfg: &Config) -> anyhow::Result<Value> {
    let for_scan = cfg.clone();
    tokio::task::spawn_blocking(move || {
        let db_path = for_scan.db_path();
        let db_bytes = fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
        let wal_bytes = fs::metadata(db_path.with_extension("db-wal")).map(|m| m.len()).unwrap_or(0);
        let last_backup = latest_backup(&for_scan)?;
        // copies from before a restore, which rotation never deletes (round 7 item 3)
        let backups_before_restore = crate::backup::kept_from_before_a_restore(&for_scan);
        // one `report` for both the number and the volumes: `statvfs` runs once per volume
        let report = crate::disk::report(&for_scan);
        Ok(json!({
            "db_bytes": db_bytes,
            "wal_bytes": wal_bytes,
            "last_backup": last_backup,
            "backups_before_restore": backups_before_restore,
            "ntfy_configured": for_scan.push.ntfy_url.is_some(),
            "process_rss_bytes": crate::metrics::resident_bytes(),
            "disk_free_bytes": report.data.free_bytes,
            "disk": disk_json(&report),
        }))
    })
    .await?
}

/// Free space and the alarm for the data and backups volumes (D-167). `free_bytes` is null where
/// the platform can't say (Windows: see `crate::disk`); `alarm` is null there too, never a false
/// alarm.
fn disk_json(report: &crate::disk::Report) -> Value {
    let volume = |v: crate::disk::Volume| json!({"free_bytes": v.free_bytes, "alarm": v.alarm});
    json!({
        "threshold_bytes": report.threshold_bytes,
        "volumes": {"data": volume(report.data), "backups": volume(report.backups)},
    })
}

/// Both parts, for a caller that does not care which is which.
pub async fn snapshot(conn: &Connection, cfg: &Config, connected_devices: usize) -> anyhow::Result<Value> {
    let mut value = snapshot_db(conn, connected_devices)?;
    for (key, part) in snapshot_disk(cfg).await?.as_object().cloned().unwrap_or_default() {
        value[key] = part;
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(root: &std::path::Path, name: &str, manifest: &[u8]) {
        let dir = root.join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("chorus.db"), b"db").unwrap();
        fs::write(dir.join("manifest.json"), manifest).unwrap();
    }

    /// The health answer names only a snapshot a restore accepted: the one with a marker. An
    /// oversized manifest is skipped without being read whole, a corrupt one and one that was never
    /// checked (no marker) are skipped too, and none of them hides the verified snapshot (Astra
    /// R8-11, round 4). What rotation measures is the same answer.
    #[tokio::test]
    async fn health_skips_unverified_snapshots_and_reports_the_checked_one() {
        let target =
            std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("health-backups-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let mut cfg = Config::default();
        cfg.server.data_dir = root.0.join("data");
        fs::create_dir_all(&cfg.server.data_dir).unwrap();
        drop(crate::open_and_migrate(&cfg).unwrap());
        // a snapshot the writer published: the one a restore accepted, with its marker
        let good = crate::backup::create(&cfg, None).unwrap();
        let reported = crate::backup::Snapshot::open(&good).unwrap();
        let at = reported.manifest().created_at_ms;
        let size = reported.content_bytes().unwrap();
        let backups = cfg.backup_dir();

        // newer names that are not backups: a manifest the reader refuses by length, one whose size
        // total would overflow, one that is not a manifest at all, and a complete copy that was
        // never checked for verification (no marker)
        let digest = "0".repeat(64);
        let overflow = json!({"format": 1, "created_at_ms": 3000, "database_sha256": digest, "blobs": [
            {"hash": "b".repeat(64), "size": u64::MAX}, {"hash": "c".repeat(64), "size": u64::MAX}
        ]});
        snapshot(&backups, "chorus-20990102-040000-00000001", &serde_json::to_vec(&overflow).unwrap());
        snapshot(&backups, "chorus-20990103-040000-00000001", b"{}");
        let too_long = backups.join("chorus-20990104-040000-00000001");
        fs::create_dir(&too_long).unwrap();
        fs::write(too_long.join("chorus.db"), b"db").unwrap();
        let oversized = std::fs::File::create(too_long.join("manifest.json")).unwrap();
        oversized.set_len(crate::backup::MAX_INNER_MANIFEST_BYTES + 1).unwrap();
        drop(oversized);
        let unverified = backups.join("chorus-20990101-040000-00000001");
        fs::create_dir(&unverified).unwrap();
        fs::copy(good.join("chorus.db"), unverified.join("chorus.db")).unwrap();
        fs::copy(good.join("manifest.json"), unverified.join("manifest.json")).unwrap();

        let started = std::time::Instant::now();
        let disk = snapshot_disk(&cfg).await.unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
        assert_eq!(disk["last_backup"], json!({"at": at, "size_bytes": size}));
        // the flat number and the data volume come from the same `statvfs`
        assert_eq!(disk["disk_free_bytes"], disk["disk"]["volumes"]["data"]["free_bytes"]);
    }

    /// D7 r10 Finding 9: `latest_backup` must inspect snapshot branches lazily via
    /// `backup::live_branch_snapshots` and stop on the newest verified live-branch snapshot rather
    /// than reading manifests and opening SQLite on every older historical snapshot.
    #[test]
    fn health_latest_backup_checks_branch_lazily_until_first_live_match() {
        let target =
            std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("health-lazy-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();

        let mut cfg = Config::default();
        cfg.server.data_dir = root.0.join("data");
        cfg.backup.dir = Some(root.0.join("backups"));
        fs::create_dir_all(&cfg.server.data_dir).unwrap();
        drop(crate::open_and_migrate(&cfg).unwrap());
        let backups = cfg.backup_dir();

        // One verified snapshot on a separate branch with a newer directory stamp.
        let mut other_cfg = Config::default();
        other_cfg.server.data_dir = root.0.join("other-data");
        other_cfg.backup.dir = Some(backups.clone());
        fs::create_dir_all(&other_cfg.server.data_dir).unwrap();
        {
            let conn = crate::open_and_migrate(&other_cfg).unwrap();
            crate::db::set_meta(&conn, "branch_id", "other-branch").unwrap();
        }
        let other_snap = crate::backup::create(&other_cfg, None).unwrap();
        let other_dest = backups.join("chorus-20990101-000000-00000001");
        fs::rename(&other_snap, &other_dest).unwrap();

        // Three verified snapshots on the live branch; cloning the live copy with distinct date
        // names and verifying each gives deterministic newest-first order without sleeping.
        let live_seed = crate::backup::create(&cfg, None).unwrap();
        for name in ["chorus-20250101-000000-00000001", "chorus-20250102-000000-00000001"] {
            let dir = backups.join(name);
            fs::create_dir(&dir).unwrap();
            fs::copy(live_seed.join("chorus.db"), dir.join("chorus.db")).unwrap();
            fs::copy(live_seed.join("manifest.json"), dir.join("manifest.json")).unwrap();
            crate::backup::check_restorable(&dir, &backups).unwrap();
        }
        let newest_live = backups.join("chorus-20250103-000000-00000001");
        fs::rename(&live_seed, &newest_live).unwrap();
        let expected_snap = crate::backup::Snapshot::open(&newest_live).unwrap();
        let expected = json!({
            "at": expected_snap.manifest().created_at_ms,
            "size_bytes": expected_snap.content_bytes().unwrap(),
        });

        crate::backup::take_branch_read_count();
        let got = latest_backup(&cfg).unwrap();
        let branch_reads = crate::backup::take_branch_read_count();

        assert_eq!(got, Some(expected));
        assert_eq!(
            branch_reads, 2,
            "latest_backup must stop after checking the newer other-branch snapshot and the first live-branch match"
        );
    }
}
