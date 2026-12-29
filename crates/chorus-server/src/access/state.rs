//! `access::state` (`docs/ACCESS.md` §2.10, G6 State, §4.1): is the chat a write lands in closed?
//! D-271's archived, deleted, deleted-space and erased-parent answers, read over the chain walk.
//! Formerly `perms::read_only` and its target resolution.

use chorus_core::op::Op;
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

use crate::access::chain::message_channel;

/// The chat a speaking write (`message.send`/`forward`/`edit`, `reaction.*`) goes into: for a
/// send/forward targeting an already-projected message, the stored message's channel (D3 r7 Group
/// C / Astra 6: omitting `channel_id` on a repeat send cannot detach it from its chat); otherwise
/// the send's `payload.channel_id`, or the channel of the message an edit or reaction changes.
/// `None` for other ops and unprojected edit/reaction targets.
pub(crate) fn chat_target(conn: &Connection, o: &Op) -> rusqlite::Result<Option<String>> {
    let p = &o.payload;
    let target = |id: Option<&str>| -> rusqlite::Result<Option<String>> {
        Ok(match id {
            Some(m) => message_channel(conn, m)?.map(|(c, _)| c),
            None => None,
        })
    };
    match o.kind.as_str() {
        "message.send" | "message.forward" => {
            if let Some(existing) = target(crate::access::subject::of(o))? {
                return Ok(Some(existing));
            }
            Ok(p.get("channel_id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string))
        }
        "message.edit" | "reaction.add" | "reaction.remove" => target(crate::access::subject::of(o)),
        _ => Ok(None),
    }
}

/// Target channel and archive-sensitivity for [`of`] (G6 State): speaking writes
/// (`check_archived = true`) are refused in both archived and deleted chats; non-speaking chat
/// actions (`delete`, `restore`, `pin`, `unpin`, `poll_close`, thread `channel.create`) are
/// refused in deleted chats, deleted spaces, and erased-parent threads (`check_archived = false`),
/// staying allowed in archived chats (`ACCESS.md` §2.10).
fn state_target(conn: &Connection, o: &Op) -> rusqlite::Result<Option<(String, bool)>> {
    let message_ch = |id: Option<&str>| -> rusqlite::Result<Option<String>> {
        Ok(match id {
            Some(m) => message_channel(conn, m)?.map(|(c, _)| c),
            None => None,
        })
    };
    match o.kind.as_str() {
        "message.send" | "message.forward" | "message.edit" | "reaction.add" | "reaction.remove" => {
            Ok(chat_target(conn, o)?.map(|ch| (ch, true)))
        }
        "message.delete" | "message.restore" | "message.pin" | "message.unpin" | "message.poll_close" => {
            Ok(message_ch(crate::access::subject::of(o))?.map(|ch| (ch, false)))
        }
        "channel.create" => {
            Ok(message_ch(crate::access::subject::thread_parent(o).filter(|s| !s.is_empty()))?.map(|ch| (ch, false)))
        }
        _ => Ok(None),
    }
}

/// D-271's refusal code: the chat is read-only for everyone. The op lands in Sync issues with the
/// reason, so a message written offline before the change is never silently lost.
pub const READ_ONLY: &str = "chat_read_only";

const ARCHIVED: &str = "This channel was archived";

const DELETED: &str = "This channel was deleted";

const SPACE_DELETED: &str = "This space was deleted";

pub(crate) const PARENT_ERASED: &str = "The message this thread belongs to was deleted";

const GONE: &str = "This thread's chat can't be found";

/// Why [`of`] closes a write's chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closed {
    /// D-271's read-only chat ([`READ_ONLY`]), with the text that says why.
    ReadOnly(&'static str),
    /// A thread whose parent message row is absent: the hidden-or-unknown answer, the write's own
    /// permission text with code `forbidden` (the write side words it, `perms`).
    ParentUnknown,
}

/// D-271 (owner, 2026-11-22) + ACCESS.md §2.10: why a write is refused because its chat is
/// read-only, for every account, in a DM or shared space (an internal space is the account's own
/// and keeps its rules, but for a thread that leaves it). Deleted spaces, deleted channels, and erased-parent threads close all
/// chat writes (`state_target`); archived channels close only speaking writes. A chain that leaves
/// the space or loops is closed too, with its own text. An unprojected target is an early reference
/// and is left alone, as is a target in another space (`foreign_space` refuses that). Each hop is
/// a primary-key lookup.
/// A thread's parent whose row is absent (the thread arrived first) is **not** a deleted parent:
/// only a hop that resolved through a purge tombstone proves erasure (`has_purged_parent`) and
/// keeps "was deleted". An absent parent is the hidden-or-unknown case (ACCESS.md 2.3), answered
/// with the permission text ([`Closed::ParentUnknown`]), so a space's owner never learns from the
/// wording that the parent had existed (review r4 high 1, second half).
pub fn of(conn: &Connection, o: &Op) -> anyhow::Result<Option<Closed>> {
    let Some(space) = o.scope.strip_prefix("space:") else { return Ok(None) };
    let row: Option<(Option<String>, bool)> = conn
        .prepare_cached("SELECT kind, deleted_at IS NOT NULL FROM space WHERE id = ?1")?
        .query_row([space], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((kind, space_deleted)) = row else { return Ok(None) };
    let Some((channel, check_archived)) = state_target(conn, o)? else { return Ok(None) };
    let outcome = crate::access::chain::walk(conn, &channel)?;
    if matches!(kind.as_deref(), None | Some("internal")) {
        // an account's own space has no closed chats, but a thread under another space's message is damaged there too
        let torn = matches!(outcome, crate::access::chain::WalkOutcome::CrossSpace { .. });
        return Ok(torn.then_some(Closed::ReadOnly(GONE)));
    }
    if matches!(outcome, crate::access::chain::WalkOutcome::MissingChannel) {
        return Ok(None);
    }
    if let Some(first) = outcome.hops().first()
        && let Some(home) = first.channel.space_id.as_deref()
        && home != space
    {
        return Ok(None);
    }
    if space_deleted {
        return Ok(Some(Closed::ReadOnly(SPACE_DELETED)));
    }
    for step in outcome.hops() {
        if step.channel.deleted {
            return Ok(Some(Closed::ReadOnly(DELETED)));
        }
        if check_archived && step.channel.archived {
            return Ok(Some(Closed::ReadOnly(ARCHIVED)));
        }
    }
    // D-271/D-463: a purged parent keeps its thread's structure for reading, never for writing.
    if outcome.has_purged_parent() {
        return Ok(Some(Closed::ReadOnly(PARENT_ERASED)));
    }
    match outcome {
        crate::access::chain::WalkOutcome::Root { space_id, .. } if space_id == space => Ok(None),
        // An absent parent row is the never-seen answer, not the deleted one (review r4 high 1):
        // only `has_purged_parent` above proves erasure.
        crate::access::chain::WalkOutcome::MissingParentMessage { .. } => Ok(Some(Closed::ParentUnknown)),
        _ => Ok(Some(Closed::ReadOnly(GONE))),
    }
}
