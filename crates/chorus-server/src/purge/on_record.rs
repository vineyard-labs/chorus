//! The held changes a restored server knows to be deleted for good, although its backup is from before that
//! (I2a2c step 9; IDENTITY §8.7, OPS §4). A change a person deleted must not come back by itself: not with the
//! backup, and not from a device that still has it.
//!
//! The server's **durable record** of a deletion is its line in `purge.log`, or the record that waits in the
//! database for that line ([`super::held_change`]). It names ids and seqs, never what a change said. A restore
//! is given the data directory it replaces and reads that record once ([`replay`]), before the new database
//! is served:
//! - a change the backup has is judged again, on the backup's own log, and deleted as a push would;
//! - one the backup has not seen goes on the **deny-list**, one key of `server_meta` for each op ([`deny_key`]);
//! - where the record does not fit the backup, the content is kept, and the operator is told so ([`Replayed`]).
//!
//! From then on [`deleted_on_record`] is the one answer to "was this deleted here, though the log doesn't have
//! it" (D-443), and [`as_recorded`] the one way such an op is stored: as its tombstone, whoever sends it.

use std::collections::BTreeMap;
use std::path::Path;

use chorus_core::op::{self, Op};
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;

use super::held_change::{HeldErase, erase_never_applied_held_op, unlogged};
use crate::config::Config;
use crate::ingest::PushErases;

/// The deny-list: `server_meta` key of an op that was deleted for good after the backup was taken and that
/// the log does not have. Its value is the account.
fn deny_key(op: &str) -> String {
    format!("held_erase_deny:{op}")
}

/// Whether the op `id` of `scope`, which the log does not have, is a change that its account deleted for good.
pub(crate) fn deleted_on_record(conn: &Connection, scope: &str, id: &str) -> anyhow::Result<bool> {
    let Some(account) = scope.strip_prefix("account:") else { return Ok(false) };
    Ok(crate::db::meta(conn, &deny_key(id))?.is_some_and(|owner| owner == account))
}

/// If `o`, which is about to be stored, was deleted for good: it is its tombstone from here on. True then.
pub(crate) fn as_recorded(conn: &Connection, o: &mut Op) -> anyhow::Result<bool> {
    let deleted = deleted_on_record(conn, &o.scope, &o.id)?;
    if deleted {
        o.payload = op::held_erased_payload();
    }
    Ok(deleted)
}

/// What a restore did about the changes that were deleted for good after its backup was taken.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Replayed {
    pub log: Log,
    /// Deleted from the restored copy.
    pub deleted: Vec<String>,
    /// Not in the restored copy, and not taken back from a device either.
    pub denied: Vec<String>,
    /// Kept or free to come back, and why, though a line names them.
    pub kept: BTreeMap<String, String>,
    /// Lines that are none: cut short by a crash, or damaged.
    pub unreadable: usize,
}

/// The `purge.log` of the data directory that is replaced.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Log {
    /// The operator named no such directory.
    #[default]
    NotGiven,
    Missing,
    Read,
}

impl Replayed {
    /// What the operator is told, a line each. Op ids only.
    pub fn report(&self) -> Vec<String> {
        let mut out = Vec::new();
        let may = "a held change that somebody deleted for good after this backup was taken may be back";
        match self.log {
            Log::NotGiven => out.push(format!(
                "warning: no --old-data was given: {may}. If the data directory this replaces still exists, \
                 restore again into another directory with --old-data <that directory>"
            )),
            Log::Missing => out.push(format!("warning: the old data directory has no purge.log: {may}")),
            Log::Read => {}
        }
        if self.unreadable > 0 {
            out.push(format!("warning: {} damaged line(s) in purge.log were passed over: {may}", self.unreadable));
        }
        if !self.deleted.is_empty() {
            out.push(format!("deleted for good again: {}", self.deleted.join(", ")));
        }
        if !self.denied.is_empty() {
            out.push(format!("deleted for good, and not taken back from a device: {}", self.denied.join(", ")));
        }
        for (op, why) in &self.kept {
            out.push(format!("warning: {op} was deleted for good once, but its content is kept: {why}"));
        }
        out
    }
}

/// The part of a `purge.log` line that this reads ([`HeldErase::line`]).
#[derive(Deserialize)]
struct Line {
    run: String,
    at: i64,
    ops: Vec<String>,
    held_change: Named,
}

#[derive(Deserialize)]
struct Named {
    account: String,
    seq: i64,
    group: Vec<i64>,
    instance_id: Option<String>,
    branch_id: String,
}

/// The deletions the log's text names, and how many lines are damaged. Another purge's line is passed over.
fn read(text: &str) -> (Vec<HeldErase>, usize) {
    let (mut found, mut unreadable) = (Vec::new(), 0);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            unreadable += 1;
            continue;
        };
        if value.get("held_change").is_none() {
            continue;
        }
        match serde_json::from_value::<Line>(value) {
            Ok(Line { run, at, ops, held_change: h }) if ops.len() == 1 => found.extend(ops.into_iter().map(|op| {
                let (account, group) = (h.account.clone(), h.group.clone());
                let (instance_id, branch_id) = (h.instance_id.clone(), h.branch_id.clone());
                HeldErase {
                    run: run.clone(),
                    at,
                    account,
                    op,
                    seq: h.seq,
                    group,
                    instance_id,
                    branch_id,
                    durable: true,
                }
            })),
            _ => unreadable += 1,
        }
    }
    (found, unreadable)
}

/// The database that is replaced, if it can still be read: it may be why there is a restore.
struct Old {
    conn: Connection,
    /// The deletions its `purge.log` may not have yet.
    unlogged: Vec<HeldErase>,
}

impl Old {
    fn open(cfg: &Config) -> Option<Old> {
        let conn = Connection::open_with_flags(cfg.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
        let unlogged = unlogged(&conn).ok()?;
        Some(Old { conn, unlogged })
    }

    /// Whether it has the content of a change that a line says was deleted: the database is older than the log.
    fn still_has(&self, op: &str) -> bool {
        matches!(crate::oplog::by_id(&self.conn, op), Ok(Some(o)) if !op::is_purged(&o.payload))
    }
}

/// Read the record of the data directory `old`, which `conn`'s restored database is to replace, and do again
/// what it says. The log goes on in the new directory `into`, with every line it had. Called before the restore
/// moves the erase fence: each change is judged as it was when it was deleted.
pub(crate) fn replay(conn: &Connection, old: &Path, into: &Path) -> anyhow::Result<Replayed> {
    let dir = |path: &Path| {
        let mut cfg = Config::default();
        cfg.server.data_dir = path.to_path_buf();
        cfg
    };
    let (old, into) = (dir(old), dir(into));
    let database = Old::open(&old);
    let text = super::copy_log(&old, &into)?;
    let mut out = Replayed { log: if text.is_some() { Log::Read } else { Log::Missing }, ..Default::default() };
    let (mut records, unreadable) = read(text.as_deref().unwrap_or_default());
    out.unreadable = unreadable;
    // the lines that were still to be written, now (one that is there is not written twice, and is settled below)
    let late: Vec<HeldErase> = database.iter().flat_map(|d| &d.unlogged).cloned().collect();
    if !late.is_empty() {
        let lines: Vec<(&str, String)> = late.iter().map(|r| (r.run.as_str(), r.line())).collect();
        super::append_once(&into, &lines)?;
        records.extend(late);
    }

    let here = Here {
        instance: crate::backup::instance(conn)?,
        branch: crate::backup::branch(conn)?,
        top: conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM op", [], |r| r.get(0))?,
    };
    // the whole log of an account is read once for all of its changes
    records.sort_by(|a, b| (&a.account, a.group.iter().max()).cmp(&(&b.account, b.group.iter().max())));
    for of_account in records.chunk_by(|a, b| a.account == b.account) {
        let mut push = PushErases::default();
        for record in of_account {
            if settled(conn, record)? {
                continue;
            }
            match again(conn, record, &here, database.as_ref(), &push)? {
                Ok(Done::Deleted) => out.deleted.push(record.op.clone()),
                Ok(Done::Denied) => out.denied.push(record.op.clone()),
                Err(why) => {
                    out.kept.insert(record.op.clone(), why);
                    // (what a deletion that failed was counted for)
                    push = PushErases::default();
                }
            }
        }
    }
    // a change may have a line that does not fit and one that does
    let done = |op: &String| out.deleted.contains(op) || out.denied.contains(op);
    let fit: Vec<String> = out.kept.keys().filter(|op| done(op)).cloned().collect();
    for op in fit {
        out.kept.remove(&op);
    }
    Ok(out)
}

/// The restored database: which history it is a copy of, and how far.
struct Here {
    instance: Option<String>,
    branch: String,
    top: i64,
}

enum Done {
    Deleted,
    Denied,
}

/// Whether the restored database has nothing left of the change: the backup is from after the deletion.
fn settled(conn: &Connection, record: &HeldErase) -> anyhow::Result<bool> {
    let scope = format!("account:{}", record.account);
    match crate::oplog::by_id(conn, &record.op)? {
        Some(o) => Ok(o.scope == scope && op::is_purged(&o.payload)),
        None => deleted_on_record(conn, &scope, &record.op),
    }
}

/// Delete the change of `record` again, or say why not. Losing nothing wins: whatever does not fit is a no.
fn again(
    conn: &Connection,
    record: &HeldErase,
    here: &Here,
    old: Option<&Old>,
    push: &PushErases,
) -> anyhow::Result<Result<Done, String>> {
    let no = |why: &str| Ok(Err(why.to_string()));
    if here.instance.is_none() || record.instance_id != here.instance {
        return no("it was deleted on another server");
    }
    if record.branch_id != here.branch {
        return no("it was deleted in another history of this server, after another restore");
    }
    if record.group.iter().min().is_none_or(|first| *first <= here.top) {
        return no("the backup is from after the deletion and has the change: the log and the backup disagree");
    }
    if old.is_some_and(|old| old.still_has(&record.op)) {
        return no("the database that is replaced had it: it is older than the log");
    }
    let Some(change) = crate::oplog::by_id(conn, &record.op)? else {
        if record.seq <= here.top {
            return no("the backup should have it and has not: the log and the backup disagree");
        }
        crate::db::set_meta(conn, &deny_key(&record.op), &record.account)?;
        return Ok(Ok(Done::Denied));
    };
    if change.seq != Some(record.seq) || change.scope != format!("account:{}", record.account) {
        return no("the backup has another change under this id");
    }
    let admitted = match crate::ingest::admit_on_record(conn, &record.account, &change, push)? {
        Ok(admitted) => admitted,
        Err(why) => return Ok(Err(why)),
    };
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    match erase_never_applied_held_op(&tx, &admitted) {
        Ok(()) => tx.commit()?,
        Err(e) if e.chain().any(|c| c.is::<rusqlite::Error>()) => return Err(e),
        Err(e) => return Ok(Err(format!("{e:#}"))),
    }
    Ok(Ok(Done::Deleted))
}
