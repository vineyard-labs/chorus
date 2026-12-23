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
//! No whole log is read.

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
/// and its provenance, which is what the server's fail-closed fold reads.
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
    Ok(Snapshot { account_id: account.into(), epoch: epoch.into(), covered, evidence })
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
    (held_wire::lists_id(s), held_wire::to_frames(s, budget), held_wire::advance_frame(s))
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
