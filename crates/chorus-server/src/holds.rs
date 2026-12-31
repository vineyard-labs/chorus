//! What the notifier's worker holds back after a failure, and until when.
//!
//! The worker's pass is made of **units**: the repair of one account, one source's releases, one waiting reveal, one summary,
//! one chat alert, one space's view. Each runs in its own savepoint ([`Holds::run`]) and is all there or
//! not at all, so what a pass did before a unit failed stays done, and its pushes are sent. A unit that
//! fails is held back with whatever may not overtake it, named by its `keys`; it is tried again after a
//! pause that doubles from a minute to a quarter of an hour. The queries leave out what is held back, so a row that
//! fails again and again takes no place in the next pass.
//!
//! A failure that says nothing about the unit (a full disk, a lock: `ingest::is_transient`) holds nothing
//! back. It ends the pass, and the next tick tries again.
//!
//! This is in memory only: a server that starts again repairs every account before it reveals anything
//! ([`crate::notifier::Worker`]), and tries everything once.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

use rusqlite::Connection;

const FIRST_PAUSE_MS: i64 = 60_000;
/// It is also how late a reveal can be once a fault that passed is gone. A try costs one row's work, so what never
/// heals is cheap to try four times an hour.
const LONGEST_PAUSE_MS: i64 = 15 * 60_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    /// The pass over an account's waiting switches at server start (D-531).
    Repair,
    /// What friends and spaces see of relations (identity_release.rs), by source.
    Releases,
    Switches,
    Activity,
    Spaces,
}

impl Part {
    fn name(self) -> &'static str {
        match self {
            Part::Repair => "repair",
            Part::Releases => "releases",
            Part::Switches => "switches",
            Part::Activity => "activity",
            Part::Spaces => "spaces",
        }
    }
}

/// One unit of work: `account` is whose data it is about (for the log, and see [`of_account`]).
pub struct Unit<'a> {
    pub part: Part,
    pub account: &'a str,
    pub keys: &'a [String],
}

struct Hold {
    /// how often it has failed in a row
    tries: u32,
    until: i64,
    /// Something under this key was done since it failed. The hold ends with the pass if nothing fails again in it:
    /// a line's first row, or a summary's reading, says nothing yet about what comes after.
    done: bool,
}

impl Hold {
    /// (A time further off than any pause means the clock was set back.)
    fn waits(&self, now: i64) -> bool {
        self.until > now && self.until - now <= LONGEST_PAUSE_MS
    }
}

/// The failures of one account in one part, for one line in the log.
struct Failed {
    units: usize,
    tries: u32,
    until: i64,
    kind: String,
}

#[derive(Default)]
pub struct Holds {
    held: BTreeMap<(Part, String), Hold>,
    failed: BTreeMap<(Part, String), Failed>,
    first: Option<anyhow::Error>,
}

/// Said of a failure in what all units of the account share: they are all held back.
#[derive(Debug, thiserror::Error)]
#[error("in what the whole account shares")]
struct OfAccount;

/// Mark a failure to load what every unit of the unit's account needs.
pub fn of_account(error: anyhow::Error) -> anyhow::Error {
    error.context(OfAccount)
}

impl Holds {
    /// Is any of `keys` held back at `now`?
    pub fn holds(&self, part: Part, keys: &[String], now: i64) -> bool {
        !self.held.is_empty()
            && keys.iter().any(|key| self.held.get(&(part, key.clone())).is_some_and(|h| h.waits(now)))
    }

    /// Everything held back at `now`.
    pub fn keys(&self, part: Part, now: i64) -> Vec<String> {
        let keys = self.held.keys().filter(|(p, _)| *p == part).map(|(_, key)| key.clone());
        keys.filter(|key| self.holds(part, std::slice::from_ref(key), now)).collect()
    }

    /// Do `work` whole or not at all. `None`: it failed, and is held back. An error is the database's own,
    /// and the pass is over.
    pub fn run<T>(
        &mut self,
        conn: &Connection,
        now: i64,
        unit: &Unit<'_>,
        work: impl FnOnce() -> anyhow::Result<T>,
    ) -> anyhow::Result<Option<T>> {
        // a panic is this unit's failure too: it must not leave the writer in an open transaction
        let caught = || catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|_| Err(anyhow::anyhow!("panicked")));
        match crate::db::savepoint(conn, "notifier_unit", caught) {
            Ok(done) => {
                if !self.held.is_empty() {
                    // (the account's own key too: what its units share could be loaded, see [`of_account`])
                    for key in unit.keys.iter().map(String::as_str).chain([unit.account]) {
                        if let Some(hold) = self.held.get_mut(&(unit.part, key.to_string())) {
                            // (one that waits failed in this same pass)
                            hold.done = !hold.waits(now);
                        }
                    }
                }
                Ok(Some(done))
            }
            Err(error) if crate::ingest::is_transient(&error) => Err(error),
            Err(error) => {
                self.hold(unit, error, now);
                Ok(None)
            }
        }
    }

    fn hold(&mut self, unit: &Unit<'_>, error: anyhow::Error, now: i64) {
        let whole = [unit.account.to_string()];
        let keys = if error.is::<OfAccount>() { &whole } else { unit.keys };
        let failed = self.failed.entry((unit.part, unit.account.to_string())).or_insert_with(|| Failed {
            units: 0,
            tries: 0,
            until: now,
            kind: kind(&error),
        });
        failed.units += 1;
        for key in keys {
            let hold = self.held.entry((unit.part, key.clone())).or_insert(Hold { tries: 0, until: now, done: false });
            hold.tries += 1;
            hold.done = false;
            let doubled = FIRST_PAUSE_MS << (hold.tries - 1).min(6);
            hold.until = now + doubled.min(LONGEST_PAUSE_MS);
            failed.tries = failed.tries.max(hold.tries);
            failed.until = failed.until.max(hold.until);
        }
        self.first.get_or_insert(error);
    }

    /// What a whole part came to. One that could not even begin (its query failed) is reported, and the others
    /// go on. An error is the database's own, and the pass is over.
    pub fn part<T>(&mut self, part: Part, done: anyhow::Result<T>) -> anyhow::Result<Option<T>> {
        match done {
            Ok(done) => Ok(Some(done)),
            Err(error) if crate::ingest::is_transient(&error) => Err(error),
            Err(error) => {
                tracing::error!(part = part.name(), kind = kind(&error), "notifier: a part of the pass failed");
                self.first.get_or_insert(error);
                Ok(None)
            }
        }
    }

    /// The end of a pass: one line in the log per account and part that failed in it, with no text of an
    /// error (it can quote what somebody wrote). What was done since, or never came up again, is forgotten.
    pub fn end_pass(&mut self, now: i64) -> Option<anyhow::Error> {
        for ((part, account), f) in std::mem::take(&mut self.failed) {
            tracing::error!(
                part = part.name(),
                account,
                units = f.units,
                tries = f.tries,
                next_try_s = (f.until - now) / 1000,
                kind = f.kind,
                "notifier: held back after a failure"
            );
        }
        self.held.retain(|_, h| !h.done && h.until + LONGEST_PAUSE_MS > now);
        self.first.take()
    }
}

/// What a pass read in one unit and uses again in the next ones. The server has one writer, which the pass holds, but
/// `chorus-server purge --online` commits over a connection of its own between two units: then it is read again.
#[derive(Default)]
pub struct Kept<T> {
    version: i64,
    read: T,
}

impl<T: Default> Kept<T> {
    /// Ask inside the unit: its transaction is what fixes what can be seen.
    pub fn get(&mut self, conn: &Connection) -> anyhow::Result<&mut T> {
        let version = conn.prepare_cached("PRAGMA data_version")?.query_row([], |r| r.get(0))?;
        if self.version != version {
            *self = Kept { version, read: T::default() };
        }
        Ok(&mut self.read)
    }
}

/// One part on its own, for a caller that keeps nothing between passes: any failure is its error.
pub fn alone<T>(now: i64, part: impl FnOnce(&mut Holds) -> anyhow::Result<T>) -> anyhow::Result<T> {
    let mut holds = Holds::default();
    let done = part(&mut holds)?;
    holds.end_pass(now).map_or(Ok(done), Err)
}

/// What sort of failure it was. Never its text.
fn kind(error: &anyhow::Error) -> String {
    for cause in error.chain() {
        match cause.downcast_ref::<rusqlite::Error>() {
            Some(rusqlite::Error::SqliteFailure(f, _)) => return format!("sqlite {}", f.extended_code),
            Some(rusqlite::Error::SqlInputError { error, .. }) => return format!("sqlite {}", error.extended_code),
            Some(_) => return "a value that can't be read".into(),
            None => {}
        }
        if cause.is::<serde_json::Error>() {
            return "json".into();
        }
    }
    "other".into()
}

#[cfg(test)]
mod tests;
