//! What followers and spaces may see of an account's fronts while held review is on, kept beside the
//! ledger (I2a2a S2, D-443, D-544): the one module that reads or writes `front_publication_cache`.
//!
//! The answer is [`chorus_core::identity::held::publication_fold`]: two front folds, one per publication mask. The row
//! keeps each fold as the account's own front cache keeps its index, so a new front op is appended
//! to each side under that side's mask instead of folding the history again. A row is used only
//! when its version, the account's last front seq and a digest of both masks all match: a row left
//! behind by any path answers nothing, it is folded again. Quarantined accounts have no row.

use chorus_core::front_projection::{AppendGuard, Current, Index};
use chorus_core::identity::held::{Ledger, Publication};
use chorus_core::op::Op;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// An old row is folded again. The sides are indexes as `fronts` caches them, so its version is part of
/// this one; bump the first number when only this row or its masks change.
const VERSION: i64 = 1000 + crate::fronts::CACHE_VERSION;

thread_local! {
    static BUILDS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How often this thread folded an account's whole front history for its row.
#[cfg(any(test, feature = "test-hooks"))]
pub fn builds_for_test() -> u64 {
    BUILDS.with(std::cell::Cell::get)
}

/// One side as stored: an index, the way `front_system_cache` keeps one.
#[derive(Serialize, Deserialize)]
struct Side {
    current: Current,
    guard: AppendGuard,
}

/// The two folds: `with` is `None` while both publication masks are equal.
struct Sides {
    without: Index,
    with: Option<Index>,
}

struct Row {
    version: i64,
    last_front_seq: i64,
    masks: String,
    without: String,
    with: Option<String>,
}

/// What may leave the account, and the ledger that says so. `None`: held review is off for it. A
/// quarantined account answers empty before any op is read.
pub(crate) fn published(conn: &Connection, account: &str) -> anyhow::Result<Option<(Ledger, Publication)>> {
    if super::marked_quarantined(conn, account)? {
        return Ok(Some((Ledger { quarantined: true, ..Ledger::default() }, Publication::default())));
    }
    let Some(ledger) = super::load_ledger(conn, account)? else { return Ok(None) };
    if ledger.quarantined {
        return Ok(Some((ledger, Publication::default())));
    }
    let (seq, digest) = (front_seq(conn, account, None)?, masks(&ledger));
    let cached = row(conn, account)?.filter(|r| r.last_front_seq == seq && r.masks == digest);
    let sides = match cached.and_then(|r| decode(account, &r)) {
        Some(sides) => sides,
        None => {
            let sides = build(account, &ledger, seq, &crate::fronts::account_ops(conn, account)?);
            // a reader may not write (`Db::read()` is `query_only`); it only folds
            if !super::read_only(conn)? {
                store(conn, account, &sides, seq, &digest)?;
            }
            sides
        }
    };
    let view = Publication::of_folds(sides.without.current, sides.with.map(|w| w.current));
    Ok(Some((ledger, view)))
}

/// After `o` was judged into `ledger` ([`super::after_op`]): append it to each side, or fold again
/// when an append is refused. `shifted` (earlier ops are judged otherwise now): the row goes, and
/// the refresh that follows makes it again ([`rebuild`]).
pub(super) fn after_op(conn: &Connection, account: &str, o: &Op, ledger: &Ledger, shifted: bool) -> anyhow::Result<()> {
    if shifted {
        return delete(conn, account);
    }
    let again = || rebuild_with(conn, account, ledger, &crate::fronts::account_ops(conn, account)?);
    let Some(row) = row(conn, account)? else { return again() };
    let digest = masks(ledger);
    let seq = front_seq(conn, account, None)?;
    if row.last_front_seq == seq && row.masks == digest && row.version == VERSION {
        // not a front op, and no mask moved: nothing followers see changed
        return Ok(());
    }
    if o.kind.starts_with("front.")
        && o.seq == Some(seq)
        && row.last_front_seq == front_seq(conn, account, o.seq)?
        && row.masks == masks_without(ledger, &o.id)
        && let Some(mut sides) = decode(account, &row)
        && append(account, &mut sides, o, ledger)
    {
        return store(conn, account, &sides, seq, &digest);
    }
    again()
}

/// A held change is a tombstone now (§8.7), and nothing else is judged otherwise (`super::sign_after_erase` asked).
/// Both sides were folded without it: the row is for the masks of `after` from now on. A row that was not for
/// those of `before` is made again.
pub(super) fn after_erase(conn: &Connection, account: &str, before: &Ledger, after: &Ledger) -> anyhow::Result<()> {
    let split = |l: &Ledger| l.pub_without_unproven != l.pub_with_unproven;
    let stands = row(conn, account)?.is_some_and(|r| r.version == VERSION && r.masks == masks(before))
        && split(before) == split(after);
    if !stands {
        return rebuild(conn, account);
    }
    conn.prepare_cached("UPDATE front_publication_cache SET masks = ?2 WHERE account_id = ?1")?
        .execute([account, &masks(after)])?;
    Ok(())
}

/// Make the account's row again from its log, or delete it: quarantined or held review off.
pub(crate) fn rebuild(conn: &Connection, account: &str) -> anyhow::Result<()> {
    rebuild_of(conn, account, &crate::fronts::account_ops(conn, account)?)
}

/// [`rebuild`] for a caller that has read the account's front ops (`fronts::account_ops`).
pub(super) fn rebuild_of(conn: &Connection, account: &str, ops: &[Op]) -> anyhow::Result<()> {
    match super::load_ledger(conn, account)? {
        Some(ledger) => rebuild_with(conn, account, &ledger, ops),
        None => delete(conn, account),
    }
}

fn rebuild_with(conn: &Connection, account: &str, ledger: &Ledger, ops: &[Op]) -> anyhow::Result<()> {
    if ledger.quarantined {
        return delete(conn, account);
    }
    let seq = front_seq(conn, account, None)?;
    let sides = build(account, ledger, seq, ops);
    store(conn, account, &sides, seq, &masks(ledger))
}

/// One append per side, with that side's mask (`Index::append_judged`). An op the fold takes no event
/// from (a resolution, an opaque op) moves only the watermark, as a held one does.
fn append(account: &str, sides: &mut Sides, o: &Op, ledger: &Ledger) -> bool {
    let no_event = !matches!(chorus_core::front_history::Event::from_op(account, o), Ok(Some(_)));
    let split = ledger.pub_without_unproven != ledger.pub_with_unproven;
    let mut with = match (split, sides.with.take()) {
        (true, with) => Some(with.unwrap_or_else(|| sides.without.clone())),
        (false, _) => None,
    };
    let out = |mask: &chorus_core::front_history::Mask| no_event || mask.out.contains(&o.id);
    if !sides.without.append_judged(o, out(&ledger.pub_without_unproven)) {
        return false;
    }
    if let Some(with) = &mut with
        && !with.append_judged(o, out(&ledger.pub_with_unproven))
    {
        return false;
    }
    sides.with = with;
    true
}

fn build(account: &str, ledger: &Ledger, seq: i64, ops: &[Op]) -> Sides {
    BUILDS.with(|c| c.set(c.get() + 1));
    let side = |mask| Index::from_ops_masked(account, ops, mask, Some(seq));
    let with = (ledger.pub_without_unproven != ledger.pub_with_unproven).then(|| side(&ledger.pub_with_unproven));
    Sides { without: side(&ledger.pub_without_unproven), with }
}

/// The masks a row was folded under. A row whose digest differs answers nothing.
fn masks(ledger: &Ledger) -> String {
    digest(&ledger.pub_without_unproven, &ledger.pub_with_unproven)
}

/// [`masks`] without `id`: what the row must say before `id` arrived, for the append to be sound.
fn masks_without(ledger: &Ledger, id: &str) -> String {
    let drop = |m: &chorus_core::front_history::Mask| {
        let mut m = m.clone();
        m.out.remove(id);
        m.selected.remove(id);
        m
    };
    digest(&drop(&ledger.pub_without_unproven), &drop(&ledger.pub_with_unproven))
}

fn digest(without: &chorus_core::front_history::Mask, with: &chorus_core::front_history::Mask) -> String {
    let mut h = Sha256::new();
    h.update(serde_json::to_vec(&(without, with)).unwrap_or_default());
    crate::hex(&h.finalize())
}

fn front_seq(conn: &Connection, account: &str, before: Option<i64>) -> anyhow::Result<i64> {
    crate::fronts::front_seq(conn, account, before)
}

fn row(conn: &Connection, account: &str) -> anyhow::Result<Option<Row>> {
    Ok(conn
        .prepare_cached(
            "SELECT version, last_front_seq, masks, without_unproven, with_unproven
             FROM front_publication_cache WHERE account_id = ?1",
        )?
        .query_row([account], |r| {
            Ok(Row {
                version: r.get(0)?,
                last_front_seq: r.get(1)?,
                masks: r.get(2)?,
                without: r.get(3)?,
                with: r.get(4)?,
            })
        })
        .optional()?)
}

fn decode(account: &str, row: &Row) -> Option<Sides> {
    if row.version != VERSION {
        return None;
    }
    let side = |text: &str| -> Option<Index> {
        let s: Side = serde_json::from_str(text).ok()?;
        (s.guard.ledger == Some(row.last_front_seq)).then(|| Index::from_cached(account, s.current, s.guard))
    };
    let without = side(&row.without)?;
    let with = match &row.with {
        Some(text) => Some(side(text)?),
        None => None,
    };
    Some(Sides { without, with })
}

fn store(conn: &Connection, account: &str, sides: &Sides, seq: i64, masks: &str) -> anyhow::Result<()> {
    let text = |i: &Index| serde_json::to_string(&Side { current: i.current.clone(), guard: i.guard.clone() });
    let with = sides.with.as_ref().map(text).transpose()?;
    conn.prepare_cached(
        "INSERT INTO front_publication_cache(account_id, version, last_front_seq, masks, without_unproven, with_unproven)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(account_id) DO UPDATE SET version = excluded.version, last_front_seq = excluded.last_front_seq,
            masks = excluded.masks, without_unproven = excluded.without_unproven, with_unproven = excluded.with_unproven",
    )?
    .execute(params![account, VERSION, seq, masks, text(&sides.without)?, with])?;
    Ok(())
}

fn delete(conn: &Connection, account: &str) -> anyhow::Result<()> {
    conn.prepare_cached("DELETE FROM front_publication_cache WHERE account_id = ?1")?.execute([account])?;
    Ok(())
}

/// Whether the account's row would answer a read now, without folding: the write paths keep it so.
#[cfg(any(test, feature = "test-hooks"))]
pub fn row_is_current_for_test(conn: &Connection, account: &str) -> anyhow::Result<bool> {
    let Some(ledger) = super::load_ledger(conn, account)? else { return Ok(false) };
    let seq = front_seq(conn, account, None)?;
    Ok(row(conn, account)?
        .is_some_and(|r| r.last_front_seq == seq && r.masks == masks(&ledger) && decode(account, &r).is_some()))
}
