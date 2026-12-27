//! "Delete forever" of a held change that never applied (D-262, IDENTITY §8.7): what the purge does inside
//! the transaction that takes the decision, and what is left for after its commit.
//!
//! Inside ([`erase_never_applied_held_op`]): the marked tombstone, the derived copies the data-location
//! registry names for it, the ledger signed again without it, and an **audit record** in `server_meta`
//! ([`AUDIT`]). They are committed together or not at all.
//!
//! After ([`Unlogged`]): the account's export files go, the record goes into `purge.log`, and only then out of
//! the database. The push does it at once; if it is cut short, the next deletion, a purge, a backup or the
//! next start does. Any number of records may wait: none keeps another change from being deleted, unlike
//! an operator's purge ([`super::pending`]). Rewriting the database file, so that its free pages keep nothing,
//! waits longest: the next backup does it first, once for all of them.

use rusqlite::{Connection, OptionalExtension as _};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use super::{SCRUB, blobs_of, bump_generation, step};
use crate::config::Config;
use crate::data_locations::{self, TargetKind};

/// `server_meta` key: the deletions `purge.log` does not have yet, oldest first (JSON; ids and seqs only).
const AUDIT: &str = "held_erase_audit";

/// What its line in `purge.log` says was asked. No operator's purge says so.
pub(super) const ASKED: &str = "delete a held change for good";

/// One deletion, as `purge.log` keeps it. A restore reads it back ([`super::on_record`]): a snapshot of this
/// `instance_id` and `branch_id` from before `group` was stored must not bring the change back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldErase {
    /// Names this deletion, so that its line is written once.
    pub run: String,
    /// When, by the clock that names a CLI export: read under the write lock.
    pub at: i64,
    pub account: String,
    /// The deleted op and its seq.
    pub op: String,
    pub seq: i64,
    /// The seqs of the decision's ops: one for each reason the change waited.
    pub group: Vec<i64>,
    pub instance_id: Option<String>,
    pub branch_id: String,
    /// The commit that deleted it is on the disk ([`Unlogged::write`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub durable: bool,
}

impl HeldErase {
    pub(crate) fn line(&self) -> String {
        self.as_line().to_string()
    }

    /// The line's `sum` is over the whole record: a restore deletes by it, on nobody's word but the line's, so a
    /// damaged one must not name another change. It is taken of this struct as it is written in the database: a
    /// field that is added later has to be left out of that when it is empty, or the lines before it are lost.
    fn as_line(&self) -> Value {
        let record = serde_json::to_string(&Self { durable: false, ..self.clone() }).unwrap_or_default();
        json!({
            "run": self.run, "at": self.at, "asked": ASKED, "ops": [self.op],
            "held_change": {
                "account": self.account, "seq": self.seq, "group": self.group,
                "instance_id": self.instance_id, "branch_id": self.branch_id,
            },
            "sum": format!("{:x}", Sha256::digest(record)),
        })
    }

    /// The record of a line that is exactly as [`HeldErase::line`] wrote it. `None`: anything else.
    pub(super) fn of_line(line: &Value) -> Option<HeldErase> {
        let mut record = line.get("held_change")?.as_object()?.clone();
        for (key, value) in [("run", line.get("run")), ("at", line.get("at")), ("op", line.get("ops")?.get(0))] {
            record.insert(key.into(), value?.clone());
        }
        let record: HeldErase = serde_json::from_value(Value::Object(record)).ok()?;
        (record.as_line() == *line).then_some(HeldErase { durable: true, ..record })
    }
}

/// The deletions that are not in `purge.log` yet.
pub fn unlogged(conn: &Connection) -> anyhow::Result<Vec<HeldErase>> {
    Ok(crate::db::meta(conn, AUDIT)?.map(|raw| serde_json::from_str(&raw)).transpose()?.unwrap_or_default())
}

fn save(conn: &Connection, records: &[HeldErase]) -> anyhow::Result<()> {
    if records.is_empty() {
        conn.execute("DELETE FROM server_meta WHERE key = ?1", [AUDIT])?;
        return Ok(());
    }
    crate::db::set_meta(conn, AUDIT, &serde_json::to_string(records)?)
}

/// Erase a held change that was never applied, inside the transaction that stores the decision to. Only
/// `ingest::admit_erase_group` makes an [`Admitted`] of what a client sends, so nothing gets here another way. The
/// other maker is a restore's (`ingest::admit_on_record`): the decision is in the server's own log then, not in
/// the restored one, and so is the line of `purge.log`.
///
/// It touches that op and what is derived from it, and asks again what it relies on: the op is the
/// account's, a ledger op, not a tombstone and names no file, and without it every other op is treated as
/// before. If one does not hold, this fails and the decision is refused with it.
///
/// [`Admitted`]: crate::ingest::Admitted
pub(crate) fn erase_never_applied_held_op(conn: &Connection, change: &crate::ingest::Admitted) -> anyhow::Result<()> {
    let (account, id) = (change.account(), change.op_id());
    anyhow::ensure!(!conn.is_autocommit(), "a held change is deleted with the decision to, in one transaction");
    let op = crate::oplog::by_id(conn, id)?.ok_or_else(|| anyhow::anyhow!("no op {id}"))?;
    anyhow::ensure!(
        chorus_core::identity::held::erase_reaches(&op, Some(account)) && !chorus_core::op::is_purged(&op.payload),
        "{id} is no held change of the account"
    );
    anyhow::ensure!(blobs_of(conn, &[id.to_string()])?.is_empty(), "{id} names a file");
    let before = crate::held::before_erase(conn, account, &op)?;
    step(11)?;
    data_locations::select_held(conn, id, account)?;
    let marked = chorus_core::op::held_erased_payload().to_string();
    data_locations::erase_rows(conn, TargetKind::NeverAppliedHeldOp, None, &marked)?;
    step(12)?;
    crate::remap::erase_create(conn, account, id)?;
    crate::accounts::forget_erased_maintainer(conn, account, &op)?;
    let group: Vec<i64> = change.group().iter().map(|id| seq_of(conn, id)).collect::<anyhow::Result<_>>()?;
    let first = match group.iter().min() {
        Some(first) => *first,
        None if change.on_record() => crate::oplog::max_seq(conn, &op.scope)? + 1,
        None => anyhow::bail!("no decision deletes {id}"),
    };
    crate::held::sign_after_erase(conn, account, &op, first, before)?;
    step(13)?;
    crate::digests::drop_scope(conn, &op.scope)?;
    let generation = bump_generation(conn)?;
    crate::db::set_meta(conn, SCRUB, &format!("generation:{generation}"))?;
    if change.on_record() {
        return step(14);
    }
    let mut records = unlogged(conn)?;
    records.push(HeldErase {
        run: super::new_run(),
        at: crate::now_ms(),
        account: account.into(),
        op: id.into(),
        seq: op.seq.unwrap_or_default(),
        group,
        instance_id: crate::backup::instance(conn)?,
        branch_id: crate::backup::branch(conn)?,
        durable: false,
    });
    save(conn, &records)?;
    step(14)
}

fn seq_of(conn: &Connection, id: &str) -> anyhow::Result<i64> {
    let seq = conn.prepare_cached("SELECT seq FROM op WHERE id = ?1")?.query_row([id], |r| r.get(0)).optional()?;
    seq.ok_or_else(|| anyhow::anyhow!("the decision {id} is not stored"))
}

/// Records on their way into `purge.log`, and the lock that lets one finisher at a time write them.
pub(crate) struct Unlogged {
    records: Vec<HeldErase>,
    _one: crate::blobs::PurgeFinishGuard,
}

impl Unlogged {
    /// Take what waits; `None`: nothing does. `wait` for another finisher, or leave the work to it.
    ///
    /// `writer` marks the records as committed for good first. A server commits without waiting for the disk
    /// (WAL, `synchronous = NORMAL`), so a power cut could take back the deletion after its line was
    /// written, and the log would name ops that are not deleted, by seqs that others then get.
    pub(crate) fn take(cfg: &Config, writer: &Connection, wait: bool) -> anyhow::Result<Option<Unlogged>> {
        if unlogged(writer)?.is_empty() {
            return Ok(None);
        }
        let _one = if wait {
            crate::blobs::PurgeFinishGuard::exclusive(cfg)?
        } else {
            match crate::blobs::PurgeFinishGuard::try_exclusive(cfg)? {
                Some(one) => one,
                None => return Ok(None),
            }
        };
        let synchronous: i64 = writer.pragma_query_value(None, "synchronous", |r| r.get(0))?;
        writer.pragma_update(None, "synchronous", "FULL")?;
        let marked = change(writer, |records| records.iter_mut().for_each(|r| r.durable = true));
        writer.pragma_update(None, "synchronous", synchronous)?;
        let records = marked?;
        step(21)?;
        Ok((!records.is_empty()).then_some(Unlogged { records, _one }))
    }

    /// The account's export files from before the deletion, then the lines. Writes nothing to the database, and
    /// can be done again, however much later: what was exported since stays.
    pub(crate) fn write(&self, cfg: &Config, conn: &Connection) -> anyhow::Result<()> {
        let accounts: Vec<(&str, Option<i64>)> =
            self.records.iter().map(|r| (r.account.as_str(), Some(r.at))).collect();
        data_locations::erase_exports(cfg, conn, &accounts)?;
        step(22)?;
        let lines: Vec<String> = self.records.iter().map(HeldErase::line).collect();
        super::append_once(cfg, &lines)?;
        step(23)
    }

    /// The lines are on the disk: the records may go. Those that came meanwhile stay.
    pub(crate) fn clear(self, writer: &Connection) -> anyhow::Result<()> {
        change(writer, |records| records.retain(|r| !self.records.iter().any(|done| done.run == r.run)))?;
        Ok(())
    }
}

/// Change the waiting records under the write lock, and return them as they are then.
fn change(conn: &Connection, with: impl FnOnce(&mut Vec<HeldErase>)) -> anyhow::Result<Vec<HeldErase>> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let mut records = unlogged(&tx)?;
    with(&mut records);
    save(&tx, &records)?;
    tx.commit()?;
    Ok(records)
}

/// Finish what committed deletions still have to do outside the database, but for the scrub, on one
/// connection: a purge, a backup and a start. A running server does the same without holding its writer
/// (`app::sync`).
pub fn finish(cfg: &Config, conn: &Connection) -> anyhow::Result<()> {
    if let Some(work) = Unlogged::take(cfg, conn, true)? {
        work.write(cfg, conn)?;
        work.clear(conn)?;
    }
    Ok(())
}
