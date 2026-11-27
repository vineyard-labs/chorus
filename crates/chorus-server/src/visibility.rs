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

fn post_readable(conn: &Connection, author: &str, id: &str) -> rusqlite::Result<bool> {
    let readable = crate::posts::readable_sql("?2");
    let sql = format!("SELECT p.deleted_at IS NULL AND {readable} FROM post p WHERE p.id=?1");
    // Own offline references may reach the server before their target. An existing post,
    // including one owned by another account, must be readable when the referencing op is accepted.
    Ok(conn.query_row(&sql, params![id, author], |r| r.get(0)).optional()?.unwrap_or(true))
}

/// Walk every ancestor channel/message of `channel_id` via [`crate::access::chain::walk`], verifying
/// audience (`stored_public`) and join history (`message_history_sql`) at every ancestor message,
/// matching `access::chain::chain_admits`. An unprojected starting channel or a broken/erased public
/// post-join chain passes here so `perms::write_decision` applies root `view` first and then
/// `forbidden` / D-271 `chat_read_only`.
fn channel_accessible(conn: &Connection, author: &str, channel_id: &str) -> rusqlite::Result<bool> {
    let outcome = crate::access::chain::walk(conn, channel_id)?;
    let hist_sql = format!("SELECT {}", crate::access::item::message_history_sql("?2", "?1"));
    for step in outcome.hops() {
        let Some(parent) = step.via_parent.as_ref() else { continue };
        if parent.account_id.as_deref() != Some(author) {
            if !crate::access::item::stored_public(parent.visibility.as_deref(), parent.purged) {
                return Ok(false);
            }
            if !conn.prepare_cached(&hist_sql)?.query_row(params![&parent.id, author], |r| r.get::<_, bool>(0))? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// A message (row or purged tombstone) and its entire thread ancestry the author may act on; an
/// unknown id passes. Routes through the visibility SQL choke point so purged asides, legacy bare
/// tombstones, and pre-join purged messages fail closed identically to live rows.
fn message_accessible(conn: &Connection, author: &str, id: &str) -> rusqlite::Result<bool> {
    let sql = format!(
        "SELECT {}, {}, {}, {}",
        message_known_sql("?1"),
        message_own_or_public_sql("?2", "?1"),
        message_history_sql("?2", "?1"),
        message_channel_sql("?1"),
    );
    let (known, own_or_public, history, channel_id): (bool, bool, bool, Option<String>) = conn
        .prepare_cached(&sql)?
        .query_row(params![id, author], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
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
/// A restore replay (`replay`, ACCESS.md §2.2) keeps the rule the op was first judged by: the
/// aside, history and ancestry check of `message_accessible` alone. A target soft-deleted or purged
/// since, or a channel the author has lost `view` on since, must not refuse a reply the server
/// already accepted, or the restore would lose it (review r2 finding 1).
fn referenced_message_accessible(
    conn: &Connection,
    author: &str,
    scope: &str,
    id: &str,
    replay: bool,
) -> rusqlite::Result<bool> {
    if replay {
        return message_accessible(conn, author, id);
    }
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
    if o.kind == "post.create" {
        for post_id in [
            o.payload.get("reply_to").and_then(Value::as_str),
            o.payload.get("repost_of").and_then(Value::as_str),
            o.payload.get("quote").and_then(|q| q.get("post_id")).and_then(Value::as_str),
        ]
        .into_iter()
        .flatten()
        {
            if !post_readable(conn, author, post_id)? {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    if o.kind == "highlight.add" {
        if let Some(post_id) = o.payload.get("post_id").and_then(Value::as_str) {
            return Ok(post_readable(conn, author, post_id)?);
        }
        return Ok(true);
    }
    if matches!(o.kind.as_str(), "post.react" | "post.unreact")
        || (matches!(o.kind.as_str(), "reaction.add" | "reaction.remove")
            && o.payload.get("target_type").and_then(Value::as_str) == Some("post"))
    {
        let Some(target) = o.payload.get("target_id").and_then(Value::as_str) else { return Ok(false) };
        let Some(member) = o.payload.get("member_id").and_then(Value::as_str) else { return Ok(false) };
        let owned: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM member WHERE id=?1 AND account_id=?2 AND deleted_at IS NULL)",
            params![member, author],
            |r| r.get(0),
        )?;
        if !owned {
            return Ok(false);
        }
        return Ok(post_readable(conn, author, target)?);
    }
    if o.kind == "channel.create" {
        if let Some(parent) = o.payload.get("parent_message_id").and_then(Value::as_str) {
            return Ok(message_accessible(conn, author, parent)?);
        }
        return Ok(true);
    }
    if o.kind.starts_with("channel.") {
        if let Some(cid) = o.entity() {
            return Ok(channel_accessible(conn, author, cid)?);
        }
        return Ok(true);
    }
    if matches!(o.kind.as_str(), "message.send" | "message.forward") {
        if let Some(cid) = o.payload.get("channel_id").and_then(Value::as_str)
            && !channel_accessible(conn, author, cid)?
        {
            return Ok(false);
        }
        // the message this op (re)sends: an unknown id is a fresh send (left to the channel and
        // message rules), while another account's live or erased message fails here the same way
        // (round 6 finding 2) so a repeat send never learns that a private aside was purged.
        if let Some(mid) = o.entity()
            && !message_accessible(conn, author, mid)?
        {
            return Ok(false);
        }
        for key in ["reply_to_id", "reply_to", "forward_of_id"] {
            if let Some(mid) = o.payload.get(key).and_then(Value::as_str)
                && !referenced_message_accessible(conn, author, &o.scope, mid, replay)?
            {
                return Ok(false);
            }
        }
        return Ok(true);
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
            return Ok(false);
        }
        if let Some(id) = crate::access::subject::of(o) {
            return Ok(message_accessible(conn, author, id)?);
        }
    }
    Ok(true)
}

/// `ACCESS.md` §2.3's erased rows, answered once for every write (D-443; review r2 finding 5):
/// `None` when `id` is not an erased message or post; `Some(true)` when it is one and `author`'s
/// account wrote it, the only caller told "that message/poll was erased"; `Some(false)` for another
/// account's erased target, which takes the never-seen answer, so the text is never an author,
/// existence or erasure oracle. The author comes from the D-463 structural tombstone (a legacy
/// bare tombstone has none, so nobody is told) or, for a post, from its purged `post.create`.
pub fn erased_target_told(conn: &Connection, author: &str, id: &str) -> rusqlite::Result<Option<bool>> {
    if message_erased(conn, id)? {
        let own: bool = conn
            .prepare_cached(&format!("SELECT coalesce({} = ?2, 0)", message_account_sql("?1")))?
            .query_row(params![id, author], |r| r.get(0))?;
        return Ok(Some(own));
    }
    conn.prepare_cached(&format!(
        "SELECT max(account_id = ?2) FROM op
          WHERE entity_id = ?1 AND kind = 'post.create' AND {}
            AND NOT EXISTS (SELECT 1 FROM post WHERE id = ?1)",
        crate::data_locations::is_purged_sql("op")
    ))?
    .query_row(params![id, author], |r| r.get::<_, Option<bool>>(0))
}
