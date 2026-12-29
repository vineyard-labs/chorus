//! Polls on the server (D-081, D-086, docs/POLLS.md). A vote is checked against its parent's
//! audience and poll (`access::write::poll`); after each vote (or a change to the parent) the server appends a
//! counts-only tally op in the parent's scope. Nothing here ever puts a voter into a tally.

use std::collections::HashMap;

use chorus_core::op::Op;
use chorus_core::poll::{self, Poll};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

/// A poll's parent and where its totals are published.
pub(crate) struct Parent {
    pub(crate) poll: Poll,
    /// When it stopped taking votes, if it has a closing time or was closed early (D-136).
    pub(crate) closed_at: Option<i64>,
    pub(crate) author: String,
    /// `Some(channel)` for a message (tally in the space), `None` for a post (tally in the author's account).
    pub(crate) channel: Option<String>,
    pub(crate) scope: String,
}

/// Which parent table(s) a poll op may resolve against: `post.poll_close` searches ONLY posts,
/// `message.poll_close` searches ONLY messages, and `poll.vote` / `poll.nudge` / `recount` search
/// either (Wave 11 Opus p5 M1).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PollParentKind {
    Any,
    Message,
    Post,
}

pub(crate) fn parent(conn: &Connection, id: &str, kind: PollParentKind) -> anyhow::Result<Option<Parent>> {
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

/// Whether `account` may read the poll's parent now, and so vote and nudge on it (the same rule as reading it,
/// `access::read::channel_visible` for the author's own messages too).
pub(crate) fn can_read(conn: &Connection, account: &str, id: &str, parent: &Parent) -> anyhow::Result<bool> {
    readable(conn, account, id, parent.channel.is_some())
}

/// Whether `account` may read message (`is_message`) or post `id` now, poll or not.
///
/// For a message written by `account` itself, the author is exempt from the message's own audience
/// and the join-history floor, never from root `view` and the thread chain (review r3 high 2;
/// Wave 11 Hydrogen Finding 4): a member who lost `view` on the channel cannot read it here either.
pub(crate) fn readable(conn: &Connection, account: &str, id: &str, is_message: bool) -> anyhow::Result<bool> {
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

pub(crate) fn closed(parent: &Parent, now: i64) -> bool {
    parent.closed_at.is_some_and(|t| now >= t)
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
