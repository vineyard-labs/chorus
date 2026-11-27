//! Offsite encrypted backups (D-165, simplified by D-425).
//!
//! An offsite backup is the ordinary local snapshot (`backup::create`) as one object: a ustar tar of
//! `snapshot/manifest.json`, `snapshot/chorus.db` and the blobs that manifest lists, encrypted with
//! `age` to the owner's offline key and uploaded as `<prefix>/<server id>/<UTC date>-<backup
//! id>-<attempt>.age`. Nothing else is stored remotely: no sidecar and no index (a listing gives
//! names and sizes), and every attempt gets a key of its own, so a retry never replaces a completed
//! object.
//!
//! The server records a [`Receipt`] for each upload (key, ciphertext bytes and SHA-256) in its own
//! database (`server_meta`), in one durable transaction before the upload counts as a success. The
//! owner checks or restores only against a receipt, taken from the server (`offsite receipts`),
//! never from storage ([`fetch`]): the object is downloaded into an owner-only scratch directory
//! within the receipt's byte count, its size and digest must equal the receipt before anything is
//! decrypted, and the decrypted snapshot is handed to the ordinary `backup::restore`, which does all
//! the verification and the publication, or, for the monthly check, to `backup::check_restorable`
//! (the same checks, nothing published).
//!
//! - [`sigv4`] signs requests (AWS Signature Version 4, service `s3`, path- and virtual-host
//!   URLs, a hashed payload or `UNSIGNED-PAYLOAD`);
//! - [`s3`] is the small client (multipart upload, get, list) over the server's HTTP client;
//! - [`set`] writes and reads the tar; [`crypto`] wraps `age` and makes identities;
//! - [`upload`] is the nightly upload; [`fetch`] is the owner's check and restore.
//!
//! **Memory bound.** The upload never holds a whole backup: the set is read, tarred and encrypted
//! on a blocking thread into one bounded channel, and the async side keeps one multipart part in
//! memory (`offsite.part_bytes`, 8 MiB by default) plus at most one queued 64 KiB chunk. What else
//! is held is the set's own manifest: about 120 bytes per blob (12 MB at 100,000 blobs), walked one
//! entry at a time. [`Uploaded::max_buffered`] reports the observed maximum, and the memory tests
//! assert it stays at or under the part size.
//!
//! **Secrets.** Credentials come from environment variables or a file named in config; they are
//! never logged, never in an error message and never in `/metrics` or the health answer (see
//! `Credentials`' redacted `Debug` and the tests in `s3`/`tests/offsite.rs`).

pub mod crypto;
pub mod fetch;
pub mod s3;
pub mod set;
pub mod sigv4;
pub mod upload;

pub use fetch::{ProgressPolicy, Verdict, check, check_with_policy, restore, restore_with_policy};
pub use upload::{MAX_BUFFERED, Uploaded, blocking_jobs, hash_jobs, keygen, reset_blocking_jobs, run_nightly, upload};

use anyhow::ensure;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::db;

pub use crate::private_fs::Tree;

/// What one upload put in the bucket, recorded by the server. The owner's check and restore accept
/// an object only when its size and digest equal a receipt's (Astra R8-1: storage chooses neither).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Receipt {
    /// The object key, relative to the bucket.
    pub object: String,
    /// The ciphertext's length and lowercase hex SHA-256.
    pub bytes: u64,
    pub sha256: String,
    /// When the upload completed (ms since the epoch).
    #[serde(default)]
    pub uploaded_at_ms: i64,
}

impl Receipt {
    /// The command-line form the owner pastes into `offsite check` or `offsite restore`.
    pub fn flags(&self) -> String {
        format!("--object {} --bytes {} --sha256 {}", self.object, self.bytes, self.sha256)
    }

    /// The one shape a receipt has, wherever it comes from: typed in by the owner (checked before
    /// anything is fetched), recorded after an upload, or read back from `server_meta` (Astra R2-5).
    /// The object is a key this server generates - letters, digits, `.`, `_`, `-` and `/`, no empty,
    /// `.` or `..` segment, not starting with `-`, ending `.age`, at most 1024 bytes - so the
    /// `--object` flag it is printed into is safe to paste into a shell.
    pub fn validate(&self) -> anyhow::Result<()> {
        let key = &self.object;
        ensure!(
            key.len() <= 1024
                && key.ends_with(".age")
                && !key.starts_with('-')
                && key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
                && !key.split('/').any(|segment| segment.is_empty() || segment == "." || segment == ".."),
            "not an offsite backup object"
        );
        ensure!(self.bytes > 0, "the receipt's byte count must be positive");
        ensure!(
            self.sha256.len() == 64 && self.sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "the receipt's SHA-256 must be 64 lowercase hex digits"
        );
        ensure!(self.uploaded_at_ms >= 0, "the receipt's upload time is not a time");
        Ok(())
    }
}

/// The `server_meta` keys: the receipts (newest first, JSON), the last failed night's time and its
/// kind (no content, D-459), and when an object started being published (no content).
const RECEIPTS: &str = "offsite_receipts";
const PUBLISHING: &str = "offsite_publishing_since";
/// How long a publication holds off a purge. The completion is the only request that makes an object
/// visible: at most three tries of 120 s each, and the upload gives up on it after
/// [`PUBLISH_DEADLINE`]. A marker older than this belongs to an upload that has finished or stopped
/// (a crash), so a purge then goes ahead.
const PUBLISH_HOLD_MS: i64 = 15 * 60_000;
/// How long the upload waits for its completion before it abandons it (and leaves the marker to age
/// out, since a completion that timed out on this side may still land).
pub(crate) const PUBLISH_DEADLINE: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// A purge committed after the snapshot was taken: its object must never become visible (Astra
/// R2-2). The upload is abandoned and the next night uploads a newer snapshot.
#[derive(Debug)]
pub struct PurgeOvertook;

impl std::fmt::Display for PurgeOvertook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a purge committed after this snapshot was taken; the upload was abandoned before it completed")
    }
}

impl std::error::Error for PurgeOvertook {}

/// Right before an object is completed: in one IMMEDIATE transaction - so a purge's own IMMEDIATE
/// transaction is either wholly before or wholly after it - require that no purge committed since
/// the snapshot was taken (`generation`, its copy's counter), and record that an object is being
/// published. A purge that comes after refuses while the record is fresh ([`refuse_while_publishing`]),
/// so an object of a pre-purge snapshot can only become visible before the purge commits, never
/// after it (Astra R2-2).
pub(crate) fn begin_publish(conn: &mut Connection, generation: i64, now: i64) -> anyhow::Result<()> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if crate::backup::generation(&tx)? != generation {
        return Err(PurgeOvertook.into());
    }
    db::set_meta(&tx, PUBLISHING, &now.to_string())?;
    tx.commit()?;
    Ok(())
}

/// The completion was answered: the object is visible (or certainly will not be), so purges may go on.
pub(crate) fn end_publish(conn: &Connection) -> anyhow::Result<()> {
    conn.execute("DELETE FROM server_meta WHERE key = ?1", [PUBLISHING])?;
    Ok(())
}

/// Called by a purge inside its IMMEDIATE transaction, before it changes anything: refuse while an
/// object of an older snapshot is being published (Astra R2-2). A marker from the future or older
/// than [`PUBLISH_HOLD_MS`] does not hold a purge.
pub fn refuse_while_publishing(conn: &Connection, now: i64) -> anyhow::Result<()> {
    let since = db::meta(conn, PUBLISHING)?.and_then(|at| at.parse::<i64>().ok());
    if let Some(since) = since {
        anyhow::ensure!(
            !(since <= now && now - since < PUBLISH_HOLD_MS),
            "an offsite backup is being published right now; nothing was purged. Run the purge again in a few \
             minutes"
        );
    }
    Ok(())
}
const LAST_FAILURE: &str = "offsite_last_failure_at";
const LAST_FAILURE_KIND: &str = "offsite_last_failure_kind";
/// About a year of nightly uploads; a bucket's lifecycle rule has usually expired older objects.
pub const KEEP_RECEIPTS: usize = 400;

/// The recorded receipts, newest first: the one reader of them (health, `/metrics`, the CLI, the
/// probe and the next upload's record all come here). A value that does not parse, or any receipt
/// that is not [`Receipt::validate`]'s shape, is one fixed error - never "none", and never a field of
/// it (Astra R2-5: a restored or damaged value must not reach health or the copyable CLI output).
pub fn receipts(conn: &Connection) -> anyhow::Result<Vec<Receipt>> {
    match db::meta(conn, RECEIPTS)? {
        None => Ok(Vec::new()),
        Some(text) => {
            let damaged = || anyhow::anyhow!("the recorded offsite receipts are damaged");
            let list: Vec<Receipt> = serde_json::from_str(&text).map_err(|_| damaged())?;
            if list.iter().any(|receipt| receipt.validate().is_err()) {
                return Err(damaged());
            }
            Ok(list)
        }
    }
}

/// Add a completed upload's receipt, in one transaction (a reader never sees half of it).
pub fn record_upload(conn: &mut Connection, receipt: &Receipt) -> anyhow::Result<()> {
    // IMMEDIATE, not DEFERRED (L2): the transaction writes, and in WAL mode a commit by the server's
    // writer between a deferred read and its upgrade returns SQLITE_BUSY_SNAPSHOT, which
    // `busy_timeout` does not retry - the upload completed and its receipt would be lost.
    receipt.validate()?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut list = receipts(&tx)?;
    list.insert(0, receipt.clone());
    list.truncate(KEEP_RECEIPTS);
    db::set_meta(&tx, RECEIPTS, &serde_json::to_string(&list)?)?;
    tx.commit()?;
    Ok(())
}

pub fn record_failure(conn: &mut Connection, at_ms: i64) -> anyhow::Result<()> {
    record_failure_kind(conn, at_ms, "upload")
}

/// D-459 (b): the recorded failure was an old object that is missing or short, not tonight's upload.
pub fn record_old_copy_failure(conn: &mut Connection, at_ms: i64) -> anyhow::Result<()> {
    record_failure_kind(conn, at_ms, "old_copy")
}

/// D-459 (b)/M2: the night's upload succeeded, but the probe of an older copy could not get an
/// answer. A transport or storage failure, not evidence that the copy is gone.
pub fn record_old_copy_check_failure(conn: &mut Connection, at_ms: i64) -> anyhow::Result<()> {
    record_failure_kind(conn, at_ms, "old_copy_check")
}

/// Write the failure time and its kind in one IMMEDIATE transaction: a crash or a concurrent
/// `/admin/health` read must never see tonight's time paired with the previous night's kind (L2).
fn record_failure_kind(conn: &mut Connection, at_ms: i64, kind: &str) -> anyhow::Result<()> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    db::set_meta(&tx, LAST_FAILURE, &at_ms.to_string())?;
    db::set_meta(&tx, LAST_FAILURE_KIND, kind)?;
    tx.commit()?;
    Ok(())
}

/// The times `/admin/health` and `/metrics` report, from one place: the newest receipt's upload time
/// and the last recorded failure. The gauges used to come from in-process atomics, so they read 0
/// after a restart while health knew the real answer (L3).
pub fn recorded_times(conn: &Connection) -> (Option<i64>, Option<i64>) {
    let success = receipts(conn).ok().and_then(|list| list.first().map(|receipt| receipt.uploaded_at_ms));
    let failure = db::meta(conn, LAST_FAILURE).ok().flatten().and_then(|at| at.parse::<i64>().ok());
    (success, failure)
}

/// The offsite part of `GET /admin/health`: the public half of the configuration and the last
/// upload's receipt digest, from the database the handler already holds. Never a credential, and no
/// routing value (endpoint, bucket, prefix, object key) in case one carries a pasted secret.
pub fn health(o: &crate::config::Offsite, conn: &Connection) -> serde_json::Value {
    let recipient = crypto::recipient(&o.recipient).ok().map(|recipient| recipient.to_string());
    // One read of the receipts answers both the newest success and whether they are readable (L6).
    let receipts = receipts(conn);
    let newest = receipts.as_ref().ok().and_then(|list| list.first());
    let last_failure_at = db::meta(conn, LAST_FAILURE).ok().flatten().and_then(|at| at.parse::<i64>().ok());
    let last_failure_kind = db::meta(conn, LAST_FAILURE_KIND).ok().flatten();
    serde_json::json!({
        "configured": o.configured(),
        "recipient": if o.configured() { recipient } else { None },
        "path_style": o.path_style,
        "part_bytes": o.part_size().min(MAX_BUFFERED),
        "last_success_at": newest.map(|receipt| receipt.uploaded_at_ms),
        "last_failure_at": last_failure_at,
        // A fixed phrase per recorded kind, never a stored message (D-424: no untrusted text).
        "last_failure": last_failure_at.map(|_| match last_failure_kind.as_deref() {
            Some("old_copy") => "an older offsite copy is missing or short",
            Some("old_copy_check") => "checking an older offsite copy failed",
            _ => "an offsite upload failed",
        }),
        "last_upload": newest.map(|receipt| serde_json::json!({"bytes": receipt.bytes, "sha256": receipt.sha256})),
        "receipts_readable": receipts.is_ok(),
    })
}

/// The object key for one upload attempt: `<prefix>/<server>/<UTC date>-<backup id>-<attempt>.age`.
pub fn object_key(
    o: &crate::config::Offsite,
    server: &str,
    created_at_ms: i64,
    backup_id: &str,
    attempt: &str,
) -> String {
    let prefix = o.prefix.trim_matches('/');
    let day = chorus_core::front::civil_date(created_at_ms.div_euclid(86_400_000));
    // D-459 (a): with no prefix the object sits at the bucket root; a leading `/` is not part of a
    // key, and the listing that proves the completion would never match `"/<server>/..."`.
    if prefix.is_empty() {
        format!("{server}/{day}-{backup_id}-{attempt}.age")
    } else {
        format!("{prefix}/{server}/{day}-{backup_id}-{attempt}.age")
    }
}

/// Escape Unicode control characters in an S3 object key before printing it to a terminal, so a
/// hostile listing cannot inject extra lines or terminal escape sequences.
pub fn format_listed_key(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    for ch in key.chars() {
        if ch.is_control() {
            for escaped in ch.escape_default() {
                out.push(escaped);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receipt(n: u64) -> Receipt {
        Receipt {
            object: format!("chorus/s/2026-11-22-a-{n}.age"),
            bytes: n,
            sha256: "a".repeat(64),
            uploaded_at_ms: n as i64,
        }
    }

    fn migrated() -> Connection {
        let mut conn = db::open_memory().unwrap();
        db::migrate(&mut conn).unwrap();
        conn
    }

    #[test]
    fn receipts_are_kept_newest_first_and_bounded() {
        let mut conn = migrated();
        assert!(receipts(&conn).unwrap().is_empty());
        for n in 1..=(KEEP_RECEIPTS as u64 + 2) {
            record_upload(&mut conn, &receipt(n)).unwrap();
        }
        let list = receipts(&conn).unwrap();
        assert_eq!(list.len(), KEEP_RECEIPTS);
        assert_eq!(list[0], receipt(KEEP_RECEIPTS as u64 + 2));
        assert_eq!(list.last().unwrap(), &receipt(3));

        db::set_meta(&conn, RECEIPTS, "{").unwrap();
        assert!(receipts(&conn).is_err(), "an unreadable value is an error, not an empty list");
        assert!(record_upload(&mut conn, &receipt(1)).is_err(), "and is never silently replaced");
        assert_eq!(db::meta(&conn, RECEIPTS).unwrap().as_deref(), Some("{"));
    }

    #[test]
    fn health_omits_routing_values_and_reports_the_newest_receipt() {
        let marker = "synthetic-health-routing-marker";
        let mut cfg = crate::config::Config::default();
        cfg.offsite.endpoint = format!("https://storage.example/{marker}");
        cfg.offsite.bucket = marker.into();
        cfg.offsite.prefix = marker.into();
        cfg.offsite.recipient = crypto::keygen().1;
        let mut conn = migrated();
        assert_eq!(health(&cfg.offsite, &conn)["last_success_at"], serde_json::Value::Null);
        let newest = Receipt { object: format!("{marker}/s/2026-11-22-a-7.age"), ..receipt(7) };
        record_upload(&mut conn, &receipt(5)).unwrap();
        record_upload(&mut conn, &newest).unwrap();
        record_failure(&mut conn, 9).unwrap();
        let health = health(&cfg.offsite, &conn);
        assert_eq!(health["last_success_at"], 7);
        assert_eq!(health["last_upload"]["bytes"], 7);
        assert_eq!(health["last_failure_at"], 9);
        assert_eq!(health["receipts_readable"], true);
        assert!(!health.to_string().contains(marker), "{health}");
    }

    /// Astra R2-5: a stored receipt list that parses but holds a marker in the digest, or an object
    /// name that is not shell-safe, reaches neither health nor the CLI: health says the receipts are
    /// unreadable and reports no upload, and the reader returns one fixed error.
    #[test]
    fn a_damaged_stored_receipt_reaches_neither_health_nor_the_cli() {
        let marker = "synthetic-receipt-marker";
        let mut cfg = crate::config::Config::default();
        cfg.offsite.endpoint = "https://storage.example".into();
        cfg.offsite.bucket = "b".into();
        cfg.offsite.recipient = crypto::keygen().1;
        for stored in [
            serde_json::json!([{"object": "chorus/s/x.age", "bytes": 5, "sha256": marker, "uploaded_at_ms": 7}]),
            serde_json::json!([{"object": format!("chorus/$(echo {marker})/x.age"), "bytes": 5,
                                "sha256": "a".repeat(64), "uploaded_at_ms": 7}]),
            serde_json::json!([{"object": "chorus/s/x.age", "bytes": 5, "sha256": "a".repeat(64), "uploaded_at_ms": 7},
                               {"object": "chorus/s/y.age; rm -rf ~", "bytes": 5, "sha256": "a".repeat(64)}]),
        ] {
            let conn = migrated();
            db::set_meta(&conn, RECEIPTS, &stored.to_string()).unwrap();
            let error = receipts(&conn).unwrap_err().to_string();
            assert_eq!(error, "the recorded offsite receipts are damaged");
            let health = health(&cfg.offsite, &conn);
            assert_eq!(health["receipts_readable"], false, "{health}");
            assert_eq!(health["last_upload"], serde_json::Value::Null, "{health}");
            assert_eq!(health["last_success_at"], serde_json::Value::Null, "{health}");
            assert!(!health.to_string().contains(marker), "{health}");
        }
    }

    #[test]
    fn a_typed_receipt_is_checked_before_anything_is_fetched() {
        assert!(receipt(1).validate().is_ok());
        for bad in [
            Receipt { object: "chorus/s/x.json".into(), ..receipt(1) },
            Receipt { object: "chorus/s/x\n.age".into(), ..receipt(1) },
            Receipt { object: "chorus/$(id)/x.age".into(), ..receipt(1) },
            Receipt { object: "chorus/s x.age".into(), ..receipt(1) },
            Receipt { object: "-chorus/x.age".into(), ..receipt(1) },
            Receipt { object: "chorus/../x.age".into(), ..receipt(1) },
            Receipt { uploaded_at_ms: -1, ..receipt(1) },
            Receipt { bytes: 0, ..receipt(1) },
            Receipt { sha256: "A".repeat(64), ..receipt(1) },
            Receipt { sha256: "a".repeat(63), ..receipt(1) },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
        assert_eq!(
            receipt(3).flags(),
            format!("--object chorus/s/2026-11-22-a-3.age --bytes 3 --sha256 {}", "a".repeat(64))
        );
    }

    #[test]
    fn format_listed_key_escapes_control_characters() {
        let hostile = "chorus/srv/2026-11-22-a\nfake-line\r\x1b[31m\u{0085}\t.age";
        let formatted = format_listed_key(hostile);
        assert!(!formatted.chars().any(char::is_control), "{formatted:?}");
        assert!(formatted.contains("\\n"));
        assert!(formatted.contains("\\r"));
        assert!(formatted.contains("\\u{1b}"));
        assert!(formatted.contains("\\t"));
        assert_eq!(format_listed_key("chorus/srv/2026-11-22-abc.age"), "chorus/srv/2026-11-22-abc.age");
    }
}
