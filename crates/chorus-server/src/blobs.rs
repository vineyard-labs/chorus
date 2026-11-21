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
    received: u64,
    mime: String,
    uploader: String,
    complete: bool,
}

/// Where a blob's file lives under a blob directory (`ab/cd/abcd…`); `hash` is a [`valid_hash`].
pub(crate) fn sharded(root: &std::path::Path, hash: &str) -> PathBuf {
    root.join(&hash[..2]).join(&hash[2..4]).join(hash)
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
static HOLDER_EXPIRY_CURSOR: std::sync::Mutex<Option<(i64, String, String)>> = std::sync::Mutex::new(None);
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
    sweep_cleanup(conn, cfg, open, EXPIRY_MAX)?;
    let cutoff = now.saturating_sub(max_age_ms);
    let after = EXPIRY_CURSOR.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut st = conn.prepare_cached(
        "SELECT hash, account_id, size, mime, stored_at, received, legacy FROM blob_upload
         WHERE stored_at < ?1 AND (?2 = 0 OR (stored_at, hash, account_id) > (?3, ?4, ?5))
         ORDER BY stored_at, hash, account_id LIMIT ?6",
    )?;
    let page: Vec<(String, String, i64, String, i64, i64, i64)> = st
        .query_map(
            params![
                cutoff,
                after.is_some() as i64,
                after.as_ref().map(|a| a.0).unwrap_or(0),
                after.as_ref().map(|a| a.1.clone()).unwrap_or_default(),
                after.as_ref().map(|a| a.2.clone()).unwrap_or_default(),
                EXPIRY_MAX as i64
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
        )?
        .collect::<Result<_, _>>()?;
    // The cursor moves past every row fetched, open ones included. A page of uploads in flight (or
    // of stuck rows) must not reset it to the start, or the rows behind it are never reached (second
    // review of the D1 range, finding 2). A short page is the end of the pass.
    let next = if page.len() < EXPIRY_MAX {
        None
    } else {
        page.last().map(|(hash, account, _, _, at, _, _)| (*at, hash.clone(), account.clone()))
    };
    // a request already writing one of these is finishing or dropping it itself: sweeping its part
    // out from under the hash of a HEAD or a final PUT would earn a 500
    let stale: Vec<(String, String, i64, String, i64, i64, i64)> = page
        .into_iter()
        .filter(|(hash, account, _, _, _, _, _)| {
            let open = open.lock().unwrap_or_else(|e| e.into_inner());
            !open.contains(&(hash.clone(), account.clone()))
        })
        .collect();
    for (hash, account, size, mime, _, received, legacy) in &stale {
        let dest = sharded(&cfg.blob_dir(), hash);
        let part = part_for_upload(&dest, account, *legacy != 0);
        // A complete `dest` is this account's own renamed part only when every byte was claimed, the
        // part is gone, and no other account stored the hash. The last is what separates a crash
        // after this account's rename from a file someone else promoted while this upload sat
        // unfinished: promoting then would hand over a stranger's bytes that were never sent (review
        // of the D1 range, finding 1).
        let stored: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM blob WHERE hash = ?1)", [hash], |r| r.get(0))?;
        let ours = promotion_owner(conn, hash).map_err(|e| anyhow::anyhow!("blob expiry: {}", e.1))?.as_deref()
            == Some(account.as_str());
        if ours
            && !stored
            && !part.exists()
            && *received == *size
            && dest.metadata().is_ok_and(|m| m.len() == (*size).max(0) as u64)
        {
            // A suspended account writes nothing: defer promotion until resume, keeping the row,
            // its record and the file, just as `claim_chunk` and `head_lookup` do (R4 Hyd-4).
            if crate::accounts::suspended(conn, account)? {
                continue;
            }
            // the bytes are the stored file: a crash after the rename, not an abandoned upload. A
            // lowered quota still applies to the finish, as it does to the last PUT and to HEAD
            // (review round 2, Sol-5): refused, the row, its record and the file stay for a later
            // pass.
            recover_promotion(conn, cfg, hash, account, *size as u64, mime, now)
                .map_err(|e| anyhow::anyhow!("blob expiry: {}", e.1))?;
            continue;
        }
        let key = format!("{hash}:{account}");
        // Remove `part` (which is `<hash>.part` if `part_for_upload` could not rename a legacy
        // file): an un-unlinkable part keeps its `blob_upload` row and reservation (R4 Hyd-3).
        match std::fs::remove_file(&part) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                // The bytes are still on the disk, so the reservation stays too: dropping the row
                // here would forget that file for ever, because expiry only walks rows (Sol's
                // finding 7 on D-167). The next sweep tries again.
                note_unremoved(&key, &e);
                continue;
            }
        }
        unremoved_gone(&key);
        if *legacy != 0 {
            // if `<hash>.<account>.part` already existed alongside a pre-0030 `<hash>.part`,
            // `part_for_upload` returned the per-account name and left `old` behind
            let old = dest.with_extension("part");
            if old != part {
                discard_part(conn, hash, account, &old).map_err(|e| anyhow::anyhow!("blob expiry: {}", e.1))?;
            }
        }
        conn.execute("DELETE FROM blob_upload WHERE hash = ?1 AND account_id = ?2", params![hash, account])?;
        if ours {
            // this account's record, but nothing of its rename is left (or it lost the race)
            conn.execute("DELETE FROM blob_promotion WHERE hash = ?1 AND account_id = ?2", params![hash, account])?;
        }
    }
    *EXPIRY_CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = next;
    let expired_holders = sweep_expired_holders(conn, cutoff, open, EXPIRY_MAX)?;
    Ok(stale.len() + expired_holders)
}

/// Drop abandoned unfinished proofs in `blob_holder` (R4 Hyd-1): without this, interrupted proofs
/// would hold quota reservations and `MAX_OPEN_UPLOADS` slots for ever.
fn sweep_expired_holders(
    conn: &rusqlite::Connection,
    cutoff: i64,
    open: &std::sync::Mutex<std::collections::HashSet<(String, String)>>,
    max: usize,
) -> anyhow::Result<usize> {
    let after = HOLDER_EXPIRY_CURSOR.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut st = conn.prepare_cached(
        "SELECT hash, account_id, stored_at FROM blob_holder
         WHERE NOT is_complete AND stored_at < ?1
           AND (?2 = 0 OR (stored_at, hash, account_id) > (?3, ?4, ?5))
         ORDER BY stored_at, hash, account_id LIMIT ?6",
    )?;
    let page: Vec<(String, String, i64)> = st
        .query_map(
            params![
                cutoff,
                after.is_some() as i64,
                after.as_ref().map(|a| a.0).unwrap_or(0),
                after.as_ref().map(|a| a.1.clone()).unwrap_or_default(),
                after.as_ref().map(|a| a.2.clone()).unwrap_or_default(),
                max as i64,
            ],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?
        .collect::<Result<_, _>>()?;
    let next = if page.len() < max {
        None
    } else {
        page.last().map(|(hash, account, at)| (*at, hash.clone(), account.clone()))
    };
    let mut dropped = 0usize;
    for (hash, account, _) in page {
        if open.lock().unwrap_or_else(|e| e.into_inner()).contains(&(hash.clone(), account.clone())) {
            continue;
        }
        dropped += conn.execute(
            "DELETE FROM blob_holder WHERE hash = ?1 AND account_id = ?2 AND NOT is_complete",
            params![hash, account],
        )?;
    }
    *HOLDER_EXPIRY_CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = next;
    Ok(dropped)
}

/// Where an account's unfinished upload of `hash` lives: `<hash>.<account>.part` beside the file.
/// Per account, because two accounts may be sending the same bytes at once (D1 review, finding 3).
pub(crate) fn part_for(dest: &std::path::Path, account: &str) -> PathBuf {
    dest.with_extension(format!("{account}.part"))
}

/// This row's part path: the per-account name, or the pre-0030 `<hash>.part` when the row is legacy
/// and that file is the one on disk. Adoption renames it on first touch; a rename that fails leaves
/// the old name usable, so the bytes are never lost (review round 2, Sol-2).
fn part_for_upload(dest: &std::path::Path, account: &str, legacy: bool) -> PathBuf {
    let part = part_for(dest, account);
    if !legacy || part.exists() {
        return part;
    }
    let old = dest.with_extension("part");
    if !old.exists() {
        return part;
    }
    match std::fs::rename(&old, &part) {
        Ok(()) => part,
        Err(_) => old,
    }
}

/// Drop this account's unfinished upload: its part, then its row. A part that will not unlink keeps
/// its row - and so its reservation and the expiry sweep's next try - because the row is what
/// tracks those bytes (review round 2, Sol-7). Any `blob_promotion` record for `(hash, account)` is
/// cleared either way: `drop_upload` is only called before a rename (mismatch or quota refusal), so
/// keeping a stale record (e.g. from migration 0032 on a corrupt legacy part) would permanently
/// block every other account with 409 (R4 Hyd-2).
fn drop_upload(
    conn: &rusqlite::Connection,
    hash: &str,
    account: &str,
    part: &std::path::Path,
) -> Result<(), BlobError> {
    conn.execute("DELETE FROM blob_promotion WHERE hash = ?1 AND account_id = ?2", params![hash, account])
        .map_err(internal)?;
    match fs::remove_file(part) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            note_unremoved(&format!("{hash}:{account}"), &e);
            return Ok(());
        }
    }
    conn.execute("DELETE FROM blob_upload WHERE hash = ?1 AND account_id = ?2", params![hash, account])
        .map_err(internal)?;
    Ok(())
}

/// Remove a part file whose row is going away anyway (it became redundant, or its account is being
/// purged). One that will not unlink is recorded in `blob_cleanup`, which the expiry sweep retries:
/// without the record nothing would ever walk to that file again (review round 2, Sol-7, GLM-4).
fn discard_part(
    conn: &rusqlite::Connection,
    hash: &str,
    account: &str,
    part: &std::path::Path,
) -> Result<(), BlobError> {
    match fs::remove_file(part) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => {
            tracing::warn!(blob = %hash, error = %e, "a part file cannot be removed yet; recorded for the sweep");
            remember_cleanup(conn, hash, account, part).map_err(internal)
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

/// Retry the recorded part files (at most `max`), part of the expiry sweep. A record whose file is
/// tracked again by a live upload of the same account is that upload's, not the sweep's: it is
/// dropped (or, for a legacy row that may still use the old name, left for the row's own expiry).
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
        // only ever a part beside a valid hash: never a path a record could steer elsewhere
        if !valid_hash(&hash) || (name != format!("{hash}.{account}.part") && name != format!("{hash}.part")) {
            forget()?;
            continue;
        }
        if open.lock().unwrap_or_else(|e| e.into_inner()).contains(&(hash.clone(), account.clone())) {
            continue;
        }
        let dest = sharded(&cfg.blob_dir(), &hash);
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
}

fn upload_row(conn: &rusqlite::Connection, hash: &str, account: &str) -> Result<Option<UploadRow>, BlobError> {
    conn.query_row(
        "SELECT size, received, mime, legacy FROM blob_upload WHERE hash = ?1 AND account_id = ?2",
        params![hash, account],
        |r| {
            Ok(UploadRow {
                size: r.get::<_, i64>(0)? as u64,
                received: r.get::<_, i64>(1)? as u64,
                mime: r.get(2)?,
                legacy: r.get::<_, i64>(3)? != 0,
            })
        },
    )
    .optional()
    .map_err(internal)
}

/// The account whose verified rename of `hash` is in flight, or was interrupted. Only that account
/// may finish the promotion (review round 2, Sol-1 / GLM-1).
fn promotion_owner(conn: &rusqlite::Connection, hash: &str) -> Result<Option<String>, BlobError> {
    conn.query_row("SELECT account_id FROM blob_promotion WHERE hash = ?1", [hash], |r| r.get(0))
        .optional()
        .map_err(internal)
}

/// Claim the right to rename this account's verified part into the shared path, before the rename. A
/// crash between the rename and the `blob` row leaves this record, so the file can only ever be
/// finished by the account that verified it. `false` when another account's promotion owns the hash.
fn begin_promotion(
    conn: &rusqlite::Connection,
    hash: &str,
    account: &str,
    size: u64,
    mime: &str,
    now: i64,
) -> Result<bool, BlobError> {
    // a record whose blob row exists is stale (the crash window closed): it must not block anyone
    conn.execute("DELETE FROM blob_promotion WHERE hash = ?1 AND EXISTS(SELECT 1 FROM blob WHERE hash = ?1)", [hash])
        .map_err(internal)?;
    conn.execute(
        "INSERT INTO blob_promotion(hash, account_id, size, mime, at) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(hash) DO NOTHING",
        params![hash, account, size as i64, mime, now],
    )
    .map_err(internal)?;
    Ok(promotion_owner(conn, hash)?.as_deref() == Some(account))
}

/// Turn this account's verified, completed upload into the shared blob (D-119): the first account to
/// finish stores the file; a later one sending the same bytes becomes a `blob_holder` of it, not a
/// second copy. Also the crash path, when the part was renamed but SQLite was not updated. The
/// upload row is removed either way.
fn promote(
    conn: &rusqlite::Connection,
    hash: &str,
    account: &str,
    size: u64,
    mime: &str,
    now: i64,
) -> Result<(), BlobError> {
    let exists: bool =
        conn.query_row("SELECT EXISTS(SELECT 1 FROM blob WHERE hash = ?1)", [hash], |r| r.get(0)).map_err(internal)?;
    if exists {
        conn.execute(
            "INSERT INTO blob_holder(hash, account_id, size, received, matches, is_complete, stored_at)
             VALUES (?1, ?2, ?3, ?3, 1, 1, ?4)
             ON CONFLICT(hash, account_id) DO UPDATE SET size = ?3, received = ?3, matches = 1, is_complete = 1, stored_at = ?4",
            params![hash, account, size as i64, now],
        )
        .map_err(internal)?;
    } else {
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,?2,?3,?4,?5,?2,1)",
            params![hash, size as i64, mime, now, account],
        )
        .map_err(internal)?;
    }
    conn.execute("DELETE FROM blob_upload WHERE hash = ?1 AND account_id = ?2", params![hash, account])
        .map_err(internal)?;
    conn.execute("DELETE FROM blob_promotion WHERE hash = ?1", [hash]).map_err(internal)?;
    Ok(())
}

/// Finish a verified rename that a crash interrupted before its `blob` row (the caller has checked
/// that the record is this account's and the file is in place). It stores a file just as the last PUT
/// does, so the same final quota check applies (review round 2, Sol-5). The check and the promotion
/// are one IMMEDIATE transaction: the operator CLI writes quotas through its own SQLite connection,
/// and its change lands wholly before or wholly after this decision. `false` when over the limit;
/// nothing is changed then, and the row, its record and the file stay for a later attempt.
fn recover_promotion(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    hash: &str,
    account: &str,
    size: u64,
    mime: &str,
    now: i64,
) -> Result<bool, BlobError> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate).map_err(internal)?;
    if !crate::accounts::fits_uploading(&tx, cfg, account, size, Some(hash)).map_err(internal)? {
        return Ok(false);
    }
    promote(&tx, hash, account, size, mime, now)?;
    tx.commit().map_err(internal)?;
    Ok(true)
}

fn row(conn: &rusqlite::Connection, hash: &str) -> Result<Option<Row>, BlobError> {
    conn.query_row("SELECT size, received, mime, uploaded_by, is_complete FROM blob WHERE hash = ?1", [hash], |r| {
        Ok(Row {
            size: r.get::<_, i64>(0)? as u64,
            received: r.get::<_, i64>(1)? as u64,
            mime: r.get(2)?,
            uploader: r.get(3)?,
            complete: r.get::<_, i64>(4)? != 0,
        })
    })
    .optional()
    .map_err(internal)
}

fn recover_complete(
    conn: &rusqlite::Connection,
    hash: &str,
    dest: &std::path::Path,
    r: &mut Row,
) -> Result<(), BlobError> {
    if !r.complete && dest.metadata().is_ok_and(|m| m.len() == r.size) {
        // A crash may happen after the verified part is renamed but before SQLite is updated.
        conn.execute("UPDATE blob SET is_complete = 1, received = size WHERE hash = ?1", [hash]).map_err(internal)?;
        r.complete = true;
        r.received = r.size;
    }
    Ok(())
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

/// Whether the stored file holds exactly `bytes` at `start`. Reads at most one chunk (4 MiB) on a
/// blocking thread with no writer and no lane permit: a proof is a file read, not database work
/// (D1 review, finding 5).
fn compare_range(dest: &std::path::Path, start: u64, bytes: &[u8]) -> bool {
    let Ok(mut f) = fs::File::open(dest) else { return false };
    if f.seek(SeekFrom::Start(start)).is_err() {
        return false;
    }
    let mut stored = vec![0u8; bytes.len()];
    f.read_exact(&mut stored).is_ok() && stored == bytes
}

/// Phase 4 of a proof: record the holder row, or drop it when the completed file did not match.
fn settle_prove(
    s: &AppState,
    hash: &str,
    account: &str,
    (_, end, total): (u64, u64, u64),
    matches: bool,
    claim: UploadClaim,
) -> Result<Response, BlobError> {
    let _claim = claim;
    let conn = s.db.write(crate::metrics::current_class());
    // a suspension while the bytes were compared must not grant the holder: the claim's check was
    // before the read (review round 2, Sol-6). The holder row is left as it was.
    if crate::accounts::suspended(&conn, account).map_err(internal)? {
        return Err(suspended());
    }
    let done = end + 1 == total;
    if done && !matches {
        conn.execute(
            "DELETE FROM blob_holder WHERE hash = ?1 AND account_id = ?2 AND NOT is_complete",
            params![hash, account],
        )
        .map_err(internal)?;
        return Err(bad("hash_mismatch"));
    }
    if done {
        // a repeat of the last chunk changes nothing once the proof is complete
        let complete: Option<bool> = conn
            .query_row(
                "SELECT is_complete FROM blob_holder WHERE hash = ?1 AND account_id = ?2",
                params![hash, account],
                |r| r.get(0),
            )
            .optional()
            .map_err(internal)?;
        if complete == Some(true) {
            return Ok(StatusCode::CREATED.into_response());
        }
        // the same final quota check as an upload (D-167): two proofs may have started under the
        // limit, and a quota may have been lowered while this one ran (review of the D1 range,
        // finding 3). `Some(hash)` excludes this proof's own unfinished reservation.
        if !crate::accounts::fits_uploading(&conn, &s.cfg, account, total, Some(hash)).map_err(internal)? {
            conn.execute(
                "DELETE FROM blob_holder WHERE hash = ?1 AND account_id = ?2 AND NOT is_complete",
                params![hash, account],
            )
            .map_err(internal)?;
            return Err(quota());
        }
    }
    let now = now_ms();
    // `WHERE NOT is_complete`: a slower request cannot reopen a proof that has already finished
    conn.execute(
        "INSERT INTO blob_holder(hash, account_id, size, received, matches, is_complete, stored_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(hash, account_id) DO UPDATE SET size = ?3, received = ?4, matches = ?5, is_complete = ?6, stored_at = ?7
         WHERE NOT blob_holder.is_complete",
        params![hash, account, total as i64, (end + 1) as i64, matches, done, now],
    )
    .map_err(internal)?;
    if done {
        return Ok(StatusCode::CREATED.into_response());
    }
    Ok((StatusCode::ACCEPTED, [("upload-offset", (end + 1).to_string())]).into_response())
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
    // 1. writer: who asks, what the database knows, and - if every byte of this account's upload is
    // already on disk - the claim on it, so the verification below is not racing another request
    let first = {
        let (hash, h) = (hash.clone(), h.clone());
        s.db_task(crate::metrics::current_class(), WorkLane::Write, move |state| head_lookup(&state, &hash, &h))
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

/// Phase 1 of a HEAD, on the writer.
fn head_lookup(s: &AppState, hash: &str, h: &HeaderMap) -> Result<HeadStep, BlobError> {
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
        let Some(claim) = s.claim_upload(hash, &me.account_id) else {
            let offset = if u.received >= u.size { 0 } else { u.received };
            return Ok(HeadStep::Answer(
                (StatusCode::PARTIAL_CONTENT, [("upload-offset", offset.to_string())]).into_response(),
            ));
        };
        let part = part_for_upload(&dest, &me.account_id, u.legacy);
        // Crash between `fs::rename` and `promote`: recover the verified file for its recorded
        // owner instead of rewinding `blob_upload` and orphaning `blob_promotion` (R4 Hyd-2).
        if u.received == u.size
            && !part.exists()
            && dest.metadata().is_ok_and(|m| m.len() == u.size)
            && row(&conn, hash)?.is_none()
            && promotion_owner(&conn, hash)?.as_deref() == Some(me.account_id.as_str())
        {
            if !recover_promotion(&conn, &s.cfg, hash, &me.account_id, u.size, &u.mime, now_ms())? {
                return Err(quota());
            }
            return Ok(HeadStep::Answer(
                (StatusCode::OK, [(header::CONTENT_LENGTH, u.size.to_string())]).into_response(),
            ));
        }
        // the bytes on disk are the truth: a crash between claiming a chunk and writing it leaves
        // the row ahead of the file, and a HEAD that repeated the row's number would skip the tail
        let on_disk = part.metadata().map(|m| m.len()).unwrap_or(0).min(u.size);
        if on_disk != u.received {
            conn.execute(
                "UPDATE blob_upload SET received = ?3 WHERE hash = ?1 AND account_id = ?2",
                params![hash, me.account_id, on_disk as i64],
            )
            .map_err(internal)?;
        }
        if on_disk == u.size {
            // every byte is on disk but nothing was promoted (a crash after the final write, before
            // the rename or the settle): hash it off the writer and finish it, still under the claim
            return Ok(HeadStep::Verify {
                account: me.account_id.clone(),
                size: u.size,
                mime: u.mime.clone(),
                claim,
                part,
            });
        }
        if part.is_file() && on_disk > 0 {
            return Ok(HeadStep::Answer(
                (StatusCode::PARTIAL_CONTENT, [("upload-offset", on_disk.to_string())]).into_response(),
            ));
        }
        // nothing on disk to resume: the row is stale (its part was never written, or somebody
        // removed it). Drop it - it holds quota and one of the account's open-upload slots - along
        // with any unrecovered promotion record of ours (R4 Hyd-2), and answer with the stored
        // file when this account may read it, else let the client start over.
        conn.execute("DELETE FROM blob_upload WHERE hash = ?1 AND account_id = ?2", params![hash, me.account_id])
            .map_err(internal)?;
        conn.execute("DELETE FROM blob_promotion WHERE hash = ?1 AND account_id = ?2", params![hash, me.account_id])
            .map_err(internal)?;
        if let Some(r) = row(&conn, hash)?
            && can_read(&conn, &me.account_id, hash, &r.uploader)?
            && dest.is_file()
        {
            return Ok(HeadStep::Answer(
                (StatusCode::OK, [(header::CONTENT_LENGTH, r.size.to_string())]).into_response(),
            ));
        }
        return Ok(HeadStep::Answer(StatusCode::NOT_FOUND.into_response()));
    }
    if let Some(r) = row(&conn, hash)? {
        if !can_read(&conn, &me.account_id, hash, &r.uploader)? {
            if crate::accounts::suspended(&conn, &me.account_id).map_err(internal)? {
                // resuming a proof is a write too; the PUT that follows carries the reason
                return Ok(HeadStep::Answer(StatusCode::NOT_FOUND.into_response()));
            }
            // part way through sending the bytes of someone else's file (`prove`): resume like any
            // upload, clamped against the caller's declared `size` (never `r.size`, D-119 / R4 Hyd-1)
            let held: Option<(i64, i64)> = conn
                .query_row(
                    "SELECT received, size FROM blob_holder WHERE hash = ?1 AND account_id = ?2 AND NOT is_complete",
                    params![hash, me.account_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(internal)?;
            let Some((received, declared_size)) = held else {
                return Ok(HeadStep::Answer(StatusCode::NOT_FOUND.into_response()));
            };
            let offset = if declared_size > 0 && received > 0 && (received as u64) < (declared_size as u64) {
                received as u64
            } else {
                0
            };
            let Some(_claim) = s.claim_upload(hash, &me.account_id) else {
                return Ok(HeadStep::Answer(
                    (StatusCode::PARTIAL_CONTENT, [("upload-offset", offset.to_string())]).into_response(),
                ));
            };
            if received <= 0 {
                // nothing settled yet (e.g. a cancelled first chunk): drop the stale row just as
                // `blob_upload` drops a row with 0 bytes on disk
                conn.execute(
                    "DELETE FROM blob_holder WHERE hash = ?1 AND account_id = ?2 AND NOT is_complete",
                    params![hash, me.account_id],
                )
                .map_err(internal)?;
                return Ok(HeadStep::Answer(StatusCode::NOT_FOUND.into_response()));
            }
            return Ok(HeadStep::Answer(
                (StatusCode::PARTIAL_CONTENT, [("upload-offset", offset.to_string())]).into_response(),
            ));
        }
        if dest.is_file() {
            return Ok(HeadStep::Answer(
                (StatusCode::OK, [(header::CONTENT_LENGTH, r.size.to_string())]).into_response(),
            ));
        }
        return Ok(HeadStep::Answer(StatusCode::NOT_FOUND.into_response()));
    }
    Ok(HeadStep::Answer(StatusCode::NOT_FOUND.into_response()))
}

/// Phase 3 of a HEAD, on the writer with the claim held: rename the verified part into place (or
/// drop it, when another account stored the same bytes meanwhile) and record it; a part that does
/// not hash to its name is dropped, so the next attempt starts clean.
#[allow(clippy::too_many_arguments)] // the phase's whole state, carried from phases 1 and 2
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
    let dest = path(s, hash)?;
    let conn = s.db.write(crate::metrics::current_class());
    // suspended while the part was hashed: answer as phase 1 does for a suspended account, and keep
    // the part and its row so a HEAD after a resume finishes them (review round 2, Sol-6)
    if crate::accounts::suspended(&conn, account).map_err(internal)? {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    if !matches {
        drop_upload(&conn, hash, account, part)?;
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    // the same final check as the last PUT (D-167): a quota lowered while this upload ran, or
    // another upload that finished first, must not be exceeded by a HEAD (review of the D1 range,
    // finding 2)
    if !crate::accounts::fits_uploading(&conn, &s.cfg, account, size, Some(hash)).map_err(internal)? {
        drop_upload(&conn, hash, account, part)?;
        return Err(quota());
    }
    let stored: bool =
        conn.query_row("SELECT EXISTS(SELECT 1 FROM blob WHERE hash = ?1)", [hash], |r| r.get(0)).map_err(internal)?;
    if stored {
        // another account stored the same bytes: this upload is a proof of them
        discard_part(&conn, hash, account, part)?;
    } else if dest.exists() {
        // destination without a blob row: the crash window after a verified rename. Only the account
        // that recorded it may finish it (review round 2, Sol-1 / GLM-1).
        if promotion_owner(&conn, hash)?.as_deref() != Some(account) {
            return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
        }
        discard_part(&conn, hash, account, part)?;
    } else {
        if !begin_promotion(&conn, hash, account, size, mime, now_ms())? {
            return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
        }
        if let Err(e) = fs::rename(part, &dest) {
            conn.execute("DELETE FROM blob_promotion WHERE hash = ?1 AND account_id = ?2", params![hash, account])
                .map_err(internal)?;
            if e.kind() == std::io::ErrorKind::NotFound {
                // a cancelled request or the sweep took it: the next request starts again
                conn.execute("DELETE FROM blob_upload WHERE hash = ?1 AND account_id = ?2", params![hash, account])
                    .map_err(internal)?;
                return Ok(StatusCode::NOT_FOUND.into_response());
            }
            // the verified part is still there: its row keeps tracking it, and the next HEAD tries the
            // rename again (review round 2, Sol-7)
            return Err(internal(e));
        }
    }
    promote(&conn, hash, account, size, mime, now_ms())?;
    Ok((StatusCode::OK, [(header::CONTENT_LENGTH, size.to_string())]).into_response())
}

/// One request per (blob hash, account) from its first writer phase to its last (D-167 finding 3):
/// two requests for one upload write the same part file, and the second can land bytes after the
/// first hashed them, so the first would rename a file the hash no longer matches - served for ever
/// under that hash. Per account since D1's second review (finding 3): another account's upload of
/// the same bytes is its own. Released when the request ends, by any path.
struct UploadClaim {
    state: AppState,
    key: (String, String),
}

impl Drop for UploadClaim {
    fn drop(&mut self) {
        if let Ok(mut open) = self.state.open_uploads.lock() {
            open.remove(&self.key);
        }
    }
}

impl Shared {
    /// Claim this account's upload of `hash`, or `None` when another request already has it (it gets
    /// the existing retryable conflict and re-reads the offset).
    fn claim_upload(self: &Arc<Self>, hash: &str, account: &str) -> Option<UploadClaim> {
        let key = (hash.to_string(), account.to_string());
        let mut open = self.open_uploads.lock().unwrap_or_else(|e| e.into_inner());
        open.insert(key.clone()).then(|| UploadClaim { state: Arc::clone(self), key })
    }
}

/// What the first (writer) phase decided.
enum Chunk {
    /// Answer now: the file is complete, the caller already holds it, or a proof finished.
    Answer(Response),
    /// Write this chunk (and hash the file if it completes it), then settle it. The claim travels
    /// with it, so a cancelled request does not release it while its blocking write still runs; the
    /// part path is the row's (a legacy upload's old name is adopted once, in phase 1).
    Write { claim: UploadClaim, part: PathBuf },
    /// A proof of an already stored file: the offset and how much matched so far come from the
    /// holder row (phase 1); this chunk's bytes are compared with the stored file on a blocking
    /// thread (phases 2-3), then recorded (phase 4) - no writer is held across the read (finding 5).
    /// The claim travels with it, so two proofs of one hash cannot settle over each other (review of
    /// the D1 range, finding 3).
    Prove { start: u64, end: u64, total: u64, matches: bool, claim: UploadClaim },
}

/// Total open uploads for `account` across both `blob_upload` and unfinished `blob_holder` proofs.
/// Counting both in one pool stops the open-upload cap from revealing whether a hash is privately
/// held by another account (D-119, R4 Hyd-1).
fn open_upload_count(conn: &rusqlite::Connection, account: &str) -> Result<i64, BlobError> {
    conn.query_row(
        "SELECT (SELECT count(*) FROM blob_upload WHERE account_id = ?1)
              + (SELECT count(*) FROM blob_holder WHERE account_id = ?1 AND NOT is_complete)",
        [account],
        |r| r.get(0),
    )
    .map_err(internal)
}

/// Phase 1, on the writer: who may write, what is on disk, and the claim on this range. Holds no
/// file work - the bytes are written afterwards with no guard and no lane permit (finding 2).
fn claim_chunk(
    s: &AppState,
    hash: &str,
    h: &HeaderMap,
    (start, end, total): (u64, u64, u64),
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
    // ran must not turn her continuation into a proof of bytes she has not sent yet (finding 3)
    let current = upload_row(&conn, hash, &me.account_id)?;
    if current.is_none()
        && let Some(r) = row(&conn, hash)?
    {
        // content-addressed: a finished blob is the same bytes whoever sends them again (a device
        // re-uploading its files after a restore, SYNC.md 7.3), so that's a success. Another account
        // proves it has the bytes.
        if r.uploader == me.account_id || holds(&conn, hash, &me.account_id)? {
            return Ok((me.account_id, Chunk::Answer(StatusCode::OK.into_response())));
        }
        // one request per (hash, account) from here to the settle: checked first, matching the
        // `blob_upload` path so concurrent-request conflicts behave identically too
        let Some(claim) = s.claim_upload(hash, &me.account_id) else {
            return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
        };
        // A proof of someone else's file must mirror `blob_upload` in every observable check —
        // declared-total consistency, offset order, quota reservation, open-upload cap and expiry —
        // so an unreadable stored blob cannot be distinguished from an absent hash (D-119, R4 Hyd-1).
        let held: Option<(u64, bool, u64)> = conn
            .query_row(
                "SELECT received, matches, size FROM blob_holder WHERE hash = ?1 AND account_id = ?2 AND NOT is_complete",
                params![hash, me.account_id],
                |r| Ok((r.get::<_, i64>(0)?.max(0) as u64, r.get(1)?, r.get::<_, i64>(2)?.max(0) as u64)),
            )
            .optional()
            .map_err(internal)?;
        let now = now_ms();
        let prev_matches = if let Some((received, matches, declared_size)) = held {
            // Existing unfinished proof: a changed total is a conflict even on a restart from 0,
            // matching `blob_upload` (`u.size != total`). A legacy pre-0035 row (`declared_size == 0`)
            // only allows a clean restart from 0.
            if (declared_size > 0 && declared_size != total) || (declared_size == 0 && start != 0) {
                return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
            }
            if start != 0 && start != received {
                return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
            }
            // Renew the expiry clock (and populate size on a legacy row restart from 0), matching
            // `blob_upload`'s continuation update.
            conn.execute(
                "UPDATE blob_holder SET size = ?3, stored_at = ?4 WHERE hash = ?1 AND account_id = ?2 AND NOT is_complete",
                params![hash, me.account_id, total as i64, now],
            )
            .map_err(internal)?;
            if start == 0 { true } else { matches }
        } else {
            // New proof: same order as `blob_upload` — start offset, then quota on declared total,
            // then combined open-upload cap.
            if start != 0 {
                return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
            }
            if !crate::accounts::fits_uploading(&conn, &s.cfg, &me.account_id, total, None).map_err(internal)? {
                return Err(quota());
            }
            if open_upload_count(&conn, &me.account_id)? >= MAX_OPEN_UPLOADS {
                return Err(BlobError(StatusCode::TOO_MANY_REQUESTS, "too_many_uploads"));
            }
            // Record the declared reservation and open slot immediately in phase 1 (like
            // `blob_upload`), so concurrent uploads see it before phase 4 settles.
            conn.execute(
                "INSERT INTO blob_holder(hash, account_id, size, received, matches, is_complete, stored_at)
                 VALUES (?1, ?2, ?3, 0, 1, 0, ?4)",
                params![hash, me.account_id, total as i64, now],
            )
            .map_err(internal)?;
            true
        };
        return Ok((
            me.account_id,
            Chunk::Prove { start, end, total, matches: prev_matches && total == r.size, claim },
        ));
    }
    // No stored file: this account's own upload. Two accounts may be sending the same hash at once
    // and each has its own row, part file and reservation (D1 review, finding 3).
    let part = part_for_upload(&dest, &me.account_id, current.as_ref().is_some_and(|u| u.legacy));
    let Some(claim) = s.claim_upload(hash, &me.account_id) else {
        return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
    };
    if let Some(u) = &current {
        if u.size != total {
            return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
        }
        if u.received == u.size && !part.exists() && dest.metadata().is_ok_and(|m| m.len() == u.size) {
            // The rename is attributed before it happens: only this account's record may finish it.
            // The absence of a blob row is not evidence of whose rename landed - a crash between
            // another account's rename and its row looks the same (review round 2, Sol-1 / GLM-1).
            if row(&conn, hash)?.is_none() && promotion_owner(&conn, hash)?.as_deref() == Some(me.account_id.as_str()) {
                // a recovery stores the file just as the last PUT would: the quota still applies
                // (review round 2, Sol-5). Refused, the row, its record and the file stay for a
                // retry after the operator frees space.
                if !recover_promotion(&conn, &s.cfg, hash, &me.account_id, u.size, &u.mime, now_ms())? {
                    return Err(quota());
                }
                return Ok((me.account_id, Chunk::Answer(StatusCode::OK.into_response())));
            }
            if let Some(r) = row(&conn, hash)? {
                conn.execute(
                    "DELETE FROM blob_upload WHERE hash = ?1 AND account_id = ?2",
                    params![hash, me.account_id],
                )
                .map_err(internal)?;
                // 200 promises the caller may name the hash: only its uploader or a holder may,
                // not anyone who can read it through a post that may be gone by the time it names
                // it (second review of the D1 range, finding 4)
                if r.uploader != me.account_id && !holds(&conn, hash, &me.account_id)? {
                    return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
                }
                return Ok((me.account_id, Chunk::Answer(StatusCode::OK.into_response())));
            }
            // a file with no blob row and no record of ours: not this upload's, and unattributable
            conn.execute("DELETE FROM blob_upload WHERE hash = ?1 AND account_id = ?2", params![hash, me.account_id])
                .map_err(internal)?;
            conn.execute(
                "DELETE FROM blob_promotion WHERE hash = ?1 AND account_id = ?2",
                params![hash, me.account_id],
            )
            .map_err(internal)?;
            return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
        }
        if start != 0 {
            // The bytes on disk are the truth: a crash between claiming a chunk and writing it
            // leaves the row ahead of the file, so a restarted upload lands on what is there.
            let on_disk = part.metadata().map(|m| m.len()).unwrap_or(0).min(u.size);
            if on_disk != u.received {
                conn.execute(
                    "UPDATE blob_upload SET received = ?3 WHERE hash = ?1 AND account_id = ?2",
                    params![hash, me.account_id, on_disk as i64],
                )
                .map_err(internal)?;
            }
            if on_disk != start {
                return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
            }
        }
        // starting again from zero is always allowed: the part may hold all its bytes after a crash,
        // and a client that begins again is the only way such an upload can continue
    } else if start != 0 {
        return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
    } else if !crate::accounts::fits_uploading(&conn, &s.cfg, &me.account_id, total, None).map_err(internal)? {
        // the earliest point the size is known: the first chunk of a new file declares its total,
        // and uploads in progress hold their declared bytes
        return Err(quota());
    }
    let mime = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream");
    let now = now_ms();
    // claim this range before the bytes are written: another request for it (a second tab, a
    // resumed upload, a retry) finds the offset taken and answers 409 instead of writing over
    if current.is_none() {
        if open_upload_count(&conn, &me.account_id)? >= MAX_OPEN_UPLOADS {
            return Err(BlobError(StatusCode::TOO_MANY_REQUESTS, "too_many_uploads"));
        }
        conn.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at) VALUES (?1,?2,?3,?4,?5,?6)",
            params![hash, me.account_id, total as i64, mime, (end + 1) as i64, now],
        )
        .map_err(internal)?;
    } else {
        // a continuation renews the clock: expiry counts from the last chunk received, or a slow but
        // live upload could be dropped between two of its parts (D-167 finding 5)
        conn.execute(
            "UPDATE blob_upload SET received = ?3, stored_at = ?4 WHERE hash = ?1 AND account_id = ?2",
            params![hash, me.account_id, (end + 1) as i64, now],
        )
        .map_err(internal)?;
    }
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

/// Phase 4, on the writer with the claim still held: the verdict, the final quota check and the
/// promotion, so the bytes hashed are exactly the bytes stored (or, when another account stored the
/// same bytes meanwhile, exactly the bytes proved).
fn settle_chunk(s: &AppState, hash: &str, total: u64, matches: bool, account: &str) -> Result<Response, BlobError> {
    let dest = path(s, hash)?;
    let conn = s.db.write(crate::metrics::current_class());
    let row: Option<(String, bool)> = conn
        .query_row(
            "SELECT mime, legacy FROM blob_upload WHERE hash = ?1 AND account_id = ?2",
            params![hash, account],
            |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)),
        )
        .optional()
        .map_err(internal)?;
    let (mime, legacy) = row.map_or((None, false), |(mime, legacy)| (Some(mime), legacy));
    // The claim checked the suspension before the bytes were written and hashed; one that landed
    // since must still stop this from storing a file (review round 2, Sol-6). Nothing is dropped:
    // the part and its row stay, and a HEAD after a resume finishes them.
    if crate::accounts::suspended(&conn, account).map_err(internal)? {
        return Err(suspended());
    }
    let part = part_for_upload(&dest, account, legacy);
    if !matches {
        drop_upload(&conn, hash, account, &part)?;
        return Err(bad("hash_mismatch"));
    }
    // D-167 once more, now that the size is final: a quota lowered while this upload ran, or two
    // uploads that each started under the limit. These bytes become a stored file, so they are
    // added in full (`total`); `Some(hash)` takes this upload's own reservation out of the other
    // half of the sum, or they would be charged twice. The partial is not a stored file - it is
    // removed and the account is told why - and nothing else is touched.
    if !crate::accounts::fits_uploading(&conn, &s.cfg, account, total, Some(hash)).map_err(internal)? {
        drop_upload(&conn, hash, account, &part)?;
        return Err(quota());
    }
    let exists: bool =
        conn.query_row("SELECT EXISTS(SELECT 1 FROM blob WHERE hash = ?1)", [hash], |r| r.get(0)).map_err(internal)?;
    if !exists {
        let mime = mime.as_deref().unwrap_or("application/octet-stream");
        if dest.exists() {
            // destination without a blob row: the crash window after a verified rename. Only the
            // account that recorded it may finish it (review round 2, Sol-1 / GLM-1).
            if promotion_owner(&conn, hash)?.as_deref() != Some(account) {
                return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
            }
            discard_part(&conn, hash, account, &part)?;
        } else {
            if !begin_promotion(&conn, hash, account, total, mime, now_ms())? {
                // another account's verified rename owns this hash (in flight, or crashed and waiting to
                // be recovered): keep our part and let the retry find their blob row and become a holder
                return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
            }
            if let Err(e) = fs::rename(&part, &dest) {
                conn.execute("DELETE FROM blob_promotion WHERE hash = ?1 AND account_id = ?2", params![hash, account])
                    .map_err(internal)?;
                if e.kind() == std::io::ErrorKind::NotFound {
                    // a cancelled request or the sweep took it: clear the row and let the client restart
                    conn.execute("DELETE FROM blob_upload WHERE hash = ?1 AND account_id = ?2", params![hash, account])
                        .map_err(internal)?;
                    return Err(BlobError(StatusCode::CONFLICT, "upload_offset_conflict"));
                }
                return Err(internal(e));
            }
        }
    } else {
        // another account promoted the same bytes while this upload ran: this one is a proof of
        // them, and the shared file already holds exactly those bytes
        discard_part(&conn, hash, account, &part)?;
    }
    promote(&conn, hash, account, total, mime.as_deref().unwrap_or("application/octet-stream"), now_ms())?;
    Ok(StatusCode::CREATED.into_response())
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
    // 1. writer: who, whether this chunk may go, and the claim on this account's upload
    let first = {
        let (hash, h) = (hash.clone(), h.clone());
        s.db_task(crate::metrics::current_class(), WorkLane::Write, move |state| {
            claim_chunk(&state, &hash, &h, (start, end, total))
        })
        .await
        .map_err(|e| internal(format!("{e:#}")))
    };
    let (account, step) = first??;
    let (claim, part) = match step {
        Chunk::Answer(response) => return Ok(response),
        Chunk::Write { claim, part } => (claim, part),
        Chunk::Prove { start, end, total, matches, claim } => {
            // the bytes are compared with the stored file with no writer and no lane permit
            let dest = path(&s, &hash)?;
            let bytes = bytes.clone();
            let compared = tokio::task::spawn_blocking(move || compare_range(&dest, start, &bytes))
                .await
                .map_err(|e| internal(format!("{e:#}")))?;
            let (hash, account) = (hash.clone(), account.clone());
            return s
                .db_task(crate::metrics::current_class(), WorkLane::Write, move |state| {
                    settle_prove(&state, &hash, &account, (start, end, total), matches && compared, claim)
                })
                .await
                .map_err(|e| internal(format!("{e:#}")))?;
        }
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
    // The access check, `recover_complete` and the file open/seek are blocking work: they run on a
    // write lane (the repair writes), off the async workers, like every database handler since
    // G3b step 1. The response body then streams the file in bounded pieces (SCALING §2).
    let (dest, r, range, file) = s
        .db_task(crate::metrics::current_class(), WorkLane::Write, move |s| {
            let dest = path(&s, &hash)?;
            let conn = s.db.write(crate::metrics::current_class());
            let me = authenticate(&s, &conn, &h)?;
            let mut r = row(&conn, &hash)?.ok_or(BlobError(StatusCode::NOT_FOUND, "not_found"))?;
            recover_complete(&conn, &hash, &dest, &mut r)?;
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
        *HOLDER_EXPIRY_CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *CLEANUP_CURSOR.lock().unwrap_or_else(|e| e.into_inner()) = None;
        guard
    }

    /// A directory that removes itself when the test ends, pass or fail.
    struct TempDir(std::path::PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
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

        // a proof's settle of another account's file
        let theirs = vec![5u8; 2048];
        let other = format!("{:x}", Sha256::digest(&theirs));
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('b','person','b',0)", []).unwrap();
            conn.execute(
                "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                 VALUES (?1,2048,'image/png',0,'b',2048,1)",
                [&other],
            )
            .unwrap();
        }
        let claim = s.claim_upload(&other, "a").unwrap();
        match settle_prove(&s, &other, "a", (0, 2047, 2048), true, claim) {
            Err(e) => assert_eq!((e.0.as_u16(), e.1), (403, "suspended")),
            Ok(_) => panic!("a suspended account was granted a holder after its claim"),
        }
        assert_eq!(count("SELECT count(*) FROM blob_holder WHERE hash = ?1 AND is_complete", &other), 0);

        // resumed: the kept upload finishes
        crate::accounts::resume(&s.db.write(crate::metrics::Class::Other), "a", crate::now_ms()).unwrap();
        settle_chunk(&s, &hash, 4096, true, "a").unwrap();
        assert_eq!(count("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete", &hash), 1);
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

    /// Sol-2: an upgrade keeps every legacy upload. A pre-0030 partial keeps its reservation and its
    /// bytes (the old `<hash>.part` name is adopted), and a legacy upload whose verified rename
    /// outran the DB update is still recoverable - the old migration deleted both.
    #[test]
    fn upgrade_preserves_legacy_blob_recovery_and_resume() {
        let _sweep = sweep_lock();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate_to(&mut conn, "0029_operator_powers").unwrap();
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
        let part = part_for_upload(&sharded(&cfg.blob_dir(), &partial), "a", true);
        assert_eq!(part.file_name().unwrap().to_string_lossy(), format!("{partial}.a.part"));
        assert_eq!(std::fs::metadata(&part).unwrap().len(), 1024, "its bytes are still there");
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
                proofs.push((hash, bytes.len() as u64));
            }
        }
        // both requests passed phase 1 before either settled
        let (h1, n1) = &proofs[0];
        let c1 = s.claim_upload(h1, "a").unwrap();
        assert!(settle_prove(&s, h1, "a", (0, n1 - 1, *n1), true, c1).is_ok());
        let (h2, n2) = &proofs[1];
        let c2 = s.claim_upload(h2, "a").unwrap();
        match settle_prove(&s, h2, "a", (0, n2 - 1, *n2), true, c2) {
            Err(e) => assert_eq!((e.0.as_u16(), e.1), (507, "quota")),
            Ok(_) => panic!("the second proof must not fit"),
        }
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
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        for who in ["a", "b"] {
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who]).unwrap();
        }
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-prove-reopen-{}", rand::random::<u64>())));
        std::fs::create_dir_all(dir.0.clone()).unwrap();
        let mut cfg = crate::config::Config::default();
        cfg.server.data_dir = dir.0.clone();
        let now = 1_790_000_000_000i64;
        let s = crate::app::Shared::new(conn, cfg.clone()).unwrap();
        let hash = format!("{:064x}", 700u32);
        let bytes = vec![3u8; 64 * 1024];
        let dest = sharded(&cfg.blob_dir(), &hash);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, &bytes).unwrap();
        {
            let conn = s.db.write(crate::metrics::Class::Other);
            conn.execute(
                "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
                 VALUES (?1,?2,'image/png',?3,'b',?2,1)",
                rusqlite::params![hash, bytes.len() as i64, now],
            )
            .unwrap();
        }
        let n = bytes.len() as u64;
        let claim = s.claim_upload(&hash, "a").unwrap();
        settle_prove(&s, &hash, "a", (0, n - 1, n), true, claim).unwrap();
        // a slower request for an earlier chunk, whose bytes no longer match
        let late = s.claim_upload(&hash, "a").unwrap();
        settle_prove(&s, &hash, "a", (0, n / 2, n), false, late).unwrap();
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
            "INSERT INTO blob_holder(hash,account_id,received,matches,is_complete) VALUES (?1,'a',1024,1,0)",
            [&hash],
        )
        .unwrap();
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

    /// R4 Hyd-3: when a pre-0030 legacy upload's `<hash>.part` cannot be renamed by
    /// `part_for_upload` (and cannot be unlinked), `expire_uploads` must keep the `blob_upload`
    /// row (and its reservation) instead of deleting the row and stranding `<hash>.part`.
    #[test]
    fn legacy_unremovable_part_keeps_row_across_expiry() {
        let _sweep = sweep_lock();
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate_to(&mut conn, "0029_operator_powers").unwrap();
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
        std::fs::create_dir_all(&old_part).unwrap();
        let held_file = old_part.join("held");
        std::fs::write(&held_file, b"x").unwrap();
        // Hold a handle inside the `<hash>.part` directory so `part_for_upload`'s rename fails and
        // returns `old_part` (mirroring a Windows file lock on `<hash>.part`).
        let lock = std::fs::File::open(&held_file).unwrap();

        expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
        let rows: i64 = conn
            .query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1 AND account_id = 'a'", [&hash], |r| r.get(0))
            .unwrap();
        let cleanup: i64 = conn
            .query_row("SELECT count(*) FROM blob_cleanup WHERE hash = ?1 AND account_id = 'a'", [&hash], |r| r.get(0))
            .unwrap();
        assert!(
            rows == 1 || cleanup == 1,
            "unremovable legacy <hash>.part must keep its blob_upload row or be tracked in blob_cleanup (rows={rows}, cleanup={cleanup})"
        );
        assert_eq!(rows, 1, "reservation stays while <hash>.part cannot be removed");
        assert!(old_part.exists(), "<hash>.part is still on disk");

        // Once the lock clears and `<hash>.part` is removable, the next sweep drops both file and row.
        drop(lock);
        std::fs::remove_dir_all(&old_part).unwrap();
        std::fs::write(&old_part, vec![1u8; 1024]).unwrap();
        expire_uploads(&conn, &cfg, now, UPLOAD_TTL_MS, &open_set()).unwrap();
        let rows_after: i64 = conn
            .query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1 AND account_id = 'a'", [&hash], |r| r.get(0))
            .unwrap();
        assert_eq!(rows_after, 0, "now-removable legacy part is swept");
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
}
