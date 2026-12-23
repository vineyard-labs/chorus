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
    static SUPPRESS_IMPORTING: Cell<bool> = const { Cell::new(false) };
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

/// Whether held-evidence processing is active (`CAP_IDENT3` in `ENABLED_CAPS_FOR_RELEASE`, or
/// enabled via `enable_ident3_for_test` in tests while `CAP_IDENT3` remains off for deploy #1/#2).
pub fn is_enabled() -> bool {
    #[cfg(any(test, feature = "test-hooks"))]
    if let Some(v) = IDENT3_OVERRIDE.with(Cell::get) {
        return v;
    }
    chorus_core::sync::ENABLED_CAPS_FOR_RELEASE.contains(&chorus_core::sync::CAP_IDENT3)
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
        if before.is_some_and(|prev| folds_as(prev, op_id) == Some(now)) {
            continue;
        }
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
        out.push(ReleasedCause {
            item_id,
            resolution_op_id,
            target_op_id: op_id.clone(),
            front_id: ev.front_id,
            occurred_at: ev.occurred_at,
            tz_offset_min: ev.tz_offset_min,
            notify,
        });
    }
    Ok(out)
}

/// Whether an op kind/payload can affect an account's held ledger.
pub fn is_held_relevant_op(o: &Op) -> bool {
    if !o.scope.starts_with("account:") {
        return false;
    }
    o.kind.starts_with("front.") || o.kind.starts_with("remap.") || turns_holds_on(o)
}

/// Whether `o` is an account-wide `identity.holds_on = true`, the op that can set `T_held` (§8.2).
pub fn turns_holds_on(o: &Op) -> bool {
    o.kind == "pref.set"
        && o.v == 1
        && o.payload.get("key").and_then(|v| v.as_str()) == Some(core_held::HOLDS_ON)
        && o.payload.get("value") == Some(&serde_json::Value::Bool(true))
        && o.payload.get("device").and_then(|v| v.as_str()) == Some("")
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

/// Load an account's held-relevant ops and unproven op ids from `op`, applying optional purge overrides.
pub(crate) fn load_account_ops(
    conn: &Connection,
    account: &str,
    overrides: Option<&PurgeOverrides>,
) -> anyhow::Result<(Vec<Op>, BTreeSet<String>)> {
    let scope = format!("account:{account}");
    let mut st = conn.prepare_cached(
        "SELECT seq, id, scope, kind, entity_id, payload, v, hlc, account_id, device_id, member_id,
                occurred_at, device_at, tz_offset_min, mono, boot_id, time_source, seen_seq, received_at,
                restored, unproven
         FROM op
         WHERE scope = ?1 AND status = 'applied'
           AND (kind LIKE 'front.%' OR kind LIKE 'remap.%' OR kind = 'pref.set')
         ORDER BY seq ASC, id ASC",
    )?;
    let mut ops = Vec::new();
    let mut unproven = BTreeSet::new();
    let mut rows = st.query([&scope])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(1)?;
        let kind: String = r.get(3)?;
        let raw: String = r.get(5)?;
        let payload_str = match overrides {
            Some((set, purged)) if set.contains(&id) => override_payload_preserving_pref_key(&kind, &raw, purged),
            _ => raw,
        };
        let payload = crate::oplog::parse_payload(&payload_str);
        if kind == "pref.set"
            && payload.get(chorus_core::op::PREF_TOMBSTONE_KEY).and_then(|v| v.as_str()) != Some(core_held::HOLDS_ON)
        {
            continue;
        }
        let hlc_str: String = r.get(7)?;
        let ts: String = r.get(16)?;
        let restored: i64 = r.get(19)?;
        let unp: i64 = r.get(20)?;
        if restored != 0 || unp != 0 {
            unproven.insert(id.clone());
        }
        ops.push(Op {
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
        });
    }
    Ok((ops, unproven))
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

fn override_payload_preserving_pref_key(kind: &str, orig: &str, purged: &str) -> String {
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
    let mut st = conn.prepare_cached(
        "SELECT id, v, payload FROM op
         WHERE scope = ?1 AND status = 'applied' AND kind = 'pref.set'
           AND json_valid(payload) AND json_extract(payload, '$.key') = 'identity.holds_on'",
    )?;
    let mut rows = st.query([scope])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        if exclude_op_id == Some(id.as_str()) {
            continue;
        }
        let v: u32 = r.get(1)?;
        let raw: String = r.get(2)?;
        let payload_str = match overrides {
            Some((set, purged)) if set.contains(&id) => override_payload_preserving_pref_key("pref.set", &raw, purged),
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
    Valid { evidence: Box<Evidence>, rules: i64 },
}

fn validate_bindings(
    conn: &Connection,
    account: &str,
    cp: &CheckpointRow,
    held_rows: &[HeldRow],
    win_rows: &[String],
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
                Some((set, purged)) if set.contains(id) => override_payload_preserving_pref_key(&k, &p, purged),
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

    let prov = load_provenance_tuples(conn, account)?;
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
    crate::project::account_front(conn, &format!("account:{account}"))?;
    crate::fronts::rebuild_account(conn, account)?;
    Ok(())
}

/// Quarantine changes every answer about the account at once. The flag itself is what makes the
/// readers fail closed, so a step that fails here is reported and does not undo it.
fn refresh_quarantined_projections(conn: &Connection, account: &str) {
    let report = |step: &str, done: anyhow::Result<()>| {
        if let Err(e) = done {
            tracing::error!(account, step, error = %format!("{e:#}"), "quarantined account not fully refreshed");
        }
    };
    // No op bumps a revision here, so what the threads cached of the old lineage and front is made
    // unreachable the way a rebuild does it.
    report("caches", crate::db::rotate_generation(conn).map(drop));
    let projections = load_ledger(conn, account).and_then(|l| match l {
        Some(l) => refresh_account_projections(conn, account, &l.excluded_reversals),
        None => Ok(()),
    });
    report("projections", projections);
    // Astra H1: immediately narrow any pending/shown follower and space reveals on quarantine.
    let now = crate::now_ms();
    report("followers", crate::notifier::narrow_pending_and_shown(conn, account, now));
    report("spaces", crate::space_fronts::narrow_pending_and_shown(conn, account, now));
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
    refresh_quarantined_projections(conn, account);
    Ok(())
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
    refresh_quarantined_projections(conn, account);
    Ok(())
}

fn inspect_account(
    conn: &Connection,
    account: &str,
    exclude_op_id: Option<&str>,
    overrides: Option<&PurgeOverrides>,
    persist_quarantine: bool,
) -> anyhow::Result<AccountState> {
    let cp = load_checkpoint(conn, account)?;
    let held_rows = load_held_rows(conn, account)?;
    let win_rows = load_win_rows(conn, account)?;
    let Some(cp) = cp else {
        let missing = !held_rows.is_empty()
            || !win_rows.is_empty()
            || has_holds_on_or_tombstone_op(conn, account, exclude_op_id, overrides)?;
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
    let prov = load_provenance_tuples(conn, account)?;
    let expected = compute_digest(&cp, &held_rows, &win_rows, &prov);
    if expected != cp.integrity_hash {
        if persist_quarantine {
            mark_quarantined_existing(conn, account, "integrity_hash mismatch")?;
        }
        return Ok(AccountState::Quarantined);
    }
    match validate_bindings(conn, account, &cp, &held_rows, &win_rows, overrides)? {
        Ok(ev) => Ok(AccountState::Valid { evidence: Box::new(ev), rules: cp.rules }),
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
            Some((set, purged)) if set.contains(&id) => override_payload_preserving_pref_key("pref.set", &raw, purged),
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
    let (held_rows, win_rows) = ledger_to_rows(account, ledger, ops);
    let prov = load_provenance_tuples(conn, account)?;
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
    let digest = compute_digest(&cp, &held_rows, &win_rows, &prov);

    conn.execute("DELETE FROM front_held WHERE account_id = ?1", [account])?;
    {
        let mut st = conn.prepare_cached(
            "INSERT INTO front_held
                (account_id, item_id, op_id, kind, front_id, reason, detail, decided_by,
                 at_ingest, applied, resolution, resolution_op, by, resolved_hlc)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        )?;
        for r in &held_rows {
            st.execute(params![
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
    }

    conn.execute("DELETE FROM identity_ledger_win WHERE account_id = ?1", [account])?;
    {
        let mut st = conn.prepare_cached("INSERT INTO identity_ledger_win (account_id, op_id) VALUES (?1, ?2)")?;
        for w in &win_rows {
            st.execute(params![account, w])?;
        }
    }

    conn.execute(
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
        params![account, cp.t_held_op, cp.t_held, i64::from(cp.t_held_unproven), cp.through_seq, cp.rules, digest,],
    )?;
    Ok(())
}

fn empty_clean_ledger(evidence: Evidence) -> Ledger {
    Ledger {
        t_held: evidence.t_held,
        items: Vec::new(),
        outcomes: BTreeMap::new(),
        mask: chorus_core::front_history::Mask::default(),
        never_applied: BTreeSet::new(),
        through: evidence.through_seq,
        evidence,
        remap_out: BTreeSet::new(),
        excluded_reversals: BTreeSet::new(),
        reversed_overrides: BTreeMap::new(),
        quarantined: false,
        pub_without_unproven: chorus_core::front_history::Mask::default(),
        pub_with_unproven: chorus_core::front_history::Mask::default(),
    }
}

fn has_newer_held_op(
    conn: &Connection,
    account: &str,
    after_seq: i64,
    before_seq: Option<i64>,
) -> anyhow::Result<bool> {
    let scope = format!("account:{account}");
    Ok(conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM op
             WHERE scope = ?1 AND status = 'applied' AND seq > ?2 AND (?3 IS NULL OR seq < ?3)
               AND (kind LIKE 'front.%' OR kind LIKE 'remap.%') LIMIT 1)",
        )?
        .query_row(params![scope, after_seq, before_seq], |r| r.get(0))?)
}

fn has_any_remap_op(conn: &Connection, account: &str) -> anyhow::Result<bool> {
    let scope = format!("account:{account}");
    // Matches partial index `op_remap_scope` for O(1) seek even on 100k-op histories.
    Ok(conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM op
             WHERE scope = ?1 AND status = 'applied' AND kind IN ('remap.create', 'remap.reverse') LIMIT 1)",
        )?
        .query_row([scope], |r| r.get(0))?)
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
pub fn after_op(conn: &Connection, o: &Op, unproven_write: bool) -> anyhow::Result<AfterOp> {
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
    let state = inspect_account_for_append(conn, account, &o.id)?;
    match state {
        // The own history still follows a (fail-closed) ledger, folded from the log alone; the same
        // ops can move what it takes from the earlier ones.
        AccountState::Quarantined => Ok(AfterOp { ledger: None, shifted: relevant && !is_simple_live_front_op(o) }),
        AccountState::Inactive => {
            if !turns_holds_on(o) {
                return Ok(AfterOp::default());
            }
            let (ops, unproven) = load_account_ops(conn, account, None)?;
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
        AccountState::Valid { mut evidence, rules } => {
            // Opus L2 / Astra M8: O(1) incremental checkpoint advance on ordinary live front ops
            // when the account has zero held items, zero wins, zero unproven ops, and no remap ops
            // (so the op cannot become held or alter any item), preserving exact digest & rules.
            if !unproven_write
                && evidence.items.is_empty()
                && evidence.ever_won.is_empty()
                && evidence.unproven_ranges.is_empty()
                && !evidence.t_held_unproven
                && let (Some(th), Some(new_seq)) = (evidence.through_seq, o.seq)
                && new_seq > th
                && is_simple_live_front_op(o)
                && !has_newer_held_op(conn, account, th, Some(new_seq))?
                && !has_any_remap_op(conn, account)?
            {
                evidence.through_seq = Some(new_seq);
                let cp = CheckpointRow {
                    account_id: account.into(),
                    t_held_op: evidence.t_held_op.clone(),
                    t_held: evidence.t_held,
                    t_held_unproven: false,
                    through_seq: Some(new_seq),
                    rules,
                    integrity_hash: String::new(),
                    quarantined: false,
                };
                let digest = compute_digest(&cp, &[], &[], &[]);
                conn.prepare_cached(
                    "UPDATE identity_ledger_checkpoint SET through_seq = ?2, integrity_hash = ?3 WHERE account_id = ?1",
                )?
                .execute(params![account, new_seq, digest])?;
                return Ok(AfterOp { ledger: Some(empty_clean_ledger(*evidence)), shifted: false });
            }
            let (ops, unproven) = load_account_ops(conn, account, None)?;
            match core_held::restore_evidence(account, &ops, &evidence, &unproven) {
                Ok(ledger) => {
                    // Preserve `rules` (never raise on later appends, L2).
                    write_validated(conn, account, &ledger, &ops, rules)?;
                    let shifted = relevant && !is_simple_live_front_op(o) && {
                        let before: Vec<Op> = ops.iter().filter(|x| x.id != o.id).cloned().collect();
                        core_held::restore_evidence(account, &before, &evidence, &unproven)
                            .map_or(true, |before| ledger.shifts(&before, o))
                    };
                    Ok(AfterOp { ledger: Some(ledger), shifted })
                }
                Err(why) => {
                    // Opus M5: quarantine sticky rather than rejecting the live write.
                    mark_quarantined_existing(conn, account, why)?;
                    let ev =
                        Evidence { erase_fence_seq: erase_fence_seq(conn)?, quarantined: true, ..Default::default() };
                    let ledger = core_held::fold_with_unproven(account, &ops, &ev, &unproven);
                    Ok(AfterOp { ledger: Some(ledger), shifted: true })
                }
            }
        }
    }
}

/// Like `inspect_account`, excluding the just-inserted op `new_op_id` from the provenance-tuple
/// check (since `oplog::insert` already inserted `new_op_id` before `after_op` runs in the same tx).
fn inspect_account_for_append(conn: &Connection, account: &str, new_op_id: &str) -> anyhow::Result<AccountState> {
    let cp = load_checkpoint(conn, account)?;
    let held_rows = load_held_rows(conn, account)?;
    let win_rows = load_win_rows(conn, account)?;
    let Some(cp) = cp else {
        let missing = !held_rows.is_empty()
            || !win_rows.is_empty()
            || has_holds_on_or_tombstone_op(conn, account, Some(new_op_id), None)?;
        if missing {
            insert_quarantined_shell(conn, account, "missing checkpoint row on append")?;
            return Ok(AccountState::Quarantined);
        }
        return Ok(AccountState::Inactive);
    };
    if cp.quarantined {
        return Ok(AccountState::Quarantined);
    }
    let mut prov = load_provenance_tuples(conn, account)?;
    prov.retain(|(_, id, _, _)| id != new_op_id);
    let expected = compute_digest(&cp, &held_rows, &win_rows, &prov);
    if expected != cp.integrity_hash {
        mark_quarantined_existing(conn, account, "integrity_hash mismatch on append")?;
        return Ok(AccountState::Quarantined);
    }
    match validate_bindings(conn, account, &cp, &held_rows, &win_rows, None)? {
        Ok(ev) => Ok(AccountState::Valid { evidence: Box::new(ev), rules: cp.rules }),
        Err(why) => {
            mark_quarantined_existing(conn, account, why)?;
            Ok(AccountState::Quarantined)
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
            AccountState::Valid { evidence, rules } => {
                let (ops, unproven) = load_account_ops(conn, &account, overrides)?;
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
    let (ops, unproven) = load_account_ops(conn, account, None)?;
    let ev = Evidence { erase_fence_seq: erase_fence_seq(conn)?, ..Default::default() };
    let ledger = core_held::fold_with_unproven(account, &ops, &ev, &unproven);
    if ledger.t_held.is_some() {
        write_validated(conn, account, &ledger, &ops, HELD_RULES_VERSION)?;
        refresh_account_projections(conn, account, &ledger.excluded_reversals)?;
        return Ok(Some(ledger));
    }
    Ok(None)
}

/// Summary returned by [`repair_account`] (D-546).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepairReport {
    pub repaired: bool,
    pub items: usize,
    pub fence_seq: i64,
}

/// Explicit offline operator repair for a quarantined account's held-evidence ledger (D-546).
/// Rebuilds `identity_ledger_checkpoint`, `front_held`, and `identity_ledger_win` from the op log,
/// advances `held_erase_fence_seq` so pre-repair items cannot be D-262 erased without original
/// proof, clears `quarantined = 0`, and refreshes the account's derived projections.
pub fn repair_account(conn: &Connection, account: &str) -> anyhow::Result<RepairReport> {
    let report = crate::db::savepoint(conn, "repair_held", || {
        let exists: bool = conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM account WHERE id = ?1)")?
            .query_row([account], |r| r.get(0))?;
        anyhow::ensure!(exists, "account {account} not found");

        let needs_repair = match inspect_account(conn, account, None, None, false)? {
            AccountState::Quarantined => true,
            AccountState::Inactive | AccountState::Valid { .. } => false,
        };
        if !needs_repair {
            let fence = erase_fence_seq(conn)?;
            return Ok(RepairReport { repaired: false, items: 0, fence_seq: fence });
        }

        let max_seq: i64 = conn.query_row("SELECT coalesce(max(seq), 0) FROM op", [], |r| r.get(0))?;
        let fence = advance_erase_fence(conn, max_seq)?;
        let (ops, unproven) = load_account_ops(conn, account, None)?;
        let ev = Evidence { erase_fence_seq: fence, ..Default::default() };
        let ledger = core_held::fold_with_unproven(account, &ops, &ev, &unproven);
        let items = ledger.items.len();
        if ledger.t_held.is_some() {
            write_validated(conn, account, &ledger, &ops, HELD_RULES_VERSION)?;
            refresh_account_projections(conn, account, &ledger.excluded_reversals)?;
        } else {
            // No `holds_on` op survives (e.g. it was purged); remove corrupt held rows and checkpoint
            // so the account returns to clean inactive state under the raised erase fence.
            conn.execute("DELETE FROM front_held WHERE account_id = ?1", [account])?;
            conn.execute("DELETE FROM identity_ledger_win WHERE account_id = ?1", [account])?;
            conn.execute("DELETE FROM identity_ledger_checkpoint WHERE account_id = ?1", [account])?;
            refresh_account_projections(conn, account, &BTreeSet::new())?;
        }
        crate::db::rotate_generation(conn)?;
        Ok(RepairReport { repaired: true, items, fence_seq: fence })
    })?;
    if report.repaired {
        tracing::info!(
            account,
            items = report.items,
            fence_seq = report.fence_seq,
            "repaired quarantined held ledger (D-546)"
        );
    }
    Ok(report)
}

/// Load an account's validated held ledger (or quarantined fail-closed ledger).
/// Returns `Ok(None)` when held review is inactive or the account has no `T_held`.
pub fn load_ledger(conn: &Connection, account: &str) -> anyhow::Result<Option<Ledger>> {
    if !is_enabled() || is_suppressed_for_import() {
        return Ok(None);
    }
    // Note: connection may be read-only on reader pool; only persist quarantine when writable.
    let readonly = conn.is_readonly("main")? || conn.pragma_query_value(None, "query_only", |r| r.get::<_, bool>(0))?;
    let state = inspect_account(conn, account, None, None, !readonly)?;
    match state {
        AccountState::Inactive => Ok(None),
        AccountState::Quarantined => {
            let (ops, unproven) = load_account_ops(conn, account, None)?;
            let ev = Evidence { erase_fence_seq: erase_fence_seq(conn)?, quarantined: true, ..Default::default() };
            Ok(Some(core_held::fold_with_unproven(account, &ops, &ev, &unproven)))
        }
        AccountState::Valid { evidence, .. } => {
            // Opus L2 / Astra M8: when validated evidence has zero pins, zero wins, zero unproven
            // ops, and `through_seq` is caught up to the op log, the ledger is clean in O(1)
            // without refolding the full history.
            if evidence.items.is_empty()
                && evidence.ever_won.is_empty()
                && evidence.unproven_ranges.is_empty()
                && !evidence.t_held_unproven
                && let Some(th) = evidence.through_seq
                && !has_newer_held_op(conn, account, th, None)?
            {
                return Ok(Some(empty_clean_ledger(*evidence)));
            }
            let (ops, unproven) = load_account_ops(conn, account, None)?;
            match core_held::restore_evidence(account, &ops, &evidence, &unproven) {
                Ok(ledger) => Ok(Some(ledger)),
                Err(why) => {
                    if !readonly {
                        mark_quarantined_existing(conn, account, why)?;
                    }
                    let ev =
                        Evidence { erase_fence_seq: erase_fence_seq(conn)?, quarantined: true, ..Default::default() };
                    Ok(Some(core_held::fold_with_unproven(account, &ops, &ev, &unproven)))
                }
            }
        }
    }
}

fn account_has_purged_held_op(conn: &Connection, account: &str, t_held_op: Option<&str>) -> anyhow::Result<bool> {
    let scope = format!("account:{account}");
    let purged_sql = crate::data_locations::is_purged_sql("op");
    let found: bool = conn.query_row(
        &format!(
            "SELECT EXISTS(
                SELECT 1 FROM op
                WHERE scope = ?1 AND status = 'applied'
                  AND (kind LIKE 'front.%' OR kind LIKE 'remap.%' OR (?2 IS NOT NULL AND id = ?2))
                  AND {purged_sql}
             )"
        ),
        params![scope, t_held_op],
        |r| r.get(0),
    )?;
    Ok(found)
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
        let held_rows = load_held_rows(source, &account).map_err(|e| format!("load front_held {account}: {e:#}"))?;
        let win_rows = load_win_rows(source, &account).map_err(|e| format!("load win {account}: {e:#}"))?;
        let Some(cp) = cp else {
            // Missing checkpoint on an unmarked account -> fail closed!
            return Err(format!("held ledger missing checkpoint for account {account}"));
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
        // Unmarked account: validate integrity_hash + provenance tuples + structural bindings.
        let prov = load_provenance_tuples(source, &account).map_err(|e| format!("load provenance {account}: {e:#}"))?;
        let expected_hash = compute_digest(&cp, &held_rows, &win_rows, &prov);
        if expected_hash != cp.integrity_hash {
            return Err(format!("held ledger integrity_hash mismatch for account {account}"));
        }
        match validate_bindings(source, &account, &cp, &held_rows, &win_rows, None)
            .map_err(|e| format!("validate bindings {account}: {e:#}"))?
        {
            Ok(_) => {}
            Err(why) => return Err(format!("held ledger binding mismatch for account {account}: {why}")),
        }

        // Check replay eligibility: rules == HELD_RULES_VERSION and no purged held-relevant ops.
        if cp.rules != HELD_RULES_VERSION {
            tracing::info!(
                account = %account,
                stored_rules = cp.rules,
                current_rules = HELD_RULES_VERSION,
                "verify_rebuild: skipping held replay due to rules version upgrade"
            );
            continue;
        }
        let has_purged = account_has_purged_held_op(source, &account, cp.t_held_op.as_deref())
            .map_err(|e| format!("purged check {account}: {e:#}"))?;
        if has_purged {
            tracing::info!(
                account = %account,
                "verify_rebuild: skipping held replay because a held-relevant op was purged"
            );
            continue;
        }

        // Full replay from empty pins over the complete ordered op stream with stored provenance!
        let (ops, unproven) =
            load_account_ops(source, &account, None).map_err(|e| format!("load ops {account}: {e:#}"))?;
        let fence = erase_fence_seq(source).map_err(|e| format!("load erase fence: {e:#}"))?;
        let empty = Evidence { erase_fence_seq: fence, ..Default::default() };
        let replayed = core_held::fold_with_unproven(&account, &ops, &empty, &unproven);
        if replayed.evidence.t_held_op != cp.t_held_op
            || replayed.evidence.t_held != cp.t_held
            || replayed.evidence.t_held_unproven != cp.t_held_unproven
        {
            return Err(format!("held ledger replay t_held mismatch for account {account}"));
        }
        let (exp_held, exp_wins) = ledger_to_rows(&account, &replayed, &ops);
        if exp_held != held_rows {
            return Err(format!("held ledger replay front_held mismatch for account {account}"));
        }
        if exp_wins != win_rows {
            return Err(format!("held ledger replay identity_ledger_win mismatch for account {account}"));
        }
    }
    Ok(quarantined_warnings)
}
