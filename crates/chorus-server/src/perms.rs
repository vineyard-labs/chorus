//! Channel permissions (M5.10, D-047, SPEC §5.1): one rule, [`can_sql`], used by every path that
//! lets an account write to, receive, search or fetch something in a channel.
//!
//! - **Roles.** A space's owner (`space.owner_account_id`) can do everything, and so can an
//!   `admin`. The built-in `member` role may `view`, `send`, `react`, `thread` and `pin`;
//!   `read_only` may `view` and `react`; a custom role (`space.roles`, `{id, name, perms}`) has
//!   the perms it lists. In a DM every participant can do everything.
//! - **Overrides** (`channel_permission`, from `channel.set_permission`): per channel, for an
//!   account, for a role, or for the role `everyone` (every member of the space). The most
//!   specific level that says anything about a permission decides: account, then the account's
//!   role, then `everyone`, then the role's base. At one level, deny beats allow.
//! - **Every permission needs `view`.** A thread has its root channel's permissions: its parent
//!   message's channel's, up through every thread above it ([`root_sql`]).
//! - **Guests.** An account override that allows `view` works for an account that isn't in the
//!   space at all: that is how one internal channel is shared with a partner. The server grants
//!   such a guest the space's scope ([`refresh_guest`]) and the sync rule
//!   (`visibility::op_visible_to`) lets through only the channels it may view, plus the space's
//!   name. Guests have no role, so only account overrides apply to them.
//! - An unknown channel grants nothing (ops that name it wait until it arrives).
//! - **Special channels** (D-132: Handover, Notes to ourselves) are the space owner's alone,
//!   whatever any override or membership says, and nothing can share them out
//!   ([`special_denied`]).

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

pub use chorus_core::identity::access::Kept;
use chorus_core::identity::access::Speakers;
use chorus_core::op::Op;

/// Every permission (D-133: the core list, `chorus_core::perms::PERMISSIONS`).
pub use chorus_core::perms::PERMISSIONS as PERMS;
use chorus_core::perms::{IMPLIED, SPACE_ONLY};

/// SQL: does an override at one level (`target_type`/`target_id` as SQL) allow or deny `perm`?
/// `table`/`key`/`place` say where: a channel's (`channel_permission`, `perm_c.id`) or the whole
/// space's (`space_permission`, the space's id). (Aliases start with `perm_`: the rule is nested in
/// queries with their own `c`, `m`, `s`…)
fn override_sql(
    table: &str,
    key: &str,
    place: &str,
    list: &str,
    target_type: &str,
    target_id: &str,
    perm: &str,
) -> String {
    format!(
        "EXISTS (SELECT 1 FROM {table} perm_o, json_each(perm_o.{list}) perm_x
                 WHERE perm_o.{key} = {place} AND perm_o.target_type = '{target_type}'
                   AND perm_o.target_id = {target_id} AND perm_x.value = '{perm}')"
    )
}

/// SQL boolean: the role's base set has `perm` (`chorus_core::perms::base`), for the role in the
/// SQL expression `role` of the space whose `roles` column is `roles`.
fn base_sql(role: &str, roles: &str, perm: &str) -> String {
    let has = |r: &str| chorus_core::perms::base(r, &serde_json::Value::Null).contains(&perm);
    let listed = if IMPLIED.contains(&perm) { "" } else { "AND perm_rp.value = '{perm}'" }.replace("{perm}", perm);
    let perms = if IMPLIED.contains(&perm) { "" } else { ", json_each(perm_r.value, '$.perms') perm_rp" };
    format!(
        "CASE WHEN {role} = 'admin' THEN 1
              WHEN {role} = 'member' THEN {member}
              WHEN {role} = 'read_only' THEN {read_only}
              ELSE EXISTS (SELECT 1 FROM json_each(CASE WHEN json_valid({roles}) THEN {roles} ELSE '[]' END) perm_r{perms}
                           WHERE json_extract(perm_r.value, '$.id') = {role} {listed}) END",
        member = u8::from(has("member")),
        read_only = u8::from(has("read_only")),
    )
}

/// One permission, without the `view` requirement (DATA_MODEL §4.4, `chorus_core::perms::resolve`).
fn one_sql(account: &str, channel: &str, perm: &str) -> String {
    assert!(PERMS.contains(&perm) && !SPACE_ONLY.contains(&perm), "not a channel permission: {perm}");
    let ch = |list: &str, t: &str, id: &str| {
        override_sql("channel_permission", "channel_id", "perm_c.id", list, t, id, perm)
    };
    let sp =
        |list: &str, t: &str, id: &str| override_sql("space_permission", "space_id", "perm_s.id", list, t, id, perm);
    format!(
        "coalesce((SELECT CASE
            WHEN perm_s.owner_account_id = {account} THEN 1
            WHEN perm_c.special IS NOT NULL THEN 0
            WHEN perm_sm.role IS NOT NULL AND perm_s.kind = 'dm' THEN 1
            WHEN perm_sm.role = 'admin' THEN 1
            WHEN {acct_deny} THEN 0
            WHEN {acct_allow} THEN 1
            WHEN perm_sm.role IS NULL THEN 0
            WHEN {sp_acct_deny} THEN 0
            WHEN {sp_acct_allow} THEN 1
            WHEN {role_deny} THEN 0
            WHEN {role_allow} THEN 1
            WHEN {sp_role_deny} THEN 0
            WHEN {sp_role_allow} THEN 1
            WHEN {all_deny} THEN 0
            WHEN {all_allow} THEN 1
            WHEN {sp_all_deny} THEN 0
            WHEN {sp_all_allow} THEN 1
            ELSE {base}
          END
          FROM channel perm_c JOIN space perm_s ON perm_s.id = perm_c.space_id
          LEFT JOIN space_member perm_sm
            ON perm_sm.space_id = perm_s.id AND perm_sm.account_id = {account} AND perm_sm.is_present
          WHERE perm_c.id = {root}), 0)",
        root = root_sql(channel),
        acct_deny = ch("deny", "account", account),
        acct_allow = ch("allow", "account", account),
        sp_acct_deny = sp("deny", "account", account),
        sp_acct_allow = sp("allow", "account", account),
        role_deny = ch("deny", "role", "perm_sm.role"),
        role_allow = ch("allow", "role", "perm_sm.role"),
        sp_role_deny = sp("deny", "role", "perm_sm.role"),
        sp_role_allow = sp("allow", "role", "perm_sm.role"),
        all_deny = ch("deny", "role", "'everyone'"),
        all_allow = ch("allow", "role", "'everyone'"),
        sp_all_deny = sp("deny", "role", "'everyone'"),
        sp_all_allow = sp("allow", "role", "'everyone'"),
        base = base_sql("perm_sm.role", "perm_s.roles", perm),
    )
}

/// SQL: the channel whose permissions the channel (an SQL expression) has. Delegates to the single
/// bounded thread-ancestry SQL generator in [`crate::ancestry::root_channel_sql`] (D-442, D-443).
pub(crate) fn root_sql(channel: &str) -> String {
    crate::ancestry::root_channel_sql(channel)
}

/// SQL boolean: may the account (an SQL expression, e.g. `?2`) use `perm` in the channel (an SQL
/// expression, e.g. `m.channel_id`)? `perm` is a channel permission (not in `SPACE_ONLY`).
pub fn can_sql(account: &str, channel: &str, perm: &str) -> String {
    if perm == "view" {
        one_sql(account, channel, "view")
    } else {
        format!("({} AND {})", one_sql(account, channel, perm), one_sql(account, channel, "view"))
    }
}

/// [`can_sql`] for one account and channel.
pub fn can(conn: &Connection, account: &str, channel: &str, perm: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(&format!("SELECT {}", can_sql("?1", "?2", perm)))?
        .query_row(params![account, channel], |r| r.get(0))
}

/// SQL boolean: may the account use the whole-space permission `perm` (`invite`, `history`) in the
/// space (SQL expressions)? Only the space levels count; there is no `view` requirement. Aliases
/// differ from [`can_sql`]'s so the two can nest.
pub fn can_space_sql(account: &str, space: &str, perm: &str) -> String {
    assert!(SPACE_ONLY.contains(&perm), "not a space permission: {perm}");
    let sp =
        |list: &str, t: &str, id: &str| override_sql("space_permission", "space_id", "perm_ss.id", list, t, id, perm);
    format!(
        "coalesce((SELECT CASE
            WHEN perm_ss.owner_account_id = {account} THEN 1
            WHEN perm_ssm.role IS NOT NULL AND perm_ss.kind = 'dm' THEN 1
            WHEN perm_ssm.role = 'admin' THEN 1
            WHEN perm_ssm.role IS NULL THEN 0
            WHEN {acct_deny} THEN 0
            WHEN {acct_allow} THEN 1
            WHEN {role_deny} THEN 0
            WHEN {role_allow} THEN 1
            WHEN {all_deny} THEN 0
            WHEN {all_allow} THEN 1
            ELSE {base}
          END
          FROM space perm_ss LEFT JOIN space_member perm_ssm
            ON perm_ssm.space_id = perm_ss.id AND perm_ssm.account_id = {account} AND perm_ssm.is_present
          WHERE perm_ss.id = {space}), 0)",
        acct_deny = sp("deny", "account", account),
        acct_allow = sp("allow", "account", account),
        role_deny = sp("deny", "role", "perm_ssm.role"),
        role_allow = sp("allow", "role", "perm_ssm.role"),
        all_deny = sp("deny", "role", "'everyone'"),
        all_allow = sp("allow", "role", "'everyone'"),
        base = base_sql("perm_ssm.role", "perm_ss.roles", perm),
    )
}

/// [`can_space_sql`] for one account and space.
pub fn can_space(conn: &Connection, account: &str, space: &str, perm: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(&format!("SELECT {}", can_space_sql("?1", "?2", perm)))?
        .query_row(params![account, space], |r| r.get(0))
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

/// The space's owner, or an account present in it (not a guest of one of its channels).
pub fn is_member(conn: &Connection, account: &str, space: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(
        "SELECT EXISTS (SELECT 1 FROM space WHERE id = ?2 AND owner_account_id = ?1)
             OR EXISTS (SELECT 1 FROM space_member WHERE space_id = ?2 AND account_id = ?1 AND is_present)",
    )?
    .query_row(params![account, space], |r| r.get(0))
}

fn role(conn: &Connection, account: &str, space: &str) -> rusqlite::Result<Option<String>> {
    conn.prepare_cached("SELECT role FROM space_member WHERE space_id = ?1 AND account_id = ?2 AND is_present")?
        .query_row(params![space, account], |r| r.get(0))
        .optional()
}

/// The one answer to "which channel is this message in, and who sent it" for permission checks
/// (D-443, round 4 finding 4): the projected row or the purged tombstone that keeps both fields
/// (D-463). An unknown id is `None` (an early reference).
fn message_channel(conn: &Connection, message: &str) -> rusqlite::Result<Option<(String, Option<String>)>> {
    let sql = format!(
        "SELECT coalesce({}, ''), {} WHERE {}",
        crate::visibility::message_channel_sql("?1"),
        crate::visibility::message_account_sql("?1"),
        crate::visibility::message_known_sql("?1"),
    );
    conn.prepare_cached(&sql)?.query_row([message], |r| Ok((r.get::<_, String>(0)?, r.get(1)?))).optional()
}

/// The refusal text for a write naming an erased target (`ACCESS.md` §2.3), given
/// `visibility::erased_target_told` (`told`: the caller's account wrote it): only that account is
/// told it was erased; every other caller gets the never-seen answer, so the text never becomes an
/// author or existence oracle (D-443, D-446).
fn erased_target_text(o: &Op, told: bool) -> &'static str {
    if !told {
        return "no such message";
    }
    if matches!(o.kind.as_str(), "poll.vote" | "poll.nudge" | "message.poll_close") {
        "that poll was erased"
    } else {
        "that message was erased"
    }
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

/// The refusal text for a write [`crate::visibility::related_write_refusal`] stopped, from the op's
/// kind and which target failed only (`ACCESS.md` §2.3; review r3 high 1): `read.*` (never
/// hold-eligible) and a write into a channel whose chain the author may not see take the
/// permission text a never-seen target gets, and so does a hidden `reply_to`/`forward_of_id` of the
/// author's own (§2.3's own-target row); another account's is "no such message"; anything else
/// the author may not see stays "that item is private".
pub(crate) fn related_refusal_text(o: &Op, refusal: crate::visibility::RelatedRefusal) -> String {
    use crate::visibility::RelatedRefusal::{Channel, Item, OwnReference, Post, Reference};
    match refusal {
        _ if o.kind.starts_with("read.") => "you don't have the view permission in this channel".into(),
        Channel | OwnReference => format!("you don't have the {} permission in this channel", perm_label(o)),
        Reference => "no such message".into(),
        Post => "that post isn't here yet".into(),
        Item => "that item is private".into(),
    }
}

/// The typed answer for a [`crate::visibility::related_write_refusal`]: a post reference the
/// author may not read or that the server has not seen is an account-scoped `unknown_parent` hold
/// (`ACCESS.md` §2.3, round 7; live only, §2.2 — a restore replay passes it), every other refusal
/// stays the permanent text.
pub(crate) fn related_refusal_denial(
    conn: &Connection,
    author: &str,
    o: &Op,
    refusal: crate::visibility::RelatedRefusal,
    preserved: bool,
) -> anyhow::Result<Option<WriteDenial>> {
    if refusal == crate::visibility::RelatedRefusal::Post {
        // §2.3's two rows for a post target: an `account:`-scoped op holds for anyone (a quote, a
        // repost, a highlight, a post reaction); a space-scoped one (a post reaction sent in a
        // channel) holds for the space's owner or a present member and is "no such message" for
        // anyone else — the same pair `target_hold` answers for a message.
        let member = match o.scope.strip_prefix("space:") {
            Some(space) => is_member(conn, author, space)?,
            None => true,
        };
        return Ok(if member {
            WriteDenial::hold(preserved, "unknown_parent", "that post isn't here yet", 30_000)
        } else {
            Some(WriteDenial::live(LiveSite::RelatedReach, "forbidden", "no such message"))
        });
    }
    Ok(Some(WriteDenial::live(LiveSite::RelatedReach, "forbidden", related_refusal_text(o, refusal))))
}

/// Whether a `message.send`/`message.forward`'s destination channel is outside its author's view —
/// hidden by its space, its permissions or its thread's chain, or an id the log never saw
/// (`ACCESS.md` §2.3, D-480). One predicate for the hold [`target_hold`] answers and for the
/// reference-graph door (`visibility::related_write_refusal`), so the two can never disagree. An
/// unprojected op space has no standing to judge (§2.3 reads the author's standing in the op's own
/// space), and a fresh id there is the pre-1b pass it always was (`ACCESS.md` §6.3).
pub(crate) fn destination_hidden(
    conn: &Connection,
    author: &str,
    space: &str,
    channel: &str,
) -> rusqlite::Result<bool> {
    let space_projected: bool =
        conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM space WHERE id = ?1)")?.query_row([space], |r| r.get(0))?;
    Ok(match crate::ancestry::channel_space(conn, channel)? {
        // a channel the log never saw (or a row with no space): unknown, answered like a hidden one
        None => space_projected,
        Some(_) => {
            !can(conn, author, channel, "view")? || !crate::visibility::channel_accessible(conn, author, channel)?
        }
    })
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
    if !projected {
        return Ok(None);
    }
    // `ACCESS.md` §2.3 (D-480): a send/forward into a destination channel the author may not see —
    // hidden by its space, its permissions or its thread's chain — or that the log never saw takes
    // ONE answer, before the owner's shortcut and before any reference is read: an `unknown_parent`
    // hold carrying the send text. The hold is what keeps an honest early-arriving send (a device's
    // channel create still on its way) instead of losing it, and the two halves cannot be told
    // apart. A device that gives up at §2.3's hold cap files the send-permission refusal this hold
    // carries, the same for both halves.
    if matches!(o.kind.as_str(), "message.send" | "message.forward")
        && let Some(ch) = str_of(&o.payload, "channel_id")
        && destination_hidden(conn, author, space, ch)?
    {
        return Ok(WriteDenial::hold(
            preserved,
            "unknown_parent",
            format!("you don't have the {} permission in this channel", perm_label(o)),
            30_000,
        ));
    }
    let (target, fetch) = match o.kind.as_str() {
        "message.edit" | "message.delete" | "message.restore" | "message.pin" | "message.unpin"
        | "message.poll_close" | "handover.ack" | "checklist.set" => (message_target(o), false),
        "reaction.add" | "reaction.remove" if str_of(&o.payload, "target_type") != Some("post") => {
            (message_target(o), false)
        }
        "channel.create" => (str_of(&o.payload, "parent_message_id"), true),
        _ => return Ok(None),
    };
    let Some(id) = target.filter(|t| !t.is_empty()) else { return Ok(None) };
    let never_seen = || -> rusqlite::Result<Option<WriteDenial>> {
        Ok(if is_member(conn, author, space)? {
            let text = if o.kind == "channel.create" {
                "the thread's message isn't here yet"
            } else {
                "that message isn't here yet"
            };
            WriteDenial::hold(preserved, "unknown_parent", text, 30_000)
        } else {
            Some(WriteDenial::live(LiveSite::TargetHold, "forbidden", "no such message"))
        })
    };
    if let Some(told) = crate::visibility::erased_target_told(conn, author, id)? {
        return Ok(if told {
            Some(WriteDenial::live(LiveSite::TargetHold, "forbidden", erased_target_text(o, true)))
        } else {
            never_seen()?
        });
    }
    // §2.3: an id never seen takes the same answer for everyone of a standing, the space's owner
    // included (review r3 high 3: §6.3 stages only `reply_to`/`forward_of_id` for slice 1b).
    let Some((channel, sender)) = message_channel(conn, id)? else { return Ok(never_seen()?) };
    // A broken chain (a parent row gone without its D-463 tombstone, a cycle, a foreign hop) is a
    // damaged input: its answers stay with the later rules until slice 1b (ACCESS.md §6.3).
    if !matches!(crate::ancestry::walk(conn, &channel)?, crate::ancestry::WalkOutcome::Root { .. }) {
        return Ok(None);
    }
    if crate::visibility::write_target_visible(conn, author, id, fetch)? {
        return Ok(None);
    }
    if sender.as_deref() == Some(author) {
        return Ok(Some(WriteDenial::live(
            LiveSite::TargetHold,
            "forbidden",
            format!("you don't have the {} permission in this channel", perm_label(o)),
        )));
    }
    Ok(never_seen()?)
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
/// and ancestry (`visibility::message_accessible`) **and** root `view` on its stored channel. The
/// item check alone omits root `view`, so a public message in a space the author never joined
/// passed it; `read.*` is not hold-eligible, so its hidden-or-unknown answer must be one text
/// (`ACCESS.md` 2.3, review r4 high 1: one read-side rule for both).
fn read_target_reachable(conn: &Connection, author: &str, id: &str) -> anyhow::Result<bool> {
    if !crate::visibility::message_accessible(conn, author, id)? {
        return Ok(false);
    }
    let Some(channel) = message_channel(conn, id)?.map(|(c, _)| c).filter(|c| !c.is_empty()) else {
        return Ok(false);
    };
    let home = crate::ancestry::channel_space(conn, &channel)?.unwrap_or_default();
    Ok(!channel_lacks_view(conn, author, &home, &channel)?)
}

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// The message a message/reaction/read op acts on: `chorus_core::op::message_subject` (D3 r7
/// Group A), shared across validation, permissions, foreign-space, related-write, and sync
/// visibility so every site follows the projector's rule.
fn message_target(o: &Op) -> Option<&str> {
    chorus_core::op::message_subject(o)
}

pub use denial::{Gate, LiveSite, RefusalClass, RefusalSite, StandingSite, WriteDenial};

/// `WriteDenial` and its constructors, sealed in their own module (`ACCESS.md` §2.2, review r9
/// medium 3): the private `sealed` field means no code outside this module — the rest of
/// `perms` included — can build a denial with a struct literal, so every refusal goes through
/// [`WriteDenial::standing`], [`WriteDenial::live`] / [`WriteDenial::live_if`] or
/// [`WriteDenial::hold`] and names its class. The §6.5 scan fails on the old unclassified
/// constructors and on a literal anywhere else.
mod denial {
    /// Refusal or retryable hold returned by [`super::write_decision`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct WriteDenial {
        pub code: &'static str,
        pub message: String,
        pub retry_after_ms: Option<i64>,
        sealed: Seal,
    }

    /// The seal: private to this module, so a `WriteDenial` literal compiles only here
    /// (`#[non_exhaustive]` would not stop the rest of the crate).
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Seal;

    /// The gate whose refusal a [`RefusalSite`] is (`ACCESS.md` §2.2): G0 shape and ownership, G1
    /// standing and G5's same-space and reference checks are asked again in a restore replay; a site
    /// elsewhere in the gate order is live-only.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub enum Gate {
        G0,
        G1,
        G5,
    }

    /// Whether a site's refusal stands in both modes (`Standing`) or only in live mode (`Live`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub enum RefusalClass {
        Standing(Gate),
        Live,
    }

    /// Every refusal site on the write path that `ingest` can reach, declared once with its class
    /// (`ACCESS.md` §2.2). The macro makes three enums from one list: [`StandingSite`] (the only
    /// argument [`WriteDenial::standing`] takes), [`LiveSite`] (the only argument [`WriteDenial::live`]
    /// takes) and [`RefusalSite`], the registry of both. A refusal therefore cannot be built without
    /// naming its class, and a class mismatch is a type error, not a runtime check. The differential
    /// table test iterates [`RefusalSite::ALL`] and needs a row for every variant (an exhaustive
    /// `match` in `access_damaged`), so a new site without a replay row does not compile (review r9
    /// medium 3); the §6.5 scan fails on a refusal built any other way.
    macro_rules! refusal_sites {
    (
        standing { $( $s:ident => $gate:ident ),+ $(,)? }
        live { $( $l:ident ),+ $(,)? }
    ) => {
        /// A refusal site that stands in **both** modes (G0, G1, G5).
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum StandingSite {
            $($s),+
        }

        impl StandingSite {
            /// The gate this site's refusal belongs to.
            pub const fn gate(self) -> Gate {
                match self {
                    $(StandingSite::$s => Gate::$gate),+
                }
            }
        }

        /// A refusal site a restore replay skips (G2–G4, G6–G8, or a G0 rule the reference also
        /// asks only live).
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum LiveSite {
            $($l),+
        }

        /// Every classified site, standing and live: the registry the table test iterates.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum RefusalSite {
            $($s,)+
            $($l),+
        }

        impl RefusalSite {
            /// Every site, in declaration order: the table test's input.
            pub const ALL: &'static [RefusalSite] = &[$(RefusalSite::$s,)+ $(RefusalSite::$l),+];

            /// `ACCESS.md` §2.2's class of this site.
            pub const fn class(self) -> RefusalClass {
                match self {
                    $(RefusalSite::$s => RefusalClass::Standing(Gate::$gate),)+
                    $(RefusalSite::$l => RefusalClass::Live),+
                }
            }

            /// The site's name, as the table test and the report spell it.
            pub const fn label(self) -> &'static str {
                match self {
                    $(RefusalSite::$s => stringify!($s),)+
                    $(RefusalSite::$l => stringify!($l)),+
                }
            }
        }
    };
}

    refusal_sites! {
        standing {
            // ── G0 shape and ownership: asked in live AND in a restore replay (§2.2) ──
            // `op::validate` (`validate_new` live, `validate` in a replay).
            Validate => G0,
            // A speaker of another account (D-119; `ingest::foreign_speaker`).
            ForeignSpeaker => G0,
            // Another account's front subject (`fronts::write_denied`).
            FrontOwnership => G0,
            // A relationship's target this account may not open (`profiles::relationship_write_allowed`).
            RelationshipTarget => G0,
            // A handle another account has, or an invalid claim (`handles::refused`; the reference's
            // `check_handle_conflict` asks `handles::valid_claim` too since round 10).
            HandleConflict => G0,
            // A payload id of another account's member, field, attachment or relationship type
            // (`ingest::foreign_reference`; the reference's `check_account_entity_refs`).
            ForeignReference => G0,
            // A stage 1 key record's own shape, D-504's algorithm checks first (`keys::shape`,
            // core `keys::records::shape`; ENCRYPTION §4.8, §4.9 "Algorithm checks").
            KeyShape => G0,
            // ── G1 standing: asked in both modes ──
            // The op's scope is not writable/accessible to this session (D-167; `ingest::can_write`).
            ScopeWritable => G1,
            // A server-only follow kind pushed by a device (`follow.request`, `follow.set_prefs`).
            ServerOnlyFollow => G1,
            // A server-only poll tally pushed by a device (`message.poll_tally`, `post.poll_tally`).
            ServerOnlyTally => G1,
            // The version gate (ENCRYPTION §9.1, D-487): a device below what its sealed account
            // needs writes nothing, plain spaces included; standing, so a restore replay is refused
            // too (D-503). Checked right after a suspension's hold, before every other rule.
            SealGate => G1,
            // A key record not written by a device of the owning account in its own scope (the
            // server, a token; `keys::author`, ENCRYPTION §4.8).
            KeyAuthor => G1,
            // ── G5 ownership: asked in both modes, raw in a replay (no reach suppression) ──
            // An entity first written in another scope (`ingest::foreign_scope`).
            ForeignScope => G5,
            // The op's channel/message belongs to another space (`perms::foreign_space`).
            ForeignSpace => G5,
            // A send/forward's `reply_to`/`forward_of_id` names another account's private message
            // (`perms::replay_refusal`; the reference's `refer_private`).
            ReferPrivate => G5,
            // A key record naming what is not the account's or not live (a device, a recovery
            // key, a token), or disagreeing with the registered seal key (`keys::against`).
            KeyReference => G5,
            // A key record whose root is not applied (`stale_key`, §4.8 "Epochs go alone").
            KeyStale => G5,
            // A root epoch another root took first, or a recovery rid already used (`conflict`).
            KeyConflict => G5,
        }
        live {
            // ── live-only: a rule §2.2 skips in a restore replay ──
            // A payload id that disagrees with the op's subject (D-123): G0, but not asked in a replay.
            SubjectMismatch,
            // A person's self profile must stay active (D-003): not asked in a replay, as in the reference.
            SelfMember,
            // A message/post/attachment/relationship owned by another account (`ingest::foreign_item`):
            // G0, but the reference also skips it in a replay.
            ForeignItem,
            // `ACCESS.md` §2.3's hold rule's permanent half (`perms::target_hold`).
            TargetHold,
            // Early channel reach before the reference door (`perms::pre_related_channel_denial`): G2.
            PreRelatedChannel,
            // The reference-graph door's reach refusals (`visibility::related_write_refusal`): G2–G4.
            RelatedReach,
            // `perms::write_decision`'s own rules (channel `view`, erasure, authorship, poll close,
            // thread depth, sharing, special channels): G4, G6–G8.
            WriteDecision,
            // A chat's state, deleted/archived/erased (`perms::read_only`): G6 (D-271).
            ReadOnly,
            // Only the creator or deleting account restores an item (D-053): G8.
            RestoreAllowed,
            // A live poll vote/close rule (`polls::vote_denied`, `polls::close_denied`): G6–G8.
            PollVote,
            // A live poll nudge rule (`polls::nudge_denied`): G6–G8.
            PollNudge,
            // A custom emoji name another live emoji has: G8. A restored collision is stored and
            // renamed to the first free `name_2` (D-485, `project::emoji_name_in_force`).
            EmojiName,
        }
    }

    impl RefusalSite {
        /// Whether this site's refusal is asked again in a restore replay (§2.2).
        pub const fn stands(self) -> bool {
            matches!(self.class(), RefusalClass::Standing(_))
        }
    }

    impl WriteDenial {
        /// A permanent refusal that stands in **both** modes: G0 shape/ownership, G1 standing, G5's
        /// same-space and reference checks (§2.2). The site's type carries its gate, so the two
        /// cannot drift.
        pub fn standing(site: StandingSite, message: impl Into<String>) -> Self {
            Self::standing_with_code(site, "forbidden", message)
        }
        /// [`Self::standing`] with the ack code of the rule (e.g. `bad_request`, `conflict`).
        pub fn standing_with_code(site: StandingSite, code: &'static str, message: impl Into<String>) -> Self {
            let _ = site;
            Self { code, message: message.into(), retry_after_ms: None, sealed: Seal }
        }
        /// A key record core refused (ENCRYPTION §4.8; `keys`), from the site of its class.
        pub fn key_record(r: chorus_core::keys::records::Refusal) -> Self {
            use chorus_core::keys::records::Class;
            let site = match r.class {
                Class::Shape => StandingSite::KeyShape,
                Class::Author => StandingSite::KeyAuthor,
                Class::Reference => StandingSite::KeyReference,
                Class::Stale => StandingSite::KeyStale,
                Class::Conflict => StandingSite::KeyConflict,
            };
            Self::standing_with_code(site, r.code, r.message)
        }
        /// A **permanent refusal a restore replay skips**: a rule that judges reach (G2–G4), the
        /// chat's state (G6), the speakers (G7) or the action's right (G8) was applied when the op was
        /// first written, and re-deciding it now would lose the op (review r8 high 1). Callers on the
        /// live-only path use this; a caller that reads the mode itself uses [`Self::live_if`].
        pub fn live(site: LiveSite, code: &'static str, message: impl Into<String>) -> Self {
            let _ = site;
            Self { code, message: message.into(), retry_after_ms: None, sealed: Seal }
        }
        /// [`Self::live`] for a caller that is reached in both modes: `None` when `preserved` (the
        /// replay passes this rule).
        pub fn live_if(
            preserved: bool,
            site: LiveSite,
            code: &'static str,
            message: impl Into<String>,
        ) -> Option<Self> {
            (!preserved).then(|| Self::live(site, code, message))
        }
        /// A retryable hold — `ACCESS.md` §2.2's **one place** the live/replay distinction is made for
        /// one: a live judgement gets the hold (the device retries after `wait`), while a restore
        /// replay (`preserved`) passes it, because the op was judged when first written and refusing it
        /// now would lose data. Every hold path in the server answers through here — the post
        /// references, D-480's send destination channel, `target_hold`, `write_decision` and the polls
        /// — and `every_hold_answers_through_the_one_mode_gate` scans the sources for a hold built
        /// elsewhere.
        pub fn hold(
            preserved: bool,
            code: &'static str,
            message: impl Into<String>,
            retry_after_ms: i64,
        ) -> Option<Self> {
            (!preserved).then(|| Self {
                code,
                message: message.into(),
                retry_after_ms: Some(retry_after_ms),
                sealed: Seal,
            })
        }
    }
}

/// The code of `ACCESS.md` §2.3's hold (§2.2: live only), named once so no other module spells it
/// out — the §6.5 scan fails on a retryable answer built anywhere but [`WriteDenial::hold`].
pub(crate) const UNKNOWN_PARENT: &str = "unknown_parent";

/// Why `author` may not write `o` in a space (`None`: it may). Checked at ingest (not for restore
/// pushes, which were checked when first accepted). Only space scopes have permissions; a space
/// that isn't projected yet (its own `space.create`) is left to the scope rules.
pub fn write_denied(conn: &Connection, author: &str, o: &Op) -> anyhow::Result<Option<String>> {
    Ok(write_decision(conn, author, o)?.map(|d| d.message))
}

/// `ACCESS.md` §2.2's restore replay: the **G5 checks a replay still asks**, and nothing else —
/// exactly the reference's `eval_write_replay` (`g5_replay_checks`). The same-space rule
/// (`foreign_space`: "that channel/message is in another space") and, for a send/forward, a
/// `reply_to`/`forward_of_id` naming another account's message that is not public. Every reach
/// check (G2–G4), a hold, authorship and G6–G8 are skipped: the op was judged when first written,
/// and re-deciding them now would refuse an op the restore must keep (review r8 high 1). `None`
/// live: the live path asks [`write_decision`], which contains this rule and everything else.
pub(crate) fn replay_refusal(
    conn: &Connection,
    author: &str,
    o: &Op,
    preserved: bool,
) -> anyhow::Result<Option<WriteDenial>> {
    if !preserved {
        return Ok(None);
    }
    if let Some(space) = o.scope.strip_prefix("space:")
        && let Some(elsewhere) = foreign_space(conn, author, o, space, true)?
    {
        return Ok(Some(foreign_space_denial(elsewhere)));
    }
    if matches!(o.kind.as_str(), "message.send" | "message.forward") {
        // `g5_replay_checks`'s `refer_private`: the message exists now (a purged one keeps only its
        // tombstone, and the reference's world drops it, so a tombstone is not this rule), belongs
        // to another account and is not public. The text is §2.3's never-seen one, as in live mode
        // (the reference's own "message is private to another account" is the named pre-1b drift).
        for key in chorus_core::op::REFERENCE_KEYS {
            let Some(id) = str_of(&o.payload, key) else { continue };
            let sql = format!(
                "SELECT coalesce((EXISTS (SELECT 1 FROM message vm_r WHERE vm_r.id = ?1)
                   AND {} <> ?2 AND NOT {}), 0)",
                crate::visibility::message_account_sql("?1"),
                crate::visibility::message_public_sql("?1")
            );
            if conn.prepare_cached(&sql)?.query_row(params![id, author], |r| r.get::<_, bool>(0))? {
                return Ok(Some(WriteDenial::standing(StandingSite::ReferPrivate, "no such message")));
            }
        }
    }
    Ok(None)
}

/// Typed write decision used by `ingest`: distinguishes permanent refusals (`forbidden`,
/// `chat_read_only`) from retryable holds (`unknown_parent` for an edit whose message hasn't
/// arrived yet, D3 r7 Group C). This is the live path only: `ingest` skips it in a restore replay
/// (`ACCESS.md` §2.2), so its holds are built in the live mode.
pub fn write_decision(conn: &Connection, author: &str, o: &Op) -> anyhow::Result<Option<WriteDenial>> {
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
        None if o.kind.starts_with("message.") => message_target(o)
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
        && let Some(id) = message_target(o)
        && !id.is_empty()
        && let Some(told) = crate::visibility::erased_target_told(conn, author, id)?
    {
        return Ok(Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", erased_target_text(o, told))));
    }
    // A distinct-op-id `message.send` / `message.forward` targeting an already-projected message
    // is always refused (D3 r8 / Opus 4 & Hydrogen 1), checked AFTER channel `view` (Opus 5):
    // exact op-id retries are already answered idempotently at `ingest.rs`.
    if matches!(o.kind.as_str(), "message.send" | "message.forward")
        && let Some(id) = message_target(o)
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
        && let Some(id) = message_target(o)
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
                    WriteDenial::hold(false, "unknown_parent", "that message isn't here yet", 30_000)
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
            Ok(owner == author && crate::ancestry::channel_space(conn, channel)?.as_deref() == Some(space))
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
        if let Some(id) = message_target(o) {
            let Some((msg_ch, _)) = message_channel(conn, id)? else {
                return Ok(Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", NEVER_SEEN)));
            };
            if !owner_here(&msg_ch)? && !can(conn, author, &msg_ch, "view")? {
                return Ok(Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", NEVER_SEEN)));
            }
            if let Some(told) = crate::visibility::erased_target_told(conn, author, id)? {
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
                && crate::visibility::erased_target_told(conn, author, mid)? == Some(true)
            {
                return Ok(Some(WriteDenial::live(LiveSite::WriteDecision, "forbidden", "that message was erased")));
            }
        }
    }
    // G5 before G6: poll_close author & channel checks precede `read_only` on deleted chats.
    if o.kind == "message.poll_close"
        && let Some(id) = message_target(o)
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
    // message (`Fetch` target), even for the space owner (`ACCESS.md` §2.3, §2.7). Truly unarrived
    // parents stay allowed pre-1b for space owners (`thread_reverse_link_survives_arrival_order_and_rebuild`).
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
                if let Some(told) = crate::visibility::erased_target_told(conn, author, parent)? {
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
    if let Some(denial) = read_only(conn, o)? {
        return Ok(Some(denial));
    }
    // private chats (D-098) are a DM's only (D-155), but an exclusion is hard in any chat outside
    // our own space (D-264): `private_chat` still leaves `member_ids` alone outside a DM.
    if !matches!(kind.as_deref(), None | Some("internal"))
        && let Some(why) = private_chat(conn, author, o, space, kind.as_deref())?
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
        match crate::ancestry::check_new_thread_depth(conn, parent)? {
            Err(crate::ancestry::NewThreadRefusal::ParentErased) => {
                return Ok(Some(WriteDenial::live(LiveSite::ReadOnly, READ_ONLY, PARENT_ERASED)));
            }
            Err(crate::ancestry::NewThreadRefusal::TooDeep) => {
                return Ok(Some(WriteDenial::live(
                    LiveSite::WriteDecision,
                    crate::ancestry::TOO_DEEP_CODE,
                    crate::ancestry::TOO_DEEP_MESSAGE,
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
            Some(id) => crate::ancestry::channel_space(conn, id)?.is_none_or(|home| home == space),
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
            WriteDenial::hold(false, "unknown_parent", "that message isn't here yet", 30_000)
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
            if !crate::visibility::is_public(p.get("visibility")) {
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
            let channel = message_target(o).map(|m| message_channel(conn, m)).transpose()?.flatten().map(|(c, _)| c);
            if channel.is_none() {
                return Ok(unarrived());
            }
            need(channel.as_deref(), "pin")?
        }
        _ if k.starts_with("message.") => {
            let id = message_target(o).unwrap_or_default();
            match message_channel(conn, id)? {
                Some((channel, owner)) if owner.as_deref() == Some(author) => need(Some(&channel), "view")?,
                Some((channel, _)) => need(Some(&channel), "manage")?,
                None => return Ok(unarrived()),
            }
        }
        _ if k.starts_with("reaction.") => {
            let Some(id) = message_target(o) else {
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

/// A channel's role (D-132), if it has one.
pub fn special_of(conn: &Connection, channel: &str) -> rusqlite::Result<Option<String>> {
    conn.prepare_cached("SELECT special FROM channel WHERE id = ?1")?
        .query_row([channel], |r| r.get(0))
        .optional()
        .map(Option::flatten)
}

/// Is there a live (not deleted) channel with this role in the space, other than `except`?
fn live_special(conn: &Connection, space: &str, special: &str, except: Option<&str>) -> rusqlite::Result<bool> {
    conn.prepare_cached(
        "SELECT EXISTS (SELECT 1 FROM channel WHERE space_id = ?1 AND special = ?2 AND deleted_at IS NULL
                          AND id <> coalesce(?3, ''))",
    )?
    .query_row(params![space, special, except], |r| r.get(0))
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

/// D-098's notification rule, including closed chats and hard exclusions. Read-only.
pub fn kept_answer(conn: &Connection, account: &str, channel: &str) -> anyhow::Result<Kept> {
    Ok(crate::identity_load::chat_policy(conn, account, crate::now_ms(), channel)?.kept)
}

/// A chat with a member who is a subsystem (D-092) includes everyone inside them, recursively
/// (owner, 2026-11-02): the `member_subsystem:<id>` account pref names their subsystem group, and
/// its present, active members are inside. One with someone inside never reaches the subsystem.
pub(crate) fn with_parts(conn: &Connection, account: &str, mut ids: Vec<String>) -> rusqlite::Result<Vec<String>> {
    if ids.is_empty() {
        return Ok(ids);
    }
    let mut inside = conn.prepare_cached(
        "SELECT gm.member_id FROM pref p
         JOIN member_group g ON g.id = json_extract(p.value, '$') AND g.account_id = ?1
              AND g.kind = 'subsystem' AND g.deleted_at IS NULL
         JOIN group_membership gm ON gm.group_id = g.id AND gm.is_present
         JOIN member m ON m.id = gm.member_id AND m.account_id = ?1 AND m.archived_at IS NULL AND m.deleted_at IS NULL
         WHERE p.account_id = ?1 AND p.device_id = '' AND p.key = 'member_subsystem:' || ?2
         ORDER BY gm.member_id",
    )?;
    let mut i = 0;
    while i < ids.len() {
        let found: Vec<String> =
            inside.query_map(params![account, ids[i]], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        for id in found {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        i += 1;
    }
    Ok(ids)
}

fn member_account(conn: &Connection, member: &str) -> rusqlite::Result<Option<String>> {
    conn.prepare_cached("SELECT account_id FROM member WHERE id = ?1")?
        .query_row([member], |r| r.get(0))
        .optional()
        .map(Option::flatten)
}

fn string_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// D-098, private chats in a DM space (D-155): an account whose members a chat is kept
/// to (`member_ids`) speaks there only as them; `member_ids` names only members of the space's
/// accounts; and only an account changes which of its own members are listed, so the other side
/// can't open someone's private chat to the rest of their system. `Some(reason)`: refused.
fn private_chat(
    conn: &Connection,
    author: &str,
    o: &Op,
    space: &str,
    kind: Option<&str>,
) -> anyhow::Result<Option<String>> {
    let p = &o.payload;
    let k = o.kind.as_str();
    if matches!(k, "channel.create" | "channel.set") {
        // D-155: `member_ids` has no effect outside a DM space, so this half runs only there.
        if kind != Some("dm") {
            return Ok(None);
        }
        let Some(listed) = p.get("member_ids") else { return Ok(None) };
        let listed = string_list(Some(listed));
        for id in &listed {
            // a member not projected yet is left alone, like any early reference
            if let Some(account) = member_account(conn, id)?
                && !is_member(conn, &account, space)?
            {
                return Ok(Some("a private chat can only name members of the accounts in it".into()));
            }
        }
        if let Some(channel) = o.entity() {
            let before: Option<Option<String>> = conn
                .prepare_cached("SELECT member_ids FROM channel WHERE id = ?1")?
                .query_row([channel], |r| r.get(0))
                .optional()?;
            // Create is a field-level LWW upsert too. A fresh op id targeting an existing
            // channel must preserve the peer's entries exactly as a set would. A first create
            // may still name either side, and an omitted list does not write this field.
            let Some(before) = before else { return Ok(None) };
            let before = string_list(before.and_then(|s| serde_json::from_str::<Value>(&s).ok()).as_ref());
            let others = |ids: &[String]| -> rusqlite::Result<std::collections::BTreeSet<String>> {
                let mut out = std::collections::BTreeSet::new();
                for id in ids {
                    if member_account(conn, id)?.as_deref() != Some(author) {
                        out.insert(id.clone());
                    }
                }
                Ok(out)
            };
            if others(&before)? != others(&listed)? {
                return Ok(Some("only an account changes which of its members a private chat is kept to".into()));
            }
        }
        return Ok(None);
    }
    let Some(channel) = chat_target(conn, o)? else { return Ok(None) };
    let dm = kind == Some("dm");
    // D-155/D-264: a shared chat has no speaker rule but an exclusion's. `chat_policy` answers a
    // shared chat for an author without exclusions from the walk alone (D3 r10: this was the
    // write path's own shortcut; it is now the one copy, shared with fan-out and delivery).
    let policy = crate::identity_load::chat_policy(conn, author, crate::now_ms(), &channel)?;
    if matches!(policy.speakers, Speakers::Closed) {
        // A truly unprojected channel is an early reference. An existing channel whose policy
        // is closed (including a broken thread or a deleted space) refuses every write here.
        // Outside a DM, `read_only` answered every chat that is not available first (D-271);
        // what is left is a chain `read_only` could not read, which is closed too.
        let exists: bool = conn
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM channel WHERE id = ?1)")?
            .query_row([&channel], |r| r.get(0))?;
        return Ok(exists.then(|| refusal(dm)));
    }
    let units = attribution(conn, o)?;
    let allowed = if units.is_empty() {
        policy.speakers.allows(None)
    } else {
        units.iter().all(|unit| match unit.as_slice() {
            [] => policy.speakers.allows(None),
            speakers => speakers.iter().all(|speaker| policy.speakers.allows(Some(speaker))),
        })
    };
    Ok((!allowed).then(|| refusal(dm)))
}

/// Who the record `o` projects speaks as, read from the pure core fold (`chorus_core::model::fold_message`)
/// for messages and from `member_id` for reactions (D3 r5 Astra 2, Opus M2, D3 r7 Group C):
///
/// - For `message.send`, `message.forward`, and `message.edit`: folds all existing applied ops
///   for the message entity together with `o` through `chorus_core::model::project`, respecting
///   per-field LWW clocks (so an offline edit whose `segments` lose LWW while `text` wins is judged
///   against the surviving stored speakers). An edit can't change a message's `authors` or
///   `attachments` (D-227, ENCRYPTION §3.3: sealed fields bind the creating op's values), so the fold
///   keeps the creating op's `authors` and the implicit segment made from them; an edit attributes
///   words only through `segments`. Empty author strings are filtered out so `""` counts as
///   unattributed (D-272).
/// - For `reaction.add` / `reaction.remove`: `payload.member_id`.
fn attribution(conn: &Connection, o: &Op) -> anyhow::Result<Vec<Vec<String>>> {
    let p = &o.payload;
    Ok(match o.kind.as_str() {
        "message.send" | "message.forward" | "message.edit" => {
            let id = message_target(o).unwrap_or_default();
            let existing = if id.is_empty() { Vec::new() } else { crate::oplog::for_entity(conn, id)? };
            chorus_core::model::fold_message(existing.iter(), o, id).attribution
        }
        "reaction.add" | "reaction.remove" => vec![str_of(p, "member_id").map(str::to_string).into_iter().collect()],
        _ => Vec::new(),
    })
}

/// Early channel-reach denial (`view`, plus `send` on `message.send`/`forward`) checked BEFORE
/// `visibility::related_write_allowed` so callers lacking permission in the target chat cannot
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
            && crate::ancestry::channel_space(conn, &parent_ch)?.as_deref() == Some(space)
            && !can(conn, author, &parent_ch, "view")?
        {
            return Ok(Some("you don't have the thread permission in this channel".into()));
        }
        return Ok(None);
    }
    if o.kind.starts_with("read.") {
        if let Some(cid) = str_of(&o.payload, "channel_id")
            && crate::ancestry::channel_space(conn, cid)?.as_deref() == Some(space)
            && channel_lacks_view(conn, author, space, cid)?
        {
            return Ok(Some("you don't have the view permission in this channel".into()));
        }
        if let Some((msg_ch, _)) = message_target(o).map(|m| message_channel(conn, m)).transpose()?.flatten()
            && crate::ancestry::channel_space(conn, &msg_ch)?.as_deref() == Some(space)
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
        message_target(o).map(|m| message_channel(conn, m)).transpose()?.flatten().map(|(c, _)| c)
    } else {
        None
    };
    let Some(channel) = ch else { return Ok(None) };
    if crate::ancestry::channel_space(conn, &channel)?.as_deref() != Some(space) {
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

/// The chat a speaking write (`message.send`/`forward`/`edit`, `reaction.*`) goes into: for a
/// send/forward targeting an already-projected message, the stored message's channel (D3 r7 Group
/// C / Astra 6: omitting `channel_id` on a repeat send cannot detach it from its chat); otherwise
/// the send's `payload.channel_id`, or the channel of the message an edit or reaction changes.
/// `None` for other ops and unprojected edit/reaction targets.
fn chat_target(conn: &Connection, o: &Op) -> rusqlite::Result<Option<String>> {
    let p = &o.payload;
    let target = |id: Option<&str>| -> rusqlite::Result<Option<String>> {
        Ok(match id {
            Some(m) => message_channel(conn, m)?.map(|(c, _)| c),
            None => None,
        })
    };
    match o.kind.as_str() {
        "message.send" | "message.forward" => {
            if let Some(existing) = target(message_target(o))? {
                return Ok(Some(existing));
            }
            Ok(str_of(p, "channel_id").map(str::to_string))
        }
        "message.edit" | "reaction.add" | "reaction.remove" => target(message_target(o)),
        _ => Ok(None),
    }
}

/// Target channel and archive-sensitivity for `read_only` (G6 State): speaking writes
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
            Ok(message_ch(message_target(o))?.map(|ch| (ch, false)))
        }
        "channel.create" => Ok(message_ch(str_of(&o.payload, "parent_message_id"))?.map(|ch| (ch, false))),
        _ => Ok(None),
    }
}

/// D-271's refusal code: the chat is read-only for everyone. The op lands in Sync issues with the
/// reason, so a message written offline before the change is never silently lost.
pub const READ_ONLY: &str = "chat_read_only";
const ARCHIVED: &str = "This channel was archived";
const DELETED: &str = "This channel was deleted";
const SPACE_DELETED: &str = "This space was deleted";
const PARENT_ERASED: &str = "The message this thread belongs to was deleted";
const GONE: &str = "This thread's chat can't be found";

/// D-271 (owner, 2026-11-22) + ACCESS.md §2.10: why a write is refused because its chat is
/// read-only, for every account, in a DM or shared space (an internal space is the account's own
/// and keeps its rules). Deleted spaces, deleted channels, and erased-parent threads close all
/// chat writes (`state_target`); archived channels close only speaking writes. A chain that leaves
/// the space or loops is closed too, with its own text. An unprojected target is an early reference
/// and is left alone, as is a target in another space (`foreign_space` refuses that). Each hop is
/// a primary-key lookup.
/// A thread's parent whose row is absent (the thread arrived first) is **not** a deleted parent:
/// only a hop that resolved through a purge tombstone proves erasure (`has_purged_parent`) and
/// keeps "was deleted". An absent parent is the hidden-or-unknown case (ACCESS.md 2.3), the
/// permission text, so a space's owner never learns from the wording that the parent had existed
/// (review r4 high 1, second half).
pub fn read_only(conn: &Connection, o: &Op) -> anyhow::Result<Option<WriteDenial>> {
    let Some(space) = o.scope.strip_prefix("space:") else { return Ok(None) };
    let row: Option<(Option<String>, bool)> = conn
        .prepare_cached("SELECT kind, deleted_at IS NOT NULL FROM space WHERE id = ?1")?
        .query_row([space], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((kind, space_deleted)) = row else { return Ok(None) };
    if matches!(kind.as_deref(), None | Some("internal")) {
        return Ok(None);
    }
    let Some((channel, check_archived)) = state_target(conn, o)? else { return Ok(None) };
    let outcome = crate::ancestry::walk(conn, &channel)?;
    if matches!(outcome, crate::ancestry::WalkOutcome::MissingChannel) {
        return Ok(None);
    }
    if let Some(first) = outcome.hops().first()
        && let Some(home) = first.channel.space_id.as_deref()
        && home != space
    {
        return Ok(None);
    }
    if space_deleted {
        return Ok(Some(WriteDenial::live(LiveSite::ReadOnly, READ_ONLY, SPACE_DELETED)));
    }
    for step in outcome.hops() {
        if step.channel.deleted {
            return Ok(Some(WriteDenial::live(LiveSite::ReadOnly, READ_ONLY, DELETED)));
        }
        if check_archived && step.channel.archived {
            return Ok(Some(WriteDenial::live(LiveSite::ReadOnly, READ_ONLY, ARCHIVED)));
        }
    }
    // D-271/D-463: a purged parent keeps its thread's structure for reading, never for writing.
    if outcome.has_purged_parent() {
        return Ok(Some(WriteDenial::live(LiveSite::ReadOnly, READ_ONLY, PARENT_ERASED)));
    }
    match outcome {
        crate::ancestry::WalkOutcome::Root { space_id, .. } if space_id == space => Ok(None),
        // An absent parent row is the never-seen answer, not the deleted one (review r4 high 1):
        // only `has_purged_parent` above proves erasure.
        crate::ancestry::WalkOutcome::MissingParentMessage { .. } => Ok(Some(WriteDenial::live(
            LiveSite::ReadOnly,
            "forbidden",
            format!("you don't have the {} permission in this channel", perm_label(o)),
        ))),
        _ => Ok(Some(WriteDenial::live(LiveSite::ReadOnly, READ_ONLY, GONE))),
    }
}

/// The refusal text. In a DM it is D-098's (§5.7 reuses it for an exclusion there): the chat is
/// kept to some of the author's members, or cannot be read at all. Outside a DM the only speaker
/// rule is D-264's exclusion, and a shared room is not a private chat, so D-098's sentence would be
/// false there (D3 r3 finding 6).
fn refusal(dm: bool) -> String {
    if dm {
        "this private chat is kept to some of your members: only they can speak here".into()
    } else {
        "this chat is closed to some of your members: they can't speak here".into()
    }
}

/// `ACCESS.md` §2.2's one construction of the same-space refusal (G5): both `write_decision` and
/// `replay_refusal` answer through it, so the class is declared once.
fn foreign_space_denial(elsewhere: &str) -> WriteDenial {
    WriteDenial::standing(StandingSite::ForeignSpace, format!("that {elsewhere} is in another space"))
}

/// What `o` refers to in a space other than `space` ("channel" or "message"), if anything, that
/// `author` may reach: a `read.*` target it may not see is not named, so it answers as unknown.
/// Things not projected yet are left alone (their op waits in the log like any early op).
///
/// The reach suppressions (`channel_lacks_view`, `read_target_reachable`) are **live-only**: they
/// hide that a target the author cannot see exists (§2.3), and a live refusal would otherwise name
/// it. A restore replay asked the same-space rule raw — the reference's `check_foreign_space` has
/// no suppression — so a replayed op whose target lives in a space the author may not see is
/// refused "in another space" instead of being accepted (review r9 high 1).
fn foreign_space(
    conn: &Connection,
    author: &str,
    o: &Op,
    space: &str,
    replay: bool,
) -> anyhow::Result<Option<&'static str>> {
    let p = &o.payload;
    let k = o.kind.as_str();
    let channel_space = |id: &str| -> rusqlite::Result<Option<String>> { crate::ancestry::channel_space(conn, id) };
    let message_space = |id: &str| -> rusqlite::Result<Option<String>> {
        match message_channel(conn, id)? {
            Some((channel, _)) => channel_space(&channel),
            None => Ok(None),
        }
    };
    let (what, home) = if k == "channel.create" {
        // a channel is created in the op's space: `space_id` may only repeat it
        if str_of(p, "space_id").is_some_and(|s| s != space) {
            return Ok(Some("channel"));
        }
        if let Some(id) = o.entity() {
            let existing = crate::ancestry::channel_structure(conn, id)?;
            if let Some((home, kind, parent, special)) = existing {
                if home.as_deref().is_some_and(|home| home != space) {
                    return Ok(Some("channel"));
                }
                // These are create-only fields on channel.set. Recreating the same id must
                // not move a channel across scopes or redirect a private thread to an open
                // parent (or turn a private channel into such a thread). Missing fields are
                // untouched by the core's LWW fold; matching repeated creates remain valid.
                // (D-132: nor give an existing channel a role, or take its role away)
                for (key, before) in
                    [("space_id", home), ("kind", kind), ("parent_message_id", parent), ("special", special)]
                {
                    if let Some(after) = p.get(key)
                        && after.as_str() != before.as_deref()
                    {
                        return Ok(Some("channel (its structural fields are create-only)"));
                    }
                }
            }
        }
        match str_of(p, "parent_message_id") {
            Some(parent) => ("message", message_space(parent)?),
            None => return Ok(None),
        }
    } else if k.starts_with("channel.") {
        let home = o.entity().map(channel_space).transpose()?.flatten();
        // Reach before the space mismatch, as for `read.*` (review r4 high 1, round 7): a channel
        // in another space the author may not see answers as an id the log never saw, through the
        // later `view` rule. Only a channel it can see is named as being elsewhere; otherwise
        // "in another space" tells it that channel exists (`ACCESS.md` §2.3).
        if let (Some(h), Some(cid)) = (home.as_deref(), o.entity())
            && h != space
            && !replay
            && channel_lacks_view(conn, author, h, cid)?
        {
            return Ok(None);
        }
        ("channel", home)
    } else if k.starts_with("read.") {
        // Reach before the space mismatch (review r4 high 1): a `read.*` target in another space
        // the author may not see answers exactly as an id the log never saw (`ACCESS.md` 2.3's
        // view-first text through the read-side rule). Only a target it can see is named as
        // being elsewhere; otherwise "in another space" tells it that message or channel exists.
        if let Some(cid) = str_of(p, "channel_id")
            && let Some(home) = channel_space(cid)?
            && home != space
        {
            return Ok(if !replay && channel_lacks_view(conn, author, &home, cid)? { None } else { Some("channel") });
        }
        match message_target(o).map(message_space).transpose()?.flatten() {
            Some(home) if home != space => {
                return Ok(if replay || read_target_reachable(conn, author, message_target(o).unwrap_or_default())? {
                    Some("channel")
                } else {
                    None
                });
            }
            _ => return Ok(None),
        }
    } else if matches!(k, "message.send" | "message.forward") {
        ("channel", str_of(p, "channel_id").map(channel_space).transpose()?.flatten())
    } else if k.starts_with("message.")
        || k.starts_with("reaction.")
        || k.starts_with("read.")
        || k.starts_with("handover.")
        || k.starts_with("checklist.")
    {
        if k.starts_with("reaction.") && str_of(p, "target_type") == Some("post") {
            return Ok(None);
        }
        ("message", message_target(o).map(message_space).transpose()?.flatten())
    } else {
        return Ok(None);
    };
    Ok(home.is_some_and(|h| h != space).then_some(what))
}

/// Keep a guest's scope in step with its overrides: an account that isn't in the space has the
/// space's scope exactly while some channel of it has an account override allowing it `view`
/// (and not denying it). Members and the owner are left alone (`project::space_access`).
pub fn refresh_guest(conn: &Connection, account: &str, space: &str) -> rusqlite::Result<()> {
    if is_member(conn, account, space)? {
        return Ok(());
    }
    let guest: bool = conn
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM channel_permission cp JOIN channel c ON c.id = cp.channel_id
               WHERE c.space_id = ?2 AND c.special IS NULL AND coalesce(c.kind,'') <> 'thread'
                 AND c.deleted_at IS NULL
                 AND cp.target_type = 'account' AND cp.target_id = ?1
                 AND EXISTS (SELECT 1 FROM json_each(cp.allow) WHERE value = 'view')
                 AND NOT EXISTS (SELECT 1 FROM json_each(cp.deny) WHERE value = 'view'))",
        )?
        .query_row(params![account, space], |r| r.get(0))?;
    let scope = format!("space:{space}");
    if guest {
        conn.execute("INSERT OR IGNORE INTO scope_access(account_id, scope) VALUES (?1, ?2)", params![account, scope])?;
    } else {
        conn.execute("DELETE FROM scope_access WHERE account_id = ?1 AND scope = ?2", params![account, scope])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    /// A shared space `s` owned by `owner` with channel `ch`, a thread `th` under message `m` in it,
    /// and members with the given roles.
    fn space(kind: &str, roles: &[(&str, &str)]) -> Connection {
        let mut c = db::open_memory().unwrap();
        db::migrate(&mut c).unwrap();
        c.execute(
            "INSERT INTO space(id,kind,owner_account_id,roles,created_at) VALUES ('s',?1,'owner',
               '[{\"id\":\"mod\",\"name\":\"Mods\",\"perms\":[\"view\",\"send\",\"pin\",\"manage\"]}]',0)",
            [kind],
        )
        .unwrap();
        c.execute("INSERT INTO channel(id,space_id,kind,created_at) VALUES ('ch','s','text',0)", []).unwrap();
        c.execute("INSERT INTO message(id,channel_id,account_id,occurred_at) VALUES ('m','ch','owner',0)", []).unwrap();
        c.execute(
            "INSERT INTO channel(id,space_id,kind,parent_message_id,created_at) VALUES ('th','s','thread','m',0)",
            [],
        )
        .unwrap();
        for (account, role) in roles {
            c.execute(
                "INSERT INTO space_member(space_id,account_id,role,joined_hlc) VALUES ('s',?1,?2,'1:0:1')",
                [account, role],
            )
            .unwrap();
        }
        c
    }

    fn set(c: &Connection, target_type: &str, target: &str, allow: &[&str], deny: &[&str]) {
        c.execute(
            "INSERT OR REPLACE INTO channel_permission(channel_id,target_type,target_id,allow,deny,hlc)
             VALUES ('ch',?1,?2,?3,?4,'1:0:1')",
            params![target_type, target, serde_json::json!(allow).to_string(), serde_json::json!(deny).to_string()],
        )
        .unwrap();
    }

    /// The channel permissions the account has there.
    fn perms_of(c: &Connection, account: &str, channel: &str) -> Vec<&'static str> {
        CHANNEL.iter().copied().filter(|p| can(c, account, channel, p).unwrap()).collect()
    }

    const CHANNEL: &[&str] = &["view", "send", "react", "thread", "pin", "manage", "attach", "poll", "aside"];
    const MEMBER: &[&str] = &["view", "send", "react", "thread", "pin", "attach", "poll", "aside"];

    #[test]
    fn roles_give_their_base_permissions() {
        let c = space(
            "shared",
            &[("mem", "member"), ("ro", "read_only"), ("adm", "admin"), ("m2", "mod"), ("odd", "nope")],
        );
        assert_eq!(perms_of(&c, "owner", "ch"), CHANNEL);
        assert_eq!(perms_of(&c, "adm", "ch"), CHANNEL);
        assert_eq!(perms_of(&c, "mem", "ch"), MEMBER);
        assert_eq!(perms_of(&c, "ro", "ch"), ["view", "react", "attach", "poll", "aside"]);
        assert_eq!(
            perms_of(&c, "m2", "ch"),
            ["view", "send", "pin", "manage", "attach", "poll", "aside"],
            "a custom role has what it lists, and what every role had before D-133"
        );
        assert!(perms_of(&c, "odd", "ch").is_empty(), "an unknown role has nothing");
        assert!(perms_of(&c, "stranger", "ch").is_empty());
        assert!(perms_of(&c, "mem", "missing").is_empty(), "an unknown channel grants nothing");
        assert_eq!(perms_of(&c, "mem", "th"), perms_of(&c, "mem", "ch"), "a thread has its parent's channel's");
    }

    #[test]
    fn the_most_specific_override_decides_and_deny_wins_a_tie() {
        let c = space("shared", &[("mem", "member"), ("ro", "read_only"), ("adm", "admin")]);
        // a private channel: nobody but the owner and admins…
        set(&c, "role", "everyone", &[], &["view"]);
        assert!(perms_of(&c, "mem", "ch").is_empty(), "no view, nothing else either");
        assert!(perms_of(&c, "ro", "th").is_empty());
        assert_eq!(perms_of(&c, "adm", "ch"), CHANNEL, "admins aren't bound by overrides");
        // …but read_only members may look, and one member may talk
        set(&c, "role", "read_only", &["view"], &[]);
        assert_eq!(perms_of(&c, "ro", "ch"), ["view", "react", "attach", "poll", "aside"]);
        set(&c, "account", "mem", &["view", "manage"], &[]);
        assert_eq!(perms_of(&c, "mem", "ch"), CHANNEL, "the account level beats the everyone level");
        // at one level, deny beats allow
        set(&c, "account", "mem", &["view", "send"], &["send"]);
        assert_eq!(perms_of(&c, "mem", "ch"), ["view", "react", "thread", "pin", "attach", "poll", "aside"]);
        // a role deny beats an everyone allow, and an account allow beats a role deny
        set(&c, "role", "everyone", &["manage"], &[]);
        set(&c, "role", "member", &[], &["manage", "pin"]);
        set(&c, "account", "mem", &["pin"], &[]);
        assert_eq!(perms_of(&c, "mem", "ch"), MEMBER);
    }

    fn set_space(c: &Connection, target_type: &str, target: &str, allow: &[&str], deny: &[&str]) {
        c.execute(
            "INSERT OR REPLACE INTO space_permission(space_id,target_type,target_id,allow,deny,hlc)
             VALUES ('s',?1,?2,?3,?4,'1:0:1')",
            params![target_type, target, serde_json::json!(allow).to_string(), serde_json::json!(deny).to_string()],
        )
        .unwrap();
    }

    #[test]
    fn space_levels_sit_under_the_channel_ones() {
        let c = space("shared", &[("mem", "member"), ("ro", "read_only"), ("adm", "admin")]);
        assert!(!can_space(&c, "mem", "s", "invite").unwrap(), "inviting starts off");
        assert!(can_space(&c, "mem", "s", "history").unwrap(), "history starts on, as before");
        assert!(can_space(&c, "adm", "s", "invite").unwrap() && can_space(&c, "owner", "s", "invite").unwrap());
        assert!(!can_space(&c, "stranger", "s", "history").unwrap());
        set_space(&c, "role", "everyone", &["invite"], &["history", "attach"]);
        assert!(can_space(&c, "mem", "s", "invite").unwrap() && !can_space(&c, "ro", "s", "history").unwrap());
        assert!(!can(&c, "mem", "ch", "attach").unwrap(), "a space-wide deny reaches every channel");
        assert!(!can(&c, "mem", "th", "attach").unwrap(), "and its threads");
        set(&c, "role", "everyone", &["attach"], &[]);
        assert!(can(&c, "mem", "ch", "attach").unwrap(), "a channel's override beats the space's");
        set_space(&c, "role", "member", &[], &["attach"]);
        assert!(!can(&c, "mem", "ch", "attach").unwrap(), "a role beats everyone, wherever set");
        set_space(&c, "account", "mem", &["attach"], &[]);
        assert!(can(&c, "mem", "ch", "attach").unwrap(), "the account beats its role");
        assert!(can(&c, "adm", "ch", "attach").unwrap() && can_space(&c, "adm", "s", "history").unwrap());
    }

    #[test]
    fn guests_and_dms() {
        let c = space("shared", &[("mem", "member")]);
        set(&c, "role", "everyone", &["view"], &[]);
        assert!(perms_of(&c, "guest", "ch").is_empty(), "role overrides never reach a guest");
        set(&c, "account", "guest", &["view", "react"], &[]);
        assert_eq!(perms_of(&c, "guest", "ch"), ["view", "react"]);
        c.execute(
            "INSERT INTO space_permission(space_id,target_type,target_id,allow,deny,hlc) VALUES ('s','account','guest','[\"send\"]','[]','1:0:1')",
            [],
        )
        .unwrap();
        assert_eq!(perms_of(&c, "guest", "ch"), ["view", "react"], "the space's overrides never reach a guest");
        assert!(!is_member(&c, "guest", "s").unwrap());
        refresh_guest(&c, "guest", "s").unwrap();
        let has = |c: &Connection| -> bool {
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM scope_access WHERE account_id='guest' AND scope='space:s')",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert!(has(&c), "an account allowed to view a channel gets the space's scope");
        set(&c, "account", "guest", &["view"], &["view"]);
        refresh_guest(&c, "guest", "s").unwrap();
        assert!(!has(&c), "and loses it with the last such override");

        let dm = space("dm", &[("a", "member"), ("b", "member")]);
        set(&dm, "account", "b", &[], &["send"]);
        assert_eq!(perms_of(&dm, "b", "ch"), CHANNEL, "in a DM both sides can do everything");
        assert!(can_space(&dm, "b", "s", "history").unwrap() && can_space(&dm, "b", "s", "invite").unwrap());
    }
}
