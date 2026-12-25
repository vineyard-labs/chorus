//! Content-addressed, resumable blobs (API.md §5).

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::app::{AppState, Shared, WorkLane};
use crate::{auth, now_ms};

const CHUNK_MAX: usize = 4 * 1024 * 1024;
/// Bytes read per frame of a download body. A download's memory is this plus one buffer.
const STREAM_CHUNK: usize = 256 * 1024;

#[derive(Debug)]
pub struct BlobError(StatusCode, &'static str);

impl IntoResponse for BlobError {
    fn into_response(self) -> Response {
        // `retry` tells a client whether waiting could help. A quota (D-167) is 507 Insufficient
        // Storage — the one 5xx that will not clear itself, so a client that honours `retry`
        // reports it instead of looping; everything else keeps the old rule.
        // 429 is "too many for now": the one 4xx that is retryable by definition (an account's open
        // uploads are capped, D-167 finding 5). 507 is the opposite - no amount of waiting frees it.
        let retry = (self.0.is_server_error() && self.0 != StatusCode::INSUFFICIENT_STORAGE)
            || self.0 == StatusCode::TOO_MANY_REQUESTS;
        // a person reads this one under a file that could not be sent (Sync issues)
        let message = if self.1 == UPGRADE { chorus_core::sync::UPGRADE_LEVEL_TEXT } else { self.1 };
        (self.0, axum::Json(json!({"error": {"code": self.1, "message": message, "retry": retry}}))).into_response()
    }
}

fn bad(reason: &'static str) -> BlobError {
    BlobError(StatusCode::BAD_REQUEST, reason)
}

fn internal(e: impl std::fmt::Display) -> BlobError {
    tracing::error!(error = %e, "blob store error");
    BlobError(StatusCode::INTERNAL_SERVER_ERROR, "internal")
}

/// D-167: a suspended account writes nothing; the client sets the file aside until a resume.
fn suspended() -> BlobError {
    BlobError(StatusCode::FORBIDDEN, "suspended")
}

/// The code of [`upgrade_required`].
const UPGRADE: &str = "upgrade_required";

/// ENCRYPTION §9.1 (D-487), IDENTITY §11.2: a device below its account's version gate writes nothing,
/// files included; the client keeps the file queued and sends it once it is updated.
fn upgrade_required() -> BlobError {
    BlobError(StatusCode::FORBIDDEN, UPGRADE)
}

/// Whether this device may send a file now (`accounts::write_bar`, the one answer).
fn may_upload(conn: &rusqlite::Connection, me: &auth::Authed) -> Result<(), BlobError> {
    match crate::accounts::write_bar(conn, &me.account_id, Some(&me.device_id)).map_err(internal)? {
        None => Ok(()),
        Some(crate::accounts::Bar::Suspended) => Err(suspended()),
        Some(crate::accounts::Bar::UpgradeRequired(_)) => Err(upgrade_required()),
    }
}

/// The account's file quota is full (D-167). 507 is the HTTP answer for "no room for this"; the
/// response marks it not retryable, because waiting will not free anything.
fn quota() -> BlobError {
    BlobError(StatusCode::INSUFFICIENT_STORAGE, "quota")
}

fn authenticate(s: &AppState, conn: &rusqlite::Connection, h: &HeaderMap) -> Result<auth::Authed, BlobError> {
    let token = auth::bearer(h).ok_or(BlobError(StatusCode::UNAUTHORIZED, "unauthenticated"))?;
    auth::authenticate(conn, token, now_ms(), s.cfg.limits.session_days as i64 * 86_400_000)
        .map_err(|_| BlobError(StatusCode::UNAUTHORIZED, "unauthenticated"))
}

/// A blob name: a lowercase sha256 hex digest.
pub(crate) fn valid_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn path(s: &AppState, hash: &str) -> Result<PathBuf, BlobError> {
    if !valid_hash(hash) {
        return Err(bad("invalid_hash"));
    }
    Ok(sharded(&s.cfg.blob_dir(), hash))
}

#[derive(Clone)]
struct Row {
    size: u64,
    mime: String,
    uploader: String,
    complete: bool,
}

/// Where a blob's file lives under a blob directory (`ab/cd/abcd…`); `hash` is a [`valid_hash`].
pub(crate) fn sharded(root: &std::path::Path, hash: &str) -> PathBuf {
    let (first, second) = blob_shards(hash);
    root.join(first).join(second).join(hash)
}

/// Directory components of a validated blob hash, for callers operating on directory handles.
pub(crate) fn blob_shards(hash: &str) -> (&str, &str) {
    (&hash[..2], &hash[2..4])
}

/// How long an upload may sit unfinished before the server gives up on it: its declared bytes stop
/// counting against the account's quota and its `.part` file goes. A week — the restore window — is
/// long enough for an interrupted phone upload to resume and short enough that abandoned chunks
/// cannot hold a quota for ever (D-167 finding 4).
pub const UPLOAD_TTL_MS: i64 = 7 * 86_400_000;

/// Unfinished uploads one account may have open at once. Each is a row, a shard directory and a
/// `.part` file, and holds its declared bytes against the quota, so an account cannot open millions
/// of tiny ones and fill the inode table and the log (D-167 finding 5). Past it a new upload is
/// refused `429 too_many_uploads`, which clients retry once one finishes or is dropped.
pub const MAX_OPEN_UPLOADS: i64 = 16;

/// Where the last expiry sweep stopped, as `(stored_at, hash, account_id)`: a row whose part cannot
/// be removed must not sit at the head of every sweep and starve the rows behind it (D1 review,
/// finding 4). The sweep continues after the cursor and starts over after a short page; a restart
/// begins at the start, which costs one extra pass over the oldest rows.
static EXPIRY_CURSOR: std::sync::Mutex<Option<(i64, String, String)>> = std::sync::Mutex::new(None);
static CLEANUP_CURSOR: std::sync::Mutex<Option<(i64, String, String, String)>> = std::sync::Mutex::new(None);

/// Hashes whose abandoned `.part` could not be removed yet, so the warning is logged once per file
/// rather than every sweep (the sweep retries them each time and keeps their rows).
static UNREMOVED: std::sync::Mutex<Option<std::collections::HashSet<String>>> = std::sync::Mutex::new(None);

fn note_unremoved(hash: &str, error: &std::io::Error) {
    let mut seen = UNREMOVED.lock().unwrap_or_else(|e| e.into_inner());
    if seen.get_or_insert_with(Default::default).insert(hash.to_string()) {
        tracing::warn!(blob = %hash, error = %error, "upload expiry: the part file cannot be removed yet; keeping its row for the next sweep");
    }
}

fn unremoved_gone(hash: &str) {
    if let Ok(mut seen) = UNREMOVED.lock()
        && let Some(set) = seen.as_mut()
    {
        set.remove(hash);
    }
}

/// Per-server cursor state for background upload expiry and cleanup sweeps, so concurrent test
/// servers do not race on process-global cursors.
#[derive(Default)]
pub struct SweepState {
    expiry: std::sync::Mutex<Option<(i64, String, String)>>,
    cleanup: std::sync::Mutex<Option<(i64, String, String, String)>>,
}

/// Drop uploads that were started and abandoned: their rows and their part files, so their declared
/// bytes stop holding quota. An upload whose complete file is already in place (a crash after the
/// verified rename, before SQLite was updated) is finished instead of dropped. At most `EXPIRY_MAX`
/// per call, so the writer is taken for a moment rather than for a cleanup storm.
pub fn expire_uploads(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    now: i64,
    max_age_ms: i64,
    open: &std::sync::Mutex<std::collections::HashSet<(String, String)>>,
) -> anyhow::Result<usize> {
    expire_uploads_cursors(conn, cfg, now, max_age_ms, open, &EXPIRY_CURSOR, &CLEANUP_CURSOR)
}

/// Same as [`expire_uploads`], with caller-owned cursor state.
pub fn expire_uploads_with(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    now: i64,
    max_age_ms: i64,
    open: &std::sync::Mutex<std::collections::HashSet<(String, String)>>,
    sweep: &SweepState,
) -> anyhow::Result<usize> {
    expire_uploads_cursors(conn, cfg, now, max_age_ms, open, &sweep.expiry, &sweep.cleanup)
}

fn expire_uploads_cursors(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    now: i64,
    max_age_ms: i64,
    open: &std::sync::Mutex<std::collections::HashSet<(String, String)>>,
    expiry_cursor: &std::sync::Mutex<Option<(i64, String, String)>>,
    cleanup_cursor: &std::sync::Mutex<Option<(i64, String, String, String)>>,
) -> anyhow::Result<usize> {
    const EXPIRY_MAX: usize = 200;
    // Non-blocking shared lock: `run_notifier` calls us while holding `db.write`, so we must never
    // block behind an exclusive purge lock (which acquires SQLite IMMEDIATE after the lock).
    let Some(_purge_guard) = UploadPurgeGuard::try_shared(cfg)? else {
        return Ok(0);
    };
    repair_orphan_promotions(conn, cfg, open).map_err(|e| anyhow::anyhow!("blob expiry: {}", e.1))?;
    sweep_cleanup_cursor(conn, cfg, open, EXPIRY_MAX, cleanup_cursor)?;
    let cutoff = now.saturating_sub(max_age_ms);
    let after = expiry_cursor.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut st = conn.prepare_cached(
        "SELECT hash, account_id, stored_at FROM blob_upload
         WHERE stored_at < ?1 AND (?2 = 0 OR (stored_at, hash, account_id) > (?3, ?4, ?5))
         ORDER BY stored_at, hash, account_id LIMIT ?6",
    )?;
    struct ExpiredRow {
        hash: String,
        account: String,
        stored_at: i64,
    }
    let page: Vec<ExpiredRow> = st
        .query_map(
            params![
                cutoff,
                after.is_some() as i64,
                after.as_ref().map(|a| a.0).unwrap_or(0),
                after.as_ref().map(|a| a.1.clone()).unwrap_or_default(),
                after.as_ref().map(|a| a.2.clone()).unwrap_or_default(),
                EXPIRY_MAX as i64
            ],
            |r| Ok(ExpiredRow { hash: r.get(0)?, account: r.get(1)?, stored_at: r.get(2)? }),
        )?
        .collect::<Result<_, _>>()?;
    // The cursor moves past every row fetched, open ones included. A page of uploads in flight (or
    // of stuck rows) must not reset it to the start, or the rows behind it are never reached (second
    // review of the D1 range, finding 2). A short page is the end of the pass.
    let next = if page.len() < EXPIRY_MAX {
        None
    } else {
        page.last().map(|r| (r.stored_at, r.hash.clone(), r.account.clone()))
    };
    // a request already writing one of these is finishing or dropping it itself: sweeping its part
    // out from under the hash of a HEAD or a final PUT would earn a 500
    let stale: Vec<ExpiredRow> = page
        .into_iter()
        .filter(|r| {
            let open = open.lock().unwrap_or_else(|e| e.into_inner());
            !open.contains(&(r.hash.clone(), r.account.clone()))
        })
        .collect();
    for row in &stale {
        let (hash, account) = (&row.hash, &row.account);
        // ONE probe decides what this upload is: an unreadable path is never "nothing to recover",
        // so the row, its attribution and its files stay for the next sweep (`ProbeError`).
        let probe = match probe_upload(conn, cfg, hash, account) {
            Ok(Some(probe)) => probe,
            Ok(None) => continue,
            Err(ProbeError::Unreadable(e)) => {
                tracing::warn!(blob = %hash, error = %e, "upload expiry: a path cannot be inspected yet; keeping its row for the next sweep");
                continue;
            }
            Err(ProbeError::Db(e)) => return Err(e.into()),
        };
        recover_upload(conn, cfg, open, &probe, now).map_err(|e| anyhow::anyhow!("blob expiry: {}", e.1))?;
    }
    *expiry_cursor.lock().unwrap_or_else(|e| e.into_inner()) = next;
    Ok(stale.len())
}

/// Resolve one probed upload with no client waiting: finish it if its bytes are durable, retire it
/// if nothing is recoverable, and defer (touch nothing) when operator policy refuses the grant or an
/// error makes the bytes unreadable. Shared by the expiry sweep and startup recovery, so an upload
/// the server crashed on is resolved the same way as one a client abandoned (round 6).
fn recover_upload(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    open: &std::sync::Mutex<std::collections::HashSet<(String, String)>>,
    probe: &UploadProbe,
    now: i64,
) -> Result<(), BlobError> {
    match probe.recovery() {
        // The whole file is at the destination under this account's attribution: finish the grant.
        // Suspension and a lowered quota defer it without dropping the bytes. A filesystem error
        // here (a directory the service may not write in) keeps the row and its bytes and is
        // retried: it must never stop the server from starting or stall the sweep (D1 round 7
        // finding 5).
        Recovery::FinishRename => {
            // a database error is not a refused rename: it propagates, so a corrupt or busy
            // database is never mistaken for "try again next sweep" (round 3 finding 14)
            recover_renamed(conn, cfg, &probe.hash, &probe.account, probe.size, &probe.mime, probe.legacy, None, now)?;
        }
        // A complete part is a finished upload waiting for its grant, whatever its stored state
        // says (round 6, Hydrogen finding 1): an expired upload with every byte on disk is finished
        // after a resume - never deleted for being late, suspended or over quota.
        Recovery::Verify { part } => {
            if crate::accounts::suspended(conn, &probe.account).map_err(internal)? {
                return Ok(());
            }
            // The cheap "would its grant fit at all" before reading the file: a parked upload under
            // a quota that still refuses it is skipped without hashing up to 100 MB every minute
            // and at every start (D1 round 7 finding 6). Its state is NOT trusted instead of the
            // hash: a crash can leave a `verified` row with a stale destination and a part that no
            // longer matches (`a_drop_removes_the_attribution_before_it_unlinks`), and only the
            // hash can tell.
            if !crate::accounts::fits_uploading(conn, cfg, &probe.account, probe.size, Some(&probe.hash))
                .map_err(internal)?
            {
                return Ok(());
            }
            let matches = match file_matches(&part, &probe.hash) {
                Ok(m) => m,
                // The part vanished or cannot be read: keep the row and retry next sweep.
                Err(_) => return Ok(()),
            };
            if !matches {
                drop_upload(conn, probe)?;
                return Ok(());
            }
            let settled = finish_verified(
                conn,
                cfg,
                open,
                &probe.hash,
                &probe.account,
                probe.size,
                &probe.mime,
                &part,
                probe.legacy,
                now,
            );
            match settled {
                // the filesystem refused it: the bytes and the row stay for the next sweep
                Ok(FinishOutcome::RenameRefused) => tracing::warn!(
                    blob = %probe.hash,
                    "recovery: the rename is refused for now; kept for the next sweep"
                ),
                Ok(_) => {}
                // a database error propagates (round 3 finding 14)
                Err(e) => return Err(e),
            }
        }
        // Partly received, or nothing on disk: an abandoned upload. Its part goes, the row stops
        // holding quota, and any destination it attributed is recorded before it goes.
        Recovery::Receive { .. } | Recovery::Retire => {
            drop_upload(conn, probe)?;
        }
    }
    Ok(())
}

/// Where an account's unfinished upload of `hash` lives: `<hash>.<account>.part` beside the file.
/// Per account, because two accounts may be sending the same bytes at once (D1 review, finding 3).
pub(crate) fn part_for(dest: &std::path::Path, account: &str) -> PathBuf {
    dest.with_extension(format!("{account}.part"))
}

/// Every on-disk part path an upload row may own: `<hash>.<account>.part`, plus `<hash>.part` for a
/// pre-0030 legacy row (R5 Group B, Astra #9).
pub(crate) fn all_part_paths(dest: &std::path::Path, account: &str, legacy: bool) -> Vec<PathBuf> {
    let mut paths = vec![part_for(dest, account)];
    if legacy {
        paths.push(dest.with_extension("part"));
    }
    paths
}

/// Result of inspecting an on-disk blob/part path without collapsing I/O errors to 0 (Astra #9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PartState {
    Missing,
    Present(u64),
}

fn probe_file(path: &std::path::Path) -> std::io::Result<PartState> {
    match fs::metadata(path) {
        Ok(m) if m.is_file() => Ok(PartState::Present(m.len())),
        Ok(_) => Err(std::io::Error::other("blob path is not a regular file")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(PartState::Missing),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
std::thread_local! {
    /// Deterministic fault injection for legacy `<hash>.part` -> `<hash>.<account>.part` adoption
    /// rename so fallback cleanup is tested identically on Windows and POSIX/Linux (Astra #10).
    static FAIL_LEGACY_ADOPT_RENAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// How many adoption renames were attempted, so a test can prove its injection was reached
    /// (round 6, Opus nit N1).
    static LEGACY_ADOPT_ATTEMPTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Deterministic "this file will not unlink yet" for the drop path, so the crash window between
    /// deleting an attribution and unlinking its file is tested identically on both platforms.
    static FAIL_DROP_UNLINK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Deterministic failure of the finish rename (D1 round 7 finding 4's takeover case).
    static FAIL_FINISH_RENAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// How many whole-file hashes a test's code path took (D1 round 7 finding 6).
    static HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The single filesystem step that turns a verified part into the stored file (a test can make it
/// fail, as a read-only shard directory or a sharing violation does).
fn finish_rename(part: &std::path::Path, dest: &std::path::Path) -> std::io::Result<()> {
    #[cfg(test)]
    if FAIL_FINISH_RENAME.with(std::cell::Cell::get) {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "injected finish rename failure"));
    }
    fs::rename(part, dest)
}

/// Delete one account's rename attribution. When no `blob` row owns the destination, record the
/// destination file for removal in the same transaction (D1 round 7 finding 4): a promotion with no
/// `blob` row is the only record of the file at `<hash>`, and deleting it alone leaves bytes no
/// sweep, backup or purge can find. The sweep's own ownership check keeps a file another account's
/// promotion still owns. True when a row was removed.
fn forget_promotion(
    tx: &rusqlite::Connection,
    hash: &str,
    account: &str,
    dest: &std::path::Path,
) -> rusqlite::Result<bool> {
    let n = tx.execute("DELETE FROM blob_promotion WHERE hash = ?1 AND account_id = ?2", params![hash, account])?;
    if n > 0 {
        let stored: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM blob WHERE hash = ?1)", [hash], |r| r.get(0))?;
        if !stored {
            remember_cleanup(tx, hash, account, dest)?;
        }
    }
    Ok(n > 0)
}

/// May the file at `<hash>` be removed now? The ONE answer to that question (D-443; D-456; D1
/// round 7 finding 2), read by every site that would unlink a destination: the purge's file phase,
/// an upload being dropped, the orphan-promotion repair and the cleanup sweep.
///
/// 1. **Content.** A stored file (`blob` row) that a live op still names stays: projections are not
///    consulted, so it holds before a rebuild. A destination with no `blob` row is not a stored
///    file - nothing can serve or name it - so an op that mentions its hash does not keep it.
/// 2. **Accounts.** A file an account other than the `going` ones still claims stays: it uploaded
///    the stored file, proved it holds it, has an upload in progress, or owns the destination's
///    rename. `going` is the accounts whose records are being erased (a purge's authors, the
///    account whose upload is being dropped or repaired).
pub(crate) fn destination_may_go(
    conn: &rusqlite::Connection,
    hash: &str,
    going: &[String],
    named: Option<&std::collections::HashSet<String>>,
) -> rusqlite::Result<bool> {
    let live = match named {
        Some(set) => set.contains(hash),
        None => conn.query_row(
            &format!(
                "SELECT EXISTS (SELECT 1 FROM op o WHERE NOT {} AND instr(o.payload, ?1) > 0)",
                crate::data_locations::is_purged_sql("o")
            ),
            params![hash],
            |r| r.get::<_, bool>(0),
        )?,
    };
    if live && conn.query_row("SELECT EXISTS(SELECT 1 FROM blob WHERE hash = ?1)", [hash], |r| r.get::<_, bool>(0))? {
        return Ok(false);
    }
    // `?1` is the hash; every going account is one more parameter, used in each clause. With no
    // going account nothing is erased, so nothing narrows the claim set: ANY live claim keeps the
    // file (an empty `going` used to mean "delete regardless", losing a survivor's bytes).
    let marks: Vec<String> = (0..going.len()).map(|i| format!("?{}", i + 2)).collect();
    let list = marks.join(",");
    let not_in = if going.is_empty() { "IS NOT NULL".to_string() } else { format!("NOT IN ({list})") };
    let claimed: bool = conn.query_row(
        &format!(
            "SELECT EXISTS (SELECT 1 FROM blob b WHERE b.hash = ?1 AND b.uploaded_by {not_in}
                              AND EXISTS (SELECT 1 FROM account a WHERE a.id = b.uploaded_by))
                 OR EXISTS (SELECT 1 FROM blob_holder h WHERE h.hash = ?1 AND h.account_id {not_in}
                              AND h.is_complete AND EXISTS (SELECT 1 FROM account a WHERE a.id = h.account_id))
                 OR EXISTS (SELECT 1 FROM blob_upload u WHERE u.hash = ?1 AND u.account_id {not_in})
                 OR EXISTS (SELECT 1 FROM blob_promotion p WHERE p.hash = ?1 AND p.account_id {not_in})"
        ),
        rusqlite::params_from_iter(
            std::iter::once(&hash as &dyn rusqlite::ToSql).chain(going.iter().map(|a| a as &dyn rusqlite::ToSql)),
        ),
        |r| r.get(0),
    )?;
    Ok(!claimed)
}

/// Every hash a live op still names, from ONE pass over the log (D1 round 7 finding 9). A purge
/// asks this once and hands the set to [`destination_may_go`] for its whole file phase, instead of
/// the rule scanning every op payload once per candidate hash under the exclusive lock.
pub(crate) fn named_hashes(conn: &rusqlite::Connection) -> rusqlite::Result<std::collections::HashSet<String>> {
    let mut st = conn.prepare_cached(&format!(
        "SELECT DISTINCT je.value FROM op o, json_each(o.payload) je
         WHERE NOT {} AND json_valid(o.payload)
           AND je.key IN ('blob_hash', 'thumb_blob_hash', 'avatar_blob', 'banner_blob')
           AND typeof(je.value) = 'text' AND length(je.value) BETWEEN 1 AND 128",
        crate::data_locations::is_purged_sql("o")
    ))?;
    let rows = st.query_map([], |r| r.get::<_, String>(0))?;
    rows.collect()
}

/// Hand a stored file whose uploader is one of the `going` accounts to an account that still claims
/// it (D1 round 7 N6): a surviving complete holder first, then a surviving upload in progress, then
/// a surviving rename attribution. Without this a kept file names a deleted account for ever and
/// nothing may name it (`may_name` reads the uploader). Only a DELETED uploader is re-attributed
/// (round 3 finding 5): a Message or Op purge leaves a living account's ownership alone, matching
/// D-456's "no stored file names a deleted account". Nothing happens when no survivor claims it
/// (then the file was not kept) or when the uploader is not going.
pub(crate) fn reattribute_uploader(conn: &rusqlite::Connection, hash: &str, going: &[String]) -> rusqlite::Result<()> {
    if going.is_empty() {
        return Ok(());
    }
    let marks: Vec<String> = (0..going.len()).map(|i| format!("?{}", i + 2)).collect();
    let list = marks.join(",");
    let next: Option<String> = conn
        .query_row(
            &format!(
                "SELECT account_id FROM (
                   SELECT h.account_id AS account_id, 0 AS kind FROM blob_holder h
                     WHERE h.hash = ?1 AND h.is_complete AND h.account_id NOT IN ({list})
                   UNION ALL
                   SELECT u.account_id, 1 FROM blob_upload u
                     WHERE u.hash = ?1 AND u.account_id NOT IN ({list})
                   UNION ALL
                   SELECT p.account_id, 2 FROM blob_promotion p
                     WHERE p.hash = ?1 AND p.account_id NOT IN ({list})
                 ) WHERE EXISTS (SELECT 1 FROM account a WHERE a.id = account_id)
                 ORDER BY kind, account_id LIMIT 1"
            ),
            rusqlite::params_from_iter(
                std::iter::once(&hash as &dyn rusqlite::ToSql).chain(going.iter().map(|a| a as &dyn rusqlite::ToSql)),
            ),
            |r| r.get(0),
        )
        .optional()?;
    // Round 4 finding 9b: no holder/upload/promotion survives, but a living account may still name
    // `hash` in a live op, attachment or member/channel avatar (`may_name` reads `can_read`, which
    // does not need a blob row). Hand the file to it so `blob.uploaded_by` never stays deleted.
    let next = match next {
        Some(next) => Some(next),
        None => conn
            .query_row(
                &format!(
                    "SELECT account_id FROM (
                       SELECT o.account_id AS account_id, 0 AS kind FROM op o
                         WHERE o.account_id NOT IN ({list}) AND NOT {}
                           AND instr(o.payload, ?1) > 0
                       UNION ALL
                       SELECT a.account_id, 1 FROM attachment a
                         WHERE (a.blob_hash = ?1 OR a.thumb_blob_hash = ?1) AND a.account_id NOT IN ({list})
                       UNION ALL
                       SELECT m.account_id, 2 FROM member m
                         WHERE (m.avatar_blob = ?1 OR m.banner_blob = ?1) AND m.deleted_at IS NULL
                           AND m.account_id NOT IN ({list})
                       UNION ALL
                       SELECT s.owner_account_id, 3 FROM channel c JOIN space s ON s.id = c.space_id
                         WHERE c.avatar_blob = ?1 AND s.owner_account_id NOT IN ({list})
                     ) WHERE EXISTS (SELECT 1 FROM account a WHERE a.id = account_id)
                     ORDER BY kind, account_id LIMIT 1",
                    crate::data_locations::is_purged_sql("o")
                ),
                rusqlite::params_from_iter(
                    std::iter::once(&hash as &dyn rusqlite::ToSql)
                        .chain(going.iter().map(|a| a as &dyn rusqlite::ToSql)),
                ),
                |r| r.get(0),
            )
            .optional()?,
    };
    if let Some(next) = next {
        // `?1` the hash, `?2` the new uploader, then the going accounts (`?3`…)
        let update_list: Vec<String> = (0..going.len()).map(|i| format!("?{}", i + 3)).collect();
        conn.execute(
            &format!(
                "UPDATE blob SET uploaded_by = ?2 WHERE hash = ?1 AND uploaded_by IN ({})
                   AND NOT EXISTS (SELECT 1 FROM account a WHERE a.id = blob.uploaded_by)",
                update_list.join(",")
            ),
            rusqlite::params_from_iter(
                std::iter::once(&hash as &dyn rusqlite::ToSql)
                    .chain(std::iter::once(&next as &dyn rusqlite::ToSql))
                    .chain(going.iter().map(|a| a as &dyn rusqlite::ToSql)),
            ),
        )?;
    }
    Ok(())
}

/// The unlink a drop performs (a test can make it fail, as a held handle or a permission does).
fn drop_unlink(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(test)]
    if FAIL_DROP_UNLINK.with(std::cell::Cell::get) {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "injected drop unlink failure"));
    }
    fs::remove_file(path)
}

fn adopt_legacy_rename(old: &std::path::Path, primary: &std::path::Path) -> std::io::Result<()> {
    #[cfg(test)]
    {
        LEGACY_ADOPT_ATTEMPTS.with(|c| c.set(c.get() + 1));
        if FAIL_LEGACY_ADOPT_RENAME.with(std::cell::Cell::get) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "injected legacy adoption rename failure",
            ));
        }
    }
    fs::rename(old, primary)
}

/// Resolve the active part path and its exact on-disk state for `(dest, account, legacy)`.
/// Distinguishes genuine `NotFound` from metadata/type errors (Astra #9) and adopts a pre-0030
/// `<hash>.part` on first touch without losing bytes when adoption rename fails.
fn resolve_upload_part(dest: &std::path::Path, account: &str, legacy: bool) -> std::io::Result<(PathBuf, PartState)> {
    let primary = part_for(dest, account);
    match probe_file(&primary)? {
        PartState::Present(len) => Ok((primary, PartState::Present(len))),
        PartState::Missing => {
            if !legacy {
                return Ok((primary, PartState::Missing));
            }
            let old = dest.with_extension("part");
            match probe_file(&old)? {
                PartState::Missing => Ok((primary, PartState::Missing)),
                PartState::Present(len) => match adopt_legacy_rename(&old, &primary) {
                    Ok(()) => Ok((primary, PartState::Present(len))),
                    Err(_) => Ok((old, PartState::Present(len))),
                },
            }
        }
    }
}

/// One account's upload of `hash`, probed: the row, the one on-disk part it owns, the shared
/// destination and the stored file. Every entry point — HEAD, PUT, settle, expiry, startup and
/// purge — reads this, and asks [`UploadProbe::recovery`] what to do (D-443, round 6). The three
/// copied "was there a crash after the rename?" checks are this one function.
struct UploadProbe {
    hash: String,
    account: String,
    size: u64,
    received: u64,
    mime: String,
    legacy: bool,
    /// The part path this row owns (a legacy `<hash>.part` is adopted here, once).
    part: PathBuf,
    part_state: PartState,
    /// The shared destination `<hash>` and what stands there.
    dest: PathBuf,
    dest_state: PartState,
    /// Whether a `blob` row for this hash is already stored.
    stored: bool,
    /// Whether THIS account's `blob_promotion` row attributes the destination (only it may finish
    /// that rename; another account's record is never observed beyond "not mine").
    attributed: bool,
}

/// Something went wrong while probing an upload. A filesystem error is **not** "nothing to
/// recover": every caller keeps the row, the attribution and the files and tries again (round 6,
/// Opus finding 2).
#[derive(Debug)]
enum ProbeError {
    Unreadable(std::io::Error),
    Db(rusqlite::Error),
}

impl From<rusqlite::Error> for ProbeError {
    fn from(e: rusqlite::Error) -> Self {
        ProbeError::Db(e)
    }
}

impl From<ProbeError> for BlobError {
    fn from(e: ProbeError) -> Self {
        match e {
            ProbeError::Unreadable(e) => internal(e),
            ProbeError::Db(e) => internal(e),
        }
    }
}

/// Probe one account's upload of `hash`: `None` when this account has no row, the probe otherwise.
/// Reads (and, for a legacy row, adopts) the part, the destination and the stored row.
fn probe_upload(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    hash: &str,
    account: &str,
) -> Result<Option<UploadProbe>, ProbeError> {
    let Some(row) = upload_row_raw(conn, hash, account)? else {
        return Ok(None);
    };
    let dest = sharded(&cfg.blob_dir(), hash);
    let (part, part_state) = resolve_upload_part(&dest, account, row.legacy).map_err(ProbeError::Unreadable)?;
    let dest_state = probe_file(&dest).map_err(ProbeError::Unreadable)?;
    let stored: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM blob WHERE hash = ?1)", [hash], |r| r.get(0))?;
    let attributed = promotion_owner_raw(conn, hash)?.as_deref() == Some(account);
    Ok(Some(UploadProbe {
        hash: hash.to_string(),
        account: account.to_string(),
        size: row.size,
        received: row.received,
        mime: row.mime,
        legacy: row.legacy,
        part,
        part_state,
        dest_state,
        stored,
        attributed,
        dest,
    }))
}

/// What recovery would do with a probed upload. The decision lives in one place so no route can
/// drift from another (round 6, Opus finding 2).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Recovery {
    /// Continue receiving at `offset` bytes (0 bytes on disk: the client may start over).
    Receive { offset: u64 },
    /// Every byte is in `part`: hash it and finish the upload.
    Verify { part: PathBuf },
    /// The whole file is already at the shared destination under this account's attribution: the
    /// rename happened and its grant did not (a crash, a suspension or a lowered quota).
    FinishRename,
    /// Nothing of this account's is recoverable: retire the row, its attribution and its files.
    Retire,
}

impl UploadProbe {
    fn recovery(&self) -> Recovery {
        let on_disk = match self.part_state {
            PartState::Present(len) => len.min(self.size),
            PartState::Missing => 0,
        };
        // The bytes are at the destination and the attribution says ours: a crash after the rename
        // (or a deferred grant). Never inferred from another account's record or a bare file.
        if self.attributed
            && !self.stored
            && self.size > 0
            && self.received >= self.size
            && self.part_state == PartState::Missing
            && matches!(self.dest_state, PartState::Present(len) if len == self.size)
        {
            return Recovery::FinishRename;
        }
        if self.size > 0 && on_disk >= self.size {
            return Recovery::Verify { part: self.part.clone() };
        }
        if on_disk == 0 {
            return Recovery::Retire;
        }
        Recovery::Receive { offset: on_disk }
    }

    /// Every file this upload can own: its part names, plus the shared destination when this
    /// account's attribution owns it and no `blob` row exists (a purge's inventory, round 6).
    fn owned_files(&self, dest: &std::path::Path) -> Vec<PathBuf> {
        owned_files(dest, &self.account, self.legacy, self.attributed, self.stored)
    }
}

/// [`UploadProbe::owned_files`] without a filesystem probe: the list of files an upload row can own,
/// from the row and the attribution alone. Purge inventories these even when a path cannot be
/// inspected - a file that will not answer `metadata` is still the account's file to remove.
fn owned_files(dest: &std::path::Path, account: &str, legacy: bool, attributed: bool, stored: bool) -> Vec<PathBuf> {
    let mut files = all_part_paths(dest, account, legacy);
    if attributed && !stored {
        files.push(dest.to_path_buf());
    }
    files
}

/// Every file one account's unfinished uploads can own, for a purge's cleanup inventory: the same
/// list every other entry point sees (round 6). Read from the rows, not the filesystem, so an
/// unreadable path can never stop a purge from removing the account.
pub(crate) fn upload_inventory(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    account: &str,
) -> anyhow::Result<Vec<(String, Vec<PathBuf>)>> {
    // Every hash this account's upload rows or rename attributions name: a promotion with no
    // `blob_upload` row (a crash left it, or a takeover failed) is still its destination's only
    // record (D1 round 7 finding 4).
    let rows: Vec<(String, bool)> = {
        let mut st = conn.prepare(
            "SELECT hash, max(legacy) FROM (
               SELECT hash, legacy FROM blob_upload WHERE account_id = ?1
               UNION ALL
               SELECT hash, 0 FROM blob_promotion WHERE account_id = ?1
             ) GROUP BY hash ORDER BY hash",
        )?;
        st.query_map([account], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)))?.collect::<Result<_, _>>()?
    };
    let mut out = Vec::new();
    for (hash, legacy) in rows {
        if !valid_hash(&hash) {
            continue;
        }
        let dest = sharded(&cfg.blob_dir(), &hash);
        let stored: bool =
            conn.query_row("SELECT EXISTS(SELECT 1 FROM blob WHERE hash = ?1)", [&hash], |r| r.get(0))?;
        let attributed = promotion_owner_raw(conn, &hash)?.as_deref() == Some(account);
        out.push((hash, owned_files(&dest, account, legacy, attributed, stored)));
    }
    Ok(out)
}

/// Drop this account's upload of a hash that was probed as bad bytes or as nothing recoverable.
///
/// The order is the crash-safety rule (round 6, Hydrogen finding 3): the attribution goes FIRST, in
/// the same commit that records every file for cleanup, then the files are unlinked, then the row
/// is deleted. A crash between any two steps therefore leaves either the row with no attribution
/// (a probe reads that as `Retire`, never as a finished rename) or a cleanup record the sweep
/// retries — never a stale destination promoted as verified bytes. A part that will not unlink
/// keeps the row (and so its quota reservation) for the next sweep, as before.
fn drop_upload(conn: &rusqlite::Connection, probe: &UploadProbe) -> Result<bool, BlobError> {
    let key = format!("{}:{}", probe.hash, probe.account);
    let mut files = probe.owned_files(&probe.dest);
    {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate).map_err(internal)?;
        // The shared destination is the one "may this stored file go" question, asked with this
        // account's records going: a file another account uploaded, holds or is promoting stays
        // (D-443, D-456; D1 round 7 finding 2). Parts are this upload's alone.
        let going = [probe.account.clone()];
        if probe.attributed && !probe.stored && !destination_may_go(&tx, &probe.hash, &going, None).map_err(internal)? {
            files.retain(|f| f != &probe.dest);
        }
        for file in &files {
            remember_cleanup(&tx, &probe.hash, &probe.account, file).map_err(internal)?;
        }
        forget_promotion(&tx, &probe.hash, &probe.account, &probe.dest).map_err(internal)?;
        tx.commit().map_err(internal)?;
    }
    let mut stuck = false;
    for file in &files {
        match drop_unlink(file) {
            Ok(()) => cleanup_done(conn, &probe.hash, &probe.account, file).map_err(internal)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                cleanup_done(conn, &probe.hash, &probe.account, file).map_err(internal)?
            }
            Err(e) => {
                note_unremoved(&key, &e);
                stuck = true;
            }
        }
    }
    if stuck {
        return Ok(false);
    }
    unremoved_gone(&key);
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate).map_err(internal)?;
    tx.execute("DELETE FROM blob_upload WHERE hash = ?1 AND account_id = ?2", params![probe.hash, probe.account])
        .map_err(internal)?;
    tx.commit().map_err(internal)?;
    Ok(true)
}

/// Unlink a file already recorded in `blob_cleanup`; clear its cleanup row when gone or absent.
fn unlink_tracked(
    conn: &rusqlite::Connection,
    hash: &str,
    account: &str,
    path: &std::path::Path,
) -> Result<(), BlobError> {
    match fs::remove_file(path) {
        Ok(()) => cleanup_done(conn, hash, account, path).map_err(internal),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => cleanup_done(conn, hash, account, path).map_err(internal),
        Err(e) => {
            tracing::warn!(blob = %hash, error = %e, "a blob cleanup target cannot be removed yet; kept for the sweep");
            Ok(())
        }
    }
}

/// Record that `part` (beside `hash`'s stored path) must be removed. Only the file name is kept: the
/// blob directory is the configured one when the sweep runs.
pub(crate) fn remember_cleanup(
    conn: &rusqlite::Connection,
    hash: &str,
    account: &str,
    part: &std::path::Path,
) -> rusqlite::Result<()> {
    let name = part.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    conn.execute(
        "INSERT INTO blob_cleanup(hash, account_id, name, at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(hash, account_id, name) DO NOTHING",
        params![hash, account, name, crate::now_ms()],
    )?;
    Ok(())
}

/// Forget a cleanup record once its file is gone (purge does this after its own unlink).
pub(crate) fn cleanup_done(
    conn: &rusqlite::Connection,
    hash: &str,
    account: &str,
    part: &std::path::Path,
) -> rusqlite::Result<()> {
    let name = part.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    conn.execute(
        "DELETE FROM blob_cleanup WHERE hash = ?1 AND account_id = ?2 AND name = ?3",
        params![hash, account, name],
    )?;
    Ok(())
}

/// Startup recovery hook (called once from `Shared::new`): repairs stale or orphaned
/// `blob_promotion` rows left by an earlier crash so no account is permanently blocked with 409
/// and no unattributed destination file is stranded on disk, then resolves every upload the crash
/// left durable-but-unfinished through the same probe the sweep and the routes use (round 6).
pub fn recover_on_startup(conn: &rusqlite::Connection, cfg: &crate::config::Config) -> anyhow::Result<()> {
    // The same shared lock every upload holds: a purge running in another process must not rebuild
    // its projections while this recovery writes (round 6, Hydrogen finding 4).
    let _purge_guard = UploadPurgeGuard::shared(cfg)?;
    let open = std::sync::Mutex::new(std::collections::HashSet::new());
    repair_orphan_promotions(conn, cfg, &open).map_err(|e| anyhow::anyhow!("blob startup recovery: {}", e.1))?;
    finish_crashed_uploads(conn, cfg, &open).map_err(|e| anyhow::anyhow!("blob startup recovery: {}", e.1))
}

/// Uploads whose bytes are durable but whose grant is not: `state = 'verified'` (the rename did not
/// happen) or `'renamed'` (it did, and the grant did not). No request is in flight at startup, so
/// each is resolved once through [`UploadProbe::recovery`]: finished, deferred by account policy, or
/// retired with its files recorded. A bounded page: the sweep catches anything beyond it.
fn finish_crashed_uploads(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    open: &std::sync::Mutex<std::collections::HashSet<(String, String)>>,
) -> Result<(), BlobError> {
    const STARTUP_MAX: usize = 200;
    let rows: Vec<(String, String)> = {
        let mut st = conn
            .prepare_cached(
                "SELECT hash, account_id FROM blob_upload WHERE state IN ('verified', 'renamed')
                 ORDER BY stored_at, hash, account_id LIMIT ?1",
            )
            .map_err(internal)?;
        st.query_map([STARTUP_MAX as i64], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(internal)?
            .collect::<Result<_, _>>()
            .map_err(internal)?
    };
    for (hash, account) in rows {
        let probe = match probe_upload(conn, cfg, &hash, &account) {
            Ok(Some(probe)) => probe,
            Ok(None) => continue,
            Err(ProbeError::Unreadable(e)) => {
                tracing::warn!(blob = %hash, error = %e, "startup recovery: a path cannot be inspected; keeping its upload for the sweep");
                continue;
            }
            Err(ProbeError::Db(e)) => return Err(internal(e)),
        };
        recover_upload(conn, cfg, open, &probe, crate::now_ms())?;
    }
    Ok(())
}

/// Repair `blob_promotion` rows that are stale (`blob` already exists) or orphaned (neither `blob`
/// nor `blob_upload` exists for `(hash, account_id)`), scheduling ownership-checked cleanup of any
/// destination file left on disk before removing the promotion row (R5 Group B, Astra #3).
fn repair_orphan_promotions(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    open: &std::sync::Mutex<std::collections::HashSet<(String, String)>>,
) -> Result<(), BlobError> {
    {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate).map_err(internal)?;
        tx.execute(
            "DELETE FROM blob_promotion WHERE EXISTS(SELECT 1 FROM blob WHERE blob.hash = blob_promotion.hash)",
            [],
        )
        .map_err(internal)?;
        tx.commit().map_err(internal)?;
    }
    let orphans: Vec<(String, String)> = {
        let mut st = conn
            .prepare_cached(
                "SELECT p.hash, p.account_id FROM blob_promotion p
                 WHERE NOT EXISTS(SELECT 1 FROM blob b WHERE b.hash = p.hash)
                   AND NOT EXISTS(SELECT 1 FROM blob_upload u WHERE u.hash = p.hash AND u.account_id = p.account_id)",
            )
            .map_err(internal)?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(internal)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(internal)?
    };
    for (hash, account) in orphans {
        if open.lock().unwrap_or_else(|e| e.into_inner()).contains(&(hash.clone(), account.clone())) {
            continue;
        }
        repair_single_orphan_promotion(conn, cfg, &hash, &account)?;
    }
    Ok(())
}

/// Repair an orphaned `blob_promotion` for one `hash` if its recorded owner no longer has a
/// `blob_upload` row and is not actively in flight.
fn repair_orphan_promotion_for_hash(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    hash: &str,
    open: &std::sync::Mutex<std::collections::HashSet<(String, String)>>,
) -> Result<(), BlobError> {
    let Some(owner) = promotion_owner(conn, hash)? else {
        return Ok(());
    };
    if open.lock().unwrap_or_else(|e| e.into_inner()).contains(&(hash.to_string(), owner.clone())) {
        return Ok(());
    }
    repair_single_orphan_promotion(conn, cfg, hash, &owner)
}

fn repair_single_orphan_promotion(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    hash: &str,
    account: &str,
) -> Result<(), BlobError> {
    let dest = valid_hash(hash).then(|| sharded(&cfg.blob_dir(), hash));
    let may_go = {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate).map_err(internal)?;
        let has_upload: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM blob_upload WHERE hash = ?1 AND account_id = ?2)",
                params![hash, account],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if has_upload {
            return Ok(());
        }
        // The attribution goes first and only a record actually removed schedules a cleanup: a
        // concurrent handler that already deleted it must not leave a record for a live file
        // (round 6, Hydrogen finding 4). `forget_promotion` is the one "delete a promotion, keep
        // its file tracked" step (round 7 finding 4).
        let removed = match &dest {
            Some(dest) => forget_promotion(&tx, hash, account, dest).map_err(internal)?,
            // an invalid hash names no file to track
            None => {
                tx.execute("DELETE FROM blob_promotion WHERE hash = ?1 AND account_id = ?2", params![hash, account])
                    .map_err(internal)?
                    > 0
            }
        };
        // With this account's attribution gone, the one "may this stored file go" rule answers for
        // the destination: a `blob` row, another account's holder/upload/promotion, or a live op
        // naming a stored file keeps it. Nothing here re-derives who claims the bytes (D-443,
        // round 3 finding 7).
        let may_go = removed && destination_may_go(&tx, hash, &[], None).map_err(internal)?;
        tx.commit().map_err(internal)?;
        may_go
    };
    if may_go && let Some(dest) = dest {
        unlink_tracked(conn, hash, account, &dest)?;
    }
    Ok(())
}

/// Retry the recorded cleanup files (at most `max`), part of the expiry sweep. Part records whose
/// file is tracked again by a live upload of the same account belong to that upload; a destination
/// record (`name == hash`) defers to [`destination_may_go`], the one "may this stored file go" rule.
#[cfg(test)]
fn sweep_cleanup(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    open: &std::sync::Mutex<std::collections::HashSet<(String, String)>>,
    max: usize,
) -> anyhow::Result<()> {
    sweep_cleanup_cursor(conn, cfg, open, max, &CLEANUP_CURSOR)
}

fn sweep_cleanup_cursor(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    open: &std::sync::Mutex<std::collections::HashSet<(String, String)>>,
    max: usize,
    cleanup_cursor: &std::sync::Mutex<Option<(i64, String, String, String)>>,
) -> anyhow::Result<()> {
    let after = cleanup_cursor.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut st = conn.prepare_cached(
        "SELECT at, hash, account_id, name FROM blob_cleanup
         WHERE ?1 = 0 OR (at, hash, account_id, name) > (?2, ?3, ?4, ?5)
         ORDER BY at, hash, account_id, name LIMIT ?6",
    )?;
    let rows: Vec<(i64, String, String, String)> = st
        .query_map(
            params![
                after.is_some() as i64,
                after.as_ref().map(|a| a.0).unwrap_or(0),
                after.as_ref().map(|a| a.1.clone()).unwrap_or_default(),
                after.as_ref().map(|a| a.2.clone()).unwrap_or_default(),
                after.as_ref().map(|a| a.3.clone()).unwrap_or_default(),
                max as i64,
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?
        .collect::<Result<_, _>>()?;
    let next = if rows.len() < max {
        None
    } else {
        rows.last().map(|(at, hash, account, name)| (*at, hash.clone(), account.clone(), name.clone()))
    };
    for (_, hash, account, name) in rows {
        let forget = || {
            conn.execute(
                "DELETE FROM blob_cleanup WHERE hash = ?1 AND account_id = ?2 AND name = ?3",
                params![hash, account, name],
            )
        };
        let is_dest = name == hash;
        let is_part = name == format!("{hash}.{account}.part") || name == format!("{hash}.part");
        // only ever a part or destination beside a valid hash: never a path a record could steer
        if !valid_hash(&hash) || (!is_part && !is_dest) {
            forget()?;
            continue;
        }
        let dest = sharded(&cfg.blob_dir(), &hash);
        if is_dest {
            // An upload writing this hash right now (in this process) keeps it; that is the claim
            // set, not a file-ownership rule.
            if open.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(h, _)| h == &hash) {
                continue;
            }
            // A cleanup record is historical, not an account being erased (round 3 finding 3): any
            // live claim - this account's own included - keeps the destination, and a live `blob`
            // or promotion that owns it makes this record stale.
            if !destination_may_go(conn, &hash, &[], None)? {
                // a stored file a live op names, or an account that still claims it: own it again
                // unless a live `blob` or `blob_promotion` already does; the record stays for the
                // next pass if only an upload or holder claims it.
                let owned: bool = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM blob WHERE hash = ?1)
                        OR EXISTS(SELECT 1 FROM blob_promotion WHERE hash = ?1)",
                    [&hash],
                    |r| r.get(0),
                )?;
                if owned {
                    forget()?;
                }
                continue;
            }
        } else {
            if open.lock().unwrap_or_else(|e| e.into_inner()).contains(&(hash.clone(), account.clone())) {
                continue;
            }
            let live: Option<bool> = conn
                .query_row(
                    "SELECT legacy FROM blob_upload WHERE hash = ?1 AND account_id = ?2",
                    params![hash, account],
                    |r| Ok(r.get::<_, i64>(0)? != 0),
                )
                .optional()?;
            match live {
                Some(true) => continue,
                Some(false) if name == format!("{hash}.{account}.part") => {
                    forget()?;
                    continue;
                }
                _ => {}
            }
        }
        match fs::remove_file(dest.with_file_name(&name)) {
            Ok(()) => {
                forget()?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                forget()?;
            }
            Err(_) => {}
        }
    }
    *cleanup_cursor.lock().unwrap_or_else(|e| e.into_inner()) = next;
    Ok(())
}

/// One account's upload in progress.
struct UploadRow {
    size: u64,
    received: u64,
    mime: String,
    legacy: bool,
    state: String,
}

fn upload_row(conn: &rusqlite::Connection, hash: &str, account: &str) -> Result<Option<UploadRow>, BlobError> {
    upload_row_raw(conn, hash, account).map_err(internal)
}

fn upload_row_raw(conn: &rusqlite::Connection, hash: &str, account: &str) -> rusqlite::Result<Option<UploadRow>> {
    conn.query_row(
        "SELECT size, received, mime, legacy, state FROM blob_upload WHERE hash = ?1 AND account_id = ?2",
        params![hash, account],
        |r| {
            Ok(UploadRow {
                size: r.get::<_, i64>(0)? as u64,
                received: r.get::<_, i64>(1)? as u64,
                mime: r.get(2)?,
                legacy: r.get::<_, i64>(3)? != 0,
                state: r.get(4)?,
            })
        },
    )
    .optional()
}

/// The account whose verified rename of `hash` is in flight, or was interrupted.
fn promotion_owner_raw(conn: &rusqlite::Connection, hash: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT account_id FROM blob_promotion WHERE hash = ?1", [hash], |r| r.get(0)).optional()
}

/// [`promotion_owner_raw`] for callers that answer HTTP.
fn promotion_owner(conn: &rusqlite::Connection, hash: &str) -> Result<Option<String>, BlobError> {
    promotion_owner_raw(conn, hash).map_err(internal)
}

/// Turn this account's verified, completed upload into the shared blob (D-119): the first account to
/// finish stores the file; a later one sending the same bytes becomes a `blob_holder` of it, not a
/// second copy. Always runs inside an active IMMEDIATE transaction (`&Transaction`, Astra #3).
fn promote(
    tx: &rusqlite::Transaction<'_>,
    hash: &str,
    account: &str,
    size: u64,
    mime: &str,
    now: i64,
) -> Result<(), BlobError> {
    let exists: bool =
        tx.query_row("SELECT EXISTS(SELECT 1 FROM blob WHERE hash = ?1)", [hash], |r| r.get(0)).map_err(internal)?;
    if exists {
        tx.execute(
            "INSERT INTO blob_holder(hash, account_id, received, matches, is_complete)
             VALUES (?1, ?2, ?3, 1, 1)
             ON CONFLICT(hash, account_id) DO UPDATE SET received = ?3, matches = 1, is_complete = 1
             WHERE NOT blob_holder.is_complete",
            params![hash, account, size as i64],
        )
        .map_err(internal)?;
    } else {
        tx.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,?2,?3,?4,?5,?2,1)",
            params![hash, size as i64, mime, now, account],
        )
        .map_err(internal)?;
    }
    tx.execute("DELETE FROM blob_upload WHERE hash = ?1 AND account_id = ?2", params![hash, account])
        .map_err(internal)?;
    tx.execute("DELETE FROM blob_promotion WHERE hash = ?1", [hash]).map_err(internal)?;
    // Any stale dest-cleanup record for this hash is superseded by the live blob.
    tx.execute("DELETE FROM blob_cleanup WHERE hash = ?1 AND name = ?1", [hash]).map_err(internal)?;
    Ok(())
}

/// Outcome of the unified post-rename promotion (`recover_renamed`) or verified-part finish
/// (`finish_verified`) engine (R5 Group B/C/D).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FinishOutcome {
    Finished,
    Suspended,
    OverQuota,
    PartMissing,
    /// The account or its `blob_upload` reservation disappeared (e.g. account purged, Astra #5).
    Gone,
    /// The filesystem refused the rename (a read-only shard, a sharing violation): the bytes are
    /// kept and the next sweep tries again. A SQLite error is NOT this - it is an `Err` that
    /// propagates (round 3 finding 14).
    RenameRefused,
}

fn live_upload_and_account(tx: &rusqlite::Transaction<'_>, hash: &str, account: &str) -> Result<bool, BlobError> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM account WHERE id = ?1)
            AND EXISTS(SELECT 1 FROM blob_upload WHERE hash = ?2 AND account_id = ?1)",
        params![account, hash],
        |r| r.get(0),
    )
    .map_err(internal)
}

/// Finish a verified rename that is already at `dest` (either immediately after `fs::rename` or
/// recovering a crash after rename). Reads account/reservation liveness, suspension and quota AND
/// commits the grant inside ONE IMMEDIATE transaction (R5 Group C/D, Astra #5/#6), preserving
/// durable `renamed` state and `blob_promotion` when suspended or over a lowered quota.
#[allow(clippy::too_many_arguments)]
fn recover_renamed(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    hash: &str,
    account: &str,
    size: u64,
    mime: &str,
    legacy: bool,
    renamed_from: Option<&std::path::Path>,
    now: i64,
) -> Result<FinishOutcome, BlobError> {
    let dest = sharded(&cfg.blob_dir(), hash);
    let extra_parts: Vec<PathBuf> =
        all_part_paths(&dest, account, legacy).into_iter().filter(|p| renamed_from != Some(p.as_path())).collect();
    let mut deferred = None;
    let gone = {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate).map_err(internal)?;
        if !live_upload_and_account(&tx, hash, account)? {
            for extra in &extra_parts {
                remember_cleanup(&tx, hash, account, extra).map_err(internal)?;
            }
            // the one "delete a promotion, keep its file tracked" step (round 3 finding 7)
            forget_promotion(&tx, hash, account, &dest).map_err(internal)?;
            tx.commit().map_err(internal)?;
            true
        } else {
            // A duplicate part name (a legacy `<hash>.part` beside the renamed primary) is retired
            // even when the grant is deferred: the upload's bytes are at `dest` now, and the leftover
            // must not become the next sweep's idea of the upload (round 6, Hydrogen 2).
            for extra in &extra_parts {
                remember_cleanup(&tx, hash, account, extra).map_err(internal)?;
            }
            if crate::accounts::suspended(&tx, account).map_err(internal)? {
                deferred = Some(FinishOutcome::Suspended);
            } else if !crate::accounts::fits_uploading(&tx, cfg, account, size, Some(hash)).map_err(internal)? {
                deferred = Some(FinishOutcome::OverQuota);
            }
            if deferred.is_some() {
                tx.execute(
                    "UPDATE blob_upload SET state = 'renamed', received = size WHERE hash = ?1 AND account_id = ?2",
                    params![hash, account],
                )
                .map_err(internal)?;
            } else {
                promote(&tx, hash, account, size, mime, now)?;
            }
            tx.commit().map_err(internal)?;
            false
        }
    };
    for extra in &extra_parts {
        unlink_tracked(conn, hash, account, extra)?;
    }
    if let Some(outcome) = deferred {
        return Ok(outcome);
    }
    if gone {
        return Ok(FinishOutcome::Gone);
    }
    Ok(FinishOutcome::Finished)
}

/// Unified promotion for a hash-verified part file on disk, shared by `head_settle` and
/// `settle_chunk` (R5 Group B/C/D, Astra #1/#3/#5/#6/#9). Requires a live `account` and
/// `blob_upload` row, reads suspension and quota inside the same IMMEDIATE transactions as the
/// attribution and grant, renames `part` over any stale unattributed `dest`, and finishes via
/// `recover_renamed`.
#[allow(clippy::too_many_arguments)]
fn finish_verified(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    open: &std::sync::Mutex<std::collections::HashSet<(String, String)>>,
    hash: &str,
    account: &str,
    size: u64,
    mime: &str,
    part: &std::path::Path,
    legacy: bool,
    now: i64,
) -> Result<FinishOutcome, BlobError> {
    let dest = sharded(&cfg.blob_dir(), hash);
    let parts = all_part_paths(&dest, account, legacy);
    // Repair an orphaned `blob_promotion` for this hash before claiming it (Astra #3).
    repair_orphan_promotion_for_hash(conn, cfg, hash, open)?;

    enum Tx1 {
        AlreadyStored,
        RenameNow,
        Suspended,
        OverQuota,
        Gone,
    }

    // Transaction 1 (IMMEDIATE): require live account + reservation, and check suspension and quota
    // atomically with either the `blob_holder` grant or the `blob_promotion` attribution.
    let step1 = {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate).map_err(internal)?;
        if !live_upload_and_account(&tx, hash, account)? {
            for p in &parts {
                remember_cleanup(&tx, hash, account, p).map_err(internal)?;
            }
            forget_promotion(&tx, hash, account, &dest).map_err(internal)?;
            tx.commit().map_err(internal)?;
            Tx1::Gone
        } else if crate::accounts::suspended(&tx, account).map_err(internal)? {
            tx.execute(
                "UPDATE blob_upload SET state = 'verified', received = size WHERE hash = ?1 AND account_id = ?2",
                params![hash, account],
            )
            .map_err(internal)?;
            tx.commit().map_err(internal)?;
            Tx1::Suspended
        } else if !crate::accounts::fits_uploading(&tx, cfg, account, size, Some(hash)).map_err(internal)? {
            // Round 6 (Hydrogen 1B, Opus 4): the one rule for both sides of the rename. A complete,
            // verified upload a lowered quota refuses is kept - durable `verified` state and its
            // bytes - so it finishes once the quota allows it. Never deleted for operator policy.
            tx.execute(
                "UPDATE blob_upload SET state = 'verified', received = size WHERE hash = ?1 AND account_id = ?2",
                params![hash, account],
            )
            .map_err(internal)?;
            tx.commit().map_err(internal)?;
            Tx1::OverQuota
        } else {
            let stored: bool = tx
                .query_row("SELECT EXISTS(SELECT 1 FROM blob WHERE hash = ?1)", [hash], |r| r.get(0))
                .map_err(internal)?;
            if stored {
                for p in &parts {
                    remember_cleanup(&tx, hash, account, p).map_err(internal)?;
                }
                promote(&tx, hash, account, size, mime, now)?;
                tx.commit().map_err(internal)?;
                Tx1::AlreadyStored
            } else {
                tx.execute(
                    "DELETE FROM blob_promotion WHERE hash = ?1 AND EXISTS(SELECT 1 FROM blob WHERE hash = ?1)",
                    [hash],
                )
                .map_err(internal)?;
                // The caller's part has just been hash-checked, so its bytes are the file: another
                // account's stale attribution is taken over rather than answered 409 (round 6,
                // Opus 1 / D-455). The old owner is left consistent - its next touch finds an
                // attribution that is not its own and retires its row, or becomes a holder of the
                // stored file. No existence oracle: the answer is the absent hash's answer.
                tx.execute(
                    "INSERT INTO blob_promotion(hash, account_id, size, mime, at) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(hash) DO UPDATE SET account_id = excluded.account_id, size = excluded.size,
                       mime = excluded.mime, at = excluded.at",
                    params![hash, account, size as i64, mime, now],
                )
                .map_err(internal)?;
                tx.execute(
                    "UPDATE blob_upload SET state = 'verified', received = size WHERE hash = ?1 AND account_id = ?2",
                    params![hash, account],
                )
                .map_err(internal)?;
                tx.commit().map_err(internal)?;
                Tx1::RenameNow
            }
        }
    };
    match step1 {
        Tx1::Gone => {
            for p in &parts {
                unlink_tracked(conn, hash, account, p)?;
            }
            return Ok(FinishOutcome::Gone);
        }
        Tx1::AlreadyStored => {
            for p in &parts {
                unlink_tracked(conn, hash, account, p)?;
            }
            return Ok(FinishOutcome::Finished);
        }
        Tx1::Suspended => return Ok(FinishOutcome::Suspended),
        Tx1::OverQuota => return Ok(FinishOutcome::OverQuota),
        Tx1::RenameNow => {}
    }

    // Single filesystem step: rename our verified `part` into `dest`, replacing any stale
    // unattributed `dest` (Astra #1).
    if let Err(e) = finish_rename(part, &dest) {
        let extra: Vec<PathBuf> = parts.into_iter().filter(|p| p.as_path() != part).collect();
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate).map_err(internal)?;
        // the takeover's failure must not lose the previous owner's file: with no `blob` row the
        // destination is recorded for removal or kept for whoever still owns it (round 7 finding 4)
        forget_promotion(&tx, hash, account, &dest).map_err(internal)?;
        if e.kind() == std::io::ErrorKind::NotFound {
            for p in &extra {
                remember_cleanup(&tx, hash, account, p).map_err(internal)?;
            }
            tx.execute("DELETE FROM blob_upload WHERE hash = ?1 AND account_id = ?2", params![hash, account])
                .map_err(internal)?;
            tx.commit().map_err(internal)?;
            for p in &extra {
                unlink_tracked(conn, hash, account, p)?;
            }
            return Ok(FinishOutcome::PartMissing);
        }
        tx.commit().map_err(internal)?;
        return Ok(FinishOutcome::RenameRefused);
    }

    // Transaction 2 (IMMEDIATE): finalize grant via the shared post-rename promoter.
    recover_renamed(conn, cfg, hash, account, size, mime, legacy, Some(part), now)
}

fn row(conn: &rusqlite::Connection, hash: &str) -> Result<Option<Row>, BlobError> {
    conn.query_row("SELECT size, mime, uploaded_by, is_complete FROM blob WHERE hash = ?1", [hash], |r| {
        Ok(Row {
            size: r.get::<_, i64>(0)? as u64,
            mime: r.get(1)?,
            uploader: r.get(2)?,
            complete: r.get::<_, i64>(3)? != 0,
        })
    })
    .optional()
    .map_err(internal)
}

/// The owner sees their own references; readers see attachments of readable messages or posts.
/// Follower avatars are restricted to entries already revealed by the notifier.
fn can_read(conn: &rusqlite::Connection, account: &str, hash: &str, uploader: &str) -> Result<bool, BlobError> {
    crate::access::blob::can_read(conn, account, hash, uploader).map_err(internal)
}

/// Whether `account` sent all of a stored file's bytes after someone else uploaded it.
fn holds(conn: &rusqlite::Connection, hash: &str, account: &str) -> Result<bool, BlobError> {
    crate::access::blob::holds(conn, hash, account).map_err(internal)
}

/// Whether an op by `account` may name this file (ingest `unproven_blob`): one the server doesn't
/// have, or one the account uploaded, holds, or can read now.
pub(crate) fn may_name(conn: &rusqlite::Connection, account: &str, hash: &str) -> anyhow::Result<bool> {
    let uploader: Option<String> =
        conn.query_row("SELECT uploaded_by FROM blob WHERE hash = ?1", [hash], |r| r.get(0)).optional()?;
    let Some(uploader) = uploader else { return Ok(true) };
    can_read(conn, account, hash, &uploader).map_err(|e| anyhow::anyhow!("blob check: {}", e.1))
}

fn content_range(h: &HeaderMap) -> Result<(u64, u64, u64), BlobError> {
    let text = h.get(header::CONTENT_RANGE).and_then(|v| v.to_str().ok()).ok_or(bad("missing_content_range"))?;
    let rest = text.strip_prefix("bytes ").ok_or(bad("invalid_content_range"))?;
    let (span, total) = rest.split_once('/').ok_or(bad("invalid_content_range"))?;
    let (start, end) = span.split_once('-').ok_or(bad("invalid_content_range"))?;
    let (start, end, total) = (
        start.parse::<u64>().map_err(|_| bad("invalid_content_range"))?,
        end.parse::<u64>().map_err(|_| bad("invalid_content_range"))?,
        total.parse::<u64>().map_err(|_| bad("invalid_content_range"))?,
    );
    if total == 0 || end < start || end >= total {
        return Err(bad("invalid_content_range"));
    }
    Ok((start, end, total))
}

pub async fn head_blob(
    State(s): State<AppState>,
    Path(hash): Path<String>,
    h: HeaderMap,
) -> Result<Response, BlobError> {
    path(&s, &hash)?;
    // Acquire the shared upload/purge lock BEFORE `WorkLane::Write` and `db.write` (deadlock-free
    // lock order, R5 Group C / Astra #5).
    let purge_guard = {
        let cfg = s.cfg.clone();
        tokio::task::spawn_blocking(move || UploadPurgeGuard::shared(&cfg))
            .await
            .map_err(|e| internal(format!("{e:#}")))?
            .map_err(internal)?
    };
    // 1. writer: who asks, what the database knows, and - if every byte of this account's upload is
    // already on disk - the claim on it, so the verification below is not racing another request
    let first = {
        let (hash, h) = (hash.clone(), h.clone());
        s.db_task(crate::metrics::current_class(), WorkLane::Write, move |state| {
            head_lookup_with_guard(&state, &hash, &h, purge_guard)
        })
        .await
        .map_err(|e| internal(format!("{e:#}")))
    };
    let (account, size, mime, claim, part) = match first?? {
        HeadStep::Answer(response) => return Ok(response),
        HeadStep::Verify { account, size, mime, claim, part } => (account, size, mime, claim, part),
    };
    // 2. no writer, no lane permit: hash the finished part, which is disk time (a HEAD that finds a
    // crash after the last byte would otherwise hold the writer for the whole file)
    let verify = {
        let (part, hash) = (part.clone(), hash.clone());
        tokio::task::spawn_blocking(move || file_matches(&part, &hash)).await.map_err(|e| internal(format!("{e:#}")))?
    };
    // 3. writer: the verdict, still holding the claim
    let (hash, account) = (hash.clone(), account.clone());
    let matches = match verify {
        Ok(matches) => matches,
        // a cancelled request or the sweep took the part between the lookup and the read
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(StatusCode::NOT_FOUND.into_response());
        }
        Err(e) => return Err(internal(e)),
    };
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |state| {
        head_settle(&state, &hash, &account, size, &mime, &part, matches, claim)
    })
    .await
    .map_err(|e| internal(format!("{e:#}")))?
}

/// What a HEAD found.
enum HeadStep {
    /// Answer now: stored (and readable), resumable at an offset, their own proof's offset, or absent.
    Answer(Response),
    /// Every byte of this account's upload is on disk but the upload was never settled: hash the
    /// part off the writer and finish it ([`head_settle`]).
    Verify { account: String, size: u64, mime: String, claim: UploadClaim, part: PathBuf },
}

/// Phase 1 of a HEAD (acquires the shared upload/purge lock before taking the writer).
#[cfg(test)]
fn head_lookup(s: &AppState, hash: &str, h: &HeaderMap) -> Result<HeadStep, BlobError> {
    let purge_guard = UploadPurgeGuard::shared(&s.cfg).map_err(internal)?;
    head_lookup_with_guard(s, hash, h, purge_guard)
}

fn head_lookup_with_guard(
    s: &AppState,
    hash: &str,
    h: &HeaderMap,
    purge_guard: UploadPurgeGuard,
) -> Result<HeadStep, BlobError> {
    let dest = path(s, hash)?;
    let conn = s.db.write(crate::metrics::current_class());
    let me = authenticate(s, &conn, h)?;
    // This account's own upload comes first, as in `claim_chunk`: a file another account promoted
    // while it ran must not hide the bytes this account still has on disk, nor leave its row and
    // part behind as a reservation nothing resumes (review of the D1 range, finding 2).
    if let Some(u) = upload_row(&conn, hash, &me.account_id)? {
        if may_upload(&conn, &me).is_err() {
            // A suspended account and a device below the version gate write nothing, and resuming an
            // upload is a write. Answer as if there were nothing to resume; the PUT that follows
            // carries the reason and the client keeps the file (D-167, D-487). Never a 403 here:
            // Android takes one on a HEAD as "stored" and would drop its queued copy.
            return Ok(HeadStep::Answer(StatusCode::NOT_FOUND.into_response()));
        }
        // A request already writing this upload owns its row: a HEAD must not heal, delete or
        // rewind it under a first chunk still being written - it would drop the quota and slot and
        // leave a part file nothing walks (second review of the D1 range, finding 1). Answer from
        // the row and touch nothing.
        let Some(claim) = s.claim_upload_with_guard(hash, &me.account_id, purge_guard) else {
            let offset = if u.received >= u.size { 0 } else { u.received };
            return Ok(HeadStep::Answer(
                (StatusCode::PARTIAL_CONTENT, [("upload-offset", offset.to_string())]).into_response(),
            ));
        };
        // ONE probe says what this upload is; an unreadable path is a 500 that keeps everything.
        let Some(probe) = probe_upload(&conn, &s.cfg, hash, &me.account_id)? else {
            return Ok(HeadStep::Answer(StatusCode::NOT_FOUND.into_response()));
        };
        match probe.recovery() {
            // The write landed and its grant did not: finish it, deferring on suspension or a
            // lowered quota without dropping the bytes.
            Recovery::FinishRename => {
                return Ok(
                    match recover_renamed(
                        &conn,
                        &s.cfg,
                        hash,
                        &me.account_id,
                        probe.size,
                        &probe.mime,
                        probe.legacy,
                        None,
                        now_ms(),
                    )? {
                        FinishOutcome::Finished => HeadStep::Answer(
                            (StatusCode::OK, [(header::CONTENT_LENGTH, probe.size.to_string())]).into_response(),
                        ),
                        FinishOutcome::Suspended | FinishOutcome::PartMissing | FinishOutcome::Gone => {
                            HeadStep::Answer(StatusCode::NOT_FOUND.into_response())
                        }
                        FinishOutcome::OverQuota => return Err(quota()),
                        FinishOutcome::RenameRefused => return Err(internal("the stored file could not be renamed")),
                    },
                );
            }
            // Every byte is on disk (including pre-rename crashes with or without our attribution):
            // hash it off the writer and finish via `finish_verified`.
            Recovery::Verify { part } => {
                return Ok(HeadStep::Verify {
                    account: me.account_id.clone(),
                    size: probe.size,
                    mime: probe.mime.clone(),
                    claim,
                    part,
                });
            }
            // The bytes on disk are the truth (never collapsing metadata I/O errors to 0).
            Recovery::Receive { offset } => {
                if offset != probe.received {
                    conn.execute(
                        "UPDATE blob_upload SET received = ?3 WHERE hash = ?1 AND account_id = ?2",
                        params![hash, me.account_id, offset as i64],
                    )
                    .map_err(internal)?;
                }
                return Ok(HeadStep::Answer(
                    (StatusCode::PARTIAL_CONTENT, [("upload-offset", offset.to_string())]).into_response(),
                ));
            }
            // Nothing of this account's is recoverable: retire the row, our attribution and ALL
            // part files it owns (including any 0-byte or dual legacy file), then answer for
            // whatever the stored file is.
            Recovery::Retire => {
                drop_upload(&conn, &probe)?;
            }
        }
    }
    if let Some(r) = row(&conn, hash)?
        && can_read(&conn, &me.account_id, hash, &r.uploader)?
        && dest.is_file()
    {
        return Ok(HeadStep::Answer((StatusCode::OK, [(header::CONTENT_LENGTH, r.size.to_string())]).into_response()));
    }
    Ok(HeadStep::Answer(StatusCode::NOT_FOUND.into_response()))
}

/// Phase 3 of a HEAD, on the writer with the claim held: delegates to the shared `finish_verified`
/// engine (R5 Group B/D, Astra #1/#3/#6/#9).
#[allow(clippy::too_many_arguments)]
fn head_settle(
    s: &AppState,
    hash: &str,
    account: &str,
    size: u64,
    mime: &str,
    part: &std::path::Path,
    matches: bool,
    claim: UploadClaim,
) -> Result<Response, BlobError> {
    let _claim = claim;
    path(s, hash)?;
    let conn = s.db.write(crate::metrics::current_class());
    if !matches {
        // Check suspension before mutating or dropping anything.
        if crate::accounts::suspended(&conn, account).map_err(internal)? {
            return Ok(StatusCode::NOT_FOUND.into_response());
        }
        // The bytes failed their hash: drop them through the one probe (nothing of this account's
        // is recoverable, and a destination it attributed goes too).
        if let Some(probe) = probe_upload(&conn, &s.cfg, hash, account)? {
            drop_upload(&conn, &probe)?;
        }
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let legacy = upload_row(&conn, hash, account)?.is_some_and(|u| u.legacy);
    match finish_verified(&conn, &s.cfg, &s.open_uploads, hash, account, size, mime, part, legacy, now_ms())? {
        FinishOutcome::Finished => Ok((StatusCode::OK, [(header::CONTENT_LENGTH, size.to_string())]).into_response()),
        FinishOutcome::Suspended | FinishOutcome::PartMissing | FinishOutcome::Gone => {
            Ok(StatusCode::NOT_FOUND.into_response())
        }
        FinishOutcome::OverQuota => Err(quota()),
        FinishOutcome::RenameRefused => Err(internal("the stored file could not be renamed")),
    }
}

/// Cross-process + in-process upload/purge coordination lock on `<data_dir>/.upload-purge.lock`
/// (R5 Group C, Astra #5). Uploads hold a shared lock from claim through settle so concurrent
/// uploads never block each other; account purges hold an exclusive lock from before their
/// IMMEDIATE transaction through file unlinks so no upload starts, writes, or settles during purge.
///
/// Lock order (deadlock-free): ALWAYS acquired BEFORE `WorkLane::Write` and BEFORE `db.write` /
/// SQLite `BEGIN IMMEDIATE`. `expire_uploads` (called under `db.write`) uses `try_shared`.
pub(crate) struct UploadPurgeGuard {
    _file: fs::File,
}

impl UploadPurgeGuard {
    pub(crate) const FILE: &str = ".upload-purge.lock";

    /// Create the lock file the service owns. `0o664` asks for group-writable, but the umask can
    /// reduce it; the mode is set again below, after the file exists, so an operator in the
    /// service's group can open it for an exclusive purge whatever the umask was (D1 round 7 N1).
    fn create(path: &std::path::Path) -> std::io::Result<fs::File> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o664);
        }
        let file = options.open(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o664));
        }
        Ok(file)
    }

    /// Open the lock file. Both lock kinds need only read access: `flock`/`LockFileEx` do not write
    /// to the file, so a file an operator's root-run purge created first (root:root, 0600) cannot
    /// lock the service out of every upload or its own start (round 6, Hydrogen 6 / N5; round 7
    /// N1). The server creates the file at its first start, so the usual case is a file it owns.
    fn open(cfg: &crate::config::Config, _exclusive: bool) -> std::io::Result<fs::File> {
        Self::open_named(cfg, Self::FILE)
    }

    /// [`Self::open`] for any of the data directory's empty cross-process lock files.
    fn open_named(cfg: &crate::config::Config, name: &str) -> std::io::Result<fs::File> {
        let path = cfg.server.data_dir.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        match OpenOptions::new().read(true).open(&path) {
            Ok(file) => Ok(file),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::create(&path),
            // an existing file we may not read: try writing to it (a lock needs neither, but a
            // handle we can open at all is what the OS asks for), else report the original reason
            Err(read_err) => OpenOptions::new().read(true).write(true).open(&path).map_err(|_| read_err),
        }
    }

    pub(crate) fn shared(cfg: &crate::config::Config) -> std::io::Result<Self> {
        let file = Self::open(cfg, false)?;
        file.lock_shared()?;
        Ok(Self { _file: file })
    }

    pub(crate) fn try_shared(cfg: &crate::config::Config) -> std::io::Result<Option<Self>> {
        let file = Self::open(cfg, false)?;
        match file.try_lock_shared() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e),
        }
    }

    pub(crate) fn exclusive(cfg: &crate::config::Config) -> std::io::Result<Self> {
        let file = Self::open(cfg, true)?;
        file.lock()?;
        Ok(Self { _file: file })
    }
}

/// One purge finisher at a time, across processes, on `<data_dir>/.purge-finish.lock`. A committed
/// purge's record is finished by the purge itself, by the next purge, by the server's start and by
/// the CLI, and two of them may hold the same record at once. The finisher holding this lock
/// re-reads the record and deletes it before letting go, so a second finisher never replays a phase
/// the first already finished.
///
/// It is its own lock, not [`UploadPurgeGuard`]: uploads hold that one shared for their whole
/// request, and a purge with no file work (a message without attachments) must never wait for an
/// upload in flight (D1 round 6, Opus 3). Lock order: this lock first, then [`UploadPurgeGuard`]
/// (only for a record with file work), then the SQLite writer. Nothing that holds the upload lock
/// waits for this one.
pub(crate) struct PurgeFinishGuard {
    _file: fs::File,
}

#[cfg(test)]
thread_local! {
    pub(crate) static PURGE_FINISH_CONTENDED: std::cell::Cell<Option<std::sync::mpsc::Sender<()>>> =
        const { std::cell::Cell::new(None) };
}

impl PurgeFinishGuard {
    pub(crate) const FILE: &str = ".purge-finish.lock";

    pub(crate) fn exclusive(cfg: &crate::config::Config) -> std::io::Result<Self> {
        let file = UploadPurgeGuard::open_named(cfg, Self::FILE)?;
        #[cfg(test)]
        if let Some(contended) = PURGE_FINISH_CONTENDED.with(std::cell::Cell::take) {
            match file.try_lock() {
                Err(fs::TryLockError::WouldBlock) => contended.send(()).unwrap(),
                Err(fs::TryLockError::Error(error)) => return Err(error),
                Ok(()) => {
                    return Ok(Self { _file: file });
                }
            }
        }
        file.lock()?;
        Ok(Self { _file: file })
    }

    /// [`PurgeFinishGuard::exclusive`] without waiting; `None`: another finisher is at work.
    pub(crate) fn try_exclusive(cfg: &crate::config::Config) -> std::io::Result<Option<Self>> {
        let file = UploadPurgeGuard::open_named(cfg, Self::FILE)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(error)) => Err(error),
        }
    }
}

/// One request per (blob hash, account) from its first writer phase to its last (D-167 finding 3):
/// two requests for one upload write the same part file, and the second can land bytes after the
/// first hashed them, so the first would rename a file the hash no longer matches - served for ever
/// under that hash. Also holds the shared upload/purge guard for the entire lifetime of the request
/// (R5 Group C, Astra #5). Released when the request ends, by any path.
struct UploadClaim {
    state: AppState,
    key: (String, String),
    _purge_guard: UploadPurgeGuard,
}

impl Drop for UploadClaim {
    fn drop(&mut self) {
        if let Ok(mut open) = self.state.open_uploads.lock() {
            open.remove(&self.key);
        }
    }
}

impl Shared {
    /// Claim this account's upload of `hash` under an already-acquired shared upload/purge guard.
    fn claim_upload_with_guard(
        self: &Arc<Self>,
        hash: &str,
        account: &str,
        purge_guard: UploadPurgeGuard,
    ) -> Option<UploadClaim> {
        let key = (hash.to_string(), account.to_string());
        let mut open = self.open_uploads.lock().unwrap_or_else(|e| e.into_inner());
        open.insert(key.clone()).then(|| UploadClaim { state: Arc::clone(self), key, _purge_guard: purge_guard })
    }

    #[cfg(test)]
    fn claim_upload(self: &Arc<Self>, hash: &str, account: &str) -> Option<UploadClaim> {
        let purge_guard = UploadPurgeGuard::shared(&self.cfg).expect("test upload-purge lock");
        self.claim_upload_with_guard(hash, account, purge_guard)
    }
}

/// What the first (writer) phase decided.
enum Chunk {
    /// Answer now: the file is complete and the caller already owns or holds it, or recovery finished.
    Answer(Response),
    /// Write this chunk (and hash the file if it completes it), then settle it. The claim travels
    /// with it, so a cancelled request does not release it while its blocking write still runs; the
    /// part path is the row's (a legacy upload's old name is adopted once, in phase 1).
    Write { claim: UploadClaim, part: PathBuf },
}

/// Total open uploads for `account` (all in-progress uploads and proofs stage in `blob_upload`,
/// D-119, R5 Group A).
fn open_upload_count(conn: &rusqlite::Connection, account: &str) -> Result<i64, BlobError> {
    // Parked rows (`verified`, `renamed`) wait for a grant, not for a request: they must not hold
    // the account's open-upload slots (D1 round 7 finding 6).
    conn.query_row(
        "SELECT count(*) FROM blob_upload WHERE account_id = ?1 AND state NOT IN ('verified', 'renamed')",
        [account],
        |r| r.get(0),
    )
    .map_err(internal)
}

/// Phase 1, on the writer (test helper that acquires the shared upload/purge guard before `db.write`).
#[cfg(test)]
fn claim_chunk(s: &AppState, hash: &str, h: &HeaderMap, range: (u64, u64, u64)) -> Result<(String, Chunk), BlobError> {
    let purge_guard = UploadPurgeGuard::shared(&s.cfg).map_err(internal)?;
    claim_chunk_with_guard(s, hash, h, range, purge_guard)
}

fn claim_chunk_with_guard(
    s: &AppState,
    hash: &str,
    h: &HeaderMap,
    (start, end, total): (u64, u64, u64),
    purge_guard: UploadPurgeGuard,
) -> Result<(String, Chunk), BlobError> {
    let dest = path(s, hash)?;
    let conn = s.db.write(crate::metrics::current_class());
    let me = authenticate(s, &conn, h)?;
    // D-167: a suspended account's devices read and export, but write nothing (the op log says so
    // in `ingest`; this is the file side of the same rule).
    // D-487 is the device side of the same rule (`may_upload`).
    may_upload(&conn, &me)?;
    // this account's own upload in progress comes first: a file another account promoted while it
    // ran must not turn her continuation into a shortcut (finding 3)
    let current = upload_row(&conn, hash, &me.account_id)?;
    if current.is_none()
        && let Some(r) = row(&conn, hash)?
        && (r.uploader == me.account_id || holds(&conn, hash, &me.account_id)?)
    {
        // content-addressed: a finished blob the caller already owns or holds is idempotent (SYNC 7.3).
        // Any other stored blob (private to another account) stages identically in `blob_upload` below,
        // so existence and size are never observable before the bytes match (D-119, R5 Group A).
        return Ok((me.account_id, Chunk::Answer(StatusCode::OK.into_response())));
    }
    // Every in-progress upload (new blob or proof of a private blob) stages in `blob_upload` with
    // its own per-account part file, offset, reservation and expiry (D-119, R5 Group A).
    let Some(claim) = s.claim_upload_with_guard(hash, &me.account_id, purge_guard) else {
        return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
    };
    // ONE probe decides what this upload is, for this route as for every other (round 6).
    let probe = probe_upload(&conn, &s.cfg, hash, &me.account_id)?;
    let part = match &probe {
        Some(p) => p.part.clone(),
        None => part_for(&dest, &me.account_id),
    };
    if let Some(p) = &probe {
        if p.size != total {
            return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
        }
        match p.recovery() {
            // The write landed and its grant did not: finish it rather than making the client
            // start over.
            Recovery::FinishRename => {
                return Ok(
                    match recover_renamed(
                        &conn,
                        &s.cfg,
                        hash,
                        &me.account_id,
                        p.size,
                        &p.mime,
                        p.legacy,
                        None,
                        now_ms(),
                    )? {
                        FinishOutcome::Finished => (me.account_id, Chunk::Answer(StatusCode::OK.into_response())),
                        FinishOutcome::Suspended => return Err(suspended()),
                        FinishOutcome::OverQuota => return Err(quota()),
                        FinishOutcome::PartMissing | FinishOutcome::Gone => {
                            return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
                        }
                        FinishOutcome::RenameRefused => return Err(internal("the stored file could not be renamed")),
                    },
                );
            }
            // A partial part: only a chunk that continues at the bytes on disk may go.
            Recovery::Receive { offset } => {
                if start != 0 {
                    if offset != p.received {
                        conn.execute(
                            "UPDATE blob_upload SET received = ?3 WHERE hash = ?1 AND account_id = ?2",
                            params![hash, me.account_id, offset as i64],
                        )
                        .map_err(internal)?;
                    }
                    if offset != start {
                        return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
                    }
                }
            }
            // Every byte is already in the part: only a start from zero (a rewrite) may continue.
            Recovery::Verify { .. } => {
                if start != 0 {
                    return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
                }
            }
            // Nothing of this account's is recoverable: retire it. A stored file this account
            // already owns or holds is simply already there.
            Recovery::Retire => {
                drop_upload(&conn, p)?;
                if let Some(r) = row(&conn, hash)?
                    && (r.uploader == me.account_id || holds(&conn, hash, &me.account_id)?)
                {
                    return Ok((me.account_id, Chunk::Answer(StatusCode::OK.into_response())));
                }
                // The same uniform conflict a stranger's hash gets: a fresh reservation here would
                // let a stale row's owner probe another account's destination with bytes of the
                // right length (`a_crashed_promotion_can_only_grant_the_verifying_account`). Round
                // 7's N7 asked for a restart instead; the oracle rule wins.
                return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
            }
        }
    } else if start != 0 {
        return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
    }
    let mime = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream");
    let now = now_ms();
    // Read operator policy (suspension and quota) and commit the reservation/offset update in ONE
    // IMMEDIATE transaction so a concurrent CLI suspension or quota cut cannot slip between check
    // and write (R5 Group D, Astra #6).
    let tx = rusqlite::Transaction::new_unchecked(&conn, rusqlite::TransactionBehavior::Immediate).map_err(internal)?;
    may_upload(&tx, &me)?;
    if current.is_none() {
        if !crate::accounts::fits_uploading(&tx, &s.cfg, &me.account_id, total, None).map_err(internal)? {
            return Err(quota());
        }
        if open_upload_count(&tx, &me.account_id)? >= MAX_OPEN_UPLOADS {
            return Err(BlobError(StatusCode::TOO_MANY_REQUESTS, "too_many_uploads"));
        }
        tx.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
             VALUES (?1,?2,?3,?4,?5,?6,'receiving')",
            params![hash, me.account_id, total as i64, mime, (end + 1) as i64, now],
        )
        .map_err(internal)?;
    } else {
        // A parked row (verified/renamed) does not hold a slot or a reservation (D1 round 7
        // finding 6); a `receiving` row still holds its own, including a crash whose final chunk
        // landed but whose grant did not (round 4 finding 8: it must not count itself at 16).
        let parked = current.as_ref().is_some_and(|r| r.state != "receiving");
        if start == 0 && parked {
            if !crate::accounts::fits_uploading(&tx, &s.cfg, &me.account_id, total, Some(hash)).map_err(internal)? {
                return Err(quota());
            }
            if open_upload_count(&tx, &me.account_id)? >= MAX_OPEN_UPLOADS {
                return Err(BlobError(StatusCode::TOO_MANY_REQUESTS, "too_many_uploads"));
            }
        }
        if start == 0 {
            // Restarting from byte 0 replaces the part file, so any prior pre-rename promotion
            // record of ours is no longer valid - and the destination it named is recorded or kept
            // (round 7 finding 4: a takeover can leave another owner's bytes there).
            forget_promotion(&tx, hash, &me.account_id, &sharded(&s.cfg.blob_dir(), hash)).map_err(internal)?;
        }
        tx.execute(
            "UPDATE blob_upload SET received = ?3, stored_at = ?4, state = 'receiving'
             WHERE hash = ?1 AND account_id = ?2",
            params![hash, me.account_id, (end + 1) as i64, now],
        )
        .map_err(internal)?;
    }
    tx.commit().map_err(internal)?;
    Ok((me.account_id, Chunk::Write { claim, part }))
}

/// Phases 2 and 3, on a blocking thread holding no lane permit and no guard: write the chunk
/// (truncating on a start from zero), sync it, and hash the file when the upload completes. This is
/// disk time - seconds for a large file - and every push, send and sign-in would wait for it if it
/// ran in a writer phase (D-167 finding 2).
fn write_chunk(part: &std::path::Path, start: u64, bytes: &[u8], complete: bool, hash: &str) -> Result<bool, String> {
    fs::create_dir_all(part.parent().ok_or_else(|| "missing blob parent".to_string())?).map_err(|e| e.to_string())?;
    {
        let mut f =
            OpenOptions::new().create(true).truncate(false).write(true).open(part).map_err(|e| e.to_string())?;
        if start == 0 {
            f.set_len(0).map_err(|e| e.to_string())?; // an upload starting again, or the first chunk
        }
        f.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
        f.write_all(bytes).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
    }
    if !complete {
        return Ok(false);
    }
    file_matches(part, hash).map_err(|e| e.to_string())
}

/// Whether the file at `path` hashes to `hash`, read in bounded pieces: on a blocking thread, with
/// no writer and no lane permit (an upload's final write, and a HEAD that finishes a crashed one).
fn file_matches(path: &std::path::Path, hash: &str) -> std::io::Result<bool> {
    #[cfg(test)]
    HASHES.with(|c| c.set(c.get() + 1));
    let mut f = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()) == hash)
}

/// Phase 4, on the writer with the claim still held: delegates to the shared `finish_verified`
/// engine (R5 Group B/D, Astra #1/#3/#6/#9).
fn settle_chunk(s: &AppState, hash: &str, total: u64, matches: bool, account: &str) -> Result<Response, BlobError> {
    path(s, hash)?;
    let conn = s.db.write(crate::metrics::current_class());
    let dest = sharded(&s.cfg.blob_dir(), hash);
    // ONE probe: the part path, the declared size and the attribution all come from it, so this
    // route cannot disagree with HEAD or the sweep about where the bytes are (round 6).
    let mut unreadable = false;
    let probe = match probe_upload(&conn, &s.cfg, hash, account) {
        Ok(probe) => probe,
        // The bytes were written and hashed a moment ago, but a part or destination path cannot be
        // inspected. Policy can still be answered (a proof of a stored file needs nothing else), and
        // anything that would have to move or delete bytes must refuse without touching them.
        Err(ProbeError::Unreadable(_)) => {
            unreadable = true;
            None
        }
        Err(ProbeError::Db(e)) => return Err(internal(e)),
    };
    if unreadable {
        let stored: bool = conn
            .query_row("SELECT EXISTS(SELECT 1 FROM blob WHERE hash = ?1)", [hash], |r| r.get(0))
            .map_err(internal)?;
        if !stored {
            // the same answer a suspended or over-quota account gets: refuse, keep everything
            if crate::accounts::suspended(&conn, account).map_err(internal)? {
                return Err(suspended());
            }
            if !crate::accounts::fits_uploading(&conn, &s.cfg, account, total, Some(hash)).map_err(internal)? {
                return Err(quota());
            }
            return Err(internal("a blob path cannot be inspected; the upload is kept for the next sweep"));
        }
    }
    let (part, mime, legacy) = match &probe {
        Some(p) => (p.part.clone(), p.mime.clone(), p.legacy),
        None => match upload_row(&conn, hash, account)? {
            Some(u) => (part_for(&dest, account), u.mime, u.legacy),
            None => (part_for(&dest, account), "application/octet-stream".to_string(), false),
        },
    };
    if !matches {
        // Check suspension before dropping anything.
        if crate::accounts::suspended(&conn, account).map_err(internal)? {
            return Err(suspended());
        }
        // The bytes failed their hash: drop them (and any destination this account attributed).
        if let Some(p) = &probe {
            drop_upload(&conn, p)?;
        }
        return Err(bad("hash_mismatch"));
    }
    // The bytes are verified and the row's bytes are already at the destination (a crash after the
    // rename, or a settle that arrives after one): finish the grant through the post-rename engine
    // instead of renaming a part that no longer exists (round 6, the crash matrix's AfterRename
    // cell - before, `finish_verified` treated the missing part as `PartMissing` and deleted the
    // last record of the stored file).
    if let Some(p) = &probe
        && p.recovery() == Recovery::FinishRename
    {
        return match recover_renamed(&conn, &s.cfg, hash, account, p.size, &p.mime, p.legacy, None, now_ms())? {
            FinishOutcome::Finished => Ok(StatusCode::CREATED.into_response()),
            FinishOutcome::Suspended => Err(suspended()),
            FinishOutcome::OverQuota => Err(quota()),
            FinishOutcome::PartMissing | FinishOutcome::Gone => {
                Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"))
            }
            FinishOutcome::RenameRefused => Err(internal("the stored file could not be renamed")),
        };
    }
    match finish_verified(&conn, &s.cfg, &s.open_uploads, hash, account, total, &mime, &part, legacy, now_ms())? {
        FinishOutcome::Finished => Ok(StatusCode::CREATED.into_response()),
        FinishOutcome::Suspended => Err(suspended()),
        FinishOutcome::OverQuota => Err(quota()),
        FinishOutcome::PartMissing | FinishOutcome::Gone => {
            Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"))
        }
        FinishOutcome::RenameRefused => Err(internal("the stored file could not be renamed")),
    }
}

pub async fn put_blob(
    State(s): State<AppState>,
    Path(hash): Path<String>,
    h: HeaderMap,
    bytes: Bytes,
) -> Result<Response, BlobError> {
    path(&s, &hash)?;
    let (start, end, total) = content_range(&h)?;
    if bytes.is_empty() || bytes.len() > CHUNK_MAX || end - start + 1 != bytes.len() as u64 {
        return Err(bad("invalid_chunk"));
    }
    let limit = s.cfg.limits.max_blob_mb.saturating_mul(1024 * 1024);
    if total > limit {
        return Err(BlobError(StatusCode::PAYLOAD_TOO_LARGE, "blob_too_large"));
    }
    // Acquire the shared upload/purge lock BEFORE `WorkLane::Write` and `db.write` (deadlock-free
    // lock order, R5 Group C / Astra #5).
    let purge_guard = {
        let cfg = s.cfg.clone();
        tokio::task::spawn_blocking(move || UploadPurgeGuard::shared(&cfg))
            .await
            .map_err(|e| internal(format!("{e:#}")))?
            .map_err(internal)?
    };
    // 1. writer: who, whether this chunk may go, and the claim on this account's upload
    let first = {
        let (hash, h) = (hash.clone(), h.clone());
        s.db_task(crate::metrics::current_class(), WorkLane::Write, move |state| {
            claim_chunk_with_guard(&state, &hash, &h, (start, end, total), purge_guard)
        })
        .await
        .map_err(|e| internal(format!("{e:#}")))
    };
    let (account, step) = first??;
    let (claim, part) = match step {
        Chunk::Answer(response) => return Ok(response),
        Chunk::Write { claim, part } => (claim, part),
    };
    // 2 and 3. no writer, no lane permit: the bytes, the fsync and the hash. The claim rides along
    // so a cancelled request cannot release it while this thread is still writing.
    let complete = end + 1 == total;
    let settled = {
        let (hash, bytes, part) = (hash.clone(), bytes.clone(), part.clone());
        tokio::task::spawn_blocking(move || {
            let written = write_chunk(&part, start, &bytes, complete, &hash);
            (claim, written)
        })
        .await
        .map_err(|e| internal(format!("{e:#}")))
    };
    let (claim, written) = settled?;
    let matches = written.map_err(internal)?;
    if !complete {
        return Ok((StatusCode::ACCEPTED, [("upload-offset", (end + 1).to_string())]).into_response());
    }
    // 4. writer: the verdict, the final quota check and the promotion, with the claim held to the end
    let (hash, account) = (hash.clone(), account.clone());
    s.db_task(crate::metrics::current_class(), WorkLane::Write, move |state| {
        let _claim = claim;
        settle_chunk(&state, &hash, total, matches, &account)
    })
    .await
    .map_err(|e| internal(format!("{e:#}")))?
}

pub(crate) fn read_range(h: &HeaderMap, size: u64) -> Result<Option<(u64, u64)>, BlobError> {
    let Some(raw) = h.get(header::RANGE) else { return Ok(None) };
    let text = raw.to_str().map_err(|_| bad("invalid_range"))?;
    let span = text.strip_prefix("bytes=").ok_or(bad("invalid_range"))?;
    if span.contains(',') {
        return Err(bad("invalid_range"));
    }
    let (start, end) = span.split_once('-').ok_or(bad("invalid_range"))?;
    if size == 0 {
        return Err(BlobError(StatusCode::RANGE_NOT_SATISFIABLE, "range_not_satisfiable"));
    }
    let (start, end) = if start.is_empty() {
        let suffix = end.parse::<u64>().map_err(|_| bad("invalid_range"))?;
        (size.saturating_sub(suffix), size - 1)
    } else {
        let start = start.parse::<u64>().map_err(|_| bad("invalid_range"))?;
        let end = if end.is_empty() { size - 1 } else { end.parse::<u64>().map_err(|_| bad("invalid_range"))? };
        (start, end.min(size - 1))
    };
    if start > end || start >= size {
        return Err(BlobError(StatusCode::RANGE_NOT_SATISFIABLE, "range_not_satisfiable"));
    }
    Ok(Some((start, end)))
}

/// The body of a download: `length` bytes from the file's current position, read in
/// [`STREAM_CHUNK`] pieces on the blocking pool (`tokio::fs`), so neither the async worker nor the
/// download's memory grows with the file (SCALING §2). The bytes served and the download's
/// duration are counted as the client takes them; a client that leaves stops both.
fn stream_body(file: tokio::fs::File, length: u64, started: std::time::Instant) -> axum::body::Body {
    struct Reads {
        file: tokio::fs::File,
        left: u64,
        started: std::time::Instant,
    }
    impl Drop for Reads {
        fn drop(&mut self) {
            crate::metrics::get().blob_seconds.since(self.started);
        }
    }
    axum::body::Body::from_stream(futures_util::stream::unfold(
        Reads { file, left: length, started },
        |mut reads| async move {
            use tokio::io::AsyncReadExt;
            if reads.left == 0 {
                return None;
            }
            let want = reads.left.min(STREAM_CHUNK as u64) as usize;
            let mut buf = vec![0u8; want];
            match reads.file.read_exact(&mut buf).await {
                Ok(_) => {
                    reads.left -= want as u64;
                    crate::metrics::get().blob_bytes.fetch_add(want as u64, Ordering::Relaxed);
                    Some((Ok::<_, std::io::Error>(Bytes::from(buf)), reads))
                }
                Err(e) => {
                    // a short read means the stored file lost bytes after it was completed; the
                    // promise in Content-Length can't be kept, so the connection ends with an error
                    reads.left = 0;
                    Some((Err(e), reads))
                }
            }
        },
    ))
}

pub async fn get_blob(
    State(s): State<AppState>,
    Path(hash): Path<String>,
    h: HeaderMap,
) -> Result<Response, BlobError> {
    let started = std::time::Instant::now();
    path(&s, &hash)?;
    // The access check and the file open/seek are blocking work: they run on a
    // write lane (the repair writes), off the async workers, like every database handler since
    // G3b step 1. The response body then streams the file in bounded pieces (SCALING §2).
    let (dest, r, range, file) = s
        .db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
            let dest = path(&s, &hash)?;
            let conn = s.db.write(crate::metrics::current_class());
            let me = authenticate(&s, &conn, &h)?;
            let r = row(&conn, &hash)?.ok_or(BlobError(StatusCode::NOT_FOUND, "not_found"))?;
            if !can_read(&conn, &me.account_id, &hash, &r.uploader)? {
                return Err(BlobError(StatusCode::NOT_FOUND, "not_found"));
            }
            if !r.complete || !dest.is_file() {
                return Err(BlobError(StatusCode::NOT_FOUND, "not_found"));
            }
            let range = read_range(&h, r.size)?;
            let (start, _) = range.unwrap_or((0, 0));
            // one blocking open and seek per download; the reads themselves stream afterwards
            let mut file = std::fs::File::open(&dest).map_err(internal)?;
            if start > 0 {
                file.seek(SeekFrom::Start(start)).map_err(internal)?;
            }
            let file = tokio::fs::File::from_std(file);
            Ok((dest, r, range, file))
        })
        .await
        .map_err(|e| internal(format!("{e:#}")))??;
    let (start, end) = range.unwrap_or((0, r.size.saturating_sub(1)));
    // the same bytes as a whole-file read answered: everything, or the requested span
    let length = if r.size == 0 { 0 } else { end - start + 1 };
    let _ = &dest;
    let mut response = stream_body(file, length, started).into_response();
    *response.status_mut() = if range.is_some() { StatusCode::PARTIAL_CONTENT } else { StatusCode::OK };
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&r.mime).unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    // private: blobs are access-checked, so no shared cache (a CDN in front) may keep them
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=31536000, immutable"));
    // the type is the uploader's word: never sniffed, and never a page that runs script
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; sandbox"));
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    // set here, not left to the body's size hint: the body is a stream, and the response must
    // still be one Content-Length message rather than a chunked one
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    if range.is_some() {
        headers.insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{end}/{}", r.size)).map_err(internal)?,
        );
    }
    Ok(response)
}

#[cfg(test)]
mod tests;
