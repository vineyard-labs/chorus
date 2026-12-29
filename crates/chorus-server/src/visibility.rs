//! The write side of chat visibility: may an author act on, or refer to, a message, a channel or a
//! post (`related_write_allowed`, `write_target_visible`, `erased_target_told`). Slice 1b's last
//! stage folds this file into `access::write::judge` (`docs/ACCESS.md` §4.1); every read question
//! is `crate::access::read`'s.

use chorus_core::op::Op;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::access::chain::{message_account_sql, message_channel_sql, message_erased, message_known_sql};
use crate::access::item::{message_history_sql, message_own_or_public_sql};
use crate::access::read::{channel_visible, sync_visible_channel_expr_sql};

/// May `account` see the message `id` (row or D-463 tombstone) as a write's target (`ACCESS.md`
/// §2.9, G2-G4; the one answer `perms::target_hold` asks): its own or public, inside its history
/// window, in a channel whose recorded root it may `view` with the whole ancestry visible. With
/// `fetch` (a new thread's parent) the message itself must also be live (not soft-deleted). A
/// closed chat passes here either way: its state is G6's to judge (`access::state::of`).
pub fn write_target_visible(conn: &Connection, account: &str, id: &str, fetch: bool) -> rusqlite::Result<bool> {
    let sql = format!(
        "SELECT {} AND {} AND {} AND {}",
        message_own_or_public_sql("?2", "?1"),
        message_history_sql("?2", "?1"),
        sync_visible_channel_expr_sql("?2", &message_channel_sql("?1"), None),
        if fetch {
            "NOT EXISTS (SELECT 1 FROM message vm_d WHERE vm_d.id = ?1 AND vm_d.deleted_at IS NOT NULL)"
        } else {
            "1"
        },
    );
    conn.prepare_cached(&sql)?.query_row(params![id, account], |r| r.get::<_, Option<bool>>(0)).map(|v| v == Some(true))
}

/// Whether `author` may read post `id`: `Some(true)` yes, `Some(false)` the post exists and it may
/// not, `None` the server has no such post (an honest reference still on its way, or a fresh id).
/// The two failures answer alike (`ACCESS.md` §2.3): a post reference takes the account-scoped
/// `unknown_parent` hold, so an offline quote, repost, highlight or reaction can wait for its
/// target instead of being refused, and a hidden post cannot be told from one the log never saw
/// (round 7; before this, a hidden reference was refused "that item is private" while a fresh id
/// passed). A deleted post reads as unreadable, which the hold also covers.
fn post_readable(conn: &Connection, author: &str, id: &str) -> rusqlite::Result<Option<bool>> {
    let readable = crate::posts::readable_sql("?2");
    let sql = format!("SELECT p.deleted_at IS NULL AND {readable} FROM post p WHERE p.id=?1");
    conn.query_row(&sql, params![id, author], |r| r.get::<_, bool>(0)).optional()
}

/// Walk every ancestor channel/message of `channel_id` via [`crate::access::chain::walk`], verifying
/// audience (`stored_public`) and join history (`message_history_sql`) at every ancestor message,
/// matching `access::chain::chain_admits`. An unprojected starting channel or a broken/erased public
/// post-join chain passes here so `perms::write_decision` applies root `view` first and then
/// `forbidden` / D-271 `chat_read_only`. So does a thread whose parent message is in another space (damage; D-480): the
/// history of that other space is not asked, because its chat is never this thread's root and the chain is refused.
pub(crate) fn channel_accessible(conn: &Connection, author: &str, channel_id: &str) -> rusqlite::Result<bool> {
    let outcome = crate::access::chain::walk(conn, channel_id)?;
    let hist_sql = format!("SELECT {}", crate::access::item::message_history_sql("?2", "?1"));
    // the hop that left the space is the one before the channel the walk stopped at
    let foreign = match &outcome {
        crate::access::chain::WalkOutcome::CrossSpace { hops } => hops.len().checked_sub(2),
        _ => None,
    };
    for (i, step) in outcome.hops().iter().enumerate() {
        let Some(parent) = step.via_parent.as_ref() else { continue };
        if parent.account_id.as_deref() != Some(author) {
            if !crate::access::item::stored_public(parent.visibility.as_deref(), parent.purged) {
                return Ok(false);
            }
            if foreign != Some(i)
                && !conn.prepare_cached(&hist_sql)?.query_row(params![&parent.id, author], |r| r.get::<_, bool>(0))?
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// A message (row or purged tombstone) and its entire thread ancestry the author may act on; an
/// unknown id passes. Routes through the visibility SQL choke point so purged asides, legacy bare
/// tombstones, and pre-join purged messages fail closed identically to live rows. A message whose channel has not
/// arrived is judged without the history rule, which has no chat to ask yet: its delete or restore must not wait. **No root
/// `view`**: callers that answer for a read target add it ([`crate::perms::read_target_reachable`]).
pub(crate) fn message_accessible(conn: &Connection, author: &str, id: &str) -> rusqlite::Result<bool> {
    let sql = format!(
        "SELECT {known}, {own_or_public},
                {history} OR ({channel} <> '' AND NOT EXISTS (SELECT 1 FROM channel vm_c WHERE vm_c.id = {channel})),
                {channel}",
        known = message_known_sql("?1"),
        own_or_public = message_own_or_public_sql("?2", "?1"),
        history = message_history_sql("?2", "?1"),
        channel = message_channel_sql("?1"),
    );
    let (known, own_or_public, history, channel_id): (bool, bool, bool, Option<String>) =
        conn.prepare_cached(&sql)?.query_row(params![id, author], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<bool>>(2)? == Some(true), r.get(3)?))
        })?;
    if !known {
        return Ok(true);
    }
    if !own_or_public || !history {
        return Ok(false);
    }
    match channel_id.filter(|ch| !ch.is_empty()) {
        Some(ch) => channel_accessible(conn, author, &ch),
        None => Ok(false),
    }
}

fn in_op_space(conn: &Connection, author: &str, scope: &str) -> rusqlite::Result<bool> {
    let Some(space) = scope.strip_prefix("space:") else { return Ok(false) };
    let projected: bool =
        conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM space WHERE id = ?1)")?.query_row([space], |r| r.get(0))?;
    // Unprojected spaces have no member/guest split yet (e.g. scrambled replay / pre-space tests);
    // `ingest::accept` already verified `scope_access`.
    if !projected {
        return Ok(true);
    }
    // one answer to "is this account a member of the space" (D-443, review r2 finding 3)
    crate::access::rights::is_member(conn, author, space)
}

/// A cross-message reference (`reply_to_id` / `reply_to` / `forward_of_id`) requires a readable
/// destination channel (`channel_visible`), live message (`deleted_at IS NULL`), and ancestry.
/// Unknown ids pass pre-1b only for owners/present space members (ACCESS.md §2.3, §6.3);
/// non-members (guests) are denied immediately just like hidden references.
///
/// Live mode only: [`related_write_refusal`] returns before this in a restore replay, whose one
/// reference rule is [`crate::perms::replay_refusal`] (`ACCESS.md` §2.2).
fn referenced_message_accessible(conn: &Connection, author: &str, scope: &str, id: &str) -> rusqlite::Result<bool> {
    let row: Option<(Option<String>, Option<i64>)> = conn
        .prepare_cached("SELECT channel_id, deleted_at FROM message WHERE id = ?1")?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((channel_id, deleted_at)) = row else {
        // An id the log has seen and purge erased keeps its structural tombstone (D-463). The
        // caller's own erased message passes here so `perms::write_decision` can say exactly
        // "that message was erased" (`ACCESS.md` §2.3); another account's erased reference takes
        // the never-seen answer now instead of the pre-1b pass for genuinely unknown ids.
        if message_erased(conn, id)? {
            return Ok(erased_target_told(conn, author, id)? == Some(true));
        }
        return in_op_space(conn, author, scope);
    };
    let Some(ch) = channel_id else { return Ok(false) };
    let space = scope.strip_prefix("space:").unwrap_or("");
    let space_projected: bool =
        conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM space WHERE id = ?1)")?.query_row([space], |r| r.get(0))?;
    let channel_projected: bool =
        conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM channel WHERE id = ?1)")?.query_row([&ch], |r| r.get(0))?;
    // Scrambled-arrival / projection tests without space or channel DDL still run own_or_public &
    // ancestry via `message_accessible`, while any projected space/channel enforces liveness + view.
    if (space_projected || channel_projected) && (deleted_at.is_some() || !channel_visible(conn, author, &ch)?) {
        return Ok(false);
    }
    message_accessible(conn, author, id)
}

/// A participant cannot mutate a private aside or private post owned by another account, even with
/// a guessed id. Normal public-message authorization remains in the existing scope rules.
pub fn related_write_allowed(conn: &Connection, author: &str, o: &Op) -> anyhow::Result<bool> {
    related_write_allowed_in(conn, author, o, false)
}

/// [`related_write_allowed`] in either of `judge_write`'s modes (ACCESS.md §2.2): `replay` is a
/// preserved op inside an open restore window, judged by the references rule it was accepted under.
pub fn related_write_allowed_in(conn: &Connection, author: &str, o: &Op, replay: bool) -> anyhow::Result<bool> {
    Ok(related_write_refusal(conn, author, o, replay)?.is_none())
}

/// Which of a write's targets [`related_write_allowed_in`] refused, so the caller formats
/// `ACCESS.md` §2.3's answer for the op's kind from what failed, never from the target's own
/// kind (an aside, a hidden ancestor and a never-seen id must read alike; review r3 high 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelatedRefusal {
    /// The channel the op writes into, or a channel on its chain, is hidden from the author.
    Channel,
    /// A message the op refers to (`reply_to`, `forward_of_id`) the author may not see.
    Reference,
    /// The same, but the message is the author's own: §2.3's own-target row (the permission text
    /// at once, D-453), which reveals nothing (1a review r3).
    OwnReference,
    /// The item the op acts on (a message, post or thread parent) the author may not see.
    Item,
    /// A post the op names (a quote, repost, reply, highlight or post reaction) that it may not
    /// read or that the server has not seen: one account-scoped `unknown_parent` hold for both
    /// (round 7, §2.3; the post-side equivalent of [`Reference`]).
    Post,
}

/// [`related_write_allowed_in`]'s refusal, if any: `None` when every target passes. This door is
/// the **reach** rule for a write's targets: the channel it writes into, a message it refers to,
/// the item it changes, a post it names. All of them are G2–G4 (`ACCESS.md` §2.3, §2.9), so a
/// restore replay passes them all — the op was judged when first written — and §2.2's replay-only
/// G5 rules (the same-space check and a send's reference to another account's private message) are
/// [`crate::perms::replay_refusal`]'s.
pub fn related_write_refusal(
    conn: &Connection,
    author: &str,
    o: &Op,
    replay: bool,
) -> anyhow::Result<Option<RelatedRefusal>> {
    use RelatedRefusal::{Channel, Item, OwnReference, Post, Reference};
    if replay {
        return Ok(None);
    }
    let item = |ok: bool| if ok { None } else { Some(Item) };
    // §2.3's one answer for a post the author may not read and one the server has never seen: a
    // live-only hold (round 7), passed by a restore replay above.
    let post = |state: Option<bool>| if state == Some(true) { None } else { Some(Post) };
    if o.kind == "post.create" {
        for post_id in [
            o.payload.get("reply_to").and_then(Value::as_str),
            o.payload.get("repost_of").and_then(Value::as_str),
            o.payload.get("quote").and_then(|q| q.get("post_id")).and_then(Value::as_str),
        ]
        .into_iter()
        .flatten()
        {
            if post(post_readable(conn, author, post_id)?).is_some() {
                return Ok(Some(Post));
            }
        }
        return Ok(None);
    }
    if o.kind == "highlight.add" {
        if let Some(post_id) = o.payload.get("post_id").and_then(Value::as_str) {
            return Ok(post(post_readable(conn, author, post_id)?));
        }
        return Ok(None);
    }
    if matches!(o.kind.as_str(), "post.react" | "post.unreact")
        || (matches!(o.kind.as_str(), "reaction.add" | "reaction.remove")
            && o.payload.get("target_type").and_then(Value::as_str) == Some("post"))
    {
        let Some(target) = o.payload.get("target_id").and_then(Value::as_str) else { return Ok(Some(Item)) };
        let Some(member) = o.payload.get("member_id").and_then(Value::as_str) else { return Ok(Some(Item)) };
        let owned: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM member WHERE id=?1 AND account_id=?2 AND deleted_at IS NULL)",
            params![member, author],
            |r| r.get(0),
        )?;
        if !owned {
            return Ok(Some(Item));
        }
        return Ok(post(post_readable(conn, author, target)?));
    }
    if o.kind == "channel.create" {
        if let Some(parent) = o.payload.get("parent_message_id").and_then(Value::as_str) {
            return Ok(item(message_accessible(conn, author, parent)?));
        }
        return Ok(None);
    }
    if o.kind.starts_with("channel.") {
        if let Some(cid) = o.entity()
            && !channel_accessible(conn, author, cid)?
        {
            return Ok(Some(Channel));
        }
        return Ok(None);
    }
    if matches!(o.kind.as_str(), "message.send" | "message.forward") {
        // The destination channel's hidden-or-never-seen answer is one rule (D-480): the hold
        // `perms::target_hold` answers in ingest. This door still reports it, so a caller asking
        // "may this write's targets be read" gets the same verdict as ingest's hold.
        if let Some(cid) = o.payload.get("channel_id").and_then(Value::as_str)
            && crate::perms::destination_hidden(conn, author, o.scope.strip_prefix("space:").unwrap_or_default(), cid)?
        {
            return Ok(Some(Channel));
        }
        // an id already used in a chat the author may not view, of this space or another: the permission text,
        // before anything about the message (§2.3), so public, aside and erased ones there read alike
        if let Some(mid) = o.entity()
            && crate::perms::foreign_chat_hidden(conn, author, mid)?
        {
            return Ok(Some(Channel));
        }
        // the message this op (re)sends: an unknown id is a fresh send (left to the channel and
        // message rules), while another account's live or erased message fails here the same way
        // (round 6 finding 2) so a repeat send never learns that a private aside was purged.
        if let Some(mid) = o.entity()
            && !message_accessible(conn, author, mid)?
        {
            return Ok(Some(Item));
        }
        for key in chorus_core::op::REFERENCE_KEYS {
            if let Some(mid) = o.payload.get(key).and_then(Value::as_str)
                && !referenced_message_accessible(conn, author, &o.scope, mid)?
            {
                let own: bool = conn
                    .prepare_cached(&format!("SELECT coalesce({} = ?2, 0)", message_account_sql("?1")))?
                    .query_row(params![mid, author], |r| r.get(0))?;
                return Ok(Some(if own { OwnReference } else { Reference }));
            }
        }
        return Ok(None);
    }
    if o.kind.starts_with("message.")
        || o.kind.starts_with("reaction.")
        || o.kind.starts_with("read.")
        || o.kind.starts_with("handover.")
        || o.kind.starts_with("checklist.")
    {
        if let Some(cid) = o.payload.get("channel_id").and_then(Value::as_str)
            && !channel_accessible(conn, author, cid)?
        {
            return Ok(Some(Channel));
        }
        if let Some(id) = crate::access::subject::of(o) {
            return Ok(item(message_accessible(conn, author, id)?));
        }
    }
    Ok(None)
}

/// Erased-message half of [`erased_target_told`]: `None` when `id` is not an erased message,
/// `Some(true)` when `author` wrote it, `Some(false)` for another account's erased message.
pub fn erased_message_told(conn: &Connection, author: &str, id: &str) -> rusqlite::Result<Option<bool>> {
    if !message_erased(conn, id)? {
        return Ok(None);
    }
    let own: bool = conn
        .prepare_cached(&format!("SELECT coalesce({} = ?2, 0)", message_account_sql("?1")))?
        .query_row(params![id, author], |r| r.get(0))?;
    Ok(Some(own))
}

/// Erased-post half of [`erased_target_told`]: `None` when `id` is not an erased post,
/// `Some(true)` when `author` wrote it, `Some(false)` for another account's erased post.
pub fn erased_post_told(conn: &Connection, author: &str, id: &str) -> rusqlite::Result<Option<bool>> {
    conn.prepare_cached(&format!(
        "SELECT max(account_id = ?2) FROM op
          WHERE entity_id = ?1 AND kind = 'post.create' AND {}
            AND NOT EXISTS (SELECT 1 FROM post WHERE id = ?1)",
        crate::data_locations::is_purged_sql("op")
    ))?
    .query_row(params![id, author], |r| r.get::<_, Option<bool>>(0))
}

/// `ACCESS.md` §2.3's erased rows, answered once for every write (D-443; review r2 finding 5):
/// `None` when `id` is not an erased message or post; `Some(true)` when it is one and `author`'s
/// account wrote it, the only caller told "that message/poll was erased"; `Some(false)` for another
/// account's erased target, which takes the never-seen answer, so the text is never an author,
/// existence or erasure oracle. The author comes from the D-463 structural tombstone (a legacy
/// bare tombstone has none, so nobody is told) or, for a post, from its purged `post.create`.
pub fn erased_target_told(conn: &Connection, author: &str, id: &str) -> rusqlite::Result<Option<bool>> {
    if let Some(told) = erased_message_told(conn, author, id)? {
        return Ok(Some(told));
    }
    erased_post_told(conn, author, id)
}
