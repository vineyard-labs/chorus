//! Structured chat visibility shared by notifications and cross-account reads.

use std::collections::HashSet;

use chorus_core::op::Op;
use chorus_core::sync::Digest;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::Value;

use crate::oplog;

/// A message's own visibility is public (`NULL` is the legacy/default public value).
/// Ancestor visibility is enforced recursively by [`visible_channel_expr_sql`].
pub const PUBLIC_MESSAGE_SQL: &str = "(m.visibility IS NULL OR json_extract(m.visibility, '$.mode') = 'all')";

pub fn is_public(value: Option<&Value>) -> bool {
    value.is_none_or(|v| v.is_null() || v.get("mode").and_then(Value::as_str) == Some("all"))
}

/// A message every account that may view its channel may see (not a private aside), for the
/// account in the SQL expression `account` (e.g. `?2`): public itself, join history (D-133) on
/// itself, and its channel (plus every ancestor thread hop up to the root) passes
/// [`visible_channel_expr_sql`]. Readers add "or it's their own".
pub fn visible_message_sql(account: &str) -> String {
    format!(
        "({PUBLIC_MESSAGE_SQL} AND {} AND {})",
        history_sql(account, "m"),
        visible_channel_expr_sql(account, "m.channel_id", None),
    )
}

/// SQL: the space a channel (an SQL expression) is in; a thread with no `space_id` of its own
/// walks up to its ancestor's space recursively without a depth cap.
fn space_of_channel_sql(channel: &str) -> String {
    format!(
        "(SELECT coalesce(hc.space_id, (
            WITH RECURSIVE hs_up(id, kind, parent, space) AS (
              SELECT hc.id, coalesce(hc.kind, 'text'), hc.parent_message_id, hc.space_id
              UNION
              SELECT hn.id, coalesce(hn.kind, 'text'), hn.parent_message_id, hn.space_id
              FROM hs_up JOIN message hm ON hm.id = hs_up.parent JOIN channel hn ON hn.id = hm.channel_id
              WHERE hs_up.kind = 'thread' AND hs_up.space IS NULL)
            SELECT hs_up.space FROM hs_up WHERE hs_up.space IS NOT NULL LIMIT 1))
          FROM channel hc WHERE hc.id = {channel})"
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

/// History before joining (D-133): may `account` (SQL) read the message row `m` (an alias) by the
/// `history` rule? Its own, any message for an account that isn't a present member (a guest's
/// channel override already decides), one the server received at or after the account's current
/// join (`space_member.joined_at`; unknown = never, failing closed), or the `history` permission.
pub fn history_sql(account: &str, m: &str) -> String {
    let space = space_of_channel_sql(&format!("{m}.channel_id"));
    format!(
        "({m}.account_id = {account}
          OR coalesce({m}.received_at, 0) >= coalesce((SELECT coalesce(hsm.joined_at, 9223372036854775807)
               FROM space_member hsm WHERE hsm.space_id = {space} AND hsm.account_id = {account} AND hsm.is_present), -1)
          OR {})",
        crate::perms::can_space_sql(account, &space, "history")
    )
}

/// Shared cycle-safe, unbounded-depth ancestor walk (D3 r7 Group B): `channel` (an SQL expression
/// for a channel id, e.g. `c.id` or `m.channel_id`) is visible to `account` iff:
/// 1. `account` has `view` on its same-space root channel (`perms::can_sql`, recursive via `UNION`).
/// 2. If `channel` is a thread, EVERY ancestor hop up to the root stays in the same space, has no
///    cycle, has a live parent message row, and satisfies BOTH message audience (own or public;
///    when `token_own_only` is `Some(flag)` and `flag != 0`, own only) AND join history (D-133).
///
/// Non-thread channels skip the CTE completely.
pub(crate) fn visible_channel_expr_sql(account: &str, channel: &str, token_own_only: Option<&str>) -> String {
    let audience = match token_own_only {
        Some(flag) => format!(
            "(vis_m.account_id = {account} OR ({flag} = 0 AND (vis_m.visibility IS NULL OR json_extract(vis_m.visibility, '$.mode') = 'all')))"
        ),
        None => format!(
            "(vis_m.account_id = {account} OR vis_m.visibility IS NULL OR json_extract(vis_m.visibility, '$.mode') = 'all')"
        ),
    };
    let cutoff = history_cutoff_sql(account, "vis_c.space_id");
    format!(
        "({view} AND coalesce((SELECT CASE WHEN coalesce(vis_c.kind, 'text') <> 'thread' THEN 1 ELSE (
            WITH RECURSIVE vis_up(id, kind, parent, space, cutoff, ok) AS (
              SELECT vis_c.id, 'thread', vis_c.parent_message_id, vis_c.space_id, {cutoff}, 1
              UNION
              SELECT vis_n.id, coalesce(vis_n.kind, 'text'), vis_n.parent_message_id, vis_n.space_id, vis_up.cutoff,
                     CASE WHEN {audience}
                           AND (vis_m.account_id = {account}
                                OR (vis_up.cutoff IS NOT NULL AND coalesce(vis_m.received_at, 0) >= vis_up.cutoff))
                          THEN 1 ELSE 0 END
              FROM vis_up
              JOIN message vis_m ON vis_m.id = vis_up.parent
              JOIN channel vis_n ON vis_n.id = vis_m.channel_id
              WHERE vis_up.kind = 'thread' AND vis_up.ok = 1 AND vis_n.space_id = vis_up.space
            )
            SELECT EXISTS (SELECT 1 FROM vis_up WHERE vis_up.kind <> 'thread' AND vis_up.ok = 1)
          ) END FROM channel vis_c WHERE vis_c.id = {channel}), 0))",
        view = crate::perms::can_sql(account, channel, "view"),
    )
}

/// A channel `c` the account may view whose entire thread ancestry is visible to it.
pub(crate) fn visible_channel_sql(account: &str) -> String {
    visible_channel_expr_sql(account, "c.id", None)
}

/// The ids among `ids` of messages `account` may not read by the history rule alone.
fn history_hidden_sql() -> String {
    format!("SELECT m.id FROM message m WHERE m.id IN ({{ids}}) AND NOT {}", history_sql("?1", "m"))
}

fn visible_attachment_sql(account: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM item_attachment ia JOIN message m ON m.id = ia.owner_id
                 WHERE ia.owner_type = 'message' AND ia.attachment_id = a.id AND {})",
        visible_message_sql(account)
    )
}

fn post_readable(conn: &Connection, author: &str, id: &str) -> rusqlite::Result<bool> {
    let readable = crate::posts::readable_sql("?2");
    let sql = format!("SELECT p.deleted_at IS NULL AND {readable} FROM post p WHERE p.id=?1");
    // Own offline references may reach the server before their target. An existing post,
    // including one owned by another account, must be readable when the referencing op is accepted.
    Ok(conn.query_row(&sql, params![id, author], |r| r.get(0)).optional()?.unwrap_or(true))
}

/// A message row's owner and stored visibility: the author's own, or not an aside.
fn own_or_public(owner: Option<&str>, visibility: Option<&str>, author: &str) -> bool {
    owner == Some(author)
        || visibility.is_none_or(|s| serde_json::from_str::<Value>(s).is_ok_and(|v| is_public(Some(&v))))
}

/// Walk every ancestor channel/message of `channel_id` (same-space, cycle-checked, no depth cap),
/// verifying audience (`own_or_public`) and join history (`history_sql`) at every ancestor message.
/// An unprojected starting channel or an erased/missing parent message passes here (handled by
/// `perms::can` / `perms::read_only`); a cycle or cross-space hop fails closed.
fn channel_accessible(conn: &Connection, author: &str, channel_id: &str) -> rusqlite::Result<bool> {
    let hist_sql = format!("SELECT {} FROM message m WHERE m.id = ?1", history_sql("?2", "m"));
    let mut cur = channel_id.to_string();
    let mut expected_space: Option<String> = None;
    let mut seen = HashSet::new();
    loop {
        let row: Option<(Option<String>, Option<String>, Option<String>)> = conn
            .prepare_cached("SELECT space_id, kind, parent_message_id FROM channel WHERE id = ?1")?
            .query_row([&cur], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let Some((space_id, kind, parent)) = row else {
            return Ok(seen.is_empty());
        };
        match (&expected_space, &space_id) {
            (None, Some(s)) => expected_space = Some(s.clone()),
            // Cross-space / cyclic / broken thread chains have no root channel and are refused by
            // `perms::write_decision` (`forbidden` for guests or `chat_read_only` per D-271 for
            // members), rather than misreporting them as another account's private aside.
            (Some(want), got) if got.as_deref() != Some(want.as_str()) => return Ok(true),
            _ => {}
        }
        if kind.as_deref() != Some("thread") {
            return Ok(true);
        }
        if !seen.insert(cur.clone()) {
            return Ok(true);
        }
        let Some(parent_id) = parent else { return Ok(true) };
        let parent_row: Option<(Option<String>, Option<String>, Option<String>)> = conn
            .prepare_cached("SELECT account_id, visibility, channel_id FROM message WHERE id = ?1")?
            .query_row([&parent_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let Some((p_owner, p_vis, p_channel)) = parent_row else {
            // Missing/erased parent is not a hidden aside or pre-join message; perms/read_only
            // decides how to refuse it.
            return Ok(true);
        };
        if !own_or_public(p_owner.as_deref(), p_vis.as_deref(), author) {
            return Ok(false);
        }
        if !conn.prepare_cached(&hist_sql)?.query_row(params![&parent_id, author], |r| r.get::<_, bool>(0))? {
            return Ok(false);
        }
        let Some(p_channel) = p_channel else {
            return Ok(true);
        };
        cur = p_channel;
    }
}

/// A message and its entire thread ancestry the author may act on; an unknown id passes.
fn message_accessible(conn: &Connection, author: &str, id: &str) -> rusqlite::Result<bool> {
    let row: Option<(Option<String>, Option<String>, Option<String>)> = conn
        .prepare_cached("SELECT account_id, visibility, channel_id FROM message WHERE id = ?1")?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    let Some((owner, visibility, channel_id)) = row else { return Ok(true) };
    if !own_or_public(owner.as_deref(), visibility.as_deref(), author) {
        return Ok(false);
    }
    let hist_sql = format!("SELECT {} FROM message m WHERE m.id = ?1", history_sql("?2", "m"));
    if !conn.prepare_cached(&hist_sql)?.query_row(params![id, author], |r| r.get::<_, bool>(0))? {
        return Ok(false);
    }
    match channel_id {
        Some(ch) => channel_accessible(conn, author, &ch),
        None => Ok(true),
    }
}

/// A participant cannot mutate a private aside or private post owned by another account, even with
/// a guessed id. Normal public-message authorization remains in the existing scope rules.
pub fn related_write_allowed(conn: &Connection, author: &str, o: &Op) -> anyhow::Result<bool> {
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
        for key in ["reply_to", "forward_of_id"] {
            if let Some(mid) = o.payload.get(key).and_then(Value::as_str)
                && !message_accessible(conn, author, mid)?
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
        if let Some(id) = chorus_core::op::message_subject(o) {
            return Ok(message_accessible(conn, author, id)?);
        }
    }
    Ok(true)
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

/// Straight from the database, one question at a time.
struct Direct<'a> {
    conn: &'a Connection,
    account: &'a str,
    space: &'a str,
}

impl Lookups for Direct<'_> {
    fn member(&mut self) -> anyhow::Result<bool> {
        Ok(crate::perms::is_member(self.conn, self.account, self.space)?)
    }
    fn message(&mut self, id: &str) -> anyhow::Result<bool> {
        let sql = format!("SELECT EXISTS(SELECT 1 FROM message m WHERE m.id = ?2 AND {})", visible_message_sql("?1"));
        Ok(self.conn.prepare_cached(&sql)?.query_row(params![self.account, id], |r| r.get(0))?)
    }
    fn channel(&mut self, id: &str) -> anyhow::Result<bool> {
        let sql = format!("SELECT EXISTS(SELECT 1 FROM channel c WHERE c.id = ?2 AND {})", visible_channel_sql("?1"));
        Ok(self.conn.prepare_cached(&sql)?.query_row(params![self.account, id], |r| r.get(0))?)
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

pub fn op_visible_to(conn: &Connection, account: &str, o: &Op) -> anyhow::Result<bool> {
    let space = o.scope.strip_prefix("space:").unwrap_or_default();
    visible_with(account, o, &mut Direct { conn, account, space })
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
    account: &str,
    space: &str,
    page: &[Op],
    window: Option<i64>,
) -> anyhow::Result<Digest> {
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
            &format!("SELECT m.id FROM message m WHERE m.id IN ({{ids}}) AND {}", visible_message_sql("?1")),
        )?,
        channels: matching_ids(
            conn,
            account,
            &asked.channels,
            &format!("SELECT c.id FROM channel c WHERE c.id IN ({{ids}}) AND {}", visible_channel_sql("?1")),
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
    for o in page.iter().filter(|o| !chorus_core::sync::outside_window(o, window)) {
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

/// [`visible_digest`] for a windowed replica (SYNC §6.5): without the message-family ops written
/// before `window`, which it neither receives nor keeps.
pub fn visible_digest_in(conn: &Connection, account: &str, scope: &str, window: Option<i64>) -> anyhow::Result<Digest> {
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
    let digest = filtered_digest(conn, account, scope, window);
    crate::metrics::get().digest_filtered.since(started);
    digest
}

/// The digest of the ops in `(after, to]`: the bounded delta the catch-up handoff adds to a base
/// computed outside the writer. Reads in [`filtered_digest`]'s pages, so memory stays one page.
pub fn digest_between(
    conn: &Connection,
    account: &str,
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
        let part = visible_page(conn, account, space, &page, window)?;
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

fn filtered_digest(conn: &Connection, account: &str, scope: &str, window: Option<i64>) -> anyhow::Result<Digest> {
    let mut digest = Digest::default();
    let mut cursor = 0;
    loop {
        let page = oplog::scope_after(conn, scope, cursor, 1000)?;
        let Some(last) = page.last().and_then(|o| o.seq) else { break };
        cursor = last;
        let short = page.len() < 1000;
        let part = visible_page(conn, account, scope.strip_prefix("space:").unwrap_or_default(), &page, window)?;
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
    // (by the op_message_ref index: this runs for every public send)
    let mut st = conn.prepare_cached(
        "SELECT id FROM op WHERE json_extract(payload, '$.message_id')=?3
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
    let mut pending_msgs = vec![message_id.to_string()];
    let mut seen_threads = HashSet::new();
    let mut seen_msgs = HashSet::new();
    seen_msgs.insert(message_id.to_string());
    while let Some(parent_msg) = pending_msgs.pop() {
        let mut st = conn.prepare_cached(
            "SELECT id FROM channel WHERE kind = 'thread' AND parent_message_id = ?1 AND space_id = ?2",
        )?;
        let threads: Vec<String> = st.query_map(params![parent_msg, space], |r| r.get(0))?.collect::<Result<_, _>>()?;
        for thread in threads {
            if !seen_threads.insert(thread.clone()) {
                continue;
            }
            earlier.extend(oplog::for_entity(conn, &thread)?);
            let mut st = conn.prepare_cached("SELECT id FROM message WHERE channel_id = ?1")?;
            let msgs: Vec<String> = st.query_map([&thread], |r| r.get(0))?.collect::<Result<_, _>>()?;
            for m in msgs {
                earlier.extend(oplog::for_entity(conn, &m)?);
                if seen_msgs.insert(m.clone()) {
                    pending_msgs.push(m);
                }
            }
        }
    }
    Ok(earlier.into_iter().filter(|op| op.scope == o.scope && op.seq.is_some_and(|seq| seq < before)).collect())
}
