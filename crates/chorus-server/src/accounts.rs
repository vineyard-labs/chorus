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

/// What the server keeps of a hello's `caps`: every name a core defines
/// (`chorus_core::sync::ALL_CAPS`), once each. A hello may be as long as a frame, and its caps stay
/// with the device's row, its session and its socket, so other names are let go, never refused; a
/// newer core states them again to a newer server, which it reaches by a new hello. Defined names
/// this release does not enable yet are kept: after a rollback, or a newer database restored into
/// this build, `account.needs` may already name one, and a device stating it must still meet the
/// gate (R2a1 r2, Fox M2).
pub fn known_caps(stated: &[String]) -> Vec<String> {
    chorus_core::sync::ALL_CAPS
        .iter()
        .chain([&chorus_core::sync::CAP_ACCESS1])
        .filter(|c| stated.iter().any(|s| s == *c))
        .map(|c| c.to_string())
        .collect()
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
/// wins) and `needs` grows via [`sync_needs`]. Sorted with none twice.
pub fn mark_sealed(conn: &Connection, account: &str, o: &chorus_core::op::Op) -> anyhow::Result<()> {
    sync_needs(conn, account, std::iter::once(o))?;
    conn.prepare_cached("UPDATE account SET sealed_at = coalesce(sealed_at, ?2) WHERE id = ?1")?
        .execute(params![account, o.time()])?;
    Ok(())
}

/// The server's single choke point for growing `account.needs` (IDENTITY §11.1, D-443, D-536).
/// Derives capabilities via `chorus_core::sync::needs_for` under `ENABLED_CAPS_FOR_RELEASE` and
/// merges them monotonically into `account.needs` (sorted, deduplicated, preserving prior needs).
pub fn sync_needs<'a>(
    conn: &Connection,
    account: &str,
    ops_with_prefix: impl IntoIterator<Item = &'a chorus_core::op::Op>,
) -> anyhow::Result<()> {
    sync_needs_with(conn, account, ops_with_prefix, &crate::held::enabled_caps())
}

/// Parameterized variant of [`sync_needs`] for atomic deploy backfills and activation tests
/// (D-536): derives capabilities under `enabled_caps` and merges them into `account.needs`
/// without removing any previously recorded capability.
pub fn sync_needs_with<'a>(
    conn: &Connection,
    account: &str,
    ops_with_prefix: impl IntoIterator<Item = &'a chorus_core::op::Op>,
    enabled_caps: &[&str],
) -> anyhow::Result<()> {
    let derived = chorus_core::sync::needs_for(ops_with_prefix, enabled_caps);
    if derived.is_empty() {
        return Ok(());
    }
    let mut cur = needs(conn, account)?;
    let mut changed = false;
    for cap in derived {
        if !cur.iter().any(|n| n == &cap) {
            cur.push(cap);
            changed = true;
        }
    }
    if !changed {
        return Ok(());
    }
    cur.sort();
    conn.prepare_cached("UPDATE account SET needs = ?2 WHERE id = ?1")?
        .execute(params![account, serde_json::to_string(&cur)?])?;
    Ok(())
}

/// Atomic deploy backfill (D-536): scans every account's applied account-scoped ops (in seq order,
/// full account prefix) through [`sync_needs_with`] under `enabled_caps`, preserving all prior
/// `account.needs` entries. Unadmitted `key.*` ops (`keys::admitted`) are skipped.
pub fn backfill_needs(conn: &Connection, enabled_caps: &[&str]) -> anyhow::Result<()> {
    let accounts: Vec<String> = {
        let mut st = conn.prepare("SELECT id FROM account")?;
        st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
    };
    for acct in accounts {
        let scope = format!("account:{acct}");
        let all = crate::oplog::for_scope_kinds(conn, &scope, "")?;
        let mut ops = Vec::with_capacity(all.len());
        for o in all {
            if o.kind.starts_with("key.") && !crate::keys::admitted(conn, &o)? {
                continue;
            }
            ops.push(o);
        }
        sync_needs_with(conn, &acct, ops.iter(), enabled_caps)?;
    }
    Ok(())
}

/// The `server_meta` key naming the release capability set [`ensure_release_needs`] last backfilled.
pub const RELEASE_CAPS_KEY: &str = "release_caps";

/// The `server_meta` key holding the highest account-scoped op `seq` the startup backfill has
/// covered, so a rollback's later writes are seen on the next roll-forward (M2): the release set
/// alone cannot tell that an older build ran in between.
pub const RELEASE_NEEDS_SEQ_KEY: &str = "release_needs_seq";
/// The `server_meta` key holding the op id at [`RELEASE_NEEDS_SEQ_KEY`]: when the log no longer
/// holds that op at that seq (a purge took it, or a reused rowid holds another op) the covered
/// position is not trusted and the whole log is scanned again. An empty account log stores seq 0
/// with the empty id, so an empty database is also caught up on the next start.
pub const RELEASE_NEEDS_OP_KEY: &str = "release_needs_op";

/// The catch-up half of [`backfill_needs`]: only the account-scoped ops applied after `after`,
/// with the full prefix context `sync::needs_for` folds for each relation/type entity they touch
/// (every earlier `relationship.set`/`reltype.set` of those entities, and every `reltype.set` of
/// each type any of those rows names, so a sparse patch folds its row's earlier `type_id`/`ends`
/// and whether the type was ever functional). Needed because a build rolled back to (deploy 5)
/// writes ops without this release's needs and has no startup backfill of its own: the marker
/// alone would call the database up to date when the newer build returns (R2a2 review M2).
pub fn backfill_needs_since(conn: &Connection, enabled_caps: &[&str], after: i64) -> anyhow::Result<()> {
    use std::collections::{BTreeMap, BTreeSet};
    let window = crate::oplog::account_ops_after(conn, after)?;
    if window.is_empty() {
        return Ok(());
    }
    let mut by_account: BTreeMap<String, Vec<chorus_core::op::Op>> = BTreeMap::new();
    let mut touched: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for o in window {
        let Some(acct) = o.scope.strip_prefix("account:") else { continue };
        if matches!(o.kind.as_str(), "relationship.set" | "reltype.set")
            && let Some(entity) = o.entity()
        {
            touched.entry(o.scope.clone()).or_default().insert(entity.to_string());
        }
        by_account.entry(acct.to_string()).or_default().push(o);
    }
    if by_account.is_empty() {
        return Ok(());
    }
    for (acct, mut ops) in by_account {
        let scope = format!("account:{acct}");
        let mut types: BTreeSet<String> = BTreeSet::new();
        // Full history of every relation/type entity the window touched: `needs_for` folds each
        // entity's earlier `type_id`/`ends` (LWW) and whether the type was ever functional.
        for entity in touched.get(&scope).into_iter().flatten() {
            for p in crate::oplog::for_entity(conn, entity)? {
                if p.scope == scope && matches!(p.kind.as_str(), "relationship.set" | "reltype.set") {
                    ops.push(p);
                }
            }
        }
        // Every relationship row in that pool names the type whose functional history pass 2 asks
        // for; `type_ever_functional` is keyed on the type entity, not on the row.
        for o in &ops {
            if o.kind == "relationship.set"
                && let Some(payload) = o.payload_obj()
                && let Some(tid) = payload.get("type_id").and_then(serde_json::Value::as_str)
            {
                types.insert(tid.to_string());
            }
        }
        for tid in types {
            for p in crate::oplog::for_entity_of_kinds(conn, &tid, &["reltype.set"])? {
                if p.scope == scope {
                    ops.push(p);
                }
            }
        }
        ops.sort_by(|a, b| a.id.cmp(&b.id));
        ops.dedup_by(|a, b| a.id == b.id);
        let mut keep = Vec::with_capacity(ops.len());
        for o in &ops {
            if o.kind.starts_with("key.") && !crate::keys::admitted(conn, o)? {
                continue;
            }
            keep.push(o.clone());
        }
        sync_needs_with(conn, &acct, keep.iter(), enabled_caps)?;
    }
    Ok(())
}

/// D-536's atomic per-release activation, run once at startup (R2a2 turns `ident4` on): when the
/// capability set this release enables (`ENABLED_CAPS_FOR_RELEASE`) differs from the one recorded
/// under [`RELEASE_CAPS_KEY`], backfill every account's `needs` under it ([`backfill_needs`],
/// keeping every capability already recorded) and record the set, in one transaction, so a
/// crash leaves either neither or both. A marker that already names this release still catches
/// up on ops appended after the covered position ([`RELEASE_NEEDS_SEQ_KEY`],
/// [`backfill_needs_since`]) — what a rollback to an older build writes (R2a2 review M2); when
/// the covered op is gone or the log shrank, the whole log is scanned again. True when it
/// backfilled anything.
pub fn ensure_release_needs(conn: &Connection) -> anyhow::Result<bool> {
    // one snapshot: the covered position, the high-water mark and the marker are read and
    // written in the same transaction, so a concurrent append is never skipped
    let tx = conn.is_autocommit().then(|| conn.unchecked_transaction()).transpose()?;
    let enabled = crate::held::enabled_caps();
    let release = enabled.join(",");
    let recorded = crate::db::meta(conn, RELEASE_CAPS_KEY)?;
    let covered: Option<(i64, String)> =
        match (crate::db::meta(conn, RELEASE_NEEDS_SEQ_KEY)?, crate::db::meta(conn, RELEASE_NEEDS_OP_KEY)?) {
            (Some(seq), Some(op)) => seq.parse::<i64>().ok().map(|s| (s, op)),
            _ => None,
        };
    // the high-water mark of the account-scoped applied log now, and the op at the covered position
    let top: i64 = conn.query_row(
        "SELECT coalesce(max(seq), 0) FROM op WHERE status = 'applied' AND scope LIKE 'account:%'",
        [],
        |r| r.get(0),
    )?;
    let at_covered: Option<String> = match &covered {
        // seq 0 is the covered position of an empty account log (no account-scoped op yet)
        Some((0, _)) => Some(String::new()),
        Some((seq, _)) => conn
            .prepare_cached("SELECT id FROM op WHERE seq = ?1 AND status = 'applied'")?
            .query_row([seq], |r| r.get(0))
            .optional()?,
        None => None,
    };
    let same_release = recorded.as_deref() == Some(release.as_str());
    let position_holds =
        covered.as_ref().is_some_and(|(seq, id)| at_covered.as_deref() == Some(id.as_str()) && *seq <= top);
    if same_release && position_holds && covered.as_ref().is_some_and(|(seq, _)| *seq == top) {
        drop(tx);
        return Ok(false);
    }
    match &covered {
        Some((seq, id)) if same_release && at_covered.as_deref() == Some(id.as_str()) && *seq < top => {
            backfill_needs_since(conn, &enabled, *seq)?;
        }
        _ => backfill_needs(conn, &enabled)?,
    }
    let top_id: Option<String> = if top > 0 {
        conn.prepare_cached("SELECT id FROM op WHERE seq = ?1 AND status = 'applied'")?
            .query_row([top], |r| r.get(0))
            .optional()?
    } else {
        // always record a covered position, so an empty log is also "caught up" next start
        Some(String::new())
    };
    crate::db::set_meta(conn, RELEASE_CAPS_KEY, &release)?;
    if let Some(id) = top_id {
        crate::db::set_meta(conn, RELEASE_NEEDS_SEQ_KEY, &top.to_string())?;
        crate::db::set_meta(conn, RELEASE_NEEDS_OP_KEY, &id)?;
    }
    if let Some(tx) = tx {
        tx.commit()?;
    }
    Ok(true)
}

/// `ident4m` goes with the last remap that names a maintainer, when that one is deleted for good (D-262): its
/// tombstone doesn't say that it had one, so a replay of the log finds no need, and a backup's check would call the
/// account damaged. Every other need is read from what a tombstone keeps and stays (`sync::needs_for`).
///
/// It asks for the capability by name and not through the release's set: a build that has it switched off keeps what
/// was recorded, and would keep it for good. `erased` is the op as it was; the log has its tombstone already.
pub fn forget_erased_maintainer(conn: &Connection, account: &str, erased: &chorus_core::op::Op) -> anyhow::Result<()> {
    use chorus_core::sync::{CAP_IDENT4M, needs_for};
    if needs_for([erased], &[CAP_IDENT4M]).is_empty() {
        return Ok(());
    }
    let left = crate::oplog::for_scope_kinds(conn, &format!("account:{account}"), &erased.kind)?;
    if !needs_for(&left, &[CAP_IDENT4M]).is_empty() {
        return Ok(());
    }
    let mut needs = needs(conn, account)?;
    needs.retain(|n| n != CAP_IDENT4M);
    conn.prepare_cached("UPDATE account SET needs = ?2 WHERE id = ?1")?
        .execute(params![account, serde_json::to_string(&needs)?])?;
    Ok(())
}

/// Before a rebuild replays the log (`project::rebuild_on`, which a rebuild, a purge's rebuild and a
/// `rebuild_swap`'s fresh file all run): clears `sealed_at` and strips only the capabilities in
/// `ENABLED_CAPS_FOR_RELEASE` from `account.needs` so replay re-derives them while preserving any
/// previously recorded capability outside this release's enabled set (D-536).
pub fn reset_sealed(conn: &Connection) -> anyhow::Result<()> {
    let rows: Vec<(String, String)> = {
        let mut st = conn.prepare("SELECT id, needs FROM account WHERE sealed_at IS NOT NULL OR needs <> '[]'")?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?
    };
    let enabled = crate::held::enabled_caps();
    for (id, raw) in rows {
        let mut kept: Vec<String> = serde_json::from_str(&raw).unwrap_or_default();
        kept.retain(|c| !enabled.contains(&c.as_str()));
        kept.sort();
        kept.dedup();
        conn.prepare_cached("UPDATE account SET sealed_at = NULL, needs = ?2 WHERE id = ?1")?
            .execute(params![id, serde_json::to_string(&kept)?])?;
    }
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

    /// R2a1 r2 (Fox M2): a rollback to this build, or a newer database restored into it, keeps an
    /// `account.needs` that names a capability this release does not enable yet. R2a2 enables
    /// `ident4`, so the capability outside the release is now `ident5` (I5's blends). The account's
    /// devices state it, and the server keeps it from their hello, so they still meet the gate: no
    /// "Update Chorus" lock that nothing would clear. Names no core defines are still let go, and
    /// each name is kept once.
    #[test]
    fn a_rollback_keeps_devices_meeting_needs_outside_the_release() {
        use chorus_core::sync::{CAP_IDENT2, CAP_IDENT4, CAP_IDENT5, CAP_SEAL1, ENABLED_CAPS_FOR_RELEASE};
        assert!(ENABLED_CAPS_FOR_RELEASE.contains(&CAP_IDENT4), "R2a2 enables ident4");
        assert!(!ENABLED_CAPS_FOR_RELEASE.contains(&CAP_IDENT5), "this build is the one rolled back to");
        let conn = db();
        conn.execute("INSERT INTO account(id, kind, handle, created_at) VALUES ('a', 'system', 'a', 0)", []).unwrap();
        conn.execute("UPDATE account SET needs = '[\"ident2\",\"ident4\",\"ident5\"]' WHERE id = 'a'", []).unwrap();
        let stated: Vec<String> = [CAP_SEAL1, CAP_IDENT2, CAP_IDENT4, CAP_IDENT5, "ident9", CAP_IDENT5]
            .iter()
            .map(|c| c.to_string())
            .collect();
        let caps = known_caps(&stated);
        assert_eq!(
            caps,
            vec![CAP_SEAL1, CAP_IDENT2, CAP_IDENT4, CAP_IDENT5],
            "every defined name, once; ident9 let go"
        );
        assert_eq!(gate_of(&conn, "a", &caps).unwrap(), Gate::Met);
        // A device that really is older stays below the gate.
        let older = known_caps(&[CAP_SEAL1.to_string(), CAP_IDENT2.to_string(), CAP_IDENT4.to_string()]);
        assert_eq!(gate_of(&conn, "a", &older).unwrap(), Gate::Level);
    }

    /// R2a2 (D-536): the startup backfill derives `ident4` under this release once, keeps every
    /// capability already recorded, records the release, and is not run again for the same release.
    #[test]
    fn the_release_backfill_runs_once_and_keeps_prior_needs() {
        let conn = db();
        conn.execute("INSERT INTO account(id, kind, handle, created_at) VALUES ('a', 'system', 'a', 0)", []).unwrap();
        conn.execute("UPDATE account SET needs = '[\"ident5\"]' WHERE id = 'a'", []).unwrap();
        conn.execute("DELETE FROM server_meta WHERE key = ?1", [RELEASE_CAPS_KEY]).unwrap();
        assert!(ensure_release_needs(&conn).unwrap(), "a database from before this release is backfilled");
        assert_eq!(needs(&conn, "a").unwrap(), vec!["ident5"], "nothing derived, nothing lost");
        assert_eq!(
            crate::db::meta(&conn, RELEASE_CAPS_KEY).unwrap().as_deref(),
            Some(chorus_core::sync::ENABLED_CAPS_FOR_RELEASE.join(",").as_str())
        );
        assert!(!ensure_release_needs(&conn).unwrap(), "once per release");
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
