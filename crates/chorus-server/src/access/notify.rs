//! `access::notify` (`docs/ACCESS.md` §1.2 `notify`, §4.1, D-449): may a notification about this
//! be queued, and later delivered, and what may it say. Asked twice: when `activity::on_op` queues
//! ([`recipients`]: exactly the accounts sync would send the op to; [`Policies`]: each one's chat
//! policy at the op's `now`) and inside the delivery transaction ([`may`], [`payload`]).
//! Formerly the access parts of `activity.rs` (`recipients`, `Policies`,
//! `source_accessible_for_delivery`, the policy recheck and payload fields of `process_due`).

use std::collections::BTreeMap;

use chorus_core::identity::access::{ChatPolicy, Kept};
use chorus_core::op::Op;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

/// The accounts other than its author that a message's fan-out may notify: exactly the accounts
/// sync would send the op to (D-147, D-443, NOTIFICATIONS §5). Each one's own settings and the
/// chat policy then narrow who is actually notified.
pub fn recipients(conn: &Connection, o: &Op) -> anyhow::Result<Vec<String>> {
    recipients_with(conn, o, &mut crate::access::read::Chains::default())
}

/// [`recipients`], walking each channel once into `chains` for the rest of the fan-out to reuse.
pub(crate) fn recipients_with(
    conn: &Connection,
    o: &Op,
    chains: &mut crate::access::read::Chains,
) -> anyhow::Result<Vec<String>> {
    let Some(author) = o.account_id.as_deref() else { return Ok(Vec::new()) };
    let mut st = conn.prepare_cached("SELECT account_id FROM scope_access WHERE scope = ?1 AND account_id <> ?2")?;
    let others: Vec<String> = st.query_map(params![o.scope, author], |r| r.get(0))?.collect::<Result<_, _>>()?;
    crate::access::read::op_recipients(conn, o, others, chains)
}

/// The chat policy of each account one fan-out judges at its `now`, worked out once
/// (`access::identity::policy_walked` over the op's one walk) and reused by `activity::queue` (D3 r10).
pub(crate) struct Policies {
    now: i64,
    of: BTreeMap<String, ChatPolicy>,
}

impl Policies {
    /// Every recipient of one fan-out is judged at the op's `now`.
    pub(crate) fn at(now: i64) -> Self {
        Policies { now, of: BTreeMap::new() }
    }

    pub(crate) fn of(
        &mut self,
        conn: &Connection,
        chains: &mut crate::access::read::Chains,
        account: &str,
        channel: &str,
    ) -> anyhow::Result<&ChatPolicy> {
        if !self.of.contains_key(account) {
            let walk = chains.walk(conn, channel)?;
            let policy = crate::access::identity::policy_walked(conn, account, channel, &walk, self.now)?;
            self.of.insert(account.to_string(), policy);
        }
        Ok(&self.of[account])
    }
}

/// Delivery-time access check for any notification whose payload names a source message, channel,
/// or post (D3 r7 Group D / Astra 2): verifies the source still exists undeleted in an undeleted
/// channel and space, the recipient still holds `scope_access`, and the full Group B recursive
/// ancestor walk (`view` on root + audience + join history at every ancestor) still admits it.
fn source_readable(conn: &Connection, recipient: &str, p: &Value) -> anyhow::Result<bool> {
    if let Some(message) = p.get("message_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        let sql = format!(
            "SELECT EXISTS (
                SELECT 1 FROM message m
                JOIN channel c ON c.id = m.channel_id
                JOIN space s ON s.id = c.space_id
                WHERE m.id = ?1
                  AND m.deleted_at IS NULL
                  AND c.deleted_at IS NULL
                  AND s.deleted_at IS NULL
                  AND EXISTS (SELECT 1 FROM scope_access sa WHERE sa.account_id = ?2 AND sa.scope = 'space:' || s.id)
                  AND ((m.account_id = ?2 AND {chan_vis}) OR {msg_vis})
             )",
            chan_vis = crate::access::read::visible_channel_expr_sql("?2", "m.channel_id", None),
            msg_vis = crate::access::read::shared_message_sql("?2"),
        );
        return Ok(conn.prepare_cached(&sql)?.query_row(params![message, recipient], |r| r.get::<_, bool>(0))?);
    }
    if let Some(channel) = p.get("channel_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        let sql = format!(
            "SELECT EXISTS (
                SELECT 1 FROM channel c
                JOIN space s ON s.id = c.space_id
                WHERE c.id = ?1
                  AND c.deleted_at IS NULL
                  AND s.deleted_at IS NULL
                  AND EXISTS (SELECT 1 FROM scope_access sa WHERE sa.account_id = ?2 AND sa.scope = 'space:' || s.id)
                  AND {chan_vis}
             )",
            chan_vis = crate::access::read::visible_channel_sql("?2"),
        );
        return Ok(conn.prepare_cached(&sql)?.query_row(params![channel, recipient], |r| r.get::<_, bool>(0))?);
    }
    if let Some(post) = p.get("post_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        return crate::post_alerts::post_readable(conn, recipient, post);
    }
    Ok(true)
}

/// The delivery-time answer for one due notification.
pub enum Delivery {
    /// The recipient may no longer hear about it: cancel.
    Cancel,
    /// Deliver; no chat names it.
    Deliver,
    /// Deliver under the chat's current policy (never `Kept::Closed`), with the chat's id.
    InChat(String, ChatPolicy),
}

/// May the due notification `p` of `kind` still reach `recipient` at `now` (D-449: judged again in
/// the delivery transaction)? A post alert or reply ping only while the post can be read (D-106,
/// D-127, D-147); a chat notification only while its source message or channel can be read (the
/// full chain: root `view`, asides and the history window at every ancestor, live rows, the scope
/// held; D3 r7 Group D / Astra 2), and only while its chat's policy is not closed (an exclusion
/// hiding it, a kept chat no longer readable; D3 r5 Astra 5).
pub fn may(conn: &Connection, recipient: &str, kind: &str, p: &Value, now: i64) -> anyhow::Result<Delivery> {
    if matches!(kind, "post" | "post_reply") && !crate::post_alerts::still_deliverable(conn, recipient, kind, p)? {
        return Ok(Delivery::Cancel);
    }
    if matches!(kind, "mention" | "dm" | "reply" | "message" | "member_dm" | "poll_nudge" | "handover")
        && !source_readable(conn, recipient, p)?
    {
        return Ok(Delivery::Cancel);
    }
    if let Some(channel) = p.get("channel_id").and_then(Value::as_str).filter(|c| !c.is_empty()) {
        let policy = crate::access::identity::policy(conn, recipient, channel, now)?;
        if matches!(policy.kept, Kept::Closed) {
            return Ok(Delivery::Cancel);
        }
        return Ok(Delivery::InChat(channel.to_string(), policy));
    }
    Ok(Delivery::Deliver)
}

/// What a delivered chat notification may say under the chat's current `policy` (D-098,
/// NOTIFICATIONS §5): in a chat kept to some of the recipient's members the title names the first
/// of them and `reply_as` is one the chat's speakers allow (or none); in an open chat the title is
/// the plain one and a `reply_as` the speakers no longer allow is dropped. Whether `p` changed.
pub(crate) fn payload(conn: &Connection, p: &mut Value, policy: &ChatPolicy) -> anyhow::Result<bool> {
    let mut changed = false;
    match &policy.kept {
        Kept::Members(kept) => {
            let base_title = p.get("_base_title").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| {
                let cur = p.get("title").and_then(Value::as_str).unwrap_or("");
                cur.rsplit_once(" · for ").map_or(cur, |(base, _)| base).to_string()
            });
            let name = crate::activity::name_of(conn, kept.first())?.unwrap_or_else(|| "Someone".into());
            p["title"] = json!(format!("{base_title} · for {name}"));
            if let Some(member) = kept.as_slice().iter().find(|m| policy.speakers.allows(Some(m))) {
                p["reply_as"] = json!(member);
            } else if let Some(obj) = p.as_object_mut() {
                obj.remove("reply_as");
            }
            changed = true;
        }
        Kept::Open => {
            if let Some(base) = p.get("_base_title").and_then(Value::as_str).map(str::to_string) {
                p["title"] = json!(base);
                changed = true;
            }
            if let Some(reply_as) = p.get("reply_as").and_then(Value::as_str)
                && !policy.speakers.allows(Some(reply_as))
            {
                if let Some(obj) = p.as_object_mut() {
                    obj.remove("reply_as");
                }
                changed = true;
            }
        }
        Kept::Closed => {}
    }
    Ok(changed)
}
