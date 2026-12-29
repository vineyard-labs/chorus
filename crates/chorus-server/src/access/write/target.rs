//! What a write names (`docs/ACCESS.md` §2.3 to §2.9): may its author see, and so act on or refer to, a message, a
//! channel or a post? Every read question is `crate::access::read`'s.

use chorus_core::op::Op;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use super::denial::{LiveSite, UNKNOWN_PARENT, WriteDenial};
use super::str_of;
use crate::access::chain::{
    message_account_sql, message_channel, message_channel_sql, message_erased, message_known_sql,
};
use crate::access::item::{message_history_sql, message_own_or_public_sql};
use crate::access::read::{channel_visible, sync_visible_channel_expr_sql};
use crate::access::rights::{can, is_member, root_sql};
use crate::access::state::chat_target;

/// May `account` see the message `id` (row or D-463 tombstone) as a write's target (`ACCESS.md`
/// §2.9, G2-G4; the one answer [`target_hold`] asks): its own or public, inside its history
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
/// post-join chain passes here so `rules::write_decision` applies root `view` first and then
/// `forbidden` / D-271 `chat_read_only`. So does a thread whose parent message is in another space (damage; D-480):
/// nothing is asked of that message, or the refusal would tell what it is.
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
        if foreign != Some(i)
            && parent.account_id.as_deref() != Some(author)
            && (!crate::access::item::stored_public(parent.visibility.as_deref(), parent.purged)
                || !conn.prepare_cached(&hist_sql)?.query_row(params![&parent.id, author], |r| r.get::<_, bool>(0))?)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// A message (row or purged tombstone) and its entire thread ancestry the author may act on; an
/// unknown id passes. Routes through the visibility SQL choke point so purged asides, legacy bare
/// tombstones, and pre-join purged messages fail closed identically to live rows, as does another account's message
/// whose channel has not arrived. **No root
/// `view`**: callers that answer for a read target add it ([`read_target_reachable`]).
pub(crate) fn message_accessible(conn: &Connection, author: &str, id: &str) -> rusqlite::Result<bool> {
    let sql = format!(
        "SELECT {known}, {own_or_public},
                {history}, {channel}",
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

/// A cross-message reference (`reply_to_id` / `reply_to` / `forward_of_id`) requires a readable
/// destination channel (`channel_visible`), live message (`deleted_at IS NULL`), and ancestry.
/// An id the server never saw answers as a hidden one (`ACCESS.md` §2.3): held for a member of the op's space, refused
/// for anybody else ([`related_refusal_denial`]). Where that space has not arrived it passes, as every
/// early op does.
///
/// Live mode only: [`related_write_refusal`] returns before this in a restore replay, whose one
/// reference rule is [`super::owner::replay_refusal`] (`ACCESS.md` §2.2).
fn referenced_message_accessible(conn: &Connection, author: &str, scope: &str, id: &str) -> rusqlite::Result<bool> {
    let space = scope.strip_prefix("space:").unwrap_or("");
    let space_projected: bool =
        conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM space WHERE id = ?1)")?.query_row([space], |r| r.get(0))?;
    let row: Option<(Option<String>, Option<i64>)> = conn
        .prepare_cached("SELECT channel_id, deleted_at FROM message WHERE id = ?1")?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((channel_id, deleted_at)) = row else {
        // An id the log has seen and purge erased keeps its structural tombstone (D-463). The
        // caller's own erased message passes here so `rules::write_decision` can say exactly
        // "that message was erased" (`ACCESS.md` §2.3); another account's erased reference takes
        // the never-seen answer.
        if message_erased(conn, id)? {
            return Ok(erased_target_told(conn, author, id)? == Some(true));
        }
        return Ok(!space_projected);
    };
    let Some(ch) = channel_id else { return Ok(false) };
    let channel_projected: bool =
        conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM channel WHERE id = ?1)")?.query_row([&ch], |r| r.get(0))?;
    // Scrambled-arrival / projection tests without space or channel DDL still run own_or_public &
    // ancestry via `message_accessible`, while any projected space/channel enforces liveness + view.
    if (space_projected || channel_projected) && (deleted_at.is_some() || !channel_visible(conn, author, &ch)?) {
        return Ok(false);
    }
    message_accessible(conn, author, id)
}

/// Which of a write's targets [`related_write_refusal`] refused, so the caller formats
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

/// What a write names that its author may not see, if any: `None` when every target passes. This door is
/// the **reach** rule for a write's targets: the channel it writes into, a message it refers to,
/// the item it changes, a post it names. All of them are G2–G4 (`ACCESS.md` §2.3, §2.9), so a
/// restore replay passes them all — the op was judged when first written — and §2.2's replay-only
/// G5 rules (the same-space check and a send's reference to another account's private message) are
/// [`super::owner::replay_refusal`]'s.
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
        // [`target_hold`] answers in ingest. This door still reports it, so a caller asking
        // "may this write's targets be read" gets the same verdict as ingest's hold.
        if let Some(cid) = o.payload.get("channel_id").and_then(Value::as_str)
            && destination_hidden(conn, author, o.scope.strip_prefix("space:").unwrap_or_default(), cid)?
        {
            return Ok(Some(Channel));
        }
        // an id already used in a chat the author may not view, of this space or another: the permission text,
        // before anything about the message (§2.3), so public, aside and erased ones there read alike
        if let Some(mid) = o.entity()
            && foreign_chat_hidden(conn, author, mid)?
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

/// The permission a write into a channel is refused for ("you don't have the <perm> permission in
/// this channel"), named in one place for every refusal (`ACCESS.md` §2.3; review r2 nit), as the
/// reference's `perm_label_for_op` names it.
pub(crate) fn perm_label(o: &Op) -> &'static str {
    match o.kind.as_str() {
        "message.send" | "message.forward" => "send",
        "reaction.add" | "reaction.remove" => "react",
        "message.pin" | "message.unpin" => "pin",
        "channel.create" if o.payload.get("parent_message_id").is_some_and(|v| !v.is_null()) => "thread",
        k if k.starts_with("channel.") => "manage",
        _ => "view",
    }
}

/// The refusal text for a write naming an erased target (`ACCESS.md` §2.3), given
/// `erased_target_told` (`told`: the caller's account wrote it): only that account is
/// told it was erased; every other caller gets the never-seen answer, so the text never becomes an
/// author or existence oracle (D-443, D-446).
pub(super) fn erased_target_text(o: &Op, told: bool) -> &'static str {
    if !told {
        return "no such message";
    }
    if matches!(o.kind.as_str(), "poll.vote" | "poll.nudge" | "message.poll_close") {
        "that poll was erased"
    } else {
        "that message was erased"
    }
}

/// `ACCESS.md` §2.3's hold rule for a write's message target and for a send's destination channel,
/// answered in one place (D-446, D-480; review r2 findings 2 and 6). A hold-eligible write naming a
/// message its author may not see, another account's erased message, or an id the server never saw
/// gets one answer, from the op's kind and the author's standing in the op's own space only:
/// `unknown_parent` (a hold) for the space's owner or a present member, `forbidden` "no such
/// message" for anyone else. A send/forward into a destination channel that is hidden or never seen
/// holds with the send text (D-480). It runs before every other check that reads the target
/// (`view` on its channel, asides, same space, authorship, state), so no refusal text tells a
/// hidden target from an unknown one. Only the author's own targets differ, and they reveal
/// nothing: a message it can no longer see is refused with the permission text (D-453), an erased
/// one is "that message was erased". `None`: the target is visible (or the op names none, or the
/// space is not projected yet, or this is a restore replay — §2.2 skips holds, so G4 is not asked at
/// all); the remaining rules decide.
pub fn target_hold(conn: &Connection, author: &str, o: &Op, preserved: bool) -> anyhow::Result<Option<WriteDenial>> {
    // §2.2's replay mode: this is the G4 hold rule, and holds are live-only. In a restore replay
    // an unarrived target passes (it was judged when first written) and an applicable refusal is
    // permanent — but every refusal here (the own-erased row, the standing row) is this rule's, so
    // replay skips the rule whole, as the reference's `eval_write_replay` does.
    if preserved {
        return Ok(None);
    }
    let Some(space) = o.scope.strip_prefix("space:") else { return Ok(None) };
    let projected: bool =
        conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM space WHERE id = ?1)")?.query_row([space], |r| r.get(0))?;
    // `ACCESS.md` §2.3 (D-480): a send/forward into a destination channel the author may not see —
    // hidden by its space, its permissions or its thread's chain — or that the log never saw takes
    // ONE answer, before the owner's shortcut and before any reference is read: an `unknown_parent`
    // hold carrying the send text. The hold is what keeps an honest early-arriving send (a device's
    // channel create still on its way) instead of losing it, and the two halves cannot be told
    // apart. A device that gives up at §2.3's hold cap files the send-permission refusal this hold
    // carries, the same for both halves.
    if projected
        && matches!(o.kind.as_str(), "message.send" | "message.forward")
        && let Some(ch) = str_of(&o.payload, "channel_id")
        && destination_hidden(conn, author, space, ch)?
    {
        return Ok(WriteDenial::hold(
            preserved,
            UNKNOWN_PARENT,
            format!("you don't have the {} permission in this channel", perm_label(o)),
            30_000,
        ));
    }
    let (target, fetch) = match o.kind.as_str() {
        "message.edit" | "message.delete" | "message.restore" | "message.pin" | "message.unpin"
        | "message.poll_close" | "handover.ack" | "checklist.set" => (crate::access::subject::of(o), false),
        "reaction.add" | "reaction.remove" if str_of(&o.payload, "target_type") != Some("post") => {
            (crate::access::subject::of(o), false)
        }
        "channel.create" => (str_of(&o.payload, "parent_message_id"), true),
        _ => return Ok(None),
    };
    let Some(id) = target.filter(|t| !t.is_empty()) else { return Ok(None) };
    let never_seen = || -> rusqlite::Result<Option<WriteDenial>> {
        // where the space itself is not here yet nobody's standing is known: the op waits rather than being lost
        Ok(if !projected || is_member(conn, author, space)? {
            let text = if o.kind == "channel.create" {
                "the thread's message isn't here yet"
            } else {
                "that message isn't here yet"
            };
            WriteDenial::hold(preserved, UNKNOWN_PARENT, text, 30_000)
        } else {
            Some(WriteDenial::live(LiveSite::TargetHold, "forbidden", "no such message"))
        })
    };
    if let Some(told) = erased_target_told(conn, author, id)? {
        return Ok(if told {
            Some(WriteDenial::live(LiveSite::TargetHold, "forbidden", erased_target_text(o, true)))
        } else {
            never_seen()?
        });
    }
    // §2.3: an id never seen takes the same answer for everyone of a standing, the space's owner
    // included (review r3 high 3).
    let Some((channel, sender)) = message_channel(conn, id)? else {
        // an op that came before its own space and its message waits in the log like any early op
        return if projected { Ok(never_seen()?) } else { Ok(None) };
    };
    let own = sender.as_deref() == Some(author);
    let chain = crate::access::chain::walk(conn, &channel)?;
    if !matches!(chain, crate::access::chain::WalkOutcome::Root { .. }) {
        // A chat that has not arrived or is damaged shows nobody a message (§2.4), whichever space the write names: a
        // message in it answers as one never seen. Its author's own write goes on to the later rules, and so does one
        // under a purged parent from before D-463, which closes the chat (§2.8).
        return if own || chain.has_purged_parent() { Ok(None) } else { Ok(never_seen()?) };
    }
    if !projected || write_target_visible(conn, author, id, fetch)? {
        return Ok(None);
    }
    if own {
        return Ok(Some(WriteDenial::live(
            LiveSite::TargetHold,
            "forbidden",
            format!("you don't have the {} permission in this channel", perm_label(o)),
        )));
    }
    Ok(never_seen()?)
}

/// Whether a `message.send`/`message.forward`'s destination channel is outside its author's view —
/// hidden by its space, its permissions or its thread's chain, or an id the log never saw
/// (`ACCESS.md` §2.3, D-480). One predicate for the hold [`target_hold`] answers and for the
/// reference-graph door (`related_write_refusal`), so the two can never disagree. An
/// unprojected op space has no standing to judge (§2.3 reads the author's standing in the op's own
/// space), and an unknown id there passes: its op waits in the log like any early one.
pub(crate) fn destination_hidden(
    conn: &Connection,
    author: &str,
    space: &str,
    channel: &str,
) -> rusqlite::Result<bool> {
    let space_projected: bool =
        conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM space WHERE id = ?1)")?.query_row([space], |r| r.get(0))?;
    Ok(match crate::access::chain::channel_space(conn, channel)? {
        // a channel the log never saw (or a row with no space): unknown, answered like a hidden one
        None => space_projected,
        Some(_) => !can(conn, author, channel, "view")? || !channel_accessible(conn, author, channel)?,
    })
}

/// Early channel-reach denial (`view`, plus `send` on `message.send`/`forward`) checked BEFORE
/// `related_write_allowed` so callers lacking permission in the target chat cannot
/// probe `reply_to`/`forward_of_id` or aside existence/ownership inside hidden channels.
pub(crate) fn pre_related_channel_denial(conn: &Connection, author: &str, o: &Op) -> anyhow::Result<Option<String>> {
    let Some(space) = o.scope.strip_prefix("space:") else { return Ok(None) };
    let Some(owner): Option<String> = conn
        .prepare_cached("SELECT owner_account_id FROM space WHERE id = ?1")?
        .query_row([space], |r| r.get(0))
        .optional()?
    else {
        return Ok(None);
    };
    if owner == author {
        return Ok(None);
    }
    if o.kind == "channel.create" {
        if let Some(parent) = str_of(&o.payload, "parent_message_id")
            && let Some((parent_ch, _)) = message_channel(conn, parent)?
            && !parent_ch.is_empty()
            && crate::access::chain::channel_space(conn, &parent_ch)?.as_deref() == Some(space)
            && !can(conn, author, &parent_ch, "view")?
        {
            return Ok(Some("you don't have the thread permission in this channel".into()));
        }
        return Ok(None);
    }
    if o.kind.starts_with("read.") {
        if let Some(cid) = str_of(&o.payload, "channel_id")
            && crate::access::chain::channel_space(conn, cid)?.as_deref() == Some(space)
            && channel_lacks_view(conn, author, space, cid)?
        {
            return Ok(Some("you don't have the view permission in this channel".into()));
        }
        if let Some((msg_ch, _)) =
            crate::access::subject::of(o).map(|m| message_channel(conn, m)).transpose()?.flatten()
            && crate::access::chain::channel_space(conn, &msg_ch)?.as_deref() == Some(space)
            && channel_lacks_view(conn, author, space, &msg_ch)?
        {
            return Ok(Some("you don't have the view permission in this channel".into()));
        }
        return Ok(None);
    }
    let ch = if o.kind.starts_with("channel.") {
        o.entity().map(str::to_string)
    } else if matches!(o.kind.as_str(), "message.send" | "message.forward") {
        chat_target(conn, o)?
    } else if o.kind.starts_with("message.")
        || (o.kind.starts_with("reaction.") && str_of(&o.payload, "target_type") != Some("post"))
        || o.kind.starts_with("handover.")
        || o.kind.starts_with("checklist.")
    {
        crate::access::subject::of(o).map(|m| message_channel(conn, m)).transpose()?.flatten().map(|(c, _)| c)
    } else {
        None
    };
    let Some(channel) = ch else { return Ok(None) };
    if crate::access::chain::channel_space(conn, &channel)?.as_deref() != Some(space) {
        return Ok(None);
    }
    let has_ref = matches!(o.kind.as_str(), "message.send" | "message.forward")
        && chorus_core::op::REFERENCE_KEYS.iter().any(|k| str_of(&o.payload, k).is_some());
    if channel_lacks_view(conn, author, space, &channel)? {
        return Ok(Some(format!("you don't have the {} permission in this channel", perm_label(o))));
    }
    if has_ref && !can(conn, author, &channel, "send")? {
        return Ok(Some("you don't have the send permission in this channel".into()));
    }
    Ok(None)
}

/// The typed answer for a [`related_write_refusal`]: a post, or a `reply_to`/`forward_of_id`
/// message, that the author may not read or that the server has not seen is an `unknown_parent` hold
/// (`ACCESS.md` §2.3; live only, §2.2 — a restore replay passes it), every other refusal stays the permanent text.
pub(crate) fn related_refusal_denial(
    conn: &Connection,
    author: &str,
    o: &Op,
    refusal: RelatedRefusal,
    preserved: bool,
) -> anyhow::Result<Option<WriteDenial>> {
    use RelatedRefusal::{Post, Reference};
    if matches!(refusal, Post | Reference) {
        // §2.3's two rows for a post target: an `account:`-scoped op holds for anyone (a quote, a
        // repost, a highlight, a post reaction); a space-scoped one (a post reaction sent in a
        // channel) holds for the space's owner or a present member and is "no such message" for
        // anyone else — the same pair `target_hold` answers for a message, and a reply or forward for the message
        // it names.
        let member = match o.scope.strip_prefix("space:") {
            Some(space) => is_member(conn, author, space)?,
            None => true,
        };
        let text = if refusal == Post { "that post isn't here yet" } else { "that message isn't here yet" };
        return Ok(if member {
            WriteDenial::hold(preserved, UNKNOWN_PARENT, text, 30_000)
        } else {
            Some(WriteDenial::live(LiveSite::RelatedReach, "forbidden", "no such message"))
        });
    }
    Ok(Some(WriteDenial::live(LiveSite::RelatedReach, "forbidden", related_refusal_text(o, refusal))))
}

/// The refusal text for a write [`related_write_refusal`] stopped, from the op's
/// kind and which target failed only (`ACCESS.md` §2.3; review r3 high 1): `read.*` (never
/// hold-eligible) and a write into a channel whose chain the author may not see take the
/// permission text a never-seen target gets, and so does a hidden `reply_to`/`forward_of_id` of the
/// author's own (§2.3's own-target row); another account's is "no such message" (for a member of the space
/// [`related_refusal_denial`] holds it instead); anything else the author may not see stays "that item is private".
pub(crate) fn related_refusal_text(o: &Op, refusal: RelatedRefusal) -> String {
    use RelatedRefusal::{Channel, Item, OwnReference, Post, Reference};
    match refusal {
        _ if o.kind.starts_with("read.") => "you don't have the view permission in this channel".into(),
        Channel | OwnReference => format!("you don't have the {} permission in this channel", perm_label(o)),
        Reference => "no such message".into(),
        Post => "that post isn't here yet".into(),
        Item => "that item is private".into(),
    }
}

pub(crate) fn channel_lacks_view(
    conn: &Connection,
    author: &str,
    space: &str,
    channel: &str,
) -> rusqlite::Result<bool> {
    let has_root: bool =
        conn.prepare_cached(&format!("SELECT {} IS NOT NULL", root_sql("?1")))?.query_row([channel], |r| r.get(0))?;
    if has_root { Ok(!can(conn, author, channel, "view")?) } else { Ok(!is_member(conn, author, space)?) }
}

/// Reach for a `read.*` target (`ACCESS.md` 2.6, 2.7): the message's own audience, join history
/// and ancestry (`message_accessible`) **and** root `view` on its stored channel. The
/// item check alone omits root `view`, so a public message in a space the author never joined
/// passed it; `read.*` is not hold-eligible, so its hidden-or-unknown answer must be one text
/// (`ACCESS.md` 2.3, review r4 high 1: one read-side rule for both).
pub(super) fn read_target_reachable(conn: &Connection, author: &str, id: &str) -> anyhow::Result<bool> {
    if !message_accessible(conn, author, id)? {
        return Ok(false);
    }
    let Some((channel, _)) = message_channel(conn, id)? else { return Ok(false) };
    Ok(!stored_chat_hidden(conn, author, &channel)?)
}

/// Whether `author` may not view the chat a stored message is in, whichever space that is; a message in no chat is
/// hidden.
fn stored_chat_hidden(conn: &Connection, author: &str, channel: &str) -> rusqlite::Result<bool> {
    if channel.is_empty() {
        return Ok(true);
    }
    let home = crate::access::chain::channel_space(conn, channel)?.unwrap_or_default();
    channel_lacks_view(conn, author, &home, channel)
}

/// Whether the message `id` is another account's, in a chat `author` may not view; nobody views a damaged one (§2.4;
/// one under a purged parent is closed instead, §2.8). An unknown id is not.
pub(crate) fn foreign_chat_hidden(conn: &Connection, author: &str, id: &str) -> rusqlite::Result<bool> {
    let Some((channel, sender)) = message_channel(conn, id)? else { return Ok(false) };
    if sender.as_deref() == Some(author) {
        return Ok(false);
    }
    let chain = crate::access::chain::walk(conn, &channel)?;
    Ok(!chain.is_placed() && !chain.has_purged_parent() || stored_chat_hidden(conn, author, &channel)?)
}
