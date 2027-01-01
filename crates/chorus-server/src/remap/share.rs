//! Server-only register for sharing a simple remap with friends (D-565, D-566, D-567; I3x).
//!
//! This module is the one owner of `remap_share` and `remap_share_reader` (D-443; guarded by
//! `tests/guards/remap_share_choke_point.rs`). Nothing here enters the op log, projections, sync,
//! or exports. [`ENABLED`] is the program's default; an operator can switch sharing off (OPS.md).

#[cfg(any(test, feature = "test-hooks"))]
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

mod rights;
mod settle;
use rights::{Live, rights};
pub use rights::{SharedName, names};
pub use settle::minute_pass;
use settle::settle;

use chorus_core::identity::held::Ledger;
use chorus_core::identity::lineage::{Past, Remap, RemapMode};
use chorus_core::op::Op;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;
use serde_json::{Value, json};

/// Master switch (A12). `CHORUS_REMAP_SHARING=off` turns it off; the environment variable can never
/// turn it on. The fallback build of a release is the same code with `false` here (OPS.md, "Sharing remaps").
pub const ENABLED: bool = true;

/// Printed after a backup restore (A10).
pub const RESTORE_NOTE: &str = "Remap sharing is off after a restore. Share again if you want to.";

/// Refusal sentences (A4).
pub const ERR_SWITCHED_OFF: &str = "Sharing is switched off on this server right now.";
pub const ERR_NOT_FOUND: &str = "That remap doesn’t exist.";
pub const ERR_CHANGED: &str = "This was changed on another device. Here is how it is now.";
pub const ERR_WAITING_REVIEW: &str = "This remap is waiting for review. Apply it first.";
pub const ERR_REVERSED: &str = "This remap is reversed. Apply it again first.";
pub const ERR_SHAPE: &str =
    "Only a remap where one member became one other member, with no end date, can be shared for now.";
pub const ERR_PAST: &str = "Only a remap that also changes earlier messages can be shared for now.";
pub const ERR_NOT_STARTED: &str = "This remap hasn’t started yet. Share it once it has.";
pub const ERR_BAD_AUDIENCE: &str = "Choose who can see it.";
pub const ERR_BAD_BUCKET: &str = "That bucket doesn’t exist anymore. Choose another one.";
pub const ERR_DAMAGED: &str = "This remap can’t be shared right now.";

/// Purge SQL rules for `data_locations::TABLES` (D-443, A10).
/// Match each reference by owner and op kind (remap, endpoints or audience buckets) so
/// purging an unrelated entity (e.g. a bucket with the same id) never deletes a `remap_share` row.
pub const PURGE_SHARE_ACCOUNT: &str = "DELETE FROM remap_share WHERE account_id = ?1";
pub const PURGE_SHARE_OP: &str = "DELETE FROM remap_share
    WHERE EXISTS (
        SELECT 1 FROM op
        WHERE op.id IN (SELECT id FROM temp.purge_op)
          AND op.account_id = remap_share.account_id
          AND op.entity_id IS NOT NULL
          AND (
              (op.kind = 'remap.create' AND op.entity_id = remap_share.remap_id)
              OR (op.kind = 'member.create' AND op.entity_id IN (remap_share.from_id, remap_share.to_id))
          )
    )";
// Every set can recreate the bucket on replay. Only losing the last one stops sharing.
// Keep a Stop revision so a delayed none:<branch> PUT cannot recreate the share.
pub const PURGE_SHARE_BUCKET: &str = "UPDATE remap_share
    SET state = 'off', from_id = NULL, to_id = NULL, audience = NULL,
        revision = lower(hex(randomblob(16))), changed_at = CAST(unixepoch('subsec') * 1000 AS INTEGER)
    WHERE state = 'on' AND EXISTS (
        SELECT 1 FROM op
        WHERE op.id IN (SELECT id FROM temp.purge_op)
          AND op.account_id = remap_share.account_id AND op.kind = 'bucket.set'
          AND op.entity_id IN (SELECT value FROM json_each(remap_share.audience, '$.bucket_ids'))
          AND NOT EXISTS (
              SELECT 1 FROM temp.purge_surviving_op AS kept
              WHERE kept.account_id = op.account_id AND kept.kind = op.kind AND kept.entity_id = op.entity_id
          )
    )";
pub const PURGE_SHARE_HELD: &str = "DELETE FROM remap_share
    WHERE EXISTS (
        SELECT 1 FROM op
        WHERE op.id IN (SELECT id FROM temp.purge_op)
          AND op.account_id = remap_share.account_id
          AND op.kind = 'remap.create'
          AND op.entity_id = remap_share.remap_id
    )";
pub const PURGE_READER_ACCOUNT: &str = "DELETE FROM remap_share_reader WHERE account_id = ?1 OR reader_id = ?1";
pub const PURGE_READER_OP: &str = "DELETE FROM remap_share_reader
    WHERE NOT EXISTS (
        SELECT 1 FROM remap_share s
        WHERE s.account_id = remap_share_reader.account_id AND s.remap_id = remap_share_reader.remap_id
          AND s.state = 'on'
    )";

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    static ENABLED_OVERRIDE: Cell<Option<bool>> = const { Cell::new(None) };
}

/// RAII guard restoring the previous thread-local remap-sharing override on drop.
#[cfg(any(test, feature = "test-hooks"))]
pub struct RemapSharingGuard(Option<bool>);

#[cfg(any(test, feature = "test-hooks"))]
impl Drop for RemapSharingGuard {
    fn drop(&mut self) {
        ENABLED_OVERRIDE.with(|c| c.set(self.0));
    }
}

/// Tests only: override [`ENABLED`] on the current thread (propagated to worker lanes via
/// `Shared::remap_sharing_for_test`).
#[cfg(any(test, feature = "test-hooks"))]
pub fn set_enabled_for_test(on: bool) -> RemapSharingGuard {
    let prev = ENABLED_OVERRIDE.with(|c| c.replace(Some(on)));
    RemapSharingGuard(prev)
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn enable_for_test() -> RemapSharingGuard {
    set_enabled_for_test(true)
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn disable_for_test() -> RemapSharingGuard {
    set_enabled_for_test(false)
}

fn enabled_from(base: bool, env_val: Option<&str>) -> bool {
    base && env_val != Some("off")
}

/// Whether remap sharing is active on this server (A12).
/// When off, `PUT` is refused and `names` answers nothing; `DELETE`, hooks and the pass still run.
pub fn is_enabled() -> bool {
    #[cfg(any(test, feature = "test-hooks"))]
    let base = ENABLED_OVERRIDE.with(Cell::get).unwrap_or(ENABLED);
    #[cfg(not(any(test, feature = "test-hooks")))]
    let base = ENABLED;
    enabled_from(base, std::env::var("CHORUS_REMAP_SHARING").ok().as_deref())
}

/// One remap's sharing status, returned by `GET`, `PUT`, `DELETE`, and 409 `sharing_changed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Item {
    pub remap_id: String,
    pub state: &'static str,
    pub expect: String,
    pub audience: Option<Value>,
    /// Who the share names, as the owner reads them now, so a device that has not got the remap can
    /// still say which one it is. Only while it is on; null for a member whose row is gone.
    pub from_name: Option<String>,
    pub to_name: Option<String>,
    pub readers: &'static str,
    pub can_share: bool,
    pub reason: Option<String>,
}

/// Response body for `GET /remaps/sharing`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ListResponse {
    pub mode: &'static str,
    pub items: Vec<Item>,
}

/// Errors returned by [`put`] and [`stop`].
#[derive(Debug)]
pub enum ShareError {
    SwitchedOff,
    NotFound,
    Changed(Box<Item>),
    BadAudience,
    CannotShare(String),
    Internal(anyhow::Error),
}

impl From<anyhow::Error> for ShareError {
    fn from(e: anyhow::Error) -> Self {
        ShareError::Internal(e)
    }
}

impl From<rusqlite::Error> for ShareError {
    fn from(e: rusqlite::Error) -> Self {
        ShareError::Internal(e.into())
    }
}

struct ShareRow {
    remap_id: String,
    revision: String,
    state: String,
    from_id: Option<String>,
    to_id: Option<String>,
    audience: Option<String>,
    readers: bool,
}

struct MemberInfo {
    name: String,
    deleted: bool,
    archived: bool,
}

fn fresh_revision() -> String {
    format!("{:032x}", rand::random::<u128>())
}

fn expect_for(row: Option<&ShareRow>, branch: &str) -> String {
    match row {
        Some(r) => r.revision.clone(),
        None => format!("none:{branch}"),
    }
}

fn load_share_rows(conn: &Connection, account: &str) -> rusqlite::Result<BTreeMap<String, ShareRow>> {
    let mut st = conn.prepare_cached(
        "SELECT remap_id, revision, state, from_id, to_id, audience,
                EXISTS (SELECT 1 FROM remap_share_reader r WHERE r.account_id = s.account_id AND r.remap_id = s.remap_id)
         FROM remap_share s WHERE account_id = ?1",
    )?;
    let mut out = BTreeMap::new();
    let mut rows = st.query([account])?;
    while let Some(r) = rows.next()? {
        let row = ShareRow {
            remap_id: r.get(0)?,
            revision: r.get(1)?,
            state: r.get(2)?,
            from_id: r.get(3)?,
            to_id: r.get(4)?,
            audience: r.get(5)?,
            readers: r.get(6)?,
        };
        out.insert(row.remap_id.clone(), row);
    }
    Ok(out)
}

fn load_member(conn: &Connection, account: &str, member_id: &str) -> rusqlite::Result<Option<MemberInfo>> {
    conn.prepare_cached(
        "SELECT name, display_name, deleted_at, archived_at
         FROM member WHERE id = ?1 AND account_id = ?2",
    )?
    .query_row(params![member_id, account], |r| {
        let name: String = r.get(0)?;
        let display: Option<String> = r.get(1)?;
        let deleted: Option<i64> = r.get(2)?;
        let archived: Option<i64> = r.get(3)?;
        let shown = crate::profiles::shown_name(display, Some(name)).unwrap_or_default();
        Ok(MemberInfo { name: shown, deleted: deleted.is_some(), archived: archived.is_some() })
    })
    .optional()
}

/// The owner's own name for one endpoint of a live share. Damage here never hides the share itself.
fn endpoint_name(conn: &Connection, account: &str, member_id: Option<&str>) -> Option<String> {
    let member = load_member(conn, account, member_id?).ok().flatten()?;
    Some(member.name).filter(|name| !name.trim().is_empty())
}

/// Validate and canonicalize an audience JSON value (A4, Plan 3 §3).
fn parse_audience(raw: &Value) -> Result<Value, ShareError> {
    let Some(obj) = raw.as_object() else { return Err(ShareError::BadAudience) };
    let Some(mode) = obj.get("mode").and_then(Value::as_str) else { return Err(ShareError::BadAudience) };
    match mode {
        "server" | "followers" | "following" | "friends" => {
            if obj.len() != 1 {
                return Err(ShareError::BadAudience);
            }
            Ok(json!({"mode": mode}))
        }
        "buckets" => {
            if obj.len() != 2 {
                return Err(ShareError::BadAudience);
            }
            let Some(arr) = obj.get("bucket_ids").and_then(Value::as_array) else {
                return Err(ShareError::BadAudience);
            };
            if arr.is_empty() {
                return Err(ShareError::BadAudience);
            }
            let mut seen = BTreeSet::new();
            let mut ids = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(id) = item.as_str() else { return Err(ShareError::BadAudience) };
                if id.trim().is_empty() || !seen.insert(id) {
                    return Err(ShareError::BadAudience);
                }
                ids.push(id.to_string());
            }
            Ok(json!({"mode": "buckets", "bucket_ids": ids}))
        }
        _ => Err(ShareError::BadAudience),
    }
}

fn bucket_exists(conn: &Connection, account: &str, id: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM bucket WHERE id=?1 AND account_id=?2 AND deleted_at IS NULL)")?
        .query_row([id, account], |r| r.get(0))
}

/// Verify that every bucket in a canonicalized audience exists, is not deleted, and belongs to `account`.
fn check_buckets(conn: &Connection, account: &str, audience: &Value) -> Result<(), ShareError> {
    let Some(ids) = audience.get("bucket_ids").and_then(Value::as_array) else { return Ok(()) };

    for id in ids {
        let Some(bid) = id.as_str() else { return Err(ShareError::BadAudience) };
        let ok = bucket_exists(conn, account, bid)?;
        if !ok {
            return Err(ShareError::CannotShare(ERR_BAD_BUCKET.into()));
        }
    }
    Ok(())
}

/// Checks 4..11 of A4 (non-request-specific eligibility of one owned remap).
/// Returns `Ok((from_id, to_id))` when shareable, or `Err(reason)` with the exact refusal sentence.
fn check_remap(
    conn: &Connection,
    account: &str,
    remap: Option<&Remap>,
    ledger: Option<&Ledger>,
    shares: &BTreeMap<String, ShareRow>,
    now: i64,
) -> Result<(String, String), String> {
    let Some(r) = remap else {
        return Err(ERR_DAMAGED.into());
    };
    let (from_id, to_id) = endpoints(r, ledger, now)?;
    // Validate ownership/existence of both endpoints before revealing any member name or state.
    let from_m = load_member(conn, account, from_id).map_err(|_| ERR_DAMAGED.to_string())?;
    let to_m = load_member(conn, account, to_id).map_err(|_| ERR_DAMAGED.to_string())?;
    let (Some(from_m), Some(to_m)) = (from_m, to_m) else {
        return Err(ERR_DAMAGED.into());
    };
    // 9. a member is deleted (from/to order)
    for m in [&from_m, &to_m] {
        if m.deleted {
            return Err(format!("{} is deleted, so this can’t be shared.", m.name));
        }
    }
    // 10. a member is archived (from/to order)
    for m in [&from_m, &to_m] {
        if m.archived {
            return Err(format!("{} is archived. Unarchive them first.", m.name));
        }
    }
    // 11. a member is in another live share (from/to order)
    for (id, m) in [(from_id, &from_m), (to_id, &to_m)] {
        let clash = shares.values().any(|s| {
            s.state == "on"
                && s.remap_id != r.id
                && (s.from_id.as_deref() == Some(id) || s.to_id.as_deref() == Some(id))
        });
        if clash {
            return Err(format!("{} is already in another remap you share. Stop sharing that one first.", m.name));
        }
    }
    Ok((from_id.to_owned(), to_id.to_owned()))
}

fn endpoints<'a>(r: &'a Remap, ledger: Option<&Ledger>, now: i64) -> Result<(&'a str, &'a str), String> {
    // 4. waiting for or left out by review
    if ledger.is_some_and(|l| l.remap_out.contains(&r.id)) {
        return Err(ERR_WAITING_REVIEW.into());
    }
    // 5. reversed (using ledger override when present)
    let reversed = ledger.and_then(|l| l.reversed_overrides.get(&r.id).copied()).unwrap_or(r.reversed);
    if reversed {
        return Err(ERR_REVERSED.into());
    }
    // 6. more than one entry, mode not recreated/replaced, not one distinct member each way, or an end date
    if r.entries.len() != 1 || r.until_at.is_some() {
        return Err(ERR_SHAPE.into());
    }
    let e = &r.entries[0];
    if !matches!(e.mode, RemapMode::Recreated | RemapMode::Replaced)
        || e.from.len() != 1
        || e.to.len() != 1
        || e.from[0] == e.to[0]
    {
        return Err(ERR_SHAPE.into());
    }
    // 7. past is not heirs
    if e.past != Past::Heirs {
        return Err(ERR_PAST.into());
    }
    // 8. starts later
    if r.effective_at > now {
        return Err(ERR_NOT_STARTED.into());
    }
    Ok((&e.from[0], &e.to[0]))
}

struct ItemCtx<'a> {
    conn: &'a Connection,
    account: &'a str,
    ledger: Option<&'a Ledger>,
    shares: &'a BTreeMap<String, ShareRow>,
    branch: &'a str,
    enabled: bool,
    now: i64,
}

fn build_item(ctx: &ItemCtx<'_>, remap_id: &str, remap: Option<&Remap>) -> Item {
    let row = ctx.shares.get(remap_id);
    let state = match row.map(|r| r.state.as_str()) {
        Some("on") => "on",
        _ => "off",
    };
    let expect = expect_for(row, ctx.branch);
    let audience = if state == "on" {
        row.and_then(|r| r.audience.as_deref()).and_then(|s| serde_json::from_str::<Value>(s).ok())
    } else {
        None
    };
    let named = |id: fn(&ShareRow) -> Option<&str>| {
        endpoint_name(ctx.conn, ctx.account, row.filter(|_| state == "on").and_then(id))
    };
    let (from_name, to_name) = (named(|r| r.from_id.as_deref()), named(|r| r.to_id.as_deref()));
    let (can_share, reason) = if !ctx.enabled {
        (false, Some(ERR_SWITCHED_OFF.into()))
    } else {
        match check_remap(ctx.conn, ctx.account, remap, ctx.ledger, ctx.shares, ctx.now) {
            Ok(_) => (true, None),
            Err(msg) => (false, Some(msg)),
        }
    };
    let readers = if row.is_some_and(|r| r.readers) { "some" } else { "none" };
    Item { remap_id: remap_id.to_string(), state, expect, audience, from_name, to_name, readers, can_share, reason }
}

/// `GET /remaps/sharing` (A4): all owned creates (including held or damaged ones) union retained
/// share rows.
pub fn list(conn: &Connection, account: &str, now: i64) -> anyhow::Result<ListResponse> {
    let enabled = is_enabled();
    let loaded = super::load_with_held(conn, account)?;
    let shares = load_share_rows(conn, account)?;
    let branch = crate::backup::branch(conn)?;
    let ctx = ItemCtx { conn, account, ledger: loaded.ledger.as_ref(), shares: &shares, branch: &branch, enabled, now };
    let mut seen = BTreeSet::new();
    let mut items = Vec::new();
    for r in &loaded.lineage.remaps {
        seen.insert(r.id.as_str());
        items.push(build_item(&ctx, &r.id, Some(r)));
    }
    for id in &loaded.owned_ids {
        if seen.insert(id.as_str()) {
            items.push(build_item(&ctx, id, None));
        }
    }
    for id in shares.keys() {
        if seen.insert(id.as_str()) {
            items.push(build_item(&ctx, id, None));
        }
    }
    Ok(ListResponse { mode: if enabled { "on" } else { "off" }, items })
}

/// `PUT /remaps/{id}/sharing` (A3, A4): share or edit a simple remap in one transaction.
pub fn put(
    conn: &Connection,
    account: &str,
    remap_id: &str,
    expect: Option<&str>,
    audience: &Value,
    now: i64,
) -> Result<Item, ShareError> {
    // 1. switched off
    if !is_enabled() {
        return Err(ShareError::SwitchedOff);
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let loaded = super::load_with_held(&tx, account)?;
    let shares = load_share_rows(&tx, account)?;
    let branch = crate::backup::branch(&tx)?;
    let remap = loaded.lineage.remaps.iter().find(|r| r.id == remap_id);
    let row = shares.get(remap_id);
    let owned = remap.is_some() || loaded.owned_ids.contains(remap_id) || row.is_some();
    // 2. not ours or unknown
    if !owned {
        return Err(ShareError::NotFound);
    }
    // 3. expect differs (or missing)
    let current_expect = expect_for(row, &branch);
    if expect != Some(current_expect.as_str()) {
        let ctx = ItemCtx {
            conn: &tx,
            account,
            ledger: loaded.ledger.as_ref(),
            shares: &shares,
            branch: &branch,
            enabled: true,
            now,
        };
        let item = build_item(&ctx, remap_id, remap);
        return Err(ShareError::Changed(Box::new(item)));
    }
    // 4..11. remap & member eligibility (damaged owned creates have `remap == None` -> 422 ERR_DAMAGED)
    let (from_id, to_id) = match check_remap(&tx, account, remap, loaded.ledger.as_ref(), &shares, now) {
        Ok(pair) => pair,
        Err(msg) => return Err(ShareError::CannotShare(msg)),
    };
    // Audience syntax check (400) and 12. bucket ownership/existence (422)
    let canonical = parse_audience(audience)?;
    check_buckets(&tx, account, &canonical)?;
    let rev = fresh_revision();
    let audience_str = serde_json::to_string(&canonical).map_err(anyhow::Error::from)?;
    tx.prepare_cached(
        "INSERT INTO remap_share (account_id, remap_id, revision, state, from_id, to_id, audience, changed_at)
         VALUES (?1, ?2, ?3, 'on', ?4, ?5, ?6, ?7)
         ON CONFLICT(account_id, remap_id) DO UPDATE SET
            revision = excluded.revision,
            state = 'on',
            from_id = excluded.from_id,
            to_id = excluded.to_id,
            audience = excluded.audience,
            changed_at = excluded.changed_at",
    )?
    .execute(params![account, remap_id, rev, from_id, to_id, audience_str, now])?;
    let share = Live { owner: account, id: remap_id, from: &from_id, to: &to_id, audience: &canonical };
    let readers = settle(&tx, &share, now)?.ok_or_else(|| ShareError::CannotShare(ERR_DAMAGED.into()))?;
    tx.commit()?;
    Ok(Item {
        remap_id: remap_id.to_string(),
        state: "on",
        expect: rev,
        audience: Some(canonical),
        from_name: endpoint_name(conn, account, Some(&from_id)),
        to_name: endpoint_name(conn, account, Some(&to_id)),
        readers,
        can_share: true,
        reason: None,
    })
}

/// `DELETE /remaps/{id}/sharing` (A3, A4): Stop always wins, takes no `expect`, writes an `off`
/// row with a fresh revision even if none existed, and works even when sharing is switched off or
/// projection data is damaged.
pub fn stop(conn: &Connection, account: &str, remap_id: &str, now: i64) -> Result<Item, ShareError> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    // Establish ownership from the keyed register or owned create independently of decoding
    // projection columns or the held ledger, so damaged rows can never block Stop.
    let has_share: bool = tx
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM remap_share WHERE account_id = ?1 AND remap_id = ?2)")?
        .query_row(params![account, remap_id], |r| r.get(0))?;
    let owned = has_share || super::has_owned_create(&tx, account, remap_id)?;
    if !owned {
        return Err(ShareError::NotFound);
    }
    let rev = fresh_revision();
    tx.prepare_cached("DELETE FROM remap_share_reader WHERE account_id = ?1 AND remap_id = ?2")?
        .execute(params![account, remap_id])?;
    tx.prepare_cached(
        "INSERT INTO remap_share (account_id, remap_id, revision, state, from_id, to_id, audience, changed_at)
         VALUES (?1, ?2, ?3, 'off', NULL, NULL, NULL, ?4)
         ON CONFLICT(account_id, remap_id) DO UPDATE SET
            revision = excluded.revision,
            state = 'off',
            from_id = NULL,
            to_id = NULL,
            audience = NULL,
            changed_at = excluded.changed_at",
    )?
    .execute(params![account, remap_id, rev, now])?;
    tx.commit()?;

    let (can_share, reason) = if !is_enabled() {
        (false, Some(ERR_SWITCHED_OFF.into()))
    } else {
        match (super::load_with_held(conn, account), load_share_rows(conn, account)) {
            (Ok(loaded), Ok(shares)) => {
                let remap = loaded.lineage.remaps.iter().find(|r| r.id == remap_id);
                match check_remap(conn, account, remap, loaded.ledger.as_ref(), &shares, now) {
                    Ok(_) => (true, None),
                    Err(msg) => (false, Some(msg)),
                }
            }
            _ => (false, Some(ERR_DAMAGED.into())),
        }
    };
    Ok(Item {
        remap_id: remap_id.to_string(),
        state: "off",
        expect: rev,
        audience: None,
        from_name: None,
        to_name: None,
        readers: "none",
        can_share,
        reason,
    })
}

fn end_live(conn: &Connection, account: &str, remap_id: &str, now: i64) -> anyhow::Result<()> {
    let rev = fresh_revision();
    conn.prepare_cached("DELETE FROM remap_share_reader WHERE account_id = ?1 AND remap_id = ?2")?
        .execute(params![account, remap_id])?;
    conn.prepare_cached(
        "UPDATE remap_share
         SET state = 'off', from_id = NULL, to_id = NULL, audience = NULL, revision = ?3, changed_at = ?4
         WHERE account_id = ?1 AND remap_id = ?2 AND state = 'on'",
    )?
    .execute(params![account, remap_id, rev, now])?;
    Ok(())
}

/// Ingest hook (A6, D-567): called in the changing transaction of `ingest::store` and
/// `ingest::store_unpacked`, whatever the op's clock or standing (and even when sharing is off).
/// Never called from `project.rs`.
pub(crate) fn on_op(conn: &Connection, o: &Op, now: i64) -> anyhow::Result<()> {
    let kind = o.kind.as_str();
    if !matches!(kind, "member.archive" | "member.delete" | "remap.reverse") {
        return Ok(());
    }
    if kind == "remap.reverse" && o.payload.get("reversed").and_then(Value::as_bool) != Some(true) {
        return Ok(());
    }
    let Some(account) = o.scope.strip_prefix("account:") else { return Ok(()) };
    let Some(entity) = o.entity() else { return Ok(()) };
    if kind == "remap.reverse" {
        let live: bool = conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM remap_share WHERE account_id = ?1 AND remap_id = ?2 AND state = 'on')",
            )?
            .query_row(params![account, entity], |r| r.get(0))?;
        if live {
            end_live(conn, account, entity, now)?;
        }
    } else {
        let remaps: Vec<String> = conn
            .prepare_cached(
                "SELECT remap_id FROM remap_share
                 WHERE account_id = ?1 AND state = 'on' AND (from_id = ?2 OR to_id = ?2)",
            )?
            .query_map(params![account, entity], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for remap_id in remaps {
            end_live(conn, account, &remap_id, now)?;
        }
    }
    Ok(())
}

/// Backup restore hook (A10, D-567): delete all readers and turn every share off with a fresh
/// random revision, so two restores of one backup never share revisions or live shares.
pub(crate) fn on_restore(conn: &Connection, now: i64) -> anyhow::Result<()> {
    conn.execute("DELETE FROM remap_share_reader", [])?;
    let keys: Vec<(String, String)> = conn
        .prepare("SELECT account_id, remap_id FROM remap_share")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut upd = conn.prepare(
        "UPDATE remap_share
         SET state = 'off', from_id = NULL, to_id = NULL, audience = NULL, revision = ?3, changed_at = ?4
         WHERE account_id = ?1 AND remap_id = ?2",
    )?;
    for (account_id, remap_id) in keys {
        upd.execute(params![account_id, remap_id, fresh_revision(), now])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_switch_truth_table() {
        const { assert!(ENABLED, "sharing ships on; only a fallback build has it off") };
        assert!(!enabled_from(false, None));
        assert!(!enabled_from(false, Some("on")));
        assert!(!enabled_from(false, Some("1")));
        assert!(!enabled_from(false, Some("off")));
        assert!(enabled_from(true, None));
        assert!(enabled_from(true, Some("on")));
        assert!(!enabled_from(true, Some("off")));
    }

    #[test]
    fn audience_parser_rejects_private_empty_and_malformed() {
        assert!(parse_audience(&json!({"mode": "server"})).is_ok());
        assert!(parse_audience(&json!({"mode": "followers"})).is_ok());
        assert!(parse_audience(&json!({"mode": "following"})).is_ok());
        assert!(parse_audience(&json!({"mode": "friends"})).is_ok());
        assert!(parse_audience(&json!({"mode": "buckets", "bucket_ids": ["b1", "b2"]})).is_ok());

        for bad in [
            json!(null),
            json!("friends"),
            json!({}),
            json!({"mode": "private"}),
            json!({"mode": "unknown"}),
            json!({"mode": "friends", "extra": 1}),
            json!({"mode": "buckets"}),
            json!({"mode": "buckets", "bucket_ids": []}),
            json!({"mode": "buckets", "bucket_ids": [""]}),
            json!({"mode": "buckets", "bucket_ids": ["b1", "b1"]}),
            json!({"mode": "buckets", "bucket_ids": [123]}),
            json!({"mode": "buckets", "bucket_ids": ["b1"], "extra": true}),
        ] {
            assert!(matches!(parse_audience(&bad), Err(ShareError::BadAudience)), "expected BadAudience for {bad}");
        }
    }
}
