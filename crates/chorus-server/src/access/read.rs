//! `access::read` (`docs/ACCESS.md` §4.1, §4.2): reading a message or a channel, and whether an op
//! reaches a reader. Formerly the read half of `visibility.rs` (with `messages::readable`, and the
//! channel checks of `receipts::eligible_space` and `app::typing::channel`), and `find`'s
//! [`CurrentView`] (formerly `search_view.rs`).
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
use serde_json::{Value, json};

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
        &history_cutoff_sql(account, "vis_k.space_id", "vis_k.root_channel_id"),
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
        &history_cutoff_sql(account, "vis_k.space_id", "vis_k.root_channel_id"),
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
/// permission (`access::rights`) and, for messages, public visibility; attachment metadata waits for a visible message link. A guest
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
/// device lacks a seal capability that account needs (`accounts::Gate::Seal`; a missing identity
/// level withholds nothing, IDENTITY §11.2). A gated reader receives no op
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
        let mut view = crate::access::read::CurrentView::new(conn, &p)?;
        return view.kept_chat_visible(&channel);
    }
    Ok(true)
}

/// Row-level visibility inside a channel already verified by [`readable_channel_space`] (Hydrogen 6):
/// avoids re-walking thread ancestry CTEs for every scanned message row in `page()`. G0's row shape
/// applies before the author shortcut, exactly as in [`message_sql`] (1a review r4 high 6: a page
/// must not return a row the single-message endpoint hides). `cutoff` (SQL) is the channel's
/// `access::item::channel_history_cutoff`, asked once for the page.
pub(crate) fn message_in_verified_channel_sql(cutoff: &str) -> String {
    format!(
        "m.deleted_at IS NULL AND {shape}
         AND (m.account_id=?2 OR ({PUBLIC_MESSAGE_SQL} AND {} AND ?3 = 0))",
        crate::access::item::history_from_sql("?2", "m", cutoff),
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

// ─── `find`: the reader's current-front view (formerly `search_view.rs`) ───────────────────────────

/// `find` (`docs/ACCESS.md` §1.2, D-114): the reader's view under its current front, for search,
/// message cards, blob reads and the D-098 kept-chat check of REST reads. Ephemeral and asked once
/// per request (the front cannot change inside one), never a sync grant. Formerly
/// `search_view::CurrentView`; its item parts (`cutoff`, `audience`) live in `access::item`, its
/// cards in `access::redact`, and the kept-chat predicate in `access::identity`.
pub struct CurrentView<'a> {
    pub(in crate::access) conn: &'a Connection,
    pub(in crate::access) p: &'a Principal,
    pub(in crate::access) chat_reader: crate::access::identity::ChatReader,
    pub(in crate::access) front: HashSet<String>,
    /// Stored own member ids whose `access::audience` reaches the current front, from the warm
    /// resolution (read through lineage, so Rust, SQL and the reference agree).
    pub(in crate::access) audience_front: HashSet<String>,
    pub(in crate::access) channels: HashMap<String, bool>,
    /// The D-098 verdict per channel, cached for this request (the front cannot change inside one).
    pub(in crate::access) kept: HashMap<String, bool>,
    pub(in crate::access) selection: Option<(String, String, String)>,
    pub(in crate::access) neighbors: HashMap<(String, bool), Option<String>>,
    pub(in crate::access) audiences: HashMap<String, (bool, bool)>,
    pub(in crate::access) cutoffs: HashMap<String, Option<i64>>,
    /// Where this reader's history starts in a channel (`access::item::channel_history_cutoff`).
    pub(in crate::access) histories: HashMap<String, Option<i64>>,
    pub(in crate::access) shared_names: super::redact::CardNames,
    pub(in crate::access) cards: HashMap<String, Value>,
}

impl<'a> CurrentView<'a> {
    pub fn new(conn: &'a Connection, p: &'a Principal) -> Result<Self, DataError> {
        Self::new_at(conn, p, crate::now_ms())
    }
    pub fn new_at(conn: &'a Connection, p: &'a Principal, at: i64) -> Result<Self, DataError> {
        let mut chat_reader = crate::access::identity::ChatReader::new(&p.account_id, at);
        let (front, audience_front) = chat_reader.front_and_audience_front(conn)?;
        Ok(Self {
            conn,
            p,
            chat_reader,
            front,
            audience_front,
            channels: HashMap::new(),
            kept: HashMap::new(),
            selection: None,
            neighbors: HashMap::new(),
            audiences: HashMap::new(),
            cutoffs: HashMap::new(),
            histories: HashMap::new(),
            shared_names: Default::default(),
            cards: HashMap::new(),
        })
    }
    pub fn channel_visible(&mut self, id: &str) -> Result<bool, DataError> {
        if let Some(&ok) = self.channels.get(id) {
            return Ok(ok);
        }
        let crate::access::chain::WalkOutcome::Root { space_id, hops } = crate::access::chain::walk(self.conn, id)?
        else {
            self.channels.insert(id.to_string(), false);
            return Ok(false);
        };
        // as `chain_admits`: a chat with no recorded root shows nobody anything
        let Some(recorded) = hops.first().and_then(|h| h.channel.recorded_root.as_deref()) else {
            self.channels.insert(id.to_string(), false);
            return Ok(false);
        };
        let Some(space_kind): Option<String> = self
            .conn
            .prepare_cached(
                // a NULL kind is an internal space, as core and `identity_load` read it (D-097)
                "SELECT coalesce(s.kind, 'internal') FROM space s
                 WHERE s.id = ?1 AND s.deleted_at IS NULL
                   AND EXISTS(SELECT 1 FROM scope_access sa WHERE sa.account_id = ?2 AND sa.scope = 'space:' || s.id)",
            )?
            .query_row(params![&space_id, self.p.account_id], |r| r.get(0))
            .optional()?
        else {
            self.channels.insert(id.to_string(), false);
            return Ok(false);
        };
        let root_id = &hops.last().expect("Root has at least one hop").channel.id;
        if !crate::access::rights::can(self.conn, &self.p.account_id, root_id, "view")? {
            self.channels.insert(id.to_string(), false);
            return Ok(false);
        }
        // stage 4 (`identity::access::chat`) judges every chat a shortcut cannot answer, as the
        // reference's G7 does for `find` (D-188, D-264; 1a review r3); it only ever narrows what
        // the rules below allow
        if self.chat_reader.visible(self.conn, id, &space_id, &hops)? == Some(false) {
            self.channels.insert(id.to_string(), false);
            return Ok(false);
        }
        // Every hop is in the one chat, so the history rule has one cutoff for them all, asked when it is first needed.
        let mut history: Option<Option<i64>> = None;
        // Evaluate top-down (root -> leaf) iteratively so every hop memoizes into `self.channels`
        // with zero call-stack recursion.
        let mut ok = true;
        for idx in (0..hops.len()).rev() {
            let step = &hops[idx];
            let ch_id = &step.channel.id;
            // a hop with no recorded root answers no when it is asked itself, and only then
            let rooted = step.channel.recorded_root.is_some();
            if rooted && let Some(&cached) = self.channels.get(ch_id) {
                if !cached {
                    ok = false;
                    break;
                }
                continue;
            }
            if step.channel.deleted || step.channel.archived {
                self.channels.insert(ch_id.clone(), false);
                ok = false;
                break;
            }
            // Missing membership is compatible with ordinary channels; malformed stored membership
            // is never an empty/unrestricted list, including on a thread and its ancestors.
            let listed: Vec<String> = match step.channel.member_ids.as_deref() {
                None => Vec::new(),
                Some(raw) => match serde_json::from_str(raw) {
                    Ok(ids) => ids,
                    Err(_) => {
                        self.channels.insert(ch_id.clone(), false);
                        ok = false;
                        break;
                    }
                },
            };
            let mut hop_ok = true;
            if step.channel.kind == "thread" {
                let Some(parent) = step.via_parent.as_ref() else {
                    hop_ok = false;
                    self.channels.insert(ch_id.clone(), hop_ok);
                    ok = false;
                    break;
                };
                // Per D-273, a soft-deleted parent message leaves its thread open in search;
                // still enforce token ownership, parent channel cutoff, audience, and join history.
                let parent_owner = parent.account_id.as_deref().unwrap_or_default();
                let parent_ch = parent.channel_id.as_deref().unwrap_or_default();
                let purged_bare = parent.purged && parent.visibility.is_none();
                if (!self.p.is_device() && parent_owner != self.p.account_id)
                    || purged_bare
                    || self.cutoff(parent_ch)?.is_some_and(|t| parent.occurred_at <= t)
                    || !self.audience(parent_owner, parent.visibility.as_deref())
                {
                    hop_ok = false;
                } else if parent_owner != self.p.account_id {
                    let floor = match history {
                        Some(floor) => floor,
                        None => *history.insert(crate::access::item::history_cutoff(
                            self.conn,
                            &self.p.account_id,
                            &space_id,
                            recorded,
                        )?),
                    };
                    hop_ok = floor.is_some_and(|from| parent.received_at.unwrap_or(0) >= from);
                }
            } else {
                // Search always uses the recorded current front, regardless of the chat-list toggle
                // (the one kept-chat predicate, shared with `kept_chat_visible`).
                hop_ok = self.chat_reader.kept_chat_rule(
                    self.conn,
                    ch_id,
                    &step.channel.kind,
                    &space_kind,
                    &listed,
                    &self.front,
                )?;
            }
            if rooted {
                self.channels.insert(ch_id.clone(), hop_ok);
            }
            if !hop_ok {
                ok = false;
                break;
            }
        }
        if !ok {
            self.channels.insert(id.to_string(), false);
        }
        Ok(ok)
    }
    pub fn message(&mut self, id: &str) -> Result<bool, DataError> {
        let Some((Some(channel), Some(owner), visibility, at, received)) = self
            .conn
            .prepare_cached(
                "SELECT channel_id, account_id, visibility, occurred_at, received_at FROM message WHERE id=?1 AND deleted_at IS NULL",
            )?
            .query_row([id], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                ))
            })
            .optional()?
        else {
            return Ok(false);
        };
        if !self.p.is_device() && owner != self.p.account_id {
            return Ok(false);
        }
        if !self.channel_visible(&channel)? {
            return Ok(false);
        }
        if self.cutoff(&channel)?.is_some_and(|t| at <= t) {
            return Ok(false);
        }
        if !self.audience(&owner, visibility.as_deref()) {
            return Ok(false);
        }
        // history from before the account joined (D-133)
        Ok(owner == self.p.account_id
            || self.history_cutoff(&channel)?.is_some_and(|from| received.unwrap_or(0) >= from))
    }
    /// The D-098 kept-chat rule alone, for a REST read that has already applied the channel's
    /// permissions: a chat kept to some members is visible only while one of them fronts. The same
    /// predicate [`CurrentView::channel_visible`] applies to the chain's root. A verdict is asked
    /// once per channel per request: a channel list or a page of thread replies would otherwise
    /// repeat the row and its parent's.
    pub fn kept_chat_visible(&mut self, channel: &str) -> Result<bool, DataError> {
        if let Some(ok) = self.kept.get(channel) {
            return Ok(*ok);
        }
        let ok = self.kept_chat_uncached(channel)?;
        self.kept.insert(channel.to_string(), ok);
        Ok(ok)
    }
    /// One ancestry walk (D-442, D-443; never a loop of its own): only a chain that reaches its
    /// root counts, and the kept-chat rule reads the root's `member_ids` alone, as core's `chat_at`
    /// does; a thread's own list counts only for being malformed. Whether a hop is archived (or a
    /// parent message soft-deleted, D-273) is the caller's own check, and the REST callers have
    /// already made it (`channel_space`, `readable()`, the channel list's SQL). Every hop's verdict
    /// is memoized, so a page of replies in sibling threads walks the shared part once.
    fn kept_chat_uncached(&mut self, channel: &str) -> Result<bool, DataError> {
        let crate::access::chain::WalkOutcome::Root { space_id, hops } =
            crate::access::chain::walk(self.conn, channel)?
        else {
            return Ok(false);
        };
        let Some(space_kind): Option<String> = self
            .conn
            .prepare_cached(
                // a NULL kind is an internal space: `''` fell through `kept_chat_rule`'s internal
                // and DM branches and read as open (D-097, D3 merge review 4)
                "SELECT coalesce(kind, 'internal') FROM space WHERE id=?1 AND deleted_at IS NULL",
            )?
            .query_row([&space_id], |r| r.get(0))
            .optional()?
        else {
            return Ok(false);
        };
        // root (last hop) down to the starting channel
        let mut ok = true;
        for (idx, step) in hops.iter().enumerate().rev() {
            if let Some(&cached) = self.kept.get(&step.channel.id) {
                ok = cached;
                continue;
            }
            if ok {
                // malformed stored membership is never unrestricted, on any hop
                let listed: Option<Vec<String>> = match step.channel.member_ids.as_deref() {
                    None => Some(Vec::new()),
                    Some(raw) => serde_json::from_str(raw).ok(),
                };
                ok = match listed {
                    None => false,
                    Some(_) if step.channel.deleted => false,
                    Some(listed) if idx + 1 == hops.len() => self.chat_reader.kept_chat_rule(
                        self.conn,
                        &step.channel.id,
                        &step.channel.kind,
                        &space_kind,
                        &listed,
                        &self.front,
                    )?,
                    Some(_) => true,
                };
            }
            self.kept.insert(step.channel.id.clone(), ok);
        }
        Ok(ok)
    }

    /// Validate channel/ancestor permissions once; SQLite filters message audiences before LIMIT.
    pub fn selection(&mut self) -> Result<(String, String, String), DataError> {
        if let Some(s) = &self.selection {
            return Ok(s.clone());
        }
        let mut st=self.conn.prepare_cached("SELECT c.id FROM channel c JOIN space s ON s.id=c.space_id WHERE c.deleted_at IS NULL AND c.archived_at IS NULL AND s.deleted_at IS NULL AND EXISTS(SELECT 1 FROM scope_access WHERE account_id=?1 AND scope='space:'||s.id)")?;
        let ids = st.query_map([&self.p.account_id], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
        let mut allowed = Vec::new();
        for id in ids {
            if self.channel_visible(&id)? {
                allowed.push(id);
            }
        }
        let cutoffs = self.every_cutoff()?;
        let s = (json!(allowed).to_string(), json!(self.audience_front).to_string(), json!(cutoffs).to_string());
        self.selection = Some(s.clone());
        Ok(s)
    }
    pub fn neighbor(&mut self, m: &Value, after: bool) -> Result<Option<Value>, DataError> {
        let anchor = m["id"].as_str().unwrap_or_default();
        let key = (anchor.to_string(), after);
        if let Some(id) = self.neighbors.get(&key).cloned() {
            return id.map(|id| self.card(&id)).transpose().map(Option::flatten);
        }
        let channel = m["channel_id"].as_str().unwrap_or_default();
        if !self.message(anchor)? {
            return Ok(None);
        }
        let cutoff = self.cutoff(channel)?;
        let history = self.history_cutoff(channel)?;
        // Seek on message_channel_time rather than reading the entire channel for dense hits.
        // There is no candidate LIMIT: skip arbitrarily many hidden rows before taking one
        // visible neighbor. Channel/ancestor checks above and row guards match message_inner.
        let (op, direction) = if after { (">", "ASC") } else { ("<", "DESC") };
        let sql = format!(
            "SELECT m.id,m.account_id,m.visibility FROM message m
             WHERE m.channel_id=?1 AND (m.occurred_at,m.id){op}(?2,?3) AND m.deleted_at IS NULL
               AND (?4=0 OR m.account_id=?5) AND (?6 IS NULL OR m.occurred_at>?6) AND {history}
             ORDER BY m.occurred_at {direction},m.id {direction}",
            history = crate::access::item::history_from_sql("?5", "m", "?7"),
        );
        let mut st = self.conn.prepare_cached(&sql)?;
        let mut rows = st.query(params![
            channel,
            m["occurred_at"].as_i64().unwrap_or_default(),
            anchor,
            !self.p.is_device(),
            self.p.account_id,
            cutoff,
            history,
        ])?;
        let mut id = None;
        while let Some(row) = rows.next()? {
            let owner = row.get_ref(1)?.as_str().map_err(anyhow::Error::from)?;
            let visibility = row.get_ref(2)?.as_str_or_null().map_err(anyhow::Error::from)?;
            if self.audience(owner, visibility) {
                id = Some(row.get::<_, String>(0)?);
                break;
            }
        }
        // No visible row lies between these two anchors, so the reverse edge is also known.
        // This avoids scanning the same sparse interval twice for adjacent search hits.
        if let Some(id) = &id {
            self.neighbors.insert((id.clone(), !after), Some(anchor.to_string()));
        }
        self.neighbors.insert(key, id.clone());
        id.map(|id| self.card(&id)).transpose().map(Option::flatten)
    }
}

/// Check the audience before opening the per-row cutoff and history subqueries. Sparse
/// searches may discard thousands of private messages for each visible result. An empty
/// cutoff map from selection has no rows to test.
/// Search's message filter, equivalent to [`CurrentView::message`] after its channel and ancestor
/// checks ([`CurrentView::selection`] supplies the channels). Whether a row is well formed (an
/// author, a known mode) is asked of `access::item::message_row_shape_sql`, as every reader does
/// (D-443; 1a review r4 high 2); the `CASE` below only answers who may see each known mode, keeping
/// malformed JSON fail-closed without evaluating `json_extract` on it, so a damaged row is never
/// found here while the rest of the server treats it as damaged. Context seeks use
/// [`CurrentView::neighbor`]; tests compare both paths, malformed stored audiences included.
pub fn find_message_sql(account: &str, channels: &str, front: &str, cutoffs: &str, token: &str) -> String {
    format!(
        r#"m.deleted_at IS NULL AND {shape} AND m.channel_id IN (SELECT value FROM json_each({channels}))
      AND ({token}=0 OR m.account_id={account})
      AND CASE WHEN m.visibility IS NULL THEN 1 ELSE
        CASE json_extract(m.visibility,'$.mode') WHEN 'all' THEN 1
          WHEN 'system_only' THEN m.account_id={account}
          WHEN 'members' THEN CASE WHEN json_array_length({front})=0 THEN 0 ELSE
            m.account_id={account} AND json_type(m.visibility,'$.member_ids')='array'
            AND EXISTS(SELECT 1 FROM json_each(m.visibility,'$.member_ids') a WHERE a.type='text' AND a.value IN (SELECT value FROM json_each({front}))) END
          ELSE 0 END END
      AND ({cutoffs}='{{}}' OR NOT EXISTS(SELECT 1 FROM json_each({cutoffs}) h WHERE h.key=m.channel_id AND m.occurred_at<=h.value))
      AND {history}"#,
        shape = crate::access::item::message_row_shape_sql("m"),
        history = crate::access::item::history_sql(account, "m"),
    )
}
