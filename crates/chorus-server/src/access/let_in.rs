//! `access::let_in` (`docs/ACCESS.md` §4.4, D-454): when a guest was let into a channel. That is the server time of
//! the earliest `view` grant after the latest removal, where grants and removals are the `channel.set_permission`
//! ops for that account, in server order, that won against the rule before them. It is kept on the override's row
//! (`channel_permission.let_in_at`); `access::item` alone compares a message with it.

use std::collections::HashMap;

use chorus_core::op::{self, Known, Op};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

/// The time under one rule, when that rule lets its account view; the time itself may be unknown.
type Since = Option<Option<i64>>;

/// Whether the rule in an op's payload lets its account `view` (deny beats allow, as `rights::grants_sql` reads the row).
fn lets_view(payload: &Value) -> bool {
    let names = |key: &str| {
        let list = payload.get(key).and_then(Value::as_array);
        list.is_some_and(|l| l.iter().any(|v| v.as_str() == Some("view")))
    };
    names("allow") && !names("deny")
}

/// One step: `before` is the time under the rule so far when that rule lets the account view.
fn next(before: Since, view: bool, received_at: Option<i64>) -> Option<i64> {
    if view { before.unwrap_or(received_at) } else { None }
}

/// The time to store with the rule `o` sets for its account target, read before the row it replaces is written.
pub fn after(conn: &Connection, o: &Op) -> rusqlite::Result<Option<i64>> {
    let text = |key: &str| o.payload.get(key).and_then(Value::as_str).unwrap_or_default();
    if text("target_type") != "account" {
        return Ok(None);
    }
    let sql = format!(
        "SELECT cp.let_in_at FROM channel_permission cp
          WHERE cp.channel_id = ?1 AND cp.target_type = 'account' AND cp.target_id = ?2 AND {}",
        crate::access::rights::grants_sql("cp", "view")
    );
    let before = conn
        .prepare_cached(&sql)?
        .query_row(params![o.entity().unwrap_or_default(), text("target_id")], |r| r.get(0))
        .optional()?;
    Ok(next(before, lets_view(&o.payload), o.received_at))
}

/// SQL after `SELECT …`: the override `hcp` that lets `account` into the channel `root` (SQL expressions) by itself,
/// as a guest is. No row for an account without one.
pub(crate) fn from_sql(account: &str, root: &str) -> String {
    format!(
        "FROM channel_permission hcp WHERE hcp.channel_id = {root} AND hcp.target_type = 'account'
            AND hcp.target_id = {account} AND {}",
        crate::access::rights::grants_sql("hcp", "view")
    )
}

/// Migration 0052: add the column (`sql`) unless a rewound snapshot has it, then [`fill`] it either way.
pub(crate) fn migrate(conn: &Connection, sql: &str) -> anyhow::Result<()> {
    let there: bool = conn.query_row(
        "SELECT count(*) > 0 FROM pragma_table_info('channel_permission') WHERE name = 'let_in_at'",
        [],
        |r| r.get(0),
    )?;
    if !there {
        conn.execute_batch(sql)?;
    }
    fill(conn)
}

/// Every guest's time from the log: what [`after`] gives op by op, for a database from before migration 0052.
/// A row that already has a time (a snapshot filled before) keeps none the log does not give.
fn fill(conn: &Connection) -> anyhow::Result<()> {
    conn.execute("UPDATE channel_permission SET let_in_at = NULL", [])?;
    let ids: Vec<String> = conn
        .prepare("SELECT id FROM op WHERE kind = 'channel.set_permission' AND status = 'applied' ORDER BY seq")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    // (channel, account) -> the clock of the rule in force, and its time when it lets the account view
    let mut rules: HashMap<(String, String), (String, Since)> = HashMap::new();
    for id in ids {
        let Some(o) = crate::oplog::by_id(conn, &id)? else { continue };
        if !matches!(op::validate(&o), Ok(Known::Yes(_)))
            || o.payload.get("target_type").and_then(Value::as_str) != Some("account")
        {
            continue;
        }
        let account = o.payload.get("target_id").and_then(Value::as_str).unwrap_or_default();
        let key = (o.entity().unwrap_or_default().to_string(), account.to_string());
        let hlc = o.hlc.to_string();
        let before = match rules.get(&key) {
            Some((stored, _)) if hlc <= *stored => continue,
            Some((_, before)) => *before,
            None => None,
        };
        let view = lets_view(&o.payload);
        rules.insert(key, (hlc, view.then(|| next(before, view, o.received_at))));
    }
    let mut st = conn.prepare(
        "UPDATE channel_permission SET let_in_at = ?3 WHERE channel_id = ?1 AND target_type = 'account' AND target_id = ?2",
    )?;
    for ((channel, account), (_, at)) in rules {
        st.execute(params![channel, account, at.flatten()])?;
    }
    Ok(())
}
