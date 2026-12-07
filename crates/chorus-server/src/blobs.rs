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
        (self.0, axum::Json(json!({"error": {"code": self.1, "message": self.1, "retry": retry}}))).into_response()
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
    const EXPIRY_MAX: usize = 200;
    // Non-blocking shared lock: `run_notifier` calls us while holding `db.write`, so we must never
    // block behind an exclusive purge lock (which acquires SQLite IMMEDIATE after the lock).
    let Some(_purge_guard) = UploadPurgeGuard::try_shared(cfg)? else {
        return Ok(0);
    };
    repair_orphan_promotions(conn, cfg, open).map_err(|e| anyhow::anyhow!("blob expiry: {}", e.1))?;
    sweep_cleanup(conn, cfg, open, EXPIRY_MAX)?;
    let cutoff = now.saturating_sub(max_age_ms);
    let after = EXPIRY_CURSOR.lock().unwrap_or_else(|e| e.into_inner()).clone();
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
    *EXPIRY_CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = next;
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
fn sweep_cleanup(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    open: &std::sync::Mutex<std::collections::HashSet<(String, String)>>,
    max: usize,
) -> anyhow::Result<()> {
    let after = CLEANUP_CURSOR.lock().unwrap_or_else(|e| e.into_inner()).clone();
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
    *CLEANUP_CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = next;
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
    if account == uploader || holds(conn, hash, account)? {
        return Ok(true);
    }
    if crate::spaces::author_avatar_visible(conn, account, hash).map_err(internal)? {
        return Ok(true);
    }
    if crate::profiles::blob_visible(conn, account, hash).map_err(internal)? {
        return Ok(true);
    }
    // A retained hash is not a grant after a private-chat/front/permission change.
    let principal = crate::api_data::Principal::owner(account);
    let mut view = crate::search_view::CurrentView::new(conn, &principal).map_err(internal)?;
    let mut st = conn
        .prepare_cached(
            "SELECT m.id FROM attachment a JOIN item_attachment ia ON ia.attachment_id=a.id
        AND ia.owner_type='message' JOIN message m ON m.id=ia.owner_id WHERE a.blob_hash=?1 OR a.thumb_blob_hash=?1",
        )
        .map_err(internal)?;
    let ids = st.query_map([hash], |r| r.get::<_, String>(0)).map_err(internal)?;
    for id in ids {
        if view.message(&id.map_err(internal)?).map_err(internal)? {
            return Ok(true);
        }
    }
    let mut st = conn.prepare_cached("SELECT id FROM channel WHERE avatar_blob=?1").map_err(internal)?;
    let ids = st.query_map([hash], |r| r.get::<_, String>(0)).map_err(internal)?;
    for id in ids {
        if view.channel_visible(&id.map_err(internal)?).map_err(internal)? {
            return Ok(true);
        }
    }
    conn.query_row(
        &format!("SELECT EXISTS (
           SELECT 1 FROM custom_emoji e WHERE e.blob_hash = ?1
           UNION ALL SELECT 1 FROM account a WHERE a.avatar_blob = ?1 AND a.id = ?2
           UNION ALL SELECT 1 FROM account a JOIN follow f ON
             ((f.target_account_id = a.id AND f.follower_account_id = ?2 AND f.status = 'active')
              OR (f.follower_account_id = a.id AND f.target_account_id = ?2 AND f.status IN ('requested','active')))
             WHERE a.avatar_blob = ?1
           UNION ALL SELECT 1 FROM account a
             JOIN space_member sm1 ON sm1.account_id = a.id AND sm1.is_present
             JOIN space_member sm2 ON sm2.space_id = sm1.space_id AND sm2.account_id = ?2 AND sm2.is_present
             WHERE a.avatar_blob = ?1
           UNION ALL SELECT 1 FROM member m WHERE (m.avatar_blob = ?1 OR m.banner_blob = ?1)
              AND m.account_id = ?2 AND m.deleted_at IS NULL
           UNION ALL SELECT 1 FROM member_group g WHERE g.avatar_blob = ?1 AND g.account_id = ?2 AND g.deleted_at IS NULL
           UNION ALL SELECT 1 FROM attachment a WHERE (a.blob_hash = ?1 OR a.thumb_blob_hash = ?1)
              AND a.account_id = ?2
           UNION ALL SELECT 1 FROM attachment a
              JOIN item_attachment ia ON ia.attachment_id = a.id AND ia.owner_type = 'post'
              JOIN post p ON p.id = ia.owner_id AND p.deleted_at IS NULL
              WHERE (a.blob_hash = ?1 OR a.thumb_blob_hash = ?1)
                AND {}
           UNION ALL SELECT 1 FROM member m
              -- Body's view or a granted front's (D-084; a revoked grant's row is deleted)
              JOIN follower_front_view fv ON fv.target_account_id = m.account_id AND fv.follower_account_id = ?2
              JOIN follow f ON f.target_account_id = m.account_id AND f.follower_account_id = ?2 AND f.status = 'active'
              WHERE m.avatar_blob = ?1 AND m.deleted_at IS NULL
                AND EXISTS (SELECT 1 FROM json_each(fv.entries) je
                    WHERE json_extract(je.value, '$.subject_type') = 'member'
                      AND json_extract(je.value, '$.subject_id') = m.id)
         )", crate::posts::readable_sql("?2")),
        params![hash, account],
        |r| r.get(0),
    )
    .map_err(internal)
}

/// Whether `account` sent all of a stored file's bytes after someone else uploaded it.
fn holds(conn: &rusqlite::Connection, hash: &str, account: &str) -> Result<bool, BlobError> {
    conn.prepare_cached("SELECT 1 FROM blob_holder WHERE hash = ?1 AND account_id = ?2 AND is_complete")
        .and_then(|mut st| st.exists(params![hash, account]))
        .map_err(internal)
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
        if crate::accounts::suspended(&conn, &me.account_id).map_err(internal)? {
            // a suspended account writes nothing, and resuming an upload is a write. Answer as if
            // there were nothing to resume; the PUT that follows carries the reason and the client
            // sets the file aside (D-167).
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
    #[cfg(test)]
    _resource_probe: crate::backup_resource_probe::Held,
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
        Ok(Self {
            _file: file,
            #[cfg(test)]
            _resource_probe: crate::backup_resource_probe::Held::new(crate::backup_resource_probe::Lock::UploadPurge),
        })
    }

    pub(crate) fn try_shared(cfg: &crate::config::Config) -> std::io::Result<Option<Self>> {
        let file = Self::open(cfg, false)?;
        match file.try_lock_shared() {
            Ok(()) => Ok(Some(Self {
                _file: file,
                #[cfg(test)]
                _resource_probe: crate::backup_resource_probe::Held::new(
                    crate::backup_resource_probe::Lock::UploadPurge,
                ),
            })),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e),
        }
    }

    pub(crate) fn exclusive(cfg: &crate::config::Config) -> std::io::Result<Self> {
        let file = Self::open(cfg, true)?;
        file.lock()?;
        Ok(Self {
            _file: file,
            #[cfg(test)]
            _resource_probe: crate::backup_resource_probe::Held::new(crate::backup_resource_probe::Lock::UploadPurge),
        })
    }
}

/// One purge finisher at a time, across processes, on `<data_dir>/.purge-finish.lock` (D7 round 16,
/// D-496). A committed purge's record is finished by the purge itself, by the next purge, by the
/// server's start and by the CLI, and two of them may hold the same record at once. The finisher
/// holding this lock re-reads the record and re-queues its pool copies only while the record is
/// still there, and deletes it before letting go, so a second finisher can never put pool work back
/// into the queue from a record the first already cleared (after which a pool switch is allowed).
///
/// It is its own lock, not [`UploadPurgeGuard`]: uploads hold that one shared for their whole
/// request, and a purge with no file work (a message without attachments) must never wait for an
/// upload in flight (D1 round 6, Opus 3). Lock order: this lock first, then [`UploadPurgeGuard`]
/// (only for a record with file work), then the SQLite writer. Nothing that holds the upload lock
/// waits for this one.
pub(crate) struct PurgeFinishGuard {
    _file: fs::File,
    #[cfg(test)]
    _resource_probe: crate::backup_resource_probe::Held,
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
                    return Ok(Self {
                        _file: file,
                        #[cfg(test)]
                        _resource_probe: crate::backup_resource_probe::Held::new(
                            crate::backup_resource_probe::Lock::PurgeFinisher,
                        ),
                    });
                }
            }
        }
        file.lock()?;
        Ok(Self {
            _file: file,
            #[cfg(test)]
            _resource_probe: crate::backup_resource_probe::Held::new(crate::backup_resource_probe::Lock::PurgeFinisher),
        })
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
    if crate::accounts::suspended(&conn, &me.account_id).map_err(internal)? {
        return Err(suspended());
    }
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
    if crate::accounts::suspended(&tx, &me.account_id).map_err(internal)? {
        return Err(suspended());
    }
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
mod tests {
    use super::*;

    /// The expiry sweep's cursor is process-wide (as it is in the server, which has one sweep), and
    /// cargo runs these tests in parallel threads: a test whose sweep moves it would make another
    /// test's next pass start part way through its own rows (GLM's review, finding 2). Every test that
    /// sweeps holds this for its whole sequence, starting from an empty cursor.
    fn sweep_lock() -> std::sync::MutexGuard<'static, ()> {
        static SWEEPS: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = SWEEPS.lock().unwrap_or_else(|e| e.into_inner());
        *EXPIRY_CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *CLEANUP_CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = None;
        guard
    }

    /// Round 4 finding 2 (D-098, D-443): an attachment on a reply in a thread under a purged public
    /// parent is still readable. `can_read` delegates to `CurrentView::message`, which must follow
    /// the parent's tombstone rather than treating the missing row as invisible.
    #[test]
    fn an_attachment_on_a_reply_under_a_purged_public_parent_stays_readable() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        let now = 1_790_000_000_000i64;
        let a = "0192f8c2-0000-7000-8000-0000000000a1";
        let b = "0192f8c2-0000-7000-8000-0000000000b2";
        let space = "0192f8c2-0000-7000-8000-0000000000d1";
        let general = "0192f8c2-0000-7000-8000-0000000000c1";
        let thread = "0192f8c2-0000-7000-8000-0000000000c2";
        let parent = "0192f8c2-0000-7000-8000-000000000301";
        let reply = "0192f8c2-0000-7000-8000-000000000302";
        let attachment = "0192f8c2-0000-7000-8000-000000000401";
        let hash = format!("{:x}", Sha256::digest(b"purged-parent-attachment"));
        for who in [a, b] {
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who]).unwrap();
            conn.execute(
                "INSERT INTO scope_access(account_id,scope) VALUES (?1,?2)",
                params![who, format!("space:{space}")],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO space_member(space_id,account_id,role,joined_hlc) VALUES (?1,?2,'admin','0000000000000001')",
                params![space, who],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO space(id,kind,owner_account_id,name,created_at) VALUES (?1,'shared',?2,'S',0)",
            params![space, a],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel(id,space_id,kind,name,created_at) VALUES (?1,?2,'text','general',0)",
            params![general, space],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel(id,space_id,kind,name,parent_message_id,created_at) VALUES (?1,?2,'thread','t',?3,0)",
            params![thread, space, parent],
        )
        .unwrap();
        // the purged parent: no message row, a structured tombstone with where and who could see it
        conn.execute(
            "INSERT INTO op(seq,id,scope,kind,entity_id,payload,v,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at,status)
             VALUES (1,'0192f8c2-0000-7000-8000-000000000501',?1,'message.send',?2,?3,1,'0000000000000001',?4,'d',?5,?5,0,?5,'applied')",
            params![
                format!("space:{space}"),
                parent,
                format!("{{\"purged\":true,\"channel_id\":\"{general}\",\"visibility\":{{\"mode\":\"all\"}}}}"),
                a,
                now
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message(id,channel_id,account_id,occurred_at,received_at,text) VALUES (?1,?2,?3,?4,?4,'reply')",
            params![reply, thread, a, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete) VALUES (?1,5,'text/plain',0,?2,5,1)",
            params![hash, a],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO attachment(id,account_id,blob_hash,filename,mime,size,created_at) VALUES (?1,?2,?3,'f.txt','text/plain',5,0)",
            params![attachment, a, hash],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO item_attachment(owner_type,owner_id,attachment_id,position) VALUES ('message',?1,?2,0)",
            params![reply, attachment],
        )
        .unwrap();

        assert!(
            can_read(&conn, b, &hash, a).unwrap(),
            "an attachment on a reply in a thread under a purged public parent must stay readable"
        );
    }

    /// Round 4 finding 9b: no holder/upload/promotion survives, but a living account names the
    /// hash in a live op. `blob.uploaded_by` must not stay naming the deleted account.
    #[test]
    fn reattributing_a_deleted_uploader_falls_back_to_a_live_op() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        let hash = format!("{:064x}", 55u32);
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,4,'text/plain',0,'gone',4,1)",
            [&hash],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO op(seq,id,scope,kind,entity_id,payload,v,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at,status)
             VALUES (1,'0192f8c2-0000-7000-8000-000000000901','space:s','message.send','m',
                     ?1,1,'0000000000000001','b','d',0,0,0,0,'applied')",
            [format!("{{\"blob_hash\":\"{hash}\"}}")],
        )
        .unwrap();
        reattribute_uploader(&conn, &hash, &["gone".to_string()]).unwrap();
        let now: String =
            conn.query_row("SELECT uploaded_by FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(now, "b", "the file still names the deleted uploader");
    }

    /// D-443 (round 3 finding 7): one table over the same seeded states for every caller that asks
    /// "may this destination go" - the rule itself, a purge's file phase, an upload being dropped,
    /// the orphan-promotion repair and the cleanup sweep. Every cell must agree about the file.
    /// One row of [`every_caller_answers_the_destination_question_the_same_way`]: the seeded state
    /// and what every caller must answer about its destination file.
    struct MatrixCell {
        state: ClaimState,
        may_go_a: bool,
        may_go_empty: bool,
        purge_deletes: bool,
        upload_deletes: Option<bool>,
        repair_deletes: bool,
        promotion_kept: bool,
        sweep_deletes: bool,
    }

    impl MatrixCell {
        #[allow(clippy::too_many_arguments)]
        fn new(
            state: ClaimState,
            may_go_a: bool,
            may_go_empty: bool,
            purge_deletes: bool,
            upload_deletes: Option<bool>,
            repair_deletes: bool,
            promotion_kept: bool,
            sweep_deletes: bool,
        ) -> Self {
            Self {
                state,
                may_go_a,
                may_go_empty,
                purge_deletes,
                upload_deletes,
                repair_deletes,
                promotion_kept,
                sweep_deletes,
            }
        }
    }

    #[test]
    fn every_caller_answers_the_destination_question_the_same_way() {
        use ClaimState::*;
        let _sweep = sweep_lock();
        // (state, may go with A going, may go with nothing going, purge deletes, upload drop
        //  deletes (None = no upload of A to drop), orphan repair deletes, A's promotion stays,
        //  sweep deletes)
        let table = &[
            MatrixCell::new(Unreferenced, true, true, true, None, false, false, true),
            MatrixCell::new(GoingUploader, true, false, true, None, false, false, false),
            MatrixCell::new(SurvivingUploader, false, false, false, None, false, false, false),
            MatrixCell::new(SurvivingHolder, false, false, false, None, false, false, false),
            MatrixCell::new(LiveUpload, false, false, false, None, false, false, false),
            MatrixCell::new(LivePromotion, false, false, false, None, false, false, false),
            MatrixCell::new(SameAccountRePromotion, true, false, true, Some(true), false, true, false),
            MatrixCell::new(OrphanPromotion, true, false, true, None, true, false, false),
            MatrixCell::new(OrphanPromotionWithSurvivor, false, false, false, None, false, false, false),
        ];
        for cell in table {
            let state = cell.state;
            let (may_go_a, may_go_empty) = (cell.may_go_a, cell.may_go_empty);
            let (purge_deletes, upload_deletes, repair_deletes, promotion_kept, sweep_deletes) =
                (cell.purge_deletes, cell.upload_deletes, cell.repair_deletes, cell.promotion_kept, cell.sweep_deletes);
            let going_a = [A.to_string()];

            let s = seeded(state);
            assert_eq!(
                destination_may_go(&s.conn, &s.hash, &going_a, None).unwrap(),
                may_go_a,
                "{state:?}: the rule with A going"
            );
            assert_eq!(
                destination_may_go(&s.conn, &s.hash, &[], None).unwrap(),
                may_go_empty,
                "{state:?}: the rule with nothing going"
            );

            let s = seeded(state);
            let mut named = None;
            let deleted = crate::purge::drop_unused_blob(&s.cfg, &s.conn, &s.hash, &going_a, &mut named).unwrap();
            assert_eq!(deleted, purge_deletes, "{state:?}: the purge's file phase");
            assert_eq!(s.dest.exists(), !purge_deletes, "{state:?}: the purge deleted the wrong file answer");

            let s = seeded(state);
            let probe = probe_upload(&s.conn, &s.cfg, &s.hash, A).unwrap();
            match upload_deletes {
                Some(deletes) => {
                    let probe = probe.unwrap_or_else(|| panic!("{state:?}: the upload is there to drop"));
                    drop_upload(&s.conn, &probe).unwrap();
                    assert_eq!(s.dest.exists(), !deletes, "{state:?}: dropping the upload");
                }
                None => assert!(probe.is_none(), "{state:?}: a probe for an account with no upload"),
            }

            let s = seeded(state);
            repair_single_orphan_promotion(&s.conn, &s.cfg, &s.hash, A).unwrap();
            assert_eq!(s.dest.exists(), !repair_deletes, "{state:?}: the repair gave the wrong destination answer");
            let left: i64 = s
                .conn
                .query_row(
                    "SELECT count(*) FROM blob_promotion WHERE hash = ?1 AND account_id = ?2",
                    rusqlite::params![s.hash, A],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(left, i64::from(promotion_kept), "{state:?}: unexpected blob_promotion count after repair");

            let s = seeded(state);
            s.conn
                .execute(
                    "INSERT INTO blob_cleanup(hash,account_id,name,at) VALUES (?1,?2,?1,0)",
                    rusqlite::params![s.hash, A],
                )
                .unwrap();
            let open = std::sync::Mutex::new(std::collections::HashSet::new());
            sweep_cleanup(&s.conn, &s.cfg, &open, 100).unwrap();
            assert_eq!(s.dest.exists(), !sweep_deletes, "{state:?}: the cleanup sweep");
        }
    }

    /// The accounts and the destination file every matrix state starts from.
    const A: &str = "0192f8c2-0000-7000-8000-0000000000f1";
    const B: &str = "0192f8c2-0000-7000-8000-0000000000f2";

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum ClaimState {
        Unreferenced,
        GoingUploader,
        SurvivingUploader,
        SurvivingHolder,
        LiveUpload,
        LivePromotion,
        SameAccountRePromotion,
        OrphanPromotion,
        OrphanPromotionWithSurvivor,
    }

    struct Seeded {
        conn: rusqlite::Connection,
        cfg: crate::config::Config,
        _dir: TempDir,
        hash: String,
        dest: std::path::PathBuf,
    }

    fn seeded(state: ClaimState) -> Seeded {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-matrix-{}", rand::random::<u64>())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        for (who, handle) in [(A, "a"), (B, "b")] {
            conn.execute(
                "INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?2,0)",
                rusqlite::params![who, handle],
            )
            .unwrap();
        }
        let hash = format!("{:064x}", 0xABu8);
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, b"destination bytes").unwrap();
        let hash_ref = hash.as_str();
        match state {
            ClaimState::Unreferenced => {}
            ClaimState::GoingUploader => {
                conn.execute(
                    "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                     VALUES (?1,17,'image/png',0,?2,17,1)",
                    rusqlite::params![hash_ref, A],
                )
                .unwrap();
            }
            ClaimState::SurvivingUploader => {
                conn.execute(
                    "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                     VALUES (?1,17,'image/png',0,?2,17,1)",
                    rusqlite::params![hash_ref, B],
                )
                .unwrap();
            }
            ClaimState::SurvivingHolder => {
                conn.execute(
                    "INSERT INTO blob_holder(hash,account_id,received,matches,is_complete) VALUES (?1,?2,17,1,1)",
                    rusqlite::params![hash_ref, B],
                )
                .unwrap();
            }
            ClaimState::LiveUpload => {
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                     VALUES (?1,?2,17,'image/png',17,0,'receiving')",
                    rusqlite::params![hash_ref, B],
                )
                .unwrap();
            }
            ClaimState::LivePromotion => {
                conn.execute(
                    "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,?2,17,'image/png',0)",
                    rusqlite::params![hash_ref, B],
                )
                .unwrap();
            }
            ClaimState::SameAccountRePromotion => {
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                     VALUES (?1,?2,17,'image/png',17,0,'renamed')",
                    rusqlite::params![hash_ref, A],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,?2,17,'image/png',0)",
                    rusqlite::params![hash_ref, A],
                )
                .unwrap();
            }
            ClaimState::OrphanPromotion => {
                conn.execute(
                    "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,?2,17,'image/png',0)",
                    rusqlite::params![hash_ref, A],
                )
                .unwrap();
            }
            ClaimState::OrphanPromotionWithSurvivor => {
                conn.execute(
                    "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,?2,17,'image/png',0)",
                    rusqlite::params![hash_ref, A],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO blob_holder(hash,account_id,received,matches,is_complete) VALUES (?1,?2,17,1,1)",
                    rusqlite::params![hash_ref, B],
                )
                .unwrap();
            }
        }
        Seeded { conn, cfg, _dir: dir, hash, dest }
    }

    /// Finding 1 (round 4): a suspended second uploader entering `finish_verified` must not strip
    /// another account's parked `renamed` `blob_promotion`, which would turn `FinishRename` into
    /// `Retire` and destroy A's verified bytes on recovery.
    #[test]
    fn a_suspended_second_uploader_does_not_strip_a_parked_renamed_promotion() {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-parked-promo-{}", rand::random::<u64>())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        for (who, handle) in [(A, "a"), (B, "b")] {
            conn.execute(
                "INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?2,0)",
                rusqlite::params![who, handle],
            )
            .unwrap();
        }
        crate::accounts::suspend(&conn, B, "suspended", 1).unwrap();

        let bytes = vec![0x42u8; 64];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let size = bytes.len() as u64;
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, &bytes).unwrap();
        // A's parked renamed upload (no part, no blob row, live blob_upload + blob_promotion)
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
             VALUES (?1,?2,?3,'image/png',?3,0,'renamed')",
            rusqlite::params![hash, A, size as i64],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,?2,?3,'image/png',0)",
            rusqlite::params![hash, A, size as i64],
        )
        .unwrap();
        // Suspended B's verified part of the same hash
        let b_part = part_for(&dest, B);
        std::fs::write(&b_part, &bytes).unwrap();
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
             VALUES (?1,?2,?3,'image/png',?3,0,'receiving')",
            rusqlite::params![hash, B, size as i64],
        )
        .unwrap();

        let open = std::sync::Mutex::new(std::collections::HashSet::new());
        let outcome = finish_verified(&conn, &cfg, &open, &hash, B, size, "image/png", &b_part, false, 10).unwrap();
        assert_eq!(outcome, FinishOutcome::Suspended);

        let promo_owner = promotion_owner_raw(&conn, &hash).unwrap();
        assert_eq!(promo_owner.as_deref(), Some(A), "A's parked promotion must stay intact");
        let probe = probe_upload(&conn, &cfg, &hash, A).unwrap().unwrap();
        assert_eq!(probe.recovery(), Recovery::FinishRename);
        assert!(dest.exists());
    }

    /// Finding 14 (round 3): `recover_upload` caught every error as "the rename is refused for
    /// now", which swallowed SQLite errors too. Only `FinishOutcome::RenameRefused` defers now.
    #[test]
    fn a_database_error_in_recovery_is_not_a_refused_rename() {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-recov-db-{}", rand::random::<u64>())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        let bytes = vec![0x71u8; 64];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let size = bytes.len() as i64;
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, &bytes).unwrap();
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
             VALUES (?1,'a',?2,'image/png',?2,0,'renamed')",
            rusqlite::params![hash, size],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',?2,'image/png',0)",
            rusqlite::params![hash, size],
        )
        .unwrap();
        let probe = probe_upload(&conn, &cfg, &hash, "a").unwrap().unwrap();
        assert!(matches!(probe.recovery(), Recovery::FinishRename));
        // the database stops answering the query the finish needs
        conn.execute("DROP TABLE blob_upload", []).unwrap();
        let open = std::sync::Mutex::new(std::collections::HashSet::new());
        let result = recover_upload(&conn, &cfg, &open, &probe, 0);
        assert!(result.is_err(), "a database error was swallowed as a refused rename");
    }

    /// A directory that removes itself when the test ends, pass or fail.
    struct TempDir(std::path::PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Finding 3 (round 3): "no account is being erased" is not "delete regardless". A live claim
    /// in any of the four blob tables keeps the file; an empty `going` used to return `Ok(true)`.
    #[test]
    fn destination_may_go_with_empty_going_keeps_any_live_claim() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
        let held = format!("{:064x}", 5u8);
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,1,'image/png',0,'b',1,1)",
            [&held],
        )
        .unwrap();
        assert!(!destination_may_go(&conn, &held, &[], None).unwrap(), "an empty going set deleted a live file");
        // the same answer for a holder, an upload in progress and a rename attribution
        let holder = format!("{:064x}", 6u8);
        conn.execute(
            "INSERT INTO blob_holder(hash,account_id,received,matches,is_complete) VALUES (?1,'b',1,1,1)",
            [&holder],
        )
        .unwrap();
        assert!(!destination_may_go(&conn, &holder, &[], None).unwrap());
        let uploading = format!("{:064x}", 7u8);
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
             VALUES (?1,'b',1,'image/png',1,0,'receiving')",
            [&uploading],
        )
        .unwrap();
        assert!(!destination_may_go(&conn, &uploading, &[], None).unwrap());
        let promoting = format!("{:064x}", 8u8);
        conn.execute(
            "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'b',1,'image/png',0)",
            [&promoting],
        )
        .unwrap();
        assert!(!destination_may_go(&conn, &promoting, &[], None).unwrap());
        // and a destination nothing claims may still go
        assert!(destination_may_go(&conn, &format!("{:064x}", 9u8), &[], None).unwrap());
    }

    /// Finding 3 (round 3): `sweep_cleanup` passed the cleanup record's account as `going`, so a
    /// destination the same account had re-promoted was unlinked under its live promotion.
    #[test]
    fn sweep_cleanup_keeps_a_destination_re_promoted_by_the_same_account() {
        let _sweep = sweep_lock();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-sweep-{}", rand::random::<u64>())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let hash = format!("{:064x}", 7u8);
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, b"verified bytes").unwrap();
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
             VALUES (?1,'a',14,'image/png',14,0,'renamed')",
            [&hash],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',14,'image/png',0)",
            [&hash],
        )
        .unwrap();
        conn.execute("INSERT INTO blob_cleanup(hash,account_id,name,at) VALUES (?1,'a',?1,0)", [&hash]).unwrap();
        let open = std::sync::Mutex::new(std::collections::HashSet::new());
        sweep_cleanup(&conn, &cfg, &open, 100).unwrap();
        assert!(dest.exists(), "the sweep deleted a destination the same account's promotion still owns");
        let left: i64 = conn.query_row("SELECT count(*) FROM blob_cleanup", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 0, "the stale destination cleanup record stays");
    }

    /// D-167 finding 4: an upload that was started and abandoned is dropped (its row and its
    /// `.part`), so its declared bytes stop holding quota; one whose complete file was already in
    /// place when the server stopped (a crash after the verified rename) is finished, not dropped.
    #[test]
    fn abandoned_uploads_are_dropped_and_a_renamed_file_is_completed() {
        let _sweep = sweep_lock();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-expire-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();

        let now = 10 * 86_400_000;
        let stale = format!("{:064x}", 1u8);
        let fresh = format!("{:064x}", 2u8);
        let renamed = format!("{:064x}", 3u8);
        let insert = |hash: &str, size: u64, at: i64, received: u64| {
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                 VALUES (?1,'a',?2,'image/png',?4,?3)",
                rusqlite::params![hash, size as i64, at, received as i64],
            )
            .unwrap();
        };
        let old = now - UPLOAD_TTL_MS - 1;
        insert(&stale, 4096, old, 1024);
        insert(&fresh, 4096, now, 1024);
        insert(&renamed, 4096, old, 4096);
        let part = sharded(&cfg.blob_dir(), &stale).with_extension("a.part");
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::write(&part, vec![7u8; 1024]).unwrap();
        let done = sharded(&cfg.blob_dir(), &renamed);
        std::fs::create_dir_all(done.parent().unwrap()).unwrap();
        std::fs::write(&done, vec![9u8; 4096]).unwrap();
        // the rename is attributed before it happens; a file with no record is not this row's
        conn.execute(
            "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',4096,'image/png',0)",
            [&renamed],
        )
        .unwrap();
        let unrecorded = format!("{:064x}", 4u8);
        insert(&unrecorded, 4096, old, 4096);
        let stranger = sharded(&cfg.blob_dir(), &unrecorded);
        std::fs::write(&stranger, vec![8u8; 4096]).unwrap();

        let dropped = expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
        assert_eq!(dropped, 3, "the stale one, the renamed one, and the unattributed one");
        let upload = |hash: &str| -> Option<u64> {
            conn.query_row("SELECT received FROM blob_upload WHERE hash = ?1", [hash], |r| {
                r.get::<_, i64>(0).map(|v| v as u64)
            })
            .optional()
            .unwrap()
        };
        let file = |hash: &str| -> Option<(u64, bool)> {
            conn.query_row("SELECT received, is_complete FROM blob WHERE hash = ?1", [hash], |r| {
                Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? != 0))
            })
            .optional()
            .unwrap()
        };
        assert_eq!(upload(&stale), None, "abandoned: the row is gone");
        assert!(!part.exists(), "and so is the part file");
        assert_eq!(upload(&fresh), Some(1024), "an upload still in progress is left alone");
        assert_eq!(file(&renamed), Some((4096, true)), "a rename with its record is promoted, not dropped");
        assert!(done.exists(), "and its bytes stay");
        assert_eq!(upload(&unrecorded), None, "no record of the rename: the row is not adopted");
        assert_eq!(file(&unrecorded), None, "and no blob row is invented");
        assert!(stranger.exists(), "the file stays for an operator, never attributed by absence");
    }

    /// Sol-6: a suspension that lands while the bytes are written, hashed or compared must still stop
    /// the settle from storing a file or granting a holder. The claim's check was a moment earlier; each
    /// settle re-checks under the writer. Nothing is dropped: after a resume the same upload finishes.
    #[test]
    fn suspending_between_upload_claim_and_settle_blocks_promotion() {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-suspend-settle-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let s = shared_for_a(&cfg);
        let count = |sql: &str, hash: &str| -> i64 {
            s.db.write(crate::metrics::Class::Other).query_row(sql, [hash], |r| r.get(0)).unwrap()
        };
        let bytes = vec![9u8; 4096];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let dest = sharded(&cfg.blob_dir(), &hash);
        let part = part_for(&dest, "a");
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::write(&part, &bytes).unwrap();
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                 VALUES (?1,'a',4096,'image/png',4096,?2)",
                rusqlite::params![hash, crate::now_ms()],
            )
            .unwrap();
            crate::accounts::suspend(&conn, "a", "test", crate::now_ms()).unwrap();
        }

        // the last PUT's settle
        match settle_chunk(&s, &hash, 4096, true, "a") {
            Err(e) => assert_eq!((e.0.as_u16(), e.1), (403, "suspended")),
            Ok(_) => panic!("a suspended account stored a file after its claim"),
        }
        assert_eq!(count("SELECT count(*) FROM blob WHERE hash = ?1", &hash), 0, "nothing stored");
        assert!(part.exists() && !dest.exists(), "and the part is kept for after a resume");
        assert_eq!(count("SELECT count(*) FROM blob_upload WHERE hash = ?1", &hash), 1, "with its row");

        // HEAD's settle of the same complete part
        let claim = s.claim_upload(&hash, "a").unwrap();
        let r = head_settle(&s, &hash, "a", 4096, "image/png", &part, true, claim).unwrap();
        assert_eq!(r.status(), StatusCode::NOT_FOUND, "a suspended HEAD finishes nothing");
        assert_eq!(count("SELECT count(*) FROM blob WHERE hash = ?1", &hash), 0);
        assert!(part.exists());

        // a proof's settle of another account's file (now staged identically in `blob_upload`)
        let theirs = vec![5u8; 2048];
        let other = format!("{:x}", Sha256::digest(&theirs));
        let other_part = part_for(&sharded(&cfg.blob_dir(), &other), "a");
        std::fs::create_dir_all(other_part.parent().unwrap()).unwrap();
        std::fs::write(&other_part, &theirs).unwrap();
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
            conn.execute(
                "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                 VALUES (?1,2048,'image/png',0,'b',2048,1)",
                [&other],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                 VALUES (?1,'a',2048,'image/png',2048,?2)",
                rusqlite::params![other, crate::now_ms()],
            )
            .unwrap();
        }
        match settle_chunk(&s, &other, 2048, true, "a") {
            Err(e) => assert_eq!((e.0.as_u16(), e.1), (403, "suspended")),
            Ok(_) => panic!("a suspended account was granted a holder after its claim"),
        }
        assert_eq!(count("SELECT count(*) FROM blob_holder WHERE hash = ?1 AND is_complete", &other), 0);

        // Astra #8: expiry past the upload TTL while still suspended must preserve BOTH deferred
        // complete parts (new upload and proof) so resuming still finishes them.
        {
            let _sweep = sweep_lock();
            let future = crate::now_ms() + UPLOAD_TTL_MS + 1_000;
            let conn = s.db.write(crate::metrics::Class::Other);
            expire_uploads(&conn, &cfg, future, UPLOAD_TTL_MS, &open_set()).unwrap();
        }
        assert!(part.exists(), "complete part of new upload survives expiry while suspended (Astra #8)");
        assert!(other_part.exists(), "complete part of proof survives expiry while suspended (Astra #8)");
        assert_eq!(count("SELECT count(*) FROM blob_upload WHERE hash = ?1", &hash), 1);
        assert_eq!(count("SELECT count(*) FROM blob_upload WHERE hash = ?1", &other), 1);

        // resumed: the kept uploads both finish cleanly
        crate::accounts::resume(&s.db.write(crate::metrics::Class::Other), "a", crate::now_ms()).unwrap();
        settle_chunk(&s, &hash, 4096, true, "a").unwrap();
        assert_eq!(count("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete", &hash), 1);
        settle_chunk(&s, &other, 2048, true, "a").unwrap();
        assert_eq!(count("SELECT count(*) FROM blob_holder WHERE hash = ?1 AND is_complete", &other), 1);
    }

    /// Sol-5: the expiry sweep's finish of a crashed rename stores a file, so it owes the quota. Over
    /// the limit it leaves the row, the record and the file for a later pass; under it, that pass
    /// promotes.
    #[test]
    fn expiry_recovery_honours_a_lowered_quota() {
        let _sweep = sweep_lock();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-expire-quota-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let now = 10 * 86_400_000;
        let old = now - UPLOAD_TTL_MS - 1;
        let hash = format!("{:064x}", 61u32);
        let size = 4096u64;
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, vec![7u8; size as usize]).unwrap();
        conn.execute(
            "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',?2,'image/png',0)",
            rusqlite::params![hash, size as i64],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'a',?2,'image/png',?2,?3)",
            rusqlite::params![hash, size as i64, old],
        )
        .unwrap();
        crate::accounts::set_quota(&conn, "a", Some(1024), now).unwrap();

        expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
        let row: i64 =
            conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        let blob: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!((row, blob), (1, 0), "over the limit: not promoted, and nothing forgotten");
        assert!(dest.exists(), "the verified file stays for a later pass");

        crate::accounts::set_quota(&conn, "a", Some(16 * 1024), now).unwrap();
        expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
        let uploads: i64 =
            conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        let complete: i64 = conn
            .query_row("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete = 1", [&hash], |r| r.get(0))
            .unwrap();
        assert_eq!((uploads, complete), (0, 1), "under the limit again: finished");
    }

    /// Round 6 (Opus 2): "was there a crash after the rename?" is ONE probe, and a filesystem error
    /// on the destination is never "nothing to recover". A renamed upload whose destination cannot
    /// be inspected keeps its row, its attribution and its bytes; the next sweep, once the path can
    /// be read, finishes it. (Before: expiry read the error as `false` and dropped the row, the
    /// attribution and eventually the only record of the file.)
    #[test]
    fn expiry_keeps_a_renamed_upload_whose_destination_cannot_be_read() {
        let _sweep = sweep_lock();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-expire-unreadable-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let now = 10 * 86_400_000;
        let old = now - UPLOAD_TTL_MS - 1;
        let bytes = vec![7u8; 4096];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let size = bytes.len() as i64;
        let dest = sharded(&cfg.blob_dir(), &hash);
        // A directory where the stored file should be: `metadata` answers with an error, exactly
        // like an EIO or an unreadable shard directory.
        std::fs::create_dir_all(dest.join("held")).unwrap();
        conn.execute(
            "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',?2,'image/png',0)",
            rusqlite::params![hash, size],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
             VALUES (?1,'a',?2,'image/png',?2,?3,'renamed')",
            rusqlite::params![hash, size, old],
        )
        .unwrap();

        expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
        let count = |sql: &str| -> i64 { conn.query_row(sql, [&hash], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT count(*) FROM blob_upload WHERE hash = ?1"), 1, "the row stays");
        assert_eq!(count("SELECT count(*) FROM blob_promotion WHERE hash = ?1"), 1, "its attribution stays");
        assert_eq!(count("SELECT count(*) FROM blob WHERE hash = ?1"), 0, "nothing promoted blind");
        assert_eq!(count("SELECT count(*) FROM blob_cleanup WHERE hash = ?1"), 0, "nothing recorded for a live file");

        // The destination can be read again: the bytes are the stored file and the sweep finishes it.
        std::fs::remove_dir_all(&dest).unwrap();
        std::fs::write(&dest, &bytes).unwrap();
        expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
        assert_eq!(count("SELECT count(*) FROM blob_upload WHERE hash = ?1"), 0, "the rename is finished");
        assert_eq!(count("SELECT count(*) FROM blob_promotion WHERE hash = ?1"), 0, "attribution cleared");
        assert_eq!(count("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete = 1"), 1, "stored");
        assert!(file_matches(&dest, &hash).unwrap(), "and the bytes are the verified file");
    }

    /// Round 6: startup is an entry point too. An upload a crash left `verified` or `renamed` is
    /// resolved through the same probe when the server starts: finished if policy allows, deferred
    /// (nothing dropped) if the account is suspended, retired if nothing of it is left.
    #[test]
    fn startup_resolves_a_crashed_upload_through_the_shared_probe() {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-startup-recover-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let live_bytes = vec![0x5Au8; 1024];
        let live_hash = format!("{:x}", Sha256::digest(&live_bytes));
        let held_bytes = vec![0xA5u8; 1024];
        let held_hash = format!("{:x}", Sha256::digest(&held_bytes));
        let gone_hash = format!("{:064x}", 4242u32);
        {
            let mut conn = crate::db::open(&cfg.db_path()).unwrap();
            crate::db::migrate(&mut conn).unwrap();
            for who in ["a", "b"] {
                conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who])
                    .unwrap();
            }
            std::fs::create_dir_all(sharded(&cfg.blob_dir(), &live_hash).parent().unwrap()).unwrap();
            std::fs::create_dir_all(sharded(&cfg.blob_dir(), &held_hash).parent().unwrap()).unwrap();
            std::fs::write(sharded(&cfg.blob_dir(), &live_hash), &live_bytes).unwrap();
            std::fs::write(sharded(&cfg.blob_dir(), &held_hash), &held_bytes).unwrap();
            for (hash, who, size) in [(&live_hash, "a", live_bytes.len()), (&held_hash, "b", held_bytes.len())] {
                conn.execute(
                    "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,?2,?3,'image/png',0)",
                    rusqlite::params![hash, who, size as i64],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                     VALUES (?1,?2,?3,'image/png',?3,0,'renamed')",
                    rusqlite::params![hash, who, size as i64],
                )
                .unwrap();
            }
            // A row whose bytes are gone: startup retires it instead of leaving it to hold quota.
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                 VALUES (?1,'a',8,'image/png',8,0,'verified')",
                [&gone_hash],
            )
            .unwrap();
            crate::accounts::suspend(&conn, "b", "startup-test", crate::now_ms()).unwrap();
        }

        let conn = crate::db::open(&cfg.db_path()).unwrap();
        let s = crate::app::Shared::new(conn, cfg.clone()).unwrap();
        let counts = |hash: &str| -> (i64, i64, i64) {
            let conn = s.db.write(crate::metrics::Class::Other);
            (
                conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [hash], |r| r.get(0)).unwrap(),
                conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [hash], |r| r.get(0)).unwrap(),
                conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [hash], |r| r.get(0)).unwrap(),
            )
        };
        assert_eq!(counts(&live_hash), (0, 0, 1), "the live account's crashed rename is finished at startup");
        assert_eq!(counts(&held_hash), (1, 1, 0), "a suspended account's is kept, not dropped");
        assert!(sharded(&cfg.blob_dir(), &held_hash).is_file(), "and so are its bytes");
        assert_eq!(counts(&gone_hash), (0, 0, 0), "a row with no bytes is retired");
        s.shutdown();
    }

    /// Round 6 (Hydrogen 1, Opus 4): operator policy never deletes bytes the account already sent.
    /// A verified upload over a lowered quota is kept (state `verified`, its part on disk) and
    /// answered 507; once the quota allows it, the same upload finishes. The same rule on both sides
    /// of the rename: `recover_renamed` already deferred the post-rename case.
    #[test]
    fn a_verified_upload_is_kept_while_the_quota_refuses_it() {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-quota-keep-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let s = shared_for_a(&cfg);
        let bytes = vec![0x31u8; 4096];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let dest = sharded(&cfg.blob_dir(), &hash);
        let part = part_for(&dest, "a");
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::write(&part, &bytes).unwrap();
        let now = 1_790_000_000_000i64;
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                 VALUES (?1,'a',?2,'application/octet-stream',?2,?3,'verified')",
                rusqlite::params![hash, bytes.len() as i64, now],
            )
            .unwrap();
            crate::accounts::set_quota(&conn, "a", Some(1024), now).unwrap();
        }

        // the last PUT's settle: refused, and nothing is thrown away
        let claim = s.claim_upload(&hash, "a").unwrap();
        match settle_chunk(&s, &hash, bytes.len() as u64, true, "a") {
            Err(e) => assert_eq!((e.0.as_u16(), e.1), (507, "quota")),
            Ok(_) => panic!("over the limit"),
        }
        drop(claim);
        let kept = |s: &AppState| -> (i64, String, bool) {
            let conn = s.db.write(crate::metrics::Class::Other);
            let row: (i64, String) = conn
                .query_row("SELECT count(*), coalesce(max(state), '') FROM blob_upload WHERE hash = ?1", [&hash], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .unwrap();
            let blob: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
            (row.0, row.1, blob == 0)
        };
        assert_eq!(kept(&s), (1, "verified".to_string(), true), "the verified part and its durable state stay");
        assert!(part.exists(), "its bytes stay");

        // HEAD while over the limit: 507, still kept
        let claim = s.claim_upload(&hash, "a").unwrap();
        match head_settle(&s, &hash, "a", bytes.len() as u64, "application/octet-stream", &part, true, claim) {
            Err(e) => assert_eq!((e.0.as_u16(), e.1), (507, "quota")),
            Ok(_) => panic!("over the limit"),
        }
        assert_eq!(kept(&s), (1, "verified".to_string(), true));

        // the expiry sweep must not delete it either
        {
            let _sweep = sweep_lock();
            let conn = s.db.write(crate::metrics::Class::Other);
            expire_uploads(&conn, &cfg, now + UPLOAD_TTL_MS + 1, UPLOAD_TTL_MS, &open_set()).unwrap();
        }
        assert_eq!(kept(&s), (1, "verified".to_string(), true), "a late upload over the limit is kept, not swept");
        assert!(part.exists());

        // quota restored: the same bytes finish
        crate::accounts::set_quota(&s.db.write(crate::metrics::Class::Other), "a", Some(16 * 1024), now).unwrap();
        let claim = s.claim_upload(&hash, "a").unwrap();
        assert_eq!(
            head_settle(&s, &hash, "a", bytes.len() as u64, "application/octet-stream", &part, true, claim)
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(kept(&s), (0, String::new(), false), "stored once the quota allows it");
        assert!(file_matches(&dest, &hash).unwrap(), "with the verified bytes");
        s.shutdown();
    }

    /// Round 6 (Hydrogen 2): a deferred post-rename upload's duplicate legacy part is retired when
    /// the deferral happens, so the next sweep sees the row as it left it (destination, no part) and
    /// finishes it after resume instead of hashing a stale copy.
    #[test]
    fn recover_renamed_suspended_retires_the_legacy_part_it_no_longer_needs() {
        let _sweep = sweep_lock();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-extra-part-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let now = 10 * 86_400_000;
        let old = now - UPLOAD_TTL_MS - 1;
        let bytes = vec![0x42u8; 2048];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let size = bytes.len() as i64;
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, &bytes).unwrap();
        let legacy_part = dest.with_extension("part");
        std::fs::write(&legacy_part, &bytes).unwrap();
        conn.execute(
            "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',?2,'image/png',0)",
            rusqlite::params![hash, size],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,legacy,state)
             VALUES (?1,'a',?2,'image/png',?2,?3,1,'renamed')",
            rusqlite::params![hash, size, old],
        )
        .unwrap();
        crate::accounts::suspend(&conn, "a", "r6-extra", now).unwrap();

        expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
        assert!(!legacy_part.exists(), "the duplicate legacy part goes when the rename is deferred");
        let rows: i64 =
            conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1, "the deferred upload itself stays");
        assert!(dest.exists(), "and so does its destination");

        crate::accounts::resume(&conn, "a", now + 1).unwrap();
        expire_uploads(&conn, &cfg, now + 2, UPLOAD_TTL_MS, &open_set()).unwrap();
        let complete: i64 = conn
            .query_row("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete = 1", [&hash], |r| r.get(0))
            .unwrap();
        assert_eq!(complete, 1, "after resume the deferred rename is finished");
        assert!(file_matches(&dest, &hash).unwrap());
    }

    /// Round 6 (Opus 1, D-455): another account's stale `blob_promotion` must not answer a verified
    /// sender 409. The caller's own part has been hash-checked, so its bytes are identical to
    /// anything the other account renamed; in the same transaction that would have recorded the
    /// conflict, the caller takes the attribution over, renames its part into place and is granted
    /// the file. The answer is then the same as for an absent hash - no existence oracle, no client
    /// loop.
    #[test]
    fn a_verified_sender_takes_over_a_stale_foreign_promotion() {
        let bytes = vec![0x5Eu8; 2048];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let size = bytes.len() as i64;
        // the states another account can be stuck in: a crash after recording the rename (part on
        // disk), the rename done but deferred by suspension, and the rename done and waiting
        for (label, state, destination, suspended) in [
            ("crashed_after_the_record", "verified", false, false),
            ("renamed_while_suspended", "renamed", true, true),
            ("renamed_and_waiting", "renamed", true, false),
        ] {
            let dir = TempDir(
                std::env::temp_dir().join(format!("chorus-r6-takeover-{state}-{suspended}-{}", rand::random::<u64>())),
            );
            std::fs::create_dir_all(dir.0.clone()).unwrap();
            let mut cfg = crate::config::Config::default();
            cfg.server.data_dir = dir.0.clone();
            let s = shared_for_a(&cfg);
            let dest = sharded(&cfg.blob_dir(), &hash);
            let part_b = part_for(&dest, "b");
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            {
                let conn = s.db.write(crate::metrics::Class::Other);
                conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                     VALUES (?1,'b',?2,'application/octet-stream',?2,0,?3)",
                    rusqlite::params![hash, size, state],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                     VALUES (?1,'b',?2,'application/octet-stream',0)",
                    rusqlite::params![hash, size],
                )
                .unwrap();
                if suspended {
                    crate::accounts::suspend(&conn, "b", "takeover-test", 1).unwrap();
                }
            }
            if destination {
                std::fs::write(&dest, &bytes).unwrap();
            } else {
                std::fs::write(&part_b, &bytes).unwrap();
            }

            // A sends the whole file in one chunk: its part is hash-checked, then settled.
            let (_, step) = claim_chunk(&s, &hash, &alice_headers(), (0, size as u64 - 1, size as u64)).unwrap();
            let Chunk::Write { claim, part } = step else { panic!("{label}: expected a write") };
            assert!(write_chunk(&part, 0, &bytes, true, &hash).unwrap());
            let settled = settle_chunk(&s, &hash, size as u64, true, "a");
            drop(claim);
            let response = settled.unwrap_or_else(|e| panic!("{label}: {} {}", e.0, e.1));
            assert_eq!(response.status(), StatusCode::CREATED, "{label}: the same answer as an absent hash");

            let conn = s.db.write(crate::metrics::Class::Other);
            let donor: Option<String> =
                conn.query_row("SELECT uploaded_by FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).ok();
            let promotions: i64 =
                conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
            assert_eq!(donor.as_deref(), Some("a"), "{label}: the verified sender's file is stored");
            assert_eq!(promotions, 0, "{label}: the stale attribution is gone");
            assert!(file_matches(&dest, &hash).unwrap(), "{label}: the stored bytes are the verified ones");
            // the other account keeps its own row and bytes: its next touch finds the attribution
            // gone and retires its row (or, with the bytes in a part, finishes as a holder)
            let b_row: i64 = conn
                .query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1 AND account_id = 'b'", [&hash], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(b_row, 1, "{label}: the other account's upload is not touched");
            assert_files_accounted(&conn, &cfg);
            drop(conn);
            s.shutdown();
        }
    }

    /// Round 6 (Hydrogen 3): a drop deletes the attribution in the commit that records the files,
    /// and only then unlinks them. A crash - or a file that will not unlink yet - therefore leaves a
    /// row with no attribution, which the probe reads as "retire", never as a finished rename. Before,
    /// the part went first and a crash there let the next sweep promote a stale `dest` of the right
    /// length as verified bytes.
    #[test]
    fn a_drop_removes_the_attribution_before_it_unlinks() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                FAIL_DROP_UNLINK.with(|c| c.set(false));
            }
        }

        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-drop-order-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let size = 1024u64;
        // The stale destination the old crash window could promote: exactly `size` bytes of garbage,
        // and no blob row for it.
        let stale = vec![0x11u8; size as usize];
        let hash = format!("{:064x}", 777u32);
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, &stale).unwrap();
        let part = part_for(&dest, "a");
        std::fs::write(&part, vec![0x22u8; size as usize]).unwrap();
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
             VALUES (?1,'a',?2,'image/png',?2,0,'verified')",
            rusqlite::params![hash, size as i64],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',?2,'image/png',0)",
            rusqlite::params![hash, size as i64],
        )
        .unwrap();

        // The part will not unlink: as if the process stopped right after the attribution commit.
        FAIL_DROP_UNLINK.with(|c| c.set(true));
        let _reset = Reset;
        let probe = probe_upload(&conn, &cfg, &hash, "a").unwrap().expect("a row");
        assert!(!drop_upload(&conn, &probe).unwrap(), "the file did not go, so the row stays");
        let promotion: i64 =
            conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(promotion, 0, "the attribution is gone before the unlink was even attempted");
        let rows: i64 =
            conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1, "the row keeps the reservation while its file is still here");
        assert!(dest.exists() && part.exists(), "both files are still on disk");

        // Whatever happens next, the stale destination is never promoted: the probe calls this row
        // (no attribution, bytes still in the part) a verify, and the hash decides.
        let probe = probe_upload(&conn, &cfg, &hash, "a").unwrap().expect("a row");
        assert_eq!(probe.recovery(), Recovery::Verify { part: part.clone() });
        FAIL_DROP_UNLINK.with(|c| c.set(false));
        let _sweep = sweep_lock();
        expire_uploads(&conn, &cfg, 10 * 86_400_000, UPLOAD_TTL_MS, &open_set()).unwrap();
        let blobs: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(blobs, 0, "garbage bytes were never stored as verified");
        let rows: i64 =
            conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "the mismatching part is dropped once it can go");
    }

    /// Round 6 (Hydrogen 4a): startup recovery takes the shared upload/purge lock every upload
    /// holds, so it waits for a purge running in another process instead of racing the projection
    /// rebuild and failing on "database is locked".
    #[test]
    fn startup_recovery_waits_for_a_purge_holding_the_lock() {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-startup-lock-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        {
            let mut conn = crate::db::open(&cfg.db_path()).unwrap();
            crate::db::migrate(&mut conn).unwrap();
        }
        // a purge is running: the exclusive lock is held
        let guard = UploadPurgeGuard::exclusive(&cfg).unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        let thread_cfg = cfg.clone();
        let startup = std::thread::spawn(move || {
            let conn = crate::db::open(&thread_cfg.db_path()).unwrap();
            let shared = crate::app::Shared::new(conn, thread_cfg).unwrap();
            done.send(()).unwrap();
            shared.shutdown();
        });
        assert!(
            finished.recv_timeout(std::time::Duration::from_millis(300)).is_err(),
            "startup must wait while a purge holds the upload lock"
        );
        drop(guard);
        finished.recv_timeout(std::time::Duration::from_secs(30)).expect("startup proceeds once the purge ends");
        startup.join().unwrap();
    }

    /// Round 6 (Hydrogen 4b): a repair whose attribution is already gone (another handler removed it
    /// first) must not queue the destination for deletion - that file may be a live blob's bytes.
    #[test]
    fn repairing_an_already_gone_attribution_records_no_cleanup() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-repair-noop-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let hash = format!("{:064x}", 808u32);
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, vec![3u8; 512]).unwrap();
        // the promotion row is already gone: nothing to repair, and nothing scheduled
        repair_single_orphan_promotion(&conn, &cfg, &hash, "a").unwrap();
        let cleanup: i64 =
            conn.query_row("SELECT count(*) FROM blob_cleanup WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(cleanup, 0, "no cleanup record for a file the repair did not own");
        assert!(dest.exists(), "the destination is untouched");

        // with a promotion to remove, the same call does record it (ownership-checked) and unlinks it
        conn.execute(
            "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',512,'image/png',0)",
            [&hash],
        )
        .unwrap();
        repair_single_orphan_promotion(&conn, &cfg, &hash, "a").unwrap();
        let promotions: i64 =
            conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(promotions, 0);
        assert!(!dest.exists(), "the orphaned destination goes with its record");
    }

    /// Round 6 (Opus 3): the exclusive upload/purge lock is for ACCOUNT purges only. Purging one op
    /// or one message touches no upload state, so it must not park every HEAD, PUT and expiry sweep
    /// behind it (a blocked upload cannot even be cancelled). Here a shared upload lock is held for
    /// the whole run and the purge still completes.
    #[test]
    fn an_op_purge_does_not_take_the_upload_purge_lock() {
        const SYS: &str = "0192f8c2-0000-7000-8000-0000000000a1";
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-purge-lock-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let mut conn = crate::db::open(&cfg.db_path()).unwrap();
        crate::db::migrate(&mut conn).unwrap();
        let now = crate::now_ms();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'system','sys',0)", [SYS]).unwrap();
        let acct = format!("account:{SYS}");
        let space = "0192f8c2-0000-7000-8000-0000000000d1";
        let channel = "0192f8c2-0000-7000-8000-0000000000c1";
        let message = "0192f8c2-0000-7000-8000-000000000101";
        crate::ingest::grant(&conn, SYS, &acct).unwrap();
        crate::ingest::grant(&conn, SYS, &format!("space:{space}")).unwrap();
        let op = |kind: &str, scope: &str, id: &str, payload: serde_json::Value| {
            crate::ingest::server_op(&conn, SYS, kind, scope, Some(id), payload, now).unwrap();
        };
        op("space.create", &format!("space:{space}"), space, json!({"kind": "internal", "name": "Home"}));
        op(
            "channel.create",
            &format!("space:{space}"),
            channel,
            json!({"space_id": space, "kind": "text", "name": "general"}),
        );
        op(
            "message.send",
            &format!("space:{space}"),
            message,
            json!({"channel_id": channel, "authors": [], "text": "go", "entities": []}),
        );

        // an upload in flight holds the shared lock for its whole request
        let _upload = UploadPurgeGuard::shared(&cfg).unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        let thread_cfg = cfg.clone();
        let purger = std::thread::spawn(move || {
            let mut conn = crate::db::open(&thread_cfg.db_path()).unwrap();
            let ids =
                crate::purge::run(&thread_cfg, &mut conn, &crate::purge::Target::Message(message.to_string()), "test")
                    .unwrap();
            done.send(ids).unwrap();
        });
        let ids = finished
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("an op purge must not wait for an upload's lock");
        assert_eq!(ids.len(), 1, "the message's op was rewritten");
        purger.join().unwrap();

        // an account purge still waits for the same lock: it is the one that unlinks an account's
        // files, and no upload may start, write or settle while it does
        drop(_upload);
        let held = UploadPurgeGuard::shared(&cfg).unwrap();
        let (done2, finished2) = std::sync::mpsc::channel();
        let thread_cfg = cfg.clone();
        let account = SYS.to_string();
        let purger = std::thread::spawn(move || {
            let mut conn = crate::db::open(&thread_cfg.db_path()).unwrap();
            crate::purge::run(&thread_cfg, &mut conn, &crate::purge::Target::Account(account), "test").unwrap();
            done2.send(()).unwrap();
        });
        assert!(
            finished2.recv_timeout(std::time::Duration::from_millis(300)).is_err(),
            "an account purge must hold the exclusive lock"
        );
        drop(held);
        finished2.recv_timeout(std::time::Duration::from_secs(30)).expect("the purge proceeds once the upload ends");
        purger.join().unwrap();
    }

    /// Round 6 (Hydrogen 5): purging the uploader never deletes another live account's copy. Bob's
    /// complete holder row is his proof that he has the bytes; deleting the blob row, his holder row
    /// and the file would make his next attachment 404 forever.
    #[test]
    fn purging_an_uploader_keeps_a_file_another_account_holds() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        for who in ["x", "b"] {
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who]).unwrap();
        }
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-purge-holder-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let bytes = vec![0x19u8; 512];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, &bytes).unwrap();
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,512,'image/png',0,'x',512,1)",
            [&hash],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob_holder(hash,account_id,received,matches,is_complete) VALUES (?1,'b',512,1,1)",
            [&hash],
        )
        .unwrap();

        crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account("x".to_string()), "test").unwrap();
        let blob: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        let holder: i64 = conn
            .query_row("SELECT count(*) FROM blob_holder WHERE hash = ?1 AND account_id = 'b'", [&hash], |r| r.get(0))
            .unwrap();
        assert_eq!((blob, holder), (1, 1), "the surviving holder keeps the row and its proof");
        assert!(dest.exists(), "and the bytes are not deleted under him");
        assert!(crate::blobs::may_name(&conn, "b", &hash).unwrap(), "he can still name the file");
    }

    /// Round 6 (D-456, the mirror of the uploader case): B uploads a file and has not named it in an
    /// op yet; A proves it holds the bytes and names it in a message; purging A must not delete the
    /// file B uploaded - B still exists and its op is still to come.
    #[test]
    fn purging_an_account_keeps_a_file_a_surviving_account_uploaded() {
        const A: &str = "0192f8c2-0000-7000-8000-0000000000a2";
        const B: &str = "0192f8c2-0000-7000-8000-0000000000a3";
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-purge-uploader-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let bytes = vec![0x2Bu8; 512];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, &bytes).unwrap();
        let now = crate::now_ms();
        for (who, handle) in [(A, "a"), (B, "b")] {
            conn.execute(
                "INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?2,0)",
                rusqlite::params![who, handle],
            )
            .unwrap();
            crate::ingest::grant(&conn, who, &format!("account:{who}")).unwrap();
        }
        // B uploaded it; its op that names the file is still in its outbox
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,512,'image/png',0,?2,512,1)",
            rusqlite::params![hash, B],
        )
        .unwrap();
        // A proved it holds the bytes and attached it in its own space
        conn.execute(
            "INSERT INTO blob_holder(hash,account_id,received,matches,is_complete) VALUES (?1,?2,512,1,1)",
            rusqlite::params![hash, A],
        )
        .unwrap();
        let space = "0192f8c2-0000-7000-8000-0000000000d2";
        let channel = "0192f8c2-0000-7000-8000-0000000000c2";
        let message = "0192f8c2-0000-7000-8000-000000000102";
        let photo = "0192f8c2-0000-7000-8000-000000000202";
        crate::ingest::grant(&conn, A, &format!("space:{space}")).unwrap();
        let op = |kind: &str, scope: &str, id: &str, payload: serde_json::Value| {
            crate::ingest::server_op(&conn, A, kind, scope, Some(id), payload, now).unwrap();
        };
        op("space.create", &format!("space:{space}"), space, json!({"kind": "internal", "name": "Home"}));
        op(
            "channel.create",
            &format!("space:{space}"),
            channel,
            json!({"space_id": space, "kind": "text", "name": "general"}),
        );
        op(
            "attachment.create",
            &format!("space:{space}"),
            photo,
            json!({"blob_hash": hash, "filename": "photo.png", "mime": "image/png", "size": 512}),
        );
        op(
            "message.send",
            &format!("space:{space}"),
            message,
            json!({"channel_id": channel, "authors": [], "text": "look", "entities": [], "attachments": [photo]}),
        );

        crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account(A.to_string()), "test").unwrap();
        let blob: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(blob, 1, "the file B uploaded survives A's purge");
        assert!(dest.exists(), "and so do its bytes");
        assert!(crate::blobs::may_name(&conn, B, &hash).unwrap(), "B can still name the file it uploaded");
        let holders: i64 =
            conn.query_row("SELECT count(*) FROM blob_holder WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(holders, 0, "the purged account's proof is gone");
        // and the kept row no longer names the deleted account (round 7 N6)
        let uploader: String =
            conn.query_row("SELECT uploaded_by FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(uploader, B, "the file is the surviving holder's now");
    }

    /// Round 7 (D1 review finding 1a): the same uploader case on a MESSAGE purge. B uploaded the
    /// file and has not sent its op yet; A attached the same bytes to a message it is purged for.
    /// The message purge must keep B's upload (D-456 applies to every target kind).
    #[test]
    fn purging_a_message_keeps_a_file_a_surviving_account_uploaded() {
        const A: &str = "0192f8c2-0000-7000-8000-0000000000a4";
        const B: &str = "0192f8c2-0000-7000-8000-0000000000a5";
        let (mut conn, cfg, _dir, hash, dest) = attached_message(A, B, false);
        crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Message(MESSAGE.to_string()), "test").unwrap();
        let blob: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(blob, 1, "a message purge deleted the file B uploaded");
        assert!(dest.exists(), "and its bytes");
        assert!(crate::blobs::may_name(&conn, B, &hash).unwrap(), "B can still name the file it uploaded");
    }

    /// Round 7 (D1 review finding 1b): the holder case on a MESSAGE purge. A uploaded and attached
    /// the bytes; B proved it holds them (its op is still unsent). B's proof and the bytes stay.
    #[test]
    fn purging_a_message_keeps_a_file_another_account_holds() {
        const A: &str = "0192f8c2-0000-7000-8000-0000000000a6";
        const B: &str = "0192f8c2-0000-7000-8000-0000000000a7";
        let (mut conn, cfg, _dir, hash, dest) = attached_message(A, B, true);
        crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Message(MESSAGE.to_string()), "test").unwrap();
        let blob: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        let holder: i64 = conn
            .query_row(
                "SELECT count(*) FROM blob_holder WHERE hash = ?1 AND account_id = ?2",
                rusqlite::params![hash, B],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!((blob, holder), (1, 1), "a surviving holder keeps the bytes and its proof");
        assert!(dest.exists(), "the bytes are not deleted under the holder");
        assert!(crate::blobs::may_name(&conn, B, &hash).unwrap());
        // and a living uploader keeps its ownership: only a deleted account is re-attributed
        // (round 3 finding 5)
        let uploader: String =
            conn.query_row("SELECT uploaded_by FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(uploader, A, "a Message purge stripped a living account's ownership");
    }

    /// Round 3 finding 5: an Account purge must hand a kept file to a surviving holder, so no
    /// stored file names a deleted account (D-456); the update used to roll back with its
    /// transaction.
    #[test]
    fn purging_an_account_reattributes_its_kept_blob_to_surviving_holder() {
        const A: &str = "0192f8c2-0000-7000-8000-0000000000b4";
        const B: &str = "0192f8c2-0000-7000-8000-0000000000b5";
        let (mut conn, cfg, _dir, hash, dest) = attached_message(A, B, true);
        crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account(A.to_string()), "test").unwrap();
        let blob: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(blob, 1, "the surviving holder's file stays");
        assert!(dest.exists(), "and its bytes");
        let uploader: String =
            conn.query_row("SELECT uploaded_by FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(uploader, B, "the kept file still names the deleted account");
        assert!(crate::blobs::may_name(&conn, B, &hash).unwrap(), "the survivor can name its file");
    }

    const MESSAGE: &str = "0192f8c2-0000-7000-8000-000000000103";

    /// A's message with an attachment of the bytes; `b_holds` = A uploaded and B holds, otherwise
    /// B uploaded and A holds (finding 1's two cases). Returns (conn, cfg, dir, hash, dest).
    fn attached_message(
        a: &str,
        b: &str,
        b_holds: bool,
    ) -> (rusqlite::Connection, crate::config::Config, TempDir, String, std::path::PathBuf) {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-r7-purge-blob-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let mut conn = crate::db::open(&cfg.db_path()).unwrap();
        crate::db::migrate(&mut conn).unwrap();
        let bytes = vec![0x2Du8; 512];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, &bytes).unwrap();
        let now = crate::now_ms();
        for (who, handle) in [(a, "a"), (b, "b")] {
            conn.execute(
                "INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?2,0)",
                rusqlite::params![who, handle],
            )
            .unwrap();
            crate::ingest::grant(&conn, who, &format!("account:{who}")).unwrap();
        }
        let (uploader, holder) = if b_holds { (a, b) } else { (b, a) };
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,512,'image/png',0,?2,512,1)",
            rusqlite::params![hash, uploader],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob_holder(hash,account_id,received,matches,is_complete) VALUES (?1,?2,512,1,1)",
            rusqlite::params![hash, holder],
        )
        .unwrap();
        let space = "0192f8c2-0000-7000-8000-0000000000d4";
        let channel = "0192f8c2-0000-7000-8000-0000000000c4";
        let photo = "0192f8c2-0000-7000-8000-000000000203";
        crate::ingest::grant(&conn, a, &format!("space:{space}")).unwrap();
        let op = |kind: &str, scope: &str, id: &str, payload: serde_json::Value| {
            crate::ingest::server_op(&conn, a, kind, scope, Some(id), payload, now).unwrap();
        };
        op("space.create", &format!("space:{space}"), space, json!({"kind": "internal", "name": "Home"}));
        op(
            "channel.create",
            &format!("space:{space}"),
            channel,
            json!({"space_id": space, "kind": "text", "name": "general"}),
        );
        op(
            "attachment.create",
            &format!("space:{space}"),
            photo,
            json!({"blob_hash": hash, "filename": "photo.png", "mime": "image/png", "size": 512}),
        );
        op(
            "message.send",
            &format!("space:{space}"),
            MESSAGE,
            json!({"channel_id": channel, "authors": [], "text": "look", "entities": [], "attachments": [photo]}),
        );
        (conn, cfg, dir, hash, dest)
    }

    /// Round 7 (D1 review finding 3): a message purge's file phase takes the exclusive upload lock,
    /// so a rename onto the destination cannot land between the purge's check and its unlink; and
    /// the guard is taken AFTER the commit, so the projection rebuild has already happened while an
    /// upload still holds the lock (round 6, Opus 3: the lock never spans the rebuild).
    #[test]
    fn a_message_purges_files_under_the_upload_lock_and_never_during_the_rebuild() {
        const A: &str = "0192f8c2-0000-7000-8000-0000000000a8";
        const B: &str = "0192f8c2-0000-7000-8000-0000000000a9";
        let (conn, cfg, _dir, hash, dest) = attached_message(A, B, false);
        // only A's attachment op names the bytes: no surviving account claims them
        conn.execute("DELETE FROM blob_holder WHERE hash = ?1", [&hash]).unwrap();
        conn.execute("DELETE FROM blob WHERE hash = ?1", [&hash]).unwrap();
        drop(conn);
        // an upload (or any uploader) holds the shared lock for its whole request
        let upload = UploadPurgeGuard::shared(&cfg).unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        let thread_cfg = cfg.clone();
        let purger = std::thread::spawn(move || {
            let mut conn = crate::db::open(&thread_cfg.db_path()).unwrap();
            let ids =
                crate::purge::run(&thread_cfg, &mut conn, &crate::purge::Target::Message(MESSAGE.to_string()), "test")
                    .unwrap();
            done.send(ids).unwrap();
        });
        assert!(
            finished.recv_timeout(std::time::Duration::from_millis(300)).is_err(),
            "the purge's file phase must wait for an upload's lock"
        );
        // the rebuild is inside the transaction and the file phase comes after the commit: while
        // the purge waits for the lock, the message is already gone from the projections. The commit
        // happens on the purge thread, so wait for it rather than sampling once: a loaded machine
        // (the full gate runs every crate's tests at once) can take well over the 300 ms above to
        // get there, which is a flake, not a broken ordering (gate 2026-11-27).
        let seen = crate::db::open(&cfg.db_path()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut rows: i64 = 1;
        while rows != 0 && std::time::Instant::now() < deadline {
            rows = seen.query_row("SELECT count(*) FROM message WHERE id = ?1", [MESSAGE], |r| r.get(0)).unwrap();
            if rows != 0 {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        assert_eq!(rows, 0, "the purge had not committed and rebuilt before it waited for the lock");
        // and it is still waiting: the upload lock is held until `drop(upload)` below, so a purge
        // that skipped the lock would have finished by now (the 300 ms above cannot tell "waiting"
        // from "slow", this can)
        assert!(finished.try_recv().is_err(), "the purge still waits for the lock after its commit");
        drop(seen);
        drop(upload);
        let ids = finished
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the purge proceeds once the lock is free");
        assert!(!ids.is_empty());
        purger.join().unwrap();
        assert!(!dest.exists(), "the attachment nothing needs any more is unlinked");
    }

    /// Round 6 (Hydrogen 6 / N5): a lock file another user created (an operator's root-run purge
    /// before the service ever started) is not a reason for every upload to answer 500. A shared
    /// lock needs only read access, so the service takes it on a file it cannot write.
    #[test]
    fn a_read_only_lock_file_does_not_lock_the_service_out() {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-r6-lock-file-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let path = dir.0.join(UploadPurgeGuard::FILE);
        std::fs::write(&path, b"").unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions).unwrap();

        let held = UploadPurgeGuard::shared(&cfg).expect("read-only lock file, shared lock");
        assert!(UploadPurgeGuard::try_shared(&cfg).unwrap().is_some(), "a second shared lock is granted");
        drop(held);

        // and the server's own startup path works from that state too
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        crate::blobs::recover_on_startup(&conn, &cfg).expect("startup recovery on a read-only lock file");

        // leaving it read-only for the next test run is not wanted (and Windows will not delete a
        // read-only file with the temp directory). `set_readonly` is the only portable way to clear
        // Windows' read-only attribute; clippy's Unix warning does not apply here.
        #[allow(clippy::permissions_set_readonly_false)]
        {
            let mut permissions = std::fs::metadata(&path).unwrap().permissions();
            if permissions.readonly() {
                permissions.set_readonly(false);
                std::fs::set_permissions(&path, permissions).unwrap();
            }
        }
    }

    /// Round 6 (Opus 5): the crash matrix is every crash point x EVERY entry point, not HEAD alone.
    /// Crash points: after Tx1 committed the rename record (part on disk), after the rename itself
    /// (destination on disk), after a drop unlinked its part (row left, nothing to recover), the file
    /// stored (nothing to do), and a destination that cannot be inspected (the I/O-error variant).
    /// Entry points: HEAD, PUT, settle, expiry, startup and purge. After each: no blob row may point
    /// at bytes that are not the hash, no attribution may outlive its upload row, and a verified
    /// upload is finished or still recoverable - never dropped.
    #[test]
    fn group_b_crash_points_by_every_entry_point() {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Crash {
            AfterTx1,
            AfterRename,
            AfterDropUnlink,
            Stored,
            UnreadableDest,
        }
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Entry {
            Head,
            Put,
            Settle,
            Expiry,
            Startup,
            Purge,
        }
        let bytes = vec![0x6Du8; 1536];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let size = bytes.len() as u64;

        // a server over a file database (the in-memory helper's twin), so every cell's result can be
        // read back from one place
        let server_on_file = |cfg: &crate::config::Config| -> AppState {
            let mut conn = crate::db::open(&cfg.db_path()).unwrap();
            crate::db::migrate(&mut conn).unwrap();
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
            conn.execute(
                "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
                 VALUES ('a-device','a','a','a','cli','k',0)",
                [],
            )
            .unwrap();
            let now = crate::now_ms();
            conn.execute(
                "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,'a-device',?2,?3)",
                rusqlite::params![crate::auth::hash("t"), now, now + 3_600_000],
            )
            .unwrap();
            crate::app::Shared::new(conn, cfg.clone()).unwrap()
        };

        let seed = |conn: &rusqlite::Connection, cfg: &crate::config::Config, crash: Crash| -> (PathBuf, PathBuf) {
            let dest = sharded(&cfg.blob_dir(), &hash);
            let part = part_for(&dest, "a");
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            match crash {
                Crash::AfterTx1 => {
                    std::fs::write(&part, &bytes).unwrap();
                }
                Crash::AfterRename => {
                    std::fs::write(&dest, &bytes).unwrap();
                }
                Crash::AfterDropUnlink => {}
                Crash::Stored => {
                    std::fs::write(&dest, &bytes).unwrap();
                }
                Crash::UnreadableDest => {
                    // a directory where the stored file should be: `metadata` answers with an error
                    std::fs::create_dir_all(dest.join("held")).unwrap();
                }
            }
            if crash == Crash::Stored {
                conn.execute(
                    "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                     VALUES (?1,?2,'application/octet-stream',0,'a',?2,1)",
                    rusqlite::params![hash, size as i64],
                )
                .unwrap();
            } else {
                let state = if crash == Crash::UnreadableDest { "renamed" } else { "verified" };
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                     VALUES (?1,'a',?2,'application/octet-stream',?2,0,?3)",
                    rusqlite::params![hash, size as i64, state],
                )
                .unwrap();
                if crash != Crash::AfterDropUnlink {
                    conn.execute(
                        "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                         VALUES (?1,'a',?2,'application/octet-stream',0)",
                        rusqlite::params![hash, size as i64],
                    )
                    .unwrap();
                }
            }
            (dest, part)
        };

        for crash in [Crash::AfterTx1, Crash::AfterRename, Crash::AfterDropUnlink, Crash::Stored, Crash::UnreadableDest]
        {
            for entry in [Entry::Head, Entry::Put, Entry::Settle, Entry::Expiry, Entry::Startup, Entry::Purge] {
                let cell = format!("{crash:?}/{entry:?}");
                let dir = TempDir(
                    std::env::temp_dir()
                        .join(format!("chorus-r6-matrix-{crash:?}-{entry:?}-{}", rand::random::<u64>())),
                );
                std::fs::create_dir_all(dir.0.clone()).unwrap();
                let mut cfg = crate::config::Config::default();
                cfg.server.data_dir = dir.0.clone();
                // every cell uses a file database, so the result can be read back afterwards
                let files = match entry {
                    // HEAD, PUT and settle need a running server: start it on the empty database,
                    // THEN leave the crash state, so its own startup does not resolve it first
                    Entry::Head | Entry::Put | Entry::Settle => {
                        let s = server_on_file(&cfg);
                        let files = {
                            let conn = s.db.write(crate::metrics::Class::Other);
                            seed(&conn, &cfg, crash)
                        };
                        let headers = alice_headers();
                        match entry {
                            Entry::Head => {
                                if let Ok(HeadStep::Verify { account, size, mime, claim, part }) =
                                    head_lookup(&s, &hash, &headers)
                                {
                                    let _ = head_settle(&s, &hash, &account, size, &mime, &part, true, claim);
                                }
                            }
                            Entry::Put => {
                                if let Ok((_, Chunk::Write { claim, part })) =
                                    claim_chunk(&s, &hash, &headers, (0, size - 1, size))
                                {
                                    let _ = write_chunk(&part, 0, &bytes, true, &hash);
                                    let _ = settle_chunk(&s, &hash, size, true, "a");
                                    drop(claim);
                                }
                            }
                            _ => {
                                let _ = settle_chunk(&s, &hash, size, true, "a");
                            }
                        }
                        s.shutdown();
                        files
                    }
                    Entry::Expiry => {
                        let mut conn = crate::db::open(&cfg.db_path()).unwrap();
                        crate::db::migrate(&mut conn).unwrap();
                        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", [])
                            .unwrap();
                        let files = seed(&conn, &cfg, crash);
                        let _sweep = sweep_lock();
                        expire_uploads(&conn, &cfg, 30 * 86_400_000, UPLOAD_TTL_MS, &open_set()).unwrap();
                        files
                    }
                    Entry::Startup => {
                        let mut conn = crate::db::open(&cfg.db_path()).unwrap();
                        crate::db::migrate(&mut conn).unwrap();
                        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", [])
                            .unwrap();
                        let files = seed(&conn, &cfg, crash);
                        let s = crate::app::Shared::new(conn, cfg.clone()).unwrap();
                        s.shutdown();
                        files
                    }
                    Entry::Purge => {
                        let mut conn = crate::db::open(&cfg.db_path()).unwrap();
                        crate::db::migrate(&mut conn).unwrap();
                        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", [])
                            .unwrap();
                        let files = seed(&conn, &cfg, crash);
                        crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account("a".to_string()), "test")
                            .unwrap();
                        files
                    }
                };
                let (dest, part) = files;

                let conn = crate::db::open(&cfg.db_path()).unwrap();
                let read = |sql: &str| -> i64 { conn.query_row(sql, [&hash], |r| r.get(0)).unwrap() };
                let blobs = read("SELECT count(*) FROM blob WHERE hash = ?1");
                let uploads = read("SELECT count(*) FROM blob_upload WHERE hash = ?1");
                let promotions = read("SELECT count(*) FROM blob_promotion WHERE hash = ?1");
                assert_files_accounted(&conn, &cfg);
                drop(conn);

                if entry == Entry::Purge {
                    assert_eq!((blobs, uploads, promotions), (0, 0, 0), "{cell}: an account purge leaves no rows");
                    assert!(!part.exists(), "{cell}: no part file outlives the purge");
                    if dest.exists() {
                        // a path that is not a file (this cell's unreadable destination) cannot be
                        // unlinked here: the purge records it and the sweep retries
                        let queued: i64 = crate::db::open(&cfg.db_path())
                            .unwrap()
                            .query_row("SELECT count(*) FROM blob_cleanup WHERE hash = ?1", [&hash], |r| r.get(0))
                            .unwrap();
                        assert!(queued > 0, "{cell}: a file the purge cannot remove is recorded for the sweep");
                    }
                    continue;
                }
                if promotions > 0 {
                    assert_eq!(uploads, 1, "{cell}: an attribution must not outlive its upload row");
                }
                if blobs > 0 {
                    assert!(
                        file_matches(&sharded(&cfg.blob_dir(), &hash), &hash).unwrap(),
                        "{cell}: a stored blob's bytes must be the hash"
                    );
                }
                match crash {
                    // nothing of this account's was left: retiring the row is the right answer
                    Crash::AfterDropUnlink => {}
                    // the destination cannot be read: every entry point keeps what it cannot judge
                    Crash::UnreadableDest => {
                        assert_eq!(uploads, 1, "{cell}: an unreadable destination is kept, not dropped");
                    }
                    Crash::AfterTx1 | Crash::AfterRename | Crash::Stored => {
                        assert!(
                            uploads == 1 || blobs == 1,
                            "{cell}: a verified upload is finished or still recoverable, never lost"
                        );
                    }
                }
            }
        }
    }

    /// Sol-2: an upgrade keeps every legacy upload. A pre-0030 partial keeps its reservation and its
    /// bytes (the old `<hash>.part` name is adopted), and a legacy upload whose verified rename
    /// outran the DB update is still recoverable - the old migration deleted both.
    #[test]
    fn upgrade_preserves_legacy_blob_recovery_and_resume() {
        let _sweep = sweep_lock();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate_to(&mut conn, "0034_operator_powers").unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-legacy-upgrade-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let now = 10 * 86_400_000;
        let old = now - UPLOAD_TTL_MS - 1;
        let partial = format!("{:064x}", 51u32);
        let renamed = format!("{:064x}", 52u32);
        let legacy = |hash: &str, received: u64| {
            conn.execute(
                "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                 VALUES (?1,4096,'image/png',?2,'a',?3,0)",
                rusqlite::params![hash, old, received as i64],
            )
            .unwrap();
        };
        legacy(&partial, 1024);
        legacy(&renamed, 4096);
        let old_part = sharded(&cfg.blob_dir(), &partial).with_extension("part");
        std::fs::create_dir_all(old_part.parent().unwrap()).unwrap();
        std::fs::write(&old_part, vec![5u8; 1024]).unwrap();
        let done = sharded(&cfg.blob_dir(), &renamed);
        std::fs::write(&done, vec![6u8; 4096]).unwrap();

        crate::db::migrate(&mut conn).unwrap();

        let partial_row = upload_row(&conn, &partial, "a").unwrap().expect("the partial is kept");
        assert_eq!(partial_row.received, 1024, "its offset is kept");
        assert!(partial_row.legacy, "marked as a pre-0030 upload");
        let renamed_row = upload_row(&conn, &renamed, "a").unwrap().expect("the rename is kept");
        assert!(renamed_row.legacy);
        assert_eq!(
            crate::accounts::reserved(&conn, "a", None).unwrap(),
            8192,
            "both declared sizes still hold their quota"
        );

        // the old part name is adopted where the row is touched, and its bytes are still at the offset
        let (part, part_state) = resolve_upload_part(&sharded(&cfg.blob_dir(), &partial), "a", true).unwrap();
        assert_eq!(part.file_name().unwrap().to_string_lossy(), format!("{partial}.a.part"));
        assert_eq!(part_state, PartState::Present(1024), "its bytes are still there");
        assert!(!old_part.exists(), "adopted, not copied");

        // the verified rename is finished from its record: a complete, readable file
        assert_eq!(expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap(), 2);
        assert!(!part.exists(), "the week-old partial expired, and its part went with it");
        let complete: Option<(u64, bool)> = conn
            .query_row("SELECT received, is_complete FROM blob WHERE hash = ?1", [&renamed], |r| {
                Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? != 0))
            })
            .optional()
            .unwrap();
        assert_eq!(complete, Some((4096, true)), "the renamed file is a stored blob again");
        assert!(can_read(&conn, "a", &renamed, "a").unwrap(), "and its uploader can read it");
    }

    /// The expiry sweep runs every minute with a keyset range and an order on (stored_at, hash,
    /// account_id): without an index it scans the whole table and sorts it every time (review of the
    /// D1 range, finding 4). The index's columns are the query's order, which is what lets SQLite
    /// answer it with one range scan.
    #[test]
    fn the_sweep_has_an_index_for_its_range() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        let columns: Vec<String> = conn
            .prepare("SELECT name FROM pragma_index_info('blob_upload_sweep') ORDER BY seqno")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            columns,
            ["stored_at", "hash", "account_id"],
            "the sweep's keyset order, not a scan and a temporary sort"
        );
    }

    /// Purging an account takes its unfinished upload with it: the row and the part file are gone,
    /// not left for the seven-day expiry (review of the D1 range, finding 4).
    #[test]
    fn purging_an_account_takes_its_unfinished_upload() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('x','person','x',0)", []).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-purge-upload-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let hash = format!("{:064x}", 21u32);
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'x',8,'image/png',3,0)",
            [&hash],
        )
        .unwrap();
        let part = part_for(&sharded(&cfg.blob_dir(), &hash), "x");
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::write(&part, b"abc").unwrap();

        crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account("x".to_string()), "test").unwrap();
        let rows: i64 =
            conn.query_row("SELECT count(*) FROM blob_upload WHERE account_id = 'x'", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "the row is gone");
        assert!(!part.exists(), "and the bytes it held");
    }

    /// A proof makes the bytes the account's stored copy, so the final settle owes the same quota
    /// check as an upload: two proofs that both passed phase 1 under one limit cannot both land
    /// (review of the D1 range, finding 3).
    #[test]
    fn a_proof_cannot_settle_over_the_quota() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        for who in ["a", "b"] {
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who]).unwrap();
        }
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-prove-quota-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let now = 1_790_000_000_000i64;
        let s = crate::app::Shared::new(conn, cfg.clone()).unwrap();
        let mut proofs = Vec::new();
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            crate::accounts::set_quota(&conn, "a", Some(1024 * 1024), now).unwrap();
            for n in 0..2u32 {
                let hash = format!("{:064x}", 500 + n);
                let bytes = vec![n as u8; 600 * 1024];
                let dest = sharded(&cfg.blob_dir(), &hash);
                std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
                std::fs::write(&dest, &bytes).unwrap();
                conn.execute(
                    "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                     VALUES (?1,?2,'image/png',?3,'b',?2,1)",
                    rusqlite::params![hash, bytes.len() as i64, now],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                     VALUES (?1,'a',?2,'image/png',?2,?3)",
                    rusqlite::params![hash, bytes.len() as i64, now],
                )
                .unwrap();
                std::fs::write(part_for(&dest, "a"), &bytes).unwrap();
                proofs.push((hash, bytes.len() as u64));
            }
        }
        // both requests passed phase 1 under a 2 MiB quota; `h1` finishes, the operator lowers the
        // quota to 1 MiB, and `h2` must be refused 507 at settle without leaving a holder behind
        let (h1, n1) = &proofs[0];
        crate::accounts::set_quota(&s.db.write(crate::metrics::Class::Other), "a", Some(2 * 1024 * 1024), now).unwrap();
        let _c1 = s.claim_upload(h1, "a").unwrap();
        assert!(settle_chunk(&s, h1, *n1, true, "a").is_ok());
        drop(_c1);
        crate::accounts::set_quota(&s.db.write(crate::metrics::Class::Other), "a", Some(1024 * 1024), now).unwrap();
        let (h2, n2) = &proofs[1];
        let _c2 = s.claim_upload(h2, "a").unwrap();
        match settle_chunk(&s, h2, *n2, true, "a") {
            Err(e) => assert_eq!((e.0.as_u16(), e.1), (507, "quota")),
            Ok(_) => panic!("the second proof must not fit"),
        }
        drop(_c2);
        let conn = s.db.write(crate::metrics::Class::Other);
        let (used, _) = crate::accounts::usage(&conn, "a").unwrap();
        assert!(used <= 1024 * 1024, "stored {used} on a 1 MiB quota");
        let refused: i64 = conn
            .query_row("SELECT count(*) FROM blob_holder WHERE account_id = 'a' AND hash = ?1", [h2], |r| r.get(0))
            .unwrap();
        assert_eq!(refused, 0, "and the refused proof leaves no holder behind");
    }

    /// A finished proof is not reopened by a late chunk of the same upload (review of the D1 range,
    /// finding 3): the row keeps `is_complete` and `matches`.
    #[test]
    fn a_finished_proof_is_not_reopened() {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-prove-reopen-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let now = 1_790_000_000_000i64;
        let s = shared_for_a(&cfg);
        let hash = format!("{:064x}", 700u32);
        let bytes = vec![3u8; 64 * 1024];
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, &bytes).unwrap();
        std::fs::write(part_for(&dest, "a"), &bytes).unwrap();
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
            conn.execute(
                "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                 VALUES (?1,?2,'image/png',?3,'b',?2,1)",
                rusqlite::params![hash, bytes.len() as i64, now],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                 VALUES (?1,'a',?2,'image/png',?2,?3)",
                rusqlite::params![hash, bytes.len() as i64, now],
            )
            .unwrap();
        }
        let n = bytes.len() as u64;
        let _claim = s.claim_upload(&hash, "a").unwrap();
        assert_eq!(settle_chunk(&s, &hash, n, true, "a").unwrap().status(), StatusCode::CREATED);
        drop(_claim);
        // a slower request for an earlier chunk after the proof finished answers 200 without reopening it
        let (_, late) = claim_chunk(&s, &hash, &alice_headers(), (0, n / 2, n)).unwrap();
        match late {
            Chunk::Answer(r) => assert_eq!(r.status(), StatusCode::OK),
            Chunk::Write { .. } => panic!("a finished proof must not reopen"),
        }
        let (done, matches): (bool, bool) =
            s.db.write(crate::metrics::Class::Other)
                .query_row(
                    "SELECT is_complete, matches FROM blob_holder WHERE hash = ?1 AND account_id = 'a'",
                    [&hash],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
        assert!(done, "the finished proof stays finished");
        assert!(matches, "and its verdict stands");
    }

    /// A shared app over an in-memory database, with account 'a', a device and a session "t".
    fn shared_for_a(cfg: &crate::config::Config) -> crate::app::AppState {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        conn.execute(
            "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
             VALUES ('a-device','a','a','a','cli','k',0)",
            [],
        )
        .unwrap();
        let now = crate::now_ms();
        conn.execute(
            "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,'a-device',?2,?3)",
            rusqlite::params![crate::auth::hash("t"), now, now + 3_600_000],
        )
        .unwrap();
        crate::app::Shared::new(conn, cfg.clone()).unwrap()
    }

    fn alice_headers() -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::AUTHORIZATION, "Bearer t".parse().unwrap());
        h
    }

    /// Finding 13 (round 3): a parked `verified` upload is excluded from the account's open-upload
    /// slots and reservation. Restarting it at byte 0 makes it live again, so it must fit before its
    /// state goes back to `receiving`.
    #[test]
    fn restarting_a_parked_upload_rechecks_the_slots_and_the_quota() {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-parked-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let s = shared_for_a(&cfg);
        let hash = format!("{:064x}", 77u32);
        let size: u64 = 1024;
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            for i in 0..MAX_OPEN_UPLOADS {
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                     VALUES (?1,'a',1,'image/png',0,0,'receiving')",
                    [format!("{:064x}", 100 + i as u32)],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                 VALUES (?1,'a',?2,'image/png',?2,0,'verified')",
                rusqlite::params![hash, size as i64],
            )
            .unwrap();
        }
        let part = part_for(&sharded(&cfg.blob_dir(), &hash), "a");
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::write(&part, vec![3u8; size as usize]).unwrap();
        let err = match claim_chunk(&s, &hash, &alice_headers(), (0, size - 1, size)) {
            Ok(_) => panic!("a parked upload took the seventeenth slot back without a check"),
            Err(e) => e,
        };
        assert_eq!(err.0, StatusCode::TOO_MANY_REQUESTS, "the slot check was skipped");
        // and the quota is re-checked too (lowered under the parked upload)
        s.db.write(crate::metrics::Class::Other)
            .execute("DELETE FROM blob_upload WHERE state = 'receiving'", [])
            .unwrap();
        crate::accounts::set_quota(&s.db.write(crate::metrics::Class::Other), "a", Some(16), 0).unwrap();
        let err = match claim_chunk(&s, &hash, &alice_headers(), (0, size - 1, size)) {
            Ok(_) => panic!("a parked upload took quota it does not fit"),
            Err(e) => e,
        };
        assert_eq!(err.0, StatusCode::INSUFFICIENT_STORAGE, "the quota check was skipped");
        // and with room it restarts as before
        crate::accounts::set_quota(&s.db.write(crate::metrics::Class::Other), "a", None, 1).unwrap();
        assert!(claim_chunk(&s, &hash, &alice_headers(), (0, size - 1, size)).is_ok());
    }

    /// Round 4 finding 8: a crashed `receiving` row whose final chunk landed (so its part looks
    /// complete) must not count itself as the 16th open slot and refuse its own restart.
    #[test]
    fn a_crashed_final_chunk_receiving_row_does_not_count_itself_at_the_slot_limit() {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-self-slot-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let s = shared_for_a(&cfg);
        let hash = format!("{:064x}", 88u32);
        let size: u64 = 1024;
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            for i in 0..MAX_OPEN_UPLOADS - 1 {
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                     VALUES (?1,'a',1,'image/png',0,0,'receiving')",
                    [format!("{:064x}", 200 + i as u32)],
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                 VALUES (?1,'a',?2,'image/png',?2,0,'receiving')",
                rusqlite::params![hash, size as i64],
            )
            .unwrap();
        }
        let part = part_for(&sharded(&cfg.blob_dir(), &hash), "a");
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::write(&part, vec![4u8; size as usize]).unwrap();
        assert!(
            claim_chunk(&s, &hash, &alice_headers(), (0, size - 1, size)).is_ok(),
            "a crashed receiving row counted itself and refused its own restart"
        );
    }

    /// A HEAD that arrives while a request is writing a first chunk must not heal, delete or rewind
    /// the row: it answers the row's offset and leaves the upload to its writer (second review of
    /// the D1 range, finding 1).
    #[test]
    fn head_leaves_an_upload_a_request_is_writing() {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-head-busy-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let s = shared_for_a(&cfg);
        let hash = format!("{:064x}", 41u32);
        s.db.write(crate::metrics::Class::Other)
            .execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                 VALUES (?1,'a',8192,'image/png',4096,0)",
                [&hash],
            )
            .unwrap();
        // the PUT writing the first chunk holds the claim; the part is not on disk yet
        let claim = s.claim_upload(&hash, "a").unwrap();
        match head_lookup(&s, &hash, &alice_headers()).unwrap() {
            HeadStep::Answer(r) => {
                assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
                assert_eq!(r.headers().get("upload-offset").and_then(|v| v.to_str().ok()), Some("4096"));
            }
            HeadStep::Verify { .. } => panic!("it must not hash a part a request is writing"),
        }
        drop(claim);
        let rows: i64 = s
            .db
            .write(crate::metrics::Class::Other)
            .query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1 AND account_id = 'a'", [&hash], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1, "the row still belongs to the request writing it");
    }

    /// A page of uploads in flight does not reset the sweep to the start: the cursor moves past
    /// them and the row behind is reached on the next call (second review of the D1 range,
    /// finding 2).
    #[test]
    fn a_page_of_uploads_in_flight_does_not_reset_the_sweep() {
        let _sweep = sweep_lock();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-expire-page-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let now = 10 * 86_400_000;
        let old = now - UPLOAD_TTL_MS - 1;
        let mut hashes = Vec::new();
        for i in 0..200u32 {
            let hash = format!("{:064x}", i + 1);
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                 VALUES (?1,'a',8,'image/png',0,?2)",
                rusqlite::params![hash, old],
            )
            .unwrap();
            hashes.push((hash, "a".to_string()));
        }
        let victim = format!("{:064x}", 999u32);
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'a',8,'image/png',0,?2)",
            rusqlite::params![victim, old],
        )
        .unwrap();
        let victim_part = sharded(&cfg.blob_dir(), &victim).with_extension("a.part");
        std::fs::create_dir_all(victim_part.parent().unwrap()).unwrap();
        std::fs::write(&victim_part, vec![1u8; 8]).unwrap();
        let open = std::sync::Mutex::new(std::collections::HashSet::from_iter(hashes));

        assert_eq!(expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open).unwrap(), 0, "all in flight");
        assert!(victim_part.exists());
        assert_eq!(
            expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open).unwrap(),
            1,
            "the sweep moved past the page in flight"
        );
        assert!(!victim_part.exists(), "and swept the row behind it");
    }

    /// A suspended account does not resume a proof (second review of the D1 range, finding 5).
    #[test]
    fn a_suspended_account_does_not_resume_a_proof() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        for who in ["a", "b"] {
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who]).unwrap();
        }
        conn.execute(
            "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
             VALUES ('a-device','a','a','a','cli','k',0)",
            [],
        )
        .unwrap();
        let now = crate::now_ms();
        conn.execute(
            "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,'a-device',?2,?3)",
            rusqlite::params![crate::auth::hash("t"), now, now + 3_600_000],
        )
        .unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-head-suspended-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let hash = format!("{:064x}", 42u32);
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, vec![4u8; 4096]).unwrap();
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,4096,'image/png',?2,'b',4096,1)",
            rusqlite::params![hash, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'a',4096,'image/png',1024,?2)",
            rusqlite::params![hash, now],
        )
        .unwrap();
        std::fs::write(part_for(&dest, "a"), vec![4u8; 1024]).unwrap();
        crate::accounts::suspend(&conn, "a", "test", now).unwrap();
        let s = crate::app::Shared::new(conn, cfg).unwrap();
        match head_lookup(&s, &hash, &alice_headers()).unwrap() {
            HeadStep::Answer(r) => assert_eq!(r.status(), StatusCode::NOT_FOUND, "a suspended account resumes nothing"),
            HeadStep::Verify { .. } => panic!("nothing of hers is on disk"),
        }
    }

    /// Sol-7 and GLM-4: a part that will not unlink is never forgotten. A purge records it before
    /// its row goes; a proof that makes the part redundant records it before the row goes; a refused
    /// last chunk keeps its row (and so its reservation) instead. The records survive a restart, and
    /// a sweep removes the files once they can go.
    #[test]
    fn failed_part_cleanup_is_retried_after_reopen() {
        let _sweep = sweep_lock();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-cleanup-reopen-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let held = |part: &std::path::Path| {
            std::fs::create_dir_all(part).unwrap();
            std::fs::write(part.join("held"), b"x").unwrap();
        };
        let release = |part: &std::path::Path| {
            std::fs::remove_dir_all(part).unwrap();
            std::fs::write(part, b"stale").unwrap();
        };
        let purged = format!("{:064x}", 81u32);
        let proved = vec![4u8; 1024];
        let proved_hash = format!("{:x}", Sha256::digest(&proved));
        let refused = format!("{:064x}", 83u32);
        let purged_part = part_for(&sharded(&cfg.blob_dir(), &purged), "x");
        let proved_part = part_for(&sharded(&cfg.blob_dir(), &proved_hash), "a");
        let refused_part = part_for(&sharded(&cfg.blob_dir(), &refused), "a");

        // a purge whose part will not unlink
        {
            let mut conn = crate::db::open(&cfg.db_path()).unwrap();
            crate::db::migrate(&mut conn).unwrap();
            for who in ["x", "a", "b"] {
                conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who])
                    .unwrap();
            }
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at) VALUES (?1,'x',8,'image/png',3,0)",
                [&purged],
            )
            .unwrap();
            held(&purged_part);
            crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account("x".to_string()), "test").unwrap();
        }
        // a proof that makes a held part redundant, and a refused last chunk over a held part
        {
            let conn = crate::db::open(&cfg.db_path()).unwrap();
            let now = crate::now_ms();
            let dest = sharded(&cfg.blob_dir(), &proved_hash);
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::write(&dest, &proved).unwrap();
            conn.execute(
                "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                 VALUES (?1,1024,'image/png',0,'b',1024,1)",
                [&proved_hash],
            )
            .unwrap();
            for (hash, size) in [(&proved_hash, 1024), (&refused, 4096)] {
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                     VALUES (?1,'a',?2,'image/png',?2,?3)",
                    rusqlite::params![hash, size, now],
                )
                .unwrap();
            }
            held(&proved_part);
            held(&refused_part);
            let s = crate::app::Shared::new(conn, cfg.clone()).unwrap();
            assert_eq!(settle_chunk(&s, &proved_hash, 1024, true, "a").unwrap().status(), StatusCode::CREATED);
            crate::accounts::set_quota(&s.db.write(crate::metrics::Class::Other), "a", Some(1), now).unwrap();
            match settle_chunk(&s, &refused, 4096, true, "a") {
                Err(e) => assert_eq!((e.0.as_u16(), e.1), (507, "quota")),
                Ok(_) => panic!("over the quota"),
            }
            let kept: i64 = s
                .db
                .write(crate::metrics::Class::Other)
                .query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1 AND account_id = 'a'", [&refused], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(kept, 1, "a refused part that will not unlink keeps its row and its reservation");
            s.shutdown();
        }

        // a restart; the files can go now
        let mut conn = crate::db::open(&cfg.db_path()).unwrap();
        crate::db::migrate(&mut conn).unwrap();
        let pending: i64 = conn.query_row("SELECT count(*) FROM blob_cleanup", [], |r| r.get(0)).unwrap();
        assert_eq!(pending, 2, "the purged and the redundant part are remembered across the restart");
        for part in [&purged_part, &proved_part, &refused_part] {
            release(part);
        }
        expire_uploads(&conn, &cfg, crate::now_ms(), UPLOAD_TTL_MS, &open_set()).unwrap();
        assert!(!purged_part.exists(), "the purged account's part is removed");
        assert!(!proved_part.exists(), "and the redundant one");
        let pending: i64 = conn.query_row("SELECT count(*) FROM blob_cleanup", [], |r| r.get(0)).unwrap();
        assert_eq!(pending, 0);
        assert!(refused_part.exists(), "a part its row still tracks is the upload's, not the sweep's");
    }

    /// A part file that will not unlink does not abort the purge: the rows are already committed
    /// gone, and the rest of the work - the other parts, the unreferenced blobs, the log - still
    /// happens (second review of the D1 range, finding 3).
    #[test]
    fn purging_an_account_tolerates_a_part_it_cannot_remove() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('x','person','x',0)", []).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-purge-stuck-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let stuck = format!("{:064x}", 1u32);
        let ordinary = format!("{:064x}", 2u32);
        let stored = format!("{:064x}", 3u32);
        for hash in [&stuck, &ordinary] {
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                 VALUES (?1,'x',8,'image/png',3,0)",
                [hash],
            )
            .unwrap();
        }
        let stuck_part = part_for(&sharded(&cfg.blob_dir(), &stuck), "x");
        std::fs::create_dir_all(&stuck_part).unwrap();
        std::fs::write(stuck_part.join("held"), b"x").unwrap();
        let ordinary_part = part_for(&sharded(&cfg.blob_dir(), &ordinary), "x");
        std::fs::write(&ordinary_part, b"abc").unwrap();
        let dest = sharded(&cfg.blob_dir(), &stored);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, b"stored").unwrap();
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,6,'image/png',0,'x',6,1)",
            [&stored],
        )
        .unwrap();

        crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account("x".to_string()), "test").unwrap();
        assert!(!ordinary_part.exists(), "the ordinary part is removed");
        assert!(stuck_part.exists(), "the one that cannot be removed stays");
        let blobs: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&stored], |r| r.get(0)).unwrap();
        assert_eq!(blobs, 0, "an unreferenced stored blob is still dropped");
        assert!(!dest.exists());
        assert!(cfg.server.data_dir.join("purge.log").exists(), "and the purge is logged");
    }

    /// The uploads a request is writing: expiry leaves a key in this set alone.
    fn open_set() -> std::sync::Mutex<std::collections::HashSet<(String, String)>> {
        std::sync::Mutex::new(std::collections::HashSet::new())
    }

    /// An upload a request is writing is not swept out from under it (review of the D1 range,
    /// finding 2): its part may be mid-hash, and removing it would answer 500.
    #[test]
    fn expiry_leaves_an_upload_a_request_is_writing() {
        let _sweep = sweep_lock();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-expire-open-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let now = 10 * 86_400_000;
        let old = now - UPLOAD_TTL_MS - 1;
        let hash = format!("{:064x}", 11u32);
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'a',8,'image/png',8,?2)",
            rusqlite::params![hash, old],
        )
        .unwrap();
        let part = sharded(&cfg.blob_dir(), &hash).with_extension("a.part");
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::write(&part, vec![1u8; 8]).unwrap();

        let open = std::sync::Mutex::new(std::collections::HashSet::from([(hash.clone(), "a".to_string())]));
        assert_eq!(expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open).unwrap(), 0, "in flight: left alone");
        let rows: i64 =
            conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1);
        assert!(part.exists(), "the part a request is writing stays");
        // once nothing claims it, the next sweep takes it
        assert_eq!(expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap(), 1);
        assert!(!part.exists());
    }

    /// A stale upload of a hash another account has since stored is not that account's renamed
    /// part: expiry drops it, and nobody gains access to the stored file (review of the D1 range,
    /// finding 1).
    #[test]
    fn expiry_does_not_promote_a_strangers_file() {
        let _sweep = sweep_lock();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        for who in ["a", "b"] {
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who]).unwrap();
        }
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-expire-stranger-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let now = 10 * 86_400_000;
        let old = now - UPLOAD_TTL_MS - 1;
        let hash = format!("{:064x}", 7u32);
        let size = 4096u64;
        // Alice claimed one byte of Bob's target a week ago, and nothing of hers is on disk
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'a',?2,'image/png',1,?3)",
            rusqlite::params![hash, size as i64, old],
        )
        .unwrap();
        // Bob finished it in the meantime
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, vec![9u8; size as usize]).unwrap();
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,?2,'image/png',?3,'b',?2,1)",
            rusqlite::params![hash, size as i64, now],
        )
        .unwrap();

        assert_eq!(expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap(), 1);
        let holders: i64 = conn
            .query_row("SELECT count(*) FROM blob_holder WHERE hash = ?1 AND account_id = 'a'", [&hash], |r| r.get(0))
            .unwrap();
        assert_eq!(holders, 0, "a stale row cannot prove bytes that were never sent");
        let uploads: i64 =
            conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(uploads, 0, "the stale row is swept");
        assert!(dest.exists(), "and Bob's file stays");
        let donor: String =
            conn.query_row("SELECT uploaded_by FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(donor, "b");
    }

    /// D1's second review (finding 4): a row whose part cannot be removed used to sit at the head of
    /// every sweep, so with a full page of them the rows behind were never reached. The sweep now
    /// continues after a keyset cursor: two hundred stuck rows, then one ordinary abandoned upload -
    /// the next sweep reaches it.
    #[test]
    fn a_stuck_head_does_not_starve_the_sweep() {
        let _sweep = sweep_lock();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-expire-head-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let now = 10 * 86_400_000;
        let old = now - UPLOAD_TTL_MS - 1;
        let insert = |hash: &str| {
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                 VALUES (?1,'a',8,'image/png',0,?2)",
                rusqlite::params![hash, old],
            )
            .unwrap();
        };
        for i in 0..200u32 {
            let hash = format!("{:064x}", i + 1);
            insert(&hash);
            let part = sharded(&cfg.blob_dir(), &hash).with_extension("a.part");
            std::fs::create_dir_all(part.parent().unwrap()).unwrap();
            std::fs::create_dir(&part).unwrap();
            std::fs::write(part.join("held"), b"x").unwrap();
        }
        let victim = format!("{:064x}", 999u32);
        insert(&victim);
        let victim_part = sharded(&cfg.blob_dir(), &victim).with_extension("a.part");
        std::fs::write(&victim_part, vec![1u8; 8]).unwrap();

        assert_eq!(expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap(), 200, "the stuck head");
        assert_eq!(
            expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap(),
            1,
            "the row behind them is reached"
        );
        assert!(!victim_part.exists(), "and swept");
        assert_eq!(
            expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap(),
            200,
            "the pass after it starts over"
        );
        // leave the process-wide cursor clean for the other tests in this binary
    }

    /// R4 Hyd-2: if `fs::rename` fails in `settle_chunk`, `blob_promotion` must not be left
    /// orphaned (blocking every other account with 409 forever), and on `NotFound` `blob_upload`
    /// must be dropped too.
    #[test]
    fn settle_chunk_rename_error_clears_blob_promotion() {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-hyd2-rename-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let s = shared_for_a(&cfg);
        let bytes = vec![0x42u8; 1024];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                 VALUES (?1,'a',?2,'application/octet-stream',?2,0)",
                rusqlite::params![hash, bytes.len() as i64],
            )
            .unwrap();
        }
        // Part file is missing (`NotFound` on rename): `settle_chunk` must clean up both
        // `blob_promotion` and `blob_upload`.
        let err = settle_chunk(&s, &hash, bytes.len() as u64, true, "a").unwrap_err();
        assert_eq!(err.0, StatusCode::CONFLICT, "missing part returns conflict so client restarts");
        let (promos, uploads): (i64, i64) = {
            let conn = s.db.write(crate::metrics::Class::Other);
            (
                conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap(),
                conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap(),
            )
        };
        assert_eq!((promos, uploads), (0, 0), "failed rename must not orphan blob_promotion or missing blob_upload");
    }

    /// Round 7 (D1 review finding 4): when a takeover's rename fails, the previous owner's bytes at
    /// the destination used to lose their last record (both promotions deleted, no blob row, no
    /// cleanup row) and no sweep or purge could ever find them. The destination is recorded now.
    #[test]
    fn a_failed_takeover_rename_keeps_the_destination_tracked() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                FAIL_FINISH_RENAME.with(|c| c.set(false));
            }
        }
        let _reset = Reset;
        let bytes = vec![0x5Fu8; 1024];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let size = bytes.len() as i64;
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-r7-rename-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let s = shared_for_a(&cfg);
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                 VALUES (?1,'b',?2,'application/octet-stream',?2,0,'renamed')",
                rusqlite::params![hash, size],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                 VALUES (?1,'b',?2,'application/octet-stream',0)",
                rusqlite::params![hash, size],
            )
            .unwrap();
            crate::accounts::suspend(&conn, "b", "takeover", 1).unwrap();
        }
        std::fs::write(&dest, &bytes).unwrap();

        // A sends the whole file; its rename fails after it has taken over B's attribution
        let (_, step) = claim_chunk(&s, &hash, &alice_headers(), (0, size as u64 - 1, size as u64)).unwrap();
        let Chunk::Write { claim, part } = step else { panic!("expected a write") };
        assert!(write_chunk(&part, 0, &bytes, true, &hash).unwrap());
        FAIL_FINISH_RENAME.with(|c| c.set(true));
        let settled = settle_chunk(&s, &hash, size as u64, true, "a");
        drop(claim);
        assert!(settled.is_err(), "the injected rename failure is reported");

        // the bytes at the destination are tracked by something that can remove them
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            let tracked: i64 = conn
                .query_row(
                    "SELECT (SELECT count(*) FROM blob_cleanup WHERE hash = ?1 AND name = ?1)
                          + (SELECT count(*) FROM blob_promotion WHERE hash = ?1)
                          + (SELECT count(*) FROM blob WHERE hash = ?1)",
                    [&hash],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(tracked > 0, "nothing records the destination file any more");
        }
        // B's row still claims the bytes, so the one rule keeps them and the record waits; once
        // that claim is gone (B's client never returns, or an operator purges B) the sweep removes
        // the file it recorded.
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            *CLEANUP_CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = None;
            let open = open_set();
            sweep_cleanup(&conn, &cfg, &open, 200).unwrap();
            assert!(dest.exists(), "another account's row still claims the bytes");
            conn.execute("DELETE FROM blob_upload WHERE hash = ?1 AND account_id = 'b'", [&hash]).unwrap();
            // the failed takeover left A's own upload row (and its part) behind: a live claim is a
            // reason to keep the destination until the upload resolves, whoever made the cleanup
            // record (round 3 finding 3), so retire it as its expiry would
            conn.execute("DELETE FROM blob_upload WHERE hash = ?1 AND account_id = 'a'", [&hash]).unwrap();
            let _ = std::fs::remove_file(sharded(&cfg.blob_dir(), &hash).with_extension("a.part"));
            sweep_cleanup(&conn, &cfg, &open, 200).unwrap();
            sweep_cleanup(&conn, &cfg, &open, 200).unwrap();
            let left: i64 =
                conn.query_row("SELECT count(*) FROM blob_cleanup WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
            assert_eq!(left, 0, "the sweep could not remove the tracked destination");
            assert_files_accounted(&conn, &cfg);
        }
        assert!(!dest.exists(), "the bytes no owner claims are gone");
        s.shutdown();
    }

    /// Round 7 (D1 review finding 4, the purge inventory): a promotion with no `blob_upload` row
    /// (a crash, or a failed takeover) is the destination's only record. Purging the account must
    /// find it too.
    #[test]
    fn purge_removes_an_attributed_destination_without_an_upload_row() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-r7-purge-promo-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let bytes = vec![0x60u8; 512];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, &bytes).unwrap();
        conn.execute(
            "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',512,'image/png',0)",
            [&hash],
        )
        .unwrap();

        crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account("a".to_string()), "test").unwrap();
        assert!(!dest.exists(), "the attributed destination survived the purge");
        let rows: i64 =
            conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0);
        let queued: i64 =
            conn.query_row("SELECT count(*) FROM blob_cleanup WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(queued, 0, "and nothing was left queued for a file that is gone");
    }

    /// Round 7 (D1 review finding 5): a rename the filesystem refuses (a shard directory root made,
    /// a sharing violation) must not stop the server from starting or stall the sweep on the same
    /// row for ever. The row and its bytes are kept, and the next attempt tries again.
    #[test]
    fn startup_keeps_running_when_a_finish_rename_is_refused() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                FAIL_FINISH_RENAME.with(|c| c.set(false));
            }
        }
        let _reset = Reset;
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-r7-rename-startup-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let bytes = vec![0x61u8; 2048];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let dest = sharded(&cfg.blob_dir(), &hash);
        let part = part_for(&dest, "a");
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::write(&part, &bytes).unwrap();
        {
            let mut conn = crate::db::open(&cfg.db_path()).unwrap();
            crate::db::migrate(&mut conn).unwrap();
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                 VALUES (?1,'a',?2,'application/octet-stream',?2,0,'verified')",
                rusqlite::params![hash, bytes.len() as i64],
            )
            .unwrap();
        }
        FAIL_FINISH_RENAME.with(|c| c.set(true));
        let conn = crate::db::open(&cfg.db_path()).unwrap();
        let s = crate::app::Shared::new(conn, cfg.clone()).expect("a refused rename must not stop the server");
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            let rows: i64 =
                conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
            assert_eq!(rows, 1, "the upload and its bytes are kept for the next attempt");
        }
        assert!(part.is_file(), "its bytes are not thrown away");
        s.shutdown();
    }

    /// Round 7 (D1 review finding 6): a parked (over-quota) upload was re-hashed in full by every
    /// expiry sweep and every start, under the writer, for ever - up to 200 x 100 MB a minute while
    /// every write waited. The cheap quota check now comes before the hash.
    #[test]
    fn a_parked_over_quota_upload_is_not_rehashed_by_every_sweep() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-r7-parked-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let bytes = vec![0x62u8; 4096];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let dest = sharded(&cfg.blob_dir(), &hash);
        let part = part_for(&dest, "a");
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        std::fs::write(&part, &bytes).unwrap();
        let now = 1_790_000_000_000i64;
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
             VALUES (?1,'a',?2,'application/octet-stream',?2,?3,'verified')",
            rusqlite::params![hash, bytes.len() as i64, now],
        )
        .unwrap();
        // a quota one byte short of the file: the grant is refused for now, and every sweep used to
        // read all 4 KB to learn that
        crate::accounts::set_quota(&conn, "a", Some(1), now).unwrap();
        let open = open_set();
        HASHES.with(|c| c.set(0));
        for _ in 0..2 {
            crate::blobs::expire_uploads(&conn, &cfg, now + 60_000, 0, &open).unwrap();
        }
        let hashes = HASHES.with(std::cell::Cell::get);
        assert_eq!(hashes, 0, "a parked upload was read {hashes} times by two sweeps");
        let rows: i64 =
            conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1, "the parked upload and its bytes are kept");
        assert!(part.is_file());
    }

    /// Round 7 (D1 review finding 6): two parked uploads must not block each other under a quota
    /// either one fits, and parked rows must not hold the account's open-upload slots.
    #[test]
    fn parked_uploads_do_not_block_each_other_or_hold_slots() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        for (n, state) in [(1u8, "verified"), (2, "renamed"), (3, "receiving")] {
            let hash = format!("{:064x}", u32::from(n));
            conn.execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                 VALUES (?1,'a',100,'application/octet-stream',100,0,?2)",
                rusqlite::params![hash, state],
            )
            .unwrap();
        }
        assert_eq!(crate::accounts::reserved(&conn, "a", None).unwrap(), 100, "only the row still receiving reserves");
        assert_eq!(open_upload_count(&conn, "a").unwrap(), 1, "parked rows do not hold the account's slots");
        // and a parked 100 MB upload finishes once the quota allows it
        assert!(crate::accounts::fits_uploading(&conn, &crate::config::Config::default(), "a", 100, Some("")).unwrap());
    }

    /// Every file under the blob directory is accounted for: a `blob` row's file, a live upload's
    /// part (or the legacy name), an attributed destination, or a `blob_cleanup` record. A file no
    /// row and no record names is the leak round 5's finding 2 was about, and every crash cell (and
    /// the two-account cases) must leave none (D1 round 7 finding 8).
    fn assert_files_accounted(conn: &rusqlite::Connection, cfg: &crate::config::Config) {
        let mut st =
            conn.prepare("SELECT hash, '' FROM blob UNION ALL SELECT hash, account_id FROM blob_promotion").unwrap();
        let named: Vec<(String, String)> =
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap();
        let mut st = conn.prepare("SELECT hash, account_id, legacy FROM blob_upload").unwrap();
        let uploads: Vec<(String, String, bool)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let mut st = conn.prepare("SELECT hash, name FROM blob_cleanup").unwrap();
        let queued: Vec<(String, String)> =
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap();
        let mut stray = Vec::new();
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else {
                    out.push(p);
                }
            }
        }
        let mut files = Vec::new();
        walk(&cfg.blob_dir(), &mut files);
        for path in files {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let hash = name.split('.').next().unwrap_or_default().to_string();
            let stored = name == hash && named.iter().any(|(h, _)| *h == hash);
            let part = uploads.iter().any(|(h, account, legacy)| {
                h == &hash && (name == format!("{hash}.{account}.part") || (*legacy && name == format!("{hash}.part")))
            });
            let tracked = queued.iter().any(|(h, n)| *h == hash && *n == name);
            if !(stored || part || tracked) {
                stray.push(path);
            }
        }
        assert!(stray.is_empty(), "files no row and no cleanup record names: {stray:?}");
    }

    /// R4 Hyd-3 / R5 Group E (Astra #10) and round 6 (Opus nit N1): a pre-0030 legacy upload whose
    /// `<hash>.part` cannot be adopted is cleaned up without losing its row. The injection is
    /// deterministic (no Windows open-handle semantics), and the test proves it was REACHED: the
    /// adoption attempt counter moves. Then a legacy part that cannot be unlinked at all keeps the
    /// row (and so the reservation) until it can.
    #[test]
    fn legacy_unremovable_part_keeps_row_across_expiry() {
        struct FailAdoptGuard;
        impl Drop for FailAdoptGuard {
            fn drop(&mut self) {
                FAIL_LEGACY_ADOPT_RENAME.with(|c| c.set(false));
            }
        }

        let _sweep = sweep_lock();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate_to(&mut conn, "0034_operator_powers").unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-hyd3-legacy-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();

        let now = 10 * 86_400_000;
        let old_ts = now - UPLOAD_TTL_MS - 1;
        let hash = format!("{:064x}", 91u32);
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,4096,'image/png',?2,'a',1024,0)",
            rusqlite::params![hash, old_ts],
        )
        .unwrap();
        crate::db::migrate(&mut conn).unwrap();

        let dest = sharded(&cfg.blob_dir(), &hash);
        let old_part = dest.with_extension("part");
        std::fs::create_dir_all(old_part.parent().unwrap()).unwrap();
        std::fs::write(&old_part, vec![1u8; 1024]).unwrap();

        FAIL_LEGACY_ADOPT_RENAME.with(|c| c.set(true));
        let _guard = FailAdoptGuard;

        // 1. A regular legacy part: adoption is attempted, fails (injected), and the fallback still
        //    removes the old name and the row - never leaving an upload nobody can finish.
        let attempts = LEGACY_ADOPT_ATTEMPTS.with(|c| c.get());
        expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
        assert!(
            LEGACY_ADOPT_ATTEMPTS.with(|c| c.get()) > attempts,
            "the adoption rename was reached, so the injection proves something"
        );
        let rows: i64 = conn
            .query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1 AND account_id = 'a'", [&hash], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0, "fallback cleanup dropped the expired upload");
        assert!(!old_part.exists(), "and its legacy <hash>.part");
        assert!(!part_for(&dest, "a").exists(), "no adopted copy was left behind");

        // 2. A legacy part that cannot be unlinked at all (a directory): the row stays with its
        //    reservation, and the next sweep takes both once the path is a plain file again.
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,legacy)
             VALUES (?1,'a',4096,'image/png',1024,?2,1)",
            rusqlite::params![hash, old_ts],
        )
        .unwrap();
        std::fs::create_dir_all(&old_part).unwrap();
        std::fs::write(old_part.join("held"), b"x").unwrap();
        expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
        let rows: i64 = conn
            .query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1 AND account_id = 'a'", [&hash], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1, "an unreadable legacy part keeps its row and its reservation");
        assert!(old_part.exists());

        std::fs::remove_dir_all(&old_part).unwrap();
        std::fs::write(&old_part, vec![1u8; 1024]).unwrap();
        expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
        let rows_after: i64 = conn
            .query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1 AND account_id = 'a'", [&hash], |r| r.get(0))
            .unwrap();
        assert_eq!(rows_after, 0, "once the legacy part can go, so does the row");
        assert!(!old_part.exists());
        assert!(!part_for(&dest, "a").exists());
    }

    /// R4 Hyd-4 (first half): 200 stuck `blob_cleanup` rows must not starve cleanup of the 201st
    /// entry — `sweep_cleanup` advances a keyset cursor across calls.
    #[test]
    fn a_stuck_cleanup_head_does_not_starve_the_cleanup_sweep() {
        let _sweep = sweep_lock();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-hyd4-cleanup-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();

        for i in 1..=200u32 {
            let hash = format!("{:064x}", i);
            let part = part_for(&sharded(&cfg.blob_dir(), &hash), "a");
            std::fs::create_dir_all(&part).unwrap();
            std::fs::write(part.join("held"), b"x").unwrap();
            let name = part.file_name().unwrap().to_string_lossy().into_owned();
            conn.execute(
                "INSERT INTO blob_cleanup(hash,account_id,name,at) VALUES (?1,'a',?2,1)",
                rusqlite::params![hash, name],
            )
            .unwrap();
        }
        let victim = format!("{:064x}", 999u32);
        let victim_part = part_for(&sharded(&cfg.blob_dir(), &victim), "a");
        std::fs::create_dir_all(victim_part.parent().unwrap()).unwrap();
        std::fs::write(&victim_part, b"removable").unwrap();
        let victim_name = victim_part.file_name().unwrap().to_string_lossy().into_owned();
        conn.execute(
            "INSERT INTO blob_cleanup(hash,account_id,name,at) VALUES (?1,'a',?2,2)",
            rusqlite::params![victim, victim_name],
        )
        .unwrap();

        let now = 10 * 86_400_000;
        expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
        assert!(victim_part.exists(), "first page covered the 200 stuck entries");
        expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
        assert!(!victim_part.exists(), "second page moved past the 200 stuck entries and removed the 201st");
        let remaining: i64 =
            conn.query_row("SELECT count(*) FROM blob_cleanup WHERE hash = ?1", [&victim], |r| r.get(0)).unwrap();
        assert_eq!(remaining, 0, "the 201st cleanup record was cleared");
    }

    /// R4 Hyd-4 (second half): `expire_uploads` must not promote a crashed rename while the
    /// uploading account is suspended; it keeps the row, record and file until resume.
    #[test]
    fn expiry_does_not_promote_a_crashed_rename_for_a_suspended_account() {
        let _sweep = sweep_lock();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-hyd4-suspend-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();

        let now = 10 * 86_400_000;
        let old = now - UPLOAD_TTL_MS - 1;
        let hash = format!("{:064x}", 92u32);
        let size = 4096u64;
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, vec![7u8; size as usize]).unwrap();
        conn.execute(
            "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'a',?2,'image/png',0)",
            rusqlite::params![hash, size as i64],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'a',?2,'image/png',?2,?3)",
            rusqlite::params![hash, size as i64, old],
        )
        .unwrap();
        crate::accounts::suspend(&conn, "a", "hyd4-test", now).unwrap();

        expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
        let blob: i64 = conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        let up: i64 =
            conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        let promo: i64 =
            conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!((blob, up, promo), (0, 1, 1), "suspended account: deferred without dropping row or record");
        assert!(dest.exists(), "verified file stays on disk until resume");

        crate::accounts::resume(&conn, "a", now).unwrap();
        expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
        let blob_after: i64 = conn
            .query_row("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete = 1", [&hash], |r| r.get(0))
            .unwrap();
        let up_after: i64 =
            conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        let promo_after: i64 =
            conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
        assert_eq!((blob_after, up_after, promo_after), (1, 0, 0), "after resume, expiry finishes the promotion");
        assert!(dest.exists());
    }

    /// Group (A) (Astra #2): while a chunk request holds its upload claim before settling, HEAD
    /// must return identical status and `upload-offset` headers for an absent hash and for private
    /// blobs of different sizes stored by another account; afterwards both paths finish cleanly.
    #[test]
    fn group_a_inflight_head_progress_parity_matrix() {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-group-a-inflight-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();

        let tiny = vec![1u8; 100];
        let small = vec![2u8; 512];
        let big = vec![3u8; 4096];
        let h = |b: &[u8]| format!("{:x}", Sha256::digest(b));
        let targets = [
            ("absent", h(b"group-a-absent-inflight")),
            ("private_100B", h(&tiny)),
            ("private_512B", h(&small)),
            ("private_4096B", h(&big)),
        ];

        let mut baseline_first: Option<(u16, Option<String>)> = None;
        let mut baseline_second: Option<(u16, Option<String>)> = None;
        for (label, target) in &targets {
            let s = shared_for_a(&cfg);
            {
                let conn = s.db.write(crate::metrics::Class::Other);
                conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
                for bytes in [&tiny, &small, &big] {
                    let bh = h(bytes);
                    let dest = sharded(&cfg.blob_dir(), &bh);
                    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
                    std::fs::write(&dest, bytes).unwrap();
                    conn.execute(
                        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                         VALUES (?1,?2,'application/octet-stream',0,'b',?2,1)",
                        rusqlite::params![bh, bytes.len() as i64],
                    )
                    .unwrap();
                }
            }
            let headers = alice_headers();
            // 1. First chunk 0-255/1024 claimed and held before write settles.
            let (_, step1) = claim_chunk(&s, target, &headers, (0, 255, 1024)).unwrap();
            let head1 = match head_lookup(&s, target, &headers).unwrap() {
                HeadStep::Answer(r) => (
                    r.status().as_u16(),
                    r.headers().get("upload-offset").and_then(|v| v.to_str().ok()).map(str::to_string),
                ),
                HeadStep::Verify { .. } => panic!("{label}: busy HEAD must not verify"),
            };
            // Write first chunk and release claim.
            match step1 {
                Chunk::Write { claim, part } => {
                    assert!(!write_chunk(&part, 0, &[9u8; 256], false, target).unwrap());
                    drop(claim);
                }
                Chunk::Answer(_) => panic!("{label}: expected Write"),
            }
            // 2. Second chunk 256-511/1024 claimed and held before write settles.
            let (_, step2) = claim_chunk(&s, target, &headers, (256, 511, 1024)).unwrap();
            let head2 = match head_lookup(&s, target, &headers).unwrap() {
                HeadStep::Answer(r) => (
                    r.status().as_u16(),
                    r.headers().get("upload-offset").and_then(|v| v.to_str().ok()).map(str::to_string),
                ),
                HeadStep::Verify { .. } => panic!("{label}: busy HEAD must not verify"),
            };
            drop(step2);
            if let Some(expected) = &baseline_first {
                assert_eq!(&head1, expected, "in-flight first-chunk HEAD diverged for {label}");
            } else {
                baseline_first = Some(head1);
            }
            if let Some(expected) = &baseline_second {
                assert_eq!(&head2, expected, "in-flight second-chunk HEAD diverged for {label}");
            } else {
                baseline_second = Some(head2);
            }
            s.shutdown();
        }
        // 3. Verify successful final uploads on both absent and private paths.
        let fresh = vec![0x42u8; 1024];
        let fresh_hash = h(&fresh);
        for (label, bytes, pre_stored) in [("absent_final", &fresh, false), ("private_final", &big, true)] {
            let s = shared_for_a(&cfg);
            let target = h(bytes);
            if pre_stored {
                let dest = sharded(&cfg.blob_dir(), &target);
                std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
                std::fs::write(&dest, bytes).unwrap();
                let conn = s.db.write(crate::metrics::Class::Other);
                conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
                conn.execute(
                    "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                     VALUES (?1,?2,'application/octet-stream',0,'b',?2,1)",
                    rusqlite::params![target, bytes.len() as i64],
                )
                .unwrap();
            }
            let total = bytes.len() as u64;
            let mid = total / 2;
            let headers = alice_headers();
            let (_, s1) = claim_chunk(&s, &target, &headers, (0, mid - 1, total)).unwrap();
            let Chunk::Write { claim, part } = s1 else { panic!("{label}: chunk 1 write") };
            assert!(!write_chunk(&part, 0, &bytes[..mid as usize], false, &target).unwrap());
            drop(claim);
            let (_, s2) = claim_chunk(&s, &target, &headers, (mid, total - 1, total)).unwrap();
            let Chunk::Write { claim, part } = s2 else { panic!("{label}: chunk 2 write") };
            assert!(write_chunk(&part, mid, &bytes[mid as usize..], true, &target).unwrap());
            let resp = settle_chunk(&s, &target, total, true, "a").unwrap();
            drop(claim);
            assert_eq!(resp.status(), StatusCode::CREATED, "{label}: final settle");
            let HeadStep::Answer(head_done) = head_lookup(&s, &target, &headers).unwrap() else {
                panic!("{label}: completed HEAD");
            };
            assert_eq!(head_done.status(), StatusCode::OK, "{label}: readable after finish");
            assert_eq!(
                head_done.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()),
                Some(total.to_string().as_str())
            );
            assert!(!part.exists(), "{label}: part cleaned up");
            s.shutdown();
        }
        let _ = fresh_hash;
    }

    /// Group (A) (Astra #11): replaying provisional migrations 0030+ against an already-upgraded
    /// populated database must succeed and preserve completed holders and uploads.
    #[test]
    fn group_a_provisional_migrations_replay_cleanly_on_populated_db() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        for who in ["a", "b"] {
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who]).unwrap();
        }
        let hash = format!("{:064x}", 111u32);
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,128,'image/png',10,'b',128,1)",
            [&hash],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob_holder(hash,account_id,received,matches,is_complete) VALUES (?1,'a',128,1,1)",
            [&hash],
        )
        .unwrap();
        let up = format!("{:064x}", 112u32);
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'a',512,'image/png',256,20)",
            [&up],
        )
        .unwrap();

        let v29 = crate::db::MIGRATIONS.iter().position(|(n, _)| *n == "0034_operator_powers").unwrap() + 1;
        crate::db::set_meta(&conn, "schema_version", &v29.to_string()).unwrap();
        // its record must be the entry at that version (round 3 finding 8): a version with a later
        // name is another build's database, not one a replay may touch
        crate::db::set_meta(&conn, "last_migration", crate::db::MIGRATIONS[v29 - 1].0).unwrap();
        crate::db::migrate(&mut conn).unwrap();

        let held: i64 = conn
            .query_row(
                "SELECT received FROM blob_holder WHERE hash = ?1 AND account_id = 'a' AND is_complete = 1",
                [&hash],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(held, 128, "completed holder preserved across migration replay");
        let rec: i64 = conn
            .query_row("SELECT received FROM blob_upload WHERE hash = ?1 AND account_id = 'a'", [&up], |r| r.get(0))
            .unwrap();
        assert_eq!(rec, 256, "in-progress upload preserved across migration replay");
    }

    /// Group (B) (Astra #1, #3, #9): crash-injection matrix across crash states and entry points
    /// (`HEAD`, `PUT`, `settle`, `expiry`, `startup`), verifying verified parts always replace old
    /// `dest` (keeping foreign-owner guard), orphan `blob_promotion` rows (with/without `dest`) are
    /// repaired, 0-byte parts are removed, and both legacy part names are retired together.
    #[test]
    fn group_b_crash_injection_matrix() {
        let _sweep = sweep_lock();
        let good = vec![0x5Au8; 2048];
        let good_hash = format!("{:x}", Sha256::digest(&good));
        let stale_dest_bytes = vec![0x11u8; 2048];
        let bad_bytes = vec![0xEEu8; 2048];

        // 1. Pre-rename states with different bytes at `dest`: both WITH and WITHOUT our own
        //    `blob_promotion` row, HEAD must rename the verified part over `dest` (never discard
        //    `part` or 409) and the reopened stored file must hash to `good_hash` (Astra #1).
        for (label, with_promo) in [("pre_rename_with_promo", true), ("pre_rename_without_promo", false)] {
            let dir = TempDir(std::env::temp_dir().join(format!("chorus-gb-a1-{label}-{}", rand::random::<u64>())));
            std::fs::create_dir_all(dir.0.clone()).unwrap();
            let mut cfg = crate::config::Config::default();
            cfg.server.data_dir = dir.0.clone();
            let dest = sharded(&cfg.blob_dir(), &good_hash);
            let part = part_for(&dest, "a");
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::write(&dest, &stale_dest_bytes).unwrap();
            std::fs::write(&part, &good).unwrap();
            {
                let mut conn = crate::db::open(&cfg.db_path()).unwrap();
                crate::db::migrate(&mut conn).unwrap();
                conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();
                conn.execute(
                    "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
                     VALUES ('a-device','a','a','a','cli','k',0)",
                    [],
                )
                .unwrap();
                let now = crate::now_ms();
                conn.execute(
                    "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,'a-device',?2,?3)",
                    rusqlite::params![crate::auth::hash("t"), now, now + 3_600_000],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                     VALUES (?1,'a',?2,'application/octet-stream',?2,?3)",
                    rusqlite::params![good_hash, good.len() as i64, now],
                )
                .unwrap();
                if with_promo {
                    conn.execute(
                        "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                         VALUES (?1,'a',?2,'application/octet-stream',?3)",
                        rusqlite::params![good_hash, good.len() as i64, now],
                    )
                    .unwrap();
                }
            }
            let conn = crate::db::open(&cfg.db_path()).unwrap();
            let s = crate::app::Shared::new(conn, cfg.clone()).unwrap();
            let step = head_lookup(&s, &good_hash, &alice_headers()).unwrap();
            let HeadStep::Verify { account, size, mime, claim, part: vpart } = step else {
                panic!("{label}: expected HeadStep::Verify for full part");
            };
            assert!(file_matches(&vpart, &good_hash).unwrap());
            let resp = head_settle(&s, &good_hash, &account, size, &mime, &vpart, true, claim)
                .unwrap_or_else(|e| panic!("{label}: head_settle failed with {:?} {}", e.0, e.1));
            assert_eq!(resp.status(), StatusCode::OK, "{label}: HEAD must complete verified part");
            s.shutdown();
            drop(s);

            // Reopen and verify stored digest matches `good_hash`, not `stale_dest_bytes`.
            assert!(file_matches(&dest, &good_hash).unwrap(), "{label}: stored dest must match verified digest");
            assert!(!part.exists(), "{label}: part was renamed into dest");
            let conn = crate::db::open(&cfg.db_path()).unwrap();
            let blob_ok: i64 = conn
                .query_row("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete = 1", [&good_hash], |r| r.get(0))
                .unwrap();
            let promo_left: i64 = conn
                .query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&good_hash], |r| r.get(0))
                .unwrap();
            assert_eq!((blob_ok, promo_left), (1, 0), "{label}: promoted and lock cleared");
        }

        // 2. A stale foreign attribution no longer locks anyone out (round 6, Opus 1 / D-455): 'b'
        //    owns `blob_promotion` with its own live row, and 'a' settles a hash-verified part. 'a'
        //    takes the attribution over and is granted the file; the stale (unverified) `dest` is
        //    replaced by the verified bytes, not adopted.
        {
            let dir = TempDir(std::env::temp_dir().join(format!("chorus-gb-foreign-{}", rand::random::<u64>())));
            std::fs::create_dir_all(dir.0.clone()).unwrap();
            let mut cfg = crate::config::Config::default();
            cfg.server.data_dir = dir.0.clone();
            let s = shared_for_a(&cfg);
            let dest = sharded(&cfg.blob_dir(), &good_hash);
            let part = part_for(&dest, "a");
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::write(&dest, &stale_dest_bytes).unwrap();
            std::fs::write(&part, &good).unwrap();
            {
                let conn = s.db.write(crate::metrics::Class::Other);
                conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
                for who in ["a", "b"] {
                    conn.execute(
                        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                         VALUES (?1,?2,?3,'application/octet-stream',?3,0)",
                        rusqlite::params![good_hash, who, good.len() as i64],
                    )
                    .unwrap();
                }
                conn.execute(
                    "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                     VALUES (?1,'b',?2,'application/octet-stream',0)",
                    rusqlite::params![good_hash, good.len() as i64],
                )
                .unwrap();
            }
            let claim = s.claim_upload(&good_hash, "a").unwrap();
            let r = head_settle(&s, &good_hash, "a", good.len() as u64, "application/octet-stream", &part, true, claim)
                .unwrap_or_else(|e| panic!("a verified sender must not be refused: {:?} {}", e.0, e.1));
            assert_eq!(r.status(), StatusCode::OK, "the same answer as an absent hash");
            assert!(file_matches(&dest, &good_hash).unwrap(), "the verified bytes are stored, not the stale ones");
            let donor: String =
                s.db.write(crate::metrics::Class::Other)
                    .query_row("SELECT uploaded_by FROM blob WHERE hash = ?1", [&good_hash], |r| r.get(0))
                    .unwrap();
            assert_eq!(donor, "a");
            s.shutdown();
        }

        // 3. Orphan `blob_promotion` (neither `blob` nor `blob_upload` exists), with and without
        //    `dest` on disk, repaired across entry points (`startup`, `expiry`, `settle`) (Astra #3).
        for entry in ["startup", "expiry", "settle"] {
            for with_dest in [false, true] {
                let dir = TempDir(
                    std::env::temp_dir()
                        .join(format!("chorus-gb-orphan-{entry}-{with_dest}-{}", rand::random::<u64>())),
                );
                std::fs::create_dir_all(dir.0.clone()).unwrap();
                let mut cfg = crate::config::Config::default();
                cfg.server.data_dir = dir.0.clone();
                let dest = sharded(&cfg.blob_dir(), &good_hash);
                if with_dest {
                    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
                    std::fs::write(&dest, &stale_dest_bytes).unwrap();
                }
                let mut conn = crate::db::open(&cfg.db_path()).unwrap();
                crate::db::migrate(&mut conn).unwrap();
                for who in ["a", "b"] {
                    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who])
                        .unwrap();
                }
                conn.execute(
                    "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                     VALUES (?1,'b',?2,'application/octet-stream',0)",
                    rusqlite::params![good_hash, good.len() as i64],
                )
                .unwrap();

                match entry {
                    "startup" => {
                        let s = crate::app::Shared::new(conn, cfg.clone()).unwrap();
                        let promos: i64 =
                            s.db.write(crate::metrics::Class::Other)
                                .query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&good_hash], |r| {
                                    r.get(0)
                                })
                                .unwrap();
                        assert_eq!(promos, 0, "startup repaired orphan blob_promotion (with_dest={with_dest})");
                        assert!(!dest.exists(), "startup removed orphaned dest (with_dest={with_dest})");
                        s.shutdown();
                    }
                    "expiry" => {
                        expire_uploads(&conn, &cfg, crate::now_ms(), UPLOAD_TTL_MS, &open_set()).unwrap();
                        let promos: i64 = conn
                            .query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&good_hash], |r| {
                                r.get(0)
                            })
                            .unwrap();
                        assert_eq!(promos, 0, "expiry repaired orphan blob_promotion (with_dest={with_dest})");
                        assert!(!dest.exists(), "expiry removed orphaned dest (with_dest={with_dest})");
                    }
                    "settle" => {
                        // Even without startup/expiry running first, another account's valid settle
                        // repairs an orphan promotion and stores its own verified bytes.
                        let part_a = part_for(&dest, "a");
                        std::fs::create_dir_all(part_a.parent().unwrap()).unwrap();
                        std::fs::write(&part_a, &good).unwrap();
                        conn.execute(
                            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                             VALUES (?1,'a',?2,'application/octet-stream',?2,0)",
                            rusqlite::params![good_hash, good.len() as i64],
                        )
                        .unwrap();
                        let s = crate::app::Shared::new(conn, cfg.clone()).unwrap();
                        // Re-inject the orphan row right before settle to test settle's own repair path.
                        s.db.write(crate::metrics::Class::Other)
                            .execute(
                                "INSERT OR REPLACE INTO blob_promotion(hash,account_id,size,mime,at)
                                 VALUES (?1,'b',?2,'application/octet-stream',0)",
                                rusqlite::params![good_hash, good.len() as i64],
                            )
                            .unwrap();
                        let resp = settle_chunk(&s, &good_hash, good.len() as u64, true, "a")
                            .unwrap_or_else(|e| panic!("settle over orphan failed: {:?} {}", e.0, e.1));
                        assert_eq!(resp.status(), StatusCode::CREATED);
                        assert!(file_matches(&dest, &good_hash).unwrap(), "settle wrote verified bytes");
                        s.shutdown();
                    }
                    _ => unreachable!(),
                }
            }
        }

        // 4. Empty 0-byte part on HEAD must be unlinked (not orphaned) when HEAD drops the row (Astra #9).
        {
            let dir = TempDir(std::env::temp_dir().join(format!("chorus-gb-empty-part-{}", rand::random::<u64>())));
            std::fs::create_dir_all(dir.0.clone()).unwrap();
            let mut cfg = crate::config::Config::default();
            cfg.server.data_dir = dir.0.clone();
            let s = shared_for_a(&cfg);
            let h_empty = format!("{:064x}", 901u32);
            let part = part_for(&sharded(&cfg.blob_dir(), &h_empty), "a");
            std::fs::create_dir_all(part.parent().unwrap()).unwrap();
            std::fs::write(&part, b"").unwrap();
            s.db.write(crate::metrics::Class::Other)
                .execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                     VALUES (?1,'a',1024,'application/octet-stream',0,0)",
                    [&h_empty],
                )
                .unwrap();
            let HeadStep::Answer(r) = head_lookup(&s, &h_empty, &alice_headers()).unwrap() else {
                panic!("empty part should answer 404");
            };
            assert_eq!(r.status(), StatusCode::NOT_FOUND);
            assert!(!part.exists(), "0-byte part file must be removed when HEAD drops stale row");
            s.shutdown();
        }

        // 5. Dual legacy part names (`<hash>.a.part` AND `<hash>.part`) surviving until settlement
        //    or drop must BOTH be cleaned up (Astra #9).
        for (label, matches) in [("legacy_dual_verified", true), ("legacy_dual_mismatch", false)] {
            let dir = TempDir(std::env::temp_dir().join(format!("chorus-gb-{label}-{}", rand::random::<u64>())));
            std::fs::create_dir_all(dir.0.clone()).unwrap();
            let mut cfg = crate::config::Config::default();
            cfg.server.data_dir = dir.0.clone();
            let s = shared_for_a(&cfg);
            let dest = sharded(&cfg.blob_dir(), &good_hash);
            let primary = part_for(&dest, "a");
            let legacy_old = dest.with_extension("part");
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            std::fs::write(&primary, if matches { &good } else { &bad_bytes }).unwrap();
            std::fs::write(&legacy_old, &bad_bytes).unwrap();
            s.db.write(crate::metrics::Class::Other)
                .execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,legacy)
                     VALUES (?1,'a',?2,'application/octet-stream',?2,0,1)",
                    rusqlite::params![good_hash, good.len() as i64],
                )
                .unwrap();
            let res = settle_chunk(&s, &good_hash, good.len() as u64, matches, "a");
            if matches {
                assert_eq!(res.unwrap().status(), StatusCode::CREATED, "{label}");
                assert!(file_matches(&dest, &good_hash).unwrap());
            } else {
                assert_eq!(res.unwrap_err().0, StatusCode::BAD_REQUEST, "{label}");
            }
            assert!(!primary.exists(), "{label}: primary part must be gone");
            assert!(!legacy_old.exists(), "{label}: legacy <hash>.part must also be cleaned up");
            s.shutdown();
        }
    }

    /// Group (B) (Astra #3 & #9): an injected SQL error on the second deletion must roll back the
    /// first deletion atomically (never stranding `blob_promotion`), and a non-NotFound metadata
    /// error on HEAD must return 500 without deleting `blob_upload` or `blob_promotion`.
    #[test]
    fn group_b_atomic_rollback_and_metadata_error_preserve_rows() {
        let _sweep = sweep_lock();
        let h_stale = format!("{:064x}", 902u32);
        let h_meta = format!("{:064x}", 903u32);

        // 1. Injected failure on `DELETE FROM blob_promotion` during stale HEAD cleanup and expiry:
        //    must roll back `DELETE FROM blob_upload` so `blob_promotion` is never stranded.
        for mode in ["head_stale", "expiry_stale"] {
            let dir =
                TempDir(std::env::temp_dir().join(format!("chorus-gb-rollback-{mode}-{}", rand::random::<u64>())));
            std::fs::create_dir_all(dir.0.clone()).unwrap();
            let mut cfg = crate::config::Config::default();
            cfg.server.data_dir = dir.0.clone();
            let s = shared_for_a(&cfg);
            {
                let conn = s.db.write(crate::metrics::Class::Other);
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                     VALUES (?1,'a',1024,'application/octet-stream',1024,0)",
                    [&h_stale],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                     VALUES (?1,'a',1024,'application/octet-stream',0)",
                    [&h_stale],
                )
                .unwrap();
                conn.execute_batch(
                    "CREATE TRIGGER fail_promo_del BEFORE DELETE ON blob_promotion
                     BEGIN SELECT RAISE(ABORT, 'injected_second_delete_fail'); END;",
                )
                .unwrap();
            }
            if mode == "head_stale" {
                assert!(head_lookup(&s, &h_stale, &alice_headers()).is_err(), "injected error surfaces");
            } else {
                let conn = s.db.write(crate::metrics::Class::Other);
                assert!(
                    expire_uploads(&conn, &cfg, 10 * 86_400_000, UPLOAD_TTL_MS, &open_set()).is_err(),
                    "injected error surfaces"
                );
            }
            let (ups, promos): (i64, i64) = {
                let conn = s.db.write(crate::metrics::Class::Other);
                (
                    conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&h_stale], |r| r.get(0))
                        .unwrap(),
                    conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&h_stale], |r| r.get(0))
                        .unwrap(),
                )
            };
            assert_eq!(
                (ups, promos),
                (1, 1),
                "{mode}: rollback must preserve blob_upload alongside blob_promotion (never strand 0,1)"
            );
            s.shutdown();
        }

        // 2. Non-NotFound metadata error on HEAD (directory at part path) must return 500 without
        //    deleting `blob_upload` or `blob_promotion` (Astra #9).
        {
            let dir = TempDir(std::env::temp_dir().join(format!("chorus-gb-meta-err-{}", rand::random::<u64>())));
            std::fs::create_dir_all(dir.0.clone()).unwrap();
            let mut cfg = crate::config::Config::default();
            cfg.server.data_dir = dir.0.clone();
            let s = shared_for_a(&cfg);
            let part = part_for(&sharded(&cfg.blob_dir(), &h_meta), "a");
            std::fs::create_dir_all(&part).unwrap();
            std::fs::write(part.join("held"), b"x").unwrap();
            {
                let conn = s.db.write(crate::metrics::Class::Other);
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                     VALUES (?1,'a',1024,'application/octet-stream',512,0)",
                    [&h_meta],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                     VALUES (?1,'a',1024,'application/octet-stream',0)",
                    [&h_meta],
                )
                .unwrap();
            }
            let err = match head_lookup(&s, &h_meta, &alice_headers()) {
                Err(e) => e,
                Ok(_) => panic!("non-regular part / metadata error must not silently drop upload"),
            };
            assert_eq!(err.0, StatusCode::INTERNAL_SERVER_ERROR);
            let (ups, promos): (i64, i64) = {
                let conn = s.db.write(crate::metrics::Class::Other);
                (
                    conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&h_meta], |r| r.get(0))
                        .unwrap(),
                    conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&h_meta], |r| r.get(0))
                        .unwrap(),
                )
            };
            assert_eq!((ups, promos), (1, 1), "HEAD metadata error must keep row and promotion intact");
            s.shutdown();
        }
    }

    /// Group (D) (Astra #6): operator suspension or quota cut committed on a separate SQLite
    /// connection (CLI) must never slip between the authorization/quota check and the grant. Every
    /// entry point (`expiry`, `HEAD` recovery, `PUT` recovery, `PUT` settle new/proof, `HEAD`
    /// settle) reads suspension and quota inside the same IMMEDIATE transaction as the grant, and
    /// preserves prepared bytes so recovery finishes after resume.
    #[test]
    fn group_d_operator_changes_on_separate_connection_are_atomic_with_grant() {
        let _sweep = sweep_lock();
        let bytes = vec![0x77u8; 2048];
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let now = 10 * 86_400_000i64;
        let old = now - UPLOAD_TTL_MS - 1;

        #[derive(Clone, Copy)]
        enum Entry {
            ExpiryPostRename,
            HeadPostRename,
            PutPostRename,
            PutSettleNew,
            PutSettleProof,
            HeadSettleFullPart,
        }
        #[derive(Clone, Copy)]
        enum OpAction {
            Suspend,
            LowerQuota,
        }
        const MATRIX: &[(&str, Entry, OpAction)] = &[
            ("expiry_post_rename_suspend", Entry::ExpiryPostRename, OpAction::Suspend),
            ("head_post_rename_suspend", Entry::HeadPostRename, OpAction::Suspend),
            ("put_post_rename_suspend", Entry::PutPostRename, OpAction::Suspend),
            ("put_settle_new_suspend", Entry::PutSettleNew, OpAction::Suspend),
            ("put_settle_new_quota", Entry::PutSettleNew, OpAction::LowerQuota),
            ("put_settle_proof_suspend", Entry::PutSettleProof, OpAction::Suspend),
            ("put_settle_proof_quota", Entry::PutSettleProof, OpAction::LowerQuota),
            ("head_settle_full_part_suspend", Entry::HeadSettleFullPart, OpAction::Suspend),
            ("head_settle_full_part_quota", Entry::HeadSettleFullPart, OpAction::LowerQuota),
        ];

        for &(label, entry, action) in MATRIX {
            let dir = TempDir(std::env::temp_dir().join(format!("chorus-gd-{label}-{}", rand::random::<u64>())));
            std::fs::create_dir_all(dir.0.clone()).unwrap();
            let mut cfg = crate::config::Config::default();
            cfg.server.data_dir = dir.0.clone();
            let dest = sharded(&cfg.blob_dir(), &hash);
            let part = part_for(&dest, "a");
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();

            // Seed on-disk WAL database with account 'a' (+ 'b' for proof) and session "t".
            {
                let mut conn = crate::db::open(&cfg.db_path()).unwrap();
                crate::db::migrate(&mut conn).unwrap();
                for who in ["a", "b"] {
                    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who])
                        .unwrap();
                }
                conn.execute(
                    "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
                     VALUES ('a-device','a','a','a','cli','k',0)",
                    [],
                )
                .unwrap();
                let real_now = crate::now_ms();
                conn.execute(
                    "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,'a-device',?2,?3)",
                    rusqlite::params![crate::auth::hash("t"), real_now, real_now + 3_600_000],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                     VALUES (?1,'a',?2,'application/octet-stream',?2,?3)",
                    rusqlite::params![hash, bytes.len() as i64, old],
                )
                .unwrap();
                match entry {
                    Entry::ExpiryPostRename | Entry::HeadPostRename | Entry::PutPostRename => {
                        std::fs::write(&dest, &bytes).unwrap();
                        conn.execute(
                            "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                             VALUES (?1,'a',?2,'application/octet-stream',0)",
                            rusqlite::params![hash, bytes.len() as i64],
                        )
                        .unwrap();
                    }
                    Entry::PutSettleNew | Entry::HeadSettleFullPart => {
                        std::fs::write(&part, &bytes).unwrap();
                    }
                    Entry::PutSettleProof => {
                        std::fs::write(&dest, &bytes).unwrap();
                        std::fs::write(&part, &bytes).unwrap();
                        conn.execute(
                            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                             VALUES (?1,?2,'application/octet-stream',0,'b',?2,1)",
                            rusqlite::params![hash, bytes.len() as i64],
                        )
                        .unwrap();
                    }
                }
            }

            let conn1 = crate::db::open(&cfg.db_path()).unwrap();
            let s = crate::app::Shared::new(conn1, cfg.clone()).unwrap();

            // Separate CLI connection holds an uncommitted IMMEDIATE transaction that writes the
            // suspension or quota cut, signals the server thread to enter, waits briefly so any
            // non-IMMEDIATE read on the server side would observe the old snapshot, then commits.
            let (tx_ready, rx_ready) = std::sync::mpsc::channel();
            let db_path = cfg.db_path();
            let op_thread = std::thread::spawn(move || {
                let conn2 = crate::db::open(&db_path).unwrap();
                let tx =
                    rusqlite::Transaction::new_unchecked(&conn2, rusqlite::TransactionBehavior::Immediate).unwrap();
                match action {
                    OpAction::Suspend => {
                        tx.execute(
                            "INSERT INTO account_operator(account_id, suspended_at, suspend_reason)
                             VALUES ('a', ?1, 'cli-race')
                             ON CONFLICT(account_id) DO UPDATE SET suspended_at = ?1, suspend_reason = 'cli-race'",
                            rusqlite::params![now],
                        )
                        .unwrap();
                    }
                    OpAction::LowerQuota => {
                        tx.execute(
                            "INSERT INTO account_operator(account_id, quota_bytes, quota_set_at)
                             VALUES ('a', 1, ?1)
                             ON CONFLICT(account_id) DO UPDATE SET quota_bytes = 1, quota_set_at = ?1",
                            rusqlite::params![now],
                        )
                        .unwrap();
                    }
                }
                tx_ready.send(()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(120));
                tx.commit().unwrap();
            });

            rx_ready.recv().unwrap();
            match entry {
                Entry::ExpiryPostRename => {
                    let conn = s.db.write(crate::metrics::Class::Other);
                    expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
                }
                Entry::HeadPostRename => {
                    let res = head_lookup(&s, &hash, &alice_headers());
                    if let Ok(HeadStep::Answer(r)) = res {
                        assert_eq!(r.status(), StatusCode::NOT_FOUND, "{label}: suspended HEAD must answer 404");
                    } else {
                        panic!("{label}: unexpected HEAD outcome while suspended");
                    }
                }
                Entry::PutPostRename => {
                    let err =
                        match claim_chunk(&s, &hash, &alice_headers(), (0, bytes.len() as u64 - 1, bytes.len() as u64))
                        {
                            Err(e) => e,
                            Ok(_) => panic!("{label}: suspended PUT must not promote"),
                        };
                    assert_eq!(err.0, StatusCode::FORBIDDEN, "{label}");
                }
                Entry::PutSettleNew | Entry::PutSettleProof => {
                    let err = settle_chunk(&s, &hash, bytes.len() as u64, true, "a").unwrap_err();
                    match action {
                        OpAction::Suspend => assert_eq!(err.0, StatusCode::FORBIDDEN, "{label}"),
                        OpAction::LowerQuota => assert_eq!(err.0, StatusCode::INSUFFICIENT_STORAGE, "{label}"),
                    }
                }
                Entry::HeadSettleFullPart => {
                    let claim = s.claim_upload(&hash, "a").unwrap();
                    let res =
                        head_settle(&s, &hash, "a", bytes.len() as u64, "application/octet-stream", &part, true, claim);
                    match action {
                        OpAction::Suspend => assert_eq!(res.unwrap().status(), StatusCode::NOT_FOUND, "{label}"),
                        OpAction::LowerQuota => {
                            assert_eq!(res.unwrap_err().0, StatusCode::INSUFFICIENT_STORAGE, "{label}")
                        }
                    }
                }
            }
            op_thread.join().unwrap();

            // Verify NO grant landed for 'a'.
            {
                let conn = s.db.write(crate::metrics::Class::Other);
                match entry {
                    Entry::PutSettleProof => {
                        let holders: i64 = conn
                            .query_row(
                                "SELECT count(*) FROM blob_holder WHERE hash = ?1 AND account_id = 'a' AND is_complete = 1",
                                [&hash],
                                |r| r.get(0),
                            )
                            .unwrap();
                        assert_eq!(holders, 0, "{label}: operator policy won — no holder granted");
                    }
                    _ => {
                        let blobs: i64 =
                            conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
                        assert_eq!(blobs, 0, "{label}: operator policy won — no blob granted");
                    }
                }
            }

            // When suspended, verify prepared bytes remain recoverable after resume on the CLI connection.
            if matches!(action, OpAction::Suspend) {
                {
                    let conn2 = crate::db::open(&cfg.db_path()).unwrap();
                    crate::accounts::resume(&conn2, "a", now + 1).unwrap();
                }
                match entry {
                    Entry::ExpiryPostRename => {
                        let conn = s.db.write(crate::metrics::Class::Other);
                        expire_uploads(&conn, &cfg, now + 2, UPLOAD_TTL_MS, &open_set()).unwrap();
                        let blobs: i64 = conn
                            .query_row("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete = 1", [&hash], |r| {
                                r.get(0)
                            })
                            .unwrap();
                        assert_eq!(blobs, 1, "{label}: recovered after resume");
                    }
                    Entry::HeadPostRename | Entry::PutPostRename => {
                        let HeadStep::Answer(r) = head_lookup(&s, &hash, &alice_headers()).unwrap() else {
                            panic!("{label}: expected post-rename recovery on HEAD after resume");
                        };
                        assert_eq!(r.status(), StatusCode::OK, "{label}: recovered after resume");
                    }
                    Entry::PutSettleNew | Entry::PutSettleProof | Entry::HeadSettleFullPart => {
                        assert!(part.exists(), "{label}: verified part kept across suspension");
                        let resp = settle_chunk(&s, &hash, bytes.len() as u64, true, "a").unwrap();
                        assert_eq!(resp.status(), StatusCode::CREATED, "{label}: settles cleanly after resume");
                    }
                }
            }
            s.shutdown();
        }
    }

    /// Group (C) (Astra #4 & #5): account purge completeness and upload-purge coordination matrix.
    /// Covers every on-disk location (`partial part`, `dual legacy parts`, `post-rename dest`,
    /// `locked post-rename dest surviving reopen`, `final blob`), a paused in-flight write racing a
    /// separate-connection CLI purge, and a stale direct settle after purge — asserting zero private
    /// bytes, zero `blob`, and zero `blob_holder` rows survive or reappear.
    #[test]
    fn group_c_purge_completeness_and_inflight_coordination_matrix() {
        let _sweep = sweep_lock();

        // 1. Post-rename crash state (dest on disk, blob_promotion('x'), no blob row, no op):
        //    (a) removable dest -> bytes and rows gone immediately after purge + reopen;
        //    (b) locked/unremovable dest -> pending blob_cleanup survives reopen and sweeps once released.
        for locked in [false, true] {
            let dir =
                TempDir(std::env::temp_dir().join(format!("chorus-gc-postrename-{locked}-{}", rand::random::<u64>())));
            std::fs::create_dir_all(dir.0.clone()).unwrap();
            let mut cfg = crate::config::Config::default();
            cfg.server.data_dir = dir.0.clone();
            let private = vec![0x33u8; 2048];
            let hash = format!("{:x}", Sha256::digest(&private));
            let dest = sharded(&cfg.blob_dir(), &hash);
            if locked {
                std::fs::create_dir_all(&dest).unwrap();
                std::fs::write(dest.join("held"), b"x").unwrap();
            } else {
                std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
                std::fs::write(&dest, &private).unwrap();
            }
            {
                let mut conn = crate::db::open(&cfg.db_path()).unwrap();
                crate::db::migrate(&mut conn).unwrap();
                conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('x','person','x',0)", []).unwrap();
                conn.execute(
                    "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                     VALUES (?1,'x',?2,'application/octet-stream',?2,0,'renamed')",
                    rusqlite::params![hash, private.len() as i64],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                     VALUES (?1,'x',?2,'application/octet-stream',0)",
                    rusqlite::params![hash, private.len() as i64],
                )
                .unwrap();
                crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Account("x".to_string()), "test").unwrap();
            }
            // Reopen and verify state.
            let conn = crate::db::open(&cfg.db_path()).unwrap();
            let promos: i64 =
                conn.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
            let pending: i64 = conn
                .query_row("SELECT count(*) FROM blob_cleanup WHERE hash = ?1 AND name = ?1", [&hash], |r| r.get(0))
                .unwrap();
            assert_eq!(promos, 0, "locked={locked}: attribution deleted");
            if locked {
                assert_eq!(pending, 1, "locked post-rename dest must persist pending blob_cleanup across reopen");
                std::fs::remove_dir_all(&dest).unwrap();
                std::fs::write(&dest, &private).unwrap();
                expire_uploads(&conn, &cfg, crate::now_ms(), UPLOAD_TTL_MS, &open_set()).unwrap();
                assert!(!dest.exists(), "expiry sweep removed previously locked post-rename dest");
                let after: i64 =
                    conn.query_row("SELECT count(*) FROM blob_cleanup WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
                assert_eq!(after, 0, "cleanup record cleared after unlink");
            } else {
                assert!(!dest.exists(), "purge must delete attributed post-rename dest bytes (Astra #4)");
                assert_eq!(pending, 0, "cleanup record cleared after successful unlink");
            }
        }

        // 2. Paused in-flight upload racing a separate-connection CLI account purge (Astra #5):
        //    both for a new blob AND for a proof of another account's stored blob, plus an
        //    intermediate-only paused chunk. After both threads finish, no part, blob, or holder
        //    for 'x' may exist.
        for mode in ["new_blob_final", "proof_final", "intermediate_chunk"] {
            let dir = TempDir(std::env::temp_dir().join(format!("chorus-gc-race-{mode}-{}", rand::random::<u64>())));
            std::fs::create_dir_all(dir.0.clone()).unwrap();
            let mut cfg = crate::config::Config::default();
            cfg.server.data_dir = dir.0.clone();
            let payload = vec![0x44u8; 2048];
            let hash = format!("{:x}", Sha256::digest(&payload));
            let dest = sharded(&cfg.blob_dir(), &hash);
            let part_x = part_for(&dest, "x");
            {
                let mut conn = crate::db::open(&cfg.db_path()).unwrap();
                crate::db::migrate(&mut conn).unwrap();
                for who in ["x", "b"] {
                    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who])
                        .unwrap();
                }
                conn.execute(
                    "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
                     VALUES ('x-dev','x','x','x','cli','k',0)",
                    [],
                )
                .unwrap();
                let now = crate::now_ms();
                conn.execute(
                    "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,'x-dev',?2,?3)",
                    rusqlite::params![crate::auth::hash("xt"), now, now + 3_600_000],
                )
                .unwrap();
                if mode == "proof_final" {
                    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
                    std::fs::write(&dest, &payload).unwrap();
                    conn.execute(
                        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                         VALUES (?1,?2,'application/octet-stream',0,'b',?2,1)",
                        rusqlite::params![hash, payload.len() as i64],
                    )
                    .unwrap();
                }
            }
            let conn1 = crate::db::open(&cfg.db_path()).unwrap();
            let s = crate::app::Shared::new(conn1, cfg.clone()).unwrap();
            let mut headers = HeaderMap::new();
            headers.insert(header::AUTHORIZATION, "Bearer xt".parse().unwrap());

            let (end, complete) =
                if mode == "intermediate_chunk" { (511u64, false) } else { (payload.len() as u64 - 1, true) };
            let total = payload.len() as u64;
            let (_, step) = claim_chunk(&s, &hash, &headers, (0, end, total)).unwrap();
            let Chunk::Write { claim, part } = step else { panic!("{mode}: expected Write") };
            // Part file does NOT exist on disk yet — upload is paused right before creating it!
            assert!(!part.exists());

            let cfg_purge = cfg.clone();
            let (tx_purge_started, rx_purge_started) = std::sync::mpsc::channel();
            let purge_thread = std::thread::spawn(move || {
                let mut conn2 = crate::db::open(&cfg_purge.db_path()).unwrap();
                tx_purge_started.send(()).unwrap();
                crate::purge::run(&cfg_purge, &mut conn2, &crate::purge::Target::Account("x".to_string()), "test")
                    .unwrap();
            });
            rx_purge_started.recv().unwrap();
            // Give an uncoordinated purge time to run while the writer is paused before creating `part`.
            std::thread::sleep(std::time::Duration::from_millis(120));

            let chunk_bytes = &payload[..(end as usize + 1)];
            let matched = write_chunk(&part, 0, chunk_bytes, complete, &hash).unwrap();
            if complete {
                let _ = settle_chunk(&s, &hash, total, matched, "x");
            }
            drop(claim);
            purge_thread.join().unwrap();

            // Verify ZERO artifacts of 'x' survive or reappeared.
            let conn = s.db.write(crate::metrics::Class::Other);
            let ups: i64 =
                conn.query_row("SELECT count(*) FROM blob_upload WHERE account_id = 'x'", [], |r| r.get(0)).unwrap();
            let promos: i64 =
                conn.query_row("SELECT count(*) FROM blob_promotion WHERE account_id = 'x'", [], |r| r.get(0)).unwrap();
            let holders: i64 =
                conn.query_row("SELECT count(*) FROM blob_holder WHERE account_id = 'x'", [], |r| r.get(0)).unwrap();
            let blobs_x: i64 =
                conn.query_row("SELECT count(*) FROM blob WHERE uploaded_by = 'x'", [], |r| r.get(0)).unwrap();
            assert_eq!((ups, promos, holders, blobs_x), (0, 0, 0, 0), "{mode}: no DB rows for purged account 'x'");
            assert!(!part_x.exists(), "{mode}: no untracked part file may outlive purge (Astra #5)");
            if mode != "proof_final" {
                assert!(!dest.exists(), "{mode}: no private dest file may outlive purge (Astra #5)");
            } else {
                assert!(dest.exists(), "{mode}: Bob's stored blob must remain intact");
            }
            drop(conn);
            s.shutdown();
        }

        // 3. Direct settle_chunk after account and upload row were already purged (defense in depth):
        //    must refuse without inserting `blob` or `blob_holder` and must not leave `part` behind.
        {
            let dir = TempDir(std::env::temp_dir().join(format!("chorus-gc-direct-settle-{}", rand::random::<u64>())));
            std::fs::create_dir_all(dir.0.clone()).unwrap();
            let mut cfg = crate::config::Config::default();
            cfg.server.data_dir = dir.0.clone();
            let payload = vec![0x55u8; 1024];
            let hash = format!("{:x}", Sha256::digest(&payload));
            let dest = sharded(&cfg.blob_dir(), &hash);
            let part_x = part_for(&dest, "x");
            let mut conn = crate::db::open_memory().unwrap();
            crate::db::migrate(&mut conn).unwrap();
            let s = crate::app::Shared::new(conn, cfg.clone()).unwrap();
            std::fs::create_dir_all(part_x.parent().unwrap()).unwrap();
            std::fs::write(&part_x, &payload).unwrap();
            let err = settle_chunk(&s, &hash, payload.len() as u64, true, "x").unwrap_err();
            assert!(err.0.is_client_error(), "missing account/reservation must be refused, got {:?}", err.0);
            let blobs: i64 =
                s.db.write(crate::metrics::Class::Other)
                    .query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0))
                    .unwrap();
            assert_eq!(blobs, 0, "purged account must never store a blob on stale settle");
            assert!(!dest.exists(), "no dest created");
            assert!(!part_x.exists(), "stale part cleaned up");
            s.shutdown();
        }
    }

    /// Group (E) (Astra #7, #8, #10): single expiry queue parity under a >200-row backlog across
    /// absent vs private targets, deferred-completion preservation across suspension and TTL
    /// expiry (pre-rename complete part, proof complete part, post-rename dest), and finish after
    /// resume via either HEAD or expiry.
    #[test]
    fn group_e_single_expiry_queue_and_suspension_preservation_matrix() {
        let _sweep = sweep_lock();

        // 1. Backlog paging parity (Astra #7): 200 older filler uploads + 1 target (either absent
        //    or private stored blob) at position 201. Sweep 1 must leave the target alive on BOTH;
        //    sweep 2 must expire the target on BOTH, yielding identical HEAD + reserved quota at
        //    every step.
        let private_bytes = vec![0x66u8; 1024];
        let private_hash = format!("{:x}", Sha256::digest(&private_bytes));
        let absent_hash = format!("{:x}", Sha256::digest(b"group-e-absent-backlog-target"));
        let mut traces = Vec::new();
        for (label, target, store_for_b) in [("absent", &absent_hash, false), ("private", &private_hash, true)] {
            *EXPIRY_CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *CLEANUP_CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = None;
            let dir =
                TempDir(std::env::temp_dir().join(format!("chorus-ge-backlog-{label}-{}", rand::random::<u64>())));
            std::fs::create_dir_all(dir.0.clone()).unwrap();
            let mut cfg = crate::config::Config::default();
            cfg.server.data_dir = dir.0.clone();
            let s = shared_for_a(&cfg);
            let now = 20 * 86_400_000i64;
            let filler_ts = now - UPLOAD_TTL_MS - 10_000;
            let target_ts = now - UPLOAD_TTL_MS - 1_000;
            {
                let conn = s.db.write(crate::metrics::Class::Other);
                conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
                if store_for_b {
                    let dest = sharded(&cfg.blob_dir(), target);
                    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
                    std::fs::write(&dest, &private_bytes).unwrap();
                    conn.execute(
                        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                         VALUES (?1,?2,'application/octet-stream',0,'b',?2,1)",
                        rusqlite::params![target, private_bytes.len() as i64],
                    )
                    .unwrap();
                }
                for i in 0..200u32 {
                    let filler = format!("{:064x}", 10_000 + i);
                    conn.execute(
                        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                         VALUES (?1,'b',64,'application/octet-stream',32,?2)",
                        rusqlite::params![filler, filler_ts],
                    )
                    .unwrap();
                }
            }
            // Start target upload for 'a' through `claim_chunk` + `write_chunk`, then backdate `stored_at`.
            let headers = alice_headers();
            let (_, step) = claim_chunk(&s, target, &headers, (0, 255, 1024)).unwrap();
            let Chunk::Write { claim, part } = step else { panic!("{label}: expected Write") };
            assert!(!write_chunk(&part, 0, &[1u8; 256], false, target).unwrap());
            drop(claim);
            s.db.write(crate::metrics::Class::Other)
                .execute(
                    "UPDATE blob_upload SET stored_at = ?2 WHERE hash = ?1 AND account_id = 'a'",
                    rusqlite::params![target, target_ts],
                )
                .unwrap();

            let observe = |s: &AppState| -> (u16, Option<String>, u64) {
                let HeadStep::Answer(r) = head_lookup(s, target, &headers).unwrap() else {
                    panic!("{label}: expected Answer");
                };
                let status = r.status().as_u16();
                let off = r.headers().get("upload-offset").and_then(|v| v.to_str().ok()).map(str::to_string);
                let res = crate::accounts::reserved(&s.db.write(crate::metrics::Class::Other), "a", None).unwrap();
                (status, off, res)
            };

            let before = observe(&s);
            {
                let conn = s.db.write(crate::metrics::Class::Other);
                expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
            }
            let after_sweep1 = observe(&s);
            assert_eq!(after_sweep1, (206, Some("256".to_string()), 1024), "{label}: still alive after page 1");
            {
                let conn = s.db.write(crate::metrics::Class::Other);
                expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
            }
            let after_sweep2 = observe(&s);
            assert_eq!(after_sweep2, (404, None, 0), "{label}: expired on page 2");
            traces.push((before, after_sweep1, after_sweep2));
            s.shutdown();
        }
        assert_eq!(
            traces[0], traces[1],
            "backlog expiry order, HEAD, and quota must be identical for absent vs private"
        );

        // 2. Deferred completion preservation across suspension + expiry + resume (Astra #8):
        //    (a) pre-rename complete verified part -> resumed via expiry;
        //    (b) pre-rename complete verified part -> resumed via HEAD;
        //    (c) post-rename dest -> resumed via expiry.
        for (label, post_rename, finish_via_expiry) in [
            ("pre_rename_resume_expiry", false, true),
            ("pre_rename_resume_head", false, false),
            ("post_rename_resume_expiry", true, true),
        ] {
            *EXPIRY_CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *CLEANUP_CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = None;
            let dir = TempDir(std::env::temp_dir().join(format!("chorus-ge-susp-{label}-{}", rand::random::<u64>())));
            std::fs::create_dir_all(dir.0.clone()).unwrap();
            let mut cfg = crate::config::Config::default();
            cfg.server.data_dir = dir.0.clone();
            let s = shared_for_a(&cfg);
            let bytes = vec![0x88u8; 2048];
            let hash = format!("{:x}", Sha256::digest(&bytes));
            let dest = sharded(&cfg.blob_dir(), &hash);
            let part = part_for(&dest, "a");
            let now = 20 * 86_400_000i64;
            let old = now - UPLOAD_TTL_MS - 1;
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            {
                let conn = s.db.write(crate::metrics::Class::Other);
                if post_rename {
                    std::fs::write(&dest, &bytes).unwrap();
                    conn.execute(
                        "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
                         VALUES (?1,'a',?2,'application/octet-stream',0)",
                        rusqlite::params![hash, bytes.len() as i64],
                    )
                    .unwrap();
                    conn.execute(
                        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                         VALUES (?1,'a',?2,'application/octet-stream',?2,?3,'renamed')",
                        rusqlite::params![hash, bytes.len() as i64, old],
                    )
                    .unwrap();
                } else {
                    std::fs::write(&part, &bytes).unwrap();
                    conn.execute(
                        "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at,state)
                         VALUES (?1,'a',?2,'application/octet-stream',?2,?3,'receiving')",
                        rusqlite::params![hash, bytes.len() as i64, old],
                    )
                    .unwrap();
                }
                crate::accounts::suspend(&conn, "a", "ge-test", now).unwrap();
            }
            if !post_rename {
                // Suspended settle transitions to durable `verified` state and returns 403.
                assert_eq!(
                    settle_chunk(&s, &hash, bytes.len() as u64, true, "a").unwrap_err().0,
                    StatusCode::FORBIDDEN
                );
            }
            // Expiry past TTL while suspended must preserve everything.
            {
                let conn = s.db.write(crate::metrics::Class::Other);
                expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
                let ups: i64 =
                    conn.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
                let blobs: i64 =
                    conn.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&hash], |r| r.get(0)).unwrap();
                assert_eq!((ups, blobs), (1, 0), "{label}: deferred while suspended");
            }
            // Resume account and finish via either expiry or HEAD.
            crate::accounts::resume(&s.db.write(crate::metrics::Class::Other), "a", now + 1).unwrap();
            if finish_via_expiry {
                let conn = s.db.write(crate::metrics::Class::Other);
                expire_uploads(&conn, &cfg, now + 2, UPLOAD_TTL_MS, &open_set()).unwrap();
            } else {
                let HeadStep::Verify { account, size, mime, claim, part: vpart } =
                    head_lookup(&s, &hash, &alice_headers()).unwrap()
                else {
                    panic!("{label}: expected Verify on HEAD after resume");
                };
                assert!(file_matches(&vpart, &hash).unwrap());
                assert_eq!(
                    head_settle(&s, &hash, &account, size, &mime, &vpart, true, claim).unwrap().status(),
                    StatusCode::OK
                );
            }
            let conn = s.db.write(crate::metrics::Class::Other);
            let complete: i64 = conn
                .query_row("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete = 1", [&hash], |r| r.get(0))
                .unwrap();
            assert_eq!(complete, 1, "{label}: deferred completion finished after resume");
            assert!(file_matches(&dest, &hash).unwrap(), "{label}: verified digest stored");
            assert!(!part.exists(), "{label}: part cleaned up");
            drop(conn);
            s.shutdown();
        }
    }
}
