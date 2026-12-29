//! What a live `poll.vote`, `poll.nudge` or early close is refused or held for (D-081, D-136, `docs/ACCESS.md` §2.3):
//! the poll's audience first, so nothing else is told of one the author can't read, then the poll. [`denied`] is asked
//! by [`super::judge`], live only (§2.2): a restored one was judged when first written, so a poll closed since, a member
//! archived since or a poll its author can no longer read must not refuse it (round 9, review r8 high 1). The poll itself
//! is `crate::polls`'s.

use chorus_core::op::Op;
use chorus_core::poll;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use super::denial::{LiveSite, UNKNOWN_PARENT, WriteDenial};
use super::target;
use crate::polls::{self, Parent, PollParentKind};

/// Why `author` may not vote, nudge or close as `o` says, at `now`; `None`: it may, or `o` is none of these.
pub fn denied(conn: &Connection, author: &str, o: &Op, now: i64) -> anyhow::Result<Option<WriteDenial>> {
    let why = match o.kind.as_str() {
        // a vote must be one of the author's members, on a poll its account can read (D-081)
        "poll.vote" => vote_denied(conn, author, o, now)?,
        "message.poll_close" => close_denied(conn, author, o, PollParentKind::Message)?,
        "post.poll_close" => close_denied(conn, author, o, PollParentKind::Post)?,
        "poll.nudge" => return nudge_denied(conn, author, o, now),
        _ => None,
    };
    Ok(why.and_then(|(why, early)| answer(LiveSite::PollVote, why, early)))
}

/// §2.3: a poll the server hasn't seen yet holds (`early`: the device sends the op again later); every other poll refusal
/// is this rule's (G6 to G8).
fn answer(site: LiveSite, why: String, early: bool) -> Option<WriteDenial> {
    if early {
        WriteDenial::hold(false, UNKNOWN_PARENT, why, 30_000)
    } else {
        Some(WriteDenial::live(site, "forbidden", why))
    }
}

/// Why a live `poll.vote` from `author` is refused, if it is. `Err` with `retry` for a parent the
/// server hasn't seen yet: the device sends it again later. A vote that reaches the server at or
/// after the poll's close is refused, even one held for its parent (D-136).
fn vote_denied(conn: &Connection, author: &str, o: &Op, now: i64) -> anyhow::Result<Option<(String, bool)>> {
    let member = o.payload.get("member_id").and_then(Value::as_str).unwrap_or_default();
    let owned: bool = conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM member WHERE id = ?1 AND account_id = ?2 AND deleted_at IS NULL)")?
        .query_row(params![member, author], |r| r.get(0))?;
    if !owned {
        return Ok(Some(("a vote must be cast as one of your own members".into(), false)));
    }
    let id = o.entity().unwrap_or_default();
    let Some(parent) = polls::parent(conn, id, PollParentKind::Any)? else {
        let (why, early) = missing_parent_reason(conn, author, id, PollParentKind::Any)?;
        return Ok(Some((why.into(), early)));
    };
    if !polls::can_read(conn, author, id, &parent)? {
        return Ok(Some(unreadable(&parent, author)));
    }
    if polls::closed(&parent, now) {
        return Ok(Some(("this poll has closed".into(), false)));
    }
    let choices = poll::choices(o.payload.get("choices").unwrap_or(&Value::Null)).unwrap_or_default();
    Ok(poll::check_vote(&parent.poll, &choices).err().map(|why| (why.to_string(), false)))
}

/// Why a live early close (`message.poll_close` / `post.poll_close`) is refused: only the
/// parent's author account closes it, in the parent's scope (D-136). `retry` for a parent the
/// server hasn't seen yet.
fn close_denied(
    conn: &Connection,
    author: &str,
    o: &Op,
    kind: PollParentKind,
) -> anyhow::Result<Option<(String, bool)>> {
    let id = o.entity().unwrap_or_default();
    let Some(parent) = polls::parent(conn, id, kind)? else {
        let (why, early) = missing_parent_reason(conn, author, id, kind)?;
        return Ok(Some((why.into(), early)));
    };
    // Readability first (round 7; the same rule vote and nudge use): a poll the caller cannot read
    // answers as an unknown one, so authorship is never an existence oracle (`ACCESS.md` §2.3).
    if !polls::can_read(conn, author, id, &parent)? {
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

/// Why a live `poll.nudge` is refused (D-136): it names our own live members, on an open poll our account can read, each
/// not nudged here in the last 4 hours and within the account's hourly cap. The two limits say when to come back. A
/// member who has voted isn't refused: the nudge just doesn't ring for them (`activity.rs`).
fn nudge_denied(conn: &Connection, author: &str, o: &Op, now: i64) -> anyhow::Result<Option<WriteDenial>> {
    let refuse = |why: &str| Some(WriteDenial::live(LiveSite::PollNudge, "forbidden", why));
    let later = |code: &'static str, why: &str, wait: i64| WriteDenial::hold(false, code, why, wait);
    let id = o.entity().unwrap_or_default();
    let Some(parent) = polls::parent(conn, id, PollParentKind::Any)? else {
        let (why, early) = missing_parent_reason(conn, author, id, PollParentKind::Any)?;
        return Ok(answer(LiveSite::PollNudge, why.into(), early));
    };
    if !polls::can_read(conn, author, id, &parent)? {
        let (why, early) = unreadable(&parent, author);
        return Ok(answer(LiveSite::PollNudge, why, early));
    }
    if polls::closed(&parent, now) {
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

/// Why `polls::parent(conn, id, kind)` returned `None`: permanent `"no such poll"` when a message or post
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
/// `target::erased_*_told` alone (its author only, as for every other write; review r2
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
        if polls::readable(conn, author, id, is_message)? {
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
        PollParentKind::Any => target::erased_target_told(conn, author, id)?,
        PollParentKind::Message => target::erased_message_told(conn, author, id)?,
        PollParentKind::Post => target::erased_post_told(conn, author, id)?,
    };
    if erased == Some(true) {
        return Ok(("that poll was erased", false));
    }
    Ok(("that poll isn't here yet", true))
}
