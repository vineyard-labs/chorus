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
//! theirs: a purge can't reach into either.
//!
//! What the commit cannot hold - the file removals, the audit line and the scrub - is recorded in
//! the same transaction ([`Pending`]) and finished by [`finish_pending`], which the purge itself,
//! the CLI and the next start all call: a purge that dies after its commit leaves work a rerun
//! completes, never a target whose files live on for good (D-462). Each purge is appended to
//! `<data_dir>/purge.log` (JSON lines: when, what was asked, which op ids), once.
//!
//! The one purge a person can ask for in the app, of a held change that never applied, is [`held_change`]'s
//! (D-262): it runs in the transaction of the decision and rebuilds nothing.

use std::collections::BTreeSet;
use std::io::Write as _;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::data_locations::{self, TargetKind};
use crate::{config::Config, project};

mod held_change;
mod on_record;
pub use held_change::{HeldErase, finish as finish_held_erases, unlogged as held_erases_unlogged};
pub(crate) use held_change::{Unlogged, erase_never_applied_held_op};
pub use on_record::{Log as OldLog, Replayed};
pub(crate) use on_record::{as_recorded, deleted_on_record, replay as replay_held_erases};

const PURGED: &str = crate::data_locations::PURGED_PAYLOAD;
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
    let mut st = conn.prepare(&format!(
        "SELECT id FROM ({sql}) WHERE id IN (SELECT id FROM op o WHERE NOT {}) ORDER BY id",
        data_locations::is_purged_sql("o")
    ))?;
    Ok(st.query_map(params![id], |r| r.get(0))?.collect::<Result<_, _>>()?)
}

/// Blob hashes named by these ops (attachments' files and thumbnails, avatars and banners: every
/// `ingest::BLOB_KEYS` field a payload may name), read before the rewrite. The one list, so a new
/// blob-carrying field cannot be forgotten (round 3 finding 6).
fn blobs_of(conn: &Connection, ids: &[String]) -> anyhow::Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    let mut st = conn.prepare("SELECT payload FROM op WHERE id = ?1")?;
    for id in ids {
        let payload: String = st.query_row([id], |r| r.get(0))?;
        let v: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
        for key in crate::ingest::BLOB_KEYS {
            if let Some(h) = v.get(*key).and_then(Value::as_str) {
                out.insert(h.to_string());
            }
        }
    }
    Ok(out)
}

/// Delete a blob's row and file when nothing still needs it (the one rule,
/// [`crate::blobs::destination_may_go`]). The check and the delete are one IMMEDIATE transaction, so
/// an upload that settles between them is either seen by the check or waits for it (D1 round 7
/// finding 3); the caller holds the upload/purge lock, so the unlink cannot race a rename onto the
/// same file either. Backup copies of the bytes stay in the snapshots taken before the purge until
/// rotation removes them (OPS §4, D-515).
fn decide_live_blob(
    cfg: &Config,
    conn: &Connection,
    hash: &str,
    going: &[String],
    named: &mut Option<std::collections::HashSet<String>>,
) -> anyhow::Result<bool> {
    let path = crate::blobs::valid_hash(hash).then(|| crate::blobs::sharded(&cfg.blob_dir(), hash));
    {
        let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        if named.is_none() {
            *named = Some(crate::blobs::named_hashes(&tx)?);
        }
        if !crate::blobs::destination_may_go(&tx, hash, going, named.as_ref())? {
            // the file stays: if the row names a going account, hand it to one that still claims it
            crate::blobs::reattribute_uploader(&tx, hash, going)?;
            // ... and keep it: without this the update rolled back with the transaction (round 3
            // finding 5)
            tx.commit()?;
            return Ok(false);
        }
        if let Some(p) = &path {
            crate::blobs::remember_cleanup(&tx, hash, "_purge", p)?;
        }
        tx.execute("DELETE FROM blob WHERE hash = ?1", [hash])?;
        // Only the going accounts' own proof goes with it; a surviving account's claim is a
        // reason the file was kept above (D1 round 7 H1).
        if going.is_empty() {
            tx.execute("DELETE FROM blob_holder WHERE hash = ?1", [hash])?;
        } else {
            let marks: Vec<String> = (0..going.len()).map(|i| format!("?{}", i + 2)).collect();
            let args =
                std::iter::once(&hash as &dyn rusqlite::ToSql).chain(going.iter().map(|a| a as &dyn rusqlite::ToSql));
            tx.execute(
                &format!("DELETE FROM blob_holder WHERE hash = ?1 AND account_id IN ({})", marks.join(",")),
                rusqlite::params_from_iter(args),
            )?;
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

#[cfg(test)]
pub(crate) fn drop_unused_blob(
    cfg: &Config,
    conn: &Connection,
    hash: &str,
    going: &[String],
    named: &mut Option<std::collections::HashSet<String>>,
) -> anyhow::Result<bool> {
    decide_live_blob(cfg, conn, hash, going, named)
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
/// (free pages, the WAL). New markers carry the purge generation, distinct from the legacy "1".
const SCRUB: &str = "purge_scrub";

/// `server_meta` key holding what a committed purge still has to do outside the database
/// (D-462): its files, the stored files nothing may need any more, the audit line and the scrub.
/// Written in the purge's own transaction, so a crash, an OOM kill or a failed unlink leaves work
/// any later purge, the CLI or the next start finishes ([`finish_pending`]) instead of a purge
/// that reported part of the job and can never complete it.
const PENDING: &str = "purge_pending";

/// What [`PENDING`] holds. `run` names this purge so its audit line is written once however many
/// times the work is retried.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Pending {
    pub run: String,
    pub at: i64,
    pub asked: String,
    pub ids: Vec<String>,
    /// the accounts that wrote a purged op: their bundles and CLI exports go (D-458)
    pub authors: Vec<String>,
    /// the account of an account target (what `blobs::destination_may_go` leaves out), if any
    pub account: Option<String>,
    /// every stored file whose bytes the purge must re-check before it may keep them
    pub blobs: Vec<String>,
    /// The part and destination files of the target's unfinished uploads, as
    /// `blob_cleanup` records them: (hash, account, file name)
    pub uploads: Vec<(String, String, String)>,
    /// The stored files the file phase has deleted so far, for the audit line: persisted with the
    /// phase's progress, so a retry does not delete them again or forget them (round 3 finding 4).
    #[serde(default)]
    pub deleted: Vec<String>,
    /// The export bundles and CLI exports are already gone (D-458): `authors` stays, because the
    /// file phases still ask it who is going (round 3 finding 4).
    #[serde(default)]
    pub exports_done: bool,
}

thread_local! {
    /// [`crashes_after`]'s countdown, per thread: an integration test arms its own thread and the
    /// tests run in parallel.
    static CRASH_AFTER_STEP: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The crash hook the tests use (`tests/purge_stores.rs` is an integration test, so this is in
/// every build, and it does nothing unless armed on this thread): stop after step `n` of a
/// committed purge's work.
#[doc(hidden)]
pub fn crashes_after(n: usize) {
    CRASH_AFTER_STEP.with(|c| c.set(n));
}

/// Every step a test can stop after (1: the commit, then one per stage of [`finish_pending`]). There
/// is no step 6: the last durable thing is the scrub, whose own key is retried, so the pending key
/// is gone by then.
pub const CRASH_STEPS: &[usize] = &[1, 2, 3, 4, 5];

/// The same for the deletion of a held change ([`held_change`]): inside its transaction, after the op was read,
/// its rows erased, the ledger signed and the record written; and after its commit, once the commit is on
/// the disk, the export files gone and the line in `purge.log`.
pub const HELD_ERASE_STEPS: [&[usize]; 2] = [&[11, 12, 13, 14], &[21, 22, 23]];

fn step(n: usize) -> anyhow::Result<()> {
    let armed = CRASH_AFTER_STEP.with(std::cell::Cell::get);
    if armed == n {
        CRASH_AFTER_STEP.with(|c| c.set(0));
        anyhow::bail!("purge test: stopped after step {n}");
    }
    Ok(())
}

/// Is a committed purge's work still pending?
pub fn pending(conn: &Connection) -> anyhow::Result<bool> {
    Ok(crate::db::meta(conn, PENDING)?.is_some())
}

fn read_pending(conn: &Connection) -> anyhow::Result<Option<Pending>> {
    match crate::db::meta(conn, PENDING)? {
        Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
        None => Ok(None),
    }
}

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
/// Every purge's after-commit file phase holds the exclusive upload/purge lock: no upload can
/// start, write a part or rename onto a destination while the one "who still needs these bytes"
/// rule and the unlinks run (D1 round 7 finding 3). An ACCOUNT purge holds the lock from before the
/// IMMEDIATE transaction too, until every file its unfinished uploads could own is inventoried and
/// recorded, so no in-flight upload settles into the rows being erased (round 5 C, Astra #4/#5). The
/// lock is released before the projection rebuild: that touches no blob file and is inside the purge
/// transaction (D-457), so what an upload waits on there is the database's write lock, not this one
/// (round 6, Opus 3).
pub fn run(cfg: &Config, conn: &mut Connection, target: &Target, asked: &str) -> anyhow::Result<Vec<String>> {
    check(conn, target)?;
    // The scrub after the commit needs room for a whole second copy of the database: refusing
    // here, before the transaction, is "refuses early" rather than a committed purge whose scrub
    // then fails (D-462, round 3 finding 10).
    check_scrub_space(cfg)?;
    // a migration would first copy the whole database into a snapshot nothing rotates away:
    // never one holding what this purge erases (D-458)
    anyhow::ensure!(
        crate::db::pending_migrations(conn)? == 0,
        "the database needs migrating first: start the server once, then purge"
    );
    // work an earlier purge left behind (D-462) belongs to it, not to this one
    finish_pending(cfg, conn)?;
    let purge_guard = match target {
        Target::Account(_) => Some(crate::blobs::UploadPurgeGuard::exclusive(cfg)?),
        Target::Op(_) | Target::Message(_) => None,
    };
    let account = match target {
        Target::Account(a) => Some(a.as_str()),
        _ => None,
    };
    let (ids, pending) = {
        // chosen under the write lock, so nothing arriving meanwhile is missed
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        anyhow::ensure!(!pending(&tx)?, "another purge is still finishing; retry after it clears");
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
        // I2a2a (Astra A, P4): validate held-evidence integrity against the untouched snapshot
        // BEFORE erase_rows deletes any rows, carrying valid/quarantined status into rebuild_within.
        let held_pre = crate::held::pre_purge_validate(&tx, target.kind(), account)?;
        crate::digests::clear(&tx)?;
        data_locations::erase_rows(&tx, target.kind(), account, PURGED)?;
        data_locations::clear_statistics(&tx)?;
        // a nightly backup that overlapped this purge can tell its copy predates it (M1)
        let generation = bump_generation(&tx)?;
        // ACCESS-0 (D-448): the rebuild below rotates it too; naming it here keeps every purge path
        // (a rebuild, an interrupted run finished later) starting a fresh identity cache generation.
        crate::db::rotate_generation(&tx)?;
        let authors = data_locations::authors(&tx)?;
        // every step after the commit, recorded here so nothing of the target can outlive a crash
        // or a failure in them (D-462). Files are `blob_cleanup`'s, as D1's sweep retries those.
        let pending = Pending {
            run: new_run(),
            at: crate::now_ms(),
            asked: asked.into(),
            ids: ids.clone(),
            authors: authors.clone(),
            account: account.map(str::to_string),
            blobs: blobs.iter().cloned().collect(),
            uploads: upload_files
                .iter()
                .flat_map(|(hash, files)| {
                    files.iter().map(move |f| {
                        (
                            hash.clone(),
                            account.unwrap_or_default().to_string(),
                            f.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                        )
                    })
                })
                .collect(),
            deleted: Vec::new(),
            exports_done: false,
        };
        crate::db::set_meta(&tx, PENDING, &serde_json::to_string(&pending)?)?;
        crate::db::set_meta(&tx, SCRUB, &format!("generation:{generation}"))?;
        // Everything the uploads could own is recorded: uploads may go on again while the
        // projections rebuild (round 6, Opus 3). They still wait on the transaction's write lock.
        drop(purge_guard);
        let set: std::collections::HashSet<String> = ids.iter().cloned().collect();
        project::rebuild_within_with_held(&tx, &set, PURGED, Some(&held_pre))?;
        crate::held::narrow_after_purge(&tx, crate::now_ms())?;
        tx.commit()?;
        (ids, pending)
    };
    step(1)?;
    // and now what the commit could not hold: files, the audit line and the scrub (D-462)
    finish_recorded(cfg, conn, &pending)?;
    Ok(ids)
}

/// Count one more purge, and say which it is.
pub(crate) fn bump_generation(conn: &Connection) -> anyhow::Result<i64> {
    let generation =
        crate::backup::generation(conn)?.checked_add(1).ok_or_else(|| anyhow::anyhow!("purge generation exhausted"))?;
    crate::db::set_meta(conn, "purge_generation", &generation.to_string())?;
    Ok(generation)
}

fn new_run() -> String {
    format!("{:016x}{:016x}", rand::random::<u64>(), rand::random::<u64>())
}

/// Finish what [`PENDING`] records (D-462): an earlier run's files, blobs, audit line and scrub.
/// Every step is idempotent, so a run that stops in the middle is finished by the next one; the
/// key goes last. `None` when there was nothing pending. What deleted held changes left is finished first; if
/// it can't be, the purge is finished all the same, and then this fails.
pub fn finish_pending(cfg: &Config, conn: &Connection) -> anyhow::Result<Option<Pending>> {
    let held = held_change::finish(cfg, conn);
    let finished = finish_purge(cfg, conn)?;
    held?;
    Ok(finished)
}

/// [`finish_pending`] for a backup, which a deleted held change never costs: the snapshot has the tombstone and
/// the audit record, committed together, so nothing is lost with it. The record waits on, and `/admin/health`
/// counts it ([`state`]).
pub fn finish_before_backup(cfg: &Config, conn: &Connection) -> anyhow::Result<()> {
    if let Err(error) = held_change::finish(cfg, conn) {
        tracing::error!(
            error = %format!("{error:#}"),
            "a deleted held change is not in purge.log yet, or its export files are still here; the backup goes on"
        );
    }
    finish_purge(cfg, conn)?;
    Ok(())
}

/// Finish the operator's purge that [`PENDING`] records.
fn finish_purge(cfg: &Config, conn: &Connection) -> anyhow::Result<Option<Pending>> {
    let recorded = read_pending(conn)?;
    let finished = match recorded {
        Some(pending) => {
            tracing::warn!(
                asked = %pending.asked,
                ops = pending.ids.len(),
                "finishing a purge that an earlier run could not complete"
            );
            finish_recorded(cfg, conn, &pending)?;
            Some(pending)
        }
        None => None,
    };
    Ok(finished)
}

/// Write the pending record after a phase, so a retry starts from what is left (round 3 finding 4).
fn save_pending(conn: &Connection, pending: &Pending) -> anyhow::Result<()> {
    crate::db::set_meta(conn, PENDING, &serde_json::to_string(pending)?)
}

/// [`finish_pending`]'s steps for one recorded purge, in the order a crash shrinks:
/// (1) the export bundles and CLI exports of
/// the authors (D-458), (2) the target's upload part files, (3) the stored files nothing needs any
/// more, (4) the audit line, (5) the scrub.
///
/// Each finished phase is cleared from [`PENDING`] before the next one starts, and the key is
/// deleted before the scrub. A retried step must never run again against files that arrived after the purge (a survivor's new upload of
/// the same bytes, a new CLI export). `purge_scrub` is its own durable key that [`finish_if_pending`]
/// retries (round 3 finding 4). One finisher runs at a time ([`crate::blobs::PurgeFinishGuard`],
/// held until the key is deleted); the upload lock is taken only for a file phase with files.
fn finish_recorded(cfg: &Config, conn: &Connection, recorded: &Pending) -> anyhow::Result<()> {
    // One finisher at a time: a second one re-reads the record and finds it gone or advanced, so it
    // never replays a phase another one finished. Its own lock, never the upload lock, so a purge
    // with no file work does not wait for an upload in flight.
    let finisher = crate::blobs::PurgeFinishGuard::exclusive(cfg)?;
    let claimed = read_pending(conn)?.filter(|current| current.run == recorded.run);
    let Some(mut pending) = claimed else {
        return Ok(());
    };
    if !pending.exports_done {
        data_locations::erase_files(cfg, conn, &pending.authors)?;
        pending.exports_done = true;
        save_pending(conn, &pending)?;
    }
    step(2)?;
    // The file phase removes and re-checks stored files, so it runs under the exclusive
    // upload/purge lock (round 5, Astra #4/#5) for every target kind: no upload can start, write
    // a part or rename onto the destination while the one rule and the unlinks run (D1 round 7
    // finding 3). It is taken after the commit - the projections are already rebuilt inside the
    // transaction - only when there are files to re-check, and released before the audit line, so
    // it never spans the scrub, and a purge with no file work never waits for an upload (round 6,
    // Opus 3).
    let file_guard = if pending.uploads.is_empty() && pending.blobs.is_empty() {
        None
    } else {
        Some(crate::blobs::UploadPurgeGuard::exclusive(cfg)?)
    };
    // every hash a live op still names, one pass over the log: the rule below reads this set per
    // candidate instead of scanning the whole log once per file (D1 round 7 finding 9)
    let mut named: Option<std::collections::HashSet<String>> = None;
    // Each upload entry is dropped from `pending.uploads` before the next, like `pending.blobs`
    // below: an error on a later entry must not replay an earlier one whose part was already
    // unlinked (round 5 finding 5).
    while let Some((hash, account, name)) = pending.uploads.first().cloned() {
        if crate::blobs::valid_hash(&hash)
            && !name.is_empty()
            && let Some(dir) = crate::blobs::sharded(&cfg.blob_dir(), &hash).parent().map(std::path::Path::to_path_buf)
        {
            let file = dir.join(&name);
            if name == hash {
                // the shared destination is a stored file: the one "who still needs these bytes"
                // rule decides, never this loop (D-456)
                if decide_live_blob(cfg, conn, &hash, &pending.authors, &mut named)? {
                    pending.deleted.push(hash.clone());
                }
                pending.blobs.retain(|x| x != &hash);
                crate::blobs::cleanup_done(conn, &hash, &account, &file)?;
            } else {
                match std::fs::remove_file(&file) {
                    Ok(()) => crate::blobs::cleanup_done(conn, &hash, &account, &file)?,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        crate::blobs::cleanup_done(conn, &hash, &account, &file)?
                    }
                    Err(e) => tracing::warn!(
                        blob = %hash,
                        error = %e,
                        "purge: an upload's file cannot be removed yet; the expiry sweep retries it"
                    ),
                }
            }
        }
        pending.uploads.remove(0);
        save_pending(conn, &pending)?;
    }
    step(3)?;
    // Each hash is dropped and forgotten from `pending.blobs` before the next: an error on a later
    // hash must not replay an earlier one onto a survivor's post-purge re-upload (round 4 finding 9a).
    while let Some(h) = pending.blobs.first().cloned() {
        if decide_live_blob(cfg, conn, &h, &pending.authors, &mut named)? {
            pending.deleted.push(h.clone());
        }
        pending.blobs.retain(|x| x != &h);
        save_pending(conn, &pending)?;
    }
    step(4)?;
    drop(file_guard);
    log_once(cfg, &pending)?;
    step(5)?;
    // The key goes before the scrub: `purge_scrub` is its own durable key, so a scrub that fails
    // (or a crash in it) is retried by `finish_if_pending` - and the file phases, already cleared
    // from what is left to do, can never replay over a survivor's new upload or export (round 3
    // finding 4).
    conn.execute("DELETE FROM server_meta WHERE key = ?1", [PENDING])?;
    drop(finisher);
    // only when a scrub is still owed (a retry that found the work already scrubbed does not VACUUM
    // the database again)
    if let Some(marker) = ready_scrub_marker(conn)? {
        scrub_database(cfg, conn, Some(&marker))?;
    }
    Ok(())
}

/// Append this purge's audit line unless it is already there. The line's run id is what makes the
/// write idempotent: a crash between the append and the key's removal must not write it twice.
fn log_once(cfg: &Config, pending: &Pending) -> anyhow::Result<()> {
    let line = json!({
        "run": pending.run, "at": pending.at, "asked": pending.asked, "ops": pending.ids,
        "blobs_deleted": pending.deleted,
    });
    append_once(cfg, &[(pending.run.as_str(), line.to_string())])
}

fn log_path(cfg: &Config) -> std::path::PathBuf {
    cfg.server.data_dir.join("purge.log")
}

/// Bring the `purge.log` of one data directory into another, byte for byte, and return what it says.
/// `None`: there is none.
fn copy_log(from: &Config, into: &Config) -> anyhow::Result<Option<String>> {
    use anyhow::Context as _;
    let path = log_path(from);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let mut file = crate::private_fs::create_private_file(&log_path(into))?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// Append the lines `purge.log` does not have, each known by its run id, and wait for the disk: what is
/// recorded in the database for them is dropped next. A line that a crash cut short is no line: it is
/// closed, and the whole one follows it.
fn append_once(cfg: &Config, lines: &[(&str, String)]) -> anyhow::Result<()> {
    let path = log_path(cfg);
    let known = match std::fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let have = String::from_utf8_lossy(known.as_deref().unwrap_or_default());
    let runs: BTreeSet<String> = have
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|l| l["run"].as_str().map(String::from))
        .collect();
    let mut text = String::new();
    for (run, line) in lines.iter().filter(|(run, _)| !runs.contains(*run)) {
        tracing::debug!(run, "purge.log");
        text.push_str(line);
        text.push('\n');
    }
    if !text.is_empty() && !have.is_empty() && !have.ends_with('\n') {
        text.insert(0, '\n');
    }
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
    log.write_all(text.as_bytes())?;
    log.sync_all()?;
    if known.is_none() {
        crate::private_fs::sync_dir(&cfg.server.data_dir)?;
    }
    Ok(())
}

/// The free space a scrub needs, or `None` when it fits: the VACUUM builds a whole new database
/// beside the old one, so about twice its size must be free (D-462). [`purge::run`] asks this
/// before it opens its transaction, and [`scrub`] asks again before it starts, so a purge refuses
/// early instead of committing and then leaving its file work pending for want of space (round 3
/// finding 10).
fn check_scrub_space(cfg: &Config) -> anyhow::Result<()> {
    let bytes = std::fs::metadata(cfg.db_path()).map(|m| m.len()).unwrap_or(0);
    let need = bytes.saturating_mul(2);
    let free = free_space_at(&cfg.server.data_dir);
    if let Some(free) = free
        && free < need
    {
        anyhow::bail!(
            "not enough free disk space to scrub the database after the purge: about {} MB needed, {} MB free \
             on the data directory's volume",
            need / 1_048_576,
            free / 1_048_576
        );
    }
    Ok(())
}

/// The volume's free space, with a test's answer taking precedence so the early refusal can be
/// exercised without filling a disk. Unarmed (the default) it is `disk::free_space`.
fn free_space_at(dir: &std::path::Path) -> Option<u64> {
    if let Some(over) = SCRUB_FREE_OVERRIDE.with(std::cell::Cell::get) {
        return Some(over);
    }
    crate::disk::free_space(dir)
}

thread_local! {
    /// [`free_space_at`]'s answer for this thread while a test arms it (round 3 finding 10).
    static SCRUB_FREE_OVERRIDE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Arm (or disarm with `None`) the free-space answer [`free_space_at`] returns on this thread. The
/// hook is in every build, like [`crashes_after`], because `tests/purge_stores.rs` is an integration
/// test; it does nothing unless a test on this thread arms it.
#[doc(hidden)]
pub fn scrub_free_overrides(free: Option<u64>) {
    SCRUB_FREE_OVERRIDE.with(|f| f.set(free));
}

/// One scrub at a time in a process: `PRAGMA temp_store_directory` is global to every connection.
static SCRUB_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `PRAGMA temp_store` as the last scrub set it (1 = FILE), for the test that the VACUUM's copy of
/// the database is on disk and never in RAM (D-462).
#[doc(hidden)]
pub static SCRUB_TEMP_STORE: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(-1);

#[cfg(test)]
thread_local! {
    static AFTER_VACUUM: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

/// Capture the scrub marker and the absence of file work in one snapshot. The file phase can
/// still delete rows, so only a scrub starting after that phase may clear this marker.
fn ready_scrub_marker(conn: &Connection) -> anyhow::Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT value FROM server_meta WHERE key = ?1
             AND NOT EXISTS (SELECT 1 FROM server_meta WHERE key = ?2)",
            params![SCRUB, PENDING],
            |r| r.get(0),
        )
        .optional()?)
}

/// Rewrite the database file whole (`VACUUM`) and fold its WAL back in and empty it, so the
/// bytes of what a purge erased are in no free page, no freed cell and no old WAL frame (D-457).
/// Measured cost: docs/NOTES.md "Purge scrub". False when a reader kept old pages in use for
/// longer than it waits; the key stays set and the server's next start scrubs again.
pub fn scrub(cfg: &Config, conn: &Connection) -> anyhow::Result<bool> {
    let marker = ready_scrub_marker(conn)?;
    scrub_database(cfg, conn, marker.as_deref())
}

/// [`scrub`] if a committed purge or a deleted held change still waits for one, and nothing is left to do
/// before it. A backup asks this first: the deletions of a day are scrubbed once.
pub fn scrub_if_owed(cfg: &Config, conn: &Connection) -> anyhow::Result<()> {
    if let Some(marker) = ready_scrub_marker(conn)?
        && !scrub_database(cfg, conn, Some(&marker))?
    {
        tracing::warn!("the database file is not scrubbed yet: a reader kept old pages in use");
    }
    Ok(())
}

fn scrub_database(cfg: &Config, conn: &Connection, marker: Option<&str>) -> anyhow::Result<bool> {
    // The VACUUM builds the new file in a temporary database: on disk, never in RAM (D-462), and
    // it needs about the database's own size free. Both were the OOM kill that left a purge
    // half-done and then stopped the server from starting (round 2 H3).
    check_scrub_space(cfg)?;
    let previous = conn.query_row("PRAGMA temp_store", [], |r| r.get::<_, i64>(0)).optional()?.unwrap_or(0);
    // SQLite's temp directory is one global: two scrubs in one process (tests run in parallel)
    // must not point each other at a directory that is about to go.
    let _one_at_a_time = SCRUB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // (read under the lock: before it, this is the directory of a scrub under way)
    let previous_dir: String = conn
        .query_row("PRAGMA temp_store_directory", [], |r| r.get::<_, Option<String>>(0))
        .optional()?
        .flatten()
        .unwrap_or_default();
    let result = (|| -> anyhow::Result<bool> {
        conn.execute_batch("PRAGMA temp_store = FILE;")?;
        // the directory is deprecated and process-global: refusing to set it (a path SQLite will
        // not take) must not stop the VACUUM, which then uses the default temp location
        if let Err(error) = conn.execute_batch(&format!(
            "PRAGMA temp_store_directory = '{}';",
            cfg.server.data_dir.display().to_string().replace('\'', "''")
        )) {
            tracing::warn!(error = %error, "could not point SQLite's temp directory at the data directory");
        }
        // recorded for the test that the whole database is built on disk, never in RAM (D-462)
        SCRUB_TEMP_STORE.store(
            conn.query_row("PRAGMA temp_store", [], |r| r.get::<_, i64>(0)).unwrap_or(-1),
            std::sync::atomic::Ordering::Relaxed,
        );
        conn.execute_batch("VACUUM")?;
        #[cfg(test)]
        if let Some(after_vacuum) = AFTER_VACUUM.with(std::cell::RefCell::take) {
            after_vacuum();
        }
        let started = std::time::Instant::now();
        loop {
            let (busy, log, done): (i64, i64, i64) =
                conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            if busy == 0 && log == done {
                // A later purge can commit after VACUUM and have its WAL checkpointed here.
                // Compare and delete in one SQLite write so its marker survives either way.
                if let Some(marker) = marker {
                    conn.execute("DELETE FROM server_meta WHERE key = ?1 AND value = ?2", params![SCRUB, marker])?;
                }
                return Ok(true);
            }
            if started.elapsed() > std::time::Duration::from_secs(30) {
                return Ok(false);
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    })();
    // Whatever happened, the connection goes back to the server's settings. `temp_store` is this
    // connection's own and is restored on every path (a leaked FILE silently sends every later
    // sort to disk); the deprecated process-global temp directory is best effort - the previous
    // value can name a directory that has gone since (round 3 finding 10).
    if let Err(error) = conn.execute_batch(&format!("PRAGMA temp_store = {previous};")) {
        tracing::warn!(error = %error, "could not put SQLite's temp_store back after the scrub");
    }
    if (previous_dir.is_empty() || std::path::Path::new(&previous_dir).is_dir())
        && let Err(error) =
            conn.execute_batch(&format!("PRAGMA temp_store_directory = '{}';", previous_dir.replace('\'', "''")))
    {
        tracing::warn!(error = %error, "could not put SQLite's temp directory back after the scrub");
    }
    result
}

/// At start (and from the CLI before it decides there is nothing to purge): finish a purge an
/// earlier run could not, or the scrub of one whose readers kept old pages (D-462). A failure
/// here is logged and left for the next attempt: it must never keep the server from starting
/// (round 2 H3 - a systemd restart loop over a nearly full disk is not an answer).
pub fn finish_if_pending(cfg: &Config, conn: &Connection) {
    let held = held_change::finish(cfg, conn);
    let purge = (|| -> anyhow::Result<()> {
        if pending(conn)? {
            tracing::warn!(
                "finishing a purge that a stop, a crash or a failure cut short after its commit (this may rewrite the whole database)"
            );
            finish_purge(cfg, conn)?;
            return Ok(());
        }
        if let Some(marker) = ready_scrub_marker(conn)? {
            tracing::warn!(
                "finishing a purge's scrub of the database file (VACUUM: this rewrites the whole database and can take a minute per GB)"
            );
            scrub_database(cfg, conn, Some(&marker))?;
        }
        Ok(())
    })();
    // neither keeps the other from being done
    let failed: Vec<String> = [held, purge].into_iter().filter_map(|r| r.err()).map(|e| e.to_string()).collect();
    match failed.join("; ") {
        none if none.is_empty() => {
            let _ = crate::db::set_meta(conn, "purge_last_error", "");
        }
        error => {
            tracing::error!(
                error = %error,
                "a purge's remaining work could not finish; the server serves anyway, /admin/health shows it, \
                 and the next purge or start tries again"
            );
            let _ = crate::db::set_meta(conn, "purge_last_error", &error);
        }
    }
}

/// What `/admin/health` shows about a purge's remaining work (D-462).
pub fn state(conn: &Connection) -> anyhow::Result<Value> {
    Ok(json!({
        "scrub_pending": crate::db::meta(conn, SCRUB)?.is_some(),
        "held_erases_unlogged": held_change::unlogged(conn)?.len(),
        "pending": read_pending(conn)?.map(|p| json!({
            "asked": p.asked, "at": p.at, "ops": p.ids.len(),
            "files": p.blobs.len(), "uploads": p.uploads.len(),
        })),
        "last_error": crate::db::meta(conn, "purge_last_error")?.filter(|e| !e.is_empty()),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(std::path::PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn data_dir(name: &str) -> (TempDir, Config) {
        let dir = TempDir(std::env::temp_dir().join(format!("chorus-{name}-{:016x}", rand::random::<u64>())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let mut cfg = Config::default();
        cfg.server.data_dir = dir.0.clone();
        let mut conn = crate::db::open(&cfg.db_path()).unwrap();
        crate::db::migrate(&mut conn).unwrap();
        (dir, cfg)
    }

    /// Finish `record` on another thread and its own connection, as a second process would.
    fn finish_elsewhere(
        cfg: &Config,
        record: Pending,
        contended: Option<std::sync::mpsc::Sender<()>>,
    ) -> std::sync::mpsc::Receiver<anyhow::Result<()>> {
        let (done, finished) = std::sync::mpsc::channel();
        let cfg = cfg.clone();
        std::thread::spawn(move || {
            let conn = crate::db::open(&cfg.db_path()).unwrap();
            crate::blobs::PURGE_FINISH_CONTENDED.with(|probe| probe.set(contended));
            done.send(finish_recorded(&cfg, &conn, &record)).unwrap();
        });
        finished
    }

    /// Two finishers of one record are serialized by their own lock, and the one that comes second
    /// re-reads the record: once the first has cleared it, no phase runs again (no second audit line).
    #[test]
    fn a_second_finisher_does_not_replay_a_cleared_record() {
        let (_dir, cfg) = data_dir("purge-two-finishers");
        let conn = crate::db::open(&cfg.db_path()).unwrap();
        let stale = Pending {
            run: "first".into(),
            blobs: vec![format!("{:064x}", 1u32)],
            deleted: vec![format!("{:064x}", 2u32)],
            exports_done: true,
            ..Pending::default()
        };
        save_pending(&conn, &stale).unwrap();

        // The first finisher is mid-way: it holds the finisher lock. The second, holding the same
        // record, waits for it.
        let first = crate::blobs::PurgeFinishGuard::exclusive(&cfg).unwrap();
        let (contended, probe) = std::sync::mpsc::channel();
        let second = finish_elsewhere(&cfg, stale, Some(contended));
        probe
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the second finisher's lock attempt must contend with the first");
        // The first finishes: the record is gone.
        conn.execute("DELETE FROM server_meta WHERE key = ?1", [PENDING]).unwrap();
        drop(first);

        second.recv_timeout(std::time::Duration::from_secs(30)).expect("the second finisher proceeds").unwrap();
        assert!(!cfg.server.data_dir.join("purge.log").exists(), "the cleared record's phases did not run again");
    }

    /// The finisher lock is not the upload lock: a record with no file work is finished while an
    /// upload holds the shared upload lock.
    #[test]
    fn a_finisher_with_no_file_work_does_not_wait_for_an_upload() {
        let (_dir, cfg) = data_dir("purge-finish-no-files");
        let conn = crate::db::open(&cfg.db_path()).unwrap();
        let deleted = format!("{:064x}", 3u32);
        let record = Pending { run: "only".into(), deleted: vec![deleted], exports_done: true, ..Pending::default() };
        save_pending(&conn, &record).unwrap();

        let _upload = crate::blobs::UploadPurgeGuard::shared(&cfg).unwrap();
        finish_elsewhere(&cfg, record, None)
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("a finisher with no file work must not wait for an upload's lock")
            .unwrap();
        assert!(!pending(&conn).unwrap(), "the record is finished");
    }

    /// SQLite's temp directory belongs to the process. A scrub that waits for another one must not take that
    /// one's directory for what was set before, and leave it set when both are done: it may be gone by then.
    #[test]
    fn a_waiting_scrub_does_not_leave_the_first_ones_temp_directory_set() {
        let ((_one, first), (_two, second)) = (data_dir("purge-scrub-one"), data_dir("purge-scrub-two"));
        let conn = crate::db::open(&first.db_path()).unwrap();
        let (done, waiting) = std::sync::mpsc::channel();
        AFTER_VACUUM.with(|hook| {
            hook.replace(Some(Box::new(move || {
                std::thread::spawn(move || {
                    let conn = crate::db::open(&second.db_path()).unwrap();
                    done.send(scrub(&second, &conn).unwrap()).unwrap();
                });
                // time to come as far as the lock
                std::thread::sleep(std::time::Duration::from_millis(500));
            })));
        });
        assert!(scrub(&first, &conn).unwrap());
        assert!(waiting.recv_timeout(std::time::Duration::from_secs(60)).unwrap());
        let _one_at_a_time = SCRUB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let left: Option<String> =
            conn.query_row("PRAGMA temp_store_directory", [], |r| r.get(0)).optional().unwrap().flatten();
        assert_ne!(left, Some(first.server.data_dir.display().to_string()));
    }

    #[test]
    fn a_scrub_leaves_a_purge_committed_after_vacuum_for_recovery() {
        const ERASED: &str = "the second purge's private text";
        let (_dir, cfg) = data_dir("purge-scrub-race");
        let mut first = crate::db::open(&cfg.db_path()).unwrap();
        for (id, text) in [("first", "first purged text"), ("second", ERASED), ("keep", "keep this text")] {
            first
                .execute(
                    "INSERT INTO op(id,scope,kind,payload,hlc,account_id,device_id,occurred_at,device_at,
                                    tz_offset_min,received_at)
                     VALUES (?1,'account:owner','noop',?2,'0:0:0','owner','owner',0,0,0,0)",
                    params![id, json!({"text": text.repeat(512)}).to_string()],
                )
                .unwrap();
        }
        let other_cfg = cfg.clone();
        AFTER_VACUUM.with(|hook| {
            hook.replace(Some(Box::new(move || {
                let mut second = crate::db::open(&other_cfg.db_path()).unwrap();
                second.execute_batch("PRAGMA secure_delete = OFF").unwrap();
                crashes_after(1);
                let err = run(&other_cfg, &mut second, &Target::Op("second".into()), "second").unwrap_err();
                assert_eq!(err.to_string(), "purge test: stopped after step 1");
                assert_eq!(crate::db::meta(&second, SCRUB).unwrap().as_deref(), Some("generation:2"));
                assert!(ready_scrub_marker(&second).unwrap().is_none(), "the second file phase is still pending");
            })));
        });
        run(&cfg, &mut first, &Target::Op("first".into()), "first").unwrap();
        assert_eq!(crate::db::meta(&first, SCRUB).unwrap().as_deref(), Some("generation:2"));
        let db_path = cfg.db_path();
        let has_erased_bytes = |bytes: &[u8]| bytes.windows(ERASED.len()).any(|window| window == ERASED.as_bytes());
        assert!(
            has_erased_bytes(&std::fs::read(&db_path).unwrap()),
            "the first scrub checkpointed the second purge without scrubbing it"
        );
        drop(first);

        let recovery = crate::db::open(&db_path).unwrap();
        finish_if_pending(&cfg, &recovery);
        assert!(!pending(&recovery).unwrap());
        assert!(crate::db::meta(&recovery, SCRUB).unwrap().is_none());
        assert!(!has_erased_bytes(&std::fs::read(&db_path).unwrap()));
        let wal = db_path.with_extension("db-wal");
        if wal.try_exists().unwrap() {
            assert!(!has_erased_bytes(&std::fs::read(wal).unwrap()));
        }
        let kept: String =
            recovery.query_row("SELECT payload FROM op WHERE id = 'keep'", [], |row| row.get(0)).unwrap();
        assert_eq!(kept, json!({"text": "keep this text".repeat(512)}).to_string());
    }
}
