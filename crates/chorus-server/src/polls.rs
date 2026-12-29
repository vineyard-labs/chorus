//! Polls on the server (D-081, D-086, docs/POLLS.md). A vote is checked against its parent's
//! audience and poll; after each vote (or a change to the parent) the server appends a
//! counts-only tally op in the parent's scope. Nothing here ever puts a voter into a tally.

use std::collections::HashMap;

use chorus_core::op::Op;
use chorus_core::poll::{self, Poll};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::access::write::WriteDenial;

/// A poll's parent and where its totals are published.
struct Parent {
    poll: Poll,
    /// When it stopped taking votes, if it has a closing time or was closed early (D-136).
    closed_at: Option<i64>,
    author: String,
    /// `Some(channel)` for a message (tally in the space), `None` for a post (tally in the author's account).
    channel: Option<String>,
    scope: String,
}

/// Which parent table(s) a poll op may resolve against: `post.poll_close` searches ONLY posts,
/// `message.poll_close` searches ONLY messages, and `poll.vote` / `poll.nudge` / `recount` search
/// either (Wave 11 Opus p5 M1).
#[derive(Clone, Copy, PartialEq, Eq)]
enum PollParentKind {
    Any,
    Message,
    Post,
}

fn parent(conn: &Connection, id: &str, kind: PollParentKind) -> anyhow::Result<Option<Parent>> {
    let early = || -> anyhow::Result<Option<i64>> {
        Ok(conn
            .prepare_cached("SELECT closed_at FROM poll_close WHERE poll_id = ?1")?
            .query_row([id], |r| r.get(0))
            .optional()?)
    };
    if kind != PollParentKind::Post {
        // A damaged parent channel (no space, or a row G0 refuses) is no poll at all: the answer is the
        // unknown-poll hold, never a decode error on the NULL `space_id` (1a review r4 high 6).
        let message: Option<(String, String, String, String)> = conn
            .prepare_cached(&format!(
                "SELECT m.poll, m.account_id, m.channel_id, c.space_id FROM message m JOIN channel c ON c.id = m.channel_id
                 WHERE m.id = ?1 AND m.poll IS NOT NULL AND c.space_id IS NOT NULL AND c.space_id <> ''
                   AND {}",
                crate::access::item::message_row_shape_sql("m")
            ))?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .optional()?;
        if let Some((def, author, channel, space)) = message {
            let Some(poll) = definition(&def) else { return Ok(None) };
            let closed_at = poll::closed_at(&poll, early()?);
            return Ok(Some(Parent {
                poll,
                closed_at,
                author,
                channel: Some(channel),
                scope: format!("space:{space}"),
            }));
        }
    }
    if kind != PollParentKind::Message {
        let post: Option<(String, String)> = conn
            .prepare_cached("SELECT poll, account_id FROM post WHERE id = ?1 AND poll IS NOT NULL")?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        if let Some((def, author)) = post {
            let Some(poll) = definition(&def) else { return Ok(None) };
            let scope = format!("account:{author}");
            let closed_at = poll::closed_at(&poll, early()?);
            return Ok(Some(Parent { poll, closed_at, author, channel: None, scope }));
        }
    }
    Ok(None)
}

fn definition(stored: &str) -> Option<Poll> {
    poll::definition(&serde_json::from_str::<Value>(stored).ok()?)
}

/// Whether `account` may read the poll's parent now (the same rule as reading it).
fn can_read(conn: &Connection, account: &str, id: &str, parent: &Parent) -> anyhow::Result<bool> {
    readable(conn, account, id, parent.channel.is_some())
}

/// Whether `account` may read message (`is_message`) or post `id` now, poll or not.
///
/// For a message written by `account` itself, the author is exempt from the message's own audience
/// and the join-history floor, never from root `view` and the thread chain (review r3 high 2;
/// Wave 11 Hydrogen Finding 4): a member who lost `view` on the channel cannot read it here either.
fn readable(conn: &Connection, account: &str, id: &str, is_message: bool) -> anyhow::Result<bool> {
    if is_message {
        // the REST device rule itself (`access::read`), never a copy of it (Astra A-4); on top of it,
        // an author's own message needs root `view` and the chain too (ACCESS-1a r12 #4, Wave 11
        // Hydrogen F4), where REST still keeps D-453's own-row reading until slice 1c
        let row: Option<(String, Option<String>)> = conn
            .prepare_cached(&format!(
                "SELECT m.channel_id, m.account_id FROM message m JOIN channel c ON c.id = m.channel_id
                   WHERE m.id = ?1 AND {}",
                crate::access::read::device_message_sql("?2")
            ))?
            .query_row(params![id, account], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        return match row {
            Some((channel, Some(owner))) if owner == account => {
                Ok(crate::access::read::channel_visible(conn, account, &channel)?)
            }
            Some(_) => Ok(true),
            None => Ok(false),
        };
    }
    let sql = format!(
        "SELECT EXISTS(SELECT 1 FROM post p WHERE p.id = ?1 AND p.deleted_at IS NULL AND {})",
        crate::posts::readable_sql("?2")
    );
    Ok(conn.prepare_cached(&sql)?.query_row(params![id, account], |r| r.get(0))?)
}

/// Whether `account` may vote or nudge on the poll now: delegates directly to [`can_read`] /
/// [`readable`], which enforces `access::read::channel_visible` for the author's own messages too.
fn can_act(conn: &Connection, account: &str, id: &str, parent: &Parent) -> anyhow::Result<bool> {
    can_read(conn, account, id, parent)
}

/// A poll the caller cannot read answers as an unknown one (`ACCESS.md` §2.3: `poll.*` is
/// `account:`-scoped, so the never-seen answer is the unknown-poll hold for anyone; review r2
/// finding 2). Only its author, who lost `view` on a channel-backed message poll, is refused with
/// the permission text (D-453); an author's own soft-deleted post has no channel and returns the
/// same retryable hold as the reference (Wave 11 Opus p5 M2).
fn unreadable(parent: &Parent, author: &str) -> (String, bool) {
    if parent.author == author && parent.channel.is_some() {
        ("you don't have the view permission in this channel".into(), false)
    } else {
        ("that poll isn't here yet".into(), true)
    }
}

fn closed(parent: &Parent, now: i64) -> bool {
    parent.closed_at.is_some_and(|t| now >= t)
}

/// Why `parent(conn, id, kind)` returned `None`: permanent `"no such poll"` when a message or post
/// of the expected `kind` that the caller can read has no poll, permanent
/// `"you don't have the view permission in this channel"` when it is the caller's own message in a
/// healthy channel they can no longer view (G2 before G8, matching [`unreadable`] and the
/// reference), permanent `"that poll was erased"` when its creating op of the expected `kind` was
/// purged and `author` may be told (D-443, round 6 finding 3), or retryable
/// `"that poll isn't here yet"` otherwise: a target that has not arrived yet, a wrong-kind target
/// (e.g., `post.poll_close` naming a message id, Wave 11 Opus p5 M1), and, the same answer, any
/// row another caller cannot read (`ACCESS.md` §2.3; review r2 finding 4). `poll.*` is
/// `account:`-scoped, so a stranger can send it: a permanent refusal for a row it cannot read
/// would tell it the id is a message or post somewhere. Who is told a poll was erased is
/// `access::write::target::erased_*_told` alone (its author only, as for every other write; review r2
/// finding 5), so the text is not an existence or author oracle.
fn missing_parent_reason(
    conn: &Connection,
    author: &str,
    id: &str,
    kind: PollParentKind,
) -> anyhow::Result<(&'static str, bool)> {
    // a damaged message row is no row at all (D-446 G0; review r3 high 6)
    let row: Option<(bool, Option<String>)> = match kind {
        PollParentKind::Any => conn
            .prepare_cached(&format!(
                "SELECT 1, m.account_id FROM message m WHERE m.id = ?1 AND {}
                 UNION ALL
                 SELECT 0, p.account_id FROM post p WHERE p.id = ?1
                 LIMIT 1",
                crate::access::item::message_row_shape_sql("m")
            ))?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?,
        PollParentKind::Message => conn
            .prepare_cached(&format!(
                "SELECT 1, m.account_id FROM message m WHERE m.id = ?1 AND {} LIMIT 1",
                crate::access::item::message_row_shape_sql("m")
            ))?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?,
        PollParentKind::Post => conn
            .prepare_cached("SELECT 0, p.account_id FROM post p WHERE p.id = ?1 LIMIT 1")?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?,
    };
    if let Some((is_message, row_author)) = row {
        if readable(conn, author, id, is_message)? {
            return Ok(("no such poll", false));
        }
        if is_message && row_author.as_deref() == Some(author) {
            // A damaged parent channel (NULL/missing space_id, review r4 high 6) fails closed as
            // unknown via the D-443 channel/space choke points; a healthy channel the author can no
            // longer view answers with G2's `view` refusal before G8's `"no such poll"`.
            let channel: Option<String> = conn
                .prepare_cached(&format!("SELECT {}", crate::access::chain::message_channel_sql("?1")))?
                .query_row([id], |r| r.get(0))
                .optional()?
                .flatten();
            if let Some(cid) = channel.filter(|s| !s.is_empty())
                && crate::access::chain::channel_space(conn, &cid)?.is_some()
            {
                return Ok(("you don't have the view permission in this channel", false));
            }
        }
        return Ok(("that poll isn't here yet", true));
    }
    let erased = match kind {
        PollParentKind::Any => crate::access::write::target::erased_target_told(conn, author, id)?,
        PollParentKind::Message => crate::access::write::target::erased_message_told(conn, author, id)?,
        PollParentKind::Post => crate::access::write::target::erased_post_told(conn, author, id)?,
    };
    if erased == Some(true) {
        return Ok(("that poll was erased", false));
    }
    Ok(("that poll isn't here yet", true))
}

/// Why a live `poll.vote` from `author` is refused, if it is. `Err` with `retry` for a parent the
/// server hasn't seen yet: the device sends it again later. A vote that reaches the server at or
/// after the poll's close is refused, even one held for its parent (D-136).
pub fn vote_denied(conn: &Connection, author: &str, o: &Op, now: i64) -> anyhow::Result<Option<(String, bool)>> {
    if o.kind != "poll.vote" {
        return Ok(None);
    }
    let member = o.payload.get("member_id").and_then(Value::as_str).unwrap_or_default();
    let owned: bool = conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM member WHERE id = ?1 AND account_id = ?2 AND deleted_at IS NULL)")?
        .query_row(params![member, author], |r| r.get(0))?;
    if !owned {
        return Ok(Some(("a vote must be cast as one of your own members".into(), false)));
    }
    let id = o.entity().unwrap_or_default();
    let Some(parent) = parent(conn, id, PollParentKind::Any)? else {
        let (why, early) = missing_parent_reason(conn, author, id, PollParentKind::Any)?;
        return Ok(Some((why.into(), early)));
    };
    if !can_act(conn, author, id, &parent)? {
        return Ok(Some(unreadable(&parent, author)));
    }
    if closed(&parent, now) {
        return Ok(Some(("this poll has closed".into(), false)));
    }
    let choices = poll::choices(o.payload.get("choices").unwrap_or(&Value::Null)).unwrap_or_default();
    Ok(poll::check_vote(&parent.poll, &choices).err().map(|why| (why.to_string(), false)))
}

/// Why a live early close (`message.poll_close` / `post.poll_close`) is refused: only the
/// parent's author account closes it, in the parent's scope (D-136). `retry` for a parent the
/// server hasn't seen yet.
pub fn close_denied(conn: &Connection, author: &str, o: &Op) -> anyhow::Result<Option<(String, bool)>> {
    let kind = match o.kind.as_str() {
        "message.poll_close" => PollParentKind::Message,
        "post.poll_close" => PollParentKind::Post,
        _ => return Ok(None),
    };
    let id = o.entity().unwrap_or_default();
    let Some(parent) = parent(conn, id, kind)? else {
        let (why, early) = missing_parent_reason(conn, author, id, kind)?;
        return Ok(Some((why.into(), early)));
    };
    // Readability first (round 7; the same rule vote and nudge use): a poll the caller cannot read
    // answers as an unknown one, so authorship is never an existence oracle (`ACCESS.md` §2.3).
    if !can_act(conn, author, id, &parent)? {
        return Ok(Some(unreadable(&parent, author)));
    }
    if parent.author != author {
        return Ok(Some(("only the poll's author can close it".into(), false)));
    }
    let channel = o.payload.get("channel_id").and_then(Value::as_str);
    if parent.scope != o.scope || (parent.channel.is_some() && parent.channel.as_deref() != channel) {
        return Ok(Some(("a poll closes where it was posted".into(), false)));
    }
    Ok(None)
}

/// Why a live `poll.nudge` is refused (D-136): it names our own live members, on an open poll our
/// account can read, each not nudged here in the last 4 hours and within the account's hourly cap.
/// The two limits say when to come back. A member who has voted isn't refused: the nudge just
/// doesn't ring for them (`activity.rs`). Its `unknown_parent` hold goes through
/// [`crate::access::write::WriteDenial::hold`] and its permanent refusals through
/// [`crate::access::write::WriteDenial::live_if`] (`ACCESS.md` §2.2, site `PollNudge`), which read the mode:
/// a restored nudge was judged when first written, so a poll closed since, a member archived since
/// or a poll its author can no longer read must not refuse it (round 9, review r8 high 1).
pub fn nudge_denied(
    conn: &Connection,
    author: &str,
    o: &Op,
    now: i64,
    preserved: bool,
) -> anyhow::Result<Option<WriteDenial>> {
    if o.kind != "poll.nudge" {
        return Ok(None);
    }
    let refuse =
        |why: &str| WriteDenial::live_if(preserved, crate::access::write::LiveSite::PollNudge, "forbidden", why);
    let later = |code: &'static str, why: &str, wait: i64| WriteDenial::hold(preserved, code, why, wait);
    let id = o.entity().unwrap_or_default();
    let Some(parent) = parent(conn, id, PollParentKind::Any)? else {
        return Ok(match missing_parent_reason(conn, author, id, PollParentKind::Any)? {
            (why, true) => later(crate::access::write::UNKNOWN_PARENT, why, 30_000),
            (why, false) => refuse(why),
        });
    };
    if !can_act(conn, author, id, &parent)? {
        return Ok(match unreadable(&parent, author) {
            (why, true) => later(crate::access::write::UNKNOWN_PARENT, &why, 30_000),
            (why, false) => refuse(&why),
        });
    }
    if closed(&parent, now) {
        return Ok(refuse("this poll has closed"));
    }
    let members = poll::nudged(o.payload.get("member_ids").unwrap_or(&Value::Null)).unwrap_or_default();
    let by = o.payload.get("by_member_id").and_then(Value::as_str);
    let mut own = conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM member WHERE id = ?1 AND account_id = ?2 AND deleted_at IS NULL AND archived_at IS NULL)",
    )?;
    for member in members.iter().map(String::as_str).chain(by) {
        if !own.query_row(params![member, author], |r| r.get::<_, bool>(0))? {
            return Ok(refuse("a nudge is from and to your own members"));
        }
    }
    let mut last = conn
        .prepare_cached("SELECT nudged_at FROM poll_nudge WHERE poll_id = ?1 AND account_id = ?2 AND member_id = ?3")?;
    let mut wait = 0;
    for member in &members {
        let at: Option<i64> = last.query_row(params![id, author, member], |r| r.get(0)).optional()?;
        wait = at.map_or(wait, |t| wait.max(t + poll::NUDGE_COOLDOWN_MS - now));
    }
    if wait > 0 {
        return Ok(later("nudge_cooldown", "already nudged a little while ago", wait));
    }
    const HOUR: i64 = 3_600_000;
    let recent: Vec<i64> = conn
        .prepare_cached("SELECT nudged_at FROM poll_nudge WHERE account_id = ?1 AND nudged_at > ?2 ORDER BY nudged_at")?
        .query_map(params![author, now - HOUR], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    // one nudge never names more than the cap, so `over` is at most `recent.len()`
    let over = (recent.len() + members.len()).saturating_sub(poll::NUDGES_PER_HOUR);
    if over > 0 {
        // when enough of the hour's nudges have aged out for this one to fit
        return Ok(later("rate_limited", "too many nudges this hour", recent[over - 1] + HOUR - now));
    }
    Ok(None)
}

/// After a live op is accepted: recompute and publish the totals it may have changed. Once a
/// poll has closed its last tally is final (D-136); the close itself publishes one last count.
pub fn after_op(conn: &Connection, o: &Op, now: i64) -> anyhow::Result<Option<Op>> {
    let id = match o.kind.as_str() {
        "poll.vote" | "message.delete" | "message.restore" | "post.delete" | "post.restore" | "post.set_visibility" => {
            o.entity().unwrap_or_default()
        }
        "message.poll_close" | "post.poll_close" => return recount(conn, o.entity().unwrap_or_default(), now, true),
        _ => return Ok(None),
    };
    publish(conn, id, now)
}

/// Append a tally op for `id` when its totals differ from the latest one published, unless the
/// poll has closed.
pub fn publish(conn: &Connection, id: &str, now: i64) -> anyhow::Result<Option<Op>> {
    recount(conn, id, now, false)
}

fn recount(conn: &Connection, id: &str, now: i64, closing: bool) -> anyhow::Result<Option<Op>> {
    let Some(parent) = parent(conn, id, PollParentKind::Any)? else { return Ok(None) };
    if !closing && closed(&parent, now) {
        return Ok(None);
    }
    let votes: Vec<(String, String)> = conn
        .prepare_cached("SELECT account_id, choices FROM poll_vote WHERE poll_id = ?1")?
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    // only votes whose account can still read the parent count
    let mut readable = HashMap::new();
    let mut counted = Vec::with_capacity(votes.len());
    for (account, choices) in votes {
        let ok = match readable.get(&account) {
            Some(ok) => *ok,
            None => *readable.entry(account.clone()).or_insert(can_read(conn, &account, id, &parent)?),
        };
        if ok && let Some(c) = serde_json::from_str::<Value>(&choices).ok().as_ref().and_then(poll::choices) {
            counted.push(c);
        }
    }
    let tally = poll::tally(&parent.poll, counted.iter().map(Vec::as_slice));
    let payload = poll::tally_payload(&tally, parent.channel.as_deref());
    let latest: Option<(String, i64)> = conn
        .prepare_cached("SELECT counts, voters FROM poll_tally WHERE poll_id = ?1")?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    if let Some((counts, voters)) = latest
        && serde_json::from_str::<Value>(&counts).ok().as_ref() == payload.get("counts")
        && Some(voters as u64) == payload["voters"].as_u64()
    {
        return Ok(None);
    }
    let kind = if parent.channel.is_some() { "message.poll_tally" } else { "post.poll_tally" };
    Ok(Some(crate::ingest::poll_tally(conn, &parent.author, kind, &parent.scope, id, payload, now)?))
}
