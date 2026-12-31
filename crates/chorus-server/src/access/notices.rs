//! D-453. Compare actual Receive answers on the two sides of projection, in the
//! writer transaction. Never infer access from notices. Only a loss starts a log.
use super::read::sync_visible_channel_sql;
use chorus_core::{
    op::Op,
    sync::{AccessNotice, AccessNotices, CAP_ACCESS1, Frame},
};
use rusqlite::{Connection, params};
use std::collections::BTreeSet;

type Chat = (String, String, String); // account, channel, space

#[derive(Default)]
pub(crate) struct Change<'a> {
    space: Option<&'a str>,
    root: Option<&'a str>,
    account: Option<&'a str>,
    before: BTreeSet<Chat>,
}

impl<'a> Change<'a> {
    /// Called only for a visibility witness change. An ordinary send takes
    /// no additional SQL path. Channel permissions apply to a whole root.
    pub(crate) fn start(conn: &Connection, op: &'a Op, existed: bool) -> anyhow::Result<Option<Self>> {
        let Some(space) = op.scope.strip_prefix("space:") else { return Ok(None) };
        let mut change = Self { space: Some(space), ..Self::default() };
        match op.kind.as_str() {
            "space.join" | "space.leave" | "space.set_role" => {
                change.account = op.payload["account_id"].as_str();
            }
            "channel.set_permission" | "space.set_permission" => {
                if op.kind == "channel.set_permission" {
                    change.root = op.entity();
                }
                if op.payload["target_type"] == "account" {
                    change.account = op.payload["target_id"].as_str();
                }
            }
            "channel.create" if !existed => {
                // A new placement cannot remove an existing chain. It can
                // restore an earlier loss after purge or out-of-order replay.
                if !conn
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM access_notice WHERE space_id=?1 AND kind='gone')")?
                    .query_row([space], |r| r.get::<_, bool>(0))?
                {
                    return Ok(None);
                }
            }
            "message.send" | "message.forward" if !existed => {
                if !op.entity().map(|id| super::chain::has_waiting_thread(conn, id)).transpose()?.unwrap_or(false) {
                    return Ok(None);
                }
            }
            // A preserved create can move an existing structural link across spaces.
            "channel.create" | "message.send" | "message.forward" => change.space = None,
            _ => {}
        }
        change.capture(conn).map(Some)
    }

    pub(crate) fn purge(conn: &Connection) -> anyhow::Result<Self> {
        // An account or arbitrary op purge can change membership and ancestry
        // in several spaces. Compare across the entire atomic rebuild.
        Self::default().capture(conn)
    }

    fn capture(mut self, conn: &Connection) -> anyhow::Result<Self> {
        self.before = self.receive(conn)?;
        Ok(self)
    }

    fn receive(&self, conn: &Connection) -> rusqlite::Result<BTreeSet<Chat>> {
        let mut sql = String::from(
            "SELECT notice_scope.account_id,c.id,c.space_id FROM channel c
            JOIN scope_access notice_scope ON notice_scope.scope='space:' || c.space_id
            JOIN account a ON a.id=notice_scope.account_id WHERE ",
        );
        if self.space.is_some() {
            sql.push_str("c.space_id=?1 AND ");
        }
        if self.root.is_some() {
            sql.push_str("c.root_channel_id=?2 AND ");
        }
        if self.account.is_some() {
            sql.push_str("notice_scope.account_id=?3 AND ");
        }
        sql.push_str(&sync_visible_channel_sql("notice_scope.account_id"));
        let mut stmt = conn.prepare_cached(&sql)?;
        let args = [self.space, self.root, self.account];
        let n = stmt.parameter_count();
        stmt.query_map(rusqlite::params_from_iter(&args[..n]), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect()
    }

    pub(crate) fn finish(self, conn: &Connection, seq: Option<i64>, at: i64) -> anyhow::Result<()> {
        let after = self.receive(conn)?;
        for (kind, delta) in [("gone", self.before.difference(&after)), ("back", after.difference(&self.before))] {
            for (account, channel, space) in delta {
                conn.prepare_cached(
                    "INSERT INTO access_notice(account_id,channel_id,space_id,kind,at,seq)
                    SELECT ?1,?2,?3,?4,max(1,?5,coalesce(prev.at,0)+1),?6
                    FROM account a LEFT JOIN access_notice prev ON prev.rowid=(
                      SELECT rowid FROM access_notice WHERE account_id=?1 AND channel_id=?2 ORDER BY at DESC LIMIT 1)
                    WHERE a.id=?1 AND ((?4='gone' AND prev.kind IS NOT 'gone') OR (?4='back' AND prev.kind='gone'))",
                )?
                .execute(params![account, channel, space, kind, at, seq])?;
            }
        }
        Ok(())
    }
}

pub(crate) fn enabled(caps: &[String]) -> bool {
    caps.iter().any(|cap| cap == CAP_ACCESS1)
}

fn notice(r: &rusqlite::Row<'_>) -> rusqlite::Result<AccessNotice> {
    Ok(AccessNotice { channel: r.get(0)?, space: r.get(1)?, state: r.get(2)?, since: r.get(3)? })
}

/// The op cursor cannot acknowledge a purge, or a loss while a space
/// was absent. Repeat the latest state even on an ordinary reconnect.
pub(crate) fn since(conn: &Connection, account: &str, cursor: i64) -> rusqlite::Result<Vec<AccessNotice>> {
    conn.prepare_cached(
        "SELECT channel_id,space_id,kind,at FROM access_notice n
        WHERE account_id=?1 AND n.rowid>?2 AND NOT EXISTS (SELECT 1 FROM access_notice newer
        WHERE newer.account_id=n.account_id AND newer.channel_id=n.channel_id AND newer.at>n.at)
        ORDER BY rowid",
    )?
    .query_map(params![account, cursor], notice)?
    .collect()
}

pub(crate) fn welcome(
    conn: &Connection,
    account: &str,
    caps: &[String],
) -> rusqlite::Result<(AccessNotices, Option<i64>)> {
    if !enabled(caps) {
        return Ok((AccessNotices::default(), None));
    }
    // Only used during this connection's initial catch-up, never persisted.
    let cursor = conn.query_row("SELECT coalesce(max(rowid),0) FROM access_notice", [], |r| r.get(0))?;
    Ok((since(conn, account, 0)?.into(), Some(cursor)))
}

pub(crate) fn frame(n: AccessNotice) -> Frame {
    Frame::Access { channel: n.channel, space: n.space, state: n.state, since: n.since }
}

pub(crate) fn live(conn: &Connection, fresh: &[Op]) -> rusqlite::Result<Vec<(String, Frame)>> {
    let mut out = Vec::new();
    let mut stmt = conn.prepare_cached(
        "SELECT channel_id,space_id,kind,at,account_id FROM access_notice WHERE seq=?1 ORDER BY rowid",
    )?;
    let mut seqs: Vec<_> = fresh.iter().filter_map(|o| o.seq).collect();
    seqs.sort_unstable();
    for seq in seqs {
        for row in stmt.query_map([seq], |r| Ok((r.get(4)?, frame(notice(r)?))))? {
            out.push(row?);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
