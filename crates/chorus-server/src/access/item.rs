//! `access::item` (`docs/ACCESS.md` §2.7, §4.1): the item rule, shared by G3 (every ancestor
//! message) and G4 (the object): the aside rule (public or the account's own), the history window
//! (D-133, D-454: the join floor or a guest's let-in, or the `history` permission), read from a message's row or its D-463
//! tombstone. Formerly the item half of `visibility.rs` and `ancestry::stored_public`.
//!
//! The chain walk (`access::chain`) and the read compositions (`access::read`) ask these; nothing
//! else may compare a message's `visibility` or its `received_at` with a join.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::api_data::DataError;

use crate::access::chain::{message_account_sql, message_channel_sql, message_known_sql, message_meta_sql};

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
/// rule (D-133, D-454) - its own, one received after the account's current join or let-in, or the
/// `history` permission? The channel and the receive time come from the row or the tombstone, so a purged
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

/// SQL after `SELECT …`: the floors of the history rule (`hf.at`) that apply to `account` in the chat whose recorded
/// root is `root`, in `space` (SQL expressions). It may read a message received at or after any of them (D-133,
/// D-454, Q54), the earliest being its cutoff. A present member's is `space_member.joined_at`, or `i64::MIN` with
/// `history`; that of an account let in by its own override of the channel is `let_in_at`, or `i64::MIN` with
/// `history` there. No row (fail closed) for anybody in a chat with no space or no recorded root, nor for an account
/// that is neither. Both forms below read this one list; the cheap floors come first, where [`history_of_sql`] stops.
fn floors_sql(account: &str, space: &str, root: &str) -> String {
    format!(
        "FROM (SELECT hsm.joined_at AS at FROM space_member hsm
                WHERE hsm.space_id = {space} AND hsm.account_id = {account} AND hsm.is_present
               UNION ALL
               SELECT CASE WHEN {guest_history} THEN {any} ELSE hcp.let_in_at END {let_in}
               UNION ALL
               SELECT {any} WHERE {member_history}) hf
          WHERE {root} IS NOT NULL AND {space} IS NOT NULL",
        any = i64::MIN,
        member_history = crate::access::rights::can_space_sql(account, space, "history"),
        guest_history = crate::access::rights::grants_sql("hcp", chorus_core::perms::GUEST_HISTORY),
        let_in = crate::access::let_in::from_sql(account, root),
    )
}

/// SQL: the earliest `received_at` the history rule lets `account` read in the chat whose recorded root is `root`, in
/// `space` ([`floors_sql`]); `NULL` (fail closed) when no floor applies or is known.
pub(crate) fn history_cutoff_sql(account: &str, space: &str, root: &str) -> String {
    format!("(SELECT min(hf.at) {})", floors_sql(account, space, root))
}

/// The history rule (D-133, D-454): may `account` (SQL) read a message by it, given its channel, receive time and
/// account (SQL expressions)? Its own; or one at or after a floor of its chat ([`floors_sql`]), so never one with no
/// channel, or in a channel that is not here or has no recorded root.
fn history_of_sql(account: &str, channel: &str, received_at: &str, owner: &str) -> String {
    let floors = floors_sql(
        account,
        &crate::access::chain::channel_space_sql(channel),
        &crate::access::chain::recorded_root_sql(channel),
    );
    format!("coalesce(({owner} = {account} OR EXISTS (SELECT 1 {floors} AND coalesce({received_at}, 0) >= hf.at)), 0)")
}

/// History before joining (D-133): may `account` (SQL) read the message row `m` (an alias) by the
/// `history` rule?
pub fn history_sql(account: &str, m: &str) -> String {
    history_of_sql(account, &format!("{m}.channel_id"), &format!("{m}.received_at"), &format!("{m}.account_id"))
}

/// [`history_cutoff_sql`] for one account and chat: `i64::MIN` for no floor, `None` to fail closed.
pub(crate) fn history_cutoff(
    conn: &Connection,
    account: &str,
    space: &str,
    root: &str,
) -> rusqlite::Result<Option<i64>> {
    conn.prepare_cached(&format!("SELECT {}", history_cutoff_sql("?1", "?2", "?3")))?
        .query_row(params![account, space, root], |r| r.get(0))
}

/// [`history_cutoff`] of a channel or thread, by its own space and recorded root, as [`history_sql`] takes them for a
/// row there: a reader of many messages of one channel asks it once and gives it to [`history_from_sql`].
pub(crate) fn channel_history_cutoff(conn: &Connection, account: &str, channel: &str) -> rusqlite::Result<Option<i64>> {
    let (space, root) = (crate::access::chain::channel_space_sql("?2"), crate::access::chain::recorded_root_sql("?2"));
    conn.prepare_cached(&format!("SELECT {}", history_cutoff_sql("?1", &space, &root)))?
        .query_row(params![account, channel], |r| r.get(0))
}

/// [`history_sql`] for rows `m` of one channel whose [`channel_history_cutoff`] is `cutoff` (SQL; `NULL` fails closed).
pub(crate) fn history_from_sql(account: &str, m: &str, cutoff: &str) -> String {
    format!("coalesce(({m}.account_id = {account} OR coalesce({m}.received_at, 0) >= {cutoff}), 0)")
}

/// The ids among `ids` of messages `account` may not read by the history rule alone. Both known
/// kinds count: a projected row and a purged tombstone (which still knows its channel and receive
/// time, D-463); an unknown id is an early reference and passes.
pub(crate) fn history_hidden_sql() -> String {
    format!(
        "SELECT x.id FROM (SELECT value AS id FROM json_each(json_array({{ids}}))) x
          WHERE {} AND NOT {}",
        message_known_sql("x.id"),
        message_history_sql("?1", "x.id")
    )
}

/// A stored `message.visibility` that is public, read exactly as [`visible_channel_sql`] reads it:
/// SQL `NULL`, or JSON whose `mode` is `"all"`. A purged tombstone's `NULL` means the legacy bare
/// `{"purged":true}`, which says nothing about who saw the message, so it is not public.
pub(crate) fn stored_public(visibility: Option<&str>, purged: bool) -> bool {
    match visibility {
        None => !purged,
        Some(s) => serde_json::from_str::<serde_json::Value>(s)
            .is_ok_and(|v| v.get("mode").and_then(serde_json::Value::as_str) == Some("all")),
    }
}

// ─── `find`'s item parts (formerly `CurrentView::{cutoff, audience}` in `search_view.rs`) ───────

impl crate::access::read::CurrentView<'_> {
    /// The chat's `chat_hidden:` cutoff for this reader (clear chat): a message at or before it is
    /// not found.
    pub(in crate::access) fn cutoff(&mut self, channel: &str) -> Result<Option<i64>, DataError> {
        if let Some(cutoff) = self.cutoffs.get(channel) {
            return Ok(*cutoff);
        }
        let cutoff = self.conn.query_row(
            "SELECT CAST(value AS INTEGER) FROM pref WHERE account_id=?1 AND device_id='' AND key='chat_hidden:'||?2 AND json_type(value) IN ('integer','real')",
            params![self.p.account_id,channel], |r| r.get(0)).optional()?;
        self.cutoffs.insert(channel.to_string(), cutoff);
        Ok(cutoff)
    }
    /// [`channel_history_cutoff`] for this reader, asked once per channel: a page of hits seeks two neighbours each.
    pub(in crate::access) fn history_cutoff(&mut self, channel: &str) -> Result<Option<i64>, DataError> {
        if let Some(from) = self.histories.get(channel) {
            return Ok(*from);
        }
        let from = channel_history_cutoff(self.conn, &self.p.account_id, channel)?;
        self.histories.insert(channel.to_string(), from);
        Ok(from)
    }
    /// Every chat's `chat_hidden:` cutoff for this reader, by channel id: [`Self::cutoff`] for the
    /// SQL form (`CurrentView::selection`, then `find_message_sql`'s `cutoffs`).
    pub(in crate::access) fn every_cutoff(&self) -> Result<std::collections::HashMap<String, i64>, DataError> {
        let mut st = self.conn.prepare_cached(
            "SELECT substr(key,13),CAST(value AS INTEGER) FROM pref WHERE account_id=?1 AND device_id='' AND substr(key,1,12)='chat_hidden:' AND json_type(value) IN ('integer','real')",
        )?;
        Ok(st
            .query_map([&self.p.account_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<Result<_, _>>()?)
    }
    /// `find`'s aside rule on a message's stored audience (`members` against the current front,
    /// not expanded by subsystems). The view is immutable for one request: parse each distinct
    /// stored audience once, keeping public and own-account answers separate so identical JSON
    /// cannot grant foreign asides.
    pub(in crate::access) fn audience(&mut self, owner: &str, raw: Option<&str>) -> bool {
        let Some(raw) = raw else { return true };
        if let Some((public, own)) = self.audiences.get(raw) {
            return *public || (owner == self.p.account_id && *own);
        }
        let v = serde_json::from_str::<Value>(raw).ok();
        let public = v.as_ref().is_some_and(|v| v["mode"] == "all");
        let own = match v.as_ref().and_then(|v| v["mode"].as_str()) {
            Some("all" | "system_only") => true,
            Some("members") => v
                .as_ref()
                .and_then(|v| v["member_ids"].as_array())
                .is_some_and(|ids| ids.iter().filter_map(Value::as_str).any(|id| self.audience_front.contains(id))),
            _ => false,
        };
        self.audiences.insert(raw.to_string(), (public, own));
        public || (owner == self.p.account_id && own)
    }
}
