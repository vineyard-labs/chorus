//! `access::read` (`docs/ACCESS.md` §4.1, §4.2): reading a message or a channel, and whether an op
//! reaches a reader. Formerly the read half of `visibility.rs` (with `messages::readable`, and the
//! channel checks of `receipts::eligible_space` and `app::typing::channel`).
//!
//! **One rule, two forms** (§4.1): [`op_recipients`]/[`op_visible_to`] answer per op in Rust (live
//! fan-out, sync, catch-up), [`visible_digest_in`]/[`digest_between`] in batches through SQL (digest
//! pages); both go through [`visible_with`]'s one rule, and `tests/fanout_agreement.rs` pins that
//! the chain's two forms (`chain::chain_admits`, `chain::visible_channel_sql`) agree.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use chorus_core::op::Op;
use chorus_core::sync::Digest;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::Value;

use crate::access::chain::message_channel_sql;
use crate::access::item::{
    PUBLIC_MESSAGE_SQL, history_cutoff_sql, history_hidden_sql, history_sql, is_public, message_history_sql,
    message_public_sql, message_row_shape_sql,
};
use crate::api_data::{DataError, Principal};
use crate::oplog;

/// A message every account that may view its channel may see (not a private aside), for the
/// account in the SQL expression `account` (e.g. `?2`): public itself, join history (D-133) on
/// itself, and its channel (plus every live ancestor thread hop up to the root) passes
/// [`visible_channel_expr_sql`]. Readers add "or it's their own".
pub fn shared_message_sql(account: &str) -> String {
    format!(
        "({PUBLIC_MESSAGE_SQL} AND {} AND {})",
        history_sql(account, "m"),
        visible_channel_expr_sql(account, "m.channel_id", None),
    )
}

/// Sync (`Action::Receive`) variant of [`message_visible_sql`], row or purged tombstone (D-463):
/// soft-deleted channels and spaces still sync (`gates.rs` G6State, `digests::RULE_VERSION`).
pub(crate) fn sync_visible_message_sql(account: &str, id: &str) -> String {
    format!(
        "({} AND {} AND {})",
        message_public_sql(id),
        message_history_sql(account, id),
        sync_visible_channel_expr_sql(account, &message_channel_sql(id), None),
    )
}

/// Shared bounded ancestor walk (D-442, D-443) requiring live space and live ancestor channels
/// (`Fetch` / `Live` / `Notify` / `refer`).
pub(crate) fn visible_channel_expr_sql(account: &str, channel: &str, token_own_only: Option<&str>) -> String {
    crate::access::chain::visible_channel_sql(
        account,
        channel,
        token_own_only,
        &history_cutoff_sql(account, "vis_k.space_id"),
        &crate::access::rights::can_sql(account, channel, "view"),
        true,
    )
}

/// Sync (`Action::Receive`) variant of [`visible_channel_expr_sql`]: soft-deleted channels and
/// spaces still sync.
pub(crate) fn sync_visible_channel_expr_sql(account: &str, channel: &str, token_own_only: Option<&str>) -> String {
    crate::access::chain::visible_channel_sql(
        account,
        channel,
        token_own_only,
        &history_cutoff_sql(account, "vis_k.space_id"),
        &crate::access::rights::can_sql(account, channel, "view"),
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

/// A live channel `c` the account may view whose entire live thread ancestry is visible to it.
pub(crate) fn visible_channel_sql(account: &str) -> String {
    visible_channel_expr_sql(account, "c.id", None)
}

/// Sync (`Action::Receive`) variant of [`visible_channel_sql`].
pub(crate) fn sync_visible_channel_sql(account: &str) -> String {
    sync_visible_channel_expr_sql(account, "c.id", None)
}

/// Live G6 liveness check for `channel` (delegates to [`crate::access::chain::live_channel_sql`]).
pub(crate) fn live_channel_sql(channel: &str) -> String {
    crate::access::chain::live_channel_sql(channel)
}

/// Whether `account` can currently view `channel` (live channel, live space, `scope_access`, root
/// `view` permission, and full bounded thread ancestry visibility). Shared by REST read receipts,
/// live read-receipt relays (`receipts::eligible_space`), and live typing (`app::typing::channel`).
pub fn channel_visible(conn: &Connection, account: &str, channel: &str) -> rusqlite::Result<bool> {
    let sql = format!(
        "SELECT EXISTS(SELECT 1 FROM channel c JOIN space s ON s.id = c.space_id
          JOIN scope_access sa ON sa.account_id = ?2 AND sa.scope = 'space:' || s.id
          WHERE c.id = ?1 AND c.deleted_at IS NULL AND s.deleted_at IS NULL AND {})",
        visible_channel_sql("?2"),
    );
    conn.prepare_cached(&sql)?.query_row(params![channel, account], |r| r.get(0))
}

/// Thread-ancestry walks shared by every account ONE op is judged for (D-443, D3 r9): each channel
/// is walked once through [`crate::access::chain::walk`] and the outcome reused for every recipient of
/// a fan-out, by the sync rule and the chat policy alike. Never keep one across ops: the walks
/// would go stale as the chain changes.
#[derive(Default)]
pub(crate) struct Chains {
    walks: HashMap<String, Rc<crate::access::chain::WalkOutcome>>,
}

impl Chains {
    pub(crate) fn walk(
        &mut self,
        conn: &Connection,
        channel: &str,
    ) -> rusqlite::Result<Rc<crate::access::chain::WalkOutcome>> {
        if let Some(walk) = self.walks.get(channel) {
            return Ok(walk.clone());
        }
        let walk = Rc::new(crate::access::chain::walk(conn, channel)?);
        self.walks.insert(channel.to_string(), walk.clone());
        Ok(walk)
    }
}

pub(crate) fn visible_attachment_sql(account: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM item_attachment ia JOIN message m ON m.id = ia.owner_id
                 WHERE ia.owner_type = 'message' AND ia.attachment_id = a.id AND {})",
        sync_visible_message_sql(account, "m.id")
    )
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
        if let Some(parent) = crate::access::subject::thread_parent(o) {
            return look.message(parent);
        }
        return o.entity().map_or(Ok(false), |c| look.channel(c));
    }
    if k.starts_with("message.")
        || k.starts_with("reaction.")
        || k.starts_with("handover.")
        || k.starts_with("checklist.")
    {
        return crate::access::subject::of(o).map_or(Ok(false), |m| look.message(m));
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
/// ([`Chains`]) and judged per account by [`crate::access::chain::chain_admits`].
struct Direct<'a> {
    conn: &'a Connection,
    account: &'a str,
    space: &'a str,
    chains: &'a mut Chains,
}

impl Lookups for Direct<'_> {
    fn member(&mut self) -> anyhow::Result<bool> {
        Ok(crate::access::rights::is_member(self.conn, self.account, self.space)?)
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
        Ok(crate::access::chain::chain_admits(self.conn, self.account, &walk)?)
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
/// the one predicate is [`receives`], which every sync reader asks.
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
        member: crate::access::rights::is_member(conn, account, space)?,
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
    let (threads, msgs) = crate::access::chain::descendant_threads_and_messages(conn, message_id, space)?;
    for thread in threads {
        earlier.extend(oplog::for_entity(conn, &thread)?);
    }
    for m in msgs {
        earlier.extend(oplog::for_entity(conn, &m)?);
    }
    Ok(earlier.into_iter().filter(|op| op.scope == o.scope && op.seq.is_some_and(|seq| seq < before)).collect())
}

/// `?2` = the account, `?3` = 1 for an API token (own messages and own-only ancestors, requiring `view`).
pub(crate) fn message_sql() -> String {
    format!(
        "{live} AND ((?3 = 0 AND {device}) OR (?3 <> 0 AND m.account_id=?2 AND {tok_chan}))",
        live = live_message_sql("?2"),
        device = device_readable_sql("?2"),
        tok_chan = visible_channel_expr_sql("?2", "m.channel_id", Some("?3")),
    )
}

/// The row half of every message read (`m` a message, `c` its channel, `account` an SQL
/// expression): the message and its channel live, G0's row shape ([`message_row_shape_sql`]: an
/// author on record and a known visibility mode; a damaged row is never readable, its author's
/// included, 1a review r3 high 6), and the space's scope held by the reader.
fn live_message_sql(account: &str) -> String {
    format!(
        "m.deleted_at IS NULL AND c.deleted_at IS NULL AND {shape}
         AND EXISTS (SELECT 1 FROM scope_access sa WHERE sa.account_id={account} AND sa.scope='space:'||c.space_id)",
        shape = message_row_shape_sql("m"),
    )
}

/// What a device session (`account`, an SQL expression) may read of the message `m`: its own in a
/// live channel, or a shared one ([`shared_message_sql`]).
fn device_readable_sql(account: &str) -> String {
    format!(
        "((m.account_id={account} AND {live_ch}) OR {vis_msg})",
        live_ch = live_channel_sql("m.channel_id"),
        vis_msg = shared_message_sql(account),
    )
}

/// SQL boolean: may a device session of `account` (an SQL expression) read the message `m` (in
/// channel `c`) now? Exactly [`message_sql`]'s device rule, for callers with their own parameters
/// (a poll's readability; Astra stage-A review, finding 4).
pub(crate) fn device_message_sql(account: &str) -> String {
    format!("({} AND {})", live_message_sql(account), device_readable_sql(account))
}

/// Whether `account` (a device session, not a token) may read message `id` here: the rule of
/// every read in this module. Notifications use it to drop items whose message is gone (D-149)
/// and, in a DM space, one whose chat is kept to members none of whom front (D-098): the item
/// quotes the message and names the chat, so it has to follow the same rule as `list`/`one`.
pub fn readable_by(conn: &Connection, account: &str, id: &str) -> Result<bool, DataError> {
    let sql = format!(
        "SELECT c.id, s.kind FROM message m JOIN channel c ON c.id=m.channel_id
         JOIN space s ON s.id=c.space_id WHERE m.id=?1 AND {}",
        message_sql()
    );
    let Some((channel, kind)) = conn
        .prepare_cached(&sql)?
        .query_row(params![id, account, false], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .optional()?
    else {
        return Ok(false);
    };
    // D-098 acts on a private chat in a DM space (and on an internal space's member DM, whose
    // notification already follows each member's own notify pref, so the REST rule is scoped to
    // the spaces it was added for).
    if kind == "dm" {
        let p = Principal::owner(account);
        let mut view = crate::search_view::CurrentView::new(conn, &p)?;
        return view.kept_chat_visible(&channel);
    }
    Ok(true)
}

/// Row-level visibility inside a channel already verified by [`readable_channel_space`] (Hydrogen 6):
/// avoids re-walking thread ancestry CTEs for every scanned message row in `page()`. G0's row shape
/// applies before the author shortcut, exactly as in [`message_sql`] (1a review r4 high 6: a page
/// must not return a row the single-message endpoint hides).
pub(crate) fn message_in_verified_channel_sql() -> String {
    format!(
        "m.deleted_at IS NULL AND {shape}
         AND (m.account_id=?2 OR ({PUBLIC_MESSAGE_SQL} AND {} AND ?3 = 0))",
        history_sql("?2", "m"),
        shape = message_row_shape_sql("m"),
    )
}

/// A channel the caller may read: in one of its spaces, not deleted, and whose entire thread
/// ancestry is visible to the caller (`crate::access::read::visible_channel_expr_sql`). `None` = 404.
pub(crate) fn readable_channel_space(
    conn: &Connection,
    p: &Principal,
    channel: &str,
) -> Result<Option<String>, DataError> {
    let sql = format!(
        "SELECT c.space_id FROM channel c WHERE c.id=?1 AND c.deleted_at IS NULL
           AND EXISTS (SELECT 1 FROM scope_access sa WHERE sa.account_id=?2 AND sa.scope='space:'||c.space_id)
           AND {visible}",
        visible = visible_channel_expr_sql("?2", "c.id", Some("?3")),
    );
    Ok(conn.query_row(&sql, params![channel, p.account_id, !p.is_device()], |r| r.get(0)).optional()?)
}

/// A channel the account may take part in live right now (`live`, ACCESS.md §1.2: read receipts and
/// typing): [`channel_visible`] (live channel and space, `scope_access`, root `view`, the whole bounded
/// thread ancestry), then the channel's space and that space's kind (`None` for an internal space).
/// Hidden ancestors (private asides, pre-join history, broken or over-deep chains) never leak a
/// live frame. Formerly the checks of `receipts::eligible_space` and `app::typing::channel`.
pub fn live_channel(conn: &Connection, account: &str, channel: &str) -> Option<(String, Option<String>)> {
    if !channel_visible(conn, account, channel).unwrap_or(false) {
        return None;
    }
    conn.query_row(
        "SELECT s.id, s.kind FROM channel c JOIN space s ON s.id=c.space_id
         WHERE c.id=?1 AND c.deleted_at IS NULL AND s.deleted_at IS NULL",
        [channel],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .ok()?
}

/// The spaces an account (`?1`) may know exist (`exist(space)`, ACCESS.md §2.6): it holds the
/// space's scope, and owns it, is in it, or is a guest of one of its channels. Rows are
/// `(id, kind, name, owner_account_id)`. A guest learns the name only ([`space_members_visible`]).
pub const SPACE_SQL: &str = "SELECT s.id, s.kind, s.name, s.owner_account_id
         FROM space s JOIN scope_access sa ON sa.account_id = ?1 AND sa.scope = 'space:' || s.id
         WHERE s.deleted_at IS NULL AND (s.owner_account_id = ?1 OR EXISTS (
             SELECT 1 FROM space_member m WHERE m.space_id = s.id AND m.account_id = ?1)
           OR EXISTS (SELECT 1 FROM channel_permission cp JOIN channel c ON c.id = cp.channel_id
                      WHERE c.space_id = s.id AND cp.target_type = 'account' AND cp.target_id = ?1))
         ORDER BY s.kind = 'internal' AND s.owner_account_id = ?1 DESC, s.kind, s.created_at";

/// May `account` see who is in `space` (its member list, author cards' accounts)? Its owner or a
/// present member; never a guest of one of its channels (ACCESS.md §4.2: the guest leak of D3's
/// `spaces::accounts_in`).
pub fn space_members_visible(conn: &Connection, account: &str, space: &str) -> rusqlite::Result<bool> {
    crate::access::rights::is_member(conn, account, space)
}
