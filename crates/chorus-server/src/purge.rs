//! `chorus-server purge`: the only true erase (D-053, DATA_MODEL.md §2, SPEC §5).
//!
//! Purged ops keep their ids, seq and scope, but their payload becomes `{"purged":true}` (an op
//! no longer valid, so every projection drops it). Plain digests retain those ids; filtered
//! subsets may change when their message/channel lookups disappear. Every store that can hold the
//! target's content is declared in [`crate::data_locations`], and a purge erases it from each
//! (D-457): projections and the search index are rebuilt in the same transaction, other accounts'
//! notification rows and the target account's server rows go, export bundles of the accounts
//! that wrote it are discarded (D-458), a purged message's attachment files are deleted when
//! nothing else uses them, and the database file is rewritten so its free pages keep nothing.
//! Devices that already synced the original keep their copy, and existing backup snapshots keep
//! theirs: a purge can't reach into either. Each purge is appended to `<data_dir>/purge.log`
//! (JSON lines: when, what was asked, which op ids).

use std::collections::BTreeSet;
use std::io::Write as _;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::data_locations::{self, TargetKind};
use crate::{config::Config, project};

const PURGED: &str = "{\"purged\":true}";

/// What to erase.
pub enum Target {
    /// One op.
    Op(String),
    /// A message: every op on it (send, edits, deletes, pins), every op that points at it
    /// (`message_id`), the reactions to it, and the attachments it carries.
    Message(String),
    /// A whole (non-admin) account, e.g. a test account: every op it wrote, everything in its
    /// own scope and internal space, its follows either way, and its devices, sessions, tokens,
    /// webhooks and notifications. Other accounts' ops stay; a shared space it created goes.
    Account(String),
}

/// The ops a purge would rewrite (not yet purged ones only).
pub fn ops_for(conn: &Connection, target: &Target) -> anyhow::Result<Vec<String>> {
    let (sql, id) = match target {
        Target::Op(id) => ("SELECT id FROM op WHERE id = ?1", id),
        Target::Account(id) => (
            "SELECT id FROM op WHERE account_id = ?1 OR scope = 'account:' || ?1
               OR scope IN (SELECT 'space:' || id FROM space WHERE owner_account_id = ?1)
               OR entity_id IN (SELECT id FROM follow WHERE follower_account_id = ?1 OR target_account_id = ?1)
               OR json_extract(payload, '$.follower_account_id') = ?1",
            id,
        ),
        Target::Message(id) => (
            "SELECT id FROM op WHERE entity_id = ?1
               OR json_extract(payload, '$.message_id') = ?1
               OR (kind LIKE 'reaction.%' AND json_extract(payload, '$.target_id') = ?1)
               OR entity_id IN (SELECT a.value FROM op m, json_each(m.payload, '$.attachments') a
                                WHERE m.entity_id = ?1 AND json_valid(m.payload))",
            id,
        ),
    };
    let mut st = conn
        .prepare(&format!("SELECT id FROM ({sql}) WHERE id IN (SELECT id FROM op WHERE payload <> ?2) ORDER BY id"))?;
    Ok(st.query_map(params![id, PURGED], |r| r.get(0))?.collect::<Result<_, _>>()?)
}

/// Blob hashes named by these ops (attachments' files and thumbnails), read before the rewrite.
fn blobs_of(conn: &Connection, ids: &[String]) -> anyhow::Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    let mut st = conn.prepare("SELECT payload FROM op WHERE id = ?1")?;
    for id in ids {
        let payload: String = st.query_row([id], |r| r.get(0))?;
        let v: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
        for key in ["blob_hash", "thumb_blob_hash"] {
            if let Some(h) = v.get(key).and_then(Value::as_str) {
                out.insert(h.to_string());
            }
        }
    }
    Ok(out)
}

/// Who still needs the bytes behind `hash`, other than the account whose purge is running: the ONE
/// answer to "may this stored file go" (D-443; round 6, Hydrogen 5 and the mirror finding, D-456).
///
/// 1. **Content.** A live op (payload not a tombstone) names the hash. Attachments, avatars, emoji
///    and banners are all caused by such an op, and this runs before the projection rebuild, so the
///    log - not a projection describing the purged content - is the authority.
/// 2. **Accounts.** An account other than the purge target still claims the bytes: it uploaded the
///    stored file, it proved it holds them, its upload is in progress, or its rename owns the
///    destination. Purging one account never deletes another live account's file, whether the
///    surviving account uploaded it and has not named it yet, or only proved it holds it.
fn still_needed(conn: &Connection, hash: &str, purge_account: Option<&str>) -> rusqlite::Result<bool> {
    let content: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM op WHERE payload <> ?2 AND instr(payload, ?1) > 0)",
        params![hash, PURGED],
        |r| r.get(0),
    )?;
    if content {
        return Ok(true);
    }
    let Some(except) = purge_account else { return Ok(false) };
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM blob b WHERE b.hash = ?1 AND b.uploaded_by <> ?2
                          AND EXISTS (SELECT 1 FROM account a WHERE a.id = b.uploaded_by))
             OR EXISTS (SELECT 1 FROM blob_holder h WHERE h.hash = ?1 AND h.account_id <> ?2 AND h.is_complete
                          AND EXISTS (SELECT 1 FROM account a WHERE a.id = h.account_id))
             OR EXISTS (SELECT 1 FROM blob_upload u WHERE u.hash = ?1 AND u.account_id <> ?2)
             OR EXISTS (SELECT 1 FROM blob_promotion p WHERE p.hash = ?1 AND p.account_id <> ?2)",
        params![hash, except],
        |r| r.get(0),
    )
}

/// Delete a blob's row and file when nothing still needs it ([`still_needed`], the one rule).
fn drop_unused_blob(cfg: &Config, conn: &Connection, hash: &str, purge_account: Option<&str>) -> anyhow::Result<bool> {
    if still_needed(conn, hash, purge_account)? {
        return Ok(false);
    }
    let path = crate::blobs::valid_hash(hash).then(|| crate::blobs::sharded(&cfg.blob_dir(), hash));
    {
        let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        if let Some(p) = &path {
            crate::blobs::remember_cleanup(&tx, hash, "_purge", p)?;
        }
        tx.execute("DELETE FROM blob WHERE hash = ?1", [hash])?;
        match purge_account {
            // Only the purged account's own proof goes with it; a surviving account's claim is a
            // reason the file was kept above.
            Some(account) => {
                tx.execute("DELETE FROM blob_holder WHERE hash = ?1 AND account_id = ?2", params![hash, account])?;
            }
            None => {
                tx.execute("DELETE FROM blob_holder WHERE hash = ?1", [hash])?;
            }
        }
        tx.commit()?;
    }
    if let Some(p) = &path {
        match std::fs::remove_file(p) {
            Ok(()) => crate::blobs::cleanup_done(conn, hash, "_purge", p)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => crate::blobs::cleanup_done(conn, hash, "_purge", p)?,
            Err(e) => tracing::warn!(
                blob = %hash,
                error = %e,
                "purge: an unused blob file cannot be removed yet; the expiry sweep retries it"
            ),
        }
    }
    Ok(true)
}

/// Refuse to erase an admin account (the owner's): a mistyped id must not take it.
pub fn check(conn: &Connection, target: &Target) -> anyhow::Result<()> {
    if let Target::Account(id) = target {
        let admin: Option<bool> =
            conn.query_row("SELECT is_admin FROM account WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        match admin {
            None => anyhow::bail!("no account {id}"),
            Some(true) => anyhow::bail!("{id} is an admin account; refusing to purge it"),
            Some(false) => {}
        }
    }
    Ok(())
}

/// `server_meta` key set while a committed purge's database file may still hold erased bytes
/// (free pages, the WAL); cleared once [`scrub`] has rewritten it.
const SCRUB: &str = "purge_scrub";

impl Target {
    pub fn kind(&self) -> TargetKind {
        match self {
            Target::Op(_) => TargetKind::Op,
            Target::Message(_) => TargetKind::Message,
            Target::Account(_) => TargetKind::Account,
        }
    }
}

/// Rewrite the target's ops as purged, erase it from every store [`crate::data_locations`]
/// declares and rebuild every projection, all in one transaction (D-457): until it commits
/// every reader sees the target as it was, after it nobody does, and a failure changes nothing.
/// Then: export bundles and scratch copies of the accounts that wrote it (D-458), the files its
/// uploads owned, files nothing uses any more, and the database file rewritten so no free page or
/// WAL frame keeps a byte of it. Logged to `purge.log`. Returns the op ids.
///
/// An ACCOUNT purge holds the exclusive upload/purge lock from before the IMMEDIATE transaction
/// until every file its unfinished uploads could own has been inventoried and recorded, so no
/// in-flight upload can start, create a part file, or settle into the rows being erased (round 5 C,
/// Astra #4/#5). The lock is released before the projection rebuild: that touches no blob file and
/// is now inside the purge transaction (D-457), so what an upload waits on there is the database's
/// write lock, not this one (round 6, Opus 3). Purging one op or one message touches no upload
/// state and takes no lock at all.
pub fn run(cfg: &Config, conn: &mut Connection, target: &Target, asked: &str) -> anyhow::Result<Vec<String>> {
    check(conn, target)?;
    // a migration would first copy the whole database into a snapshot nothing rotates away:
    // never one holding what this purge erases (D-458)
    anyhow::ensure!(
        crate::db::pending_migrations(conn)? == 0,
        "the database needs migrating first: start the server once, then purge"
    );
    let purge_guard = match target {
        Target::Account(_) => Some(crate::blobs::UploadPurgeGuard::exclusive(cfg)?),
        Target::Op(_) | Target::Message(_) => None,
    };
    let account = match target {
        Target::Account(a) => Some(a.as_str()),
        _ => None,
    };
    let (ids, blobs, authors, upload_files) = {
        // chosen under the write lock, so nothing arriving meanwhile is missed
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let ids = ops_for(&tx, target)?;
        if ids.is_empty() && account.is_none() {
            return Ok(ids);
        }
        let mut blobs = blobs_of(&tx, &ids)?;
        let mut upload_files: Vec<(String, Vec<std::path::PathBuf>)> = Vec::new();
        if let Some(account) = account {
            {
                let mut st = tx.prepare("SELECT hash FROM blob WHERE uploaded_by = ?1")?;
                blobs.extend(st.query_map([account], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?);
            }
            // Every file each unfinished upload can own, from the ONE probe every other entry
            // point reads: its part names, and the shared destination when this account's
            // attribution owns it and no `blob` row exists (round 6). Recorded for cleanup in the
            // same IMMEDIATE commit that forgets the account's rows (Sol-7, R5 Group C).
            upload_files = crate::blobs::upload_inventory(&tx, cfg, account)?;
            for (hash, files) in &upload_files {
                for file in files {
                    crate::blobs::remember_cleanup(&tx, hash, account, file)?;
                }
            }
        }
        data_locations::select(&tx, &ids, account)?;
        crate::digests::clear(&tx)?;
        data_locations::erase_rows(&tx, target.kind(), account, PURGED)?;
        crate::db::set_meta(&tx, SCRUB, "1")?;
        // Everything the uploads could own is recorded: uploads may go on again while the
        // projections rebuild (round 6, Opus 3). They still wait on the transaction's write lock.
        drop(purge_guard);
        let set: std::collections::HashSet<String> = ids.iter().cloned().collect();
        project::rebuild_within(&tx, &set, PURGED)?;
        let authors = data_locations::authors(&tx)?;
        tx.commit()?;
        (ids, blobs, authors, upload_files)
    };
    if let Some(account) = account {
        for (hash, files) in &upload_files {
            for file in files {
                let is_dest = file.file_name().is_some_and(|n| n == hash.as_str());
                if is_dest {
                    // The shared destination is a stored file: the one "who still needs these
                    // bytes" rule decides, never this loop (D-456).
                    drop_unused_blob(cfg, conn, hash, Some(account))?;
                    crate::blobs::cleanup_done(conn, hash, account, file)?;
                    continue;
                }
                match std::fs::remove_file(file) {
                    Ok(()) => crate::blobs::cleanup_done(conn, hash, account, file)?,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        crate::blobs::cleanup_done(conn, hash, account, file)?
                    }
                    Err(e) => tracing::warn!(
                        blob = %hash,
                        error = %e,
                        "purge: an upload's file cannot be removed yet; the expiry sweep retries it"
                    ),
                }
            }
        }
    }
    data_locations::erase_files(cfg, conn, &authors)?;
    let mut files = Vec::new();
    for h in &blobs {
        if drop_unused_blob(
            cfg,
            conn,
            h,
            match target {
                Target::Account(account) => Some(account.as_str()),
                Target::Op(_) | Target::Message(_) => None,
            },
        )? {
            files.push(h.clone());
        }
    }
    let scrubbed = scrub(conn)?;
    let line = json!({"at": crate::now_ms(), "asked": asked, "ops": ids, "blobs_deleted": files, "scrubbed": scrubbed});
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(cfg.server.data_dir.join("purge.log"))?;
    writeln!(log, "{line}")?;
    if !scrubbed {
        tracing::warn!("purge: readers kept the old database pages; they are overwritten when the server next starts");
    }
    Ok(ids)
}

/// Rewrite the database file whole (`VACUUM`) and fold its WAL back in and empty it, so the
/// bytes of what a purge erased are in no free page, no freed cell and no old WAL frame (D-457).
/// Measured cost: docs/NOTES.md "Purge scrub". False when a reader kept old pages in use for
/// longer than it waits; the key stays set and the server's next start scrubs again.
pub fn scrub(conn: &Connection) -> anyhow::Result<bool> {
    conn.execute_batch("VACUUM")?;
    let started = std::time::Instant::now();
    loop {
        let (busy, log, done): (i64, i64, i64) =
            conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        if busy == 0 && log == done {
            conn.execute("DELETE FROM server_meta WHERE key = ?1", [SCRUB])?;
            return Ok(true);
        }
        if started.elapsed() > std::time::Duration::from_secs(30) {
            return Ok(false);
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

/// At start, before serving: finish the scrub of a purge whose readers kept old pages (or that
/// stopped before its scrub).
pub fn scrub_if_pending(conn: &Connection) -> anyhow::Result<()> {
    if crate::db::meta(conn, SCRUB)?.is_some() {
        tracing::info!("finishing a purge's scrub of the database file");
        scrub(conn)?;
    }
    Ok(())
}
