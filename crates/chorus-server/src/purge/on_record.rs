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
//! The log is not taken at its word that it is whole: the database it is beside is asked what was deleted there
//! ([`Old`]), and what the log lacks is named. So nothing told means that both agree.
//!
//! From then on [`deleted_on_record`] is the one answer to "was this deleted here, though the log doesn't have
//! it" (D-443), and [`as_recorded`] the one way such an op is stored: as its tombstone, whoever sends it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use chorus_core::op::{self, Op};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use super::held_change::{ASKED, HeldErase, erase_never_applied_held_op, unlogged};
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

/// If `o`, which `account` sends and which is about to be stored, was deleted for good: it is its tombstone from
/// here on. True then. Asked of the sender's own account only: the answers to a push must not tell another one what
/// is on record.
pub(crate) fn as_recorded(conn: &Connection, account: &str, o: &mut Op) -> anyhow::Result<bool> {
    let own = o.scope.strip_prefix("account:") == Some(account);
    let deleted = own && deleted_on_record(conn, &o.scope, &o.id)?;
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
    /// Why nobody can tell whether the log is whole: the database it is beside can't be compared with it.
    pub unchecked: Option<String>,
    /// Deleted for good in the replaced database, and neither in the restored copy nor named by a line.
    pub uncovered: BTreeSet<String>,
    /// The operator's own purges that the restored copy does not have, by run: they are not done again.
    pub operator: Vec<String>,
    /// Those of them that were not finished where they began: the log has an [`Unfinished`] record of each.
    pub unfinished: Vec<String>,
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
        if let Some(why) = &self.unchecked {
            out.push(format!("warning: nobody can tell whether the old purge.log is whole ({why}): {may}"));
        }
        if !self.uncovered.is_empty() {
            out.push(format!(
                "warning: deleted for good in the database that is replaced, but not named by its purge.log, so what \
                 the backup or a device has of them is not deleted: {}",
                self.uncovered.iter().map(String::as_str).collect::<Vec<_>>().join(", ")
            ));
        }
        if !self.operator.is_empty() {
            out.push(format!(
                "warning: {} of the operator's own purges are not in this backup and were not done again. Look them up \
                 in purge.log and purge again what must go: {}",
                self.operator.len(),
                self.operator.join(", ")
            ));
        }
        if !self.unfinished.is_empty() {
            out.push(format!(
                "warning: of these, never known to be finished: {}. Its line in purge.log has \"unfinished_run\", and \
                 what it was to delete",
                self.unfinished.join(", ")
            ));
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

/// An operator's own purge in the log ([`super::log_once`]). Lines from before runs had ids have none.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Purge {
    run: Option<String>,
    at: i64,
    asked: String,
    ops: Vec<String>,
    #[serde(default, rename = "blobs_deleted")]
    _blobs: Vec<String>,
}

/// An operator's own purge that was not finished in the data a restore replaced, so that no line said so. The restore
/// writes this one, or the next restore would know nothing of it. It has names of its own: nothing takes it for a
/// purge that was done. If that is finished later, its own line follows.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Unfinished {
    unfinished_run: String,
    at: i64,
    to_purge: Vec<String>,
}

/// What the log's text says.
#[derive(Default)]
struct Lines {
    held: Vec<HeldErase>,
    unfinished: Vec<Unfinished>,
    operator: Vec<Purge>,
    /// The lines that are none of these, exactly as they are written.
    unreadable: usize,
}

fn read(text: &str) -> Lines {
    let mut out = Lines::default();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let line = serde_json::from_str::<serde_json::Value>(line).unwrap_or_default();
        if let Some(held) = HeldErase::of_line(&line) {
            out.held.push(held);
            continue;
        }
        if let Ok(purge) = Unfinished::deserialize(&line) {
            out.unfinished.push(purge);
            continue;
        }
        match serde_json::from_value::<Purge>(line) {
            Ok(purge) if purge.asked != ASKED => out.operator.push(purge),
            _ => out.unreadable += 1,
        }
    }
    out
}

/// The database that is replaced, if it can still be read: it may be why there is a restore.
struct Old {
    conn: Connection,
    /// The deletions its `purge.log` may not have yet, and the operator's purge that is not finished.
    unlogged: Vec<HeldErase>,
    pending: Option<super::Pending>,
    /// Every change that was deleted for good there: (op, scope).
    deleted: Vec<(String, String)>,
    /// Why that says nothing, or not all, about the log.
    unsure: Option<String>,
}

impl Old {
    fn open(cfg: &Config, here: &Here) -> anyhow::Result<Old> {
        let conn = Connection::open_with_flags(cfg.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let instance = crate::backup::instance(&conn)?;
        let mut old = Old { conn, unlogged: Vec::new(), pending: None, deleted: Vec::new(), unsure: None };
        let mut unsure = Vec::new();
        match unlogged(&old.conn) {
            Ok(waiting) => old.unlogged = waiting,
            Err(_) => unsure.push("its database's list of the lines still to be written can't be read"),
        }
        if instance.is_none() || instance != here.instance {
            unsure.push("the database beside it is not this server's");
        } else {
            match super::read_pending(&old.conn) {
                Ok(pending) => old.pending = pending,
                Err(_) => unsure.push("its database's record of an unfinished purge can't be read"),
            }
            match deleted_there(&old.conn) {
                Ok(deleted) => old.deleted = deleted,
                Err(_) => unsure.push("the database beside it can't be read"),
            }
        }
        old.unsure = (!unsure.is_empty()).then(|| unsure.join("; "));
        Ok(old)
    }

    /// Whether it has the content of a change that a line says was deleted: the database is older than the log.
    fn still_has(&self, op: &str) -> anyhow::Result<bool> {
        Ok(crate::oplog::by_id(&self.conn, op)?.is_some_and(|o| !op::is_purged(&o.payload)))
    }
}

/// Every change that `conn`'s database says was deleted for good, by its tombstone or on the deny-list.
fn deleted_there(conn: &Connection) -> anyhow::Result<Vec<(String, String)>> {
    let mut st = conn.prepare(&format!(
        "SELECT o.id, o.scope, o.payload FROM op o WHERE {}",
        crate::data_locations::is_purged_sql("o")
    ))?;
    let mut out = Vec::new();
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        if op::is_held_erased(&serde_json::from_str(&r.get::<_, String>(2)?)?) {
            out.push((r.get(0)?, r.get(1)?));
        }
    }
    let mut st = conn.prepare("SELECT substr(key, ?1), 'account:' || value FROM server_meta WHERE key GLOB ?2")?;
    let listed = st.query_map((deny_key("").len() as i64 + 1, deny_key("*")), |r| Ok((r.get(0)?, r.get(1)?)))?;
    for one in listed {
        out.push(one?);
    }
    Ok(out)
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
    let here = Here {
        instance: crate::backup::instance(conn)?,
        branch: crate::backup::branch(conn)?,
        top: conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM op", [], |r| r.get(0))?,
    };
    let database = Old::open(&old, &here);
    let text = super::copy_log(&old, &into)?;
    let mut out = Replayed { log: if text.is_some() { Log::Read } else { Log::Missing }, ..Default::default() };
    out.unchecked = match &database {
        Ok(old) => old.unsure.clone(),
        Err(_) => Some("there is no database beside it that can be read".into()),
    };
    let database = database.ok();
    let Lines { held: mut records, mut unfinished, operator, unreadable } = read(text.as_deref().unwrap_or_default());
    out.unreadable = unreadable;
    // the lines that were still to be written, now (one that is there is not written twice, and is settled below)
    let late: Vec<HeldErase> = database.iter().flat_map(|d| &d.unlogged).cloned().collect();
    if !late.is_empty() {
        super::append_once(&into, &late.iter().map(HeldErase::line).collect::<Vec<_>>())?;
        records.extend(late);
    }

    // (one that has its line only was not forgotten yet)
    let has_line = |run: &str| operator.iter().any(|p| p.run.as_deref() == Some(run));
    if let Some(p) = database.as_ref().and_then(|d| d.pending.as_ref()).filter(|p| !has_line(&p.run)) {
        let record = Unfinished { unfinished_run: p.run.clone(), at: p.at, to_purge: p.ids.clone() };
        super::append_once(&into, &[serde_json::to_string(&record)?])?;
        unfinished.push(record);
    }

    // the whole log of an account is read once for all of its changes
    records.sort_by(|a, b| (&a.account, a.group.iter().max()).cmp(&(&b.account, b.group.iter().max())));
    for of_account in records.chunk_by(|a, b| a.account == b.account) {
        let mut push = PushErases::default();
        for record in of_account {
            if settled(conn, &format!("account:{}", record.account), &record.op)? {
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

    // what was deleted there and is not here, though no line says so
    for (op, scope) in database.iter().flat_map(|d| &d.deleted) {
        if !out.kept.contains_key(op) && !settled(conn, scope, op)? {
            out.uncovered.insert(op.clone());
        }
    }
    let done = operator.into_iter().map(|p| (p.run.unwrap_or_else(|| format!("at {}", p.at)), p.ops, false));
    let not_done = unfinished.into_iter().map(|p| (p.unfinished_run, p.to_purge, true));
    for (run, ops, unfinished) in done.chain(not_done) {
        // (one that was finished later has both lines)
        if !out.operator.contains(&run) && !all_purged(conn, &ops)? {
            if unfinished {
                out.unfinished.push(run.clone());
            }
            out.operator.push(run);
        }
    }
    Ok(out)
}

/// Whether the restored database has each of `ops` as a purge left it.
fn all_purged(conn: &Connection, ops: &[String]) -> anyhow::Result<bool> {
    for op in ops {
        if !crate::oplog::by_id(conn, op)?.is_some_and(|o| op::is_purged(&o.payload)) {
            return Ok(false);
        }
    }
    Ok(true)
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

/// Whether the restored database has nothing of the change `id` and takes none back: the backup is from after the
/// deletion, or it was done again.
fn settled(conn: &Connection, scope: &str, id: &str) -> anyhow::Result<bool> {
    match crate::oplog::by_id(conn, id)? {
        Some(o) => Ok(o.scope == scope && op::is_purged(&o.payload)),
        None => deleted_on_record(conn, scope, id),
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
    match old.map(|old| old.still_has(&record.op)) {
        Some(Ok(true)) => return no("the database that is replaced had it: it is older than the log"),
        Some(Err(_)) => return no("the database that is replaced can't be asked whether it had it"),
        Some(Ok(false)) | None => {}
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
