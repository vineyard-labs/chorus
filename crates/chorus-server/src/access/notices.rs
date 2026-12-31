//! D-453. Compare actual Receive answers on the two sides of projection, in the
//! writer transaction. Never infer access from notices. Only a loss starts a log.
use super::read::sync_visible_channel_sql;
use chorus_core::{
    op::Op,
    sync::{AccessNotice, AccessNotices, CAP_ACCESS1, Frame},
};
use rusqlite::{Connection, OptionalExtension, params};
#[cfg(test)]
use std::cell::Cell;
use std::cell::RefCell;
use std::collections::BTreeSet;

type Chat = (String, String, String, String); // account, channel, space, root_channel_id

#[cfg(test)]
thread_local! {
    static LIVE_QUERIES: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn live_query_count() -> usize {
    LIVE_QUERIES.with(Cell::get)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Filter {
    space: Option<String>,
    root: Option<String>,
    account: Option<String>,
}

impl Filter {
    fn covers(&self, other: &Self) -> bool {
        (self.space.is_none() || self.space == other.space)
            && (self.root.is_none() || self.root == other.root)
            && (self.account.is_none() || self.account == other.account)
    }

    fn matches(&self, (account, _channel, space, root): &Chat) -> bool {
        self.space.as_deref().is_none_or(|s| s == space)
            && self.root.as_deref().is_none_or(|r| r == root)
            && self.account.as_deref().is_none_or(|a| a == account)
    }

    fn receive(&self, conn: &Connection) -> rusqlite::Result<BTreeSet<Chat>> {
        let mut sql = String::from(
            "SELECT notice_scope.account_id,c.id,c.space_id,coalesce(c.root_channel_id,'') FROM channel c
            JOIN scope_access notice_scope ON notice_scope.scope='space:' || c.space_id
            JOIN account a ON a.id=notice_scope.account_id WHERE ",
        );
        let mut args: Vec<&str> = Vec::with_capacity(3);
        if let Some(space) = self.space.as_deref() {
            args.push(space);
            sql.push_str(&format!("c.space_id=?{} AND ", args.len()));
        }
        if let Some(root) = self.root.as_deref() {
            args.push(root);
            sql.push_str(&format!("c.root_channel_id=?{} AND ", args.len()));
        }
        if let Some(account) = self.account.as_deref() {
            args.push(account);
            sql.push_str(&format!("notice_scope.account_id=?{} AND ", args.len()));
        }
        sql.push_str(&sync_visible_channel_sql("notice_scope.account_id"));
        let mut stmt = conn.prepare_cached(&sql)?;
        stmt.query_map(rusqlite::params_from_iter(args), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect()
    }
}

#[derive(Default)]
struct TxState {
    covered: Vec<Filter>,
    before: BTreeSet<Chat>,
}

impl TxState {
    fn cover(&mut self, conn: &Connection, filter: Filter) -> rusqlite::Result<()> {
        if self.covered.iter().any(|f| f.covers(&filter)) {
            return Ok(());
        }
        for chat in filter.receive(conn)? {
            if !self.covered.iter().any(|f| f.matches(&chat)) {
                self.before.insert(chat);
            }
        }
        self.covered.retain(|f| !filter.covers(f));
        self.covered.push(filter);
        Ok(())
    }

    fn finish(self, conn: &Connection, seq: Option<i64>, at: i64) -> anyhow::Result<BatchOut> {
        if self.covered.is_empty() {
            return Ok(BatchOut::default());
        }
        let mut after = BTreeSet::new();
        for filter in &self.covered {
            after.extend(filter.receive(conn)?);
        }
        record_delta(conn, &self.before, &after, seq, at)
    }
}

#[derive(Default)]
pub(crate) struct BatchOut {
    pub(crate) persisted: Vec<(String, Frame)>,
    /// Newly visible `(account, channel, space, at)` transitions without a prior `'gone'` row in
    /// `access_notice`. Used only to send live `back` to connected sockets that received an
    /// ephemeral `gone` in `Welcome` (without ever writing to `access_notice`).
    pub(crate) gained: Vec<(String, String, String, i64)>,
}

thread_local! {
    static TX_BATCH: RefCell<Option<TxState>> = const { RefCell::new(None) };
}

/// Transaction-boundary notice tracker for multi-op pushes and imports.
/// Captures pre-transaction eligibility lazily on the first visibility-changing
/// op per affected filter and diffs once before commit, so temporary grants or
/// creates that are revoked within the same transaction never emit `gone`.
pub(crate) struct Batch {
    prev: Option<TxState>,
    active: bool,
}

impl Batch {
    pub(crate) fn start() -> Self {
        let prev = TX_BATCH.with(|b| b.borrow_mut().replace(TxState::default()));
        Self { prev, active: true }
    }

    pub(crate) fn finish(mut self, conn: &Connection, seq: Option<i64>, at: i64) -> anyhow::Result<BatchOut> {
        self.active = false;
        let state = TX_BATCH.with(|b| std::mem::replace(&mut *b.borrow_mut(), self.prev.take()));
        match state {
            Some(state) => state.finish(conn, seq, at),
            None => Ok(BatchOut::default()),
        }
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        if self.active {
            let prev = self.prev.take();
            let _ = TX_BATCH.try_with(|b| {
                *b.borrow_mut() = prev;
            });
        }
    }
}

/// Whether `op` is an account-targeted channel override for a non-member, which
/// triggers `access::scope::refresh` even when it does not name `view` (e.g.
/// removing a guest's space scope after another granted channel was soft-deleted).
pub(crate) fn can_change_guest_scope(conn: &Connection, op: &Op) -> rusqlite::Result<bool> {
    if op.kind != "channel.set_permission" || op.payload["target_type"] != "account" {
        return Ok(false);
    }
    let Some(space) = op.scope.strip_prefix("space:") else { return Ok(false) };
    let Some(target) = op.payload["target_id"].as_str() else { return Ok(false) };
    Ok(!super::rights::is_member(conn, target, space)?)
}

fn filter_for_op(conn: &Connection, op: &Op, existed: bool, in_batch: bool) -> anyhow::Result<Option<Filter>> {
    let Some(space) = op.scope.strip_prefix("space:") else { return Ok(None) };
    let mut filter = Filter { space: Some(space.to_string()), root: None, account: None };
    match op.kind.as_str() {
        "space.join" | "space.leave" | "space.set_role" => {
            filter.account = op.payload["account_id"].as_str().map(str::to_string);
        }
        "channel.set_permission" | "space.set_permission" => {
            let target_account =
                (op.payload["target_type"] == "account").then(|| op.payload["target_id"].as_str()).flatten();
            if let Some(account) = target_account {
                filter.account = Some(account.to_string());
            }
            if op.kind == "channel.set_permission" {
                let guest_scope = match target_account {
                    Some(account) => !super::rights::is_member(conn, account, space)?,
                    None => false,
                };
                if !guest_scope {
                    filter.root = op.entity().map(str::to_string);
                }
            }
        }
        "channel.create" if !existed => {
            // A new placement cannot remove an existing chain on its own. Inside a
            // multi-op batch it must still record pre-tx coverage so a later deny in
            // the same transaction does not treat the newly created channel as lost.
            if !in_batch
                && !conn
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
        "channel.create" | "message.send" | "message.forward" => filter.space = None,
        _ => {}
    }
    Ok(Some(filter))
}

fn record_delta(
    conn: &Connection,
    before: &BTreeSet<Chat>,
    after: &BTreeSet<Chat>,
    seq: Option<i64>,
    at: i64,
) -> anyhow::Result<BatchOut> {
    let before_keys: BTreeSet<(&str, &str, &str)> =
        before.iter().map(|(a, c, s, _)| (a.as_str(), c.as_str(), s.as_str())).collect();
    let after_keys: BTreeSet<(&str, &str, &str)> =
        after.iter().map(|(a, c, s, _)| (a.as_str(), c.as_str(), s.as_str())).collect();
    let mut out = BatchOut::default();
    let mut stmt = conn.prepare_cached(
        "INSERT INTO access_notice(account_id,channel_id,space_id,kind,at,seq)
        SELECT ?1,?2,?3,?4,max(1,?5,coalesce(prev.at,0)+1),?6
        FROM account a LEFT JOIN access_notice prev ON prev.rowid=(
          SELECT rowid FROM access_notice WHERE account_id=?1 AND channel_id=?2 ORDER BY at DESC LIMIT 1)
        WHERE a.id=?1 AND ((?4='gone' AND prev.kind IS NOT 'gone') OR (?4='back' AND prev.kind='gone'))
        RETURNING at",
    )?;
    for (kind, delta) in [("gone", before_keys.difference(&after_keys)), ("back", after_keys.difference(&before_keys))]
    {
        for &(account, channel, space) in delta {
            let inserted: Option<i64> =
                stmt.query_row(params![account, channel, space, kind, at, seq], |r| r.get(0)).optional()?;
            if let Some(since) = inserted {
                out.persisted.push((
                    account.to_string(),
                    frame(AccessNotice {
                        channel: channel.to_string(),
                        space: space.to_string(),
                        state: kind.to_string(),
                        since,
                    }),
                ));
            } else if kind == "back" {
                out.gained.push((account.to_string(), channel.to_string(), space.to_string(), at));
            }
        }
    }
    Ok(out)
}

#[derive(Default)]
pub(crate) struct Change {
    filter: Filter,
    before: BTreeSet<Chat>,
}

impl Change {
    /// Called only for a visibility witness or guest-scope change. An ordinary send takes
    /// no additional SQL path. When a [`Batch`] is active, coverage is merged into the
    /// transaction-boundary tracker and `Ok(None)` is returned.
    pub(crate) fn start(conn: &Connection, op: &Op, existed: bool) -> anyhow::Result<Option<Self>> {
        let in_batch = TX_BATCH.with(|b| b.borrow().is_some());
        let Some(filter) = filter_for_op(conn, op, existed, in_batch)? else {
            return Ok(None);
        };
        if in_batch {
            TX_BATCH.with(|b| {
                if let Some(state) = b.borrow_mut().as_mut() {
                    state.cover(conn, filter)?;
                }
                Ok::<_, rusqlite::Error>(())
            })?;
            return Ok(None);
        }
        Self { filter, before: BTreeSet::new() }.capture(conn).map(Some)
    }

    pub(crate) fn purge(conn: &Connection) -> anyhow::Result<Self> {
        // An account or arbitrary op purge can change membership and ancestry
        // in several spaces. Compare across the entire atomic rebuild.
        Self::default().capture(conn)
    }

    fn capture(mut self, conn: &Connection) -> anyhow::Result<Self> {
        self.before = self.filter.receive(conn)?;
        Ok(self)
    }

    pub(crate) fn finish(self, conn: &Connection, seq: Option<i64>, at: i64) -> anyhow::Result<()> {
        let after = self.filter.receive(conn)?;
        let _ = record_delta(conn, &self.before, &after, seq, at)?;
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

#[derive(Default)]
pub(crate) struct WelcomeNotices {
    pub(crate) notices: AccessNotices,
    pub(crate) cursor: Option<i64>,
    /// Ephemeral `gone` notices synthesized for `Hello.known_channels` (never written to
    /// `access_notice`), kept per-socket so a live re-grant on the same connection emits `back`.
    pub(crate) ephemeral_gone: std::collections::BTreeMap<String, i64>,
}

/// Build `welcome.access` for `account`. Read-only: never persists rows from untrusted
/// `known_channels` and never distinguishes nonexistent IDs from never-visible channels.
pub(crate) fn welcome(
    conn: &Connection,
    account: &str,
    caps: &[String],
    known_channels: &std::collections::BTreeMap<String, Vec<String>>,
    reconcile: bool,
    now: i64,
) -> rusqlite::Result<WelcomeNotices> {
    if !enabled(caps) {
        return Ok(WelcomeNotices::default());
    }
    let mut notices = since(conn, account, 0)?;
    let mut ephemeral_gone = std::collections::BTreeMap::new();
    if !known_channels.is_empty() {
        let mut latest: std::collections::HashMap<String, (String, i64)> =
            notices.iter().map(|n| (n.channel.clone(), (n.state.clone(), n.since))).collect();
        let vis_sql = format!(
            "SELECT EXISTS(
                SELECT 1 FROM channel c
                JOIN scope_access sa ON sa.account_id=?1 AND sa.scope='space:' || c.space_id
                WHERE c.id=?2 AND c.space_id=?3 AND {}
            )",
            sync_visible_channel_sql("?1"),
        );
        let mut vis_stmt = conn.prepare_cached(&vis_sql)?;
        let mut checked = BTreeSet::new();
        for (space, channels) in known_channels {
            if space.trim().is_empty() {
                continue;
            }
            let mut space_view: Option<bool> = None;
            for ch in channels {
                if ch.trim().is_empty() || !checked.insert((space.as_str(), ch.as_str())) {
                    continue;
                }
                if latest.get(ch).is_some_and(|(state, _)| state == "gone") {
                    continue;
                }
                let visible: bool = vis_stmt.query_row(params![account, ch, space], |r| r.get(0))?;
                if visible {
                    continue;
                }
                if reconcile {
                    let may_view = match space_view {
                        Some(v) => v,
                        None => {
                            let v = super::rights::can_space_view(conn, account, space)?;
                            space_view = Some(v);
                            v
                        }
                    };
                    if may_view {
                        continue;
                    }
                }
                let prev_at = latest.get(ch).map_or(0, |(_, at)| *at);
                let since_at = now.max(1).max(prev_at + 1);
                notices.retain(|n| n.channel != *ch);
                notices.push(AccessNotice {
                    channel: ch.clone(),
                    space: space.clone(),
                    state: "gone".into(),
                    since: since_at,
                });
                latest.insert(ch.clone(), ("gone".into(), since_at));
                ephemeral_gone.insert(ch.clone(), since_at);
            }
        }
    }
    // Only used during this connection's initial catch-up, never persisted.
    let cursor = conn.query_row("SELECT coalesce(max(rowid),0) FROM access_notice", [], |r| r.get(0))?;
    Ok(WelcomeNotices { notices: notices.into(), cursor: Some(cursor), ephemeral_gone })
}

pub(crate) fn frame(n: AccessNotice) -> Frame {
    Frame::Access { channel: n.channel, space: n.space, state: n.state, since: n.since }
}

pub(crate) fn back_frame(channel: &str, space: &str, since: i64) -> Frame {
    frame(AccessNotice { channel: channel.into(), space: space.into(), state: "back".into(), since })
}

pub(crate) fn channel_of(f: &Frame) -> Option<&str> {
    match f {
        Frame::Access { channel, .. } => Some(channel.as_str()),
        _ => None,
    }
}

pub(crate) fn live(conn: &Connection, fresh: &[Op]) -> rusqlite::Result<Vec<(String, Frame)>> {
    #[cfg(test)]
    LIVE_QUERIES.with(|c| c.set(c.get() + 1));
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
