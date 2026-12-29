//! The worker's pass over everything that waits: the repair at start, switches, chat alerts, the fronting
//! spaces see. What fails holds back only itself ([`crate::holds`]).

use std::collections::BTreeSet;

use rusqlite::Connection;

use super::{PENDING_SQL, on_policy_change, reveal_due};
use crate::holds::{Holds, Part, Unit};
use crate::push::Outbound;

/// What the worker knows between two passes. A new one starts from the beginning: it repairs every account
/// before it reveals anything of it.
#[derive(Default)]
pub struct Worker {
    /// The accounts whose repair has not succeeded yet; `None` until they are listed.
    unrepaired: Option<BTreeSet<String>>,
    holds: Holds,
}

/// What one pass came to.
pub struct Pass {
    /// To send once the lock is released, also if the pass could not go on: what they tell is committed.
    pub pushes: Vec<Outbound>,
    /// The database itself failed, and the pass ended there.
    pub failed: Option<anyhow::Error>,
}

/// What one pass produced: rows handled, and encrypted pushes to send once the lock is released.
#[derive(Default)]
pub struct Processed {
    pub handled: usize,
    pub pushes: Vec<Outbound>,
}

/// Reveal and deliver everything due at `now`, once, for a caller that is not the worker. A failure is its
/// error, after everything else was done.
pub fn process_due(conn: &Connection, now: i64) -> anyhow::Result<Processed> {
    let mut worker = Worker { unrepaired: Some(BTreeSet::new()), holds: Holds::default() };
    let mut pushes = Vec::new();
    let handled = worker.go(conn, now, &mut pushes)?;
    match worker.holds.end_pass(now) {
        None => Ok(Processed { handled, pushes }),
        Some(error) => Err(error),
    }
}

impl Worker {
    pub fn pass(&mut self, conn: &Connection, now: i64) -> Pass {
        let mut pushes = Vec::new();
        let failed = self.go(conn, now, &mut pushes).err();
        self.holds.end_pass(now);
        Pass { pushes, failed }
    }

    /// An error is the database's own. Everything else is held back, and the next thing goes on.
    fn go(&mut self, conn: &Connection, now: i64, pushes: &mut Vec<Outbound>) -> anyhow::Result<usize> {
        let switches = match self.repair(conn, now) {
            Ok(unrepaired) => reveal_due(conn, now, unrepaired, &mut self.holds, pushes),
            // nobody knows whose repair is still to do: no switch at all is revealed
            Err(error) => Err(error),
        };
        let handled = self.holds.part(Part::Switches, switches)?;
        let activity = crate::activity::deliver_due(conn, now, &mut self.holds, pushes);
        self.holds.part(Part::Activity, activity)?;
        // fronting status shared with spaces (D-133): its own reveals, no pings
        let spaces = crate::space_fronts::reveal_due(conn, now, &mut self.holds);
        self.holds.part(Part::Spaces, spaces)?;
        Ok(handled.unwrap_or_default())
    }

    /// At server start: rows an older build queued get the delay the rules ask for now. Never sooner than
    /// they were, and running it again changes nothing. Nothing of an account's switches is revealed or
    /// delivered before its own repair succeeded (D-531): these accounts, still to do, are the answer.
    fn repair(&mut self, conn: &Connection, now: i64) -> anyhow::Result<Vec<String>> {
        let unrepaired = match &mut self.unrepaired {
            Some(known) => known,
            none => none.insert(accounts_with_waiting(conn)?),
        };
        for account in unrepaired.clone() {
            let keys = [account];
            let [account] = &keys;
            if self.holds.holds(Part::Repair, &keys, now) {
                continue;
            }
            let unit = Unit { part: Part::Repair, account, keys: &keys };
            if self.holds.run(conn, now, &unit, || on_policy_change(conn, account, now))?.is_some() {
                unrepaired.remove(account);
            }
        }
        Ok(unrepaired.iter().cloned().collect())
    }
}

/// Whose switches wait. A row that can't be read names nobody; it is dropped when it is due.
fn accounts_with_waiting(conn: &Connection) -> anyhow::Result<BTreeSet<String>> {
    let accounts = conn
        .prepare(&format!(
            "SELECT DISTINCT CASE WHEN json_valid(payload) THEN CASE WHEN {PENDING_SQL}
                    THEN json_extract(payload, '$.target_account_id') END END AS target FROM notification
             WHERE kind = 'switch' AND delivered_at IS NULL AND cancelled_at IS NULL AND target IS NOT NULL"
        ))?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(accounts)
}
