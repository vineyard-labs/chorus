//! Switch notifications and follower views on the server (NOTIFICATIONS.md §2, §5, §6).
//!
//! The rules are `chorus_core::notify`; this module feeds them from SQL and keeps the queue:
//!
//! - [`on_front_op`] runs inside the ingest transaction after any `front.*` op (never during a
//!   rebuild). For each active follower it computes the privacy-filtered view; if that differs
//!   from what is already revealed or queued, it queues one `notification` row with a randomized
//!   `due_at` (settle + delay; late arrivals spread over 2 min) and collapses older pending rows.
//!   An undo takes the rows of what it undoes out again (`undo`): a reveal they had replaced waits again.
//! - [`Worker::pass`] runs every few seconds ([`process_due`] is one such pass by itself). At `due_at` it
//!   **reveals** the view (the follower view changes only here, §5) and then delivers, holds (quiet hours),
//!   queues for a digest, or just reveals (silent/muted/filtered). What fails holds back only itself (holds.rs).
//!
//! Random draws come from the OS CSPRNG once and are stored in the row, so restarts don't redraw.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use chorus_core::front::{Notify, SubjectType};
use chorus_core::front_effective;
use chorus_core::front_history::{Interval, Mask};
use chorus_core::front_projection::Current;
use chorus_core::front_system::Presence;
use chorus_core::identity::held::{Ledger, Publication};
use chorus_core::member_state::{self, Shared};
use chorus_core::notify::{
    self, Audience, Ceiling, Draws, MemberPolicy, Pending, Precision, Prefs, Route, RouteIn, ScheduleIn, Seen,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::holds::{Holds, Kept, Part, Unit};

mod worker;
pub use worker::{Pass, Processed, Worker, process_due};

/// A subject as the follower sees it: names are snapshotted when the change is queued.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shown {
    #[serde(flatten)]
    pub seen: Seen,
    pub name: String,
    pub color: Option<String>,
    pub glyph: Option<String>,
    #[serde(default)]
    pub avatar_blob: Option<String>,
    /// The member's state (D-138): tags and note, only when this follower is in its audience.
    /// Never on a "Someone" entry, never in the history log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Shared>,
}

type SharedNames = BTreeMap<String, crate::remap::share::SharedName>;

impl Shown {
    fn member_id(&self) -> Option<&str> {
        match &self.seen {
            Seen::Subject { subject_type: SubjectType::Member, subject_id, .. } => Some(subject_id),
            _ => None,
        }
    }

    pub(crate) fn relabel(&mut self, shared: &SharedNames) {
        if let Some(label) = self.member_id().and_then(|id| shared.get(id)) {
            self.name.clone_from(&label.name);
            self.color = None;
            self.glyph = None;
            self.avatar_blob = None;
            self.state = None;
        }
    }
}

/// subject id → (name, colour, glyph), snapshotted when a change is queued.
pub(crate) type Names = BTreeMap<String, (String, Option<String>, Option<String>)>;

/// member id → what one follower may see of that member's state (D-138), snapshotted when a
/// change is queued, like the names.
type States = BTreeMap<String, Shared>;

/// Where a queued switch notification is (`Queued.state`, stored in the row's JSON payload under
/// these names, so rows written before this type existed read the same).
///
/// Transitions, all in [`reveal_due`]:
/// - `pending` → `held` (quiet hours: due again later), `digest` (waits for the day's summary),
///   `delivered` (pinged now) or `revealed` (the view changed, nobody pinged; the row is closed
///   with `cancelled_at`). Only a `pending` row reveals (NOTIFICATIONS §5): the follower view
///   changes there and nowhere else.
/// - `held` → `delivered`; `digest` → `delivered` (as the summary, or folded into it:
///   `cancelled_at` + `collapsed_into`).
///
/// A row can also be cancelled (`cancelled_at`) in any undelivered state: replaced by a
/// newer switch, undone, the follow ending or a grant being revoked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum QueueState {
    #[default]
    Pending,
    Held,
    Digest,
    Delivered,
    Revealed,
}

/// SQL for "this switch row is still pending" (`QueueState::Pending` in the payload). Only of a row whose payload is
/// known to be JSON ([`OF_FRONT_SQL`]).
const PENDING_SQL: &str = "json_extract(payload, '$.state') = 'pending'";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Queued {
    target_account_id: String,
    follow_id: String,
    /// Who this reveal was planned to show. What of it is shown is judged when it is due
    /// ([`Sharing::seen_now`]); from then on, who it did show.
    view: Vec<Seen>,
    names: Names,
    /// The alert, worked out when the row is revealed (as `diff_left`).
    diff_arrived: Vec<Seen>,
    diff_left: Vec<Seen>,
    occurred_at: i64,
    tz_offset_min: i32,
    notify: Notify,
    draws: Draws,
    /// see [`QueueState`] for the transitions
    state: QueueState,
    text: Option<String>,
    displayed: Option<notify::Displayed>,
    /// '' = Body; otherwise an additional front this follower was granted (D-084).
    #[serde(default)]
    front_id: String,
    /// The granted front's name and custom layer names, snapshotted when queued like `names`.
    #[serde(default)]
    front_name: Option<String>,
    #[serde(default)]
    layer_names: BTreeMap<String, String>,
    /// Members' states this follower may see (D-138), refreshed while the row is pending.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    states: States,
    /// Queued because only states changed: the reveal updates the shown entries and nothing else
    /// (no ping, no new history row, the same `since`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    state_only: bool,
    /// The earliest these states may show: settle + delay after the newest state difference was
    /// accepted (`states_at`). A later reveal that carries the same states keeps it.
    #[serde(default, skip_serializing_if = "is_zero")]
    states_due: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    states_at: Option<i64>,
    /// D-531: which op this reveal comes from, hashed ([`cause_of`]), so that undoing it finds
    /// it. Never the raw id: a cause may be on a front the follower can't see.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cause: Option<String>,
    /// The other ops it comes from: a held switch can be placed as several.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    also: Vec<String>,
    /// Of all these ops, those undone while another still stood, with the view as it was then: a redo tells them
    /// again ([`told`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    lost: BTreeMap<String, Vec<Seen>>,
    /// The decision that let a held switch in (IDENTITY §8.5), hashed: it is told once
    /// ([`release_told`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    released: Option<String>,
    /// When its change happened, if the reveal counts from later than that (`occurred_at`): sharing was edited
    /// in between, or it is a redo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    happened_at: Option<i64>,
    /// What this change replaced and carries in its view, though it may not cut it short ([`Queued::carry`]); and
    /// the correction that joined it last ([`Queued::corrected`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    carries: Vec<Carried>,
    /// What undos of earlier changes gave back. It is for this one if another undo makes it news again, and for those
    /// after this one if this one is undone ([`undo`]). As [`Queued::carries`], but nothing here counts before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    handed: Vec<Carried>,
    /// D-550, with an extra delay: who came by this change, and who went, as it was made; and by an earlier one
    /// undone since ([`undo`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    came: Vec<Seen>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    went: Vec<Seen>,
    /// D-531: what the follower knew, or was about to, when this was planned: what undoing it
    /// gives back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    before: Vec<Seen>,
    /// D-531: the event `before` comes from: the row it was queued behind (its id) or the reveal
    /// shown then (its `revealed_at`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revealed_at: Option<i64>,
    /// D-531: that op was undone, or the grant it was planned under ended.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    undone: bool,
}

/// A change that waited when another took its place and that the other may not cut short: a newer one (D-549),
/// one sent with an extra delay (D-550), or a correction that joined the reveal.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Carried {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cause: Option<String>,
    occurred_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    happened_at: Option<i64>,
    tz_offset_min: i32,
    notify: Notify,
    draws: Draws,
    /// When it is due.
    #[serde(default, skip_serializing_if = "is_zero")]
    due: i64,
    /// [`Queued::came`] and [`Queued::went`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    came: Vec<Seen>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    went: Vec<Seen>,
}

/// The same somebody, in whatever layer? (Nothing tells one "Someone" from another but their layer.)
fn same_one(a: &Seen, b: &Seen) -> bool {
    match (a, b) {
        (
            Seen::Subject { subject_type: at, subject_id: a, .. },
            Seen::Subject { subject_type: bt, subject_id: b, .. },
        ) => (at, a) == (bt, b),
        _ => a.same_place(b),
    }
}

/// Who comes and who goes from `before` to `after`.
pub(crate) fn turns(before: &[Seen], after: &[Seen]) -> (Vec<Seen>, Vec<Seen>) {
    let came = after.iter().filter(|e| !before.contains(e));
    let went = before.iter().filter(|e| !has(after, e));
    (came.cloned().collect(), went.cloned().collect())
}

/// **D-550, for friends and spaces alike:** is anything of what waited, `came` and `went`, still news in `view` to
/// somebody who is `shown` that? Somebody who came may be in another layer by now.
pub(crate) fn untold((came, went): (&[Seen], &[Seen]), view: &[Seen], shown: &[Seen]) -> bool {
    came.iter().any(|e| view.iter().any(|now| same_one(now, e) && !shown.contains(now)))
        || went.iter().any(|e| !has(view, e) && has(shown, e))
}

/// Is anything of a view that waits still to be told once `view` takes its place ([`untold`])?
pub(crate) fn outlasts(waiting: &[Seen], view: &[Seen], shown: &[Seen]) -> bool {
    let (came, went) = turns(shown, waiting);
    untold((&came, &went), view, shown)
}

impl Carried {
    fn happened(&self) -> i64 {
        self.happened_at.unwrap_or(self.occurred_at)
    }

    /// The very same change?
    fn same(&self, other: &Carried) -> bool {
        (&self.cause, self.notify, self.newest()) == (&other.cause, other.notify, other.newest())
    }

    /// The later of when it happened and what it counts from.
    fn newest(&self) -> i64 {
        self.happened().max(self.occurred_at)
    }

    /// Whether it has a time and an alert to give: a silent correction has neither.
    fn tells(&self) -> bool {
        self.cause.is_some() || self.notify != Notify::Silent
    }
}

impl Queued {
    fn happened(&self) -> i64 {
        self.happened_at.unwrap_or(self.occurred_at)
    }

    /// **D-549 and D-550, and their one place:** a reveal that takes the place of `waiting` keeps what of it
    /// - is newer than itself, or counts from later (a redo of an older change);
    /// - was sent with an extra delay and is still news, in part at least, to a follower who is `shown` that,
    ///   unless its own change was sent with `now`.
    ///
    /// It is due no sooner than any of these: the latest of their times.
    fn carry(&mut self, waiting: &Row, shown: &[Seen]) -> Option<i64> {
        self.keep(waiting.tells(), shown)
    }

    /// [`Queued::carry`], of changes that waited in whatever row.
    fn keep(&mut self, waited: Vec<Carried>, shown: &[Seen]) -> Option<i64> {
        let kept = |c: &Carried| {
            c.newest() > self.happened()
                || (self.notify != Notify::Now && untold((&c.came, &c.went), &self.view, shown))
        };
        let kept: Vec<Carried> = waited.into_iter().filter(kept).collect();
        let due = kept.iter().map(|c| c.due).max();
        merge(&mut self.carries, kept);
        due
    }

    /// A correction made at `now` joined this reveal and moved it to `due`. An older change that takes its place
    /// keeps that limit as any newer change's ([`Queued::carry`]). It has no time or alert to give, and the last
    /// one counts.
    fn corrected(&mut self, now: i64, due: i64) {
        self.carries.retain(Carried::tells);
        self.carries.push(Carried {
            cause: None,
            occurred_at: now,
            happened_at: None,
            tz_offset_min: 0,
            notify: Notify::Silent,
            draws: self.draws,
            due,
            came: Vec::new(),
            went: Vec::new(),
        });
    }

    /// The time this reveal says, where that was, and its alert: those of the newest change in it, whether its
    /// own or one it carries, but no time before the one its own counts from. A silent correction has neither to
    /// give.
    fn says(&self) -> (i64, i32, Notify) {
        let own = (self.occurred_at, self.tz_offset_min);
        let newer = self.carries.iter().filter(|c| c.tells() && c.happened() > self.happened());
        let Some(newest) = newer.max_by_key(|c| c.happened()) else {
            return (own.0, own.1, self.notify);
        };
        let (at, tz) = if newest.occurred_at < own.0 { own } else { (newest.occurred_at, newest.tz_offset_min) };
        (at, tz, newest.notify)
    }
}

/// Each change once, at the later time.
fn merge(all: &mut Vec<Carried>, more: impl IntoIterator<Item = Carried>) {
    for c in more {
        match all.iter_mut().find(|known| known.same(&c)) {
            Some(known) => known.due = known.due.max(c.due),
            None => all.push(c),
        }
    }
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

fn json_col<T: for<'de> Deserialize<'de> + Default>(s: Option<String>) -> T {
    s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn front_presence_from_current(
    conn: &Connection,
    account: &str,
    current: Option<&Current>,
    front: &str,
) -> anyhow::Result<Vec<Presence>> {
    if let Some(current) = current {
        let id = if front.is_empty() { account } else { front };
        let Some(f) = current.resolved.get(id).filter(|f| !f.deleted) else { return Ok(Vec::new()) };
        return crate::fronts::owned_presence(conn, account, &f.notifications);
    }
    if !front.is_empty() {
        return Ok(Vec::new());
    }
    let mut st = conn.prepare_cached(
        "SELECT subject_type, subject_id, level, is_primary FROM front_interval
         WHERE account_id = ?1 AND end_at IS NULL ORDER BY position",
    )?;
    let rows = st.query_map([account], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, bool>(3)?))
    })?;
    let mut out = Vec::new();
    for r in rows {
        let (t, id, level, primary) = r?;
        let subject_type = serde_json::from_value(json!(t))?;
        if crate::fronts::subject_is_owned(conn, account, subject_type, &id)? {
            out.push(Presence { subject_type, subject_id: id, layer_id: level, is_primary: primary });
        }
    }
    Ok(out)
}

/// What of `account`'s fronts may leave it while held review is on, and the ledger that says so.
struct Published {
    ledger: Ledger,
    view: Publication,
}

fn published_snapshot(conn: &Connection, account: &str) -> anyhow::Result<Option<Published>> {
    Ok(crate::held::publication::published(conn, account)?.map(|(ledger, view)| Published { ledger, view }))
}

/// [`published_snapshot`], for the test that compares it with the fold it may skip.
#[cfg(any(test, feature = "test-hooks"))]
pub fn published_for_test(conn: &Connection, account: &str) -> anyhow::Result<Option<Publication>> {
    Ok(published_snapshot(conn, account)?.map(|p| p.view))
}

/// The publication's readings of the past: two folds, or one while both leave out the same.
fn readings(l: &Ledger) -> Vec<&Mask> {
    let (without, with) = (&l.pub_without_unproven, &l.pub_with_unproven);
    if without == with { vec![with] } else { vec![without, with] }
}

/// An account's fronts over time as the publication has them, for the waiting reveals of one pass. Its
/// front ops are read once and each front is folded once, and only if a reveal asks ([`Sharing::seen_now`]).
#[derive(Default)]
struct PastFronts {
    ops: Option<Vec<chorus_core::op::Op>>,
    /// front → who was in it and when, in each reading
    fronts: BTreeMap<String, Vec<Vec<Interval>>>,
}

impl PastFronts {
    /// Who stood in the front of `q` at what `q` tells of, in each reading: at the op it names, whenever that
    /// was by now, or for a row that names none (a correction, an older build's) at its own time. Nobody at an op
    /// that the reading doesn't take.
    fn at_event(
        &mut self,
        conn: &Connection,
        account: &str,
        ledger: &Ledger,
        q: &Queued,
    ) -> anyhow::Result<Vec<Vec<Presence>>> {
        let ops: &[chorus_core::op::Op] = match &mut self.ops {
            Some(ops) => ops,
            none => none.insert(crate::fronts::account_ops(conn, account)?),
        };
        let front = if q.front_id.is_empty() { account } else { &q.front_id };
        let masks = readings(ledger);
        if !self.fronts.contains_key(front) {
            let read = |mask: &&Mask| front_effective::fold_masked(account, front, ops, mask).intervals;
            self.fronts.insert(front.to_string(), masks.iter().map(read).collect());
        }
        // the last ones first: what waits was told a short time ago
        let named = |cause: &String| ops.iter().rev().find(|o| cause_of(&o.id) == *cause).map(|o| o.id.as_str());
        let carried = q.carries.iter().filter_map(|c| c.cause.as_ref());
        let causes: Vec<&str> = q.cause.iter().chain(&q.also).chain(carried).filter_map(named).collect();
        let mut out = Vec::new();
        for (mask, stays) in masks.iter().zip(&self.fronts[front]) {
            let moments: Vec<i64> = if causes.is_empty() {
                vec![q.occurred_at]
            } else {
                causes.iter().flat_map(|id| front_effective::moments(account, ops, mask, id)).collect()
            };
            let then =
                |i: &&Interval| moments.iter().any(|at| i.start_at <= *at && i.end_at.is_none_or(|end| end > *at));
            let there: Vec<Presence> = stays.iter().filter(then).map(presence_of).collect();
            out.push(crate::fronts::owned_presence(conn, account, &there)?);
        }
        Ok(out)
    }
}

fn presence_of(i: &Interval) -> Presence {
    Presence {
        subject_type: i.subject_type,
        subject_id: i.subject_id.clone(),
        layer_id: i.layer_id.clone(),
        is_primary: i.is_primary,
    }
}

/// What one follower view starts from: the front's resolved notification pool (own subjects
/// only); `front` '' is Body. The ceiling then decides which original/custom layers pass
/// (`notify::view_layers`). Unconfigured accounts keep the legacy Body timeline and have no
/// additional fronts. A deleted or unknown front reveals nothing.
pub fn front_presence(
    conn: &Connection,
    account: &str,
    current: Option<&Current>,
    front: &str,
) -> anyhow::Result<Vec<Presence>> {
    // I2a2a (D-443, D-544): when held review is active for this account, route every follower and
    // space publication surface through the one dual publication-safe fold choke point.
    if let Some(published) = published_snapshot(conn, account)? {
        let id = if front.is_empty() { account } else { front };
        let Some(f) = published.view.fronts.get(id) else { return Ok(Vec::new()) };
        return crate::fronts::owned_presence(conn, account, &f.notifications);
    }
    front_presence_from_current(conn, account, current, front)
}

/// Fronts one follower may see: Body ('') and each granted additional front that still exists.
/// When held review is active (`published` is `Some`), both existence and front name come solely
/// from the dual publication-safe fold (Opus L1, Astra H2) so unconfirmed/disagreeing names never
/// leak from private `Current`.
fn granted_fronts(
    account: &str,
    current: Option<&Current>,
    published: Option<&Published>,
    ceiling: &Ceiling,
) -> Vec<(String, Option<String>)> {
    let mut out = vec![(String::new(), None)];
    if let Some(published) = published {
        for id in &ceiling.fronts {
            if id != account
                && let Some(f) = published.view.fronts.get(id)
                && !out.iter().any(|(x, _)| x == id)
            {
                out.push((id.clone(), f.name.clone()));
            }
        }
        return out;
    }
    let Some(current) = current else { return out };
    for id in &ceiling.fronts {
        if id != account
            && let Some(f) = current.resolved.get(id).filter(|f| !f.deleted)
            && !out.iter().any(|(x, _)| x == id)
        {
            out.push((id.clone(), Some(f.name.clone())));
        }
    }
    out
}

#[derive(Clone)]
struct Latest {
    /// the legacy switch row, when this is one
    id: Option<String>,
    occurred_at: i64,
    /// [`Queued::happened_at`]
    happened_at: Option<i64>,
    tz_offset_min: i32,
    notify: Notify,
}

pub(crate) struct Follow {
    id: String,
    pub(crate) follower: String,
    ceiling: Value,
    prefs: Prefs,
}

fn active_follows(conn: &Connection, account: &str) -> anyhow::Result<Vec<Follow>> {
    active_follows_for(conn, account, None)
}

pub(crate) fn active_follows_for(
    conn: &Connection,
    account: &str,
    reader: Option<&str>,
) -> anyhow::Result<Vec<Follow>> {
    let mut st = conn.prepare_cached(
        "SELECT id, follower_account_id, ceiling, prefs FROM follow WHERE target_account_id = ?1 AND status = 'active'
        AND (?2 IS NULL OR follower_account_id = ?2)",
    )?;
    let rows = st.query_map(params![account, reader], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))
    })?;
    let mut out = Vec::new();
    for r in rows {
        let (id, follower, ceiling, prefs) = r?;
        out.push(Follow {
            id,
            follower,
            ceiling: serde_json::from_str(&ceiling).unwrap_or(json!({})),
            prefs: serde_json::from_str(&prefs).unwrap_or_default(),
        });
    }
    Ok(out)
}

/// The account's default ceiling for followers (its `follow_ceiling` pref, or the legacy setting),
/// as stored: a partial ceiling, `{}` when none is set.
pub(crate) fn default_ceiling(conn: &Connection, account: &str) -> anyhow::Result<Value> {
    let saved_pref: Option<String> = conn
        .query_row(
            "SELECT value FROM pref WHERE account_id = ?1 AND device_id = '' AND key = 'follow_ceiling'",
            [account],
            |r| r.get(0),
        )
        .optional()?;
    let legacy_setting: Option<String> = conn
        .query_row("SELECT json_extract(settings, '$.follow_ceiling') FROM account WHERE id = ?1", [account], |r| {
            r.get::<_, Option<String>>(0)
        })
        .optional()?
        .flatten();
    Ok(saved_pref.or(legacy_setting).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!({})))
}

/// The follower's effective ceiling and the buckets they're in.
pub(crate) fn ceiling_for(
    conn: &Connection,
    account: &str,
    follow: &Follow,
) -> anyhow::Result<(Ceiling, BTreeSet<String>)> {
    ceiling_with_default(conn, account, follow, &default_ceiling(conn, account)?)
}

pub(crate) fn ceiling_with_default(
    conn: &Connection,
    account: &str,
    follow: &Follow,
    default: &Value,
) -> anyhow::Result<(Ceiling, BTreeSet<String>)> {
    let mut st = conn.prepare_cached(
        "SELECT b.id, b.ceiling FROM bucket b JOIN bucket_assignment a ON a.bucket_id = b.id
         WHERE b.account_id = ?1 AND a.follower_account_id = ?2 AND a.is_present = 1 AND b.deleted_at IS NULL",
    )?;
    let rows: Vec<(String, String)> =
        st.query_map(params![account, follow.follower], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    let ceilings: Vec<Value> = rows.iter().map(|(_, c)| serde_json::from_str(c).unwrap_or(json!({}))).collect();
    let refs: Vec<&Value> = ceilings.iter().collect();
    let buckets = rows.into_iter().map(|(id, _)| id).collect();
    Ok((notify::effective_ceiling(default, &refs, &follow.ceiling), buckets))
}

pub(crate) fn policies(conn: &Connection, account: &str) -> anyhow::Result<BTreeMap<String, MemberPolicy>> {
    let mut st = conn.prepare_cached("SELECT id, notify_policy FROM member WHERE account_id = ?1")?;
    let rows = st.query_map([account], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?;
    let mut out = BTreeMap::new();
    for r in rows {
        let (id, p) = r?;
        out.insert(id, json_col::<MemberPolicy>(p));
    }
    Ok(out)
}

fn groups(conn: &Connection, account: &str) -> anyhow::Result<BTreeMap<String, BTreeSet<String>>> {
    let mut st = conn.prepare_cached(
        "SELECT gm.group_id, gm.member_id FROM group_membership gm JOIN member_group g ON g.id = gm.group_id
         WHERE g.account_id = ?1 AND gm.is_present = 1",
    )?;
    let rows = st.query_map([account], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for r in rows {
        let (g, m) = r?;
        out.entry(g).or_default().insert(m);
    }
    Ok(out)
}

pub(crate) fn names_for(conn: &Connection, account: &str, seen: &[&Seen]) -> anyhow::Result<Names> {
    let mut out = BTreeMap::new();
    for s in seen {
        let Seen::Subject { subject_type, subject_id, .. } = s else { continue };
        type NameRow = (Option<String>, Option<String>, Option<String>, Option<String>);
        let row: Option<NameRow> = match subject_type {
            SubjectType::Member => conn
                .query_row(
                    "SELECT name, display_name, color, json_extract(sigils, '$[0]') FROM member WHERE id = ?1 AND account_id=?2",
                    params![subject_id,account],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?,
            SubjectType::Group => conn
                .query_row("SELECT name, NULL, color, NULL FROM member_group WHERE id = ?1 AND account_id=?2", params![subject_id,account], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()?,
            SubjectType::State => conn
                .query_row("SELECT name, NULL, color, NULL FROM custom_state WHERE id = ?1 AND account_id=?2", params![subject_id,account], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()?,
        };
        let (name, display, color, glyph) = row.unwrap_or((None, None, None, None));
        out.insert(
            subject_id.clone(),
            (crate::profiles::shown_name(display, name).unwrap_or_else(|| "Someone".into()), color, glyph),
        );
    }
    Ok(out)
}

/// What a follower sees of one front.
#[derive(Default)]
struct Revealed {
    view: Vec<Seen>,
    states: States,
    /// as they were shown
    names: Names,
    since: Option<i64>,
    revealed_at: Option<i64>,
}

fn revealed(conn: &Connection, follower: &str, target: &str, front: &str) -> anyhow::Result<Revealed> {
    let row: Option<(String, Option<i64>, i64)> = conn
        .query_row(
            "SELECT entries, displayed_since, revealed_at FROM follower_front_view
             WHERE follower_account_id = ?1 AND target_account_id = ?2 AND front_id = ?3",
            params![follower, target, front],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((entries, since, revealed_at)) = row else { return Ok(Revealed::default()) };
    let mut out = Revealed { since, revealed_at: Some(revealed_at), ..Revealed::default() };
    for s in serde_json::from_str::<Vec<Shown>>(&entries).unwrap_or_default() {
        if let Seen::Subject { subject_id, .. } = &s.seen {
            out.names.insert(subject_id.clone(), (s.name, s.color, s.glyph));
            out.states.extend(s.state.map(|st| (subject_id.clone(), st)));
        }
        out.view.push(s.seen);
    }
    Ok(out)
}

/// The account's member states that may reach someone (D-138): parsed, with a non-private
/// audience. Read once per front change.
fn member_states(conn: &Connection, account: &str) -> anyhow::Result<BTreeMap<String, member_state::State>> {
    let mut st = conn.prepare_cached(
        "SELECT key, value FROM pref WHERE account_id = ?1 AND device_id = ''
         AND key >= 'member_status:' AND key < 'member_status;'",
    )?;
    let rows = st.query_map([account], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let mut out = BTreeMap::new();
    for r in rows {
        let (key, value) = r?;
        let (Some(member), Ok(value)) = (member_state::member_of(&key), serde_json::from_str::<Value>(&value)) else {
            continue;
        };
        if let Some(s) = member_state::parse(&value).filter(|s| s.audience["mode"] != "private") {
            out.insert(member.to_string(), s);
        }
    }
    Ok(out)
}

/// One member's time in a front: `(layer, start_at, end_at)`.
type Stay = (String, i64, Option<i64>);
type Stays = BTreeMap<String, Vec<Stay>>;

/// Where each member of `wanted` (member → when their state was set) has been in `front` alone
/// (the account's own id = Body): its effective history, or the legacy table. Never another
/// front's: a state disappearing must not tell a follower about a front they aren't shown
/// (D-527). Only stays that could hold a leave after the state was set, or that are still open.
///
/// With held review on there are two readings of the past, the two publication folds: a state shows
/// only if it does in both. Quarantined: one reading with nobody in it.
fn front_stays(
    conn: &Connection,
    s: &Sharing,
    front: &str,
    wanted: &BTreeMap<&str, i64>,
) -> anyhow::Result<Vec<Stays>> {
    let account = &s.account;
    let add = |out: &mut Stays, member: String, stay: Stay| {
        if wanted.get(member.as_str()).is_some_and(|at| stay.2.is_none_or(|end| end > *at)) {
            out.entry(member).or_default().push(stay);
        }
    };
    let ledger = s.published.as_ref().map(|p| &p.ledger);
    if ledger.is_some_and(|l| l.quarantined) {
        return Ok(vec![Stays::new()]);
    }
    let own = Mask::default();
    let masks = ledger.map_or_else(|| vec![&own], readings);
    // the legacy table is the own fold of the account's switches
    let from_table = s.current.is_none() && ledger.is_none_or(|l| masks == [&l.mask]);
    if !from_table {
        let ops = crate::fronts::account_ops(conn, account)?;
        let read = |mask: &&Mask| {
            let mut out = Stays::new();
            for i in front_effective::fold_masked(account, front, &ops, mask).intervals {
                if i.subject_type == SubjectType::Member {
                    add(&mut out, i.subject_id, (i.layer_id, i.start_at, i.end_at));
                }
            }
            out
        };
        return Ok(masks.iter().map(read).collect());
    }
    let mut out = Stays::new();
    if let Some(earliest) = wanted.values().min() {
        let mut st = conn.prepare_cached(
            "SELECT subject_id, level, start_at, end_at FROM front_interval
             WHERE account_id = ?1 AND subject_type = 'member' AND (end_at IS NULL OR end_at > ?2)",
        )?;
        for r in st.query_map(params![account, earliest], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?))))? {
            let (member, stay) = r?;
            add(&mut out, member, stay);
        }
    }
    Ok(vec![out])
}

/// What the account's member states show, for the follower front views of one change.
struct StateCtx {
    states: BTreeMap<String, member_state::State>,
    /// front id → each reading of its past ([`front_stays`]); filled per front only when a state
    /// clears on leave
    stays: BTreeMap<String, Vec<Stays>>,
}

impl StateCtx {
    fn load(conn: &Connection, account: &str) -> anyhow::Result<Self> {
        Ok(StateCtx { states: member_states(conn, account)?, stays: BTreeMap::new() })
    }

    /// Every member state `viewer` may see on `front`: in its audience, and still showing. One
    /// that clears on leave is gone once the member left the front after it was set (the own
    /// view's rule, `member_state::shown_own`), where the front is what this follower is shown of
    /// it: this front only, and only the layers it shares that `ceiling` lets through, so neither
    /// a state that goes nor one that stays says where else the member was (D-527). With no
    /// stretch to go by it is hidden, failing closed. `state:<id>` tags become the custom state's
    /// name.
    fn visible(
        &mut self,
        conn: &Connection,
        s: &Sharing,
        front: &str,
        viewer: &crate::profiles::Viewer,
        ceiling: &Ceiling,
    ) -> anyhow::Result<States> {
        let id = if front.is_empty() { &s.account } else { front };
        let (account, layers) = (&s.account, s.layers(front));
        let shares = |layer: &String| layers.is_none_or(|l| l.contains(layer)) && ceiling.allows_layer(layer);
        let mut out = States::new();
        for (member, state) in &self.states {
            if !viewer.allows(&state.audience) {
                continue;
            }
            if state.clear_on_leave {
                if !self.stays.contains_key(front) {
                    let clears = self.states.iter().filter(|(_, s)| s.clear_on_leave);
                    let wanted = clears.map(|(m, s)| (m.as_str(), s.at)).collect();
                    let stays = front_stays(conn, s, id, &wanted)?;
                    self.stays.insert(front.to_string(), stays);
                }
                let shows = |reading: &Stays| {
                    let shown: Vec<(i64, Option<i64>)> = reading
                        .get(member)
                        .into_iter()
                        .flatten()
                        .filter(|(layer, ..)| shares(layer))
                        .map(|(_, start, end)| (*start, *end))
                        .collect();
                    let here = shown.iter().any(|(_, end)| end.is_none());
                    here && member_state::shown_own(state, member_state::last_leave(shown))
                };
                if !self.stays[front].iter().all(shows) {
                    continue;
                }
            }
            let mut shared = member_state::shared_part(state);
            let mut tags = Vec::new();
            for t in shared.tags {
                match t.strip_prefix("state:") {
                    Some(id) => tags.extend(custom_state_name(conn, account, id)?),
                    None => tags.push(t),
                }
            }
            shared.tags = tags;
            if !shared.tags.is_empty() || shared.note.is_some() {
                out.insert(member.clone(), shared);
            }
        }
        Ok(out)
    }
}

fn custom_state_name(conn: &Connection, account: &str, id: &str) -> anyhow::Result<Option<String>> {
    Ok(conn
        .prepare_cached("SELECT name FROM custom_state WHERE id = ?1 AND account_id = ?2 AND deleted_at IS NULL")?
        .query_row(params![id, account], |r| r.get::<_, Option<String>>(0))
        .optional()?
        .flatten()
        .filter(|n| !n.trim().is_empty()))
}

fn draws() -> Draws {
    Draws { delay: rand::random(), extra: rand::random(), late: rand::random(), jitter: rand::random() }
}

/// Fresh server draws for an identity release (the journal persists them, §10.2).
pub(crate) fn fresh_draws() -> Draws {
    draws()
}

pub(crate) fn permits_reveal(c: &Ceiling) -> bool {
    c.share_current_front || c.switch_notifications
}

/// Each active follower's reveal path to `account`'s Body for identity releases (§10.2): the
/// follow's effective ceiling decides whether it permits a reveal at all (it shares the current
/// front or sends switch notifications) and with which delays. Identity facts never use `now`.
pub(crate) fn reveal_paths(
    conn: &Connection,
    account: &str,
) -> anyhow::Result<Vec<(String, chorus_core::identity::release::PathInput)>> {
    let mut out = Vec::new();
    for f in active_follows(conn, account)? {
        let (ceiling, _) = ceiling_for(conn, account, &f)?;
        let path = chorus_core::identity::release::PathInput {
            id: f.id.clone(),
            front: String::new(),
            permitted: permits_reveal(&ceiling),
            delay: ceiling.delay,
            extra_delay: ceiling.extra_delay,
            allow_now: false,
        };
        out.push((f.follower, path));
    }
    Ok(out)
}

fn cause_of(op_id: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(op_id))
}

/// What a reveal comes from, as its row names it: the ops that fold for it, so that undoing one finds
/// it, and for a held switch the decision that let it in.
#[derive(Clone, Default)]
struct Origin {
    cause: Option<String>,
    also: Vec<String>,
    released: Option<String>,
    /// every form the held switch had before, if it was let in until now and is placed as something else
    instead: Vec<String>,
}

impl Origin {
    fn of(trigger: &Trigger) -> Origin {
        match trigger {
            Trigger::Front(op, _) => Origin { cause: Some(cause_of(&op.id)), ..Origin::default() },
            Trigger::Released(c, _) => {
                let mut ops = c.folds.iter().map(|id| cause_of(id));
                let released = Some(cause_of(&format!("released:{}:{}", c.item_id, c.resolution_op_id)));
                let instead = c.instead.iter().map(|id| cause_of(id)).collect();
                Origin { cause: ops.next(), also: ops.collect(), released, instead }
            }
            _ => Origin::default(),
        }
    }
}

/// Who was in each front before an op, on either kind of account (D-531).
pub struct Before {
    current: Option<Current>,
    /// Pre-insert published presence per front (`""` for Body, front_id for named fronts) when
    /// held review is active (Opus H3, Astra H3): captured BEFORE insert so `Before::pool` never
    /// reads post-insert DB state.
    published: Option<BTreeMap<String, Vec<Presence>>>,
    body: Vec<Presence>,
}

impl Before {
    pub fn load(conn: &Connection, account: &str) -> anyhow::Result<Before> {
        let current = crate::fronts::current(conn, account)?;
        if let Some(pub_map) = published_snapshot(conn, account)? {
            let mut published = BTreeMap::new();
            for (id, f) in pub_map.view.fronts {
                let key = if id == account { String::new() } else { id };
                let owned = crate::fronts::owned_presence(conn, account, &f.notifications)?;
                published.insert(key, owned);
            }
            return Ok(Before { current, published: Some(published), body: Vec::new() });
        }
        let body = if current.is_none() { front_presence_from_current(conn, account, None, "")? } else { Vec::new() };
        Ok(Before { current, published: None, body })
    }

    fn pool(&self, conn: &Connection, account: &str, front: &str) -> anyhow::Result<Vec<Presence>> {
        if let Some(published) = &self.published {
            return Ok(published.get(front).cloned().unwrap_or_default());
        }
        match &self.current {
            Some(_) => front_presence_from_current(conn, account, self.current.as_ref(), front),
            None if front.is_empty() => Ok(self.body.clone()),
            None => Ok(Vec::new()),
        }
    }
}

/// What an account shares with its followers, whoever they are.
struct Sharing {
    account: String,
    current: Option<Current>,
    /// Dual publication-safe snapshot when held review is active (D-443, D-544, Astra H1/H2).
    published: Option<Published>,
    /// Who is in each front (`""` for Body) in the publication now: own subjects, not deleted or archived.
    pub_presence: BTreeMap<String, Vec<Presence>>,
    policies: BTreeMap<String, MemberPolicy>,
    /// deleted or archived subjects: in no reveal, whatever else allows them
    absent: BTreeSet<String>,
}

impl Sharing {
    fn load(conn: &Connection, account: &str) -> anyhow::Result<Self> {
        let mut st = conn.prepare_cached(
            "SELECT id FROM member WHERE account_id = ?1 AND (deleted_at IS NOT NULL OR archived_at IS NOT NULL)
             UNION ALL SELECT id FROM member_group WHERE account_id = ?1 AND deleted_at IS NOT NULL
             UNION ALL SELECT id FROM custom_state WHERE account_id = ?1 AND deleted_at IS NOT NULL",
        )?;
        let absent: BTreeSet<String> = st.query_map([account], |r| r.get(0))?.collect::<Result<_, _>>()?;
        let current = crate::fronts::current(conn, account)?;
        let published = published_snapshot(conn, account)?;
        let mut pub_presence = BTreeMap::new();
        if let Some(p) = &published {
            for (id, f) in &p.view.fronts {
                let key = if id == account { String::new() } else { id.clone() };
                let mut owned = crate::fronts::owned_presence(conn, account, &f.notifications)?;
                owned.retain(|e| !absent.contains(&e.subject_id));
                pub_presence.insert(key, owned);
            }
        }
        Ok(Sharing {
            account: account.into(),
            current,
            published,
            pub_presence,
            policies: policies(conn, account)?,
            absent,
        })
    }

    fn presence(&self, conn: &Connection, front: &str) -> anyhow::Result<Vec<Presence>> {
        if self.published.is_some() {
            return Ok(self.pub_presence.get(front).cloned().unwrap_or_default());
        }
        let mut p = front_presence_from_current(conn, &self.account, self.current.as_ref(), front)?;
        p.retain(|e| !self.absent.contains(&e.subject_id));
        Ok(p)
    }

    /// Is `e` in `front`, in the layer they were shown in, deleted or archived as they may be?
    fn still_in(&self, conn: &Connection, front: &str, e: &Seen) -> anyhow::Result<bool> {
        let id = if front.is_empty() { &self.account } else { front };
        let here = match &self.published {
            Some(p) => p.view.fronts.get(id).map(|f| f.notifications.clone()).unwrap_or_default(),
            None => front_presence_from_current(conn, &self.account, self.current.as_ref(), front)?,
        };
        Ok(here.iter().any(|there| e.is_at(there)))
    }

    fn safe_front_name(&self, front_id: &str) -> Option<String> {
        if front_id.is_empty() {
            return None;
        }
        if let Some(p) = &self.published {
            return p.view.fronts.get(front_id).and_then(|f| f.name.clone());
        }
        self.current.as_ref().and_then(|c| c.resolved.get(front_id)).filter(|f| !f.deleted).map(|f| f.name.clone())
    }

    fn audience<'b>(&'b self, ceiling: &'b Ceiling, buckets: &'b BTreeSet<String>) -> Audience<'b> {
        Audience { ceiling, follower_buckets: buckets, policies: &self.policies }
    }

    /// The layers `front` notifies about; `None`: all of them.
    fn layers(&self, front: &str) -> Option<&BTreeSet<String>> {
        let id = if front.is_empty() { &self.account } else { front };
        if let Some(p) = &self.published {
            return p.view.fronts.get(id)?.notification_layers.as_ref();
        }
        self.current.as_ref()?.system.fronts.get(id)?.notification_layers.as_ref()
    }

    /// The name of a custom layer as followers may read it: like a front's, only one that no
    /// unconfirmed op gave.
    fn layer_name(&self, layer: &str) -> Option<&String> {
        match &self.published {
            Some(p) => p.view.layers.get(layer),
            None => self.current.as_ref()?.system.layers.get(layer).map(|l| &l.name),
        }
    }

    /// What the sharing rules allow of `view`, on a front that notifies about all its layers.
    fn allowed(&self, view: &[Seen], a: &Audience) -> Vec<Seen> {
        let here = |s: &&Seen| !matches!(s, Seen::Subject { subject_id, .. } if self.absent.contains(subject_id));
        notify::narrow(view.iter().filter(here), a)
    }

    /// What of the shown `view` a correction starts from: what differs from it is news. [`Sharing::allowed`],
    /// and also whoever was deleted or archived and is no more where `view` has them, out of `front` or in
    /// another layer: they are what it takes away, in whichever order they went. Whoever is gone but still
    /// there is left out by who they are, before the rules can make them "someone".
    fn standing(&self, conn: &Connection, front: &str, view: &[Seen], a: &Audience) -> anyhow::Result<Vec<Seen>> {
        let mut here = Vec::new();
        for e in view {
            let gone = matches!(e, Seen::Subject { subject_id, .. }
                if self.absent.contains(subject_id) && self.still_in(conn, front, e)?);
            if !gone {
                here.push(e);
            }
        }
        Ok(notify::narrow(here, a))
    }

    /// [`Sharing::allowed`], less the layers `front` doesn't notify about, named or "someone".
    fn narrow(&self, front: &str, view: &[Seen], a: &Audience) -> Vec<Seen> {
        let layers = self.layers(front);
        let mut out = self.allowed(view, a);
        out.retain(|e| layers.is_none_or(|l| l.contains(e.level())));
        out
    }

    /// What the rules leave this follower of a waiting row now: the sharing rules, the front's own layer
    /// selection, deleted and archived members, and each state's audience (`live`, see
    /// [`StateCtx::visible`]). A state the follower already sees (`shown`) says nothing new: it goes when its
    /// own change is due, not sooner.
    ///
    /// What a change is planned against. It doesn't ask who is in front: whoever has left since goes with the
    /// change that took them out, at that one's time.
    fn by_rules(&self, q: &Queued, a: &Audience, live: &States, shown: &States) -> (Vec<Seen>, States) {
        let view = self.narrow(&q.front_id, &q.view, a);
        let states = notify::narrow_states(&q.states, live, shown, &view);
        (view, states)
    }

    /// **What of a waiting row this follower may see now that it is due** (D-531), the one answer:
    /// [`Sharing::by_rules`], and with held review on nobody whom the row has only from a change that was held
    /// or taken out since. It only takes away from what was planned.
    ///
    /// Somebody in front now stays, and so does whoever the follower is `shown` there already: they are no news,
    /// and the change that takes them away has its own time. Anybody else has left again; they were there, and
    /// their leaving is told later, if the publication has them there at what the row tells of
    /// ([`PastFronts::at_event`]).
    fn seen_now(
        &self,
        conn: &Connection,
        q: &Queued,
        a: &Audience,
        live: &States,
        shown: &Revealed,
        past: &mut PastFronts,
    ) -> anyhow::Result<(Vec<Seen>, States)> {
        let (mut view, _) = self.by_rules(q, a, live, &shown.states);
        // (with nothing left out and nothing placed there is nobody whom only a held change put there; but for a
        // held change that was let in, and then counts in another form)
        if let Some(Published { ledger, .. }) = &self.published
            && (ledger.quarantined
                || q.released.is_some()
                || readings(ledger).iter().any(|mask| **mask != Mask::default()))
        {
            let now = self.pub_presence.get(&q.front_id).map(Vec::as_slice).unwrap_or_default();
            let now = notify::view_layers(now, a);
            let stays = |e: &Seen| has(&now, e) || has(&shown.view, e);
            if ledger.quarantined {
                view.retain(stays);
            } else if !view.iter().all(stays) {
                let then = past.at_event(conn, &self.account, ledger, q)?;
                let then: Vec<Vec<Seen>> = then.iter().map(|there| notify::view_layers(there, a)).collect();
                view.retain(|e| stays(e) || then.iter().all(|there| has(there, e)));
            }
        }
        let states = notify::narrow_states(&q.states, live, &shown.states, &view);
        Ok((view, states))
    }
}

enum Trigger<'a> {
    Front(&'a chorus_core::op::Op, &'a Before),
    Released(&'a crate::held::ReleasedCause, &'a Before),
    /// These ops were taken back together.
    Undone(&'a Rc<TakenBack>),
    /// Withdraw-only narrowing when a resolution, unproven restriction, or quarantine narrows or
    /// removes published presence (`Some(before)` stays silent on true no-ops; `None` always
    /// narrows pending/shown against current safe publication).
    Narrowed(Option<&'a Before>),
    LateParent(&'a str),
    Policy,
    /// `set`: a state was written; otherwise only who may see one changed.
    States {
        set: bool,
    },
}

/// What a trigger may do to one front as one follower sees it. **The rule of D-531, and its one
/// place:** someone the follower has not been shown, and who was not planned for the reveal that
/// waits, appears only through a real switch on that front and from that switch's time, or when
/// the op itself puts them there (then they alone). Everything else only narrows.
enum How {
    /// A switch, add or remove that reached this front: everyone the rules allow now.
    Switch(Latest, Was),
    /// Another op put these in the front, or took some out (a move to another layer, following
    /// another front).
    Placed(Vec<Presence>, Latest),
    /// A correction of the past, or a removal.
    Narrow,
    /// Only who may still be shown counts ([`narrow_pending_and_shown`]).
    Withdraw,
    /// An undo of these ops.
    Undo(Rc<TakenBack>),
    /// That op after all.
    Redo(String),
    /// Nobody comes or goes: the sharing rules or only a state changed.
    Same,
}

/// The front before a switch.
struct Was {
    /// who was in it: they didn't come by this one
    there: Vec<Presence>,
    /// something newer was known already
    older: bool,
}

/// [`How`] for `front`, whose people went from `was` to `is`. `edited` keeps [`edited_since`]'s
/// answer for this op, the same for every follower and front.
fn how(
    conn: &Connection,
    account: &str,
    trigger: &Trigger,
    front: &str,
    is: &[Presence],
    edited: &mut Option<bool>,
    now: i64,
) -> anyhow::Result<How> {
    use chorus_core::front_history::{Action, Change, Event};
    let in_place = |was: &[Presence], e: &Presence| {
        was.iter().any(|w| w.subject_type == e.subject_type && w.subject_id == e.subject_id && w.layer_id == e.layer_id)
    };
    let (op, was) = match trigger {
        Trigger::Policy | Trigger::States { .. } => return Ok(How::Same),
        Trigger::Narrowed(Some(before)) => {
            let was = before.pool(conn, account, front)?;
            return Ok(if was == is { How::Same } else { How::Narrow });
        }
        Trigger::Narrowed(None) => return Ok(How::Withdraw),
        Trigger::Undone(ops) => return Ok(How::Undo(Rc::clone(ops))),
        Trigger::LateParent(id) => {
            let placed = is.iter().filter(|e| e.subject_id == *id).cloned().collect();
            let at =
                Latest { id: None, occurred_at: now, happened_at: None, tz_offset_min: 0, notify: Notify::Default };
            return Ok(How::Placed(placed, at));
        }
        Trigger::Released(cause, before) => {
            let was = before.pool(conn, account, front)?;
            let changed = was != is;
            let direct = cause.front_id == if front.is_empty() { account } else { front };
            if !changed {
                return Ok(How::Same);
            }
            if edited.is_none() {
                *edited = Some(cause.occurred_at < now && edited_since(conn, account, cause.occurred_at)?);
            }
            let late = *edited == Some(true);
            let at = Latest {
                id: None,
                occurred_at: if late { now } else { cause.occurred_at },
                happened_at: late.then_some(cause.occurred_at),
                tz_offset_min: cause.tz_offset_min,
                notify: cause.notify,
            };
            return Ok(if direct {
                How::Switch(at, Was { there: was, older: true })
            } else {
                How::Placed(is.iter().filter(|e| !in_place(&was, e)).cloned().collect(), at)
            });
        }
        Trigger::Front(op, before) => (*op, before.pool(conn, account, front)?),
    };
    let Some(event) = Event::from_op(account, op).ok().flatten() else { return Ok(How::Same) };
    let changed = was != is;
    let direct = event.front_id == if front.is_empty() { account } else { front };
    let notify = match &event.action {
        Action::Change(Change::Retract { target_op_id }) => {
            return Ok(How::Undo(Rc::new(TakenBack::new(std::slice::from_ref(target_op_id)))));
        }
        Action::Change(Change::Unretract { target_op_id }) => return Ok(How::Redo(target_op_id.clone())),
        Action::Change(Change::Amend { .. }) => None,
        Action::Change(_) if event.history_only => None,
        Action::Change(Change::Switch { notify, .. } | Change::Add { notify, .. } | Change::Remove { notify, .. }) => {
            Some((true, *notify))
        }
        _ => Some((false, Notify::Default)),
    };
    let real = matches!(notify, Some((true, _)));
    if !changed && !(real && direct) {
        return Ok(How::Same);
    }
    let Some((_, notify)) = notify else { return Ok(How::Narrow) };
    // told later than it happened, and sharing was edited in between: who is visible now may not
    // have been then, so it counts from now
    if edited.is_none() {
        *edited = Some(event.occurred_at < now && edited_since(conn, account, event.occurred_at)?);
    }
    let late = *edited == Some(true);
    if late && !changed {
        return Ok(How::Same); // the past was filled in; who is here now didn't change
    }
    let at = Latest {
        // No raw cause crosses the follower boundary, even when Body follows a private front.
        id: event.legacy.is_some().then(|| op.id.clone()).filter(|_| real && is_legacy(trigger)),
        occurred_at: if late { now } else { event.occurred_at },
        happened_at: late.then_some(event.occurred_at),
        tz_offset_min: event.tz_offset_min,
        notify,
    };
    Ok(if real {
        let older = event.occurred_at < now && newer_known(conn, account, event.occurred_at)?;
        How::Switch(at, Was { there: was, older })
    } else {
        How::Placed(is.iter().filter(|e| !in_place(&was, e)).cloned().collect(), at)
    })
}

fn is_legacy(trigger: &Trigger) -> bool {
    matches!(trigger, Trigger::Front(_, before) if before.current.is_none())
}

/// Did the account edit its sharing after `at`?
/// Was a change of the front known that happened after `at`?
pub(crate) fn newer_known(conn: &Connection, account: &str, at: i64) -> anyhow::Result<bool> {
    Ok(conn
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM op WHERE scope = 'account:' || ?1 AND status = 'applied'
               AND kind GLOB 'front.*' AND coalesce(occurred_at, device_at) > ?2
               AND coalesce(json_extract(payload, '$.effective_at'), occurred_at) > ?2)",
        )?
        .query_row(params![account, at], |r| r.get(0))?)
}

fn edited_since(conn: &Connection, account: &str, at: i64) -> anyhow::Result<bool> {
    let mut st = conn.prepare_cached(
        "SELECT kind,payload FROM op WHERE scope = 'account:' || ?1 AND status = 'applied'
           AND coalesce(occurred_at, device_at) > ?2",
    )?;
    let mut rows = st.query(params![account, at])?;
    while let Some(row) = rows.next()? {
        if policy_edit(&row.get::<_, String>(0)?, &serde_json::from_str(&row.get::<_, String>(1)?)?) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A queued row and what it was when read.
struct Row {
    id: String,
    due: i64,
    /// when the server accepted what it tells: the row was made then
    accepted_at: i64,
    q: Queued,
    /// the payload as stored; `None`: not yet
    stored: Option<String>,
}

impl Row {
    /// Every change it tells of that a reveal in its place may have to keep ([`Queued::carry`]): those it carries, and
    /// its own.
    fn tells(&self) -> Vec<Carried> {
        let q = &self.q;
        let own = Carried {
            cause: q.cause.clone(),
            occurred_at: q.occurred_at,
            happened_at: q.happened_at,
            tz_offset_min: q.tz_offset_min,
            notify: q.notify,
            draws: q.draws,
            due: self.due,
            came: q.came.clone(),
            went: q.went.clone(),
        };
        let mut all: Vec<Carried> = q.carries.iter().cloned().chain([own]).collect();
        for c in all.iter_mut().filter(|c| c.due == 0) {
            c.due = self.due; // a row of an older build, which didn't say
        }
        all
    }
}

/// SQL for "a row of this follow (?1 = follower, ?2 = follow) on this front (?3)". `json_extract` fails the whole query on
/// a payload that is no JSON, and the follower's rows are of all accounts they follow: hence the `CASE`, here, in
/// [`OF_TARGET_SQL`], and around every additional JSON predicate on `payload` (SQLite does not guarantee `AND` order).
const OF_FRONT_SQL: &str = "recipient_account_id = ?1 AND kind = 'switch'
    AND CASE WHEN json_valid(payload) THEN
          json_extract(payload, '$.follow_id') = ?2 AND coalesce(json_extract(payload, '$.front_id'), '') = ?3 END";

/// SQL for "a row that tells ?1 of the account ?2".
const OF_TARGET_SQL: &str = "recipient_account_id = ?1 AND kind = 'switch'
    AND CASE WHEN json_valid(payload) THEN json_extract(payload, '$.target_account_id') = ?2 END";

/// What a reveal's row says. JSON of a shape this build doesn't know (a newer build's row) is passed over,
/// and doesn't keep the owner from switching or undoing.
fn read_row<'a, T: Deserialize<'a>>(id: &str, payload: &'a str) -> Option<T> {
    let read = serde_json::from_str(payload);
    if let Err(e) = &read {
        // never the error's own text: it can quote what the row holds, a name for one
        tracing::warn!(id, why = ?e.classify(), at = e.column(), "a reveal can't be read; passed over");
    }
    read.ok()
}

/// Pending (not yet revealed) rows of this follow on `front`, oldest first.
fn pending(conn: &Connection, f: &Follow, front: &str) -> anyhow::Result<Vec<Row>> {
    let mut st = conn.prepare_cached(&format!(
        "SELECT id, due_at, created_at, payload FROM notification
         WHERE delivered_at IS NULL AND cancelled_at IS NULL AND {OF_FRONT_SQL}
           AND CASE WHEN json_valid(payload) THEN {PENDING_SQL} END
         ORDER BY due_at, id"
    ))?;
    let rows = st.query_map(params![f.follower, f.id, front], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?))
    })?;
    let mut out = Vec::new();
    for r in rows {
        let (id, due, accepted_at, payload) = r?;
        if let Some(q) = read_row::<Queued>(&id, &payload) {
            let stored = Some(serde_json::to_string(&q)?);
            out.push(Row { id, due, accepted_at, q, stored });
        }
    }
    Ok(out)
}

/// What `op`, undone since, told this follower about `front`: what a redo gives back.
fn told(conn: &Connection, f: &Follow, front: &str, op: &str) -> anyhow::Result<Option<Queued>> {
    let row: Option<(String, String)> = conn
        .prepare_cached(&format!(
            "SELECT id, payload FROM notification WHERE {OF_FRONT_SQL}
               AND CASE WHEN json_valid(payload) THEN
                     (json_extract(payload, '$.cause') = ?4 OR source_op_id = ?5
                      OR EXISTS (SELECT 1 FROM json_each(payload, '$.also') WHERE value = ?4))
                     AND (coalesce(json_extract(payload, '$.undone'), 0) = 1
                          OR EXISTS (SELECT 1 FROM json_each(payload, '$.lost') WHERE key = ?4))
                   END
             ORDER BY rowid DESC LIMIT 1"
        ))?
        .query_row(params![f.follower, f.id, front, cause_of(op), op], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(row.and_then(|(id, payload)| read_row(&id, &payload)))
}

/// Was this follower told of the release `key` ([`Origin::released`]) on `front`? A row from before the
/// field has the key as its `cause`.
fn release_told(conn: &Connection, f: &Follow, front: &str, key: &str) -> anyhow::Result<bool> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT EXISTS (SELECT 1 FROM notification WHERE {OF_FRONT_SQL}
               AND CASE WHEN json_valid(payload) THEN
                     ?4 IN (json_extract(payload, '$.released'), json_extract(payload, '$.cause'))
                     AND coalesce(json_extract(payload, '$.undone'), 0) = 0
                   END)"
        ))?
        .query_row(params![f.follower, f.id, front, key], |r| r.get(0))?)
}

/// Somebody who is news to a follower, and not by the switch that is told now: who they are, and whether they came or went.
struct News {
    who: Seen,
    here: bool,
    /// A held switch is placed as somebody else, and that turned them: they wait on for what its last placement took
    /// the place of. But if another switch had turned them back before, they came or went by this one.
    placed: bool,
    /// a switch that turned them is found
    found: bool,
}

/// **D-550 and D-554, the extra delays that somebody still waits for** when no switch of their own tells them now: a
/// mistake that had turned them back is undone or corrected (its time, its list, whom it was placed as), and maybe
/// another op came since. For each, what the last standing switch that turned them so was sent with or carried, and what
/// the corrections after it carry. (After an undo that can be several in a row, each of which has them gone. The longest
/// delay of these counts: a row doesn't say which one it was.) Not if a `now` that stands told it since. [`Queued::keep`] asks whether it counts.
///
/// `instead`: the placements that no longer count ([`Origin::instead`]).
///
/// [`undo`] finds the same extra delays itself, for the rows it hands them to. One answer would do: see docs/NOTES.md,
/// "Two answers to who still waits for an extra delay".
fn waits_on(
    conn: &Connection,
    f: &Follow,
    front: &str,
    mut news: Vec<News>,
    instead: &[String],
    now: i64,
) -> anyhow::Result<Vec<Carried>> {
    let mut out = Vec::new();
    if news.is_empty() {
        return Ok(out);
    }
    // (only the places are put in order: SQLite would sort the payloads too)
    let mut st = conn.prepare_cached(&format!(
        "SELECT rowid FROM notification
          WHERE {OF_FRONT_SQL}
            AND CASE WHEN json_valid(payload) THEN coalesce(json_extract(payload, '$.undone'), 0) = 0 END
          ORDER BY rowid DESC"
    ))?;
    let rows = st.query_map(params![f.follower, f.id, front], |r| r.get(0))?;
    let rows: Vec<i64> = rows.collect::<Result<_, _>>()?;
    let mut one = conn.prepare_cached("SELECT id, due_at, payload FROM notification WHERE rowid = ?1")?;
    // of the `now`s that stand, all that came after the row that is read: when the newest of them happened
    let mut told = i64::MIN;
    for rowid in rows {
        if news.is_empty() {
            break;
        }
        let (id, due, payload): (String, i64, String) =
            one.query_row([rowid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let Some(q) = read_row::<Queued>(&id, &payload) else { continue };
        if q.cause.iter().chain(&q.also).any(|cause| instead.contains(cause)) {
            continue;
        }
        let (since, own) = (told, q.cause.clone());
        if q.notify == Notify::Now {
            told = told.max(q.happened());
        }
        let (mut came, mut went) = turns(&q.before, &q.view);
        // (its view may have lost some of them for a while)
        came.extend(q.came.iter().cloned());
        went.extend(q.went.iter().cloned());
        // (Once it is told, nothing of it waits any more: `due` is then when the alert is, with a digest or at the end of
        // quiet hours. A row that another took the place of is still pending.)
        let waiting = q.state == QueueState::Pending;
        let row = Row { id, due, accepted_at: 0, q, stored: None };
        news.retain_mut(|n| {
            let one = |all: &[Seen]| all.iter().any(|e| same_one(e, &n.who));
            let (so, back) = if n.here { (&came, &went) } else { (&went, &came) };
            if !one(so) {
                return !(n.found || n.placed && one(back));
            }
            let mut waits = if waiting { row.tells() } else { Vec::new() };
            if row.q.notify == Notify::ExtraDelay
                && let Some(c) = waits.last_mut()
                && !one(if n.here { &c.came } else { &c.went })
            {
                // who came or went by an earlier one, undone since, did so by this one
                (if n.here { &mut c.came } else { &mut c.went }).push(n.who.clone());
            }
            waits.retain(|c| {
                let over = if c.cause == own { since } else { told };
                c.due > now && one(if n.here { &c.came } else { &c.went }) && over < c.newest()
            });
            merge(&mut out, waits);
            n.found |= own.is_some();
            true
        });
    }
    Ok(out)
}

/// What an undo gives back ([`undo`]).
#[derive(Default)]
struct Undone {
    known: Vec<Knew>,
    /// the changes that waited until one of the ops took their place, for the row that is last in line now
    waited: Vec<Carried>,
    /// who came and who went by one of the ops, and by none that stands and may still tell it
    turned: (Vec<Seen>, Vec<Seen>),
}

/// Where a row stands in line: when it is due, and its id.
type Place = (i64, String);

/// Who the follower knew before an undone op, whom it brought and whom of them it took away, and the place in line
/// after which these belong.
struct Knew {
    all: Vec<Seen>,
    came: Vec<Seen>,
    left: Vec<Seen>,
    place: Option<Place>,
}

/// What [`undo`] reads of a [`Queued`].
#[derive(Deserialize)]
struct Told<'a> {
    state: QueueState,
    #[serde(default)]
    undone: bool,
    #[serde(default)]
    cause: Option<String>,
    #[serde(default)]
    also: Vec<String>,
    occurred_at: i64,
    #[serde(default)]
    happened_at: Option<i64>,
    tz_offset_min: i32,
    notify: Notify,
    draws: Draws,
    #[serde(borrow)]
    view: &'a RawValue,
    #[serde(default)]
    came: Vec<Seen>,
    #[serde(default)]
    went: Vec<Seen>,
    #[serde(borrow, default)]
    lost: BTreeMap<String, &'a RawValue>,
    #[serde(default)]
    carries: Vec<Carried>,
    #[serde(default)]
    handed: Vec<Carried>,
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    revealed_at: Option<i64>,
    #[serde(default, borrow)]
    before: Option<&'a RawValue>,
}

/// One reveal as it stands in the chain of what a follower was told about a front.
struct Link {
    id: String,
    due: i64,
    cancelled_at: Option<i64>,
    into: Option<String>,
    delivered: bool,
    pending: bool,
    undone: bool,
    base: Option<String>,
    revealed_at: Option<String>,
    /// `Queued::before` as JSON
    before: Rc<str>,
    /// the same until this undo
    had: Rc<str>,
    view: Rc<str>,
    /// what has to be written: where it stands in line, what it follows, that it is undone
    moved: bool,
    linked: bool,
    known_new: bool,
    taken: bool,
    /// it also tells of an op that isn't taken back with the others
    stands: bool,
    /// `Queued::lost` as JSON, with those taken back now, if it stands and there are any
    lost: Option<String>,
    /// its own change, but for who came and went ([`Extra`])
    own: Carried,
    /// with an extra delay
    extra: Option<Extra>,
    /// `Queued::carries` without what is taken back, and whether it has to be written
    carries: Vec<Carried>,
    carries_new: bool,
    /// the same of `Queued::handed`
    handed: Vec<Carried>,
    handed_new: bool,
}

impl Link {
    /// Every change that waits in this row, with itself.
    fn tells(&self) -> impl Iterator<Item = Carried> {
        let (came, went) = self.extra.as_ref().map(|e| (e.came.clone(), e.went.clone())).unwrap_or_default();
        let own = Carried { came, went, ..self.own.clone() };
        self.carries.iter().chain(&self.handed).cloned().chain([own]).map(|c| Carried {
            due: if c.due == 0 { self.due } else { c.due }, // (a row of an older build didn't say)
            ..c
        })
    }
}

/// What [`undo`] needs of a change sent with an extra delay (D-550): its name, its view as JSON, and who came by it
/// and who went.
struct Extra {
    cause: Option<String>,
    view: String,
    came: Vec<Seen>,
    went: Vec<Seen>,
}

/// Ops taken back together, by each name a row can have for one: hashed once, whatever the number of
/// followers and fronts.
struct TakenBack {
    ops: usize,
    by_name: HashMap<String, usize>,
}

impl TakenBack {
    fn new(ops: &[String]) -> TakenBack {
        let names = ops.iter().enumerate().flat_map(|(n, op)| [(op.clone(), n), (cause_of(op), n)]);
        TakenBack { ops: ops.len(), by_name: names.collect() }
    }
}

/// Take the rows of `ops`, the last one told first, out of the chain of what this follower was told:
/// what came after one now follows what came before it. A row it had replaced, with nothing since, waits
/// again exactly as it was (id, due time, draws, alert). Otherwise, for each: who the follower knew
/// before it and the others taken back with it, and the place in line after which they belong. The order
/// of `ops` changes nothing. A row that also tells of an op that isn't one of them (a held switch placed as
/// several) stays where it is, and only gives back who the follower knew before it. One that carries a change
/// taken back (D-549) has its own time and alert again. Who came or went by an op that is taken back did so by the
/// next one, if that says the same: an extra delay that one was sent with is for them too (D-550).
///
/// **What an undo gives back survives the undo of any later row, and never sooner than what is left allows.** Where
/// a row can't wait again itself, since the friend was told something since or more came after, the changes that
/// wait in it are for every row that is or may again be last in line: [`Undone::waited`] for the one that is,
/// `Queued::handed` for all of them, and whom the undone one took away for these too. When one of them waits again,
/// or is undone, that is given back with it. The undo may have made it news again; [`Queued::keep`] asks. Not what a
/// `now` that stands told since. An extra delay that is for more people now, in a row that another took the place
/// of, is handed on in the same way.
///
/// Who came or went by an undone op alone, and is there or away all the same, is so by a switch that had nothing to
/// tell: [`Undone::turned`] has them wait the usual delay from now.
///
/// The chain is read once, whatever the number of ops: a remap can take back thousands (D-548).
fn undo(conn: &Connection, f: &Follow, front: &str, ops: &TakenBack, now: i64) -> anyhow::Result<Undone> {
    // put in order here: SQLite would sort the payloads too
    let mut read: Vec<(i64, Vec<usize>, Link)> = Vec::new();
    // the last row that tells each op; the rows that follow a row, and those one replaced
    let mut told: Vec<Option<usize>> = vec![None; ops.ops];
    let mut after: HashMap<String, Vec<usize>> = HashMap::new();
    let mut replaced: HashMap<String, Vec<usize>> = HashMap::new();
    // several rows can be shown in one pass, at one time: what names that time follows the last of them
    let mut last_shown_at: HashMap<String, usize> = HashMap::new();
    let mut st = conn.prepare_cached(&format!(
        "SELECT id, due_at, cancelled_at, collapsed_into, delivered_at IS NOT NULL, source_op_id, payload, rowid
         FROM notification WHERE {OF_FRONT_SQL}"
    ))?;
    let mut rows = st.query(params![f.follower, f.id, front])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        let Some(q) = read_row::<Told>(&id, r.get_ref(6)?.as_str()?) else { continue };
        let source: Option<String> = r.get(5)?;
        let op = |name: &String| ops.by_name.get(name).copied().filter(|_| !q.undone);
        let tells: Vec<usize> = q.cause.iter().chain(&q.also).chain(&source).filter_map(op).collect();
        let gone = |c: &&Carried| c.cause.as_ref().is_some_and(|name| ops.by_name.contains_key(name));
        let carries_new = q.carries.iter().any(|c| gone(&c));
        let carries: Vec<Carried> = q.carries.iter().filter(|c| !gone(c)).cloned().collect();
        let handed_new = q.handed.iter().any(|c| gone(&c));
        let handed: Vec<Carried> = q.handed.iter().filter(|c| !gone(c)).cloned().collect();
        let own = Carried {
            cause: q.cause.clone(),
            occurred_at: q.occurred_at,
            happened_at: q.happened_at,
            tz_offset_min: q.tz_offset_min,
            notify: q.notify,
            draws: q.draws,
            due: 0,
            came: Vec::new(),
            went: Vec::new(),
        };
        let extra = (q.notify == Notify::ExtraDelay && !q.undone).then(|| Extra {
            cause: q.cause.clone(),
            view: q.view.get().into(),
            came: q.came,
            went: q.went,
        });
        let names = q.also.iter().chain(&q.cause);
        let stands = names.clone().any(|name| !ops.by_name.contains_key(name) && !q.lost.contains_key(name));
        let mut lost = q.lost;
        let had = lost.len();
        for name in names.filter(|name| stands && !q.undone && ops.by_name.contains_key(*name)) {
            lost.entry(name.clone()).or_insert(q.view);
        }
        let known: Rc<str> = q.before.map_or("[]", RawValue::get).into();
        let link = Link {
            id,
            due: r.get(1)?,
            cancelled_at: r.get(2)?,
            into: r.get(3)?,
            delivered: r.get(4)?,
            pending: q.state == QueueState::Pending,
            undone: q.undone,
            base: q.base,
            revealed_at: q.revealed_at.map(|at| at.to_string()),
            before: Rc::clone(&known),
            had: known,
            view: q.view.get().into(),
            moved: false,
            linked: false,
            known_new: false,
            taken: false,
            stands,
            lost: (lost.len() > had).then(|| serde_json::to_string(&lost)).transpose()?,
            own,
            extra,
            carries,
            carries_new,
            handed,
            handed_new,
        };
        read.push((r.get(7)?, tells, link));
    }
    read.sort_unstable_by_key(|(rowid, ..)| *rowid);
    let mut chain: Vec<Link> = Vec::with_capacity(read.len());
    for (n, (_, tells, link)) in read.into_iter().enumerate() {
        for op in tells {
            told[op] = Some(n);
        }
        if let Some(base) = &link.base {
            after.entry(base.clone()).or_default().push(n);
        }
        if let Some(into) = &link.into {
            replaced.entry(into.clone()).or_default().push(n);
        }
        if let Some(at) = link.revealed_at.as_ref().filter(|_| !link.undone) {
            last_shown_at.insert(at.clone(), n);
        }
        chain.push(link);
    }
    // the rows that wait again; the others that are undone, with those they had replaced
    let (mut back, mut again, mut gives) = (Vec::new(), Vec::new(), Vec::new());
    for n in told.into_iter().flatten().collect::<BTreeSet<_>>().into_iter().rev() {
        let r = &mut chain[n];
        let before = r.before.clone();
        let live = r.pending && !r.delivered && r.cancelled_at.is_none();
        if r.stands {
            // (the empty id: it comes after that place itself, so its own view gets them back too)
            back.push((n, live.then(|| (r.due, String::new()))));
            continue;
        }
        (r.undone, r.taken) = (true, true);
        if live {
            (r.cancelled_at, r.moved) = (Some(now), true);
        }
        let (id, due, base, into) = (r.id.clone(), r.due, r.base.clone(), r.into.clone());
        let was_pending = r.pending;
        let revealed_at = r.revealed_at.clone().filter(|at| last_shown_at.get(at) == Some(&n));
        let next: Vec<usize> = [Some(id.clone()), revealed_at]
            .iter()
            .flatten()
            .flat_map(|at| after.remove(at).unwrap_or_default())
            .collect();
        for &m in &next {
            let row = &mut chain[m];
            (row.base, row.before, row.linked) = (base.clone(), before.clone(), true);
        }
        if let Some(base) = base {
            after.entry(base).or_default().extend(next);
        }
        let (waits, kept): (Vec<usize>, Vec<usize>) =
            replaced.remove(&id).unwrap_or_default().into_iter().partition(|m| chain[*m].pending && !chain[*m].undone);
        if !kept.is_empty() {
            replaced.insert(id.clone(), kept);
        }
        if live && !waits.is_empty() {
            for &m in &waits {
                let row = &mut chain[m];
                (row.cancelled_at, row.into, row.moved) = (None, None, true);
            }
            again.extend(waits);
            continue;
        }
        if was_pending && !live {
            for &m in &waits {
                (chain[m].into, chain[m].moved) = (into.clone(), true);
            }
            if let Some(into) = into {
                replaced.entry(into).or_default().extend(&waits);
            }
        }
        gives.push((n, waits));
        back.push((n, live.then_some((due, id))));
    }
    // The rows whose undo must give back too what one before them did. One that was told tells the ones after it in
    // its turn, if it is undone itself, so this need go no further, but for those that came since the last.
    let stands: Vec<usize> = (0..chain.len()).filter(|n| !chain[*n].undone).collect();
    let told: Vec<usize> = stands.iter().filter(|n| !chain[**n].pending).copied().collect();
    let open = |n: usize| {
        let next = told.iter().find(|m| **m > n).copied().unwrap_or(usize::MAX);
        let last = told.last().copied().unwrap_or(0);
        stands.iter().copied().filter(move |m| *m > n && (*m <= next || *m > last))
    };
    let turns_of = |r: &Link, before: &str| {
        let read = |json: &str| read_row::<Vec<Seen>>(&r.id, json).unwrap_or_default();
        turns(&read(before), &read(&r.view))
    };
    let (mut came, mut went) = (Vec::new(), Vec::new());
    for (n, _) in &gives {
        let (here, more) = turns_of(&chain[*n], &chain[*n].before);
        came.extend(here);
        went.extend(more.clone());
        for m in open(*n) {
            let r = &mut chain[m];
            let mut before: Vec<Seen> = read_row(&r.id, &r.before).unwrap_or_default();
            let had = before.len();
            before.extend(more.iter().filter(|e| !before.contains(e)).cloned().collect::<Vec<_>>());
            if before.len() > had {
                before.sort();
                (r.before, r.known_new) = (serde_json::to_string(&before)?.into(), true);
            }
        }
    }
    if !came.is_empty() || !went.is_empty() {
        // (a correction says nothing of its own)
        let says = |m: &&usize| chain[**m].own.cause.is_some() && told.last().is_none_or(|last| *m > last);
        let turned: Vec<_> = stands.iter().filter(says).map(|m| turns_of(&chain[*m], &chain[*m].had)).collect();
        // the last one that turned them counts: another may have turned them back since
        let tells = |e: &Seen, came: bool| {
            let last = turned.iter().rev().find(|(here, gone)| has(here, e) || has(gone, e));
            last.is_some_and(|(here, gone)| has(if came { here } else { gone }, e))
        };
        came.retain(|e| !tells(e, true));
        went.retain(|e| !tells(e, false));
    }
    again.retain(|m| !chain[*m].undone);
    back.extend(again.iter().map(|m| (*m, Some((chain[*m].due, String::new())))));
    // Read only now: one told after another that is taken back too gives back what came before both.
    let known = back.into_iter().map(|(n, place)| {
        let r = &chain[n];
        let all: Vec<Seen> = read_row(&r.id, &r.before).unwrap_or_default();
        let (came, left) = if again.contains(&n) { Default::default() } else { turns_of(r, &r.before) };
        Knew { all, came, left, place }
    });
    let known: Vec<_> = known.collect();
    let mut turned = HashMap::new();
    // those whose extra delay is for more people now, in a row that another took the place of
    let mut more = Vec::new();
    for (n, r) in chain.iter_mut().enumerate().filter(|(_, r)| r.linked) {
        let Some(extra) = &mut r.extra else { continue };
        let read = |json: &str| read_row::<Vec<Seen>>(&r.id, json).unwrap_or_default();
        let (came, went) = turns(&read(&r.before), &read(&extra.view));
        if r.pending
            && r.cancelled_at.is_some()
            && (came.iter().any(|e| !extra.came.contains(e)) || went.iter().any(|e| !extra.went.contains(e)))
        {
            more.push(n);
        }
        for (all, more) in [(&mut extra.came, came), (&mut extra.went, went)] {
            all.extend(more);
            all.sort();
            all.dedup();
        }
        if let Some(cause) = &extra.cause {
            turned.insert(cause.clone(), (extra.came.clone(), extra.went.clone()));
        }
    }
    for r in chain.iter_mut().filter(|_| !turned.is_empty()) {
        for (all, new) in [(&mut r.carries, &mut r.carries_new), (&mut r.handed, &mut r.handed_new)] {
            for c in all {
                if let Some((came, went)) = c.cause.as_ref().and_then(|cause| turned.get(cause)) {
                    (c.came, c.went) = (came.clone(), went.clone());
                    *new = true;
                }
            }
        }
    }
    let nows: Vec<(usize, i64)> = (chain.iter().enumerate())
        .filter(|(_, r)| !r.undone && r.own.notify == Notify::Now)
        .map(|(n, r)| (n, r.own.happened()))
        .collect();
    let mut waited = Vec::new();
    for (n, waits) in gives.into_iter().chain(more.into_iter().map(|n| (n, vec![n]))) {
        // (what it had itself: only the extra delays, the rest is in the rows it had replaced)
        let extra = |c: &Carried| !c.came.is_empty() || !c.went.is_empty();
        let own = chain[n].carries.iter().chain(&chain[n].handed).filter(|c| extra(c)).cloned().map(|c| (n, c));
        // each with the first row whose `now` can have told it: its own row's, if it waited before that
        let row = |m: usize| {
            let own = &chain[m].own.cause;
            chain[m].tells().map(|c| (if c.cause == *own { m + 1 } else { m }, c)).collect::<Vec<_>>()
        };
        let all = own.chain(waits.into_iter().flat_map(row));
        let all: Vec<(usize, Carried)> = all.filter(|(_, c)| c.due > now).collect();
        let left = |to: usize| {
            // (not one of `to` itself: this is for when that is undone)
            let over =
                |(from, c): &&(usize, Carried)| (nows.iter()).any(|(k, at)| from <= k && *k < to && *at >= c.newest());
            all.iter().filter(|c| !over(c)).map(|(_, c)| c.clone()).collect::<Vec<_>>()
        };
        merge(&mut waited, left(usize::MAX));
        for m in open(n).filter(|_| !all.is_empty()) {
            merge(&mut chain[m].handed, left(m));
            chain[m].handed_new = true;
        }
    }
    for m in again {
        merge(&mut waited, chain[m].handed.iter().filter(|c| c.due > now).cloned());
    }
    let mut place =
        conn.prepare_cached("UPDATE notification SET cancelled_at = ?2, collapsed_into = ?3 WHERE id = ?1")?;
    let mut link = conn.prepare_cached(
        "UPDATE notification SET payload = json_set(payload, '$.base', ?2, '$.before', json(?3)) WHERE id = ?1",
    )?;
    let mut take = conn.prepare_cached(
        "UPDATE notification SET payload = json_set(payload, '$.undone', json('true')) WHERE id = ?1",
    )?;
    let mut lighten = conn
        .prepare_cached("UPDATE notification SET payload = json_set(payload, '$.carries', json(?2)) WHERE id = ?1")?;
    let mut hand =
        conn.prepare_cached("UPDATE notification SET payload = json_set(payload, '$.handed', json(?2)) WHERE id = ?1")?;
    let mut turn = conn.prepare_cached(
        "UPDATE notification SET payload = json_set(payload, '$.came', json(?2), '$.went', json(?3)) WHERE id = ?1",
    )?;
    let mut lose =
        conn.prepare_cached("UPDATE notification SET payload = json_set(payload, '$.lost', json(?2)) WHERE id = ?1")?;
    for r in &chain {
        if r.carries_new {
            lighten.execute([&r.id, &serde_json::to_string(&r.carries)?])?;
        }
        if r.handed_new {
            hand.execute([&r.id, &serde_json::to_string(&r.handed)?])?;
        }
        if let Some(e) = r.extra.as_ref().filter(|_| r.linked) {
            turn.execute([&r.id, &serde_json::to_string(&e.came)?, &serde_json::to_string(&e.went)?])?;
        }
        if let Some(lost) = &r.lost {
            lose.execute([&r.id, lost])?;
        }
        if r.moved {
            place.execute(params![r.id, r.cancelled_at, r.into])?;
        }
        if r.linked || r.known_new {
            link.execute(params![r.id, r.base, r.before])?;
        }
        if r.taken {
            take.execute([&r.id])?;
        }
    }
    Ok(Undone { known, waited, turned: (came, went) })
}

/// Queue follower notifications after a `front.*` op of `account` (inside the ingest tx).
pub fn on_front_op(
    conn: &Connection,
    account: &str,
    op: &chorus_core::op::Op,
    before: &Before,
    now: i64,
) -> anyhow::Result<()> {
    queue_front_change(conn, account, Trigger::Front(op, before), now)
}

/// Queue follower notifications for the explicit IDENTITY §8.5 released-cause list, keyed by
/// `(item_id, resolution_op_id)` so replay/retries cannot double-deliver and preserving each
/// target's original `occurred_at`, `tz_offset_min`, and `notify` (`silent`/`extra_delay`).
pub fn on_released_causes(
    conn: &Connection,
    account: &str,
    causes: &[crate::held::ReleasedCause],
    before: &Before,
    now: i64,
) -> anyhow::Result<()> {
    for cause in causes {
        queue_front_change(conn, account, Trigger::Released(cause, before), now)?;
    }
    Ok(())
}

/// [`on_front_op`] for many ops taken back at once (`ingest::close_unpacked`): the answer of
/// undoing them one by one, the oldest first, without what each step in between would have shown.
pub fn on_undone(conn: &Connection, account: &str, ops: Vec<String>, now: i64) -> anyhow::Result<()> {
    queue_front_change(conn, account, Trigger::Undone(&Rc::new(TakenBack::new(&ops))), now)
}

/// Withdraw already-shown or pending follower presence when a live resolution removes a folded
/// change without releasing anything (Opus H4); true no-ops stay silent.
pub fn on_narrowed_front(conn: &Connection, account: &str, before: &Before, now: i64) -> anyhow::Result<()> {
    queue_front_change(conn, account, Trigger::Narrowed(Some(before)), now)
}

/// Withdraw-only narrowing of pending and shown follower views against the current safe
/// publication fold, without adding reveals, pinging, or advancing deadlines (Astra H1, Opus M1/M2). Whoever
/// the follower sees and may be shown after all goes on being shown, whatever withdrew them from what waits.
pub fn narrow_pending_and_shown(conn: &Connection, account: &str, now: i64) -> anyhow::Result<()> {
    queue_front_change(conn, account, Trigger::Narrowed(None), now)
}

/// `subject` was created after the switch that named it (an offline device): it comes in now.
pub fn on_late_parent(conn: &Connection, account: &str, subject: &str, now: i64) -> anyhow::Result<()> {
    queue_front_change(conn, account, Trigger::LateParent(subject), now)
}

/// Does this op change who hears what about the account's front, and when (NOTIFICATIONS §3,
/// D-115)? A bucket's ceiling or followers, a bucket's deletion, a follow's override, the account
/// default, or a member's announce policy. A bucket's name or icon doesn't.
pub fn changes_policy(o: &chorus_core::op::Op) -> bool {
    policy_edit(&o.kind, &o.payload)
}

pub(crate) fn policy_edit(kind: &str, payload: &Value) -> bool {
    let has = |key: &str| payload.get(key).is_some();
    match kind {
        "bucket.set" => has("ceiling"),
        "bucket.delete" | "bucket.assign" | "bucket.unassign" | "follow.set_ceiling" => true,
        "pref.set" => {
            payload.get("key").and_then(Value::as_str) == Some("follow_ceiling")
                && payload.get("device").and_then(Value::as_str).unwrap_or("").is_empty()
        }
        "member.set" => has("notify_policy"),
        // the account default's older home (still read when there's no pref)
        "account.set" => payload.get("settings").and_then(|s| s.get("follow_ceiling")).is_some(),
        _ => false,
    }
}

/// D-529/D-531: the sharing rules changed. What waits is judged again when it is due; here it can
/// only be moved later (a longer delay). With nothing waiting only states can change.
pub fn on_policy_change(conn: &Connection, account: &str, now: i64) -> anyhow::Result<()> {
    queue_front_change(conn, account, Trigger::Policy, now)
}

fn queue_front_change(conn: &Connection, account: &str, trigger: Trigger<'_>, now: i64) -> anyhow::Result<()> {
    let follows = active_follows(conn, account)?;
    if follows.is_empty() {
        return Ok(());
    }
    let sharing = Sharing::load(conn, account)?;
    let origin = Origin::of(&trigger);
    // only these can take a front away from a follower: a front that left the publication (its
    // ledger is quarantined, a restored delete waits) goes like one whose grant ended
    let grants = matches!(trigger, Trigger::Policy)
        || matches!(trigger, Trigger::Front(o, _) if o.kind == "front.define")
        || (sharing.published.is_some() && matches!(trigger, Trigger::Narrowed(_) | Trigger::Released(..)));
    let mut states = StateCtx::load(conn, account)?;
    let mut presence: BTreeMap<String, Vec<Presence>> = BTreeMap::new();
    let mut edited = None;
    for f in follows {
        let (ceiling, buckets) = ceiling_for(conn, account, &f)?;
        let granted = granted_fronts(account, sharing.current.as_ref(), sharing.published.as_ref(), &ceiling);
        if grants {
            revoke_ungranted(conn, &f.follower, account, &granted, now)?;
        }
        let viewer = crate::profiles::Viewer::of(conn, &f.follower, account)?;
        for (front_id, front_name) in granted {
            if let Some(key) = &origin.released
                && release_told(conn, &f, &front_id, key)?
            {
                continue;
            }
            if !presence.contains_key(&front_id) {
                presence.insert(front_id.clone(), sharing.presence(conn, &front_id)?);
            }
            let here = &presence[&front_id];
            let visible = states.visible(conn, &sharing, &front_id, &viewer, &ceiling)?;
            let how = how(conn, account, &trigger, &front_id, here, &mut edited, now)?;
            let set = matches!(trigger, Trigger::States { set: true });
            let ctx = FrontCtx { id: front_id, name: front_name, here, states: visible, set, how };
            let audience = sharing.audience(&ceiling, &buckets);
            queue_for_front(conn, &sharing, &f, &audience, &ctx, &origin, now)?;
        }
    }
    Ok(())
}

struct FrontCtx<'a> {
    id: String,
    name: Option<String>,
    here: &'a [Presence],
    /// the member states this follower may see on this front now (D-138)
    states: States,
    /// a state was written just now
    set: bool,
    how: How,
}

/// Does this op change a member's state (D-138)? A state reaches followers only through their
/// front view, so a change queues a silent reveal of the current front.
pub fn changes_state(o: &chorus_core::op::Op) -> bool {
    o.kind == "pref.set"
        && o.payload.get("key").and_then(Value::as_str).is_some_and(|k| k.starts_with(member_state::KEY_PREFIX))
        && o.payload.get("device").and_then(Value::as_str).unwrap_or("").is_empty()
}

/// A member's state changed: followers who may see it learn it at the next reveal. A reveal
/// already pending carries the new state when it is due; otherwise a silent, state-only reveal is
/// queued with the usual delay, so a state set as someone switches in never shows before them.
pub fn on_state_change(conn: &Connection, account: &str, now: i64) -> anyhow::Result<()> {
    queue_front_change(conn, account, Trigger::States { set: true }, now)
}

/// Who is in a state's audience may have changed (a bucket's followers, a follow either way, the
/// account's sharing policy): the states each follower may see are worked out again and reach
/// them through a silent reveal, as a state change does. Who is shown doesn't change here.
pub fn on_audience_change(conn: &Connection, account: &str, now: i64) -> anyhow::Result<()> {
    queue_front_change(conn, account, Trigger::States { set: false }, now)
}

/// A revoked grant (or a deleted front) stops revealing: its pending reveals are cancelled, its
/// revealed view is withdrawn, and no undo reaches back past it: every row ever queued there,
/// replaced ones too, is closed for good. The follower's revealed log keeps only Body's history.
fn revoke_ungranted(
    conn: &Connection,
    follower: &str,
    target: &str,
    granted: &[(String, Option<String>)],
    now: i64,
) -> anyhow::Result<()> {
    let keep: Vec<&str> = granted.iter().map(|(id, _)| id.as_str()).collect();
    let keep = serde_json::to_string(&keep)?;
    conn.execute(
        "DELETE FROM follower_front_view WHERE follower_account_id = ?1 AND target_account_id = ?2
         AND front_id NOT IN (SELECT value FROM json_each(?3))",
        params![follower, target, keep],
    )?;
    conn.execute(
        &format!(
            "UPDATE notification SET payload = json_set(payload, '$.undone', json('true')),
               cancelled_at = CASE WHEN delivered_at IS NULL THEN coalesce(cancelled_at, ?4) ELSE cancelled_at END
             WHERE {OF_TARGET_SQL}
             AND CASE WHEN json_valid(payload) THEN
                   coalesce(json_extract(payload, '$.front_id'), '') NOT IN (SELECT value FROM json_each(?3))
                   AND coalesce(json_extract(payload, '$.undone'), 0) = 0
                 END"
        ),
        params![follower, target, keep, now],
    )?;
    Ok(())
}

fn has(view: &[Seen], e: &Seen) -> bool {
    view.iter().any(|x| x.same_place(e))
}

fn queue_for_front(
    conn: &Connection,
    s: &Sharing,
    f: &Follow,
    audience: &Audience,
    ctx: &FrontCtx,
    origin: &Origin,
    now: i64,
) -> anyhow::Result<()> {
    let ceiling = audience.ceiling;
    let shown = revealed(conn, &f.follower, &s.account, &ctx.id)?;
    let Undone { known: undone, mut waited, turned } = match &ctx.how {
        How::Undo(ops) => undo(conn, f, &ctx.id, ops, now)?,
        _ => Undone::default(),
    };
    let redo = match &ctx.how {
        How::Redo(op) => told(conn, f, &ctx.id, op)?.map(|q| {
            let cause = cause_of(op);
            let view = q.lost.get(&cause).unwrap_or(&q.view).clone();
            let origin = Origin { cause: Some(cause), released: q.released.clone(), ..Origin::default() };
            (Queued { view, ..q }, origin)
        }),
        _ => None,
    };
    let mut queued = pending(conn, f, &ctx.id)?;
    if matches!(ctx.how, How::Withdraw)
        && let Some(last) = queued.last_mut()
    {
        let stay = s.narrow(&ctx.id, &notify::plan(&shown.view, &[], ctx.here, audience), audience);
        let back: Vec<Seen> = stay.iter().filter(|e| !has(&last.q.view, e)).cloned().collect();
        last.q.view.extend(back);
        last.q.view.sort();
        let correction = last.q.cause.is_none() && last.q.notify == Notify::Silent && !last.q.state_only;
        if correction && last.q.view.iter().all(|e| shown.view.contains(e)) && shown.view.iter().all(|e| has(&stay, e))
        {
            // it changes nothing after all (states that joined it are planned anew below)
            conn.execute(
                "UPDATE notification SET cancelled_at = ?2, payload = json_set(payload, '$.undone', json('true'))
                  WHERE id = ?1",
                params![last.id, now],
            )?;
            queued.pop();
        }
    }
    if ctx.set {
        // what was cleared or changed is gone from what waits, even if the same is set again
        for r in &mut queued {
            r.q.states = s.by_rules(&r.q, audience, &ctx.states, &shown.states).1;
        }
    }
    // who and what the follower will have last, as planned, and as they may see it now
    let known = queued.last().map_or(&shown.view, |r| &r.q.view).clone();
    let (base, mut held) = match queued.last() {
        Some(r) => s.by_rules(&r.q, audience, &ctx.states, &shown.states),
        None if matches!(ctx.how, How::Switch(..)) => (shown.view.clone(), shown.states.clone()),
        // a layer taken out just now is news
        None => (s.standing(conn, &ctx.id, &known, audience)?, shown.states.clone()),
    };
    let row = |q: Queued| Row {
        id: chorus_core::id::new_id(now as u64, rand::random()),
        due: i64::MIN,
        accepted_at: now,
        q,
        stored: None,
    };
    let behind = queued.last().map(|r| r.id.clone()).or(shown.revealed_at.map(|at| at.to_string()));
    let quiet = Latest { id: None, occurred_at: now, happened_at: None, tz_offset_min: 0, notify: Notify::Silent };
    let plan = |view: Vec<Seen>, at: &Latest| Queued {
        target_account_id: s.account.clone(),
        follow_id: f.id.clone(),
        view,
        occurred_at: at.occurred_at,
        happened_at: at.happened_at,
        tz_offset_min: at.tz_offset_min,
        notify: at.notify,
        draws: draws(),
        front_id: ctx.id.clone(),
        front_name: ctx.name.clone(),
        before: known.clone(),
        base: behind.clone(),
        ..Queued::default()
    };
    // `at`: a switch with its own time and alert, for this follower; else a correction
    let again = redo.as_ref().map(|(q, _)| Latest {
        happened_at: Some(q.happened()),
        notify: if q.state == QueueState::Pending { q.notify } else { Notify::Silent },
        ..quiet.clone()
    });
    let (placed, at) = match &ctx.how {
        How::Switch(at, _) => (ctx.here, Some(at)),
        How::Placed(placed, at) => (&placed[..], Some(at)),
        _ => (&[][..], again.as_ref()),
    };
    // the whole usual delay from now
    let usual = |draws: Draws| {
        let settle_ms = notify::DEFAULT_SETTLE_MS;
        let at = ScheduleIn {
            occurred_at: now,
            accepted_at: now,
            notify: Notify::Default,
            settle_ms,
            member_extra: &[],
            draws,
        };
        notify::due_at(ceiling, &at)
    };
    // whom of `view` neither this op turned nor what is planned tells ([`waits_on`]); an undo may give back more to who
    // is planned
    let untold_by = |view: &[Seen]| -> Vec<News> {
        let (came, went) = turns(&shown.view, view);
        let own = match &ctx.how {
            How::Switch(_, was) => turns(&notify::plan(&[], &was.there, &was.there, audience), view),
            How::Placed(placed, _) => {
                let placed = notify::plan(&[], placed, placed, audience);
                (placed, went.clone())
            }
            How::Redo(_) => redo.as_ref().map(|(q, _)| turns(&q.before, &q.view)).unwrap_or_default(),
            _ => Default::default(),
        };
        let one = |all: &[Seen], e: &Seen| all.iter().any(|o| same_one(o, e));
        let placed = !origin.instead.is_empty();
        let news = |who: Seen, here: bool, planned: bool| {
            let own = one(if here { &own.0 } else { &own.1 }, &who);
            let planned = planned && !matches!(ctx.how, How::Undo(_));
            (if own { placed } else { !planned }).then_some(News { who, here, placed: own, found: false })
        };
        let came = came.into_iter().filter_map(|e| {
            let planned = one(&known, &e);
            news(e, true, planned)
        });
        let went = went.into_iter().filter_map(|e| {
            let planned = !has(&known, &e);
            news(e, false, planned)
        });
        came.chain(went).collect()
    };
    // Who left, and may not be seen any more, waits for no extra delay that is given back, and nobody waits for them. Who
    // came and may not be seen does wait: allowed again in time, they come when they would have (NOTIFICATIONS §3).
    let given_back = |mut c: Carried| {
        c.went.retain(|e| !s.narrow(&ctx.id, std::slice::from_ref(e), audience).is_empty());
        c
    };
    let corrects = matches!(ctx.how, How::Undo(_) | How::Redo(_) | How::Narrow);
    let mut source = None;
    if !matches!(ctx.how, How::Same) {
        let mut from = known.clone();
        let back: BTreeSet<&Seen> = undone.iter().flat_map(|b| &b.all).collect();
        from.extend(back.into_iter().cloned());
        from.extend(redo.iter().flat_map(|(q, _)| q.view.clone()));
        if corrects {
            // somebody who is shown and in front after all, by whatever op, never left
            from.extend(shown.view.iter().cloned());
        }
        let view = notify::plan(&from, placed, ctx.here, audience);
        let seen = s.narrow(&ctx.id, &view, audience);
        waited.extend(waits_on(conn, f, &ctx.id, untold_by(&view), &origin.instead, now)?);
        waited = waited.into_iter().map(given_back).collect();
        if seen != base && (at.is_some() || queued.is_empty()) {
            let mut q = plan(view, at.unwrap_or(&quiet));
            let from = redo.map(|(_, origin)| origin).or_else(|| at.map(|_| origin.clone()));
            let Origin { cause, also, released, .. } = from.unwrap_or_default();
            (q.cause, q.also, q.released) = (cause, also, released);
            if q.notify == Notify::ExtraDelay {
                (q.came, q.went) = turns(&q.before, &q.view);
            }
            source = at.and_then(|at| at.id.clone());
            if let Some(last) = queued.last() {
                (q.states_due, q.states_at) = (last.q.states_due, last.q.states_at);
            }
            let mut new = row(q);
            let waiting: Vec<Pending> = queued.iter().map(|r| Pending { id: r.id.clone(), due_at: r.due }).collect();
            let (cancel, due) = notify::supersede(ceiling.stacking, &waiting, new.due);
            new.due = due;
            for r in queued.iter().filter(|r| cancel.contains(&r.id)) {
                new.due = new.due.max(new.q.carry(r, &shown.view).unwrap_or(new.due));
            }
            // Somebody the follower was never told of (D-531), and an older change that syncs late tells it: not by its
            // time, which can be before they came (D-549).
            if let How::Switch(_, Was { there, older: true }) = &ctx.how
                && notify::plan(&[], there, there, audience)
                    .iter()
                    .any(|e| has(&seen, e) && !has(&base, e) && !has(&shown.view, e))
            {
                new.due = new.due.max(usual(new.q.draws));
                new.q.corrected(now, new.due);
            }
            new.due = new.due.max(new.q.keep(waited, &shown.view).unwrap_or(new.due));
            for id in &cancel {
                conn.execute(
                    "UPDATE notification SET cancelled_at = ?2, collapsed_into = ?3 WHERE id = ?1",
                    params![id, now, new.id],
                )?;
            }
            queued.retain(|r| !cancel.contains(&r.id));
            queued.push(new);
        } else if let Some((last, earlier)) = queued.split_last_mut() {
            // Who left without a switch was never coming, and who an undo gives back never left.
            // What the follower sees now may not change sooner than this op allows: that is the
            // last row's, from now. Who is shown and never left after all (above) goes in none of the last rows.
            let stay = shown.view.iter().filter(|e| has(&view, e) && !has(&known, e));
            for e in stay.filter(|_| corrects) {
                for r in earlier.iter_mut().rev().take_while(|r| !has(&r.q.view, e)) {
                    r.q.view.push(e.clone());
                    r.q.view.sort();
                }
            }
            // whom the friend sees just before each of them
            let mut sees_then = shown.view.clone();
            for r in earlier.iter_mut() {
                r.q.view.retain(|e| has(&view, e) || !has(&known, e) || has(&shown.view, e));
                for Knew { came, left, place, .. } in &undone {
                    if place.as_ref().is_none_or(|at| *at < (r.due, r.id.clone())) {
                        // (Who is gone all the same goes with the last, and who is there all the same comes with it:
                        // that one's delay may be the longer. So does who is shown, but goes with one before this.)
                        r.q.view.retain(|e| !has(came, e) || has(&sees_then, e));
                        let back = left.iter().filter(|e| has(&shown.view, e));
                        let back: Vec<Seen> = back.filter(|e| !has(&r.q.view, e)).cloned().collect();
                        r.q.view.extend(back);
                        r.q.view.sort();
                    }
                }
                sees_then.clone_from(&r.q.view);
            }
            let sees = earlier.last().map_or(&shown.view, |r| &r.q.view);
            // so may who is as an undone switch had them, by one that had nothing to tell then (D-550); but who may not
            // be seen any more goes without waiting for that
            let went = s.narrow(&ctx.id, &turned.1, audience);
            let anew = untold((&turned.0, &went), &view, sees);
            let gone = base.iter().any(|e| !has(&seen, e) && has(&shown.view, e));
            if anew || gone || seen.iter().any(|e| !has(&base, e) && !has(&shown.view, e)) {
                last.due = last.due.max(usual(last.q.draws));
                last.q.corrected(now, last.due);
            }
            last.q.view = view;
            // an extra delay that somebody the undo gives back had, or whose leave it gives back (D-550), by this undo
            // or by one before it
            if matches!(ctx.how, How::Undo(_)) {
                waited.extend(last.q.handed.iter().filter(|c| c.due > now).cloned().map(given_back));
            }
            waited.retain(|c| c.cause.is_none() || c.cause != last.q.cause);
            last.due = last.due.max(last.q.keep(waited, &shown.view).unwrap_or(last.due));
        }
    }
    // D-138: a state difference is never shown sooner than settle + delay after it happened, even
    // when it joins a reveal already planned (a state that clears on leave can stand for a leave
    // and return the follower is never shown). Someone's state going with them is no difference.
    match queued.last_mut() {
        None => {
            let states = notify::states_in(&ctx.states, &shown.view);
            if states != shown.states {
                let q = plan(shown.view.clone(), &quiet);
                queued.push(row(Queued { states, states_at: Some(now), state_only: true, ..q }));
            }
        }
        Some(last) => {
            let seen = s.narrow(&ctx.id, &last.q.view, audience);
            held = notify::states_in(&held, &seen);
            let changed = notify::states_in(&ctx.states, &seen) != held;
            if changed {
                last.q.states_at = Some(now);
            }
            if changed || last.stored.is_none() {
                last.q.states = notify::states_in(&ctx.states, &last.q.view);
            }
        }
    }
    let mut prev: Option<(Vec<Seen>, i64)> = None;
    for r in &mut queued {
        // (a deleted member may be restored before this is due, so their delay still counts)
        let seen = notify::narrow(&r.q.view, audience);
        let before = prev.as_ref().map_or(&shown.view, |(view, _)| view);
        let was = r.due;
        (r.due, r.q.states_due) = schedule(r, seen.iter().filter(|e| !has(before, e)), audience);
        if let Some((_, due)) = prev {
            r.due = r.due.max(due + 1000);
        }
        prev = Some((seen, r.due));
        // a name once written down stays: a later rename isn't told sooner
        let unnamed = |e: &&Seen| matches!(e, Seen::Subject { subject_id, .. } if !r.q.names.contains_key(subject_id));
        let names = names_for(conn, &s.account, &r.q.view.iter().filter(unnamed).collect::<Vec<_>>())?;
        r.q.names.extend(names);
        for e in r.q.view.iter().filter(|e| !notify::ORIGINAL_LAYERS.contains(&e.level())) {
            if let Some(name) = s.layer_name(e.level()) {
                r.q.layer_names.entry(e.level().to_string()).or_insert_with(|| name.clone());
            }
        }
        let payload = serde_json::to_string(&r.q)?;
        if r.stored.is_none() {
            conn.execute(
                "INSERT INTO notification (id, recipient_account_id, kind, source_op_id, payload, created_at, due_at)
                 VALUES (?1, ?2, 'switch', ?3, ?4, ?5, ?6)",
                params![r.id, f.follower, source, payload, now, r.due],
            )?;
        } else if r.stored.as_ref() != Some(&payload) || r.due != was {
            conn.execute(
                "UPDATE notification SET payload = ?2, due_at = ?3 WHERE id = ?1",
                params![r.id, payload, r.due],
            )?;
        }
    }
    Ok(())
}

/// When a row is due under the rules as they are now, never sooner than it was: `(due, states_due)`.
/// The delay is the owner's: it covers everyone `new` to the follower, whatever they chose to be
/// alerted about.
fn schedule<'a>(r: &mut Row, new: impl Iterator<Item = &'a Seen>, a: &Audience) -> (i64, i64) {
    let extra: Vec<_> = new
        .filter_map(|e| match e {
            Seen::Subject { subject_type: SubjectType::Member, subject_id, .. } => a.member_rules(subject_id).extra,
            _ => None,
        })
        .collect();
    let at = |occurred_at, accepted_at, notify, member_extra, draws| {
        let settle_ms = notify::DEFAULT_SETTLE_MS;
        notify::due_at(a.ceiling, &ScheduleIn { occurred_at, accepted_at, notify, settle_ms, member_extra, draws })
    };
    let states = r.q.states_at.map_or(0, |t| at(t, t, Notify::Default, &[], r.q.draws)).max(r.q.states_due);
    let own = at(r.q.occurred_at, r.accepted_at, r.q.notify, &extra, r.q.draws);
    for c in &mut r.q.carries {
        c.due = c.due.max(at(c.occurred_at, r.accepted_at, c.notify, &extra, c.draws));
    }
    let carried = r.q.carries.iter().map(|c| c.due).max();
    (r.due.max(own).max(carried.unwrap_or(own)).max(states), states)
}

fn level_phrase(q: &Queued, level: &str, n: usize) -> String {
    match (level, n > 1) {
        ("front", false) => "is fronting".into(),
        ("front", true) => "are fronting".into(),
        ("cocon", false) => "is co-conscious".into(),
        ("cocon", true) => "are co-conscious".into(),
        ("present", false) => "is around".into(),
        ("present", true) => "are around".into(),
        (custom, many) => {
            let name = q.layer_names.get(custom).map_or("another layer", String::as_str);
            format!("{} in {name}", if many { "are" } else { "is" })
        }
    }
}

fn join_names(names: &[String]) -> String {
    match names.len() {
        0 => String::new(),
        1 => names[0].clone(),
        n => format!("{} & {}", names[..n - 1].join(", "), names[n - 1]),
    }
}

/// "Kai & June are fronting · Rin left"
fn describe(q: &Queued) -> String {
    let name = |s: &Seen| match s {
        Seen::Subject { subject_id, .. } => {
            q.names.get(subject_id).map(|n| n.0.clone()).unwrap_or_else(|| "Someone".into())
        }
        Seen::Someone { .. } => "Someone".into(),
    };
    let mut parts = Vec::new();
    let mut levels: Vec<&str> = notify::ORIGINAL_LAYERS.to_vec();
    for s in &q.diff_arrived {
        if !levels.contains(&s.level()) {
            levels.push(s.level());
        }
    }
    for level in levels {
        let who: Vec<String> = q.diff_arrived.iter().filter(|s| s.level() == level).map(name).collect();
        if !who.is_empty() {
            parts.push(format!("{} {}", join_names(&who), level_phrase(q, level, who.len())));
        }
    }
    let gone: Vec<String> = q.diff_left.iter().map(name).collect();
    if !gone.is_empty() {
        parts.push(format!("{} left", join_names(&gone)));
    }
    let text = if parts.is_empty() {
        let front: Vec<String> = q.view.iter().filter(|s| s.level() == "front").map(name).collect();
        if front.is_empty() {
            "No one is fronting".into()
        } else {
            format!("{} {}", join_names(&front), level_phrase(q, "front", front.len()))
        }
    } else {
        parts.join(" · ")
    };
    match &q.front_name {
        Some(front) if !q.front_id.is_empty() => format!("{front}: {text}"),
        _ => text,
    }
}

fn sent_today(conn: &Connection, follower: &str, target: &str, now: i64) -> anyhow::Result<u32> {
    Ok(conn.query_row(
        &format!("SELECT COUNT(*) FROM notification WHERE {OF_TARGET_SQL} AND delivered_at > ?3"),
        params![follower, target, now - 86_400_000],
        |r| r.get(0),
    )?)
}

/// The follow a row was queued for while it is active, with its ceiling and buckets.
fn follow_of(conn: &Connection, q: &Queued) -> anyhow::Result<Option<(Follow, Ceiling, BTreeSet<String>)>> {
    let row: Option<(String, String, String, Option<String>)> = conn
        .query_row(
            "SELECT id, follower_account_id, ceiling, prefs FROM follow WHERE id = ?1 AND status = 'active'",
            [&q.follow_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((id, follower, ceiling, prefs)) = row else { return Ok(None) };
    let f =
        Follow { id, follower, ceiling: serde_json::from_str(&ceiling).unwrap_or(json!({})), prefs: json_col(prefs) };
    let (ceiling, buckets) = ceiling_for(conn, &q.target_account_id, &f)?;
    Ok(Some((f, ceiling, buckets)))
}

/// A pending row is done without an alert.
fn close(conn: &Connection, id: &str, q: &mut Queued, now: i64) -> anyhow::Result<()> {
    q.state = QueueState::Revealed;
    conn.execute(
        "UPDATE notification SET cancelled_at = ?2, payload = ?3 WHERE id = ?1",
        params![id, now, serde_json::to_string(q)?],
    )?;
    Ok(())
}

/// Whose switches wait. A row that can't be read, or names something else, names nobody; it is dropped when it is due.
fn accounts_with_waiting(conn: &Connection) -> anyhow::Result<BTreeSet<String>> {
    let mut st = conn.prepare(&format!(
        "SELECT DISTINCT CASE WHEN json_valid(payload) THEN CASE WHEN {PENDING_SQL}
                THEN json_extract(payload, '$.target_account_id') END END AS target FROM notification
         WHERE kind = 'switch' AND delivered_at IS NULL AND cancelled_at IS NULL AND typeof(target) = 'text'"
    ))?;
    let mut rows = st.query([])?;
    let mut accounts = BTreeSet::new();
    while let Some(row) = rows.next()? {
        match row.get_ref(0)? {
            rusqlite::types::ValueRef::Text(bytes) => match std::str::from_utf8(bytes) {
                Ok(target) => {
                    accounts.insert(target.to_string());
                }
                Err(_) => {
                    tracing::warn!(len = bytes.len(), "a waiting switch's target account is not valid UTF-8; skipped");
                }
            },
            other => {
                tracing::warn!(kind = ?other.data_type(), "a waiting switch's target account is not text; skipped");
            }
        }
    }
    Ok(accounts)
}

/// One account's rules, states and past: read once per pass, whoever follows it.
type Rules = Kept<BTreeMap<String, (Sharing, StateCtx, PastFronts)>>;

/// The key of a row that has no id to be held back by.
fn nameless(rowid: i64) -> String {
    format!("row {rowid}")
}

/// SQL for "nor is the row itself held back", with the list in ?2.
pub(crate) const NOT_HELD_SQL: &str = "coalesce(id, '') NOT IN (SELECT value FROM json_each(?2))
    AND 'row ' || rowid NOT IN (SELECT value FROM json_each(?2))";

/// A due row whose own columns can't be read tells nobody anything: it leaves the queue, as one with a payload that
/// can't be read does.
pub(crate) fn drop_unreadable(
    conn: &Connection,
    part: Part,
    rowid: i64,
    holds: &mut Holds,
    now: i64,
) -> anyhow::Result<()> {
    let keys = [nameless(rowid)];
    holds.run(conn, now, &Unit { part, account: "", keys: &keys }, || {
        tracing::warn!(rowid, "a row of the queue can't be read; dropped");
        conn.execute("UPDATE notification SET cancelled_at = ?2 WHERE rowid = ?1", params![rowid, now])?;
        Ok(())
    })?;
    Ok(())
}

/// The payload of a row as it is now, in the unit's own transaction. `None`: it is not due any more. The queue was read
/// before, and a purge commits over a connection of its own.
fn still_due(conn: &Connection, id: &str, now: i64) -> anyhow::Result<Option<String>> {
    Ok(conn
        .prepare_cached(
            "SELECT payload FROM notification
             WHERE id = ?1 AND delivered_at IS NULL AND cancelled_at IS NULL AND due_at <= ?2",
        )?
        .query_row(params![id, now], |r| r.get(0))
        .optional()?)
}

/// The reveals of one front of one account to one follower: they go out in order, so one that is held back
/// holds the ones after it.
fn line_of(follower: &str, q: &Queued) -> String {
    format!("{follower}|{}|{}", q.target_account_id, q.front_id)
}

/// Reveal and deliver the switches due at `now`, each whole or not at all, and put their pushes in `pushes`.
/// Not those of `unrepaired` accounts, nor what `holds` holds back: the query leaves both out, so that they
/// take none of its places.
fn reveal_due(
    conn: &Connection,
    now: i64,
    unrepaired: Vec<String>,
    holds: &mut Holds,
    pushes: &mut Vec<crate::push::Outbound>,
) -> anyhow::Result<usize> {
    let mut held = holds.keys(Part::Switches, now);
    held.extend(unrepaired);
    // (a row that can't be read names no account and no line)
    let but = if held.is_empty() {
        String::new()
    } else {
        format!(
            "AND {NOT_HELD_SQL}
             AND CASE WHEN json_valid(payload) THEN
                   coalesce(json_extract(payload, '$.target_account_id'), '') NOT IN (SELECT value FROM json_each(?2))
                   AND recipient_account_id || '|' || coalesce(json_extract(payload, '$.target_account_id'), '') || '|'
                     || coalesce(json_extract(payload, '$.front_id'), '') NOT IN (SELECT value FROM json_each(?2))
                 ELSE 1 END"
        )
    };
    let mut st = conn.prepare_cached(&format!(
        "SELECT rowid, id, recipient_account_id, payload, due_at FROM notification
         WHERE kind = 'switch' AND delivered_at IS NULL AND cancelled_at IS NULL AND due_at <= ?1 {but}
         ORDER BY due_at, id LIMIT 500"
    ))?;
    type Due = (String, String, rusqlite::Result<String>, i64);
    let row = |r: &rusqlite::Row<'_>| Ok((r.get(1)?, r.get(2)?, r.get(3), r.get(4)?));
    let read = |r: &rusqlite::Row<'_>| Ok((r.get(0)?, row(r)));
    let rows: Vec<(i64, rusqlite::Result<Due>)> = if held.is_empty() {
        st.query_map([now], read)?.collect::<Result<_, _>>()?
    } else {
        st.query_map(params![now, serde_json::to_string(&held)?], read)?.collect::<Result<_, _>>()?
    };
    let n = rows.len();
    let mut rules = Rules::default();
    let mut digests: BTreeMap<(String, String), Vec<(String, String)>> = BTreeMap::new();
    for (rowid, row) in rows {
        let Ok((id, follower, payload, due_at)) = row else {
            drop_unreadable(conn, Part::Switches, rowid, holds, now)?;
            continue;
        };
        let payload = match payload {
            Ok(payload) => payload,
            Err(err) => {
                let unit = Unit { part: Part::Switches, account: &follower, keys: std::slice::from_ref(&id) };
                holds.run(conn, now, &unit, || Err::<(), _>(err.into()))?;
                continue;
            }
        };
        let Ok(q) = serde_json::from_str::<Queued>(&payload) else {
            let unit = Unit { part: Part::Switches, account: &follower, keys: std::slice::from_ref(&id) };
            holds.run(conn, now, &unit, || cancel(conn, &id, now))?;
            continue;
        };
        let account = q.target_account_id.clone();
        let keys = [line_of(&follower, &q), account.clone()];
        if holds.holds(Part::Switches, &keys, now) {
            continue; // one before it failed in this pass
        }
        // how late the tick is picking this one up (metrics.rs)
        crate::metrics::get().notify_lag.observe(((now - due_at).max(0) as u64) * 1000);
        let [line, _] = keys;
        if q.state == QueueState::Digest {
            digests.entry((follower, account)).or_default().push((id, line));
            continue;
        }
        let unit = Unit { part: Part::Switches, account: &account, keys: &[line] };
        let work = || match still_due(conn, &id, now)? {
            Some(now_there) if now_there == payload => handle(conn, &id, &follower, q, &mut rules, now),
            Some(changed) => handle(conn, &id, &follower, serde_json::from_str(&changed)?, &mut rules, now),
            None => Ok(Vec::new()),
        };
        pushes.extend(holds.run(conn, now, &unit, work)?.into_iter().flatten());
    }
    // §2.11: everything due for one (follower, account) digest goes out as one summary
    for ((follower, account), items) in digests {
        // (each line once: a failure of the summary is one failure of each)
        let (ids, lines): (Vec<String>, BTreeSet<String>) = items.into_iter().unzip();
        let keys: Vec<String> = lines.into_iter().collect();
        let unit = Unit { part: Part::Switches, account: &account, keys: &keys };
        pushes.extend(holds.run(conn, now, &unit, || summarize(conn, &follower, &ids, now))?.into_iter().flatten());
    }
    Ok(n)
}

fn cancel(conn: &Connection, id: &str, now: i64) -> anyhow::Result<()> {
    conn.execute("UPDATE notification SET cancelled_at = ?2 WHERE id = ?1", params![id, now])?;
    Ok(())
}

/// The follow a due row reaches its follower by, with what it lets them see. `None`: the row is dropped silently, as the
/// follow ended (or was never accepted) since it was queued, or the grant of its front was revoked (D-084).
fn reach(
    conn: &Connection,
    id: &str,
    q: &Queued,
    now: i64,
) -> anyhow::Result<Option<(Follow, Ceiling, BTreeSet<String>)>> {
    let by = follow_of(conn, q)?.filter(|(_, c, _)| q.front_id.is_empty() || c.fronts.contains(&q.front_id));
    if by.is_none() {
        cancel(conn, id, now)?;
    }
    Ok(by)
}

/// Send the rows `ids` as one summary, in the first one's row.
fn summarize(
    conn: &Connection,
    follower: &str,
    ids: &[String],
    now: i64,
) -> anyhow::Result<Vec<crate::push::Outbound>> {
    let mut items: Vec<(String, Queued)> = Vec::new();
    for id in ids {
        let Some(payload) = still_due(conn, id, now)? else { continue };
        let q: Queued = serde_json::from_str(&payload)?;
        if reach(conn, id, &q, now)?.is_some() {
            items.push((id.clone(), q));
        }
    }
    let (Some((first_id, _)), Some((_, head))) = (items.first(), items.last()) else { return Ok(Vec::new()) };
    let first_id = first_id.clone();
    let mut summary = head.clone();

    for (id, _) in &items[1..] {
        conn.execute(
            "UPDATE notification SET cancelled_at = ?2, collapsed_into = ?3 WHERE id = ?1",
            params![id, now, first_id],
        )?;
    }
    deliver(conn, &first_id, follower, &mut summary, Some(&mut items), now)
}

/// Everything one due row asks for: its reveal, and its alert, now or later.
fn handle(
    conn: &Connection,
    id: &str,
    follower: &str,
    mut q: Queued,
    rules: &mut Rules,
    now: i64,
) -> anyhow::Result<Vec<crate::push::Outbound>> {
    let Some((Follow { prefs, .. }, ceiling, buckets)) = reach(conn, id, &q, now)? else { return Ok(Vec::new()) };
    if q.state == QueueState::Pending {
        // §5: the follower view changes here and only here
        let target = q.target_account_id.clone();
        let rules = rules.get(conn)?;
        if !rules.contains_key(&target) {
            let load = || Ok((Sharing::load(conn, &target)?, StateCtx::load(conn, &target)?, PastFronts::default()));
            rules.insert(target.clone(), load().map_err(crate::holds::of_account)?);
        }
        let (s, member_states, past) = rules.get_mut(&target).expect("loaded above");
        let audience = s.audience(&ceiling, &buckets);
        let live = if q.states.is_empty() {
            States::new()
        } else {
            let viewer = crate::profiles::Viewer::of(conn, follower, &target)?;
            member_states.visible(conn, s, &q.front_id, &viewer, &ceiling)?
        };
        let before = revealed(conn, follower, &target, &q.front_id)?;
        (q.view, q.states) = s.seen_now(conn, &q, &audience, &live, &before, past)?;
        if s.published.is_some() && !q.front_id.is_empty() {
            // Astra H2 / Opus L1: always re-source the front name from the current safe
            // publication fold at delivery so a restored rename cannot leak via queued text.
            q.front_name = s.safe_front_name(&q.front_id);
        }
        if q.view == before.view && q.states == before.states {
            // switched back, or everything new in it is hidden now: nothing to tell, nor that
            // something waited
            close(conn, id, &mut q, now)?;
            return Ok(Vec::new());
        }
        let shown: Vec<Shown> = q
            .view
            .iter()
            .map(|s| -> anyhow::Result<Shown> {
                let (name, color, glyph) = match s {
                    Seen::Subject { subject_id, .. } => {
                        q.names.get(subject_id).cloned().unwrap_or(("Someone".into(), None, None))
                    }
                    Seen::Someone { .. } => ("Someone".into(), None, None),
                };
                let avatar_blob = match s {
                    Seen::Subject { subject_type: SubjectType::Member, subject_id, .. } => conn
                        .query_row("SELECT avatar_blob FROM member WHERE id = ?1", [subject_id], |r| {
                            r.get::<_, Option<String>>(0)
                        })
                        .optional()?
                        .flatten(),
                    _ => None,
                };
                let state = match s {
                    Seen::Subject { subject_type: SubjectType::Member, subject_id, .. } => {
                        q.states.get(subject_id).cloned()
                    }
                    _ => None,
                };
                Ok(Shown { seen: s.clone(), name, color, glyph, avatar_blob, state })
            })
            .collect::<anyhow::Result<_>>()?;
        if q.view == before.view {
            // D-138: only states changed. The entries change; the time shown, the history log
            // and the inbox don't.
            conn.execute(
                "UPDATE follower_front_view SET entries = ?4, revealed_at = ?5
                 WHERE follower_account_id = ?1 AND target_account_id = ?2 AND front_id = ?3",
                params![follower, q.target_account_id, q.front_id, serde_json::to_string(&shown)?, now],
            )?;
            (q.state_only, q.revealed_at) = (true, Some(now));
            close(conn, id, &mut q, now)?;
            return Ok(Vec::new());
        }
        if q.state_only && q.notify == Notify::Silent {
            q.occurred_at = now; // someone was hidden meanwhile: when a state changed says nothing of that
        }
        q.revealed_at = Some(now);
        // the alert: what is new to the follower, less what they don't want to hear about
        let groups = groups(conn, &target)?;
        let diff = notify::diff(&before.view, &q.view, &audience, &prefs, &groups);
        (q.diff_arrived, q.diff_left) = (diff.arrived, diff.left);
        q.diff_left.retain(|e| !matches!(e, Seen::Subject { subject_id, .. } if s.absent.contains(subject_id)));
        for (id, name) in before.names {
            q.names.entry(id).or_insert(name);
        }
        let (at, tz_offset_min, _) = q.says();
        let shown_since = notify::displayed(at, now, ceiling.time, tz_offset_min, before.since, q.draws.jitter);
        conn.execute(
            "INSERT INTO follower_front_view
               (follower_account_id, target_account_id, front_id, front_name, entries, displayed_since, revealed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (follower_account_id, target_account_id, front_id)
             DO UPDATE SET front_name = excluded.front_name, entries = excluded.entries,
               displayed_since = excluded.displayed_since, revealed_at = excluded.revealed_at",
            params![
                follower,
                q.target_account_id,
                q.front_id,
                q.front_name,
                serde_json::to_string(&shown)?,
                shown_since.at,
                now
            ],
        )?;
        // …and the history/stats log grows here and only here (§5 rule 4); avatars stay out,
        // since blob access follows the *current* view
        // and states (D-138) stay out too: history is who was shown, not how they were
        let logged: Vec<Shown> = shown.iter().cloned().map(|s| Shown { avatar_blob: None, state: None, ..s }).collect();
        conn.execute(
            "INSERT INTO follower_front_log (follower_account_id, target_account_id, front_id, revealed_at, displayed, entries)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                follower,
                q.target_account_id,
                q.front_id,
                now,
                serde_json::to_string(&shown_since)?,
                serde_json::to_string(&logged)?
            ],
        )?;
        q.displayed = Some(shown_since);
        q.text = Some(describe(&q));
    }
    // Route using current time, preferences/mutes, and committed daily count (keeping any prior reveal and displayed time).
    let (_, tz_offset_min, alert) = q.says();
    let diff_empty = q.diff_arrived.is_empty() && q.diff_left.is_empty();
    let route = notify::route(&RouteIn {
        due_at: now,
        notify: alert,
        diff_empty,
        sent_today: sent_today(conn, follower, &q.target_account_id, now)?,
        tz_offset_min,
        // one stable spread per (follower, account), so a day's items share one digest
        digest_draw: digest_draw(follower, &q.target_account_id),
        ceiling: &ceiling,
        prefs: &prefs,
    });
    match route {
        Route::Deliver { at } if at <= now => return deliver(conn, id, follower, &mut q, None, now),
        Route::Deliver { at } => hold(conn, id, &mut q, QueueState::Held, at)?,
        Route::Digest { at } => hold(conn, id, &mut q, QueueState::Digest, at)?,
        Route::RevealOnly => close(conn, id, &mut q, now)?,
    }
    Ok(Vec::new())
}

fn digest_draw(follower: &str, target: &str) -> u64 {
    use sha2::Digest as _;
    let h = sha2::Sha256::digest(format!("digest|{follower}|{target}").as_bytes());
    u64::from_be_bytes(h[..8].try_into().unwrap_or_default())
}

/// "Kai (morning) · June & Rin (evening)": who arrived, with the fuzzed part of day.
fn digest_text(items: &[(String, Queued)]) -> String {
    let parts: Vec<String> = items
        .iter()
        .filter_map(|(_, q)| {
            let who: Vec<String> = q
                .diff_arrived
                .iter()
                .filter(|s| s.level() == "front")
                .map(|s| match s {
                    Seen::Subject { subject_id, .. } => {
                        q.names.get(subject_id).map(|n| n.0.clone()).unwrap_or_else(|| "Someone".into())
                    }
                    Seen::Someone { .. } => "Someone".into(),
                })
                .collect();
            if who.is_empty() {
                return None;
            }
            let when = q.displayed.and_then(|d| d.part).map(|p| match p {
                notify::PartOfDay::Night => "night",
                notify::PartOfDay::Morning => "morning",
                notify::PartOfDay::Afternoon => "afternoon",
                notify::PartOfDay::Evening => "evening",
            });
            Some(match when {
                Some(w) => format!("{} ({w})", join_names(&who)),
                None => join_names(&who),
            })
        })
        .collect();
    if parts.is_empty() { "Switches today".into() } else { parts.join(" · ") }
}

fn hold(conn: &Connection, id: &str, q: &mut Queued, state: QueueState, at: i64) -> anyhow::Result<()> {
    q.state = state;
    conn.execute(
        "UPDATE notification SET due_at = ?2, payload = ?3 WHERE id = ?1",
        params![id, at, serde_json::to_string(q)?],
    )?;
    Ok(())
}

fn deliver(
    conn: &Connection,
    id: &str,
    follower: &str,
    q: &mut Queued,
    digest: Option<&mut [(String, Queued)]>,
    now: i64,
) -> anyhow::Result<Vec<crate::push::Outbound>> {
    // D-567: route and diff are final. Only the rendered text survives this substitution.
    let shared = crate::remap::share::names(conn, follower, &q.target_account_id)?;
    let relabel = |item: &mut Queued| {
        let mut changed = false;
        for seen in item.diff_arrived.iter().chain(&item.diff_left).chain(&item.view) {
            if let Seen::Subject { subject_type: SubjectType::Member, subject_id, .. } = seen
                && let Some(name) = shared.get(subject_id).filter(|n| n.fronts)
                && let Some(recorded) = item.names.get_mut(subject_id)
            {
                recorded.0.clone_from(&name.name);
                changed = true;
            }
        }
        changed
    };
    if let Some(items) = digest {
        for (_, item) in &mut *items {
            relabel(item);
        }
        q.text = Some(digest_text(items));
    } else if !shared.is_empty() {
        let mut copy = q.clone();
        if relabel(&mut copy) {
            q.text = Some(describe(&copy));
        }
    }
    q.state = QueueState::Delivered;
    let at = q.displayed.and_then(|d| d.at);
    conn.execute(
        "UPDATE notification SET delivered_at = ?2, displayed_time = ?3, payload = ?4 WHERE id = ?1",
        params![id, now, at, serde_json::to_string(q)?],
    )?;
    // the push carries exactly what the inbox shows: already filtered and fuzzed
    let title: Option<String> = conn
        .query_row("SELECT COALESCE(display_name, handle) FROM account WHERE id = ?1", [&q.target_account_id], |r| {
            r.get(0)
        })
        .optional()?
        .flatten();
    let payload = json!({
        "t": "switch",
        "id": id,
        "account_id": q.target_account_id,
        "title": title.unwrap_or_else(|| "Chorus".into()),
        "text": q.text,
        "time": precision_of(&q.displayed),
    });
    crate::push::prepare(conn, follower, &payload)
}

// ─── reads for the follower (API.md §3) ─────────────────────────────────────

fn precision_of(d: &Option<notify::Displayed>) -> Value {
    d.map(|d| json!({"at": d.at, "precision": d.precision, "part": d.part}))
        .unwrap_or(json!({"at": null, "precision": Precision::None}))
}

/// Delivered notifications for `follower`, newest first: switches of accounts they follow, and
/// activity (mentions, DMs, replies) from shared spaces.
pub fn list(conn: &Connection, follower: &str, limit: i64) -> anyhow::Result<Value> {
    list_for(conn, follower, None, 0, limit)
}

/// [`list`] as one device asks for it: only what was delivered after `after`, and without the
/// pings its own writes caused (the push skips that device too). Phones without push poll this.
pub fn list_for(
    conn: &Connection,
    follower: &str,
    device: Option<&str>,
    after: i64,
    limit: i64,
) -> anyhow::Result<Value> {
    let mut items = switch_items(conn, follower, after, limit)?;
    let mut st = conn.prepare_cached(
        "SELECT id, kind, payload, delivered_at FROM notification
         WHERE recipient_account_id = ?1 AND kind IN ('mention', 'dm', 'reply', 'message', 'member_dm', 'own_switch', 'export_ready', 'post', 'post_reply', 'poll_nudge', 'alert_request', 'alert_accepted', 'handover') AND delivered_at > ?3
         ORDER BY delivered_at DESC, id DESC LIMIT ?2",
    )?;
    let rows = st.query_map(params![follower, limit, after], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?))
    })?;
    for r in rows {
        let (id, kind, payload, delivered) = r?;
        let p: Value = serde_json::from_str(&payload).unwrap_or(json!({}));
        if device.is_some() && p["from_device"].as_str() == device {
            continue;
        }
        // its message or post gone for this reader: not listed while so (D-149)
        if !source_available(conn, follower, &kind, &p)? {
            continue;
        }
        let mut item = json!({
            "id": id, "kind": kind, "title": p["title"], "text": p["text"],
            "channel_id": p["channel_id"], "message_id": p["message_id"], "scope": p["scope"], "reply_as": p["reply_as"],
            "time": {"at": delivered, "precision": "exact"}, "delivered_at": delivered,
        });
        if !p["chat"].is_null() {
            item["chat"] = p["chat"].clone();
        }
        if !p["sender"].is_null() {
            item["sender"] = p["sender"].clone();
        }
        // post alerts (D-106): the post, or whose alerts were asked for or granted
        for key in ["post_id", "parent_id", "member_id", "account_id"] {
            if !p[key].is_null() {
                item[key] = p[key].clone();
            }
        }
        items.push(item);
    }
    items.sort_by_key(|i| std::cmp::Reverse(i["delivered_at"].as_i64().unwrap_or(0)));
    items.truncate(limit as usize);
    Ok(json!({"items": items}))
}

/// Whether a delivered notification's source can still be read by its recipient (D-149): the
/// message (REST read rule, `access::read::readable_by`) for chat kinds and a chat poll's nudge, the
/// post (`post_alerts::post_readable`) for post alerts, reply pings and a post poll's nudge.
/// Kinds without a source (alert requests, export and own-switch notices) always are.
fn source_available(conn: &Connection, recipient: &str, kind: &str, p: &Value) -> anyhow::Result<bool> {
    if !matches!(
        kind,
        "mention" | "dm" | "reply" | "message" | "member_dm" | "post" | "post_reply" | "poll_nudge" | "handover"
    ) {
        return Ok(true);
    }
    if let Some(message) = p["message_id"].as_str() {
        return Ok(crate::access::read::readable_by(conn, recipient, message)?);
    }
    if let Some(post) = p["post_id"].as_str() {
        return crate::post_alerts::post_readable(conn, recipient, post);
    }
    Ok(true)
}

fn switch_items(conn: &Connection, follower: &str, after: i64, limit: i64) -> anyhow::Result<Vec<Value>> {
    let mut st = conn.prepare_cached(
        "SELECT n.id, n.payload, n.delivered_at, a.id, a.handle, a.display_name FROM notification n
         JOIN account a ON a.id = CASE WHEN json_valid(n.payload) THEN json_extract(n.payload, '$.target_account_id') END
         WHERE n.recipient_account_id = ?1 AND n.kind = 'switch' AND n.delivered_at > ?3
         ORDER BY n.delivered_at DESC, n.id DESC LIMIT ?2",
    )?;
    let rows = st.query_map(params![follower, limit, after], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
        ))
    })?;
    let mut items = Vec::new();
    for r in rows {
        let (id, payload, delivered, aid, handle, display) = r?;
        let Ok(q) = serde_json::from_str::<Queued>(&payload) else { continue };
        items.push(json!({
            "id": id,
            "kind": "switch",
            "text": q.text,
            "time": precision_of(&q.displayed),
            "delivered_at": delivered,
            "account": {"id": aid, "handle": handle, "display_name": display},
        }));
    }
    Ok(items)
}

/// What `follower` may see of `target` right now (only what has been revealed).
pub fn follower_view(conn: &Connection, follower: &str, target: &str) -> anyhow::Result<Option<Value>> {
    follower_view_at(conn, follower, target, crate::now_ms())
}

/// What the follower behind `follow_id` sees of `target` right now (Figma F7.9 "What they see right
/// now"): the very view they read, for the account they follow. `None` unless it is an active
/// follow of `target`; the follower's own prefs never come into it.
pub fn view_of_follower(conn: &Connection, target: &str, follow_id: &str) -> anyhow::Result<Option<Value>> {
    let follower: Option<String> = conn
        .query_row(
            "SELECT follower_account_id FROM follow WHERE id = ?1 AND target_account_id = ?2 AND status = 'active'",
            params![follow_id, target],
            |r| r.get(0),
        )
        .optional()?;
    match follower {
        Some(f) => follower_view(conn, &f, target),
        None => Ok(None),
    }
}

/// [`follower_view`] at a given time (stats count whole days before `now`).
pub fn follower_view_at(conn: &Connection, follower: &str, target: &str, now: i64) -> anyhow::Result<Option<Value>> {
    let active: bool = conn
        .query_row(
            "SELECT 1 FROM follow WHERE follower_account_id = ?1 AND target_account_id = ?2 AND status = 'active'",
            params![follower, target],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !active {
        return Ok(None);
    }
    let row: Option<(String, Option<i64>, i64)> = conn
        .query_row(
            "SELECT entries, displayed_since, revealed_at FROM follower_front_view
             WHERE follower_account_id = ?1 AND target_account_id = ?2 AND front_id = ''",
            params![follower, target],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    // how precise `since` is (the ceiling's time rule), so clients can say "around" or "this evening"
    let follow: Option<(String, String)> = conn
        .query_row(
            "SELECT id, ceiling FROM follow WHERE follower_account_id = ?1 AND target_account_id = ?2 AND status = 'active'",
            params![follower, target],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (time, history, stats, granted) = match follow {
        Some((id, ceiling)) => {
            let f = Follow {
                id,
                follower: follower.into(),
                ceiling: serde_json::from_str(&ceiling).unwrap_or(json!({})),
                prefs: Prefs::default(),
            };
            let (c, _) = ceiling_for(conn, target, &f)?;
            if !c.share_current_front {
                return Ok(Some(json!({"entries": [], "since": null, "revealed_at": null, "shared": false})));
            }
            (serde_json::to_value(c.time)?, c.share_history, c.share_stats, c.fronts)
        }
        None => (json!({"mode": "hidden"}), false, false, Vec::new()),
    };
    let mut shared = crate::remap::share::names(conn, follower, target)?;
    shared.retain(|_, label| label.fronts);
    let present = |entries: &str| {
        let mut entries: Vec<Shown> = serde_json::from_str(entries).unwrap_or_default();
        for e in &mut entries {
            e.relabel(&shared);
        }
        entries
    };
    let mut v = match row {
        Some((entries, since, revealed_at)) => {
            let entries = present(&entries);
            json!({"entries": entries, "since": since, "revealed_at": revealed_at, "time": time})
        }
        None => json!({"entries": [], "since": null, "revealed_at": null, "time": time}),
    };
    // granted additional fronts (D-084): only what was revealed, under the name it was revealed
    // with; history and statistics stay Body's
    if !granted.is_empty() {
        let mut st = conn.prepare_cached(
            "SELECT front_id, front_name, entries, displayed_since, revealed_at FROM follower_front_view
             WHERE follower_account_id = ?1 AND target_account_id = ?2 AND front_id <> ''
               AND front_id IN (SELECT value FROM json_each(?3)) ORDER BY front_name, front_id",
        )?;
        let rows = st.query_map(params![follower, target, serde_json::to_string(&granted)?], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })?;
        let mut fronts = Vec::new();
        for r in rows {
            let (id, name, entries, since, revealed_at) = r?;
            let entries = present(&entries);
            fronts
                .push(json!({"id": id, "name": name, "entries": entries, "since": since, "revealed_at": revealed_at}));
        }
        v["fronts"] = Value::Array(fronts);
    }
    if history || stats {
        let log = revealed_log(conn, follower, target)?;
        if history {
            v["history"] = history_of(&log, &shared);
        }
        if stats {
            v["stats"] = stats_of(&log, now, &shared);
        }
    }
    Ok(Some(v))
}

/// The front states revealed to `follower` about `target`, ordered by their shown start: (shown
/// start, members shown fronting). This is what a shared feed's `fronting:` may use for a reader
/// (D-069): exactly what their notifications showed, at the (delayed, fuzzed) times shown, and
/// nothing while the follow isn't active or its ceiling hides the current front. A state whose
/// time was hidden counts from when it was revealed. "Someone" entries name nobody.
pub fn revealed_fronts(
    conn: &Connection,
    follower: &str,
    target: &str,
) -> anyhow::Result<Vec<(i64, BTreeSet<String>)>> {
    let follow: Option<(String, String)> = conn
        .query_row(
            "SELECT id, ceiling FROM follow WHERE follower_account_id = ?1 AND target_account_id = ?2 AND status = 'active'",
            params![follower, target],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((id, ceiling)) = follow else { return Ok(Vec::new()) };
    let f = Follow {
        id,
        follower: follower.into(),
        ceiling: serde_json::from_str(&ceiling).unwrap_or(json!({})),
        prefs: Prefs::default(),
    };
    if !ceiling_for(conn, target, &f)?.0.share_current_front {
        return Ok(Vec::new());
    }
    let mut st = conn.prepare_cached(
        "SELECT revealed_at, displayed, entries FROM follower_front_log
         WHERE follower_account_id = ?1 AND target_account_id = ?2 AND front_id = '' ORDER BY revealed_at, rowid",
    )?;
    let rows = st.query_map(params![follower, target], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
    })?;
    let mut out = Vec::new();
    for r in rows {
        let (revealed_at, displayed, entries) = r?;
        let (Ok(displayed), Ok(entries)) =
            (serde_json::from_str::<notify::Displayed>(&displayed), serde_json::from_str::<Vec<Shown>>(&entries))
        else {
            continue;
        };
        let fronting = entries
            .into_iter()
            .filter_map(|e| match e.seen {
                Seen::Subject { subject_type: SubjectType::Member, subject_id, level, .. } if level == "front" => {
                    Some(subject_id)
                }
                _ => None,
            })
            .collect();
        out.push((displayed.at.unwrap_or(revealed_at), fronting));
    }
    // stable: equal starts keep reveal order, so the later reveal wins
    out.sort_by_key(|(at, _)| *at);
    Ok(out)
}

/// One revealed state: its (fuzzed) start and who was shown.
struct Logged {
    displayed: notify::Displayed,
    entries: Vec<Shown>,
}

/// How far back follower history and stats go.
const HISTORY_DAYS: i64 = 30;
const HISTORY_ITEMS: usize = 50;

fn revealed_log(conn: &Connection, follower: &str, target: &str) -> anyhow::Result<Vec<Logged>> {
    let mut st = conn.prepare_cached(
        "SELECT displayed, entries FROM follower_front_log
         WHERE follower_account_id = ?1 AND target_account_id = ?2 AND front_id = ''
           AND revealed_at >= (SELECT max(revealed_at) FROM follower_front_log
                               WHERE follower_account_id = ?1 AND target_account_id = ?2 AND front_id = '') - ?3
         ORDER BY revealed_at, rowid",
    )?;
    let rows = st.query_map(params![follower, target, HISTORY_DAYS * 86_400_000], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut out = Vec::new();
    for r in rows {
        let (displayed, entries) = r?;
        let (Ok(displayed), Ok(entries)) = (serde_json::from_str(&displayed), serde_json::from_str(&entries)) else {
            continue;
        };
        out.push(Logged { displayed, entries });
    }
    Ok(out)
}

fn history_entries(entries: &[Shown], shared: &SharedNames) -> Vec<Value> {
    entries
        .iter()
        .cloned()
        .map(|mut e| {
            e.relabel(shared);
            json!({"name": e.name, "color": e.color, "glyph": e.glyph, "seen": e.seen})
        })
        .collect()
}

/// Newest first; consecutive reveals that show the same people are one item.
fn history_of(log: &[Logged], shared: &SharedNames) -> Value {
    let mut items: Vec<Value> = Vec::new();
    let mut last: Option<Vec<String>> = None;
    for l in log {
        let key: Vec<String> = l.entries.iter().map(|e| e.name.clone()).collect();
        if last.as_ref() == Some(&key) {
            continue;
        }
        items.push(json!({"entries": history_entries(&l.entries, shared), "time": precision_of(&Some(l.displayed))}));
        last = Some(key);
    }
    items.reverse();
    items.truncate(HISTORY_ITEMS);
    Value::Array(items)
}

/// Share of revealed front time per name over the log window, rounded to 5 %, from the fuzzed
/// times. Whole days only: each state counts until the next revealed one, and nothing counts past
/// the start of today (UTC), so the numbers move at a reveal or at midnight and never at a switch.
fn stats_of(log: &[Logged], now: i64, shared: &SharedNames) -> Value {
    let today = now - now.rem_euclid(86_400_000);
    let mut spans: BTreeMap<String, i64> = BTreeMap::new();
    // None also counts as a contributor: a state or group with the same label prevents substitution.
    let mut sources: BTreeMap<&str, BTreeSet<Option<&str>>> = BTreeMap::new();
    let mut total = 0;
    for (i, l) in log.iter().enumerate() {
        let Some(start) = l.displayed.at else { continue };
        let end = log.get(i + 1).and_then(|n| n.displayed.at).unwrap_or(today).min(today);
        let d = (end - start).max(0);
        let front: Vec<&Shown> = l.entries.iter().filter(|e| e.seen.level() == "front").collect();
        if d == 0 || front.is_empty() {
            continue;
        }
        total += d;
        for e in front {
            *spans.entry(e.name.clone()).or_default() += d;
            if !shared.is_empty() {
                sources.entry(&e.name).or_default().insert(e.member_id());
            }
        }
    }
    if total == 0 {
        return json!({"days": HISTORY_DAYS, "members": []});
    }
    let mut members: Vec<(String, i64)> =
        spans.into_iter().map(|(n, d)| (n, ((d as f64 / total as f64 * 20.0).round() as i64) * 5)).collect();
    members.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    for (name, _) in &mut members {
        if let Some(ids) = sources.get(name.as_str())
            && ids.len() == 1
            && let Some(Some(id)) = ids.first()
            && let Some(label) = shared.get(*id)
        {
            name.clone_from(&label.name);
        }
    }
    json!({"days": HISTORY_DAYS, "members": members.iter().map(|(n, p)| json!({"name": n, "share_pct": p})).collect::<Vec<_>>()})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stored payloads keep their string states: each name round-trips, and [`PENDING_SQL`]
    /// compares against the name `Pending` is stored under.
    #[test]
    fn queue_states_are_stored_under_their_old_names() {
        let all = [
            (QueueState::Pending, "pending"),
            (QueueState::Held, "held"),
            (QueueState::Digest, "digest"),
            (QueueState::Delivered, "delivered"),
            (QueueState::Revealed, "revealed"),
        ];
        for (state, name) in all {
            assert_eq!(serde_json::to_value(state).unwrap(), json!(name));
            assert_eq!(serde_json::from_value::<QueueState>(json!(name)).unwrap(), state);
        }
        assert!(
            PENDING_SQL
                .ends_with(&format!("'{}'", serde_json::to_value(QueueState::Pending).unwrap().as_str().unwrap()))
        );
        assert!(serde_json::from_value::<QueueState>(json!("later")).is_err());
    }
}
