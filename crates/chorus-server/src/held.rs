//! Durable held-evidence ledger on the server (`docs/IDENTITY.md` §8, D-544, D-443).
//!
//! One choke point for:
//! - validating stored held-evidence integrity (`integrity_hash` binding checkpoint, `front_held`,
//!   `identity_ledger_win`, and ordered `(seq, id, restored, unproven)` provenance tuples),
//! - independent missing-checkpoint detection and sticky fail-closed quarantine,
//! - live-write projection, rebuild, pre-purge validation, and `verify_rebuild` certification.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use chorus_core::identity::held::{
    self as core_held, Evidence, HELD_RULES_VERSION, Ledger, Part, Pinned, Reason, Resolution,
};
use chorus_core::op::Op;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

mod activation;
pub mod evidence;
pub(crate) mod publication;
mod repair;
pub use activation::{ACTIVATED_SEQ, CannotUse, NEEDS_UPGRADE, began_at, may_use, may_use_file};
pub(crate) use activation::{as_it_was_written, begin, must_have_begun};
#[cfg(any(test, feature = "test-hooks"))]
pub use publication::{
    builds_for_test as publication_builds_for_test, row_is_current_for_test as publication_row_is_current_for_test,
};
pub use repair::{RepairReport, repair_account};
#[cfg(test)]
mod tests;

/// The operator's live switch (D-557). The CLI commits before confirming the change.
pub const PAUSE_KEY: &str = "held_paused";

/// The same setting for admission, startup, check and admin health.
pub fn review_paused(conn: &Connection) -> anyhow::Result<bool> {
    Ok(crate::db::meta(conn, PAUSE_KEY)?.as_deref() == Some("1"))
}

/// `server_meta` key storing the restore erase fence (`seq <= fence` is ineligible for D-262 erase).
pub const ERASE_FENCE_KEY: &str = "held_erase_fence_seq";

/// Purge SQL rules for `data_locations::TABLES` (D-443).
pub const PURGE_CHECKPOINT_ACCOUNT: &str = "DELETE FROM identity_ledger_checkpoint WHERE account_id = ?1";
pub const PURGE_FRONT_HELD_ACCOUNT: &str = "DELETE FROM front_held WHERE account_id = ?1";
pub const PURGE_FRONT_HELD_OP: &str = "DELETE FROM front_held WHERE op_id IN (SELECT id FROM temp.purge_op)";
pub const PURGE_WIN_ACCOUNT: &str = "DELETE FROM identity_ledger_win WHERE account_id = ?1";
pub const PURGE_WIN_OP: &str = "DELETE FROM identity_ledger_win WHERE op_id IN (SELECT id FROM temp.purge_op)";

thread_local! {
    #[cfg(any(test, feature = "test-hooks"))]
    static IDENT3_OVERRIDE: Cell<Option<bool>> = const { Cell::new(None) };
    #[cfg(any(test, feature = "test-hooks"))]
    static NEXT_CAPS: Cell<&'static [&'static str]> = const { Cell::new(&[]) };
    static SUPPRESS_IMPORTING: Cell<bool> = const { Cell::new(false) };
    static OFF_HERE: Cell<bool> = const { Cell::new(false) };
}

/// Held review is off on this thread for as long as this lives: see [`as_it_was_written`], which alone makes one.
pub(crate) struct HeldOff(bool);

impl HeldOff {
    fn new() -> HeldOff {
        HeldOff(OFF_HERE.with(|c| c.replace(true)))
    }
}

impl Drop for HeldOff {
    fn drop(&mut self) {
        OFF_HERE.with(|c| c.set(self.0));
    }
}

/// RAII guard suppressing held-ledger reads/quarantine while `import_account` stages ops
/// (Astra H4: prevents mid-import missing-checkpoint quarantine before `fold_after_import`).
pub(crate) struct ImportSuppressGuard(bool);

impl Drop for ImportSuppressGuard {
    fn drop(&mut self) {
        SUPPRESS_IMPORTING.with(|c| c.set(self.0));
    }
}

pub(crate) fn suppress_during_import() -> ImportSuppressGuard {
    let prev = SUPPRESS_IMPORTING.with(|c| c.replace(true));
    ImportSuppressGuard(prev)
}

fn is_suppressed_for_import() -> bool {
    SUPPRESS_IMPORTING.with(Cell::get)
}

/// Whether held-evidence processing is active: `CAP_IDENT3` in `ENABLED_CAPS_FOR_RELEASE`, unless this thread judges
/// data of the release before ([`as_it_was_written`]) or a test says otherwise ([`set_ident3_for_test`]).
pub fn is_enabled() -> bool {
    if OFF_HERE.with(Cell::get) {
        return false;
    }
    #[cfg(any(test, feature = "test-hooks"))]
    if let Some(v) = IDENT3_OVERRIDE.with(Cell::get) {
        return v;
    }
    chorus_core::sync::ENABLED_CAPS_FOR_RELEASE.contains(&chorus_core::sync::CAP_IDENT3)
}

/// The capabilities that are on here: the release's (`ENABLED_CAPS_FOR_RELEASE`), with `ident3` exactly when held
/// review runs ([`is_enabled`]). What an account needs is worked out under these (`accounts::sync_needs`), and a
/// Welcome names them, so the two never differ. In a build without test hooks this is the release's own set.
pub fn enabled_caps() -> Vec<&'static str> {
    let ident3 = chorus_core::sync::CAP_IDENT3;
    let release = chorus_core::sync::ENABLED_CAPS_FOR_RELEASE.iter().copied();
    #[cfg(any(test, feature = "test-hooks"))]
    let release = {
        let next = NEXT_CAPS.with(Cell::get).iter().copied();
        release.chain(next.filter(|c| !chorus_core::sync::ENABLED_CAPS_FOR_RELEASE.contains(c)))
    };
    if is_enabled() == chorus_core::sync::ENABLED_CAPS_FOR_RELEASE.contains(&ident3) {
        return release.collect();
    }
    release.filter(|c| *c != ident3).chain(is_enabled().then_some(ident3)).collect()
}

/// [`enable_next_caps_for_test`] until it is dropped.
#[cfg(any(test, feature = "test-hooks"))]
pub struct NextCapsGuard {
    prev: &'static [&'static str],
    _not_send: std::marker::PhantomData<*mut ()>,
}

#[cfg(any(test, feature = "test-hooks"))]
impl Drop for NextCapsGuard {
    fn drop(&mut self) {
        NEXT_CAPS.with(|c| c.set(self.prev));
    }
}

/// The release with `caps` on as well, on the current thread until the guard is dropped: a capability is on for
/// tests before the release that turns it on, and off again to rehearse the way back.
#[cfg(any(test, feature = "test-hooks"))]
pub fn enable_next_caps_for_test(caps: &'static [&'static str]) -> NextCapsGuard {
    NextCapsGuard { prev: NEXT_CAPS.with(|c| c.replace(caps)), _not_send: std::marker::PhantomData }
}

/// The capability names a Welcome acknowledges (D-536, SYNC §6.2), sorted: a device folds held evidence only under
/// a Welcome that names `ident3`.
pub fn welcome_caps() -> Vec<String> {
    let mut caps: Vec<String> = enabled_caps().into_iter().map(str::to_string).collect();
    caps.sort();
    caps
}

/// Non-`Send` RAII guard enabling `CAP_IDENT3` held-ledger paths on the current thread for tests
/// (gated behind `cfg(test)` / `feature = "test-hooks"` so production builds carry no override).
#[cfg(any(test, feature = "test-hooks"))]
pub struct Ident3Guard {
    prev: Option<bool>,
    _not_send: std::marker::PhantomData<*mut ()>,
}

#[cfg(any(test, feature = "test-hooks"))]
impl Drop for Ident3Guard {
    fn drop(&mut self) {
        IDENT3_OVERRIDE.with(|c| c.set(self.prev));
    }
}

/// Enable held-ledger processing on the current thread until the returned guard is dropped.
#[cfg(any(test, feature = "test-hooks"))]
pub fn enable_ident3_for_test() -> Ident3Guard {
    let prev = IDENT3_OVERRIDE.with(|c| c.replace(Some(true)));
    Ident3Guard { prev, _not_send: std::marker::PhantomData }
}

/// Held review on, or off as in the release before, on the current thread until the guard is dropped.
#[cfg(any(test, feature = "test-hooks"))]
pub fn set_ident3_for_test(on: bool) -> Ident3Guard {
    if on { enable_ident3_for_test() } else { disable_ident3_for_test() }
}

/// The other way round: as a release that does not run held review.
#[cfg(any(test, feature = "test-hooks"))]
pub fn disable_ident3_for_test() -> Ident3Guard {
    let prev = IDENT3_OVERRIDE.with(|c| c.replace(Some(false)));
    Ident3Guard { prev, _not_send: std::marker::PhantomData }
}

/// Current restore erase fence sequence (0 when unset).
pub fn erase_fence_seq(conn: &Connection) -> anyhow::Result<i64> {
    Ok(crate::db::meta(conn, ERASE_FENCE_KEY)?.and_then(|v| v.trim().parse::<i64>().ok()).unwrap_or(0))
}

/// Advance the restore erase fence to `MAX(existing, max_seq)`.
pub fn advance_erase_fence(conn: &Connection, max_seq: i64) -> anyhow::Result<i64> {
    let cur = erase_fence_seq(conn)?;
    let next = cur.max(max_seq);
    crate::db::set_meta(conn, ERASE_FENCE_KEY, &next.to_string())?;
    Ok(next)
}

/// Whether the account's checkpoint carries the quarantine mark: then nothing about its fronts may
/// leave it, whatever its log says (D-544), and [`publication::published`] reads no op.
pub(crate) fn marked_quarantined(conn: &Connection, account: &str) -> anyhow::Result<bool> {
    if !is_enabled() || is_suppressed_for_import() {
        return Ok(false);
    }
    Ok(conn
        .prepare_cached("SELECT quarantined FROM identity_ledger_checkpoint WHERE account_id = ?1")?
        .query_row([account], |r| r.get::<_, i64>(0))
        .optional()?
        .is_some_and(|q| q != 0))
}

/// A reader's connection (`Db::read()` sets `query_only`): it may fold, never write.
fn read_only(conn: &Connection) -> anyhow::Result<bool> {
    Ok(conn.is_readonly("main")? || conn.pragma_query_value(None, "query_only", |r| r.get::<_, bool>(0))?)
}

/// Whether `account` currently has a row in `identity_ledger_checkpoint`.
pub fn has_checkpoint(conn: &Connection, account: &str) -> anyhow::Result<bool> {
    if !is_enabled() {
        return Ok(false);
    }
    Ok(conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM identity_ledger_checkpoint WHERE account_id = ?1)")?
        .query_row([account], |r| r.get(0))?)
}

/// Every account with a row in `identity_ledger_checkpoint`.
pub fn checkpoint_accounts(conn: &Connection) -> anyhow::Result<Vec<String>> {
    if !is_enabled() {
        return Ok(Vec::new());
    }
    let mut st = conn.prepare("SELECT account_id FROM identity_ledger_checkpoint ORDER BY account_id")?;
    let rows = st.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// One newly released front transition (IDENTITY §8.5 released-cause list), keyed by
/// `(item_id, resolution_op_id)` and carrying the target op's original time and `notify` policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleasedCause {
    pub item_id: String,
    pub resolution_op_id: String,
    pub target_op_id: String,
    /// The ops that fold for it: the target itself, or those it was placed as. Undoing the release
    /// undoes one of these.
    pub folds: Vec<String>,
    /// If it was let in until now in another form: every other form it ever had ([`other_forms`]), since what followers
    /// were told of an earlier one may still stand in their rows.
    pub instead: Vec<String>,
    pub front_id: String,
    pub occurred_at: i64,
    pub tz_offset_min: i32,
    pub notify: chorus_core::front::Notify,
}

/// How `op_id` stands in the fold: as it is, or through these replacements; `None`: it is held out.
fn folds_as<'a>(ledger: &'a Ledger, op_id: &str) -> Option<&'a [String]> {
    match ledger.outcomes.get(op_id) {
        None | Some(core_held::Outcome::Applied) => Some(&[]),
        Some(core_held::Outcome::Replaced { by }) if by.iter().all(|id| ledger.mask.selected.contains(id)) => Some(by),
        _ => None,
    }
}

/// Whether `o` is held out of the fold or is an unselected replacement (`replaces` non-empty, not
/// in `mask.selected`): such ops fire no follower, space, own-switch, or handover hooks (§8.5).
pub fn is_op_held_or_unselected(ledger: Option<&Ledger>, o: &Op) -> bool {
    if o.kind == "front.change" && o.v == 2 {
        return !ledger.is_some_and(|l| l.mask.selected.contains(&o.id));
    }
    ledger.is_some_and(|l| l.mask.out.contains(&o.id))
}

/// Compute the explicit released-cause list (IDENTITY §8.5) for a live `front.review_resolve` v2
/// or completing replacement op `trigger_op_id`, comparing `before` vs `after` ledgers.
pub fn released_causes(
    conn: &Connection,
    account: &str,
    trigger_op_id: &str,
    before: Option<&Ledger>,
    after: Option<&Ledger>,
) -> anyhow::Result<Vec<ReleasedCause>> {
    let Some(after) = after else { return Ok(Vec::new()) };
    if after.quarantined {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for (op_id, outcome) in &after.outcomes {
        let Some(now) = folds_as(after, op_id) else { continue };
        // placed again by other replacements is a release too: followers have the old placement
        let was = before.and_then(|prev| folds_as(prev, op_id));
        if was == Some(now) {
            continue;
        }
        let forms = |by: &[String]| if by.is_empty() { vec![op_id.clone()] } else { by.to_vec() };
        let Some(target_op) = crate::oplog::by_id(conn, op_id)? else { continue };
        if !target_op.kind.starts_with("front.") || target_op.kind == "front.review_resolve" {
            continue;
        }
        let Ok(Some(ev)) = chorus_core::front_history::Event::from_op(account, &target_op) else { continue };
        let notify = match &ev.action {
            chorus_core::front_history::Action::Change(
                chorus_core::front_history::Change::Switch { notify, .. }
                | chorus_core::front_history::Change::Add { notify, .. }
                | chorus_core::front_history::Change::Remove { notify, .. },
            ) => *notify,
            _ => chorus_core::front::Notify::Default,
        };
        // Identify the item and resolution op responsible for this transition.
        let (item_id, resolution_op_id) = after
            .items
            .iter()
            .find(|i| i.op_id == *op_id && i.resolution_op.as_deref() == Some(trigger_op_id))
            .or_else(|| {
                after.items.iter().find(|i| {
                    i.op_id == *op_id
                        && matches!(
                            (outcome, i.resolution),
                            (core_held::Outcome::Applied, Some(Resolution::Apply))
                                | (core_held::Outcome::Replaced { .. }, Some(Resolution::Replaced))
                        )
                })
            })
            .map(|i| (i.item_id.clone(), i.resolution_op.clone().unwrap_or_else(|| trigger_op_id.to_string())))
            .unwrap_or_else(|| (op_id.clone(), trigger_op_id.to_string()));
        // (placed again and again, followers may only have been told of the first)
        let items: Vec<&str> = after.items.iter().filter(|i| i.op_id == *op_id).map(|i| i.item_id.as_str()).collect();
        let instead = match was {
            Some(_) => other_forms(conn, account, after, &items, &BTreeSet::new())?.into_iter().collect(),
            None => Vec::new(),
        };
        out.push(ReleasedCause {
            item_id,
            resolution_op_id,
            target_op_id: op_id.clone(),
            folds: forms(now),
            instead,
            front_id: ev.front_id,
            occurred_at: ev.occurred_at,
            tz_offset_min: ev.tz_offset_min,
            notify,
        });
    }
    Ok(out)
}

/// The ops that a live decision took out of the account's front again: a switch that had been let in and is
/// set aside, or what it was placed as; with every other form it had and has no more, the switch itself and
/// each placement, so that what followers knew before all of them comes back.
pub fn taken_back(
    conn: &Connection,
    account: &str,
    before: Option<&Ledger>,
    after: Option<&Ledger>,
) -> anyhow::Result<Vec<String>> {
    let (Some(before), Some(after)) = (before, after.filter(|l| !l.quarantined)) else { return Ok(Vec::new()) };
    let went: BTreeSet<&String> = after.mask.out.difference(&before.mask.out).collect();
    let placed: BTreeSet<&String> = before.mask.selected.difference(&after.mask.selected).collect();
    let items: Vec<&str> = after.items.iter().filter(|i| went.contains(&i.op_id)).map(|i| i.item_id.as_str()).collect();
    let mut out: BTreeSet<String> = went.into_iter().cloned().collect();
    out.extend(other_forms(conn, account, after, &items, &placed)?);
    Ok(out.into_iter().collect())
}

/// Every form that `items`, and the items that were placed as one of `placed`, have or had, and that doesn't count
/// `after`: each placement, and the held switch itself.
fn other_forms(
    conn: &Connection,
    account: &str,
    after: &Ledger,
    items: &[&str],
    placed: &BTreeSet<&String>,
) -> anyhow::Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    if placed.is_empty() && items.is_empty() {
        return Ok(out);
    }
    // the placements, and what each was placed for
    let mut st = conn.prepare_cached(
        "WITH item(id) AS (SELECT value FROM json_each(?3) UNION
                           SELECT r.value FROM op, json_each(op.payload, '$.replaces') r
                            WHERE op.id IN (SELECT value FROM json_each(?2)))
         SELECT op.id, r.value FROM op, json_each(op.payload, '$.replaces') r
          WHERE scope = 'account:' || ?1 AND kind = 'front.change' AND v = 2 AND status = 'applied'
            AND r.value IN (SELECT id FROM item)",
    )?;
    let named = rusqlite::params![account, serde_json::to_string(placed)?, serde_json::to_string(items)?];
    let forms = st.query_map(named, |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for form in forms {
        let (placement, item) = form?;
        let switch = core_held::parse_item(&item).map(|i| i.op_id.to_string());
        out.extend(switch.filter(|id| after.mask.out.contains(id)));
        out.extend(Some(placement).filter(|id| !after.mask.selected.contains(id)));
    }
    Ok(out)
}

/// Whether an op kind/payload can affect an account's held ledger.
pub fn is_held_relevant_op(o: &Op) -> bool {
    core_held::is_relevant(o)
}

fn is_deciding_kind(kind: &str) -> bool {
    kind.starts_with("front.") || kind.starts_with("remap.")
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CheckpointRow {
    account_id: String,
    t_held_op: Option<String>,
    t_held: Option<i64>,
    t_held_unproven: bool,
    through_seq: Option<i64>,
    rules: i64,
    integrity_hash: String,
    quarantined: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HeldRow {
    item_id: String,
    op_id: String,
    kind: String,
    front_id: Option<String>,
    reason: String,
    detail: String,
    decided_by: String,
    at_ingest: bool,
    applied: bool,
    resolution: Option<String>,
    resolution_op: Option<String>,
    by: String,
    resolved_hlc: Option<String>,
}

fn reason_str(r: Reason) -> &'static str {
    match r {
        Reason::Late => "late",
        Reason::Locked => "locked",
        Reason::Unsettled => "unsettled",
        Reason::Lineage => "lineage",
        Reason::Restored => "restored",
    }
}

fn parse_reason(s: &str) -> Option<Reason> {
    Some(match s {
        "late" => Reason::Late,
        "locked" => Reason::Locked,
        "unsettled" => Reason::Unsettled,
        "lineage" => Reason::Lineage,
        "restored" => Reason::Restored,
        _ => return None,
    })
}

fn resolution_str(r: Resolution) -> &'static str {
    match r {
        Resolution::Apply => "apply",
        Resolution::Discard => "discard",
        Resolution::Hold => "hold",
        Resolution::Replaced => "replaced",
        Resolution::Erase => "erase",
    }
}

fn load_checkpoint(conn: &Connection, account: &str) -> anyhow::Result<Option<CheckpointRow>> {
    Ok(conn
        .prepare_cached(
            "SELECT account_id, t_held_op, t_held, t_held_unproven, through_seq, rules, integrity_hash, quarantined
             FROM identity_ledger_checkpoint WHERE account_id = ?1",
        )?
        .query_row([account], |r| {
            Ok(CheckpointRow {
                account_id: r.get(0)?,
                t_held_op: r.get(1)?,
                t_held: r.get(2)?,
                t_held_unproven: r.get::<_, i64>(3)? != 0,
                through_seq: r.get(4)?,
                rules: r.get(5)?,
                integrity_hash: r.get(6)?,
                quarantined: r.get::<_, i64>(7)? != 0,
            })
        })
        .optional()?)
}

fn load_held_rows(conn: &Connection, account: &str) -> anyhow::Result<Vec<HeldRow>> {
    let mut st = conn.prepare_cached(
        "SELECT item_id, op_id, kind, front_id, reason, detail, decided_by, at_ingest, applied,
                resolution, resolution_op, by, resolved_hlc
         FROM front_held WHERE account_id = ?1 ORDER BY item_id ASC",
    )?;
    let rows = st.query_map([account], |r| {
        Ok(HeldRow {
            item_id: r.get(0)?,
            op_id: r.get(1)?,
            kind: r.get(2)?,
            front_id: r.get(3)?,
            reason: r.get(4)?,
            detail: r.get(5)?,
            decided_by: r.get(6)?,
            at_ingest: r.get::<_, i64>(7)? != 0,
            applied: r.get::<_, i64>(8)? != 0,
            resolution: r.get(9)?,
            resolution_op: r.get(10)?,
            by: r.get(11)?,
            resolved_hlc: r.get(12)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn load_win_rows(conn: &Connection, account: &str) -> anyhow::Result<Vec<String>> {
    let mut st =
        conn.prepare_cached("SELECT op_id FROM identity_ledger_win WHERE account_id = ?1 ORDER BY op_id ASC")?;
    let rows = st.query_map([account], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn load_provenance_tuples(conn: &Connection, account: &str) -> anyhow::Result<Vec<(i64, String, i64, i64)>> {
    let scope = format!("account:{account}");
    let mut st = conn.prepare_cached(
        "SELECT seq, id, restored, unproven FROM op
         WHERE scope = ?1 AND (restored = 1 OR unproven = 1)
         ORDER BY seq ASC, id ASC",
    )?;
    let rows = st.query_map([scope], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn hash_str(h: &mut Sha256, s: &str) {
    h.update((s.len() as u32).to_le_bytes());
    h.update(s.as_bytes());
}

fn hash_opt_str(h: &mut Sha256, s: Option<&str>) {
    match s {
        None => h.update([0u8]),
        Some(v) => {
            h.update([1u8]);
            hash_str(h, v);
        }
    }
}

fn hash_opt_i64(h: &mut Sha256, v: Option<i64>) {
    match v {
        None => h.update([0u8]),
        Some(n) => {
            h.update([1u8]);
            h.update(n.to_le_bytes());
        }
    }
}

fn compute_digest(
    cp: &CheckpointRow,
    held_rows: &[HeldRow],
    win_rows: &[String],
    provenance: &[(i64, String, i64, i64)],
) -> String {
    let mut h = Sha256::new();
    h.update(b"chorus-held-evidence-v1\0");
    hash_str(&mut h, &cp.account_id);
    hash_opt_str(&mut h, cp.t_held_op.as_deref());
    hash_opt_i64(&mut h, cp.t_held);
    h.update([u8::from(cp.t_held_unproven)]);
    hash_opt_i64(&mut h, cp.through_seq);
    h.update(cp.rules.to_le_bytes());

    h.update((held_rows.len() as u32).to_le_bytes());
    for r in held_rows {
        hash_str(&mut h, &r.item_id);
        hash_str(&mut h, &r.op_id);
        hash_str(&mut h, &r.kind);
        hash_opt_str(&mut h, r.front_id.as_deref());
        hash_str(&mut h, &r.reason);
        hash_str(&mut h, &r.detail);
        hash_str(&mut h, &r.decided_by);
        h.update([u8::from(r.at_ingest), u8::from(r.applied)]);
        hash_opt_str(&mut h, r.resolution.as_deref());
        hash_opt_str(&mut h, r.resolution_op.as_deref());
        hash_str(&mut h, &r.by);
        hash_opt_str(&mut h, r.resolved_hlc.as_deref());
    }

    h.update((win_rows.len() as u32).to_le_bytes());
    for w in win_rows {
        hash_str(&mut h, w);
    }

    h.update((provenance.len() as u32).to_le_bytes());
    for (seq, id, restored, unproven) in provenance {
        h.update(seq.to_le_bytes());
        hash_str(&mut h, id);
        h.update(restored.to_le_bytes());
        h.update(unproven.to_le_bytes());
    }
    crate::hex(&h.finalize())
}

/// Test helper: compute the exact canonical `integrity_hash` for an account's stored rows.
pub fn compute_integrity_hash_for_test(conn: &Connection, account: &str) -> anyhow::Result<String> {
    let cp = load_checkpoint(conn, account)?.ok_or_else(|| anyhow::anyhow!("no checkpoint for {account}"))?;
    let held_rows = load_held_rows(conn, account)?;
    let win_rows = load_win_rows(conn, account)?;
    let prov = load_provenance_tuples(conn, account)?;
    Ok(compute_digest(&cp, &held_rows, &win_rows, &prov))
}

/// Test helper: every row of `table`, in a stable order, as text.
#[cfg(any(test, feature = "test-hooks"))]
pub fn table_text_for_test(conn: &Connection, table: &str) -> anyhow::Result<String> {
    let mut st = conn.prepare(&format!("SELECT * FROM {table}"))?;
    let n = st.column_count();
    let mut rows = st
        .query_map([], |r| {
            (0..n)
                .map(|i| {
                    Ok(match r.get_ref(i)? {
                        rusqlite::types::ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
                        other => format!("{other:?}"),
                    })
                })
                .collect::<rusqlite::Result<Vec<_>>>()
        })?
        .map(|r| r.map(|v| v.join("|")))
        .collect::<Result<Vec<_>, _>>()?;
    rows.sort();
    Ok(rows.join("\n"))
}

/// Purge override map matching `project::rebuild_within`.
pub type PurgeOverrides = (Arc<HashSet<String>>, String);

/// The columns of a ledger op, in the order [`ledger_op`] reads them.
const LEDGER_COLUMNS: &str = "seq, id, scope, kind, entity_id, payload, v, hlc, account_id, device_id, member_id,
     occurred_at, device_at, tz_offset_min, mono, boot_id, time_source, seen_seq, received_at, restored, unproven";

/// The ops the ledger reads, as SQL: an account's front, remap and pref ops (the prefs are narrowed to
/// `identity.holds_on` by [`ledger_op`]).
const LEDGER_KINDS: &str = "(kind GLOB 'front.*' OR kind GLOB 'remap.*' OR kind = 'pref.set')";

/// Rule 2 of the frontier (`core_held::fold_frontier`) as the partial index `op_held_frontier` (0049)
/// states it. A query names it word for word, or SQLite does not use the index.
pub(crate) const HELD_FRONTIER_WHERE: &str = "status = 'applied' AND (kind IN ('remap.create', 'remap.reverse')
        OR (kind GLOB 'front.*' AND (v <> 1 OR restored = 1 OR unproven = 1)))";

/// The corrections of an op, as the partial index `op_front_target` (0049) states them.
pub(crate) const FRONT_TARGET_WHERE: &str =
    "status = 'applied' AND kind GLOB 'front.*' AND json_extract(payload, '$.target_op_id') IS NOT NULL";

/// The `identity.holds_on` prefs and their tombstones, as the partial index `op_holds_on_scope` states them.
const HOLDS_ON_WHERE: &str = "status = 'applied' AND kind = 'pref.set'
           AND json_valid(payload) AND json_extract(payload, '$.key') = 'identity.holds_on'";

/// The purged ops among them, as the partial index `op_purged_ledger` (0051) states them.
fn purged_where() -> String {
    format!("status = 'applied' AND {LEDGER_KINDS} AND {}", crate::data_locations::is_purged_sql("op"))
}

/// The two questions about them: which there are up to a seq ([`evidence`]), and whether there is any that
/// counts for the account's evidence ([`account_has_purged_held_op`]).
fn purged_statements() -> [String; 2] {
    let purged = purged_where();
    [
        format!("SELECT id, kind, payload FROM op WHERE scope = ?1 AND seq <= ?2 AND {purged}"),
        format!(
            "SELECT EXISTS(SELECT 1 FROM op WHERE scope = ?1 AND {purged}
               AND (kind GLOB 'front.*' OR kind GLOB 'remap.*' OR id = ?2))"
        ),
    ]
}

thread_local! {
    static WHOLE_LOADS: Cell<u64> = const { Cell::new(0) };
    /// Those of them on a connection that may write: on a server, under the write lock.
    static LOCKED_LOADS: Cell<u64> = const { Cell::new(0) };
}

/// How often this thread read an account's whole log for its ledger. Every whole fold starts with one.
#[cfg(any(test, feature = "test-hooks"))]
pub fn whole_loads_for_test() -> u64 {
    WHOLE_LOADS.with(Cell::get)
}

/// [`whole_loads_for_test`], of those that kept the writer.
#[cfg(any(test, feature = "test-hooks"))]
pub fn locked_loads_for_test() -> u64 {
    LOCKED_LOADS.with(Cell::get)
}

/// One row of `LEDGER_COLUMNS` as an op, with whether its provenance is unproven; `None`: a pref that
/// is not about `identity.holds_on`, which the ledger never reads.
fn ledger_op(r: &rusqlite::Row<'_>, overrides: Option<&PurgeOverrides>) -> anyhow::Result<Option<(Op, bool)>> {
    let id: String = r.get(1)?;
    let kind: String = r.get(3)?;
    let raw: String = r.get(5)?;
    let payload_str = match overrides {
        Some((set, purged)) if set.contains(&id) => purged_payload(&kind, &raw, purged),
        _ => raw,
    };
    let payload = crate::oplog::parse_payload(&payload_str);
    if kind == "pref.set"
        && payload.get(chorus_core::op::PREF_TOMBSTONE_KEY).and_then(|v| v.as_str()) != Some(core_held::HOLDS_ON)
    {
        return Ok(None);
    }
    let hlc_str: String = r.get(7)?;
    let ts: String = r.get(16)?;
    let unproven = r.get::<_, i64>(19)? != 0 || r.get::<_, i64>(20)? != 0;
    let op = Op {
        seq: Some(r.get(0)?),
        id,
        scope: r.get(2)?,
        kind,
        entity_id: r.get(4)?,
        payload,
        v: r.get(6)?,
        hlc: hlc_str.parse().unwrap_or_default(),
        account_id: Some(r.get(8)?),
        device_id: Some(r.get(9)?),
        member_id: r.get(10)?,
        occurred_at: Some(r.get(11)?),
        device_at: r.get(12)?,
        tz_offset_min: r.get(13)?,
        mono: r.get(14)?,
        boot_id: r.get(15)?,
        time_source: if ts == "user" {
            chorus_core::time::TimeSource::User
        } else {
            chorus_core::time::TimeSource::Auto
        },
        seen_seq: r.get(17)?,
        received_at: Some(r.get(18)?),
        // D-547: which ops travelled together is not kept in the log
        unit: Vec::new(),
    };
    Ok(Some((op, unproven)))
}

/// Every ledger op a statement returns, into `into` by id.
fn read_ledger_ops(
    st: &mut rusqlite::CachedStatement<'_>,
    params: impl rusqlite::Params,
    into: &mut BTreeMap<String, (Op, bool)>,
) -> anyhow::Result<()> {
    let mut rows = st.query(params)?;
    while let Some(r) = rows.next()? {
        if let Some((op, unproven)) = ledger_op(r, None)? {
            into.insert(op.id.clone(), (op, unproven));
        }
    }
    Ok(())
}

/// The account's **whole** log as the ledger reads it, with the unproven op ids; purge overrides
/// applied. Only what must not trust the stored evidence, or must see every op, reads this (the
/// D-443 scan in `access_choke_point.rs` names them): the turn-on, a frontier that needs the whole log,
/// quarantine, rebuild, import, repair, the backup check, and [`load_whole_ledger`].
pub(crate) fn load_whole_log(
    conn: &Connection,
    account: &str,
    overrides: Option<&PurgeOverrides>,
) -> anyhow::Result<(Vec<Op>, BTreeSet<String>)> {
    WHOLE_LOADS.with(|c| c.set(c.get() + 1));
    if !read_only(conn)? {
        LOCKED_LOADS.with(|c| c.set(c.get() + 1));
    }
    let scope = format!("account:{account}");
    let mut st = conn.prepare_cached(&format!(
        "SELECT {LEDGER_COLUMNS} FROM op WHERE scope = ?1 AND status = 'applied' AND {LEDGER_KINDS}
         ORDER BY seq ASC, id ASC"
    ))?;
    let mut ops = Vec::new();
    let mut unproven = BTreeSet::new();
    let mut rows = st.query([&scope])?;
    while let Some(r) = rows.next()? {
        if let Some((op, u)) = ledger_op(r, overrides)? {
            if u {
                unproven.insert(op.id.clone());
            }
            ops.push(op);
        }
    }
    Ok((ops, unproven))
}

/// The statements [`load_frontier`] reads with: rule 2 by `op_held_frontier`, the turn-on prefs by
/// `op_holds_on_scope`, rule 3 by `op_scope_seq`, ops named by id, and corrections by `op_front_target`.
/// An id that names an op of another kind or account finds nothing, as in the whole log.
fn frontier_statements() -> [String; 5] {
    [
        format!("SELECT {LEDGER_COLUMNS} FROM op WHERE scope = ?1 AND {HELD_FRONTIER_WHERE}"),
        format!("SELECT {LEDGER_COLUMNS} FROM op WHERE scope = ?1 AND {HOLDS_ON_WHERE}"),
        format!(
            "SELECT {LEDGER_COLUMNS} FROM op WHERE scope = ?1 AND seq > ?2 AND status = 'applied' AND {LEDGER_KINDS}"
        ),
        format!(
            "SELECT {LEDGER_COLUMNS} FROM op WHERE id = ?1 AND scope = ?2 AND status = 'applied' AND {LEDGER_KINDS}"
        ),
        format!(
            "SELECT {LEDGER_COLUMNS} FROM op WHERE json_extract(payload, '$.target_op_id') = ?1 AND {FRONT_TARGET_WHERE}
               AND scope = ?2"
        ),
    ]
}

/// The account's **frontier** under stored evidence (`core_held::fold_frontier`, rules 1 to 5), with
/// the unproven op ids: what can still change an answer, read through the indexes of 0049, never the
/// whole log. `evidence` is what [`validate_bindings`] read; with no `through_seq` every op is past it.
fn load_frontier(conn: &Connection, account: &str, evidence: &Evidence) -> anyhow::Result<(Vec<Op>, BTreeSet<String>)> {
    let scope = format!("account:{account}");
    let [indexed, holds_on, past, by_id, corrections] = frontier_statements();
    let mut found: BTreeMap<String, (Op, bool)> = BTreeMap::new();
    // rule 2: remaps, front ops other than v1, unproven front ops; the turn-on prefs
    read_ledger_ops(&mut conn.prepare_cached(&indexed)?, [&scope], &mut found)?;
    read_ledger_ops(&mut conn.prepare_cached(&holds_on)?, [&scope], &mut found)?;
    // rule 3: everything the evidence has not judged, the op being written among it
    let through = evidence.through_seq.unwrap_or(0);
    read_ledger_ops(&mut conn.prepare_cached(&past)?, params![&scope, through], &mut found)?;
    // rule 1: what the evidence names
    let mut wanted: Vec<String> = evidence.t_held_op.iter().cloned().collect();
    for p in evidence.items.values() {
        wanted.push(p.op_id.clone());
        wanted.push(p.decided_by.clone());
    }
    wanted.extend(evidence.applied.iter().cloned());
    wanted.extend(evidence.ever_won.iter().cloned());
    // rules 4 and 5, until nothing new comes in
    let mut expanded: HashSet<String> = HashSet::new();
    loop {
        for id in wanted.drain(..) {
            if !found.contains_key(&id) {
                let mut st = conn.prepare_cached(&by_id)?;
                read_ledger_ops(&mut st, params![&id, &scope], &mut found)?;
            }
        }
        let fresh: Vec<String> = found.keys().filter(|id| !expanded.contains(*id)).cloned().collect();
        if fresh.is_empty() {
            break;
        }
        for id in fresh {
            let (op, _) = &found[&id];
            wanted.extend(core_held::frontier_names(op));
            if op.kind.starts_with("front.") {
                read_ledger_ops(&mut conn.prepare_cached(&corrections)?, params![&id, &scope], &mut found)?;
            }
            expanded.insert(id);
        }
    }
    let mut ops: Vec<(Op, bool)> = found.into_values().collect();
    ops.sort_by(|a, b| (a.0.seq, &a.0.id).cmp(&(b.0.seq, &b.0.id)));
    let unproven = ops.iter().filter(|(_, u)| *u).map(|(o, _)| o.id.clone()).collect();
    Ok((ops.into_iter().map(|(o, _)| o).collect(), unproven))
}

fn pref_payload_is_holds_on_or_tombstone(v: u32, payload: &serde_json::Value) -> bool {
    let key = payload.get(chorus_core::op::PREF_TOMBSTONE_KEY).and_then(|v| v.as_str());
    if key != Some(core_held::HOLDS_ON) {
        return false;
    }
    if chorus_core::op::is_purged(payload) {
        return true;
    }
    v == 1
        && payload.get("value") == Some(&serde_json::Value::Bool(true))
        && payload.get("device").and_then(|v| v.as_str()) == Some("")
}

/// What a purge under way makes of an op's payload `orig`, for those who still read it from the committed log: a
/// tombstone that is there already stays as it is, and a preference's keeps its name (D-546).
/// `purged` is the bare one.
pub(crate) fn purged_payload(kind: &str, orig: &str, purged: &str) -> String {
    let orig_val = crate::oplog::parse_payload(orig);
    if chorus_core::op::is_purged(&orig_val) {
        return orig.to_string();
    }
    if kind == "pref.set"
        && let Some(key) = orig_val.get(chorus_core::op::PREF_TOMBSTONE_KEY).and_then(|v| v.as_str())
    {
        return serde_json::json!({"purged": true, "key": key}).to_string();
    }
    purged.to_string()
}

fn has_holds_on_or_tombstone_op(
    conn: &Connection,
    account: &str,
    exclude_op_id: Option<&str>,
    overrides: Option<&PurgeOverrides>,
) -> anyhow::Result<bool> {
    // Only check surviving accounts (a Target::Account purge deletes the account row and checkpoint).
    let exists: bool = conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM account WHERE id = ?1)")?
        .query_row([account], |r| r.get(0))?;
    if !exists {
        return Ok(false);
    }
    let scope = format!("account:{account}");
    // D-546 + Astra M8: literal predicate matches partial index `op_holds_on_scope` for O(1) seek.
    let mut st =
        conn.prepare_cached(&format!("SELECT id, v, payload FROM op WHERE scope = ?1 AND {HOLDS_ON_WHERE}"))?;
    let mut rows = st.query([scope])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        if exclude_op_id == Some(id.as_str()) {
            continue;
        }
        let v: u32 = r.get(1)?;
        let raw: String = r.get(2)?;
        let payload_str = match overrides {
            Some((set, purged)) if set.contains(&id) => purged_payload("pref.set", &raw, purged),
            _ => raw,
        };
        let payload = crate::oplog::parse_payload(&payload_str);
        if pref_payload_is_holds_on_or_tombstone(v, &payload) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Clone, Debug)]
enum AccountState {
    Inactive,
    Quarantined,
    Valid { evidence: Box<Evidence>, rules: i64, stored: Box<Stored> },
}

/// The rows an account's evidence was read from, so that a write changes only what differs.
#[derive(Clone, Debug, Default)]
struct Stored {
    held_rows: Vec<HeldRow>,
    win_rows: Vec<String>,
    /// Every provenance tuple of the account, the op being written included.
    provenance: Vec<(i64, String, i64, i64)>,
}

fn validate_bindings(
    conn: &Connection,
    account: &str,
    cp: &CheckpointRow,
    held_rows: &[HeldRow],
    win_rows: &[String],
    prov: &[(i64, String, i64, i64)],
    overrides: Option<&PurgeOverrides>,
) -> anyhow::Result<Result<Evidence, &'static str>> {
    if cp.rules < 0 {
        return Ok(Err("negative checkpoint rules version"));
    }
    let scope = format!("account:{account}");
    let lookup = |id: &str| -> anyhow::Result<Option<(String, String, i64)>> {
        let row: Option<(String, String, i64)> = conn
            .prepare_cached("SELECT kind, payload, seq FROM op WHERE id = ?1 AND scope = ?2 AND status = 'applied'")?
            .query_row(params![id, &scope], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        Ok(row.map(|(k, p, s)| {
            let p = match overrides {
                Some((set, purged)) if set.contains(id) => purged_payload(&k, &p, purged),
                _ => p,
            };
            (k, p, s)
        }))
    };

    match (&cp.t_held_op, cp.t_held) {
        (None, None) => {
            if cp.t_held_unproven {
                return Ok(Err("t_held_unproven set without t_held_op"));
            }
        }
        (Some(id), Some(seq)) if seq > 0 => {
            let Some((kind, payload_str, _)) = lookup(id)? else {
                return Ok(Err("t_held_op missing from account op log"));
            };
            if kind != "pref.set" {
                return Ok(Err("t_held_op kind is not pref.set"));
            }
            let payload = crate::oplog::parse_payload(&payload_str);
            if chorus_core::op::is_purged(&payload) {
                if payload
                    .get(chorus_core::op::PREF_TOMBSTONE_KEY)
                    .and_then(|v| v.as_str())
                    .is_some_and(|k| k != core_held::HOLDS_ON)
                {
                    return Ok(Err("purged t_held_op has non-holds_on key"));
                }
            } else if payload.get("key").and_then(|v| v.as_str()) != Some(core_held::HOLDS_ON)
                || payload.get("value") != Some(&serde_json::Value::Bool(true))
                || payload.get("device").and_then(|v| v.as_str()) != Some("")
            {
                return Ok(Err("t_held_op payload is not identity.holds_on = true"));
            }
        }
        _ => return Ok(Err("incomplete t_held checkpoint")),
    }

    let mut items = BTreeMap::new();
    let mut applied = BTreeSet::new();
    for r in held_rows {
        let Some(parsed) = core_held::parse_item(&r.item_id) else {
            return Ok(Err("invalid front_held.item_id"));
        };
        let Some(reason) = parse_reason(&r.reason) else {
            return Ok(Err("invalid front_held.reason"));
        };
        let valid_pair = matches!(
            (parsed.part, reason),
            (Part::Whole, Reason::Late)
                | (Part::Lineage, Reason::Lineage)
                | (Part::Unsettled, Reason::Unsettled)
                | (Part::Locked { .. }, Reason::Locked)
                | (Part::Restored, Reason::Restored)
        );
        if parsed.op_id != r.op_id || !valid_pair {
            return Ok(Err("front_held item/op_id/reason mismatch"));
        }
        let Some((op_kind, _, _)) = lookup(&r.op_id)? else {
            return Ok(Err("front_held.op_id outside account op log"));
        };
        if op_kind != r.kind || !is_deciding_kind(&op_kind) {
            return Ok(Err("front_held.kind mismatch"));
        }
        let Some((dec_kind, _, _)) = lookup(&r.decided_by)? else {
            return Ok(Err("front_held.decided_by outside account op log"));
        };
        if !is_deciding_kind(&dec_kind) {
            return Ok(Err("front_held.decided_by has non-deciding kind"));
        }
        if let Some(res_op) = &r.resolution_op {
            let Some((rk, _, _)) = lookup(res_op)? else {
                return Ok(Err("front_held.resolution_op outside account op log"));
            };
            if rk != "front.review_resolve" {
                return Ok(Err("front_held.resolution_op kind mismatch"));
            }
        }
        let detail: Vec<String> = match serde_json::from_str(&r.detail) {
            Ok(v) => v,
            Err(_) => return Ok(Err("invalid front_held.detail JSON")),
        };
        if r.applied {
            applied.insert(r.op_id.clone());
        }
        items.insert(
            r.item_id.clone(),
            Pinned {
                op_id: r.op_id.clone(),
                kind: r.kind.clone(),
                front_id: r.front_id.clone(),
                reason,
                detail,
                decided_by: r.decided_by.clone(),
            },
        );
    }

    let mut ever_won = BTreeSet::new();
    for w in win_rows {
        let Some((wk, _, _)) = lookup(w)? else {
            return Ok(Err("identity_ledger_win.op_id outside account op log"));
        };
        if wk != "front.review_resolve" {
            return Ok(Err("identity_ledger_win.op_id kind mismatch"));
        }
        ever_won.insert(w.clone());
    }

    let unproven_ranges = core_held::merge_ranges(prov.iter().map(|(seq, _, _, _)| *seq));
    let fence = erase_fence_seq(conn)?;
    Ok(Ok(Evidence {
        t_held_op: cp.t_held_op.clone(),
        t_held: cp.t_held,
        t_held_unproven: cp.t_held_unproven,
        through_seq: cp.through_seq,
        erase_fence_seq: fence,
        quarantined: false,
        unproven_ranges,
        judged: BTreeMap::new(),
        before: BTreeSet::new(),
        items,
        applied,
        ever_won,
    }))
}

fn refresh_account_projections(
    conn: &Connection,
    account: &str,
    excluded_reversals: &BTreeSet<String>,
) -> anyhow::Result<()> {
    crate::remap::recompute_reversals(conn, account, excluded_reversals)?;
    // the three histories fold the same ops, each with its own mask
    let ops = crate::fronts::account_ops(conn, account)?;
    crate::project::account_front_of(conn, account, &ops)?;
    crate::fronts::rebuild_account_of(conn, account, &ops)?;
    publication::rebuild_of(conn, account, &ops)
}

/// Quarantine changes every answer about the account at once. The flag itself is what makes the
/// readers fail closed, so a step that fails here is reported and does not undo it. Only one that ended
/// the caller's transaction, and the flag with it, stops here: what followed would be committed alone.
fn refresh_quarantined_projections(conn: &Connection, account: &str) -> anyhow::Result<()> {
    let within = !conn.is_autocommit();
    let report = |step: &str, done: anyhow::Result<()>| {
        let Err(e) = done else { return Ok(()) };
        tracing::error!(account, step, error = %format!("{e:#}"), "quarantined account not fully refreshed");
        if within && conn.is_autocommit() { Err(e) } else { Ok(()) }
    };
    // No op bumps a revision here, so what the threads cached of the old lineage and front is made
    // unreachable the way a rebuild does it.
    report("caches", crate::db::rotate_generation(conn).map(drop))?;
    let projections = load_ledger(conn, account).and_then(|l| match l {
        Some(l) => refresh_account_projections(conn, account, &l.excluded_reversals),
        None => Ok(()),
    });
    report("projections", projections)?;
    // Astra H1: immediately narrow any pending/shown follower and space reveals on quarantine.
    let now = crate::now_ms();
    report("followers", crate::notifier::narrow_pending_and_shown(conn, account, now))?;
    report("spaces", crate::space_fronts::narrow_pending_and_shown(conn, account, now))
}

/// A purge can hold back a switch that was let in (the reversal or the decision that freed it is gone):
/// what followers and spaces still show of it is withdrawn.
pub(crate) fn narrow_after_purge(conn: &Connection, now: i64) -> anyhow::Result<()> {
    for account in checkpoint_accounts(conn)? {
        crate::notifier::narrow_pending_and_shown(conn, &account, now)?;
        crate::space_fronts::narrow_pending_and_shown(conn, &account, now)?;
    }
    Ok(())
}

/// [`AfterOp::shifted`], carried out: once the op is projected, everything derived from the
/// account's earlier front and remap ops is derived again under the new ledger.
pub(crate) fn refresh_shifted(conn: &Connection, o: &Op) -> anyhow::Result<()> {
    let Some(account) = o.scope.strip_prefix("account:") else { return Ok(()) };
    let excluded = load_ledger(conn, account)?.map(|l| l.excluded_reversals).unwrap_or_default();
    refresh_account_projections(conn, account, &excluded)?;
    crate::access::identity::after_held_shift(conn, account, o)
}

fn mark_quarantined_existing(conn: &Connection, account: &str, reason: &str) -> anyhow::Result<()> {
    tracing::error!(account, reason, "held-evidence integrity check failed; quarantining account (sticky)");
    conn.execute("UPDATE identity_ledger_checkpoint SET quarantined = 1 WHERE account_id = ?1", [account])?;
    refresh_quarantined_projections(conn, account)
}

fn insert_quarantined_shell(conn: &Connection, account: &str, reason: &str) -> anyhow::Result<()> {
    tracing::error!(
        account,
        reason,
        "missing held-evidence checkpoint; inserting quarantined shell checkpoint (sticky)"
    );
    conn.execute(
        "INSERT INTO identity_ledger_checkpoint
            (account_id, t_held_op, t_held, t_held_unproven, through_seq, rules, integrity_hash, quarantined)
         VALUES (?1, NULL, NULL, 0, NULL, ?2, 'missing_checkpoint', 1)
         ON CONFLICT(account_id) DO UPDATE SET quarantined = 1",
        params![account, HELD_RULES_VERSION],
    )?;
    refresh_quarantined_projections(conn, account)
}

/// The evidence of these rows, if they are signed and fit the log. Says nothing of the quarantine mark.
/// `prov` is the account's provenance now; `written`, an op stored after the rows were signed.
#[allow(clippy::too_many_arguments)]
fn check_rows(
    conn: &Connection,
    account: &str,
    cp: &CheckpointRow,
    held_rows: &[HeldRow],
    win_rows: &[String],
    prov: &[(i64, String, i64, i64)],
    written: Option<&str>,
    overrides: Option<&PurgeOverrides>,
) -> anyhow::Result<Result<Evidence, &'static str>> {
    let signed: Vec<_> = prov.iter().filter(|(_, id, _, _)| Some(id.as_str()) != written).cloned().collect();
    if compute_digest(cp, held_rows, win_rows, &signed) != cp.integrity_hash {
        return Ok(Err("integrity_hash mismatch"));
    }
    validate_bindings(conn, account, cp, held_rows, win_rows, prov, overrides)
}

/// What the account's stored evidence is worth. `written` is the op being written, stored already
/// (`oplog::insert` runs before [`after_op`]): its provenance is not under the stored signature yet.
fn inspect_account(
    conn: &Connection,
    account: &str,
    written: Option<&str>,
    overrides: Option<&PurgeOverrides>,
    persist_quarantine: bool,
) -> anyhow::Result<AccountState> {
    let cp = load_checkpoint(conn, account)?;
    let held_rows = load_held_rows(conn, account)?;
    let win_rows = load_win_rows(conn, account)?;
    let Some(cp) = cp else {
        let missing = !held_rows.is_empty()
            || !win_rows.is_empty()
            || has_holds_on_or_tombstone_op(conn, account, written, overrides)?;
        if missing {
            if persist_quarantine {
                insert_quarantined_shell(conn, account, "missing checkpoint row")?;
            }
            return Ok(AccountState::Quarantined);
        }
        return Ok(AccountState::Inactive);
    };
    if cp.quarantined {
        return Ok(AccountState::Quarantined);
    }
    let provenance = load_provenance_tuples(conn, account)?;
    match check_rows(conn, account, &cp, &held_rows, &win_rows, &provenance, written, overrides)? {
        Ok(ev) => {
            let stored = Box::new(Stored { held_rows, win_rows, provenance });
            Ok(AccountState::Valid { evidence: Box::new(ev), rules: cp.rules, stored })
        }
        Err(why) => {
            if persist_quarantine {
                mark_quarantined_existing(conn, account, why)?;
            }
            Ok(AccountState::Quarantined)
        }
    }
}

/// Validate one account's held evidence; returns `true` if the account is (or became) quarantined.
pub fn validate_account(conn: &Connection, account: &str) -> anyhow::Result<bool> {
    if !is_enabled() {
        return Ok(false);
    }
    Ok(matches!(inspect_account(conn, account, None, None, true)?, AccountState::Quarantined))
}

fn candidate_accounts(conn: &Connection, overrides: Option<&PurgeOverrides>) -> anyhow::Result<BTreeSet<String>> {
    let mut accounts = BTreeSet::new();
    for sql in [
        "SELECT account_id FROM identity_ledger_checkpoint",
        "SELECT DISTINCT account_id FROM front_held",
        "SELECT DISTINCT account_id FROM identity_ledger_win",
    ] {
        let mut st = conn.prepare(sql)?;
        for id in st.query_map([], |r| r.get::<_, String>(0))? {
            accounts.insert(id?);
        }
    }
    // Independent missing-checkpoint scan over `op` using partial index `op_holds_on_scope`.
    let mut st = conn.prepare(
        "SELECT substr(op.scope, 9), op.id, op.v, op.payload
         FROM op
         JOIN account a ON a.id = substr(op.scope, 9)
         WHERE op.scope LIKE 'account:%' AND op.status = 'applied' AND op.kind = 'pref.set'
           AND json_valid(op.payload) AND json_extract(op.payload, '$.key') = 'identity.holds_on'",
    )?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        let acct: String = r.get(0)?;
        if accounts.contains(&acct) {
            continue;
        }
        let id: String = r.get(1)?;
        let v: u32 = r.get(2)?;
        let raw: String = r.get(3)?;
        let payload_str = match overrides {
            Some((set, purged)) if set.contains(&id) => purged_payload("pref.set", &raw, purged),
            _ => raw,
        };
        let payload = crate::oplog::parse_payload(&payload_str);
        if pref_payload_is_holds_on_or_tombstone(v, &payload) {
            accounts.insert(acct);
        }
    }
    Ok(accounts)
}

/// Pre-read validation run on every serving open in `lib.rs` (even when `PROJECTION_VERSION`
/// already matches and no rebuild runs).
pub fn validate_all(conn: &Connection) -> anyhow::Result<()> {
    if !is_enabled() {
        return Ok(());
    }
    for account in candidate_accounts(conn, None)? {
        let _ = inspect_account(conn, &account, None, None, true)?;
    }
    Ok(())
}

/// Snapshot of validated/quarantined held state taken in `purge.rs` BEFORE `erase_rows` runs
/// against the untouched transaction snapshot (Astra A, P4).
#[derive(Clone, Debug, Default)]
pub struct PrePurgeStates {
    accounts: HashMap<String, AccountState>,
}

/// Run pre-purge validation against the untouched transaction snapshot before `data_locations::erase_rows`.
pub fn pre_purge_validate(
    conn: &Connection,
    kind: crate::data_locations::TargetKind,
    purged_account: Option<&str>,
) -> anyhow::Result<PrePurgeStates> {
    let mut out = PrePurgeStates::default();
    if !is_enabled() {
        return Ok(out);
    }
    for account in candidate_accounts(conn, None)? {
        if kind == crate::data_locations::TargetKind::Account && purged_account == Some(account.as_str()) {
            // Whole account is being purged; its checkpoint & rows are deleted by Erase::Rules.
            continue;
        }
        let state = inspect_account(conn, &account, None, None, true)?;
        out.accounts.insert(account, state);
    }
    Ok(out)
}

/// An account's evidence before one of its held changes is deleted for good, and the ledger under it.
pub(crate) struct BeforeErase {
    evidence: Box<Evidence>,
    rules: i64,
    stored: Box<Stored>,
    ledger: Ledger,
}

impl BeforeErase {
    /// Refused if the account's evidence is not to be trusted.
    pub(crate) fn of(conn: &Connection, account: &str) -> anyhow::Result<BeforeErase> {
        let AccountState::Valid { evidence, rules, stored } = inspect_account(conn, account, None, None, true)? else {
            anyhow::bail!("the held changes of {account} are not to be trusted");
        };
        let ledger = fold_frontier_now(conn, account, &evidence)?.0;
        Ok(BeforeErase { evidence, rules, stored, ledger })
    }
}

/// [`pre_purge_validate`] for "Delete forever" of `change` (§8.7): of the one account, and refused if its
/// evidence is not to be trusted, or says that the change is not held or is part of the history. Who may delete
/// was asked before (`ingest::admit_erase_group`); this only keeps a mistake there from costing anybody history.
pub(crate) fn before_erase(conn: &Connection, account: &str, change: &Op) -> anyhow::Result<BeforeErase> {
    let before = BeforeErase::of(conn, account)?;
    let held = before.ledger.items.iter().any(|i| i.op_id == change.id);
    anyhow::ensure!(held && !before.ledger.was_applied(change), "{} is not held, or it is history", change.id);
    Ok(before)
}

/// The account's ledger as its log is now, under `evidence`, with the frontier it was folded over.
fn fold_frontier_now(conn: &Connection, account: &str, evidence: &Evidence) -> anyhow::Result<(Ledger, Vec<Op>)> {
    let (frontier, unproven) = load_frontier(conn, account, evidence)?;
    match fold_stored(conn, account, evidence, (&frontier, &unproven), None)? {
        Ok(ledger) => Ok((ledger, frontier)),
        Err(why) => anyhow::bail!("the held changes of {account} can't be folded: {why}"),
    }
}

/// `erased` is a marked tombstone now: sign the account's rows without it, and bring what is folded from its
/// log up to that. It never counted, so nothing else may count differently; if anything would, this fails and
/// the deletion with it.
///
/// `decision` is the seq of the first op of the decision that deletes it. Those ops were judged when they
/// were stored, while the change had no marker and an `erase` counts for nothing. They are judged again, or a
/// replay of the log, which has the marker from the start, would say of them what this ledger does not.
pub(crate) fn sign_after_erase(
    conn: &Connection,
    account: &str,
    erased: &Op,
    decision: i64,
    mut before: BeforeErase,
) -> anyhow::Result<()> {
    before.evidence.through_seq = before.evidence.through_seq.map(|through| through.min(decision - 1));
    let (ledger, frontier) = fold_frontier_now(conn, account, &before.evidence)?;
    let (mut was, mut is) = (before.ledger.clone(), ledger.clone());
    // what the ledger said of the change itself, by the remap it is about
    if let Some(remap) = erased.entity().filter(|_| erased.kind.starts_with("remap.")) {
        if erased.kind == "remap.create" {
            was.remap_out.remove(remap);
        } else {
            was.reversed_overrides.remove(remap);
            is.reversed_overrides.remove(remap);
        }
    }
    anyhow::ensure!(!is.shifts(&was, erased), "without {} other changes would count differently", erased.id);
    write_rows(conn, account, &ledger, &frontier, before.rules, &before.stored.provenance, Some(&before.stored))?;
    // The account's switches, fronts and what is published were folded without it, so they stand: the whole
    // history is not read again under the write lock.
    if erased.kind.starts_with("remap.") {
        crate::remap::recompute_reversals(conn, account, &ledger.excluded_reversals)?;
    } else {
        crate::fronts::after_held_erase(conn, account, erased)?;
    }
    publication::after_erase(conn, account, &before.ledger, &ledger)?;
    crate::access::identity::after_held_shift(conn, account, erased)
}

fn ledger_to_rows(account: &str, ledger: &Ledger, ops: &[Op]) -> (Vec<HeldRow>, Vec<String>) {
    let hlcs: HashMap<&str, String> = ops.iter().map(|o| (o.id.as_str(), o.hlc.to_string())).collect();
    let mut held_rows = Vec::with_capacity(ledger.items.len());
    for item in &ledger.items {
        let detail = serde_json::to_string(&item.detail).unwrap_or_else(|_| "[]".into());
        let by = serde_json::to_string(&item.by).unwrap_or_else(|_| "[]".into());
        let resolved_hlc = item.resolution_op.as_deref().and_then(|id| hlcs.get(id).cloned());
        held_rows.push(HeldRow {
            item_id: item.item_id.clone(),
            op_id: item.op_id.clone(),
            kind: item.kind.clone(),
            front_id: item.front_id.clone(),
            reason: reason_str(item.reason).into(),
            detail,
            decided_by: item.decided_by.clone(),
            at_ingest: item.at_ingest,
            applied: ledger.evidence.applied.contains(&item.op_id),
            resolution: item.resolution.map(|r| resolution_str(r).into()),
            resolution_op: item.resolution_op.clone(),
            by,
            resolved_hlc,
        });
    }
    held_rows.sort_by(|a, b| a.item_id.cmp(&b.item_id));
    let mut win_rows: Vec<String> = ledger.evidence.ever_won.iter().cloned().collect();
    win_rows.sort();
    let _ = account;
    (held_rows, win_rows)
}

fn write_validated(conn: &Connection, account: &str, ledger: &Ledger, ops: &[Op], rules: i64) -> anyhow::Result<()> {
    let prov = load_provenance_tuples(conn, account)?;
    write_rows(conn, account, ledger, ops, rules, &prov, None)
}

/// Write `ledger` as the account's rows, signed over `prov`: all of them, or, given the rows the
/// evidence was read from (`old`), only those that changed. `ops` holds every resolution an item names.
fn write_rows(
    conn: &Connection,
    account: &str,
    ledger: &Ledger,
    ops: &[Op],
    rules: i64,
    prov: &[(i64, String, i64, i64)],
    old: Option<&Stored>,
) -> anyhow::Result<()> {
    let (held_rows, win_rows) = ledger_to_rows(account, ledger, ops);
    let cp = CheckpointRow {
        account_id: account.into(),
        t_held_op: ledger.evidence.t_held_op.clone(),
        t_held: ledger.evidence.t_held,
        t_held_unproven: ledger.evidence.t_held_unproven,
        through_seq: ledger.through,
        rules,
        integrity_hash: String::new(),
        quarantined: false,
    };
    let digest = compute_digest(&cp, &held_rows, &win_rows, prov);

    let (old_held, old_wins): (&[HeldRow], &[String]) = match old {
        Some(s) => (&s.held_rows, &s.win_rows),
        None => {
            conn.execute(PURGE_FRONT_HELD_ACCOUNT, [account])?;
            conn.execute(PURGE_WIN_ACCOUNT, [account])?;
            (&[], &[])
        }
    };
    let new_items: HashSet<&str> = held_rows.iter().map(|r| r.item_id.as_str()).collect();
    let mut gone = conn.prepare_cached("DELETE FROM front_held WHERE account_id = ?1 AND item_id = ?2")?;
    for r in old_held.iter().filter(|r| !new_items.contains(r.item_id.as_str())) {
        gone.execute(params![account, r.item_id])?;
    }
    let was: HashMap<&str, &HeldRow> = old_held.iter().map(|r| (r.item_id.as_str(), r)).collect();
    let mut put = conn.prepare_cached(
        "INSERT OR REPLACE INTO front_held
            (account_id, item_id, op_id, kind, front_id, reason, detail, decided_by,
             at_ingest, applied, resolution, resolution_op, by, resolved_hlc)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
    )?;
    for r in held_rows.iter().filter(|r| was.get(r.item_id.as_str()) != Some(r)) {
        put.execute(params![
            account,
            r.item_id,
            r.op_id,
            r.kind,
            r.front_id,
            r.reason,
            r.detail,
            r.decided_by,
            i64::from(r.at_ingest),
            i64::from(r.applied),
            r.resolution,
            r.resolution_op,
            r.by,
            r.resolved_hlc,
        ])?;
    }

    let mut gone = conn.prepare_cached("DELETE FROM identity_ledger_win WHERE account_id = ?1 AND op_id = ?2")?;
    for w in old_wins.iter().filter(|w| win_rows.binary_search(w).is_err()) {
        gone.execute(params![account, w])?;
    }
    let mut put =
        conn.prepare_cached("INSERT OR IGNORE INTO identity_ledger_win (account_id, op_id) VALUES (?1, ?2)")?;
    for w in win_rows.iter().filter(|w| !old_wins.contains(w)) {
        put.execute(params![account, w])?;
    }

    conn.prepare_cached(
        "INSERT INTO identity_ledger_checkpoint
            (account_id, t_held_op, t_held, t_held_unproven, through_seq, rules, integrity_hash, quarantined)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)
         ON CONFLICT(account_id) DO UPDATE SET
            t_held_op = excluded.t_held_op,
            t_held = excluded.t_held,
            t_held_unproven = excluded.t_held_unproven,
            through_seq = excluded.through_seq,
            integrity_hash = excluded.integrity_hash,
            quarantined = 0",
    )?
    .execute(params![
        account,
        cp.t_held_op,
        cp.t_held,
        i64::from(cp.t_held_unproven),
        cp.through_seq,
        cp.rules,
        digest
    ])?;
    Ok(())
}

/// The ledger of the account's log under its validated, stored evidence: folded over `frontier`
/// ([`load_frontier`]), or over the whole log where the frontier cannot answer (`NeedsWhole`). `skip`
/// leaves one op out of both: the one being written, for the ledger before it. `Err(why)`: the evidence
/// does not fit the log.
fn fold_stored(
    conn: &Connection,
    account: &str,
    evidence: &Evidence,
    (frontier, unproven): (&[Op], &BTreeSet<String>),
    skip: Option<&str>,
) -> anyhow::Result<Result<Ledger, &'static str>> {
    let kept;
    let part = match skip {
        None => frontier,
        Some(id) => {
            kept = frontier.iter().filter(|o| o.id != id).cloned().collect::<Vec<_>>();
            &kept[..]
        }
    };
    match core_held::restore_frontier(account, part, evidence, unproven) {
        Ok(Ok(ledger)) => Ok(Ok(ledger)),
        Err(why) => Ok(Err(why)),
        Ok(Err(core_held::NeedsWhole)) => {
            let (mut all, all_unproven) = load_whole_log(conn, account, None)?;
            all.retain(|o| Some(o.id.as_str()) != skip);
            // what may be erased is asked of `load_whole_ledger` only, whichever way this one folded
            Ok(core_held::restore_evidence(account, &all, evidence, &all_unproven).map(|mut l| {
                l.never_applied.clear();
                l
            }))
        }
    }
}

/// The fail-closed ledger of a quarantined account: the whole log, no evidence trusted.
fn quarantined_ledger(conn: &Connection, account: &str) -> anyhow::Result<Ledger> {
    let (ops, unproven) = load_whole_log(conn, account, None)?;
    let ev = Evidence { erase_fence_seq: erase_fence_seq(conn)?, quarantined: true, ..Default::default() };
    Ok(core_held::fold_with_unproven(account, &ops, &ev, &unproven))
}

/// A front op that only adds itself: whatever it is judged, no earlier op is judged otherwise for it.
/// Everything that names another op (amend, retract, unretract, a resolution, a replacement) or a
/// remap is not one.
fn is_simple_live_front_op(o: &Op) -> bool {
    o.v == 1
        && matches!(
            o.kind.as_str(),
            "front.switch" | "front.add" | "front.remove" | "front.update" | "front.define" | "front.layer"
        )
        || (o.kind == "front.change"
            && o.v == 1
            && !matches!(o.payload.get("action").and_then(|v| v.as_str()), Some("amend" | "retract" | "unretract")))
}

/// Why `account`'s op `o` may not be stored yet: it means something only where held review runs.
///
/// While the server has it off ([`is_enabled`]) that is each op that [`activation::only_held_review`] names,
/// and any other setting of the turn-on's name. A
/// `preserved` restore copy of one is refused too (D-556): no server took one while held review was off, so the data
/// a program without it may use ([`may_use`]) has none, and the first start with it finds none ([`begin`]).
///
/// With held review on, a remap with a plan waits for the account's turn-on ([`has_checkpoint`]), or it would be
/// projected while nothing unpacks it, and its archives would come long after, with the turn-on. A preserved copy
/// was taken once and passes: another device may bring the turn-on later.
pub fn waits_for_held_review(
    conn: &Connection,
    account: &str,
    o: &Op,
    preserved: bool,
) -> anyhow::Result<Option<&'static str>> {
    if !is_enabled() {
        // any setting of that name, `false` or one device's too: purged, only its name is left (D-546), and that would
        // look like a turn-on's tombstone to the first start with held review
        let names_turn_on = o.kind == "pref.set"
            && o.payload.get(chorus_core::op::PREF_TOMBSTONE_KEY).and_then(|k| k.as_str()) == Some(core_held::HOLDS_ON);
        let held_only = names_turn_on || activation::only_held_review(&o.kind, o.v, &o.payload);
        return Ok(held_only.then_some("held review is not enabled on this server yet"));
    }
    let plan = o.kind == "remap.create" && o.v >= 2;
    let too_early = plan && !preserved && !has_checkpoint(conn, account)?;
    Ok(too_early.then_some("held review is not turned on for this account yet"))
}

/// What an op did to its account's held ledger ([`after_op`]).
#[derive(Default)]
pub struct AfterOp {
    /// The ledger with the op in it; `None`: held review is off for the account.
    pub ledger: Option<Ledger>,
    /// The op changed how **earlier** ops are treated ([`Ledger::shifts`]): a late remap brought back,
    /// a resolution, a restored turn-on. Appending the op to what was derived from them is not
    /// enough ([`refresh_shifted`]).
    pub shifted: bool,
}

/// Update one account's held ledger inside the live-write transaction (before hooks/projections).
/// Validates existing stored evidence first (never re-signs corrupt evidence; never raises `rules`).
///
/// `shifted`: an op stored before `o`, that nothing was derived from yet, changed how earlier ones are
/// treated, so the caller refreshes what is derived whatever `o` does (`ingest::close_unpacked`).
pub fn after_op(conn: &Connection, o: &Op, unproven_write: bool, shifted: bool) -> anyhow::Result<AfterOp> {
    if !is_enabled() {
        return Ok(AfterOp::default());
    }
    let Some(account) = o.scope.strip_prefix("account:") else { return Ok(AfterOp::default()) };
    let relevant = is_held_relevant_op(o);
    if !relevant {
        // Non-held-relevant unproven ops in an account with an active checkpoint must still advance
        // the provenance-bound integrity_hash (after validating existing state).
        if !unproven_write {
            return Ok(AfterOp::default());
        }
        let has_cp: bool = conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM identity_ledger_checkpoint WHERE account_id = ?1)")?
            .query_row([account], |r| r.get(0))?;
        if !has_cp {
            return Ok(AfterOp::default());
        }
    }
    let state = inspect_account(conn, account, Some(&o.id), None, true)?;
    match state {
        // The own history still follows a (fail-closed) ledger, folded from the log alone; the same
        // ops can move what it takes from the earlier ones.
        AccountState::Quarantined => Ok(AfterOp { ledger: None, shifted: relevant && !is_simple_live_front_op(o) }),
        AccountState::Inactive => {
            if !core_held::is_turn_on(o) {
                return Ok(AfterOp::default());
            }
            let (ops, unproven) = load_whole_log(conn, account, None)?;
            let ev = Evidence { erase_fence_seq: erase_fence_seq(conn)?, ..Default::default() };
            let ledger = core_held::fold_with_unproven(account, &ops, &ev, &unproven);
            if ledger.t_held.is_some() {
                write_validated(conn, account, &ledger, &ops, HELD_RULES_VERSION)?;
                // Opus H2: the turn-on refreshes the derived projections, so `front_system_cache`
                // matches a rebuild.
                return Ok(AfterOp { ledger: Some(ledger), shifted: true });
            }
            Ok(AfterOp::default())
        }
        AccountState::Valid { evidence, rules, stored } => {
            // the frontier holds the op (it is past `through_seq`) and whatever it names
            let (frontier, unproven) = load_frontier(conn, account, &evidence)?;
            let ledger = match fold_stored(conn, account, &evidence, (&frontier, &unproven), None)? {
                Ok(ledger) => ledger,
                Err(why) => {
                    // Opus M5: quarantine sticky rather than rejecting the live write.
                    mark_quarantined_existing(conn, account, why)?;
                    return Ok(AfterOp { ledger: Some(quarantined_ledger(conn, account)?), shifted: true });
                }
            };
            // Preserve `rules` (never raise on later appends, L2).
            write_rows(conn, account, &ledger, &frontier, rules, &stored.provenance, Some(&stored))?;
            let shifted = shifted
                || relevant
                    && !is_simple_live_front_op(o)
                    && fold_stored(conn, account, &evidence, (&frontier, &unproven), Some(&o.id))?
                        .map_or(true, |before| ledger.shifts(&before, o));
            publication::after_op(conn, account, o, &ledger, shifted)?;
            Ok(AfterOp { ledger: Some(ledger), shifted })
        }
    }
}

/// Rebuild all accounts' held ledgers inside `project::rebuild_on` / `rebuild_within`.
pub fn rebuild_all(
    conn: &Connection,
    overrides: Option<&PurgeOverrides>,
    pre_purge: Option<&PrePurgeStates>,
) -> anyhow::Result<()> {
    if !is_enabled() {
        return Ok(());
    }
    let mut accounts = candidate_accounts(conn, overrides)?;
    if let Some(pre) = pre_purge {
        accounts.extend(pre.accounts.keys().cloned());
    }
    for account in accounts {
        let state = if let Some(pre) = pre_purge
            && let Some(s) = pre.accounts.get(&account)
        {
            s.clone()
        } else {
            inspect_account(conn, &account, None, overrides, true)?
        };
        match state {
            AccountState::Inactive => {}
            AccountState::Quarantined => {
                // Sticky: keep quarantined = 1 and old integrity_hash untouched.
            }
            AccountState::Valid { evidence, rules, .. } => {
                let (ops, unproven) = load_whole_log(conn, &account, overrides)?;
                match core_held::restore_evidence(&account, &ops, &evidence, &unproven) {
                    Ok(ledger) => {
                        write_validated(conn, &account, &ledger, &ops, rules)?;
                    }
                    Err(why) => {
                        mark_quarantined_existing(conn, &account, why)?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Fold one account once at the end of `import_account` (Step 2b) when `holds_on` is present,
/// and refresh derived projections from the final held ledger before commit (Opus H2, Astra H4).
pub fn fold_after_import(conn: &Connection, account: &str) -> anyhow::Result<Option<Ledger>> {
    if !is_enabled() {
        return Ok(None);
    }
    let (ops, unproven) = load_whole_log(conn, account, None)?;
    let ev = Evidence { erase_fence_seq: erase_fence_seq(conn)?, ..Default::default() };
    let ledger = core_held::fold_with_unproven(account, &ops, &ev, &unproven);
    if ledger.t_held.is_some() {
        write_validated(conn, account, &ledger, &ops, HELD_RULES_VERSION)?;
        refresh_account_projections(conn, account, &ledger.excluded_reversals)?;
        return Ok(Some(ledger));
    }
    Ok(None)
}

/// Remove an account's ledger rows, for the repair to write them anew.
fn delete_rows(conn: &Connection, account: &str) -> anyhow::Result<()> {
    for sql in [PURGE_FRONT_HELD_ACCOUNT, PURGE_WIN_ACCOUNT, PURGE_CHECKPOINT_ACCOUNT] {
        conn.execute(sql, [account])?;
    }
    Ok(())
}

/// Load an account's validated held ledger (or quarantined fail-closed ledger), folded over its
/// frontier. Returns `Ok(None)` when held review is inactive or the account has no `T_held`.
pub fn load_ledger(conn: &Connection, account: &str) -> anyhow::Result<Option<Ledger>> {
    load(conn, account, Over::Frontier)
}

/// [`load_ledger`] folded over the whole log, so `never_applied` is filled. Every other reader takes
/// [`load_ledger`], which never says an op may be erased.
pub fn load_whole_ledger(conn: &Connection, account: &str) -> anyhow::Result<Option<Ledger>> {
    load(conn, account, Over::Log)
}

/// [`load_whole_ledger`] for D-262's erase admission, which asks it once for a push and keeps the answer
/// (`ingest::PushErases`).
pub(crate) fn load_ledger_to_erase(conn: &Connection, account: &str) -> anyhow::Result<Ledger> {
    ledger_to_erase(conn, account, Over::Log)
}

/// [`load_ledger`] for the same admission. It refuses a quarantined account whatever its ops are, so that is
/// said without reading them: a device may ask again and again, and the first of it is asked under the write lock.
pub(crate) fn load_frontier_to_erase(conn: &Connection, account: &str) -> anyhow::Result<Ledger> {
    ledger_to_erase(conn, account, Over::Frontier)
}

fn ledger_to_erase(conn: &Connection, account: &str, over: Over) -> anyhow::Result<Ledger> {
    Ok(match load_state(conn, account, over)? {
        Loaded::Inactive => Ledger::default(),
        Loaded::Quarantined => Ledger { quarantined: true, ..Default::default() },
        Loaded::Folded(ledger) => *ledger,
    })
}

/// The checkpoint's signature: it changes with everything that the account's ledger says.
pub(crate) fn signature(conn: &Connection, account: &str) -> anyhow::Result<Option<String>> {
    Ok(load_checkpoint(conn, account)?.map(|c| c.integrity_hash))
}

/// Whether the log of `account` has an op past `seq` that its ledger reads, other than `known`.
pub(crate) fn ledger_moved(
    conn: &Connection,
    account: &str,
    seq: i64,
    known: &BTreeSet<String>,
) -> anyhow::Result<bool> {
    let mut st = conn.prepare_cached(&format!(
        "SELECT id FROM op WHERE scope = ?1 AND seq > ?2
           AND (kind GLOB 'front.*' OR kind GLOB 'remap.*' OR ({HOLDS_ON_WHERE}))"
    ))?;
    let mut rows = st.query(params![format!("account:{account}"), seq])?;
    while let Some(r) = rows.next()? {
        if !known.contains(&r.get::<_, String>(0)?) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What an account's ledger is folded over.
enum Over {
    Frontier,
    Log,
}

enum Loaded {
    Inactive,
    Quarantined,
    Folded(Box<Ledger>),
}

fn load(conn: &Connection, account: &str, over: Over) -> anyhow::Result<Option<Ledger>> {
    Ok(match load_state(conn, account, over)? {
        Loaded::Inactive => None,
        Loaded::Quarantined => Some(quarantined_ledger(conn, account)?),
        Loaded::Folded(ledger) => Some(*ledger),
    })
}

fn load_state(conn: &Connection, account: &str, over: Over) -> anyhow::Result<Loaded> {
    if !is_enabled() || is_suppressed_for_import() {
        return Ok(Loaded::Inactive);
    }
    // Note: connection may be read-only on reader pool; only persist quarantine when writable.
    let readonly = read_only(conn)?;
    let state = inspect_account(conn, account, None, None, !readonly)?;
    let evidence = match state {
        AccountState::Inactive => return Ok(Loaded::Inactive),
        AccountState::Quarantined => return Ok(Loaded::Quarantined),
        AccountState::Valid { evidence, .. } => evidence,
    };
    let folded = match over {
        Over::Frontier => {
            let (frontier, unproven) = load_frontier(conn, account, &evidence)?;
            fold_stored(conn, account, &evidence, (&frontier, &unproven), None)?
        }
        Over::Log => {
            let (ops, unproven) = load_whole_log(conn, account, None)?;
            core_held::restore_evidence(account, &ops, &evidence, &unproven)
        }
    };
    match folded {
        Ok(ledger) => Ok(Loaded::Folded(Box::new(ledger))),
        Err(why) => {
            if !readonly {
                mark_quarantined_existing(conn, account, why)?;
            }
            Ok(Loaded::Quarantined)
        }
    }
}

/// Whether the person decided again about the held change `op` after any of `erases` was made
/// ([`core_held::answers_after`]): asked of every decision in the account's log, also of one that no item counts.
pub(crate) fn answered_after(conn: &Connection, account: &str, op: &str, erases: &[&Op]) -> anyhow::Result<bool> {
    let mut st = conn.prepare_cached(&format!(
        "SELECT {LEDGER_COLUMNS} FROM op WHERE scope = ?1 AND {HELD_FRONTIER_WHERE} AND kind = 'front.review_resolve'"
    ))?;
    let mut rows = st.query([format!("account:{account}")])?;
    while let Some(r) = rows.next()? {
        if let Some((decision, _)) = ledger_op(r, None)?
            && erases.iter().any(|erase| core_held::answers_after(&decision, erase, op))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// How the account's **own** readers fold its front history (`front_history::fold_masked`,
/// `front_effective::fold_masked`): without what is held or set aside, with what was placed. Empty
/// while held review is off. Followers and spaces never read this (`notifier::published_snapshot`).
pub fn own_mask(conn: &Connection, account: &str) -> anyhow::Result<chorus_core::front_history::Mask> {
    Ok(load_ledger(conn, account)?.map(|l| l.mask).unwrap_or_default())
}

fn account_has_purged_held_op(conn: &Connection, account: &str, t_held_op: Option<&str>) -> anyhow::Result<bool> {
    let [_, any] = purged_statements();
    Ok(conn.prepare_cached(&any)?.query_row(params![format!("account:{account}"), t_held_op], |r| r.get(0))?)
}

/// Why one unmarked account's stored ledger cannot be backed up; `None`: it can. This is the whole
/// question, for the backup check and for the repair, which has to make the answer `None`.
fn replay_mismatch(conn: &Connection, account: &str) -> anyhow::Result<Option<String>> {
    let Some(cp) = load_checkpoint(conn, account)? else { return Ok(Some("missing checkpoint".into())) };
    let held_rows = load_held_rows(conn, account)?;
    let win_rows = load_win_rows(conn, account)?;
    // Validate integrity_hash + provenance tuples + structural bindings.
    let prov = load_provenance_tuples(conn, account)?;
    if compute_digest(&cp, &held_rows, &win_rows, &prov) != cp.integrity_hash {
        return Ok(Some("integrity_hash mismatch".into()));
    }
    if let Err(why) = validate_bindings(conn, account, &cp, &held_rows, &win_rows, &prov, None)? {
        return Ok(Some(format!("binding mismatch: {why}")));
    }

    // Check replay eligibility: rules == HELD_RULES_VERSION and no purged held-relevant ops.
    if cp.rules != HELD_RULES_VERSION {
        tracing::info!(
            account,
            stored_rules = cp.rules,
            current_rules = HELD_RULES_VERSION,
            "held ledger check: skipping the replay due to rules version upgrade"
        );
        return Ok(None);
    }
    if account_has_purged_held_op(conn, account, cp.t_held_op.as_deref())? {
        tracing::info!(account, "held ledger check: skipping the replay because a held-relevant op was purged");
        return Ok(None);
    }

    // Full replay from empty pins over the complete ordered op stream with stored provenance!
    let (ops, unproven) = load_whole_log(conn, account, None)?;
    let empty = Evidence { erase_fence_seq: erase_fence_seq(conn)?, ..Default::default() };
    let replayed = core_held::fold_with_unproven(account, &ops, &empty, &unproven);
    if replayed.evidence.t_held_op != cp.t_held_op
        || replayed.evidence.t_held != cp.t_held
        || replayed.evidence.t_held_unproven != cp.t_held_unproven
    {
        return Ok(Some("replay t_held mismatch".into()));
    }
    let (exp_held, exp_wins) = ledger_to_rows(account, &replayed, &ops);
    if exp_held != held_rows {
        return Ok(Some("replay front_held mismatch".into()));
    }
    if exp_wins != win_rows {
        return Ok(Some("replay identity_ledger_win mismatch".into()));
    }
    Ok(None)
}

/// The backup's refusal: which account, and the one command that clears it (OPS §5).
fn damaged(account: &str, why: &str) -> String {
    format!(
        "held ledger of account {account}: {why}. No backup can be made until it is repaired: stop the server and run \
         `chorus-server account repair-held {account}`"
    )
}

/// `verify_rebuild` certification (§1):
/// - Already-quarantined accounts (`quarantined = 1` in `source`) are skipped by hash & replay,
///   verified to stay `quarantined = 1` in `rebuilt`, and logged as a health warning.
/// - Any hash, provenance-tuple, missing-checkpoint, or binding mismatch on an unmarked
///   (`quarantined = 0`) account fails closed.
/// - On every unmarked account with `rules == HELD_RULES_VERSION` and no purged held-relevant ops,
///   replays the complete ordered `op` stream from empty pins (using stored `restored`/`unproven`
///   and `held_erase_fence_seq`) and asserts exact equality on reproducible facts.
pub fn verify_for_backup(source: &Connection, rebuilt: &Connection) -> Result<usize, String> {
    if !is_enabled() {
        return Ok(0);
    }
    let accounts = candidate_accounts(source, None).map_err(|e| format!("held accounts scan failed: {e:#}"))?;
    let mut quarantined_warnings = 0usize;
    for account in accounts {
        let cp = load_checkpoint(source, &account).map_err(|e| format!("load checkpoint {account}: {e:#}"))?;
        let Some(cp) = cp else {
            // Missing checkpoint on an unmarked account -> fail closed!
            return Err(damaged(&account, "missing checkpoint"));
        };
        if cp.quarantined {
            let reb_cp =
                load_checkpoint(rebuilt, &account).map_err(|e| format!("load rebuilt checkpoint {account}: {e:#}"))?;
            if !reb_cp.is_some_and(|r| r.quarantined) {
                return Err(format!("rebuilt copy cleared quarantined flag for account {account}"));
            }
            tracing::warn!(
                account = %account,
                "backup verify_rebuild health warning: account held ledger is quarantined; skipping replay"
            );
            quarantined_warnings += 1;
            continue;
        }
        match replay_mismatch(source, &account) {
            Ok(None) => {}
            Ok(Some(why)) => return Err(damaged(&account, &why)),
            Err(e) => return Err(format!("held ledger check of account {account} failed: {e:#}")),
        }
    }
    Ok(quarantined_warnings)
}
