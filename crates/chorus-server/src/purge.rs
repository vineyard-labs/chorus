//! `chorus-server purge`: the only true erase (D-053, DATA_MODEL.md §2, SPEC §5).
//!
//! Purged ops keep their ids, seq and scope, but their payload becomes `{"purged":true}` (an op
//! no longer valid, so every projection drops it). Plain digests retain those ids; filtered
//! subsets may change when their message/channel lookups disappear. Projections are rebuilt, removing
//! the content from every derived table and the search index; a purged message's attachment
//! files are deleted when nothing else uses them. Devices that already synced the original keep
//! their copy, and existing backup snapshots keep theirs: a purge can't reach into either. Each
//! purge is appended to `<data_dir>/purge.log` (JSON lines: when, what was asked, which op ids).

use std::collections::BTreeSet;
use std::io::Write as _;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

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

/// The server-side records of an account that no op carries.
fn drop_account_rows(conn: &Connection, account: &str) -> anyhow::Result<()> {
    let devices = "(SELECT id FROM device WHERE account_id = ?1)";
    for sql in [
        format!("DELETE FROM session WHERE device_id IN {devices}"),
        format!("DELETE FROM auth_nonce WHERE device_id IN {devices}"),
        format!("DELETE FROM invite WHERE account_id = ?1 OR created_by IN {devices}"),
        "DELETE FROM api_token WHERE account_id = ?1".into(),
        "DELETE FROM webhook WHERE account_id = ?1".into(),
        "DELETE FROM notification WHERE recipient_account_id = ?1".into(),
        "DELETE FROM post_alert WHERE subscriber_account_id = ?1 OR owner_account_id = ?1".into(),
        "DELETE FROM follower_front_view WHERE follower_account_id = ?1 OR target_account_id = ?1".into(),
        "DELETE FROM follower_front_log WHERE follower_account_id = ?1 OR target_account_id = ?1".into(),
        "DELETE FROM scope_access WHERE account_id = ?1 OR scope = 'account:' || ?1
           OR scope IN (SELECT 'space:' || id FROM space WHERE owner_account_id = ?1)"
            .into(),
        "DELETE FROM blob_holder WHERE account_id = ?1".into(),
        "DELETE FROM blob_upload WHERE account_id = ?1".into(),
        "DELETE FROM blob_promotion WHERE account_id = ?1".into(),
        "DELETE FROM account_operator WHERE account_id = ?1".into(),
        "DELETE FROM device WHERE account_id = ?1".into(),
        "DELETE FROM account WHERE id = ?1".into(),
    ] {
        conn.execute(&sql, [account])?;
    }
    Ok(())
}

/// Rewrite the target's ops as purged, rebuild every projection, drop files nothing uses any
/// more, and log it. Returns the op ids.
///
/// An ACCOUNT purge takes the exclusive upload/purge lock before the IMMEDIATE transaction, so no
/// in-flight upload can start, create a part file, or settle while its files are inventoried and
/// removed (round 5 C, Astra #4/#5), and releases it before the projection rebuild: the rebuild is
/// linear in the op log and touches no blob file, so every upload and the expiry sweep waits for it
/// only if it needs to (round 6, Opus 3). Purging one op or one message touches no upload state and
/// takes no lock at all.
pub fn run(cfg: &Config, conn: &mut Connection, target: &Target, asked: &str) -> anyhow::Result<Vec<String>> {
    let purge_guard = match target {
        Target::Account(_) => Some(crate::blobs::UploadPurgeGuard::exclusive(cfg)?),
        Target::Op(_) | Target::Message(_) => None,
    };
    let (ids, blobs, upload_files) = {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        check(&tx, target)?;
        let ids = ops_for(&tx, target)?;
        let mut blobs = blobs_of(&tx, &ids)?;
        let mut upload_files: Vec<(String, Vec<std::path::PathBuf>)> = Vec::new();
        if let Target::Account(account) = target {
            {
                let mut st = tx.prepare("SELECT hash FROM blob WHERE uploaded_by = ?1")?;
                blobs.extend(st.query_map([account], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?);
            }
            // Every file each unfinished upload can own, from the ONE probe every other entry
            // point reads: its part names, and the shared destination when this account's
            // attribution owns it and no `blob` row exists (round 6).
            upload_files = crate::blobs::upload_inventory(&tx, cfg, account)?;
            // Recorded for cleanup in the same IMMEDIATE commit that forgets the account's rows
            // (Sol-7, R5 Group C).
            for (hash, files) in &upload_files {
                for file in files {
                    crate::blobs::remember_cleanup(&tx, hash, account, file)?;
                }
            }
            crate::digests::clear(&tx)?;
            {
                let mut st = tx.prepare("UPDATE op SET payload = ?2 WHERE id = ?1")?;
                for id in &ids {
                    st.execute(params![id, PURGED])?;
                }
            }
            // (the space ids are needed for scope_access, so before the rebuild drops them)
            drop_account_rows(&tx, account)?;
            // and its export bundles: they hold everything the purge removes
            crate::export_job::forget_account(&tx, cfg, account)?;
        } else {
            if ids.is_empty() {
                return Ok(ids);
            }
            crate::digests::clear(&tx)?;
            let mut st = tx.prepare("UPDATE op SET payload = ?2 WHERE id = ?1")?;
            for id in &ids {
                st.execute(params![id, PURGED])?;
            }
        }
        tx.commit()?;
        (ids, blobs, upload_files)
    };
    if let Target::Account(account) = target {
        for (hash, files) in &upload_files {
            for file in files {
                let is_dest = file.file_name().is_some_and(|n| n == hash.as_str());
                if is_dest {
                    // A surviving account may have promoted the same bytes since: then the file is
                    // the stored blob's, not this purge's to remove.
                    let owned_now: bool = conn.query_row(
                        "SELECT EXISTS(SELECT 1 FROM blob WHERE hash = ?1)
                             OR EXISTS(SELECT 1 FROM blob_promotion WHERE hash = ?1)",
                        [hash],
                        |r| r.get(0),
                    )?;
                    if owned_now {
                        crate::blobs::cleanup_done(conn, hash, account, file)?;
                        continue;
                    }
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
    // Every file is gone or recorded by now and nothing below touches the blob directory: uploads
    // may run again while the projections rebuild (round 6, Opus 3).
    drop(purge_guard);
    project::rebuild(conn)?;
    let line = json!({"at": crate::now_ms(), "asked": asked, "ops": ids, "blobs_deleted": files});
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(cfg.server.data_dir.join("purge.log"))?;
    writeln!(log, "{line}")?;
    Ok(ids)
}
