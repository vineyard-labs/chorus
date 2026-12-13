//! Operator powers (D-167): a suspension switch and a per-account file quota.
//!
//! Both are **server state, not ops**. Nothing here is written to the op log, because neither may
//! change what any other account sees: a suspended account must look exactly like a quiet one to
//! its followers, its pending reveals still fire on time, and nothing it stored is touched. The
//! `operator_log` table is the record that survives a restart and a backup/restore.
//!
//! "The account's files" are the files the account **stores** (it uploaded them) plus the files it
//! **proved it holds** after another account stored them (`blob_holder`, D-119). A file it can
//! merely read — a friend's avatar, an attachment in a channel — is not charged, and re-sending
//! bytes the server already has (which creates a holder row, not a second copy) is charged, so a
//! second account can't sidestep its quota by pointing at the first account's bytes.

use rusqlite::{Connection, OptionalExtension, params};

/// How long a refused op stays held on the client before it tries again, in ms. This is the
/// D-076 `retry_after_ms` mechanism: an unmodified client keeps the op pending (it is *not*
/// rejected) and sends it again later, so a suspended account's offline writes are never lost and
/// a device cannot spin in a push/ack loop.
pub const SUSPENDED_RETRY_MS: i64 = 30_000;

/// What the operator has recorded about one account; `None` when nothing was ever set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub suspended_at: Option<i64>,
    pub reason: String,
    /// `Some(bytes)` is the per-account override (0 = no limit); `None` uses the config default.
    pub quota_bytes: Option<u64>,
}

impl Status {
    pub fn suspended(&self) -> bool {
        self.suspended_at.is_some()
    }
}

/// One line of the operator log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub at: i64,
    pub account_id: String,
    pub action: String,
    pub detail: String,
}

pub fn status(conn: &Connection, account: &str) -> anyhow::Result<Option<Status>> {
    Ok(conn
        .prepare_cached("SELECT suspended_at, suspend_reason, quota_bytes FROM account_operator WHERE account_id = ?1")?
        .query_row([account], |r| {
            Ok(Status {
                suspended_at: r.get(0)?,
                reason: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                quota_bytes: r.get::<_, Option<i64>>(2)?.map(|b| b.max(0) as u64),
            })
        })
        .optional()?)
}

/// May this account write? One cached query on the connection the caller already holds.
pub fn suspended(conn: &Connection, account: &str) -> anyhow::Result<bool> {
    Ok(conn
        .prepare_cached("SELECT suspended_at FROM account_operator WHERE account_id = ?1")?
        .query_row([account], |r| r.get::<_, Option<i64>>(0))
        .optional()?
        .flatten()
        .is_some())
}

fn log(conn: &Connection, at: i64, account: &str, action: &str, detail: &str) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO operator_log(at, account_id, action, detail) VALUES (?1, ?2, ?3, ?4)",
        params![at, account, action, detail],
    )?;
    Ok(())
}

/// Suspend an account: it may read and export, and nothing else. Idempotent — suspending an
/// already-suspended account keeps the first reason and time, and returns whether this call
/// changed anything (it does not write a second log line).
pub fn suspend(conn: &Connection, account: &str, reason: &str, now: i64) -> anyhow::Result<bool> {
    // the state change and its log line are one write: a crash or a full disk between them must not
    // leave an account suspended with no record of who did it (and why)
    let tx = conn.unchecked_transaction()?;
    let changed = tx.execute(
        "INSERT INTO account_operator(account_id, suspended_at, suspend_reason) VALUES (?1, ?2, ?3)
         ON CONFLICT(account_id) DO UPDATE SET suspended_at = ?2, suspend_reason = ?3
         WHERE account_operator.suspended_at IS NULL",
        params![account, now, reason],
    )?;
    if changed > 0 {
        log(&tx, now, account, "suspend", reason)?;
    }
    tx.commit()?;
    Ok(changed > 0)
}

/// Resume: forget the suspension (the quota override, if any, stays). Idempotent.
pub fn resume(conn: &Connection, account: &str, now: i64) -> anyhow::Result<bool> {
    let tx = conn.unchecked_transaction()?;
    let changed = tx.execute(
        "UPDATE account_operator SET suspended_at = NULL, suspend_reason = '' WHERE account_id = ?1 AND suspended_at IS NOT NULL",
        [account],
    )?;
    if changed > 0 {
        log(&tx, now, account, "resume", "")?;
    }
    tx.commit()?;
    Ok(changed > 0)
}

/// Set (`Some(bytes)`, 0 = no limit) or clear (`None`, back to the config default) the account's
/// file quota. Nothing already stored is touched: a lowered quota only refuses new uploads.
pub fn set_quota(conn: &Connection, account: &str, quota: Option<u64>, now: i64) -> anyhow::Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO account_operator(account_id, quota_bytes, quota_set_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(account_id) DO UPDATE SET quota_bytes = ?2, quota_set_at = ?3",
        params![account, quota.map(|b| b as i64), now],
    )?;
    let detail = match quota {
        Some(0) => "none (override)".to_string(),
        Some(bytes) => format!("{bytes} bytes"),
        None => "cleared (config default)".to_string(),
    };
    log(&tx, now, account, "quota", &detail)?;
    tx.commit()?;
    Ok(())
}

/// The bytes and the number of files the account stores: what it uploaded, plus what it proved it
/// holds after another account uploaded it (`blob_holder`, complete only). Files it can read
/// without holding are not counted.
pub fn usage(conn: &Connection, account: &str) -> anyhow::Result<(u64, i64)> {
    let (mut bytes, mut files) = (0u64, 0i64);
    let mut st = conn.prepare_cached(
        "SELECT size FROM blob WHERE is_complete = 1 AND uploaded_by = ?1
         UNION ALL
         SELECT b.size FROM blob_holder h JOIN blob b ON b.hash = h.hash
          WHERE h.account_id = ?1 AND h.is_complete = 1 AND b.is_complete = 1 AND b.uploaded_by <> ?1",
    )?;
    for size in st.query_map([account], |r| r.get::<_, i64>(0))? {
        bytes = bytes.saturating_add(size?.max(0) as u64);
        files += 1;
    }
    Ok((bytes, files))
}

/// The account's limit in bytes; 0 means no limit. The per-account override wins over
/// `[limits] blob_quota_mb`.
pub fn quota_bytes(conn: &Connection, cfg: &crate::config::Config, account: &str) -> anyhow::Result<u64> {
    if let Some(bytes) = status(conn, account)?.and_then(|s| s.quota_bytes) {
        return Ok(bytes);
    }
    Ok(cfg.limits.blob_quota_mb.saturating_mul(1024 * 1024))
}

/// Would storing `add` more bytes take the account over its quota? A limit of 0 never refuses.
pub fn fits(conn: &Connection, cfg: &crate::config::Config, account: &str, add: u64) -> anyhow::Result<bool> {
    let limit = quota_bytes(conn, cfg, account)?;
    if limit == 0 {
        return Ok(true);
    }
    let (used, _) = usage(conn, account)?;
    Ok(used.saturating_add(add) <= limit)
}

/// The declared bytes of the account's uploads in progress (all staged in `blob_upload`, whether
/// the hash is new or already stored privately by another account), minus `except` when the caller
/// is about to complete that one (D-119, D-167 finding 4, R5 Group A).
///
/// A `verified` or `renamed` row is parked: every byte is on disk and only its grant is missing, so
/// it reserves nothing more and must not count against another parked upload (D1 round 7 finding 6
/// - two parked uploads used to block each other for ever under a quota either one fits).
pub fn reserved(conn: &Connection, account: &str, except: Option<&str>) -> anyhow::Result<u64> {
    let bytes: i64 = conn.query_row(
        "SELECT coalesce(sum(size), 0) FROM blob_upload
         WHERE account_id = ?1 AND hash <> coalesce(?2, '') AND state NOT IN ('verified', 'renamed')",
        params![account, except],
        |r| r.get(0),
    )?;
    Ok(bytes.max(0) as u64)
}

/// [`fits`], counting uploads in progress as well. `own` is the hash the caller is completing: its
/// reservation is about to become a stored file, so it is left out and `add` covers the change.
pub fn fits_uploading(
    conn: &Connection,
    cfg: &crate::config::Config,
    account: &str,
    add: u64,
    own: Option<&str>,
) -> anyhow::Result<bool> {
    let limit = quota_bytes(conn, cfg, account)?;
    if limit == 0 {
        return Ok(true);
    }
    let (used, _) = usage(conn, account)?;
    let in_progress = reserved(conn, account, own)?;
    Ok(used.saturating_add(in_progress).saturating_add(add) <= limit)
}

/// An account by id or handle, with whether it is an admin (the CLI's operator commands). Handles
/// are case-insensitive and the `@` prefix is optional, as the clients write them.
pub fn resolve(conn: &Connection, given: &str) -> anyhow::Result<(String, bool)> {
    let wanted = given.strip_prefix('@').unwrap_or(given).to_lowercase();
    conn.query_row(
        "SELECT id, is_admin FROM account WHERE id = ?1 OR lower(handle) = ?2 ORDER BY (id = ?1) DESC LIMIT 1",
        params![given, wanted],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()?
    .ok_or_else(|| anyhow::anyhow!("no account {given}"))
}

pub fn records(conn: &Connection, account: &str, limit: usize) -> anyhow::Result<Vec<Record>> {
    let mut st = conn.prepare_cached(
        "SELECT at, account_id, action, detail FROM operator_log WHERE account_id = ?1 ORDER BY at DESC, id DESC LIMIT ?2",
    )?;
    Ok(st
        .query_map(params![account, limit as i64], |r| {
            Ok(Record { at: r.get(0)?, account_id: r.get(1)?, action: r.get(2)?, detail: r.get(3)? })
        })?
        .collect::<Result<_, _>>()?)
}

pub fn suspended_count(conn: &Connection) -> anyhow::Result<i64> {
    Ok(conn.query_row("SELECT count(*) FROM account_operator WHERE suspended_at IS NOT NULL", [], |r| r.get(0))?)
}

// ─── the account's sealed state (ENCRYPTION §9.1, E2a) ───────────────────────

/// Every capability an account can need on this server ([`mark_sealed`]; `ident2` from its first
/// remap, IDENTITY §11.1, [`add_need`]).
const CAPS: [&str; 2] = [chorus_core::sync::CAP_SEAL1, chorus_core::sync::CAP_IDENT2];

/// What the server keeps of a hello's `caps`: the names it knows, once each. A hello may be as long as a
/// frame, and its caps stay with the device's row, its session and its socket; a name no account can
/// need here decides nothing. A newer core's other names are let go, never refused, and it states
/// them again to a newer server, which it reaches by a new hello.
pub fn known_caps(stated: &[String]) -> Vec<String> {
    CAPS.iter().filter(|c| stated.iter().any(|s| s == *c)).map(|c| c.to_string()).collect()
}

/// What a device of `account` must state in `hello.caps` to write and to be sent envelopes
/// (`account.needs`, §9.1): sorted capability names. The one reader of the column (D-443): the
/// gate, the welcome and the read filter all ask it here.
pub fn needs(conn: &Connection, account: &str) -> anyhow::Result<Vec<String>> {
    let text: Option<String> = conn
        .prepare_cached("SELECT needs FROM account WHERE id = ?1")?
        .query_row([account], |r| r.get(0))
        .optional()?;
    // A value that is not a JSON array of strings is refused loudly, never read as "nothing needed":
    // that would open the gate.
    match text {
        None => Ok(Vec::new()),
        Some(t) => serde_json::from_str(&t)
            .map_err(|_| anyhow::anyhow!("account {account}: needs is not a JSON array of names")),
    }
}

/// When the account's first root was applied (`account.sealed_at`), `None` while it is plain.
pub fn sealed_at(conn: &Connection, account: &str) -> anyhow::Result<Option<i64>> {
    Ok(conn
        .prepare_cached("SELECT sealed_at FROM account WHERE id = ?1")?
        .query_row([account], |r| r.get::<_, Option<i64>>(0))
        .optional()?
        .flatten())
}

/// Where a device stands against what its account needs ([`gate`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// It states everything the account needs.
    Met,
    /// Only an identity level (`identN`) is missing (IDENTITY §11.2, D-185): it receives everything,
    /// and what it may still push is [`below_level_may_push`].
    Level,
    /// A seal capability (`sealN`) is missing (ENCRYPTION §9.1, D-487), with or without a level: it
    /// writes nothing, read marks included, and is sent no op holding an envelope.
    Seal,
}

impl Gate {
    /// What the device is told in the welcome, its REST writes and its refused pushes.
    pub fn upgrade_text(self) -> &'static str {
        match self {
            Gate::Level => chorus_core::sync::UPGRADE_LEVEL_TEXT,
            Gate::Met | Gate::Seal => chorus_core::sync::UPGRADE_REQUIRED_TEXT,
        }
    }
}

/// The server's one comparison of a device's caps with its account's needs (core
/// `sync::gates_met`), which also says which gate it misses. A need that is no identity level counts
/// as a seal: the stricter answer.
pub fn gate(caps: &[String], needs: &[String]) -> Gate {
    let seals: Vec<&String> = needs.iter().filter(|n| !n.starts_with("ident")).collect();
    if !chorus_core::sync::gates_met(caps, &seals) {
        Gate::Seal
    } else if !chorus_core::sync::gates_met(caps, needs) {
        Gate::Level
    } else {
        Gate::Met
    }
}

/// [`gate`] for a device of `account` stating `caps`.
pub fn gate_of(conn: &Connection, account: &str, caps: &[String]) -> anyhow::Result<Gate> {
    Ok(gate(caps, &needs(conn, account)?))
}

/// The one answer to "may a device below its account's identity level push this op" (IDENTITY §11.2,
/// D-185, D-443): its read marks, so unread counts keep working, and prefs of its own device. Every
/// other push, as the account into a space too, is refused. A device below [`Gate::Seal`] is never
/// asked this: it pushes nothing.
pub fn below_level_may_push(o: &chorus_core::op::Op, device: &str) -> bool {
    match o.kind.as_str() {
        "read.mark" | "read.set" => true,
        "pref.set" => o.payload.get("device").and_then(|d| d.as_str()) == Some(device),
        _ => false,
    }
}

/// The capabilities `device` stated in its latest hello (`device.caps`), which its REST writes
/// meet the gate with: a device that never said hello on this build states nothing.
pub fn device_caps(conn: &Connection, device: &str) -> anyhow::Result<Vec<String>> {
    let text: Option<String> =
        conn.prepare_cached("SELECT caps FROM device WHERE id = ?1")?.query_row([device], |r| r.get(0)).optional()?;
    Ok(text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default())
}

/// Why an account may not write over HTTP right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bar {
    /// The operator suspended the account (D-167).
    Suspended,
    /// The calling device is below its account's version gate (ENCRYPTION §9.1, D-487; IDENTITY
    /// §11.2), with what to tell it ([`Gate::upgrade_text`]). No REST write is a read mark or a pref
    /// of its own device, so a device below a level gets none of them either.
    UpgradeRequired(&'static str),
}

/// The one answer to "may this caller change stored state over HTTP" (D-443): the routes'
/// `may_write` and the upload admission (`blobs`) both ask it, so a route that writes through the
/// server's own device still meets the gate of the device that asked. `device` is the calling
/// device, judged by the caps of its latest hello ([`device_caps`]); `None` for an API token, which is
/// no device and has no core to update. A suspension answers first, as it does for a push.
pub fn write_bar(conn: &Connection, account: &str, device: Option<&str>) -> anyhow::Result<Option<Bar>> {
    if suspended(conn, account)? {
        return Ok(Some(Bar::Suspended));
    }
    let Some(device) = device else { return Ok(None) };
    Ok(match gate_of(conn, account, &device_caps(conn, device)?)? {
        Gate::Met => None,
        below => Some(Bar::UpgradeRequired(below.upgrade_text())),
    })
}

/// The projection of an applied `key.root` (`keys::project`): `sealed_at` is set once (first
/// wins) and `needs` gains `seal1`, which it never loses. Sorted with none twice.
pub fn mark_sealed(conn: &Connection, account: &str, at: i64) -> anyhow::Result<()> {
    add_need(conn, account, chorus_core::sync::CAP_SEAL1)?;
    conn.prepare_cached("UPDATE account SET sealed_at = coalesce(sealed_at, ?2) WHERE id = ?1")?
        .execute(params![account, at])?;
    Ok(())
}

/// `needs` gains `cap`, which it never loses: the one writer of the column's growth (the gate
/// compares it with each device's caps, [`gate`]). `seal1` from the first applied root
/// ([`mark_sealed`]); `ident2` from the first applied `remap.create` or `remap.reverse` (IDENTITY
/// §11.1, `remap::project`). Derived from applied ops, so a rebuild ([`reset_sealed`]) derives it
/// again. Sorted with none twice; an account with no row is left alone.
pub fn add_need(conn: &Connection, account: &str, cap: &str) -> anyhow::Result<()> {
    let mut needs = needs(conn, account)?;
    if needs.iter().any(|n| n == cap) {
        return Ok(());
    }
    needs.push(cap.to_string());
    needs.sort();
    conn.prepare_cached("UPDATE account SET needs = ?2 WHERE id = ?1")?
        .execute(params![account, serde_json::to_string(&needs)?])?;
    Ok(())
}

/// Before a rebuild replays the log (`project::rebuild_on`, which a rebuild, a purge's rebuild and a
/// `rebuild_swap`'s fresh file all run): every account plain again, so only the roots the log still
/// holds seal one. A database whose root op was purged ends unsealed. `needs` holds only what the
/// replay derives (`seal1`, `ident2`); a later stage's capability that is not derived must be kept
/// here.
pub fn reset_sealed(conn: &Connection) -> anyhow::Result<()> {
    conn.execute("UPDATE account SET sealed_at = NULL, needs = '[]' WHERE sealed_at IS NOT NULL OR needs <> '[]'", [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn
    }

    /// Review finding 5: the state change and its log line are one write. A log that cannot be
    /// written leaves the account as it was, so the record never disagrees with the state.
    #[test]
    fn a_failed_log_leaves_the_account_unchanged() {
        let conn = db();
        conn.execute_batch(
            "CREATE TRIGGER no_log BEFORE INSERT ON operator_log BEGIN SELECT RAISE(ABORT, 'log is broken'); END;",
        )
        .unwrap();
        assert!(suspend(&conn, "a", "abuse", 10).is_err(), "the change cannot be recorded");
        assert!(!suspended(&conn, "a").unwrap(), "so it did not happen");
        assert!(status(&conn, "a").unwrap().is_none(), "not even an empty row");
        conn.execute("INSERT INTO account_operator(account_id, suspended_at, suspend_reason) VALUES ('b', 5, 'x')", [])
            .unwrap();
        assert!(resume(&conn, "b", 11).is_err(), "a resume cannot be recorded either");
        assert!(suspended(&conn, "b").unwrap(), "so the suspension stays");
        conn.execute("DELETE FROM account_operator WHERE account_id = 'b'", []).unwrap();
        assert!(set_quota(&conn, "a", Some(1024), 12).is_err(), "a quota change is recorded too");
        assert!(status(&conn, "a").unwrap().is_none(), "no quota was stored either");
        conn.execute_batch("DROP TRIGGER no_log;").unwrap();
        // with the log working, the same call goes through and is recorded once
        assert!(suspend(&conn, "a", "abuse", 20).unwrap());
        assert!(suspended(&conn, "a").unwrap());
        assert_eq!(records(&conn, "a", 10).unwrap().len(), 1, "one line for the change");
    }

    #[test]
    fn suspend_and_resume_are_idempotent_and_logged_once() {
        let conn = db();
        assert!(!suspended(&conn, "a").unwrap());
        assert!(suspend(&conn, "a", "abuse", 10).unwrap(), "first suspend changes it");
        assert!(suspended(&conn, "a").unwrap());
        assert!(!suspend(&conn, "a", "again", 20).unwrap(), "second suspend is a no-op");
        let status = status(&conn, "a").unwrap().unwrap();
        assert_eq!((status.suspended_at, status.reason.as_str()), (Some(10), "abuse"), "the first one stands");
        assert!(resume(&conn, "a", 30).unwrap());
        assert!(!resume(&conn, "a", 40).unwrap());
        assert!(!suspended(&conn, "a").unwrap());
        let log = records(&conn, "a", 10).unwrap();
        assert_eq!(log.iter().map(|r| r.action.as_str()).collect::<Vec<_>>(), ["resume", "suspend"]);
    }

    #[test]
    fn the_quota_override_wins_and_zero_means_no_limit() {
        let conn = db();
        let mut cfg = crate::config::Config::default();
        cfg.limits.blob_quota_mb = 10;
        assert_eq!(quota_bytes(&conn, &cfg, "a").unwrap(), 10 * 1024 * 1024, "config default");
        set_quota(&conn, "a", Some(3 * 1024 * 1024), 1).unwrap();
        assert_eq!(quota_bytes(&conn, &cfg, "a").unwrap(), 3 * 1024 * 1024);
        set_quota(&conn, "a", Some(0), 2).unwrap();
        assert_eq!(quota_bytes(&conn, &cfg, "a").unwrap(), 0);
        assert!(fits(&conn, &cfg, "a", u64::MAX).unwrap(), "0 is no limit");
        set_quota(&conn, "a", None, 3).unwrap();
        assert_eq!(quota_bytes(&conn, &cfg, "a").unwrap(), 10 * 1024 * 1024, "back to the default");
    }
}
