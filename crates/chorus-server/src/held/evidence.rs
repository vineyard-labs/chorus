//! Held evidence for an account's own devices (IDENTITY §8.3, I2a2a step 4; core's `held_wire`).
//!
//! The one place that reads an account's stored held evidence for the wire and decides who gets it
//! (D-443): a device of that account only, that stated `ident3` in its hello, on a release that
//! enables it ([`wanted`]). Callers are the hello (right after `Welcome`), the catch-up handoff
//! (before the account scope's `caught`) and the live fan-out (before a batch's `Ops`, the pusher
//! included); `access_choke_point.rs` holds every other module to calling this one.
//!
//! Reading it folds nothing: the evidence is what [`super::inspect_account`] validates, the same the
//! server's own readers fold with, and a device runs that fold itself (`held::restore_evidence`).
//! No whole log is read, but for the first question after a start or a purge about which ops are
//! purged ([`purged_ops`]).

use std::sync::{LazyLock, Mutex};

use super::*;
use chorus_core::identity::held_wire;
pub use chorus_core::identity::held_wire::Snapshot;
use chorus_core::sync::{CAP_IDENT3, Frame};

/// Whether a device that stated `caps` is sent held evidence: the release enables `ident3` and the
/// device stated it. Followers, spaces, SSE and webhooks never ask: only a device's own account is
/// ever passed to [`frames`].
pub fn wanted(caps: &[String]) -> bool {
    is_enabled() && caps.iter().any(|c| c == CAP_IDENT3)
}

/// The account's held evidence as its devices fold it, with the account scope's highest seq now
/// (`covered`). An account without held review sends no turn-on; a quarantined one sends the fence
/// and its provenance, which is what the server's fail-closed fold reads. Every one names the
/// account's purged ops ([`purged_ops`]).
pub fn snapshot(conn: &Connection, account: &str, epoch: &str) -> anyhow::Result<Snapshot> {
    let scope = format!("account:{account}");
    let covered = crate::oplog::max_seq(conn, &scope)?;
    let persist = !read_only(conn)?;
    let evidence = match inspect_account(conn, account, None, None, persist)? {
        AccountState::Inactive => Evidence { erase_fence_seq: erase_fence_seq(conn)?, ..Default::default() },
        AccountState::Quarantined => Evidence {
            erase_fence_seq: erase_fence_seq(conn)?,
            quarantined: true,
            unproven_ranges: core_held::merge_ranges(
                load_provenance_tuples(conn, account)?.into_iter().map(|(seq, ..)| seq),
            ),
            ..Default::default()
        },
        AccountState::Valid { evidence, .. } => *evidence,
    };
    let (erased, purged) = purged_ops(conn, account, covered)?;
    Ok(Snapshot { account_id: account.into(), epoch: epoch.into(), covered, evidence, erased, purged })
}

/// The purged ops of an account's log this process has found, up to a seq.
struct Found {
    /// `server_meta`'s generation and purge counter then: a purge, a rebuild and a restore move one, and
    /// nothing else rewrites a stored op.
    of: (String, i64),
    through: i64,
    ids: Vec<String>,
}

static FOUND: LazyLock<Mutex<HashMap<String, Found>>> = LazyLock::new(Default::default);

/// Every purged op the held ledger reads (the turn-on's tombstone too), as the two lists of a
/// [`Snapshot`]: deleted for good ([`chorus_core::op::is_held_erased`]), and any other.
///
/// Evidence goes out with every switch, and no index finds these in a log of any length, so the log is
/// read once for each generation and then only past what was read. A code path that writes a tombstone
/// must therefore rotate the generation, as a purge does. What is remembered is where to look, never the
/// answer: each op found is read again here, so an `erased` id is always one whose stored payload says
/// so. Nothing is remembered from inside a write that may still roll back.
fn purged_ops(conn: &Connection, account: &str, to: i64) -> anyhow::Result<(BTreeSet<String>, BTreeSet<String>)> {
    let scope = format!("account:{account}");
    let of = (crate::db::generation(conn)?, crate::backup::generation(conn)?);
    let known = || FOUND.lock().unwrap_or_else(|e| e.into_inner());
    let (through, mut ids) = known().get(account).filter(|f| f.of == of).map_or((0, Vec::new()), |f| {
        // an older read may ask after a newer one: what it can't see yet, the read below leaves out
        (f.through, f.ids.clone())
    });
    if to > through {
        let mut st = conn.prepare_cached(&format!(
            "SELECT id FROM op WHERE scope = ?1 AND seq > ?2 AND seq <= ?3 AND status = 'applied' AND {LEDGER_KINDS}
             AND {}",
            crate::data_locations::is_purged_sql("op")
        ))?;
        for id in st.query_map(params![&scope, through, to], |r| r.get::<_, String>(0))? {
            ids.push(id?);
        }
        // (a database without a generation cannot say when its rows changed)
        if !of.0.is_empty() && (conn.is_autocommit() || read_only(conn)?) {
            let found = Found { of, through: to, ids: ids.clone() };
            known().insert(account.to_string(), found);
        }
    }
    let (mut erased, mut purged) = (BTreeSet::new(), BTreeSet::new());
    let mut st =
        conn.prepare_cached("SELECT kind, payload FROM op WHERE id = ?1 AND scope = ?2 AND status = 'applied'")?;
    for id in ids {
        let row: Option<(String, String)> =
            st.query_row(params![&id, &scope], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let Some((kind, payload)) = row.map(|(k, p)| (k, crate::oplog::parse_payload(&p))) else { continue };
        let ours = kind != "pref.set" || payload[chorus_core::op::PREF_TOMBSTONE_KEY] == core_held::HOLDS_ON;
        if ours && chorus_core::op::is_held_erased(&payload) {
            erased.insert(id);
        } else if ours && chorus_core::op::is_purged(&payload) {
            purged.insert(id);
        }
    }
    Ok((erased, purged))
}

/// The chunks of `account`'s evidence, each at most `budget` bytes, for a device of that account.
pub fn chunks(conn: &Connection, account: &str, epoch: &str, budget: usize) -> anyhow::Result<Vec<Frame>> {
    Ok(held_wire::to_frames(&snapshot(conn, account, epoch)?, budget))
}

/// [`chunks`] for a device of `account` that stated `caps`; none when it is not sent any ([`wanted`]).
pub fn frames(
    conn: &Connection,
    account: &str,
    epoch: &str,
    caps: &[String],
    budget: usize,
) -> anyhow::Result<Vec<Frame>> {
    if !wanted(caps) {
        return Ok(Vec::new());
    }
    chunks(conn, account, epoch, budget)
}

/// What a socket's queue keeps of `s` for one device (`Queue::held`): the name of its lists, its
/// chunks under `budget`, and the same as a head-only advance, which the queue sends instead when
/// that socket last wrote a snapshot with the same lists (step 4 review M4: an ordinary switch moves
/// only the head, and the lists grow with the account's held history).
pub fn package(s: &Snapshot, budget: usize) -> (String, Vec<Frame>, Frame) {
    let lists = format!("{}{}", held_wire::lists_id(s), held_wire::purges_id(s).unwrap_or_default());
    (lists, held_wire::to_frames(s, budget), held_wire::advance_frame(s))
}

/// [`package`] of the account's evidence now, for a device that stated `caps` right after its
/// Welcome; `None` when it is not sent any ([`wanted`]).
pub fn welcome(
    conn: &Connection,
    account: &str,
    epoch: &str,
    caps: &[String],
    budget: usize,
) -> anyhow::Result<Option<(String, Vec<Frame>, Frame)>> {
    if !wanted(caps) {
        return Ok(None);
    }
    Ok(Some(package(&snapshot(conn, account, epoch)?, budget)))
}

/// The chunk size for a socket queue bounded at `max_bytes` (0: unbounded): a quarter of it, so a
/// chunk is admitted behind other frames (`app/queue.rs`), and never more than 16 KiB.
pub fn budget(max_bytes: usize) -> usize {
    let unit = if max_bytes == 0 { 64 * 1024 } else { max_bytes };
    (unit / 4).min(16 * 1024)
}

#[cfg(test)]
mod tests;
