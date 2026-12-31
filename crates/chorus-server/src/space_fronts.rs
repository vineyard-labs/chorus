//! Fronting status shared with a space (D-133, NOTIFICATIONS §5 rule 11).
//!
//! An account that writes `space.set_sharing {fronts: true}` in a shared space lets everyone in
//! it see its current front, followers or not. It is a sharing path of its own, built like the
//! follower view and never from the live front:
//!
//! - **What:** the Body front as a follower with only the account's *default* ceiling would see
//!   it (no bucket, no per-follow override, no additional fronts): the ceiling's levels and
//!   layers, members' `announce` policies (a member announced to nobody or only to buckets never
//!   appears), `hidden_subjects`. Names, colours and glyphs are snapshotted when a change is
//!   queued; no avatars, no states, no times, no history, no stats, no pings.
//! - **When:** a change is queued as `pending` and becomes the shown `entries` only at `due_at`
//!   ([`reveal_due`]): settle (15 s) + the space's own delay (`fronts_delay_min`, default 15;
//!   drawn between it and 1.5 times it) + a member's extra delay, counted from when the server
//!   accepted the change, never from an earlier (offline) switch time. A newer change replaces
//!   what is pending and is due from its own acceptance, so nothing shows before its delay. As long as
//!   somebody who waits is still news, it is due no sooner than they were, unless it was sent with `now`
//!   (D-550): it drops an extra delay that waits, never the space's own. The extra delays that wait are kept
//!   in `waits`, so that undoing what took their place, or that `now`, brings them back.
//! - **Who:** `GET /spaces/{id}/fronts` shows a sharing account to present members of the space
//!   only, while the sharer is still in it and still sharing. Switching it off, leaving or being
//!   removed deletes the view at once; switching it on again starts from a fresh reveal.

use std::collections::{BTreeMap, BTreeSet};

use chorus_core::front::Notify;
use chorus_core::front_history::{Action, Change, Event};
use chorus_core::notify::{self, Audience, DelayRange, Draws, ScheduleIn, Seen};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::holds::{Holds, Kept, Part, Unit};
use crate::notifier::Shown;

/// Default delay of a space's fronting status, minutes (`space_sharing.fronts_delay_min` NULL).
pub const DEFAULT_DELAY_MIN: i64 = 15;

/// The shared spaces where `account` is present and shares its fronting status, with the delay.
fn sharing_spaces(conn: &Connection, account: &str) -> anyhow::Result<Vec<(String, i64)>> {
    let mut st = conn.prepare_cached(
        "SELECT ss.space_id, coalesce(ss.fronts_delay_min, ?2) FROM space_sharing ss
         JOIN space s ON s.id = ss.space_id AND s.kind = 'shared' AND s.deleted_at IS NULL
         JOIN space_member sm ON sm.space_id = ss.space_id AND sm.account_id = ss.account_id AND sm.is_present
         WHERE ss.account_id = ?1 AND ss.fronts = 1",
    )?;
    let rows = st.query_map(params![account, DEFAULT_DELAY_MIN], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Present readers of the very spaces used for the front strip, with each space's delay.
pub(crate) fn sharing_readers(
    conn: &Connection,
    owner: &str,
    reader: Option<&str>,
) -> anyhow::Result<Vec<(String, DelayRange)>> {
    let mut out = Vec::new();
    let mut st = conn.prepare_cached(
        "SELECT account_id FROM space_member WHERE space_id=?1 AND is_present
        AND (?2 IS NULL OR account_id=?2)",
    )?;
    for (space, minutes) in sharing_spaces(conn, owner)? {
        let delay = space_delay(minutes);
        for id in st.query_map(params![space, reader], |r| r.get(0))? {
            out.push((id?, delay));
        }
    }
    Ok(out)
}

/// The view a space may have of `account`'s Body front now (see the module docs).
fn view_now(conn: &Connection, account: &str) -> anyhow::Result<(Vec<Seen>, notify::Ceiling)> {
    let mut ceiling = notify::effective_ceiling(&crate::notifier::default_ceiling(conn, account)?, &[], &json!({}));
    ceiling.fronts.clear();
    let current = crate::fronts::current(conn, account)?;
    let presence = crate::notifier::front_presence(conn, account, current.as_ref(), "")?;
    let policies = crate::notifier::policies(conn, account)?;
    let none = BTreeSet::new();
    let view =
        notify::view_layers(&presence, &Audience { ceiling: &ceiling, follower_buckets: &none, policies: &policies });
    Ok((view, ceiling))
}

fn shown(conn: &Connection, account: &str, view: &[Seen]) -> anyhow::Result<Vec<Shown>> {
    let refs: Vec<&Seen> = view.iter().collect();
    let names = crate::notifier::names_for(conn, account, &refs)?;
    Ok(view
        .iter()
        .map(|s| {
            let (name, color, glyph) = match s {
                Seen::Subject { subject_id, .. } => {
                    names.get(subject_id).cloned().unwrap_or(("Someone".into(), None, None))
                }
                Seen::Someone { .. } => ("Someone".into(), None, None),
            };
            Shown { seen: s.clone(), name, color, glyph, avatar_blob: None, state: None }
        })
        .collect())
}

fn space_delay(delay_min: i64) -> DelayRange {
    DelayRange { min_s: delay_min * 60, max_s: delay_min * 90 }
}

/// When a change that the server took in at `now` may show: the space's whole delay later.
fn reveal_at(ceiling: &notify::Ceiling, delay_min: i64, how: Notify, member_extra: &[DelayRange], now: i64) -> i64 {
    let mut c = ceiling.clone();
    c.delay = space_delay(delay_min);
    c.allow_now = false;
    notify::due_at(
        &c,
        &ScheduleIn {
            occurred_at: now,
            accepted_at: now,
            notify: how,
            settle_ms: notify::DEFAULT_SETTLE_MS,
            member_extra,
            draws: Draws { delay: rand::random(), extra: rand::random(), late: rand::random(), jitter: rand::random() },
        },
    )
}

fn seen_in(entries: &[Shown]) -> Vec<Seen> {
    entries.iter().map(|s| s.seen.clone()).collect()
}

fn parse(s: Option<String>) -> Option<Vec<Shown>> {
    s.and_then(|s| serde_json::from_str(&s).ok())
}

/// What changed a front, as far as the extra delays go that a space is still to wait for (D-550). The default is
/// anything but an op on the front.
#[derive(Default)]
pub struct Cause {
    /// a switch, or its redo: the op, its `notify`, and when it happened
    switch: Option<(String, Notify, i64)>,
    /// the ops that no longer count
    undone: Vec<String>,
    /// of those, what a held switch was placed as, and what it is placed as now
    placed: BTreeMap<String, String>,
    /// a switch, not one sent with `now`, whose time or list is corrected
    corrected: Option<String>,
}

impl Cause {
    /// A front op. The redo of one sent with an extra delay asks for that again, as it does for friends; the redo of
    /// a `now` pulls nothing forward.
    pub fn of(conn: &Connection, account: &str, op: &chorus_core::op::Op) -> anyhow::Result<Cause> {
        let Some(event) = Event::from_op(account, op).ok().flatten() else { return Ok(Cause::default()) };
        let target = |id: &str| -> anyhow::Result<_> {
            let op = crate::oplog::by_id(conn, id)?;
            Ok(op.and_then(|op| Event::from_op(account, &op).ok().flatten()).as_ref().and_then(switched))
        };
        let switch = match &event.action {
            Action::Change(Change::Retract { target_op_id }) => return Ok(Cause::undone(vec![target_op_id.clone()])),
            Action::Change(Change::Unretract { target_op_id }) => {
                let asked = |(id, how, at)| (id, if how == Notify::ExtraDelay { how } else { Notify::Default }, at);
                target(target_op_id)?.map(asked)
            }
            Action::Change(Change::Amend { target_op_id, .. }) => {
                let corrected = target(target_op_id)?.filter(|(_, how, _)| *how != Notify::Now).map(|(id, ..)| id);
                return Ok(Cause { corrected, ..Cause::default() });
            }
            _ => switched(&event),
        };
        Ok(Cause { switch, ..Cause::default() })
    }

    /// Of held switches let in together: the extra delay of any, else the newest one's word.
    pub fn released(causes: &[crate::held::ReleasedCause]) -> Cause {
        let first = causes.iter().max_by_key(|c| (c.notify == Notify::ExtraDelay, c.occurred_at));
        let name = |c: &crate::held::ReleasedCause| c.folds.first().unwrap_or(&c.target_op_id).clone();
        // (what one was placed as before counts no more, D-554)
        let placed: BTreeMap<_, _> =
            causes.iter().flat_map(|c| c.instead.iter().map(|was| (was.clone(), name(c)))).collect();
        let undone = placed.keys().cloned().collect();
        Cause { switch: first.map(|c| (name(c), c.notify, c.occurred_at)), undone, placed, ..Cause::default() }
    }

    pub fn undone(ops: Vec<String>) -> Cause {
        Cause { undone: ops, ..Cause::default() }
    }
}

fn switched(event: &Event) -> Option<(String, Notify, i64)> {
    match event.action {
        Action::Change(Change::Switch { notify, .. } | Change::Add { notify, .. } | Change::Remove { notify, .. }) => {
            Some((event.id.clone(), notify, event.occurred_at))
        }
        _ => None,
    }
}

/// A switch sent with an extra delay that the space is still to be told of, in part at least
/// (`space_front_view.waits`). It stays until it is due, or told, even when nothing of it is news for now: an undo of
/// what took its place makes it news again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Wait {
    op: String,
    due: i64,
    /// who came and who went, by all that waited then
    came: Vec<Seen>,
    went: Vec<Seen>,
    /// for whom of them it is over, and by which switch: one sent with `now`, or one that turned them back. Who does the
    /// same again by a later switch has that one's own delay. It is on again for them once none of these counts, or
    /// turns them back any more.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ended: Vec<(String, Seen)>,
}

impl Wait {
    /// Is it news in `view`, to a space that is `shown` that?
    fn is_news(&self, view: &[Seen], shown: &[Seen]) -> bool {
        let on = |all: &[Seen]| -> Vec<Seen> {
            all.iter().filter(|e| !self.ended.iter().any(|(_, over)| over == *e)).cloned().collect()
        };
        crate::notifier::untold((&on(&self.came), &on(&self.went)), view, shown)
    }

    /// The switch `op` makes `view` of what was `planned`. With `now` it ends the wait, else for whom it turns back.
    fn end(&mut self, op: &str, now: bool, (planned, view): (&[Seen], &[Seen]), shown: &[Seen]) {
        use crate::notifier::untold;
        let again = |came: &[Seen], went: &[Seen]| {
            now || (untold((came, went), planned, shown) && !untold((came, went), view, shown))
        };
        let came = self.came.iter().filter(|e| again(std::slice::from_ref(e), &[]));
        let went = self.went.iter().filter(|e| again(&[], std::slice::from_ref(e)));
        let ended = came.chain(went).map(|e| (op.to_string(), e.clone())).filter(|e| !self.ended.contains(e));
        self.ended.extend(ended.collect::<Vec<_>>());
    }

    /// The switch `op` is corrected, and who is news again by that is so as before it.
    fn resume(&mut self, op: &str, (planned, view): (&[Seen], &[Seen]), shown: &[Seen]) {
        let turned = |e: &Seen| {
            let (came, went) = (self.came.contains(e), self.went.contains(e));
            let one = std::slice::from_ref(e);
            let news = |view| {
                crate::notifier::untold((if came { one } else { &[] }, if went { one } else { &[] }), view, shown)
            };
            news(view) && !news(planned)
        };
        self.ended.retain(|(by, e)| by != op || !turned(e));
    }

    /// Is there anything left that could be news to a space that is `shown` that?
    fn is_open(&self, shown: &[Seen]) -> bool {
        self.came.iter().any(|e| !shown.contains(e)) || self.went.iter().any(|e| shown.contains(e))
    }
}

fn waits_in(raw: Option<&str>) -> Vec<Wait> {
    raw.and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default()
}

fn waits_json(waits: &[Wait]) -> anyhow::Result<Option<String>> {
    Ok((!waits.is_empty()).then(|| serde_json::to_string(waits)).transpose()?)
}

/// Does this switch override what waits (D-550)? One sent with `now` does, unless something newer happened: an
/// older one that syncs late pulls nothing forward (D-549).
fn overrides(conn: &Connection, account: &str, cause: &Cause) -> anyhow::Result<bool> {
    let Some((_, Notify::Now, at)) = cause.switch else { return Ok(false) };
    Ok(!crate::notifier::newer_known(conn, account, at)?)
}

/// Something about `account`'s front, its sharing policy or its spaces changed (inside the ingest
/// transaction, live ingest only): views of spaces it no longer shares with are withdrawn at once,
/// and each space it shares with gets a pending reveal if what it may see changed.
pub fn on_change(conn: &Connection, account: &str, cause: &Cause, now: i64) -> anyhow::Result<()> {
    let spaces = sharing_spaces(conn, account)?;
    let keep = serde_json::to_string(&spaces.iter().map(|(s, _)| s).collect::<Vec<_>>())?;
    conn.execute(
        "DELETE FROM space_front_view WHERE account_id = ?1 AND space_id NOT IN (SELECT value FROM json_each(?2))",
        params![account, keep],
    )?;
    if spaces.is_empty() {
        return Ok(());
    }
    let (view, ceiling) = view_now(conn, account)?;
    let policies = crate::notifier::policies(conn, account)?;
    for (space, delay_min) in spaces {
        type Row = (Option<String>, Option<String>, Option<i64>, Option<String>);
        let row: Option<Row> = conn
            .prepare_cached(
                "SELECT entries, pending, due_at, waits FROM space_front_view WHERE space_id = ?1 AND account_id = ?2",
            )?
            .query_row(params![space, account], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .optional()?;
        let (entries, pending, was_due, stored) = row.unwrap_or_default();
        let (entries, pending) = (parse(entries), parse(pending));
        let (shown_seen, pending_seen) = (entries.as_deref().map(seen_in), pending.as_deref().map(seen_in));
        let known = shown_seen.as_deref().unwrap_or_default();
        let mut waits = waits_in(stored.as_deref());
        let planned = pending_seen.as_ref().or(shown_seen.as_ref());
        // a held switch placed again so that nothing changes: what it asked for waits on, by its new name
        for w in waits.iter_mut().filter(|_| planned == Some(&view)) {
            if let Some(now) = cause.placed.get(&w.op) {
                w.op.clone_from(now);
            }
        }
        waits.retain(|w| w.due > now && !cause.undone.contains(&w.op));
        for w in &mut waits {
            w.ended.retain(|(op, _)| !cause.undone.contains(op));
        }
        if let Some(op) = &cause.corrected {
            for w in &mut waits {
                w.resume(op, (planned.map(Vec::as_slice).unwrap_or_default(), &view), known);
            }
        }
        // the latest of the extra delays that still count
        let extra = |waits: &[Wait]| waits.iter().filter(|w| w.is_news(&view, known)).map(|w| w.due).max();
        if planned == Some(&view) {
            // nothing new to tell, though an undo can have brought an extra delay back
            let due = was_due.map(|was| extra(&waits).map_or(was, |due| due.max(was)));
            let waits = waits_json(&waits)?;
            if due != was_due || waits != stored {
                conn.execute(
                    "UPDATE space_front_view SET due_at = ?3, waits = ?4 WHERE space_id = ?1 AND account_id = ?2",
                    params![space, account, due, waits],
                )?;
            }
            continue;
        }
        let overrides = overrides(conn, account, cause)?;
        if let Some((op, ..)) = &cause.switch {
            let planned = planned.map(Vec::as_slice).unwrap_or_default();
            for w in &mut waits {
                w.end(op, overrides, (planned, &view), known);
            }
        }
        if pending.is_some() && shown_seen.as_ref() == Some(&view) {
            // back to what the space already knows: drop what was pending
            conn.execute(
                "UPDATE space_front_view SET pending = NULL, due_at = NULL, waits = ?3
                  WHERE space_id = ?1 AND account_id = ?2",
                params![space, account, waits_json(&waits)?],
            )?;
            continue;
        }
        let before: BTreeSet<&Seen> = shown_seen.iter().flatten().collect();
        let member_extra: Vec<DelayRange> = view
            .iter()
            .filter(|s| !before.contains(s))
            .filter_map(|s| match s {
                Seen::Subject { subject_type: chorus_core::front::SubjectType::Member, subject_id, .. } => {
                    policies.get(subject_id).and_then(|p| p.extra_delay_range)
                }
                _ => None,
            })
            .collect();
        let with_extra = cause.switch.as_ref().filter(|(_, how, _)| *how == Notify::ExtraDelay);
        let how = if with_extra.is_some() { Notify::ExtraDelay } else { Notify::Default };
        let mut due = reveal_at(&ceiling, delay_min, how, &member_extra, now);
        // D-550
        due = extra(&waits).map_or(due, |at| at.max(due));
        if let (Some(waiting), Some(was)) = (&pending_seen, was_due.filter(|was| *was > due))
            && crate::notifier::outlasts(waiting, &view, known)
            && !overrides
        {
            due = was;
        }
        if let Some((op, ..)) = with_extra {
            let (came, went) = crate::notifier::turns(known, &view);
            waits.push(Wait { op: op.clone(), due, came, went, ended: Vec::new() });
        }
        let pending = serde_json::to_string(&shown(conn, account, &view)?)?;
        conn.execute(
            "INSERT INTO space_front_view(space_id, account_id, pending, due_at, waits) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(space_id, account_id)
             DO UPDATE SET pending = excluded.pending, due_at = excluded.due_at, waits = excluded.waits",
            params![space, account, pending, due, waits_json(&waits)?],
        )?;
    }
    Ok(())
}

fn intersect_shown_with_safe(entries: &[Shown], safe: &[Seen]) -> Vec<Shown> {
    let mut someone_counts: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for e in safe {
        if let Seen::Someone { level } = e {
            *someone_counts.entry(level.as_str()).or_default() += 1;
        }
    }
    let mut out = Vec::with_capacity(entries.len());
    for item in entries {
        match &item.seen {
            Seen::Subject { .. } => {
                if safe.iter().any(|s| s.same_place(&item.seen)) {
                    out.push(item.clone());
                }
            }
            Seen::Someone { level } => {
                if let Some(c) = someone_counts.get_mut(level.as_str())
                    && *c > 0
                {
                    *c -= 1;
                    out.push(item.clone());
                }
            }
        }
    }
    out
}

/// Withdraw-only narrowing of pending and shown space views against the current safe publication
/// fold (Astra H1, Opus M1/M2): never adds new reveals and never advances existing deadlines. When
/// somebody the space already sees goes, that is news as any other: what waits is moved to a whole delay
/// from now, if it was due sooner. Whoever the space sees and may be shown after all goes on being
/// shown, whatever withdrew them from what waits.
pub fn narrow_pending_and_shown(conn: &Connection, account: &str, now: i64) -> anyhow::Result<()> {
    let spaces = sharing_spaces(conn, account)?;
    if spaces.is_empty() {
        return Ok(());
    }
    let (safe_view, ceiling) = view_now(conn, account)?;
    for (space, delay_min) in spaces {
        let row: Option<(Option<String>, Option<String>, Option<i64>)> = conn
            .prepare_cached(
                "SELECT entries, pending, due_at FROM space_front_view WHERE space_id = ?1 AND account_id = ?2",
            )?
            .query_row(params![space, account], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let Some((entries_raw, pending_raw, due_at)) = row else { continue };
        let entries = parse(entries_raw);
        let pending = parse(pending_raw);
        if let Some(pend) = pending {
            let planned = |e: &&Shown| pend.iter().any(|p| p.seen.same_place(&e.seen));
            let mut from: Vec<Shown> = entries.iter().flatten().filter(|e| !planned(e)).cloned().collect();
            from.extend(pend.iter().cloned());
            from.sort_by(|a, b| a.seen.cmp(&b.seen));
            let narrowed = intersect_shown_with_safe(&from, &safe_view);
            let narrowed_seen = seen_in(&narrowed);
            if entries.as_deref().map(seen_in).as_ref() == Some(&narrowed_seen) {
                conn.execute(
                    "UPDATE space_front_view SET pending = NULL, due_at = NULL WHERE space_id = ?1 AND account_id = ?2",
                    params![space, account],
                )?;
            } else {
                let shown = entries.unwrap_or_default();
                let there = |view: &[Shown], e: &Seen| view.iter().any(|s| s.seen.same_place(e));
                let mut due = due_at;
                if pend.iter().any(|p| there(&shown, &p.seen) && !there(&narrowed, &p.seen)) {
                    let whole = reveal_at(&ceiling, delay_min, Notify::Default, &[], now);
                    due = due.max(Some(whole));
                }
                conn.execute(
                    "UPDATE space_front_view SET pending = ?3, due_at = ?4 WHERE space_id = ?1 AND account_id = ?2",
                    params![space, account, serde_json::to_string(&narrowed)?, due],
                )?;
            }
        } else if let Some(ent) = entries {
            let narrowed = intersect_shown_with_safe(&ent, &safe_view);
            if narrowed.len() < ent.len() {
                let due = reveal_at(&ceiling, delay_min, Notify::Default, &[], now);
                conn.execute(
                    "UPDATE space_front_view SET pending = ?3, due_at = ?4 WHERE space_id = ?1 AND account_id = ?2",
                    params![space, account, serde_json::to_string(&narrowed)?, due],
                )?;
            }
        }
    }
    Ok(())
}

/// Does `o` change who or what a space may see of its author's front (besides front ops)?
/// The sharing setting itself, membership, and the follower policy the view is built from.
pub fn affected(o: &chorus_core::op::Op) -> Option<String> {
    match o.kind.as_str() {
        "space.set_sharing" => o.account_id.clone(),
        "space.join" | "space.leave" => o.payload.get("account_id").and_then(Value::as_str).map(str::to_string),
        _ if crate::notifier::changes_policy(o) => o.scope.strip_prefix("account:").map(str::to_string),
        _ => None,
    }
}

/// Reveal what is due: the shown entries change here and nowhere else. A failure is the error, after the
/// others were revealed; the worker's way is [`reveal_due`].
pub fn process_due(conn: &Connection, now: i64) -> anyhow::Result<usize> {
    crate::holds::alone(now, |holds| reveal_due(conn, now, holds))
}

/// Each account's current publication fold while held review is active (Astra H1), read once per pass.
type SafeViews = Kept<BTreeMap<String, Option<Vec<Seen>>>>;

/// What one row of the queue holds besides its space and account.
struct Due {
    entries: Option<String>,
    pending: Option<String>,
    due_at: i64,
    /// The extra delays that wait.
    waits: Option<String>,
}

/// Reveal what is due (from the notifier loop), each account's view in each space whole or not at all.
/// What `holds` holds back waits. The query has no limit, so it takes nobody's place.
pub(crate) fn reveal_due(conn: &Connection, now: i64, holds: &mut Holds) -> anyhow::Result<usize> {
    let mut st = conn.prepare_cached(
        "SELECT space_id, account_id FROM space_front_view WHERE due_at IS NOT NULL AND due_at <= ?1",
    )?;
    let whose = |r: &rusqlite::Row<'_>| Ok((r.get(0)?, r.get(1)?));
    let rows: Vec<rusqlite::Result<(String, String)>> =
        st.query_map([now], |r| Ok(whose(r)))?.collect::<Result<_, _>>()?;
    let mut safe_views = SafeViews::default();
    let mut revealed = 0usize;
    for row in rows {
        let Ok((space, account)) = row else { continue }; // it names no space or account, so nobody is shown it
        let key = [format!("{space}|{account}")];
        if holds.holds(Part::Spaces, &key, now) {
            continue;
        }
        let unit = Unit { part: Part::Spaces, account: &account, keys: &key };
        let shown = holds.run(conn, now, &unit, || reveal_row(conn, &space, &account, &mut safe_views, now))?;
        revealed += usize::from(shown == Some(true));
    }
    Ok(revealed)
}

/// Reveal one row, rechecked against the current held publication fold when that is active (Astra H1).
/// False: the space knows it already, or it isn't due any more. (It is read in the unit's own transaction: a purge
/// commits over a connection of its own.)
fn reveal_row(
    conn: &Connection,
    space_id: &str,
    account_id: &str,
    safe_views: &mut SafeViews,
    now: i64,
) -> anyhow::Result<bool> {
    let row = conn
        .prepare_cached(
            "SELECT entries, pending, due_at, waits FROM space_front_view
             WHERE space_id = ?1 AND account_id = ?2 AND due_at <= ?3",
        )?
        .query_row(params![space_id, account_id, now], |r| {
            Ok(Due { entries: r.get(0)?, pending: r.get(1)?, due_at: r.get(2)?, waits: r.get(3)? })
        })
        .optional()?;
    let Some(Due { entries: entries_raw, pending: pending_raw, due_at, waits }) = row else { return Ok(false) };
    // what the space is told now is news no more, even if an undo of a later leave brings it back
    let still = |shown: &[Seen]| {
        let waits = waits_in(waits.as_deref()).into_iter().filter(|w| w.due > now && w.is_open(shown));
        waits_json(&waits.collect::<Vec<_>>())
    };
    let safe_views = safe_views.get(conn)?;
    if !safe_views.contains_key(account_id) {
        let safe = if crate::held::load_ledger(conn, account_id)?.is_some() {
            Some(view_now(conn, account_id)?.0)
        } else {
            None
        };
        safe_views.insert(account_id.to_string(), safe);
    }
    if let Some(safe) = safe_views.get(account_id).and_then(Option::as_ref) {
        let pend = parse(pending_raw).unwrap_or_default();
        let narrowed = intersect_shown_with_safe(&pend, safe);
        let existing = parse(entries_raw);
        let narrowed_seen = seen_in(&narrowed);
        let existing_seen = existing.as_deref().map(seen_in);
        if existing_seen.as_ref() == Some(&narrowed_seen) || (existing.is_none() && narrowed.is_empty()) {
            conn.execute(
                "UPDATE space_front_view SET pending = NULL, due_at = NULL, waits = ?3
                  WHERE space_id = ?1 AND account_id = ?2",
                params![space_id, account_id, still(&narrowed_seen)?],
            )?;
            return Ok(false);
        }
        conn.execute(
            "UPDATE space_front_view SET entries = ?3, revealed_at = ?4, pending = NULL, due_at = NULL, waits = ?5
             WHERE space_id = ?1 AND account_id = ?2",
            params![space_id, account_id, serde_json::to_string(&narrowed)?, due_at, still(&narrowed_seen)?],
        )?;
    } else {
        conn.execute(
            "UPDATE space_front_view SET entries = pending, revealed_at = due_at, pending = NULL, due_at = NULL,
               waits = ?3
             WHERE space_id = ?1 AND account_id = ?2",
            params![space_id, account_id, still(&seen_in(&parse(pending_raw).unwrap_or_default()))?],
        )?;
    }
    Ok(true)
}

/// `GET /spaces/{id}/fronts`: for a present member of a shared space, each *other* account in it
/// that shares its fronting status there, as last revealed. Anyone else: not found.
pub fn list(conn: &Connection, viewer: &str, space: &str) -> Result<Value, crate::spaces::SpaceError> {
    let member: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM space s JOIN space_member sm ON sm.space_id = s.id
           WHERE s.id = ?1 AND s.kind = 'shared' AND s.deleted_at IS NULL AND sm.account_id = ?2 AND sm.is_present)",
        params![space, viewer],
        |r| r.get(0),
    )?;
    if !member {
        return Err(crate::spaces::SpaceError::NotFound);
    }
    let mut st = conn.prepare_cached(
        "SELECT v.account_id, v.entries FROM space_front_view v
         JOIN space_sharing ss ON ss.space_id = v.space_id AND ss.account_id = v.account_id AND ss.fronts = 1
         JOIN space_member sm ON sm.space_id = v.space_id AND sm.account_id = v.account_id AND sm.is_present
         WHERE v.space_id = ?1 AND v.account_id <> ?2 AND v.entries IS NOT NULL
         ORDER BY v.account_id",
    )?;
    let rows: Vec<(String, String)> =
        st.query_map(params![space, viewer], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(account, entries)| -> anyhow::Result<Value> {
            let mut shared = crate::remap::share::names(conn, viewer, &account)?;
            shared.retain(|_, label| label.strip);
            let entries: Vec<Value> = serde_json::from_str::<Vec<Shown>>(&entries)
                .unwrap_or_default()
                .into_iter()
                .map(|mut s| {
                    s.relabel(&shared);
                    let mut e = serde_json::to_value(&s.seen).unwrap_or(Value::Null);
                    e["name"] = json!(s.name);
                    e["color"] = json!(s.color);
                    e["glyph"] = json!(s.glyph);
                    e
                })
                .collect();
            Ok(json!({"account_id": account, "entries": entries}))
        })
        .collect::<anyhow::Result<_>>()?;
    Ok(json!({"items": items}))
}
