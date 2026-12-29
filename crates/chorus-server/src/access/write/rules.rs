//! What a live write may do in the chat or space it names (`docs/ACCESS.md` §2.5 to §2.11, G4 to G8): the chat's state,
//! who may speak, what the author's role allows, the special channels and slow mode. [`write_decision`] is asked by
//! [`super::judge`] alone, after the checks on what the op names ([`super::target`]).

use chorus_core::op::Op;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use super::denial::{LiveSite, UNKNOWN_PARENT, WriteDenial};
use super::owner::{foreign_space, foreign_space_denial};
use super::str_of;
use super::target::{self, channel_lacks_view, erased_target_text, perm_label};
use crate::access::chain::{message_channel, special_of};
use crate::access::rights::{can, can_space, is_member, role};
use crate::access::state::{PARENT_ERASED, READ_ONLY, chat_target};

/// Why `author` may not write `o` in the chat or space it names, at `now` (G4 to G8; threads the op's evaluation clock
/// into G7, so a bounded or future remap counts as it does then). A refusal (`forbidden`, `chat_read_only`), or the hold
/// of an edit whose message hasn't arrived yet. Only space scopes have permissions; a space that isn't projected yet
/// (its own `space.create`) is left to the scope rules. The live path only: a restore replay asks
/// [`super::owner::replay_refusal`] instead (`ACCESS.md` §2.2), so the holds here are built in the live mode.
pub fn write_decision(conn: &Connection, author: &str, o: &Op, now: i64) -> anyhow::Result<Option<WriteDenial>> {
    let Some(space) = o.scope.strip_prefix("space:") else { return Ok(None) };
    let row: Option<(String, Option<String>)> = conn
        .prepare_cached("SELECT owner_account_id, kind FROM space WHERE id = ?1")?
        .query_row([space], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((owner, kind)) = row else { return Ok(None) };
    // A send's destination channel is answered by `target_hold` before this (D-480): a hidden or
    // never-seen one is a live hold carrying the send text, one answer for both. A channel it *can*
    // see and that lives elsewhere is named as being elsewhere below (G5).
    // Whatever the op points at (a channel, a message, a thread's parent) must be in the op's own
    // space, whoever the author is: otherwise an op in one space could put a message, reaction,
    // pin or thread into another space's channel.
    if let Some(elsewhere) = foreign_space(conn, author, o, space, false)? {
        return Ok(Some(foreign_space_denial(elsewhere)));
    }
    // D3 r7 Group E / D3 r8 Opus 5: check channel `view` BEFORE erasure, edit-author, repeat-send /
    // channel-change / message-owner, and D-271 read-only checks so a hidden channel never leaks
    // whether a message exists, was purged, or whether the channel is closed.
    let view_channel = match chat_target(conn, o)? {
        Some(ch) => Some(ch),
        // every `message.*` op is judged against its message's channel before anything about the
        // message itself (D3 r7 Group E; round 6 finding 2): a hidden channel never reveals whether
        // the message exists, was purged, or is another account's private aside.
        None if o.kind.starts_with("message.") => crate::access::subject::of(o)
            .map(|m| message_channel(conn, m))
            .transpose()?
            .flatten()
            .map(|(c, _)| c)
            .filter(|c| !c.is_empty()),
        None => None,
    };
    if owner != author
        && let Some(channel) = view_channel
        && channel_lacks_view(conn, author, space, &channel)?
    {
        return Ok(Some(WriteDenial::live(
            LiveSite::WriteDecision,
            "forbidden",
            format!("you don't have the {} permission in this channel", perm_label(o)),
        )));
    }
    // A purged message has a structural tombstone but nothing mutable or pinnable (D-453, D-463):
    // refuse every `message.*` and `reaction.*` op naming one, after `view` and before the
    // `owner == author` bypass. `handover.ack` and `checklist.set` name message targets too.
    // Only the account that authored the erased target is told it was erased (`ACCESS.md` §2.3):
    // another account's erased target takes the never-seen answer, so a dependent write can never
    // use the refusal text as an author or existence oracle (D-443).
    if (o.kind.starts_with("message.")
        || o.kind.starts_with("reaction.")
        || matches!(o.kind.as_str(), "handover.ack" | "checklist.set"))
        && let Some(id) = crate::access::subject::of(o)
        && !id.is_empty()
        && let Some(told) = target::erased_target_told(conn, author, id)?
    {
        return Ok(Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", erased_target_text(o, told))));
    }
    // A distinct-op-id `message.send` / `message.forward` targeting an already-projected message
    // is always refused (D3 r8 / Opus 4 & Hydrogen 1), checked AFTER channel `view` (Opus 5):
    // exact op-id retries are already answered idempotently at `ingest.rs`.
    if matches!(o.kind.as_str(), "message.send" | "message.forward")
        && let Some(id) = crate::access::subject::of(o)
        && let Some((stored_channel, stored_owner)) = message_channel(conn, id)?
    {
        if stored_owner.as_deref().is_some_and(|sender| sender != author) {
            return Ok(Some(WriteDenial::live(
                LiveSite::WriteDecision,
                "forbidden",
                "that message belongs to another account",
            )));
        }
        if let Some(claimed) = str_of(&o.payload, "channel_id")
            && claimed != stored_channel
        {
            return Ok(Some(WriteDenial::live(
                LiveSite::WriteDecision,
                "forbidden",
                "a message's channel cannot be changed",
            )));
        }
        return Ok(Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", "that message already exists")));
    }
    // Only a message's author edits it, whoever they are to the space: `manage` moderates
    // (delete, restore, pin), it doesn't put words in someone else's mouth (D-073).
    // Checked AFTER channel `view` (Opus 5). An edit that arrives before its `message.send`
    // cannot have ownership, read-only, or speaker policy checked yet, so members/owners get a
    // retryable `unknown_parent` hold (D3 r7 Group C).
    if o.kind == "message.edit"
        && let Some(id) = crate::access::subject::of(o)
    {
        match message_channel(conn, id)? {
            Some((_, Some(sender))) if sender != author => {
                return Ok(Some(WriteDenial::live(
                    LiveSite::WriteDecision,
                    "forbidden",
                    "only its author can edit a message",
                )));
            }
            Some(_) => {}
            // (an erased message keeps its D-463 tombstone, so `message_channel` is `Some` for it;
            // `None` is an id never seen, and `target_hold` answers those first in a projected space)
            None => {
                return Ok(if is_member(conn, author, space)? {
                    WriteDenial::hold(false, UNKNOWN_PARENT, "that message isn't here yet", 30_000)
                } else {
                    Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", "no such message"))
                });
            }
        }
    }
    // `read.*` requires `view` on both `payload.channel_id` and `message_id`'s stored channel, and
    // must fail on purged message targets even for the space owner.
    if o.kind.starts_with("read.") {
        // The owner's `view` shortcut holds only for a channel the server already placed in the
        // op's own space (review r4 Opus high 1, r5 Kimi high 1): `foreign_space` lets an
        // unreachable `read.*` target in another space through to here so that it answers as an
        // unknown id, and every account owns a space (its internal one). Skipping `view` for an id
        // the server never saw would accept a hidden channel while refusing a never-seen one — a
        // channel-only `read.*` is a write target in its own right (`access/reference/gates.rs`),
        // so hidden and unknown must answer alike (`ACCESS.md` §2.3).
        let owner_here = |channel: &str| -> rusqlite::Result<bool> {
            Ok(owner == author
                && crate::access::chain::channel_space(conn, channel)?.as_deref() == Some(space)
                && !crate::access::chain::leaves_its_space(conn, channel)?)
        };
        if let Some(cid) = str_of(&o.payload, "channel_id")
            && !owner_here(cid)?
            && !can(conn, author, cid, "view")?
        {
            return Ok(Some(WriteDenial::live(
                LiveSite::WriteDecision,
                "forbidden",
                "you don't have the view permission in this channel",
            )));
        }
        // `read.*` is not hold-eligible, so `ACCESS.md` §2.3's never-seen answer for it is the
        // view-first text, for everyone (the owner too): an id the server never saw and another
        // account's erased message answer exactly alike (review r2 finding 8); only the erased
        // message's own author is told it was erased.
        const NEVER_SEEN: &str = "you don't have the view permission in this channel";
        if let Some(id) = crate::access::subject::of(o) {
            let Some((msg_ch, _)) = message_channel(conn, id)? else {
                return Ok(Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", NEVER_SEEN)));
            };
            if !owner_here(&msg_ch)? && !can(conn, author, &msg_ch, "view")? {
                return Ok(Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", NEVER_SEEN)));
            }
            if let Some(told) = target::erased_target_told(conn, author, id)? {
                return Ok(Some(WriteDenial::live(
                    LiveSite::WriteDecision,
                    "forbidden",
                    if told { "that message was erased" } else { NEVER_SEEN },
                )));
            }
        }
    }
    // `message.send`/`message.forward` referencing the author's own purged message via `reply_to`
    // or `forward_of_id` refuses with `"that message was erased"` (ACCESS.md §2.3, G4 before G6).
    if matches!(o.kind.as_str(), "message.send" | "message.forward") {
        for key in chorus_core::op::REFERENCE_KEYS {
            if let Some(mid) = str_of(&o.payload, key)
                && target::erased_target_told(conn, author, mid)? == Some(true)
            {
                return Ok(Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", "that message was erased")));
            }
        }
    }
    // G5 before G6: poll_close author & channel checks precede `read_only` on deleted chats.
    if o.kind == "message.poll_close"
        && let Some(id) = crate::access::subject::of(o)
        && let Some((stored_ch, stored_owner)) = message_channel(conn, id)?
    {
        if stored_owner.as_deref() != Some(author) {
            return Ok(Some(WriteDenial::live(
                LiveSite::WriteDecision,
                "forbidden",
                "only the poll's author can close it",
            )));
        }
        if !stored_ch.is_empty() && str_of(&o.payload, "channel_id") != Some(stored_ch.as_str()) {
            return Ok(Some(WriteDenial::live(
                LiveSite::WriteDecision,
                "forbidden",
                "a poll closes where it was posted",
            )));
        }
    }
    // G4/target liveness before G6: creating a thread requires a non-deleted, non-erased parent
    // message (`Fetch` target), even for the space owner (`ACCESS.md` §2.3, §2.7). `target::target_hold` has held one
    // that hasn't arrived.
    if o.kind == "channel.create"
        && let Some(parent) = str_of(&o.payload, "parent_message_id")
    {
        let deleted: Option<bool> = conn
            .prepare_cached("SELECT deleted_at IS NOT NULL FROM message WHERE id = ?1")?
            .query_row([parent], |r| r.get(0))
            .optional()?;
        let missing_text =
            |member: bool| if member { "the thread's message isn't here yet" } else { "no such message" };
        let is_space_member = || is_member(conn, author, space);
        match deleted {
            Some(false) => {}
            Some(true) => {
                return Ok(Some(WriteDenial::live(
                    LiveSite::WriteDecision,
                    "forbidden",
                    missing_text(is_space_member()?),
                )));
            }
            None => {
                if let Some(told) = target::erased_target_told(conn, author, parent)? {
                    let text = if told { "that message was erased" } else { missing_text(is_space_member()?) };
                    return Ok(Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", text)));
                }
                if !is_space_member()? {
                    return Ok(Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", "no such message")));
                }
            }
        }
    }
    // D-271 / D-273: an archived or deleted chat, a deleted space or an erased (purged) thread
    // parent is read-only for everyone who can see the chat, with its own code (`chat_read_only`)
    // and reason. A soft-deleted (restorable) parent leaves the thread open.
    if let Some(closed) = crate::access::state::of(conn, o)? {
        return Ok(Some(closed_denial(o, closed)));
    }
    // private chats (D-098) are a DM's only (D-155), but an exclusion is hard in any chat outside
    // our own space (D-264): `private_chat` still leaves `member_ids` alone outside a DM.
    if !matches!(kind.as_deref(), None | Some("internal"))
        && let Some(why) = crate::access::identity::speaker_denial(conn, author, o, space, kind.as_deref(), now)?
    {
        return Ok(Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", why)));
    }
    // Handover and Notes (D-132): the owner's alone, one live of each, never shared out
    if let Some(why) = special_denied(conn, author, o, space, &owner, kind.as_deref())? {
        return Ok(Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", why)));
    }
    // what an account shares in a space is its own business, and only shared spaces have it (D-133)
    if o.kind == "space.set_sharing" {
        return Ok(if kind.as_deref() != Some("shared") {
            Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", "only shared spaces have sharing settings"))
        } else if !is_member(conn, author, space)? {
            Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", "only the space's members can do that"))
        } else {
            None
        });
    }
    // D-442: threads nest at most 32 levels (enforced for every account, owner included).
    // For non-owners, verify `view` on the parent message's channel first so a hidden channel
    // never discloses thread depth.
    if o.kind == "channel.create"
        && let Some(parent) = str_of(&o.payload, "parent_message_id")
    {
        if owner != author
            && let Some((parent_ch, _)) = message_channel(conn, parent)?
            && !parent_ch.is_empty()
            && !can(conn, author, &parent_ch, "view")?
        {
            return Ok(Some(WriteDenial::live(
                LiveSite::WriteDecision,
                "forbidden",
                "you don't have the thread permission in this channel",
            )));
        }
        // D-271/D-463: a purged parent (or a chain through one) is erased: no new child thread,
        // for anyone. After the view check, so a hidden channel never discloses the parent's state.
        match crate::access::chain::check_new_thread_depth(conn, parent)? {
            Err(crate::access::chain::NewThreadRefusal::ParentErased) => {
                return Ok(Some(WriteDenial::live(LiveSite::ReadOnly, READ_ONLY, PARENT_ERASED)));
            }
            Err(crate::access::chain::NewThreadRefusal::TooDeep) => {
                return Ok(Some(WriteDenial::live(
                    LiveSite::WriteDecision,
                    crate::access::chain::TOO_DEEP_CODE,
                    crate::access::chain::TOO_DEEP_MESSAGE,
                )));
            }
            Ok(()) => {}
        }
    }
    // D-053 (G8): only a message's creator or its latest deleter restores it, whatever its role;
    // asked before the moderator permission, as the reference orders G8, so a non-deleter is told
    // why. `ingest` asks the same rule again for every other kind's restore.
    if o.kind == "message.restore"
        && let Some(id) = o.entity()
        && !chorus_core::restore::allowed(&o.kind, &o.scope, id, author, crate::oplog::for_entity(conn, id)?.iter())
    {
        return Ok(Some(WriteDenial::live(
            LiveSite::WriteDecision,
            "forbidden",
            "only the creator or deleting account may restore this item",
        )));
    }
    // The owner's shortcut holds only for a target the server placed in the op's own space (round
    // 7; the same rule r5/r6 applied to `read.*`): a `channel.*` op naming another space's channel
    // — or an id the log never saw — is judged by the target rules below, so an owner's answer can
    // never tell a hidden channel from a fresh id (`ACCESS.md` §2.3). `channel.create` is its own
    // new row, and a repeat create is refused by `foreign_space`'s structural guard.
    let owner_here = if o.kind.starts_with("channel.") && o.kind != "channel.create" {
        match o.entity() {
            // A channel the log never saw is an op that arrived before its create: accepted, as
            // before, so a device's create-then-set/delete batch converges whenever it lands
            // (§2.3's accepted create-only oracle). A channel the server placed in *another* space
            // is not the owner's to touch: the target rules below answer it.
            // Nor is a thread under another space's message anybody's to change.
            Some(id) => {
                crate::access::chain::channel_space(conn, id)?.is_none_or(|home| home == space)
                    && !crate::access::chain::leaves_its_space(conn, id)?
            }
            None => false,
        }
    } else {
        true
    };
    if owner == author && owner_here {
        return Ok(None);
    }
    let role = role(conn, author, space)?;
    // one answer to "is this account a member of the space" (D-443; review r3 medium 2): the
    // role row only says which role a member has
    let member = is_member(conn, author, space)?;
    // D-133: bringing someone else in takes `invite` (admins have it), in a shared space, and
    // only someone the inviter is connected to (as `POST /spaces/{id}/members` checks)
    if o.kind == "space.join"
        && let Some(invitee) = str_of(&o.payload, "account_id")
        && invitee != author
        && kind.as_deref() == Some("shared")
        && role.as_deref() != Some("admin")
    {
        return Ok(if !can_space(conn, author, space, "invite")? {
            Some(WriteDenial::live(
                LiveSite::WriteDecision,
                "forbidden",
                "you don't have the invite permission in this space",
            ))
        } else if !crate::spaces::connected(conn, author, invitee)? {
            Some(WriteDenial::live(
                LiveSite::WriteDecision,
                "forbidden",
                "you can only add people you follow or who follow you",
            ))
        } else {
            None
        });
    }
    let manager = role.as_deref() == Some("admin") || (kind.as_deref() == Some("dm") && member);
    let need = |channel: Option<&str>, perm: &str| -> anyhow::Result<Option<String>> {
        let Some(channel) = channel else { return Ok(Some("no such channel".into())) };
        Ok((!can(conn, author, channel, perm)?)
            .then(|| format!("you don't have the {perm} permission in this channel")))
    };
    // ACCESS.md §2.3: a hold-eligible op on a message the server has not seen yet is held for a
    // present member of the op's space (it may still arrive) and refused as never seen for anyone
    // else (review r2 finding 7). The owner returned above.
    let unarrived = || {
        if member {
            WriteDenial::hold(false, UNKNOWN_PARENT, "that message isn't here yet", 30_000)
        } else {
            Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", "no such message"))
        }
    };
    let p = &o.payload;
    let k = o.kind.as_str();
    let msg = match k {
        "space.leave" if str_of(p, "account_id") == Some(author) && member => None,
        _ if k.starts_with("space.") => {
            (!manager || kind.as_deref() == Some("dm")).then(|| "only the space's owner or an admin can do that".into())
        }
        "channel.create" => match str_of(p, "parent_message_id") {
            Some(parent) => match message_channel(conn, parent)? {
                Some((channel, _)) => need(Some(&channel), "thread")?,
                None => Some("the thread's message isn't here yet".into()),
            },
            None => (!manager).then(|| "only the space's owner or an admin can add channels".into()),
        },
        _ if k.starts_with("channel.") => need(o.entity(), "manage")?,
        // D-133: files, polls and asides each need their own permission on top of `send`
        "message.send" | "message.forward" => {
            let channel = chat_target(conn, o)?;
            let mut wanted = vec!["send"];
            if p.get("attachments").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) {
                wanted.push("attach");
            }
            if p.get("poll").is_some_and(|v| !v.is_null()) {
                wanted.push("poll");
            }
            if !crate::access::item::is_public(p.get("visibility")) {
                wanted.push("aside");
            }
            let mut refused = None;
            for perm in wanted {
                refused = need(channel.as_deref(), perm)?;
                if refused.is_some() {
                    break;
                }
            }
            refused
        }
        "message.pin" | "message.unpin" => {
            let channel =
                crate::access::subject::of(o).map(|m| message_channel(conn, m)).transpose()?.flatten().map(|(c, _)| c);
            if channel.is_none() {
                return Ok(unarrived());
            }
            need(channel.as_deref(), "pin")?
        }
        _ if k.starts_with("message.") => {
            let id = crate::access::subject::of(o).unwrap_or_default();
            match message_channel(conn, id)? {
                Some((channel, owner)) if owner.as_deref() == Some(author) => need(Some(&channel), "view")?,
                Some((channel, _)) => need(Some(&channel), "manage")?,
                None => return Ok(unarrived()),
            }
        }
        _ if k.starts_with("reaction.") => {
            let Some(id) = crate::access::subject::of(o) else {
                return Ok(Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", "no such message")));
            };
            match message_channel(conn, id)? {
                Some((channel, _)) => need(Some(&channel), "react")?,
                None => Some("no such message".into()),
            }
        }
        _ if k.starts_with("read.") => {
            let channel = match str_of(p, "channel_id") {
                Some(c) => Some(c.to_string()),
                None => {
                    str_of(p, "message_id").map(|m| message_channel(conn, m)).transpose()?.flatten().map(|(c, _)| c)
                }
            };
            need(channel.as_deref(), "view")?
        }
        // files are only ever reachable through a message someone may view
        _ if k.starts_with("attachment.") => None,
        _ => (!member).then(|| "only the space's members can do that".into()),
    };
    Ok(msg.map(|m| WriteDenial::live(LiveSite::WriteDecision, "forbidden", m)))
}

/// D-132's rules for the special channels, checked for every author, the space's owner included:
/// a role only on a new text channel in an internal space, by its owner, one live channel of each
/// role per space (a deleted one is restored, not made again); never shared out (no channel
/// overrides on one, and nobody else joins an internal space); a `handover` only on a message in
/// the `handover` channel; and an ack or tick only by the owner, as one of its own live members,
/// on a handover there (a tick on an item its checklist has). `Some(reason)`: refused.
fn special_denied(
    conn: &Connection,
    author: &str,
    o: &Op,
    space: &str,
    owner: &str,
    kind: Option<&str>,
) -> anyhow::Result<Option<String>> {
    let p = &o.payload;
    let refuse = |why: &str| Ok(Some(why.to_string()));
    match o.kind.as_str() {
        "channel.create" => {
            let Some(special) = str_of(p, "special") else { return Ok(None) };
            if kind != Some("internal") || author != owner {
                return refuse("only a system's own space has Handover and Notes");
            }
            if live_special(conn, space, special, o.entity())? {
                return Ok(Some(format!("this space already has its {special} channel; restore it instead")));
            }
        }
        "channel.restore" => {
            if let Some(id) = o.entity()
                && let Some(special) = special_of(conn, id)?
                && live_special(conn, space, &special, Some(id))?
            {
                return Ok(Some(format!("this space already has another {special} channel")));
            }
        }
        "channel.set_permission" => {
            if o.entity().map(|c| special_of(conn, c)).transpose()?.flatten().is_some() {
                return refuse("Handover and Notes are never shared");
            }
        }
        "space.join" if kind == Some("internal") => {
            if str_of(p, "account_id").is_some_and(|a| a != owner) {
                return refuse("a system's own space is never shared; share a channel instead");
            }
        }
        "message.send" if p.get("handover").is_some_and(|h| !h.is_null()) => {
            let channel = str_of(p, "channel_id").map(|c| special_of(conn, c)).transpose()?.flatten();
            if channel.as_deref() != Some("handover") || author != owner {
                return refuse("a handover goes in the Handover channel");
            }
        }
        "handover.ack" | "checklist.set" => {
            if author != owner {
                return refuse("only the system takes its own handovers");
            }
            let row: Option<(Option<String>, Option<String>)> = conn
                .prepare_cached(
                    "SELECT c.special, m.handover FROM message m JOIN channel c ON c.id = m.channel_id
                     WHERE m.id = ?1 AND m.deleted_at IS NULL",
                )?
                .query_row([o.entity().unwrap_or_default()], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let def = match row {
                Some((Some(special), Some(h))) if special == "handover" => {
                    serde_json::from_str::<Value>(&h).ok().and_then(|h| chorus_core::handover::definition(&h))
                }
                _ => None,
            };
            let Some(def) = def else { return refuse("no such handover") };
            let own: bool = conn
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM member WHERE id = ?1 AND account_id = ?2 AND deleted_at IS NULL)",
                )?
                .query_row(params![str_of(p, "member_id").unwrap_or_default(), author], |r| r.get(0))?;
            if !own {
                return refuse("a handover is taken as one of the system's own members");
            }
            if o.kind == "checklist.set" && !def.checklist.iter().any(|i| Some(i.id.as_str()) == str_of(p, "item_id")) {
                return refuse("that handover's checklist has no such item");
            }
        }
        _ => {}
    }
    Ok(None)
}

/// Is there a live (not deleted) channel with this role in the space, other than `except`?
fn live_special(conn: &Connection, space: &str, special: &str, except: Option<&str>) -> rusqlite::Result<bool> {
    conn.prepare_cached(
        "SELECT EXISTS (SELECT 1 FROM channel WHERE space_id = ?1 AND special = ?2 AND deleted_at IS NULL
                          AND id <> coalesce(?3, ''))",
    )?
    .query_row(params![space, special, except], |r| r.get(0))
}

/// The G6 refusal for a closed chat ([`crate::access::state::of`]): D-271's `chat_read_only` with
/// its reason, or, for a thread whose parent row is absent, the write's own permission text
/// (`ACCESS.md` §2.3: never-seen and hidden answer alike; review r4 high 1).
fn closed_denial(o: &Op, closed: crate::access::state::Closed) -> WriteDenial {
    match closed {
        crate::access::state::Closed::ReadOnly(why) => WriteDenial::live(LiveSite::ReadOnly, READ_ONLY, why),
        crate::access::state::Closed::ParentUnknown => WriteDenial::live(
            LiveSite::ReadOnly,
            "forbidden",
            format!("you don't have the {} permission in this channel", perm_label(o)),
        ),
    }
}

/// Longest slow mode a channel can set: 6 hours.
pub const SLOW_MODE_MAX_S: u64 = 6 * 3600;

/// Slow mode (SPEC §5.1, OPEN_QUESTIONS Q17 default): a channel's `settings.slow_mode_s` lets each
/// account send one message there every so many seconds, counted on the server's clock when the
/// sends arrive (`received_at`) — a message written offline at 10:00 and synced at 12:00 counts
/// at 12:00, and a device syncing several at once gets the later ones refused. Accounts that may
/// `manage` the channel (its space's owner and admins) are exempt. `Some(reason)` = refused.
pub fn slow_mode(conn: &Connection, author: &str, o: &Op, now: i64) -> anyhow::Result<Option<(String, i64)>> {
    if !matches!(o.kind.as_str(), "message.send" | "message.forward") {
        return Ok(None);
    }
    let Some(channel) = str_of(&o.payload, "channel_id") else { return Ok(None) };
    let settings: Option<String> = conn
        .prepare_cached("SELECT settings FROM channel WHERE id = ?1")?
        .query_row([channel], |r| r.get(0))
        .optional()?;
    let seconds = settings
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("slow_mode_s").and_then(Value::as_u64))
        .unwrap_or(0)
        .min(SLOW_MODE_MAX_S);
    if seconds == 0 || can(conn, author, channel, "manage")? {
        return Ok(None);
    }
    let last: Option<i64> = conn
        .prepare_cached("SELECT max(received_at) FROM message WHERE channel_id = ?1 AND account_id = ?2")?
        .query_row(params![channel, author], |r| r.get(0))?;
    let wait = last.map_or(0, |at| at + seconds as i64 * 1000 - now);
    Ok((wait > 0).then(|| {
        (format!("slow mode: one message every {seconds} s here; sending in {} s", (wait + 999) / 1000), wait)
    }))
}
