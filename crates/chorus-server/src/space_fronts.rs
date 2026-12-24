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
//!   ([`process_due`]): settle (15 s) + the space's own delay (`fronts_delay_min`, default 15;
//!   drawn between it and 1.5 times it) + a member's extra delay, counted from when the server
//!   accepted the change, never from an earlier (offline) switch time. A newer change replaces
//!   what is pending and is due from its own acceptance, so nothing shows before its delay. As long as
//!   somebody who waits is still news, it is due no sooner than they were, unless it was sent with `now`
//!   (D-550): it drops an extra delay that waits, never the space's own.
//! - **Who:** `GET /spaces/{id}/fronts` shows a sharing account to present members of the space
//!   only, while the sharer is still in it and still sharing. Switching it off, leaving or being
//!   removed deletes the view at once; switching it on again starts from a fresh reveal.

use std::collections::BTreeSet;

use chorus_core::front::Notify;
use chorus_core::front_history::{Action, Change, Event};
use chorus_core::notify::{self, Audience, DelayRange, Draws, ScheduleIn, Seen};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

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

/// When a change that the server took in at `now` may show: the space's whole delay later.
fn reveal_at(ceiling: &notify::Ceiling, delay_min: i64, how: Notify, member_extra: &[DelayRange], now: i64) -> i64 {
    let mut c = ceiling.clone();
    c.delay = DelayRange { min_s: delay_min * 60, max_s: delay_min * 90 };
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

/// A switch as it was sent: its `notify`, and when it happened.
pub type Sent = (Notify, i64);

/// What a front op says of itself; `None`: it is no switch. The redo of one sent with an extra delay asks for that
/// again, as it does for friends; the redo of a `now` pulls nothing forward.
pub fn sent(conn: &Connection, account: &str, op: &chorus_core::op::Op) -> anyhow::Result<Option<Sent>> {
    let Some(event) = Event::from_op(account, op).ok().flatten() else { return Ok(None) };
    if let Action::Change(Change::Unretract { target_op_id }) = &event.action {
        let Some(target) = crate::oplog::by_id(conn, target_op_id)? else { return Ok(None) };
        let target = Event::from_op(account, &target).ok().flatten();
        return Ok(target.as_ref().and_then(switched).filter(|(how, _)| *how == Notify::ExtraDelay));
    }
    Ok(switched(&event))
}

fn switched(event: &Event) -> Option<Sent> {
    match event.action {
        Action::Change(Change::Switch { notify, .. } | Change::Add { notify, .. } | Change::Remove { notify, .. }) => {
            Some((notify, event.occurred_at))
        }
        _ => None,
    }
}

/// Of held switches let in together: the extra delay of any, else the newest one's word.
pub fn released(causes: &[crate::held::ReleasedCause]) -> Option<Sent> {
    causes.iter().map(|c| (c.notify, c.occurred_at)).max_by_key(|(how, at)| (*how == Notify::ExtraDelay, *at))
}

/// Does this switch override what waits (D-550)? One sent with `now` does, unless something newer happened: an
/// older one that syncs late pulls nothing forward (D-549).
fn overrides(conn: &Connection, account: &str, sent: Option<Sent>) -> anyhow::Result<bool> {
    let Some((Notify::Now, at)) = sent else { return Ok(false) };
    Ok(conn
        .prepare_cached(
            "SELECT NOT EXISTS(SELECT 1 FROM op WHERE scope = 'account:' || ?1 AND status = 'applied'
               AND kind GLOB 'front.*' AND coalesce(occurred_at, device_at) > ?2
               AND coalesce(json_extract(payload, '$.effective_at'), occurred_at) > ?2)",
        )?
        .query_row(params![account, at], |r| r.get(0))?)
}

/// Something about `account`'s front, its sharing policy or its spaces changed (inside the ingest
/// transaction, live ingest only): views of spaces it no longer shares with are withdrawn at once,
/// and each space it shares with gets a pending reveal if what it may see changed. `sent`: the switch
/// that did it, if one did.
pub fn on_change(conn: &Connection, account: &str, sent: Option<Sent>, now: i64) -> anyhow::Result<()> {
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
        let row: Option<(Option<String>, Option<String>, Option<i64>)> = conn
            .prepare_cached(
                "SELECT entries, pending, due_at FROM space_front_view WHERE space_id = ?1 AND account_id = ?2",
            )?
            .query_row(params![space, account], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let (entries, pending, was_due) =
            row.map(|(e, p, due)| (parse(e), parse(p), due)).unwrap_or((None, None, None));
        let (shown_seen, pending_seen) = (entries.as_deref().map(seen_in), pending.as_deref().map(seen_in));
        if pending_seen.as_ref().or(shown_seen.as_ref()) == Some(&view) {
            continue; // nothing new to tell
        }
        if pending.is_some() && shown_seen.as_ref() == Some(&view) {
            // back to what the space already knows: drop what was pending
            conn.execute(
                "UPDATE space_front_view SET pending = NULL, due_at = NULL WHERE space_id = ?1 AND account_id = ?2",
                params![space, account],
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
        let how = if matches!(sent, Some((Notify::ExtraDelay, _))) { Notify::ExtraDelay } else { Notify::Default };
        let mut due = reveal_at(&ceiling, delay_min, how, &member_extra, now);
        if let (Some(waiting), Some(was)) = (&pending_seen, was_due.filter(|was| *was > due))
            && crate::notifier::outlasts(waiting, &view, shown_seen.as_deref().unwrap_or_default())
            && !overrides(conn, account, sent)?
        {
            due = was; // D-550
        }
        let pending = serde_json::to_string(&shown(conn, account, &view)?)?;
        conn.execute(
            "INSERT INTO space_front_view(space_id, account_id, pending, due_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(space_id, account_id) DO UPDATE SET pending = excluded.pending, due_at = excluded.due_at",
            params![space, account, pending, due],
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

/// Reveal what is due (from the notifier loop): the shown entries change here and nowhere else.
/// Re-checks pending entries against the current held publication fold when active (Astra H1).
pub fn process_due(conn: &Connection, now: i64) -> anyhow::Result<usize> {
    let mut st = conn.prepare_cached(
        "SELECT space_id, account_id, entries, pending, due_at FROM space_front_view
         WHERE due_at IS NOT NULL AND due_at <= ?1",
    )?;
    // space, account, shown entries, pending entries, due
    type Due = (String, String, Option<String>, Option<String>, i64);
    let rows: Vec<Due> = st
        .query_map([now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
        .collect::<Result<_, _>>()?;
    if rows.is_empty() {
        return Ok(0);
    }
    let mut safe_views: std::collections::BTreeMap<String, Option<Vec<Seen>>> = std::collections::BTreeMap::new();
    let mut revealed = 0usize;
    for (space_id, account_id, entries_raw, pending_raw, due_at) in rows {
        if !safe_views.contains_key(&account_id) {
            let safe = if crate::held::load_ledger(conn, &account_id)?.is_some() {
                Some(view_now(conn, &account_id)?.0)
            } else {
                None
            };
            safe_views.insert(account_id.clone(), safe);
        }
        if let Some(safe) = safe_views.get(&account_id).and_then(Option::as_ref) {
            let pend = parse(pending_raw).unwrap_or_default();
            let narrowed = intersect_shown_with_safe(&pend, safe);
            let existing = parse(entries_raw);
            let narrowed_seen = seen_in(&narrowed);
            let existing_seen = existing.as_deref().map(seen_in);
            if existing_seen.as_ref() == Some(&narrowed_seen) || (existing.is_none() && narrowed.is_empty()) {
                conn.execute(
                    "UPDATE space_front_view SET pending = NULL, due_at = NULL WHERE space_id = ?1 AND account_id = ?2",
                    params![space_id, account_id],
                )?;
            } else {
                conn.execute(
                    "UPDATE space_front_view SET entries = ?3, revealed_at = ?4, pending = NULL, due_at = NULL
                     WHERE space_id = ?1 AND account_id = ?2",
                    params![space_id, account_id, serde_json::to_string(&narrowed)?, due_at],
                )?;
                revealed += 1;
            }
        } else {
            conn.execute(
                "UPDATE space_front_view SET entries = pending, revealed_at = due_at, pending = NULL, due_at = NULL
                 WHERE space_id = ?1 AND account_id = ?2",
                params![space_id, account_id],
            )?;
            revealed += 1;
        }
    }
    Ok(revealed)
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
        .map(|(account, entries)| {
            let entries: Vec<Value> = serde_json::from_str::<Vec<Shown>>(&entries)
                .unwrap_or_default()
                .into_iter()
                .map(|s| {
                    let mut e = serde_json::to_value(&s.seen).unwrap_or(Value::Null);
                    e["name"] = json!(s.name);
                    e["color"] = json!(s.color);
                    e["glyph"] = json!(s.glyph);
                    e
                })
                .collect();
            json!({"account_id": account, "entries": entries})
        })
        .collect();
    Ok(json!({"items": items}))
}
