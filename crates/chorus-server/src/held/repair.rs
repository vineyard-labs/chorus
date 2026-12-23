//! `chorus-server account repair-held` (D-546): give an account a held ledger the backup check can
//! replay again, without letting out anything the old one kept back.
//!
//! The backup check compares the stored ledger with a fold of the log from empty evidence, so the
//! repaired ledger **is** that fold. Whatever the old evidence held and the fold would let out is
//! marked `op.unproven`: D-544's treatment of history nobody can vouch for. The owner sees such a
//! switch, a remap waits for review, and followers and spaces get neither until the owner confirms
//! it or writes a new switch. An account for which even that is not enough stays quarantined, which
//! hides it whole and does not stop the backups of the others. Such a refusal leaves the old ledger's
//! rows as they were: they are why it refused, and the next repair must still find them.

use std::collections::BTreeSet;

use chorus_core::identity::held::{self as core_held, Evidence, HELD_RULES_VERSION, Ledger, Part, Pinned};
use chorus_core::op::Op;
use rusqlite::Connection;

use super::{
    AccountState, account_has_purged_held_op, advance_erase_fence, check_rows, delete_rows, erase_fence_seq,
    insert_quarantined_shell, inspect_account, load_checkpoint, load_held_rows, load_provenance_tuples, load_whole_log,
    load_win_rows, mark_quarantined_existing, parse_reason, refresh_account_projections, replay_mismatch,
    turns_holds_on, write_validated,
};

/// Summary returned by [`repair_account`] (D-546).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepairReport {
    pub repaired: bool,
    pub items: usize,
    pub fence_seq: i64,
    /// Ops newly marked unproven: followers and spaces do not get them until the owner confirms.
    pub withheld: usize,
    /// The repair could not keep something hidden, so the account is (still) quarantined, and why.
    pub still_quarantined: Option<String>,
}

/// What the account's stored rows still say of what was held.
enum Old {
    /// A whole ledger that does not replay.
    Live(Evidence),
    /// A quarantined one, with its evidence if the rows are still signed and fit the log.
    Quarantined(Option<Evidence>),
}

/// Explicit offline operator repair of one account's held-evidence ledger (D-546): a quarantined one,
/// or one the backup check refuses because its live ledger and a replay disagree. Advances
/// `held_erase_fence_seq`, so items from before the repair cannot be erased (D-262) without the
/// original proof, and derives the account's projections again.
pub fn repair_account(conn: &Connection, account: &str) -> anyhow::Result<RepairReport> {
    let report = crate::db::savepoint(conn, "repair_held", || {
        let exists: bool = conn
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM account WHERE id = ?1)")?
            .query_row([account], |r| r.get(0))?;
        anyhow::ensure!(exists, "account {account} not found");

        let old = match inspect_account(conn, account, None, None, false)? {
            AccountState::Quarantined => Old::Quarantined(match load_checkpoint(conn, account)? {
                Some(cp) => {
                    let (held, wins) = (load_held_rows(conn, account)?, load_win_rows(conn, account)?);
                    let prov = load_provenance_tuples(conn, account)?;
                    check_rows(conn, account, &cp, &held, &wins, &prov, None, None)?.ok()
                }
                None => None,
            }),
            AccountState::Valid { evidence, .. } if replay_mismatch(conn, account)?.is_some() => Old::Live(*evidence),
            AccountState::Inactive | AccountState::Valid { .. } => {
                return Ok(RepairReport {
                    repaired: false,
                    items: 0,
                    fence_seq: erase_fence_seq(conn)?,
                    withheld: 0,
                    still_quarantined: None,
                });
            }
        };
        refold(conn, account, old)
    })?;
    if report.repaired {
        tracing::info!(
            account,
            items = report.items,
            withheld = report.withheld,
            fence_seq = report.fence_seq,
            "repaired held ledger (D-546)"
        );
    }
    Ok(report)
}

/// The ops that may have turned held review on, in `seq` order: a live `identity.holds_on = true`, or
/// a purged record of that key, whose value is gone (D-546).
fn turn_ons(ops: &[Op]) -> Vec<&Op> {
    ops.iter().filter(|o| turns_holds_on(o) || core_held::is_purged_holds_on_pref(o)).collect()
}

/// Nothing pinned but the turn-on, and that only when its record is purged: a fold finds a live one
/// itself. The **first** candidate is taken: too early a turn-on holds more, never less.
fn empty_evidence(ops: &[Op], unproven: &BTreeSet<String>, fence: i64) -> Evidence {
    let mut ev = Evidence { erase_fence_seq: fence, ..Default::default() };
    if let Some(first) = turn_ons(ops).first()
        && core_held::is_purged_holds_on_pref(first)
    {
        ev.t_held_op = Some(first.id.clone());
        ev.t_held = first.seq;
        ev.t_held_unproven = unproven.contains(&first.id);
    }
    ev
}

/// Every op `ledger` keeps from followers and spaces, or out of the lineage they are read through.
fn kept_back(ledger: &Ledger, ops: &[Op]) -> BTreeSet<String> {
    let publications = [&ledger.pub_without_unproven, &ledger.pub_with_unproven];
    ops.iter()
        .filter(|o| !chorus_core::op::is_purged(&o.payload))
        .filter(|o| match o.kind.as_str() {
            "remap.create" => ledger.mask.out.contains(&o.id),
            "remap.reverse" => ledger.excluded_reversals.contains(&o.id),
            "front.review_resolve" => false,
            k if k.starts_with("front.") => {
                let placed = k == "front.change" && o.v == 2;
                publications.iter().any(|m| m.out.contains(&o.id) || (placed && !m.selected.contains(&o.id)))
            }
            _ => false,
        })
        .map(|o| o.id.clone())
        .collect()
}

/// What the rows of a quarantined account still say was held. They failed their check, so they may
/// only hold more: each readable row pins its item, and its op is judged as well.
fn items_still_readable(
    conn: &Connection,
    account: &str,
    ops: &[Op],
) -> anyhow::Result<chorus_core::map::Map<String, Pinned>> {
    let kinds: std::collections::BTreeMap<&str, &str> = ops.iter().map(|o| (o.id.as_str(), o.kind.as_str())).collect();
    let mut items = chorus_core::map::Map::new();
    for r in load_held_rows(conn, account)? {
        let Some(item) = core_held::parse_item(&r.item_id) else { continue };
        let (Some(kind), Some(reason)) = (kinds.get(item.op_id), parse_reason(&r.reason)) else { continue };
        items.insert(
            r.item_id.clone(),
            Pinned {
                op_id: item.op_id.into(),
                kind: (*kind).into(),
                front_id: r.front_id,
                reason,
                detail: serde_json::from_str(&r.detail).unwrap_or_default(),
                decided_by: item.op_id.into(),
            },
        );
    }
    Ok(items)
}

/// The decisions that would confirm an op of `marked` although they were made before the repair marked
/// it: `(decision, op)`. "Apply" on `held:<op>#restored` meant nothing while the op was proven, so it
/// must not count as the owner's answer now. Marked unproven too, it does nothing (D-544 rule 5).
fn early_confirmations(ops: &[Op], marked: &BTreeSet<String>) -> Vec<(String, String)> {
    let live: BTreeSet<&str> =
        ops.iter().filter(|o| !chorus_core::op::is_purged(&o.payload)).map(|o| o.id.as_str()).collect();
    ops.iter()
        .filter(|o| o.kind == "front.review_resolve" && o.payload["resolution"] == "apply")
        .filter_map(|o| {
            let item = core_held::parse_item(o.payload["review_id"].as_str()?)?;
            let early = item.part == Part::Restored && marked.contains(item.op_id) && live.contains(item.op_id);
            early.then(|| (o.id.clone(), item.op_id.to_string()))
        })
        .collect()
}

fn mark_unproven(conn: &Connection, ids: &BTreeSet<String>) -> anyhow::Result<()> {
    let mut st = conn.prepare_cached("UPDATE op SET unproven = 1 WHERE id = ?1")?;
    for id in ids {
        st.execute([id])?;
    }
    Ok(())
}

fn refold(conn: &Connection, account: &str, old: Old) -> anyhow::Result<RepairReport> {
    let max_seq: i64 = conn.query_row("SELECT coalesce(max(seq), 0) FROM op", [], |r| r.get(0))?;
    let fence = advance_erase_fence(conn, max_seq)?;
    let (ops, mut unproven) = load_whole_log(conn, account, None)?;
    let candidates = turn_ons(&ops);
    let mut withheld = BTreeSet::new();
    let mut void = BTreeSet::new();
    let mut items = 0;
    let mut still_quarantined = None;

    if let Some(first_on) = candidates.first() {
        let judge = |unproven: &BTreeSet<String>| {
            core_held::fold_with_unproven(account, &ops, &empty_evidence(&ops, unproven, fence), unproven)
        };
        let restore = |ev: Evidence| core_held::restore_evidence(account, &ops, &ev, &unproven).ok();
        // `live`: what the ledger answered until now, if it still answers. `signed`: what a
        // quarantined one would, which may only hold more
        let (live, signed) = match old {
            Old::Live(ev) => (restore(ev), None),
            Old::Quarantined(ev) => (None, ev.and_then(restore)),
        };
        // A purged op may have been what held another one, and with the evidence gone nobody can tell
        // which; nor from when, if the first of several possible turn-ons is a purged one. Then the
        // log does not say what was held, and everything after the turn-on needs confirming.
        let unknowable = live.is_none()
            && (account_has_purged_held_op(conn, account, None)?
                || (candidates.len() > 1 && core_held::is_purged_holds_on_pref(first_on)));
        let mut hidden = kept_back(&judge(&unproven), &ops);
        hidden.extend(match &live {
            Some(live) => kept_back(live, &ops),
            None => {
                let old = Evidence {
                    t_held_op: Some(first_on.id.clone()),
                    t_held: first_on.seq,
                    t_held_unproven: unproven.contains(&first_on.id),
                    erase_fence_seq: fence,
                    items: items_still_readable(conn, account, &ops)?,
                    ..Default::default()
                };
                kept_back(&core_held::fold_with_unproven(account, &ops, &old, &unproven), &ops)
            }
        });
        hidden.extend(signed.iter().flat_map(|l| kept_back(l, &ops)));
        if unknowable {
            let after = |o: &&Op| o.seq > first_on.seq && o.kind != "front.review_resolve" && o.kind != "pref.set";
            withheld.extend(ops.iter().filter(after).filter(|o| !unproven.contains(&o.id)).map(|o| o.id.clone()));
            unproven.extend(withheld.iter().cloned());
        }
        // Holding one op can let out another (a switch waits only while its split is applied), so until
        // nothing more comes out. Each round marks at least one more op of a finite log.
        let ledger = loop {
            for (decision, op) in early_confirmations(&ops, &withheld) {
                unproven.insert(decision.clone());
                void.insert(decision);
                hidden.insert(op);
            }
            let ledger = judge(&unproven);
            let back = kept_back(&ledger, &ops);
            let out: BTreeSet<String> = hidden.difference(&back).cloned().collect();
            let fresh: BTreeSet<String> = out.difference(&unproven).cloned().collect();
            if fresh.is_empty() {
                if let Some(id) = out.first() {
                    still_quarantined = Some(format!("op {id} was held, and the log alone would let it out"));
                }
                break ledger;
            }
            unproven.extend(fresh.iter().cloned());
            withheld.extend(fresh);
        };
        if still_quarantined.is_none() {
            let mut mismatch = None;
            let written = crate::db::savepoint(conn, "repair_held_rows", || {
                mark_unproven(conn, &withheld)?;
                mark_unproven(conn, &void)?;
                delete_rows(conn, account)?;
                write_validated(conn, account, &ledger, &ops, HELD_RULES_VERSION)?;
                mismatch = replay_mismatch(conn, account)?;
                anyhow::ensure!(mismatch.is_none(), "the repaired ledger does not replay");
                Ok(())
            });
            match mismatch {
                Some(why) => still_quarantined = Some(why),
                None => written?,
            }
        }
        if let Some(why) = &still_quarantined {
            withheld.clear();
            match load_checkpoint(conn, account)? {
                Some(_) => mark_quarantined_existing(conn, account, why)?,
                None => insert_quarantined_shell(conn, account, why)?,
            }
        } else {
            items = ledger.items.len();
            refresh_account_projections(conn, account, &ledger.excluded_reversals)?;
        }
    } else {
        // Held review was never on: there is nothing to keep, only the damaged rows to remove.
        delete_rows(conn, account)?;
        refresh_account_projections(conn, account, &chorus_core::map::Set::new())?;
    }
    crate::db::rotate_generation(conn)?;
    // an account that was not quarantined still shows followers what the old ledger let through
    let now = crate::now_ms();
    crate::notifier::narrow_pending_and_shown(conn, account, now)?;
    crate::space_fronts::narrow_pending_and_shown(conn, account, now)?;
    Ok(RepairReport {
        repaired: still_quarantined.is_none(),
        items,
        fence_seq: fence,
        withheld: withheld.len(),
        still_quarantined,
    })
}
