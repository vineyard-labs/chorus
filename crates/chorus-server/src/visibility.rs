//! Structured chat visibility shared by notifications and cross-account reads.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use chorus_core::op::Op;
use chorus_core::sync::Digest;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::Value;

use crate::oplog;

/// The one answer to "what are this message's structural details" (D-443, round 3 finding 2): the
/// value of `column` for the message `id` (an SQL expression) - its projected row, or, when a purge
/// erased the row, its `message.send`/`message.forward` tombstone, which keeps exactly these fields
/// (`data_locations::TOMBSTONE_KEYS`). `column` is one of `channel_id`, `visibility`, `received_at`,
/// `account_id`; a tombstone's `visibility` is rebuilt as `{"mode": ...}` alone (the purge keeps no
/// member ids or other keys), so `NULL` here means "no row and no tombstone" or a legacy bare
/// tombstone - and every reader below treats those as hidden, never public (fail closed).
pub fn message_meta_sql(id: &str, column: &str) -> String {
    let from_tombstone = match column {
        "channel_id" => "json_extract(vm_t.payload, '$.channel_id')".to_string(),
        "visibility" => "CASE WHEN json_type(vm_t.payload, '$.visibility.mode') = 'text'
                           THEN json_object('mode', json_extract(vm_t.payload, '$.visibility.mode')) END"
            .to_string(),
        "received_at" => "vm_t.received_at".to_string(),
        "account_id" => "vm_t.account_id".to_string(),
        _ => panic!("not a message structural column: {column}"),
    };
    format!(
        "coalesce((SELECT vm_m.{column} FROM message vm_m WHERE vm_m.id = {id}),
                  (SELECT {from_tombstone} FROM op vm_t
                    WHERE vm_t.entity_id = {id} AND vm_t.kind IN ('message.send', 'message.forward')
                      AND NOT EXISTS (SELECT 1 FROM message vm_m2 WHERE vm_m2.id = {id})
                      AND {}
                    ORDER BY vm_t.hlc LIMIT 1))",
        crate::data_locations::is_purged_sql("vm_t")
    )
}

/// SQL boolean: does `id` name a message at all - a projected row, or a send/forward tombstone?
/// An unknown id is an early reference (left alone); a tombstone is a message that is known and
/// erased, which fails closed rather than passing.
pub fn message_known_sql(id: &str) -> String {
    format!(
        "(EXISTS (SELECT 1 FROM message vm_m WHERE vm_m.id = {id})
          OR EXISTS (SELECT 1 FROM op vm_k WHERE vm_k.entity_id = {id}
                       AND vm_k.kind IN ('message.send', 'message.forward') AND {}))",
        crate::data_locations::is_purged_sql("vm_k")
    )
}

/// The channel a message (an SQL expression) is in, from its row or its tombstone.
pub fn message_channel_sql(id: &str) -> String {
    message_meta_sql(id, "channel_id")
}

/// SQL boolean: `id` names a message that was physically erased by a purge (no projected row, but
/// a purged `message.send`/`message.forward` tombstone). The structure survives (D-463); the
/// message itself is gone.
pub fn message_erased_sql(id: &str) -> String {
    format!(
        "(NOT EXISTS (SELECT 1 FROM message vm_m WHERE vm_m.id = {id})
          AND EXISTS (SELECT 1 FROM op vm_e WHERE vm_e.entity_id = {id}
                        AND vm_e.kind IN ('message.send', 'message.forward') AND {}))",
        crate::data_locations::is_purged_sql("vm_e")
    )
}

/// [`message_erased_sql`] from the database.
pub fn message_erased(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(&format!("SELECT {}", message_erased_sql("?1")))?.query_row([id], |r| r.get(0))
}

/// The account a message was sent by, from its row or its tombstone.
pub fn message_account_sql(id: &str) -> String {
    message_meta_sql(id, "account_id")
}

/// Whether a message (an SQL expression) is public: a row's own visibility (NULL is the legacy
/// default public value, any mode other than `all` is private), or a tombstone's mode `all`. A
/// legacy bare `{"purged":true}` tombstone says nothing about who could see it, so it is private,
/// and a damaged row whose `visibility` is not JSON fails closed the same way (`ACCESS-1a`).
pub fn message_public_sql(id: &str) -> String {
    let vis = message_meta_sql(id, "visibility");
    format!(
        "coalesce(((EXISTS (SELECT 1 FROM message vm_mp WHERE vm_mp.id = {id}) AND {vis} IS NULL)
          OR (json_valid({vis}) AND json_extract({vis}, '$.mode') = 'all')), 0)"
    )
}

/// SQL boolean: may `account` (an SQL expression, e.g. `?2`) read the message `id` by the history
/// rule (D-133) - its own, one received after the account's current join, or the `history`
/// permission? The channel and the receive time come from the row or the tombstone, so a purged
/// public parent from before the account joined still hides its thread.
pub fn message_history_sql(account: &str, id: &str) -> String {
    history_of_sql(account, &message_channel_sql(id), &message_meta_sql(id, "received_at"), &message_account_sql(id))
}

/// SQL boolean: the message `id` is the account's own or public (the write-side test of
/// [`message_accessible`]); a legacy tombstone has no visibility and is not public.
pub fn message_own_or_public_sql(account: &str, id: &str) -> String {
    format!("coalesce(({} = {account} OR {}), 0)", message_account_sql(id), message_public_sql(id))
}

/// G0 for a stored message row `m` (an SQL alias): the row is well formed (D-446: a damaged row
/// fails closed, the same as one never seen): it has an author, and its visibility is unset or a
/// known mode (the reference's `valid_message_visibility`). Every reader that decides whether a
/// message row exists asks this first (REST, poll lookup; review r3 high 6), so a damaged row gets
/// one answer on every path, its author's included (no own-row shortcut before G0).
pub fn message_row_shape_sql(m: &str) -> String {
    format!(
        "({m}.account_id IS NOT NULL AND ({m}.visibility IS NULL OR (json_valid({m}.visibility)
            AND json_extract({m}.visibility, '$.mode') IN ('all', 'system_only', 'members'))))"
    )
}

/// A message's own visibility is public (`NULL` is the legacy/default public value).
/// Ancestor visibility is enforced recursively by [`visible_channel_expr_sql`].
pub const PUBLIC_MESSAGE_SQL: &str =
    "(m.visibility IS NULL OR (json_valid(m.visibility) AND json_extract(m.visibility, '$.mode') = 'all'))";

pub fn is_public(value: Option<&Value>) -> bool {
    value.is_none_or(|v| v.is_null() || v.get("mode").and_then(Value::as_str) == Some("all"))
}

/// A message every account that may view its channel may see (not a private aside), for the
/// account in the SQL expression `account` (e.g. `?2`): public itself, join history (D-133) on
/// itself, and its channel (plus every live ancestor thread hop up to the root) passes
/// [`visible_channel_expr_sql`]. Readers add "or it's their own".
pub fn visible_message_sql(account: &str) -> String {
    format!(
        "({PUBLIC_MESSAGE_SQL} AND {} AND {})",
        history_sql(account, "m"),
        visible_channel_expr_sql(account, "m.channel_id", None),
    )
}

/// Sync (`Action::Receive`) variant of [`message_visible_sql`], row or purged tombstone (D-463):
/// soft-deleted channels and spaces still sync (`gates.rs` G6State, `digests::RULE_VERSION`).
fn sync_visible_message_sql(account: &str, id: &str) -> String {
    format!(
        "({} AND {} AND {})",
        message_public_sql(id),
        message_history_sql(account, id),
        sync_visible_channel_expr_sql(account, &message_channel_sql(id), None),
    )
}

/// SQL: the `received_at` floor for join-history filtering (D-133) in `space` for `account`.
/// Returns `i64::MIN` when `account` has `history` or is not a present member (guest),
/// `space_member.joined_at` when a present member without `history`, or `NULL` (fail closed)
/// when a present member has an unknown join time.
fn history_cutoff_sql(account: &str, space: &str) -> String {
    format!(
        "CASE WHEN {} THEN -9223372036854775808
              WHEN EXISTS (SELECT 1 FROM space_member hsm
                            WHERE hsm.space_id = {space} AND hsm.account_id = {account} AND hsm.is_present)
                THEN (SELECT hsm.joined_at FROM space_member hsm
                       WHERE hsm.space_id = {space} AND hsm.account_id = {account} AND hsm.is_present)
              ELSE -9223372036854775808
         END",
        crate::perms::can_space_sql(account, space, "history"),
    )
}

/// History before joining (D-133): may `account` (SQL) read a message by the `history` rule,
/// given its channel, receive time and account (SQL expressions)? Its own, any message for an
/// account that isn't a present member (a guest's channel override already decides), one the
/// server received at or after the account's current join (`space_member.joined_at`; unknown =
/// never, failing closed), or the `history` permission. Projected channels with NULL `space_id`
/// fail closed; unprojected early channels pass.
fn history_of_sql(account: &str, channel: &str, received_at: &str, owner: &str) -> String {
    let space = crate::ancestry::channel_space_sql(channel);
    format!(
        "coalesce(({owner} = {account}
          OR (NOT EXISTS (SELECT 1 FROM channel hcn WHERE hcn.id = {channel} AND hcn.space_id IS NULL)
              AND (coalesce({received_at}, 0) >= coalesce((SELECT coalesce(hsm.joined_at, 9223372036854775807)
                     FROM space_member hsm WHERE hsm.space_id = {space} AND hsm.account_id = {account} AND hsm.is_present), -1)
                   OR {}))), 0)",
        crate::perms::can_space_sql(account, &space, "history")
    )
}

/// History before joining (D-133): may `account` (SQL) read the message row `m` (an alias) by the
/// `history` rule?
pub fn history_sql(account: &str, m: &str) -> String {
    history_of_sql(
        account,
        &format!("{m}.channel_id"),
        &format!("coalesce({m}.received_at, 0)"),
        &format!("{m}.account_id"),
    )
}

/// Shared bounded ancestor walk (D-442, D-443) requiring live space and live ancestor channels
/// (`Fetch` / `Live` / `Notify` / `refer`).
pub(crate) fn visible_channel_expr_sql(account: &str, channel: &str, token_own_only: Option<&str>) -> String {
    crate::ancestry::visible_channel_sql(
        account,
        channel,
        token_own_only,
        &history_cutoff_sql(account, "vis_k.space_id"),
        &crate::perms::can_sql(account, channel, "view"),
        true,
    )
}

/// Sync (`Action::Receive`) variant of [`visible_channel_expr_sql`]: soft-deleted channels and
/// spaces still sync.
fn sync_visible_channel_expr_sql(account: &str, channel: &str, token_own_only: Option<&str>) -> String {
    crate::ancestry::visible_channel_sql(
        account,
        channel,
        token_own_only,
        &history_cutoff_sql(account, "vis_k.space_id"),
        &crate::perms::can_sql(account, channel, "view"),
        false,
    )
}

/// SQL boolean: may `account` read the message `id` (an SQL expression), from its row or its
/// tombstone? Public itself, join history on itself, and its channel (plus full ancestry) visible.
pub fn message_visible_sql(account: &str, id: &str) -> String {
    format!(
        "({} AND {} AND {})",
        message_public_sql(id),
        message_history_sql(account, id),
        visible_channel_expr_sql(account, &message_channel_sql(id), None),
    )
}

/// May `account` see the message `id` (row or D-463 tombstone) as a write's target (`ACCESS.md`
/// §2.9, G2-G4; the one answer `perms::target_hold` asks): its own or public, inside its history
/// window, in a channel whose recorded root it may `view` with the whole ancestry visible. With
/// `fetch` (a new thread's parent) the message itself must also be live (not soft-deleted). A
/// closed chat passes here either way: its state is G6's to judge (`perms::read_only`).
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

/// A live channel `c` the account may view whose entire live thread ancestry is visible to it.
pub(crate) fn visible_channel_sql(account: &str) -> String {
    visible_channel_expr_sql(account, "c.id", None)
}

/// Sync (`Action::Receive`) variant of [`visible_channel_sql`].
fn sync_visible_channel_sql(account: &str) -> String {
    sync_visible_channel_expr_sql(account, "c.id", None)
}

/// Live G6 liveness check for `channel` (delegates to [`crate::ancestry::live_channel_sql`]).
pub(crate) fn live_channel_sql(channel: &str) -> String {
    crate::ancestry::live_channel_sql(channel)
}

/// Whether `account` can currently view `channel` (live channel, live space, `scope_access`, root
/// `view` permission, and full bounded thread ancestry visibility). Shared by REST read receipts,
/// live read-receipt relays (`receipts::eligible_space`), and live typing (`app::typing::channel`).
pub(crate) fn channel_visible(conn: &Connection, account: &str, channel: &str) -> rusqlite::Result<bool> {
    let sql = format!(
        "SELECT EXISTS(SELECT 1 FROM channel c JOIN space s ON s.id = c.space_id
          JOIN scope_access sa ON sa.account_id = ?2 AND sa.scope = 'space:' || s.id
          WHERE c.id = ?1 AND c.deleted_at IS NULL AND s.deleted_at IS NULL AND {})",
        visible_channel_sql("?2"),
    );
    conn.prepare_cached(&sql)?.query_row(params![channel, account], |r| r.get(0))
}

/// The join-history floor (D-133) for `account` in `space`, as [`history_cutoff_sql`] computes it:
/// `i64::MIN` with `history` or for a guest, the join time for a present member without it, and
/// `None` (fail closed) for a present member whose join time is unknown.
pub(crate) fn history_cutoff(conn: &Connection, account: &str, space: &str) -> rusqlite::Result<Option<i64>> {
    conn.prepare_cached(&format!("SELECT {}", history_cutoff_sql("?1", "?2")))?
        .query_row(params![account, space], |r| r.get(0))
}

/// Thread-ancestry walks shared by every account ONE op is judged for (D-443, D3 r9): each channel
/// is walked once through [`crate::ancestry::walk`] and the outcome reused for every recipient of
/// a fan-out, by the sync rule and the chat policy alike. Never keep one across ops: the walks
/// would go stale as the chain changes.
#[derive(Default)]
pub(crate) struct Chains {
    walks: HashMap<String, Rc<crate::ancestry::WalkOutcome>>,
}

impl Chains {
    pub(crate) fn walk(
        &mut self,
        conn: &Connection,
        channel: &str,
    ) -> rusqlite::Result<Rc<crate::ancestry::WalkOutcome>> {
        if let Some(walk) = self.walks.get(channel) {
            return Ok(walk.clone());
        }
        let walk = Rc::new(crate::ancestry::walk(conn, channel)?);
        self.walks.insert(channel.to_string(), walk.clone());
        Ok(walk)
    }
}

/// The ids among `ids` of messages `account` may not read by the history rule alone. Both known
/// kinds count: a projected row and a purged tombstone (which still knows its channel and receive
/// time, D-463); an unknown id is an early reference and passes.
fn history_hidden_sql() -> String {
    format!(
        "SELECT x.id FROM (SELECT value AS id FROM json_each(json_array({{ids}}))) x
          WHERE {} AND NOT {}",
        message_known_sql("x.id"),
        message_history_sql("?1", "x.id")
    )
}

fn visible_attachment_sql(account: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM item_attachment ia JOIN message m ON m.id = ia.owner_id
                 WHERE ia.owner_type = 'message' AND ia.attachment_id = a.id AND {})",
        sync_visible_message_sql(account, "m.id")
    )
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

/// Walk every ancestor channel/message of `channel_id` via [`crate::ancestry::walk`], verifying
/// audience (`stored_public`) and join history (`message_history_sql`) at every ancestor message,
/// matching `ancestry::chain_admits`. An unprojected starting channel or a broken/erased public
/// post-join chain passes here so `perms::write_decision` applies root `view` first and then
/// `forbidden` / D-271 `chat_read_only`.
pub(crate) fn channel_accessible(conn: &Connection, author: &str, channel_id: &str) -> rusqlite::Result<bool> {
    let outcome = crate::ancestry::walk(conn, channel_id)?;
    let hist_sql = format!("SELECT {}", crate::visibility::message_history_sql("?2", "?1"));
    for step in outcome.hops() {
        let Some(parent) = step.via_parent.as_ref() else { continue };
        if parent.account_id.as_deref() != Some(author) {
            if !crate::ancestry::stored_public(parent.visibility.as_deref(), parent.purged) {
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
/// tombstones, and pre-join purged messages fail closed identically to live rows. **No root
/// `view`**: callers that answer for a read target add it ([`crate::perms::read_target_reachable`]).
pub(crate) fn message_accessible(conn: &Connection, author: &str, id: &str) -> rusqlite::Result<bool> {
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
    crate::perms::is_member(conn, author, space)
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
        if let Some(id) = chorus_core::op::message_subject(o) {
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

/// What the sync rule needs to know about the things an op points at, for one account.
trait Lookups {
    /// The account is in the op's space (its owner or a present member), not just a guest.
    fn member(&mut self) -> anyhow::Result<bool>;
    fn message(&mut self, id: &str) -> anyhow::Result<bool>;
    fn channel(&mut self, id: &str) -> anyhow::Result<bool>;
    fn attachment(&mut self, id: &str) -> anyhow::Result<bool>;
    /// The message isn't hidden from the account by the history rule (D-133); unknown passes.
    fn history(&mut self, id: &str) -> anyhow::Result<bool>;
}

/// The effective per-account sync rule for a shared-space op. The sender always retains their
/// own ops; read marks go nowhere else. Everything tied to a channel needs that channel's `view`
/// permission (perms.rs) and,
/// for messages, public visibility; attachment metadata waits for a visible message link. A guest
/// of a channel (not in the space) gets that channel's ops and the space's name, nothing else.
fn visible_with(account: &str, o: &Op, look: &mut dyn Lookups) -> anyhow::Result<bool> {
    if o.account_id.as_deref() == Some(account) || !o.scope.starts_with("space:") {
        return Ok(true);
    }
    let str_of = |key: &str| o.payload.get(key).and_then(Value::as_str);
    let k = o.kind.as_str();
    if k.starts_with("space.") {
        return Ok(matches!(k, "space.create" | "space.set") || look.member()?);
    }
    if k == "message.send" || k == "message.forward" {
        return Ok(is_public(o.payload.get("visibility"))
            && look.channel(str_of("channel_id").unwrap_or_default())?
            && o.entity().map_or(Ok(true), |m| look.history(m))?);
    }
    if k.starts_with("channel.") {
        // a new thread names its parent; later channel ops find it in the projection
        if let Some(parent) = str_of("parent_message_id") {
            return look.message(parent);
        }
        return o.entity().map_or(Ok(false), |c| look.channel(c));
    }
    if k.starts_with("message.")
        || k.starts_with("reaction.")
        || k.starts_with("handover.")
        || k.starts_with("checklist.")
    {
        return chorus_core::op::message_subject(o).map_or(Ok(false), |m| look.message(m));
    }
    if k.starts_with("read.") {
        // read marks are the account's own (unread counts, "track reading per member"): nobody
        // else gets them, or another account would see when it read and, per member, who of it
        // was fronting (NOTIFICATIONS §5)
        return Ok(false);
    }
    if k.starts_with("attachment.") {
        return o.entity().map_or(Ok(false), |a| look.attachment(a));
    }
    look.member()
}

/// Straight from the database, one question at a time; channel ancestry is walked once per op
/// ([`Chains`]) and judged per account by [`crate::ancestry::chain_admits`].
struct Direct<'a> {
    conn: &'a Connection,
    account: &'a str,
    space: &'a str,
    chains: &'a mut Chains,
}

impl Lookups for Direct<'_> {
    fn member(&mut self) -> anyhow::Result<bool> {
        Ok(crate::perms::is_member(self.conn, self.account, self.space)?)
    }
    fn message(&mut self, id: &str) -> anyhow::Result<bool> {
        // The row or a purged tombstone (D-463): a thread create under a purged public parent
        // stays in sync, while a bare/aside tombstone fails closed. Soft-deleted channels and
        // spaces still sync (`Action::Receive`).
        let sql = format!("SELECT {}", sync_visible_message_sql("?1", "?2"));
        Ok(self.conn.prepare_cached(&sql)?.query_row(params![self.account, id], |r| r.get(0))?)
    }
    fn channel(&mut self, id: &str) -> anyhow::Result<bool> {
        let walk = self.chains.walk(self.conn, id)?;
        Ok(crate::ancestry::chain_admits(self.conn, self.account, &walk)?)
    }
    fn attachment(&mut self, id: &str) -> anyhow::Result<bool> {
        let sql = format!("SELECT {} FROM (SELECT ?2 AS id) a", visible_attachment_sql("?1"));
        Ok(self.conn.prepare_cached(&sql)?.query_row(params![self.account, id], |r| r.get(0))?)
    }
    fn history(&mut self, id: &str) -> anyhow::Result<bool> {
        let sql = format!("SELECT NOT EXISTS({})", history_hidden_sql().replace("{ids}", "?2"));
        Ok(self.conn.prepare_cached(&sql)?.query_row(params![self.account, id], |r| r.get(0))?)
    }
}

/// THE answer to "which of these accounts would sync send `o` to" (D-443, NOTIFICATIONS §5): the
/// accounts among `candidates` for which the sync rule holds. Live sync and catch-up ask it for one
/// account ([`op_visible_to`]); notification fan-out (`activity::on_op`) asks it for every other
/// account in the scope at once, so a follower can never be notified of an op sync would not send
/// them. `chains` walks each channel's ancestry once for the whole set.
pub(crate) fn op_recipients(
    conn: &Connection,
    o: &Op,
    candidates: Vec<String>,
    chains: &mut Chains,
) -> anyhow::Result<Vec<String>> {
    let space = o.scope.strip_prefix("space:").unwrap_or_default();
    let mut out = Vec::with_capacity(candidates.len());
    for account in candidates {
        if visible_with(&account, o, &mut Direct { conn, account: &account, space, chains })? {
            out.push(account);
        }
    }
    Ok(out)
}

/// Who is reading, as the version gate sees it (ENCRYPTION §9.1, E2a): the account, and whether this
/// device is below what that account needs (`accounts::below_gate`). A gated reader receives no op
/// holding an envelope, in any scope, and its digests leave them out. The gate is a **device**
/// filter applied beside the access answer ([`op_visible_to`], ACCESS.md §4.1), not an access rule:
/// the one predicate is [`receives`], which every sync reader asks. Small and `Copy`, so ACCESS-1b's
/// `read::receives` takes it over with one call per site.
#[derive(Clone, Copy, Debug)]
pub struct Reader<'a> {
    pub account: &'a str,
    pub gated: bool,
}

impl<'a> Reader<'a> {
    /// A reader at or above its account's gate: the access answer alone.
    pub fn capable(account: &'a str) -> Self {
        Reader { account, gated: false }
    }
}

/// The version gate's half of "may this device receive `o`": a gated reader gets no op that holds
/// an envelope (core's `seal::op::holds_envelope`, the one answer to that question).
pub fn gate_passes(reader: Reader<'_>, o: &Op) -> bool {
    !reader.gated || !chorus_core::seal::op::holds_envelope(&o.kind, &o.payload)
}

/// May this device receive `o` through sync? The version gate, then the access answer.
pub fn receives(conn: &Connection, reader: Reader<'_>, o: &Op) -> anyhow::Result<bool> {
    Ok(gate_passes(reader, o) && op_visible_to(conn, reader.account, o)?)
}

/// May `account` receive `o` through sync? [`op_recipients`] for one account.
pub fn op_visible_to(conn: &Connection, account: &str, o: &Op) -> anyhow::Result<bool> {
    Ok(!op_recipients(conn, o, vec![account.to_string()], &mut Chains::default())?.is_empty())
}

/// First pass over a page: answer yes to everything and note what was asked.
#[derive(Default)]
struct Record {
    messages: HashSet<String>,
    channels: HashSet<String>,
    attachments: HashSet<String>,
    history: HashSet<String>,
}

impl Lookups for Record {
    fn member(&mut self) -> anyhow::Result<bool> {
        Ok(true)
    }
    fn message(&mut self, id: &str) -> anyhow::Result<bool> {
        self.messages.insert(id.to_string());
        Ok(true)
    }
    fn channel(&mut self, id: &str) -> anyhow::Result<bool> {
        self.channels.insert(id.to_string());
        Ok(true)
    }
    fn attachment(&mut self, id: &str) -> anyhow::Result<bool> {
        self.attachments.insert(id.to_string());
        Ok(true)
    }
    fn history(&mut self, id: &str) -> anyhow::Result<bool> {
        self.history.insert(id.to_string());
        Ok(true)
    }
}

/// Second pass: the answers, fetched in one query per kind.
struct Known {
    member: bool,
    messages: HashSet<String>,
    channels: HashSet<String>,
    attachments: HashSet<String>,
    /// messages the history rule hides (D-133)
    before_join: HashSet<String>,
}

impl Lookups for Known {
    fn member(&mut self) -> anyhow::Result<bool> {
        Ok(self.member)
    }
    fn message(&mut self, id: &str) -> anyhow::Result<bool> {
        Ok(self.messages.contains(id))
    }
    fn channel(&mut self, id: &str) -> anyhow::Result<bool> {
        Ok(self.channels.contains(id))
    }
    fn attachment(&mut self, id: &str) -> anyhow::Result<bool> {
        Ok(self.attachments.contains(id))
    }
    fn history(&mut self, id: &str) -> anyhow::Result<bool> {
        Ok(!self.before_join.contains(id))
    }
}

/// The ids in `ids` for which `query` (with `?1` = the account and `{ids}` = the list) holds.
fn matching_ids(
    conn: &Connection,
    account: &str,
    ids: &HashSet<String>,
    query: &str,
) -> anyhow::Result<HashSet<String>> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let marks = (2..ids.len() + 2).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
    let sql = query.replace("{ids}", &marks);
    let mut statement = conn.prepare(&sql)?;
    let args = std::iter::once(account).chain(ids.iter().map(String::as_str));
    let rows = statement.query_map(params_from_iter(args), |r| r.get::<_, String>(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// A page's digest for one account: the same rule as [`op_visible_to`], with one query per kind
/// of thing the page points at instead of one per op. Ops a windowed replica leaves out don't
/// count (`chorus_core::sync::outside_window`, SYNC §6.5).
fn visible_page(
    conn: &Connection,
    reader: Reader<'_>,
    space: &str,
    page: &[Op],
    window: Option<i64>,
) -> anyhow::Result<Digest> {
    let account = reader.account;
    let mut asked = Record::default();
    for o in page {
        visible_with(account, o, &mut asked)?;
    }
    let mut known = Known {
        member: crate::perms::is_member(conn, account, space)?,
        messages: matching_ids(
            conn,
            account,
            &asked.messages,
            &format!(
                "SELECT x.id FROM (SELECT value AS id FROM json_each(json_array({{ids}}))) x WHERE {}",
                sync_visible_message_sql("?1", "x.id")
            ),
        )?,
        channels: matching_ids(
            conn,
            account,
            &asked.channels,
            &format!("SELECT c.id FROM channel c WHERE c.id IN ({{ids}}) AND {}", sync_visible_channel_sql("?1")),
        )?,
        attachments: matching_ids(
            conn,
            account,
            &asked.attachments,
            &format!(
                "SELECT a.id FROM (SELECT value AS id FROM json_each(json_array({{ids}}))) a WHERE {}",
                visible_attachment_sql("?1")
            ),
        )?,
        before_join: matching_ids(conn, account, &asked.history, &history_hidden_sql())?,
    };
    let mut digest = Digest::default();
    for o in page.iter().filter(|o| !chorus_core::sync::outside_window(o, window) && gate_passes(reader, o)) {
        if visible_with(account, o, &mut known)? {
            digest.add(&o.id);
        }
    }
    Ok(digest)
}

/// The digest must contain exactly the op ids this account can receive in catch-up.
pub fn visible_digest(conn: &Connection, account: &str, scope: &str) -> anyhow::Result<Digest> {
    visible_digest_in(conn, account, scope, None)
}

/// [`visible_digest_for`] for a capable reader (the access answer alone).
pub fn visible_digest_in(conn: &Connection, account: &str, scope: &str, window: Option<i64>) -> anyhow::Result<Digest> {
    visible_digest_for(conn, Reader::capable(account), scope, window)
}

/// [`visible_digest`] for a windowed replica (SYNC §6.5): without the message-family ops written
/// before `window`, which it neither receives nor keeps.
///
/// A gated reader never takes the two `oplog::digest` shortcuts (a non-space scope, a space with no
/// foreign ops): the account scope is exactly where sealed ops are, so its digest is always folded
/// with the version gate's filter.
pub fn visible_digest_for(
    conn: &Connection,
    reader: Reader<'_>,
    scope: &str,
    window: Option<i64>,
) -> anyhow::Result<Digest> {
    let account = reader.account;
    if reader.gated {
        let started = std::time::Instant::now();
        let digest = filtered_digest(conn, reader, scope, window);
        crate::metrics::get().digest_filtered.since(started);
        return digest;
    }
    // outside space scopes nothing is filtered, nor windowed (no message-family ops there)
    if !scope.starts_with("space:")
        || (window.is_none()
            && !conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM op WHERE scope=?1 AND status='applied' AND account_id IS NOT ?2)",
                params![scope, account],
                |r| r.get::<_, bool>(0),
            )?)
    {
        return oplog::digest(conn, scope);
    }
    let started = std::time::Instant::now();
    let digest = filtered_digest(conn, reader, scope, window);
    crate::metrics::get().digest_filtered.since(started);
    digest
}

/// The digest of the ops in `(after, to]`: the bounded delta the catch-up handoff adds to a base
/// computed outside the writer. Reads in [`filtered_digest`]'s pages, so memory stays one page.
pub fn digest_between(
    conn: &Connection,
    reader: Reader<'_>,
    scope: &str,
    window: Option<i64>,
    after: i64,
    to: i64,
) -> anyhow::Result<Digest> {
    let mut digest = Digest::default();
    let space = scope.strip_prefix("space:").unwrap_or_default();
    let mut cursor = after;
    while cursor < to {
        let page: Vec<Op> =
            oplog::scope_after(conn, scope, cursor, 1000)?.into_iter().filter(|o| o.seq.unwrap_or(0) <= to).collect();
        let Some(last) = page.last().and_then(|o| o.seq) else { break };
        let part = visible_page(conn, reader, space, &page, window)?;
        for (total, part) in digest.xor.iter_mut().zip(part.xor) {
            *total ^= part;
        }
        digest.count += part.count;
        cursor = last;
        if page.len() < 1000 || cursor >= to {
            break;
        }
    }
    Ok(digest)
}

fn filtered_digest(conn: &Connection, reader: Reader<'_>, scope: &str, window: Option<i64>) -> anyhow::Result<Digest> {
    let mut digest = Digest::default();
    let mut cursor = 0;
    loop {
        let page = oplog::scope_after(conn, scope, cursor, 1000)?;
        let Some(last) = page.last().and_then(|o| o.seq) else { break };
        cursor = last;
        let short = page.len() < 1000;
        let part = visible_page(conn, reader, scope.strip_prefix("space:").unwrap_or_default(), &page, window)?;
        for (total, page_part) in digest.xor.iter_mut().zip(part.xor) {
            *total ^= page_part;
        }
        digest.count += part.count;
        if short {
            break;
        }
    }
    Ok(digest)
}

/// A public send can make earlier out-of-order edits and pre-send attachment ops readable.
/// Re-send them live; op ids make duplicates harmless and catch-up already includes them.
pub fn backfill_for_public_send(conn: &Connection, o: &Op) -> anyhow::Result<Vec<Op>> {
    if !matches!(o.kind.as_str(), "message.send" | "message.forward") || !is_public(o.payload.get("visibility")) {
        return Ok(Vec::new());
    }
    let Some(message_id) = o.entity() else { return Ok(Vec::new()) };
    let before = o.seq.unwrap_or(i64::MAX);
    let mut earlier = oplog::for_entity(conn, message_id)?;
    for id in o.payload.get("attachments").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        earlier.extend(oplog::for_entity(conn, id)?);
    }
    // Indexed by `op_message_ref` and `op_target_ref` (0026_scope_digest.sql): finds earlier
    // payload-only message references and out-of-order owner reactions keyed only by `target_id`
    // (Hydrogen 5).
    let mut st = conn.prepare_cached(
        "SELECT id FROM op WHERE json_extract(payload, '$.message_id')=?3
           AND scope=?1 AND seq<?2 AND status='applied'
         UNION
         SELECT id FROM op WHERE json_extract(payload, '$.target_id')=?3
           AND json_extract(payload, '$.target_type') IS NOT 'post'
           AND scope=?1 AND seq<?2 AND status='applied'",
    )?;
    let ids: Vec<String> =
        st.query_map(params![o.scope, before, message_id], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for id in ids {
        if let Some(op) = oplog::by_id(conn, &id)? {
            earlier.push(op);
        }
    }
    // threads (and nested threads) started under this message before it arrived, and their messages
    let space = o.scope.strip_prefix("space:").unwrap_or_default();
    let (threads, msgs) = crate::ancestry::descendant_threads_and_messages(conn, message_id, space)?;
    for thread in threads {
        earlier.extend(oplog::for_entity(conn, &thread)?);
    }
    for m in msgs {
        earlier.extend(oplog::for_entity(conn, &m)?);
    }
    Ok(earlier.into_iter().filter(|op| op.scope == o.scope && op.seq.is_some_and(|seq| seq < before)).collect())
}
