//! `access::chain` (`docs/ACCESS.md` §4.1, formerly `ancestry.rs`): the single choke point for thread
//! ancestry walks and bounded recursive CTEs (D-442, D-273, D-443), and for a message's structure
//! (its row or its D-463 tombstone: erased and never seen told apart).
//!
//! Every server consumer that walks from a thread channel up to its root channel — permissions
//! (`perms`), sync/digest/related-write visibility (`visibility`), REST reads (`messages`), scoped
//! search and blob authorization (`read::CurrentView`), read receipts (`receipts`), live typing
//! (`app::typing`), notification fan-out and delivery recheck (`activity`), identity loading
//! (`identity_load`), polls (`polls`), and author cards (`spaces`) — routes through this module.
//!
//! Rules enforced identically in both the iterative Rust walk ([`walk`]) and the bounded SQL CTE
//! generator (`bounded_cte`):
//! - **D-442 cap**: threads nest at most [`MAX_THREAD_DEPTH`] (32) levels under a root channel
//!   (root = 0, up to 32 thread hops). Creating a thread whose chain would exceed 32 levels is
//!   refused with [`TOO_DEEP_CODE`] / [`TOO_DEEP_MESSAGE`]. Any pre-existing chain longer than 32
//!   levels fails **closed** (treated as not visible / no root) and is logged, once per channel
//!   where the cap is hit and at most 32 lines a minute.
//! - **Same-space & non-null IDs**: every channel hop must have a non-null `space_id` equal to the
//!   starting channel's `space_id`, and every thread parent message must have a non-null `channel_id`.
//! - **Cycle safety**: repeated channel IDs fail closed (`WalkOutcome::Cycle` in Rust; bounded by
//!   `depth < MAX_THREAD_DEPTH` in SQL).
//! - **D-273 soft-deleted parents**: a soft-deleted (`deleted_at IS NOT NULL`) parent message stays
//!   traversable so its child threads stay open; only physical erasure (missing `message` row)
//!   breaks the chain (`WalkOutcome::MissingParentMessage`).

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use rusqlite::{Connection, OptionalExtension, params};

/// Maximum thread nesting levels below a root channel (D-442, Q46), defined once in
/// [`chorus_core::identity::access`] so the device resolver and this walk count the same levels.
/// Root channel = depth 0; threads at depths 1..=32 are valid; depth 33 is refused at creation
/// and fails closed if pre-existing.
pub use chorus_core::identity::access::MAX_THREAD_DEPTH;

/// Ack error code when `channel.create` would exceed [`MAX_THREAD_DEPTH`] (D-442).
pub const TOO_DEEP_CODE: &str = "thread_too_deep";

/// User-facing refusal text when `channel.create` would exceed [`MAX_THREAD_DEPTH`] (D-442).
pub const TOO_DEEP_MESSAGE: &str = "Threads can't nest deeper than 32 levels";

/// At most this many too-deep log lines a minute; the rest are counted and the count rides on the
/// next line (D-442, D3 r9).
const TOO_DEEP_LINES_PER_MINUTE: u32 = 32;
/// The capped chains remembered so each is named once; past this many the memory is dropped (a
/// chain may then be named again), so it stays bounded without ever going silent.
const TOO_DEEP_REMEMBERED: usize = 1024;

/// Which over-deep chains get a log line (D-442). Kept apart from the logging so it can be tested.
#[derive(Default)]
struct TooDeepLog {
    /// Channels at which a cap was hit and already named.
    seen: HashSet<String>,
    window_start: Option<u64>,
    in_window: u32,
    /// Lines left out by the rate limit since the last line written.
    suppressed: u64,
}

impl TooDeepLog {
    /// Whether to log the chain capped at `capped_at`, `now_ms` into the process. A chain is named
    /// once; a new one is named unless this minute's lines are used up, and then it is counted in
    /// [`TooDeepLog::take_suppressed`] and named once the limit allows.
    fn should_log(&mut self, capped_at: &str, now_ms: u64) -> bool {
        if self.window_start.is_none_or(|start| now_ms.saturating_sub(start) >= 60_000) {
            self.window_start = Some(now_ms);
            self.in_window = 0;
        }
        if self.seen.contains(capped_at) {
            return false;
        }
        if self.in_window >= TOO_DEEP_LINES_PER_MINUTE {
            self.suppressed += 1;
            return false;
        }
        if self.seen.len() >= TOO_DEEP_REMEMBERED {
            self.seen.clear();
        }
        self.seen.insert(capped_at.to_string());
        self.in_window += 1;
        true
    }

    fn take_suppressed(&mut self) -> u64 {
        std::mem::take(&mut self.suppressed)
    }
}

/// Log a pre-existing chain deeper than the D-442 cap, keyed by the channel where the cap is hit
/// (so one very deep chain is one line whichever thread under it is asked about), rate-limited.
fn log_too_deep(start: &str, capped_at: &str) {
    static LOG: OnceLock<Mutex<TooDeepLog>> = OnceLock::new();
    static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
    let now_ms = EPOCH.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64;
    let log = LOG.get_or_init(|| Mutex::new(TooDeepLog::default()));
    let Ok(mut guard) = log.lock() else { return };
    if guard.should_log(capped_at, now_ms) {
        let suppressed = guard.take_suppressed();
        tracing::warn!(
            channel_id = start,
            capped_at,
            max_depth = MAX_THREAD_DEPTH,
            suppressed,
            "thread ancestry exceeds D-442 nesting cap; failing closed"
        );
    }
}

#[cfg(test)]
mod too_deep_log_tests {
    use super::TooDeepLog;

    /// D3 r9 item 5 (r8 Opus 7): the too-deep log never goes silent for good. It names each capped
    /// chain once, writes at most 32 lines a minute, and still reports new chains after 1,024.
    #[test]
    fn the_too_deep_log_is_rate_limited_not_silenced() {
        let mut log = TooDeepLog::default();
        let mut lines: Vec<(usize, u64)> = Vec::new();
        for i in 0..2_000usize {
            let at = i as u64 * 1_000;
            if log.should_log(&format!("c{i}"), at) {
                lines.push((i, at));
            }
            // the same chain again a moment later is not a new line
            assert!(!log.should_log(&format!("c{i}"), at + 1), "c{i} logged twice");
        }
        assert!(lines.iter().any(|(i, _)| *i >= 1_100), "silent after 1,024 chains: {} lines", lines.len());
        for (_, start) in &lines {
            let in_minute = lines.iter().filter(|(_, at)| *at >= *start && *at < start + 60_000).count();
            assert!(in_minute <= 32, "{in_minute} lines in one minute");
        }
    }
}

/// One channel visited during [`walk`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelHop {
    pub id: String,
    pub space_id: Option<String>,
    /// Normalized channel kind (`coalesce(kind, 'text')`).
    pub kind: String,
    pub member_ids: Option<String>,
    pub parent_message_id: Option<String>,
    pub archived: bool,
    pub deleted: bool,
    /// Its recorded root (`channel.root_channel_id`), `None` when unplaced.
    pub recorded_root: Option<String>,
}

/// The parent message linking a thread hop to its parent channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParentHop {
    pub id: String,
    pub channel_id: Option<String>,
    pub account_id: Option<String>,
    pub visibility: Option<String>,
    pub occurred_at: i64,
    pub received_at: Option<i64>,
    pub deleted: bool,
    /// The parent message has no projected row; its structure comes from a purged
    /// `message.send`/`message.forward` tombstone (D-463). A purged parent never becomes public by
    /// omission: `visibility: None` fails closed.
    pub purged: bool,
}

/// One step in the chain returned by [`walk`], ordered from the starting channel (`hops[0]`) up
/// toward the root channel (`hops.last()`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainStep {
    pub channel: ChannelHop,
    /// Present for thread hops whose `parent_message_id` resolved to a row in `message`.
    pub via_parent: Option<ParentHop>,
}

/// Result of iteratively walking a channel's thread ancestry up to its root channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WalkOutcome {
    /// Reached a non-thread root channel in the same space within [`MAX_THREAD_DEPTH`] hops.
    /// `hops[0]` is the starting channel; `hops.last()` is the root channel.
    /// Thread nesting depth is `hops.len() - 1` (`0..=MAX_THREAD_DEPTH`).
    Root { space_id: String, hops: Vec<ChainStep> },
    /// Starting `channel_id` has no row in `channel`.
    MissingChannel,
    /// A channel in the chain has NULL/empty `space_id`, or a parent message has NULL/empty `channel_id`.
    NullId { hops: Vec<ChainStep> },
    /// A thread channel has NULL/empty `parent_message_id`.
    MissingParentId { hops: Vec<ChainStep> },
    /// A thread's `parent_message_id` has no row in `message` (physically erased/purged or not yet arrived).
    MissingParentMessage { hops: Vec<ChainStep>, parent_message_id: String },
    /// A parent message's `channel_id` has no row in `channel`.
    MissingAncestorChannel { hops: Vec<ChainStep> },
    /// An ancestor channel belongs to a different `space_id`.
    CrossSpace { hops: Vec<ChainStep> },
    /// A cycle was detected among thread channels.
    Cycle { hops: Vec<ChainStep> },
    /// Thread nesting exceeded [`MAX_THREAD_DEPTH`] (32) levels; fails closed and is logged (once
    /// per capped channel, rate-limited).
    TooDeep { hops: Vec<ChainStep> },
}

impl WalkOutcome {
    /// Every step visited before the walk finished or stopped.
    pub fn hops(&self) -> &[ChainStep] {
        match self {
            WalkOutcome::MissingChannel => &[],
            WalkOutcome::Root { hops, .. }
            | WalkOutcome::NullId { hops }
            | WalkOutcome::MissingParentId { hops }
            | WalkOutcome::MissingParentMessage { hops, .. }
            | WalkOutcome::MissingAncestorChannel { hops }
            | WalkOutcome::CrossSpace { hops }
            | WalkOutcome::Cycle { hops }
            | WalkOutcome::TooDeep { hops } => hops,
        }
    }

    /// Root channel ID when the walk succeeded (`WalkOutcome::Root`).
    pub fn root_channel_id(&self) -> Option<&str> {
        match self {
            WalkOutcome::Root { hops, .. } => hops.last().map(|s| s.channel.id.as_str()),
            _ => None,
        }
    }

    /// Thread nesting depth when the walk succeeded (`0` for a non-thread channel, `1..=32` for threads).
    pub fn depth(&self) -> Option<usize> {
        match self {
            WalkOutcome::Root { hops, .. } => hops.len().checked_sub(1),
            _ => None,
        }
    }

    /// Whether the walk reached a root and the channel has it recorded: anything else is a chat that is damaged or not
    /// all here, which nobody reads (§2.4).
    pub fn is_placed(&self) -> bool {
        matches!(self, WalkOutcome::Root { hops, .. } if hops.first().is_some_and(|h| h.channel.recorded_root.is_some()))
    }

    /// Whether a hop in this chain resolved through a purged message tombstone: the chat is read-only (D-271), for whom
    /// it is there at all. Reads and sync still follow the structure a D-463 tombstone kept; one from before it kept
    /// none, so its chain ends there and the chat is a damaged one ([`WalkOutcome::is_placed`], §2.8).
    pub fn has_purged_parent(&self) -> bool {
        self.hops().iter().any(|h| h.via_parent.as_ref().is_some_and(|p| p.purged))
    }
}

/// THE iterative Rust ancestry walk (D-442, D-273, D-443).
///
/// Uses an explicit loop (never call-stack recursion) with at most `MAX_THREAD_DEPTH` (32) thread
/// hops, checking same-space, non-null IDs, cycles, and depth cap on every step. Soft-deleted
/// parent messages remain traversable (D-273); physically missing parents stop with
/// [`WalkOutcome::MissingParentMessage`].
pub fn walk(conn: &Connection, channel_id: &str) -> rusqlite::Result<WalkOutcome> {
    let mut ch_st = conn.prepare_cached(
        "SELECT space_id, kind, member_ids, parent_message_id, archived_at IS NOT NULL, deleted_at IS NOT NULL,
                root_channel_id
         FROM channel WHERE id = ?1",
    )?;
    let mut msg_st = conn.prepare_cached(
        "SELECT channel_id, account_id, visibility, occurred_at, received_at, deleted_at IS NOT NULL
         FROM message WHERE id = ?1",
    )?;
    // The same structural fields from a purged message's tombstone (D-463); a legacy bare
    // `{"purged":true}` has no channel, so it still stops the walk (failing closed).
    let mut tomb_st = conn.prepare_cached(&format!(
        "SELECT json_extract(payload, '$.channel_id'), account_id,
                CASE WHEN json_type(payload, '$.visibility.mode') = 'text'
                     THEN json_object('mode', json_extract(payload, '$.visibility.mode')) END,
                coalesce(occurred_at, 0), received_at
           FROM op WHERE entity_id = ?1 AND kind IN ('message.send', 'message.forward')
             AND {} ORDER BY hlc LIMIT 1",
        crate::data_locations::is_purged_sql("op")
    ))?;

    let mut cur = channel_id.to_string();
    let mut expected_space: Option<String> = None;
    let mut seen = HashSet::new();
    let mut hops: Vec<ChainStep> = Vec::new();

    loop {
        type ChRow = (Option<String>, Option<String>, Option<String>, Option<String>, bool, bool, Option<String>);
        let row: Option<ChRow> = ch_st
            .query_row([&cur], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))
            .optional()?;
        let Some((space_id, raw_kind, member_ids, parent_message_id, archived, deleted, recorded_root)) = row else {
            return Ok(if hops.is_empty() {
                WalkOutcome::MissingChannel
            } else {
                WalkOutcome::MissingAncestorChannel { hops }
            });
        };
        let kind = raw_kind.unwrap_or_else(|| "text".into());
        let hop_channel = ChannelHop {
            id: cur.clone(),
            space_id: space_id.clone(),
            kind: kind.clone(),
            member_ids,
            parent_message_id: parent_message_id.clone(),
            archived,
            deleted,
            recorded_root,
        };
        let Some(space) = space_id.filter(|s| !s.is_empty()) else {
            hops.push(ChainStep { channel: hop_channel, via_parent: None });
            return Ok(WalkOutcome::NullId { hops });
        };
        match &expected_space {
            None => expected_space = Some(space),
            Some(want) if want != &space => {
                hops.push(ChainStep { channel: hop_channel, via_parent: None });
                return Ok(WalkOutcome::CrossSpace { hops });
            }
            Some(_) => {}
        }
        if kind != "thread" {
            hops.push(ChainStep { channel: hop_channel, via_parent: None });
            return Ok(WalkOutcome::Root { space_id: expected_space.unwrap(), hops });
        }
        if !seen.insert(cur.clone()) {
            hops.push(ChainStep { channel: hop_channel, via_parent: None });
            return Ok(WalkOutcome::Cycle { hops });
        }
        if hops.len() >= MAX_THREAD_DEPTH {
            hops.push(ChainStep { channel: hop_channel, via_parent: None });
            log_too_deep(channel_id, &cur);
            return Ok(WalkOutcome::TooDeep { hops });
        }
        let Some(parent_id) = parent_message_id.filter(|s| !s.is_empty()) else {
            hops.push(ChainStep { channel: hop_channel, via_parent: None });
            return Ok(WalkOutcome::MissingParentId { hops });
        };
        type MsgRow = (Option<String>, Option<String>, Option<String>, i64, Option<i64>, bool);
        let msg_row: Option<MsgRow> = msg_st
            .query_row([&parent_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
            .optional()?;
        let parent_hop = match msg_row {
            Some((p_channel, p_account, p_vis, p_occ, p_rec, p_del)) => ParentHop {
                id: parent_id,
                channel_id: p_channel,
                account_id: p_account,
                visibility: p_vis,
                occurred_at: p_occ,
                received_at: p_rec,
                deleted: p_del,
                purged: false,
            },
            None => {
                type TombRow = (Option<String>, Option<String>, Option<String>, i64, Option<i64>);
                let tomb: Option<TombRow> = tomb_st
                    .query_row([&parent_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
                    .optional()?;
                let Some((p_channel, p_account, p_vis, p_occ, p_rec)) = tomb else {
                    hops.push(ChainStep { channel: hop_channel, via_parent: None });
                    return Ok(WalkOutcome::MissingParentMessage { hops, parent_message_id: parent_id });
                };
                ParentHop {
                    id: parent_id,
                    channel_id: p_channel,
                    account_id: p_account,
                    visibility: p_vis,
                    occurred_at: p_occ,
                    received_at: p_rec,
                    deleted: false,
                    purged: true,
                }
            }
        };
        let Some(next_ch) = parent_hop.channel_id.clone().filter(|s| !s.is_empty()) else {
            let purged = parent_hop.purged;
            let parent_id = parent_hop.id.clone();
            hops.push(ChainStep { channel: hop_channel, via_parent: Some(parent_hop) });
            return Ok(if purged {
                WalkOutcome::MissingParentMessage { hops, parent_message_id: parent_id }
            } else {
                WalkOutcome::NullId { hops }
            });
        };
        hops.push(ChainStep { channel: hop_channel, via_parent: Some(parent_hop) });
        cur = next_ch;
    }
}

/// THE per-account rule over a walked chain for sync (D-133, D-442, D-443): may `account` see the
/// channel `outcome` was walked from? Only a chain that reached its root, from a channel whose root
/// is recorded, counts; the account needs
/// `view` on the root channel (`access::rights::can`, which resolves every channel to its root), and every
/// ancestor message the chain passes through must be its own or both public (not an aside) and
/// not hidden from it by the history rule. The SQL twin is [`visible_channel_sql`] (the batched digest
/// path); `fanout_agreement` pins that the two agree.
pub fn chain_admits(conn: &Connection, account: &str, outcome: &WalkOutcome) -> rusqlite::Result<bool> {
    let WalkOutcome::Root { space_id, hops } = outcome else { return Ok(false) };
    let (Some(root), Some(recorded)) = (hops.last(), hops.first().and_then(|h| h.channel.recorded_root.as_deref()))
    else {
        return Ok(false);
    };
    if !crate::access::rights::can(conn, account, &root.channel.id, "view")? {
        return Ok(false);
    }
    let mut cutoff: Option<Option<i64>> = None;
    for parent in hops.iter().filter_map(|h| h.via_parent.as_ref()) {
        if parent.account_id.as_deref() == Some(account) {
            continue;
        }
        if !crate::access::item::stored_public(parent.visibility.as_deref(), parent.purged) {
            return Ok(false);
        }
        let floor = match cutoff {
            Some(floor) => floor,
            None => *cutoff.insert(crate::access::item::history_cutoff(conn, account, space_id, recorded)?),
        };
        if !floor.is_some_and(|c| parent.received_at.unwrap_or(0) >= c) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Why creating a thread under `parent_message_id` is refused (D-271, D-442).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewThreadRefusal {
    /// The chain would nest deeper than [`MAX_THREAD_DEPTH`].
    TooDeep,
    /// The parent message was purged, or the chain runs through one (D-271, D-463).
    ParentErased,
}

/// D-442 creation-side depth check: returns `Err` if creating a thread under
/// `parent_message_id` would produce a chain deeper than [`MAX_THREAD_DEPTH`] (32) levels, or if
/// the chain (or the parent itself) was erased by a purge (D-271).
/// Unprojected parents pass (handled by existing parent-presence rules).
pub fn check_new_thread_depth(
    conn: &Connection,
    parent_message_id: &str,
) -> rusqlite::Result<Result<(), NewThreadRefusal>> {
    if message_erased(conn, parent_message_id)? {
        return Ok(Err(NewThreadRefusal::ParentErased));
    }
    let parent_channel: Option<String> = conn
        .prepare_cached(&format!("SELECT {}", message_channel_sql("?1")))?
        .query_row([parent_message_id], |r| r.get(0))
        .optional()?
        .flatten();
    let Some(parent_channel) = parent_channel.filter(|s| !s.is_empty()) else {
        return Ok(Ok(()));
    };
    let outcome = walk(conn, &parent_channel)?;
    if outcome.has_purged_parent() {
        return Ok(Err(NewThreadRefusal::ParentErased));
    }
    match outcome {
        WalkOutcome::Root { hops, .. } if hops.len() > MAX_THREAD_DEPTH => Ok(Err(NewThreadRefusal::TooDeep)),
        WalkOutcome::TooDeep { .. } => Ok(Err(NewThreadRefusal::TooDeep)),
        _ => Ok(Ok(())),
    }
}

/// A channel's role (D-132), if it has one.
pub fn special_of(conn: &Connection, channel: &str) -> rusqlite::Result<Option<String>> {
    conn.prepare_cached("SELECT special FROM channel WHERE id = ?1")?
        .query_row([channel], |r| r.get(0))
        .optional()
        .map(Option::flatten)
}

/// Space owning `channel_id` for `access::write::owner::foreign_space`: uses [`walk`], falling back to the
/// starting channel's own `space_id` (or, for a `NULL space_id` thread, its parent message's
/// channel's space) so broken or `NULL space_id` threads pointing into another space are still
/// caught as foreign.
pub fn channel_space(conn: &Connection, channel_id: &str) -> rusqlite::Result<Option<String>> {
    match walk(conn, channel_id)? {
        WalkOutcome::Root { space_id, .. } => Ok(Some(space_id)),
        WalkOutcome::NullId { hops } => {
            if let Some(first) = hops.first()
                && first.channel.kind == "thread"
                && let Some(parent_msg) = first.channel.parent_message_id.as_deref()
            {
                let parent_ch: Option<String> = conn
                    .prepare_cached(&format!("SELECT {}", message_channel_sql("?1")))?
                    .query_row([parent_msg], |r| r.get(0))
                    .optional()?
                    .flatten();
                if let Some(ch) = parent_ch.filter(|s| !s.is_empty()) {
                    return match walk(conn, &ch)? {
                        WalkOutcome::Root { space_id, .. } => Ok(Some(space_id)),
                        other => Ok(other.hops().first().and_then(|h| h.channel.space_id.clone())),
                    };
                }
            }
            Ok(hops.first().and_then(|h| h.channel.space_id.clone()))
        }
        other => Ok(other.hops().first().and_then(|h| h.channel.space_id.clone())),
    }
}

/// The chats `identity_load::load` reads for an account (`?1`): every channel of a live space in
/// its `scope_access`, as `(id, kind, space kind, member_ids, thread parent channel, archived,
/// deleted)`. The thread parent channel is the ONE hop the core resolver takes per chat
/// (`Chat.thread_parent_channel`): the parent message's channel when it is in the same space. Per
/// D-273 a soft-deleted parent message still resolves; a purged one keeps its channel in the
/// tombstone (D-463), so its thread still resolves too. Only physical erasure (no row, no
/// tombstone) yields `NULL`.
pub fn account_chats() -> String {
    format!(
        "SELECT c.id, c.kind, s.kind, c.member_ids,
        CASE WHEN c.kind = 'thread' THEN
          (SELECT pc.id FROM channel pc
            WHERE pc.id = {parent} AND pc.space_id = c.space_id)
        END,
        c.archived_at IS NOT NULL, c.deleted_at IS NOT NULL
        FROM channel c JOIN space s ON s.id = c.space_id
        WHERE s.deleted_at IS NULL
          AND EXISTS (SELECT 1 FROM scope_access sa WHERE sa.account_id = ?1 AND sa.scope = 'space:' || s.id)
        ORDER BY c.id",
        parent = message_channel_sql("c.parent_message_id"),
    )
}

/// [`account_chats`] for one space (`?2`, the account in `?1`): the same columns and the same
/// parent-channel hop, one space instead of all of them.
///
/// Stage 4 answers "may this account read or speak here" for one channel and its thread parent
/// chain, and a `Root` walk stays inside one space, so a policy answer reads exactly these rows.
/// `identity_load`'s `Chats` cache is keyed on the space's `(chats_seq, chats_op_id)`, which the
/// projector bumps on a `channel.*` op or a late parent message (`tests/fanout_agreement.rs` proves
/// the scoped answer equals the whole-world one).
pub fn account_chats_in_space() -> String {
    format!(
        "SELECT c.id, c.kind, s.kind, c.member_ids,
        CASE WHEN c.kind = 'thread' THEN
          (SELECT pc.id FROM channel pc
            WHERE pc.id = {parent} AND pc.space_id = c.space_id)
        END,
        c.archived_at IS NOT NULL, c.deleted_at IS NOT NULL
        FROM channel c JOIN space s ON s.id = c.space_id
        WHERE c.space_id = ?2 AND s.deleted_at IS NULL
          AND EXISTS (SELECT 1 FROM scope_access sa WHERE sa.account_id = ?1 AND sa.scope = 'space:' || s.id)
        ORDER BY c.id",
        parent = message_channel_sql("c.parent_message_id"),
    )
}

/// Display metadata fallback `(name, icon, color, avatar_blob)` for a thread's immediate parent channel.
pub type ParentMeta = (Option<String>, Option<String>, Option<String>, Option<String>);

/// Display metadata fallback (name, icon, color, avatar_blob) from the immediate parent channel of
/// the thread `thread_id`, for notification titles (`activity::load_channel_meta`). `None` for a
/// channel that is not a thread or whose parent message is gone. The parent's channel comes from
/// [`message_channel_sql`], so a thread under a purged public parent keeps the
/// fallback (D-463): the tombstone keeps the channel id.
pub fn thread_parent_meta(conn: &Connection, thread_id: &str) -> rusqlite::Result<Option<ParentMeta>> {
    conn.prepare_cached(&format!(
        "SELECT ch.name, ch.icon, ch.color, ch.avatar_blob
         FROM channel th JOIN channel ch ON ch.id = {}
         WHERE th.id = ?1 AND th.kind = 'thread'",
        message_channel_sql("th.parent_message_id")
    ))?
    .query_row([thread_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
    .optional()
}

/// The parent message id of the thread `channel_id` (`None` for a non-thread or unknown channel):
/// the projector's reverse-link refresh (`project::refresh_thread_link`) reads it before and after
/// a channel write. One hop, never a walk.
pub fn thread_parent_id(conn: &Connection, channel_id: &str) -> rusqlite::Result<Option<String>> {
    conn.prepare_cached("SELECT parent_message_id FROM channel WHERE id = ?1 AND kind = 'thread'")?
        .query_row([channel_id], |r| r.get(0))
        .optional()
        .map(Option::flatten)
}

/// A channel's create-only structural fields `(space_id, kind, parent_message_id, special)`, for
/// `access::write::owner::foreign_space`'s check that a repeated `channel.create` changes none of them.
pub type Structural = (Option<String>, Option<String>, Option<String>, Option<String>);

/// [`Structural`] for `channel_id`, or `None` when the channel is not projected.
pub fn channel_structure(conn: &Connection, channel_id: &str) -> rusqlite::Result<Option<Structural>> {
    conn.prepare_cached("SELECT space_id, kind, parent_message_id, special FROM channel WHERE id = ?1")?
        .query_row([channel_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .optional()
}

/// Downward iterative traversal for `crate::access::read::backfill_for_public_send`: collects descendant
/// threads (and messages in them) started under `message_id` in `space`, bounded to
/// [`MAX_THREAD_DEPTH`] levels.
pub fn descendant_threads_and_messages(
    conn: &Connection,
    message_id: &str,
    space: &str,
) -> rusqlite::Result<(Vec<String>, Vec<String>)> {
    let mut pending = vec![(message_id.to_string(), 0usize)];
    let mut seen_threads = HashSet::new();
    let mut seen_msgs = HashSet::new();
    seen_msgs.insert(message_id.to_string());
    let mut out_threads = Vec::new();
    let mut out_msgs = Vec::new();

    while let Some((parent_msg, depth)) = pending.pop() {
        if depth >= MAX_THREAD_DEPTH {
            continue;
        }
        let mut st = conn.prepare_cached(
            "SELECT id FROM channel WHERE kind = 'thread' AND parent_message_id = ?1 AND space_id = ?2",
        )?;
        let threads: Vec<String> = st.query_map(params![parent_msg, space], |r| r.get(0))?.collect::<Result<_, _>>()?;
        for thread in threads {
            if !seen_threads.insert(thread.clone()) {
                continue;
            }
            out_threads.push(thread.clone());
            let mut st = conn.prepare_cached("SELECT id FROM message WHERE channel_id = ?1")?;
            let msgs: Vec<String> = st.query_map([&thread], |r| r.get(0))?.collect::<Result<_, _>>()?;
            for m in msgs {
                if seen_msgs.insert(m.clone()) {
                    out_msgs.push(m.clone());
                    pending.push((m, depth + 1));
                }
            }
        }
    }
    Ok((out_threads, out_msgs))
}

// ─── a message's structure: erased and never seen told apart (D-463, §4.1) ─────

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

// ─── THE ONE SQL fragment generator for bounded recursive thread ancestry ─────

struct CteSpec<'a> {
    alias: &'a str,
    extra_cols: &'a str,
    extra_seed: &'a str,
    extra_step: &'a str,
    step_where: &'a str,
}

/// Generates the single bounded recursive CTE (`WITH RECURSIVE`) over `channel` -> `message` -> `channel`.
///
/// Uses `UNION ALL` with `depth < MAX_THREAD_DEPTH` (32): every step joins on primary keys so at
/// most 1 row is produced per level (≤ 33 rows total), guaranteeing O(depth) bounded work even on
/// cycles without needing a deduplication B-tree. Soft-deleted parent messages remain traversable
/// (D-273); cross-space hops, NULL `space_id`, missing/erased parents, cycles, and depth > 32
/// never reach `kind <> 'thread'` and fail closed.
fn bounded_cte(spec: &CteSpec<'_>) -> String {
    let a = spec.alias;
    let max = MAX_THREAD_DEPTH;
    let purged = crate::data_locations::is_purged_sql(&format!("{a}_o"));
    format!(
        "WITH RECURSIVE {a}_up(id, kind, parent, space, depth{ec}) AS (
           SELECT {a}_k.id, coalesce({a}_k.kind, 'text'), {a}_k.parent_message_id, {a}_k.space_id, 0{es}
           UNION ALL
           SELECT {a}_n.id, coalesce({a}_n.kind, 'text'), {a}_n.parent_message_id, {a}_n.space_id, {a}_up.depth + 1{et}
           FROM {a}_up
           LEFT JOIN message {a}_m ON {a}_m.id = {a}_up.parent
           LEFT JOIN op {a}_o ON {a}_m.id IS NULL AND {a}_o.entity_id = {a}_up.parent
             AND {a}_o.kind IN ('message.send', 'message.forward') AND {purged}
           JOIN channel {a}_n
             ON {a}_n.id = coalesce({a}_m.channel_id, json_extract({a}_o.payload, '$.channel_id'))
           WHERE {a}_up.kind = 'thread'
             AND {a}_up.depth < {max}
             AND {a}_up.space IS NOT NULL
             AND {a}_n.space_id = {a}_up.space{sw}
         )",
        ec = spec.extra_cols,
        es = spec.extra_seed,
        et = spec.extra_step,
        sw = spec.step_where,
    )
}

/// SQL expression returning the root (non-thread) channel ID for `channel` (an SQL expression),
/// or `NULL` if the channel is missing, has NULL `space_id`, crosses spaces, loops, has an erased
/// parent message, or exceeds [`MAX_THREAD_DEPTH`] (32) thread levels.
///
/// Preserves the non-thread fast path so flat channels pay zero CTE overhead.
pub fn root_channel_sql(channel: &str) -> String {
    let cte = bounded_cte(&CteSpec { alias: "perm", extra_cols: "", extra_seed: "", extra_step: "", step_where: "" });
    format!(
        "(SELECT CASE
            WHEN perm_k.space_id IS NULL THEN NULL
            WHEN coalesce(perm_k.kind, 'text') <> 'thread' THEN perm_k.id
            ELSE ({cte} SELECT perm_up.id FROM perm_up WHERE perm_up.kind <> 'thread' LIMIT 1)
          END
          FROM channel perm_k WHERE perm_k.id = {channel})"
    )
}

/// SQL boolean expression: `channel` is visible to `account` iff `view_expr` holds on its root
/// channel AND (when it is a thread) every ancestor hop up to the root within [`MAX_THREAD_DEPTH`]
/// stays in the same non-null space, has no cycle, has an existing parent message row (soft-deleted
/// allowed per D-273), and satisfies both message audience and join history (`cutoff_expr`,
/// evaluated against `vis_k.space_id` and `vis_k.root_channel_id`). A channel with no recorded root is
/// visible to nobody, as in [`chain_admits`] and the history rule.
///
/// When `require_live` is `true` (`Fetch` / `Live` / `Notify` / `refer`), the starting channel, its
/// space (when projected), and every ancestor channel hop up to its root must also be live
/// (`deleted_at IS NULL`, `gates.rs` G6State). Pass `false` for `Action::Receive` sync visibility.
///
/// Preserves the non-thread fast path so flat channels pay zero CTE overhead.
pub fn visible_channel_sql(
    account: &str,
    channel: &str,
    token_own_only: Option<&str>,
    cutoff_expr: &str,
    view_expr: &str,
    require_live: bool,
) -> String {
    let live_audience = match token_own_only {
        Some(flag) => format!(
            "(vis_m.account_id = {account} OR ({flag} = 0 AND (vis_m.visibility IS NULL OR (json_valid(vis_m.visibility) AND json_extract(vis_m.visibility, '$.mode') = 'all'))))"
        ),
        None => format!(
            "(vis_m.account_id = {account} OR vis_m.visibility IS NULL OR (json_valid(vis_m.visibility) AND json_extract(vis_m.visibility, '$.mode') = 'all'))"
        ),
    };
    let live_hop = if require_live { " AND vis_n.deleted_at IS NULL" } else { "" };

    // A purged tombstone has no legacy `NULL` meaning public: only `mode = "all"` is public and a
    // bare tombstone fails closed (D-463).
    let purged_audience = match token_own_only {
        Some(flag) => format!(
            "(vis_o.account_id = {account} OR ({flag} = 0 AND json_extract(vis_o.payload, '$.visibility.mode') = 'all'))"
        ),
        None => format!("(vis_o.account_id = {account} OR json_extract(vis_o.payload, '$.visibility.mode') = 'all')"),
    };
    let audience = format!(
        "((vis_m.id IS NOT NULL AND {live_audience}) OR (vis_m.id IS NULL AND vis_o.id IS NOT NULL AND {purged_audience}))"
    );
    let step_where = format!(
        "{live_hop} AND {audience}
          AND (vis_m.account_id = {account}
               OR (vis_m.id IS NULL AND vis_o.account_id = {account})
               OR (vis_up.cutoff IS NOT NULL AND coalesce(vis_m.received_at, vis_o.received_at, 0) >= vis_up.cutoff))"
    );
    let cte = bounded_cte(&CteSpec {
        alias: "vis",
        extra_cols: ", cutoff",
        extra_seed: &format!(", {cutoff_expr}"),
        extra_step: ", vis_up.cutoff",
        step_where: &step_where,
    });
    let live_start = if require_live {
        "WHEN vis_k.deleted_at IS NOT NULL THEN 0
            WHEN EXISTS (SELECT 1 FROM space vis_s WHERE vis_s.id = vis_k.space_id AND vis_s.deleted_at IS NOT NULL) THEN 0"
    } else {
        ""
    };
    format!(
        "({view_expr} AND coalesce((SELECT CASE
            WHEN vis_k.space_id IS NULL OR vis_k.root_channel_id IS NULL THEN 0
            {live_start}
            WHEN coalesce(vis_k.kind, 'text') <> 'thread' THEN 1
            ELSE ({cte} SELECT EXISTS (SELECT 1 FROM vis_up WHERE vis_up.kind <> 'thread'))
          END FROM channel vis_k WHERE vis_k.id = {channel}), 0))"
    )
}

/// SQL boolean expression: `channel`, its space (when projected), and every ancestor channel hop
/// up to its root within [`MAX_THREAD_DEPTH`] are live (`deleted_at IS NULL`) and form a valid
/// same-space non-cyclic chain (G6 state check without per-account `view`, audience, or join history).
pub fn live_channel_sql(channel: &str) -> String {
    let cte = bounded_cte(&CteSpec {
        alias: "live",
        extra_cols: "",
        extra_seed: "",
        extra_step: "",
        step_where: " AND live_n.deleted_at IS NULL",
    });
    format!(
        "coalesce((SELECT CASE
            WHEN live_k.space_id IS NULL OR live_k.deleted_at IS NOT NULL THEN 0
            WHEN EXISTS (SELECT 1 FROM space live_s WHERE live_s.id = live_k.space_id AND live_s.deleted_at IS NOT NULL) THEN 0
            WHEN coalesce(live_k.kind, 'text') <> 'thread' THEN 1
            ELSE ({cte} SELECT EXISTS (SELECT 1 FROM live_up WHERE live_up.kind <> 'thread'))
          END FROM channel live_k WHERE live_k.id = {channel}), 0)"
    )
}

/// SQL expression returning a channel's `space_id` (`NULL` fails closed in callers).
pub fn channel_space_sql(channel: &str) -> String {
    format!("(SELECT hc.space_id FROM channel hc WHERE hc.id = {channel})")
}

/// SQL: the recorded root of `channel` (an SQL expression; [`placement_sql`]), `NULL` when it is unknown or unplaced.
pub(crate) fn recorded_root_sql(channel: &str) -> String {
    format!("(SELECT hr.root_channel_id FROM channel hr WHERE hr.id = {channel})")
}

/// The one answer to "which channel is this message in, and who sent it" for permission checks
/// (D-443, round 4 finding 4): the projected row or the purged tombstone that keeps both fields
/// (D-463). An unknown id is `None` (an early reference).
pub(crate) fn message_channel(conn: &Connection, message: &str) -> rusqlite::Result<Option<(String, Option<String>)>> {
    let sql = format!(
        "SELECT coalesce({}, ''), {} WHERE {}",
        crate::access::chain::message_channel_sql("?1"),
        crate::access::chain::message_account_sql("?1"),
        crate::access::chain::message_known_sql("?1"),
    );
    conn.prepare_cached(&sql)?.query_row([message], |r| Ok((r.get::<_, String>(0)?, r.get(1)?))).optional()
}

/// Whether the thread `channel_id`, or one above it, is under a message of another space: damage (§2.4), so nobody writes
/// on it or in it. What that message is stays out of the answer.
pub(crate) fn leaves_its_space(conn: &Connection, channel_id: &str) -> rusqlite::Result<bool> {
    Ok(matches!(walk(conn, channel_id)?, WalkOutcome::CrossSpace { .. }))
}

/// The space a message is in: its channel's ([`channel_space`]) or, while that channel has not arrived, the one its
/// send was written in. `None` for an id the server never saw, and for a damaged channel with no space.
pub(crate) fn message_space(conn: &Connection, message: &str) -> rusqlite::Result<Option<String>> {
    let Some((channel, _)) = message_channel(conn, message)? else { return Ok(None) };
    if !matches!(walk(conn, &channel)?, WalkOutcome::MissingChannel) {
        return channel_space(conn, &channel);
    }
    conn.prepare_cached(
        "SELECT substr(scope, 7) FROM op WHERE entity_id = ?1 AND kind IN ('message.send', 'message.forward')
            AND scope LIKE 'space:%' AND status = 'applied' ORDER BY hlc LIMIT 1",
    )?
    .query_row([message], |r| r.get(0))
    .optional()
}

// ─── the recorded root (migration 0041, `docs/ACCESS.md` §4.6) ─────────────────────────────────

thread_local! {
    static PROBES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn probe() {
    PROBES.with(|p| p.set(p.get() + 1));
}

/// How many placement statements the projector ran on this thread (tests pin that an op which
/// cannot change a chain's structure runs none, and that a late fill visits only the channels it
/// places; Astra stage-A review, finding 7). Nothing else reads it.
#[doc(hidden)]
pub fn placement_probes_on_this_thread() -> u64 {
    PROBES.with(std::cell::Cell::get)
}

/// SQL: the `(root_channel_id, depth)` a channel row `t` (an alias) is placed at, from structural
/// ids only (D-123, D-463): a root channel (not a `thread`, a non-empty space) is its own root at
/// depth 0; a thread takes its parent message's channel's recorded root, one level deeper, when that
/// channel (from the message row or its purged tombstone, [`message_channel_sql`]) is placed, in the
/// thread's own non-empty space, and the thread stays within [`MAX_THREAD_DEPTH`]. Anything else is
/// unplaced (`NULL`, failing closed). By induction this is [`walk`]'s `root_channel_id()` and
/// `depth()` for every chain that reaches a root (`tests/channel_root.rs`); a cycle is never placed.
fn placement_sql(t: &str) -> String {
    format!(
        "CASE WHEN coalesce({t}.space_id, '') = '' THEN NULL
              WHEN coalesce({t}.kind, 'text') <> 'thread' THEN {t}.id
              ELSE (SELECT rp.root_channel_id FROM channel rp
                     WHERE rp.id = {parent} AND rp.space_id = {t}.space_id
                       AND rp.root_channel_id IS NOT NULL AND rp.depth < {cap})
         END,
         CASE WHEN coalesce({t}.space_id, '') = '' THEN NULL
              WHEN coalesce({t}.kind, 'text') <> 'thread' THEN 0
              ELSE (SELECT rp.depth + 1 FROM channel rp
                     WHERE rp.id = {parent} AND rp.space_id = {t}.space_id
                       AND rp.root_channel_id IS NOT NULL AND rp.depth < {cap})
         END",
        parent = message_channel_sql(&format!("nullif({t}.parent_message_id, '')")),
        cap = MAX_THREAD_DEPTH,
    )
}

/// Place one channel from its structure ([`placement_sql`]); whether it is placed now.
fn place_one(conn: &Connection, channel_id: &str) -> rusqlite::Result<bool> {
    probe();
    conn.prepare_cached(&format!(
        "UPDATE channel AS t SET (root_channel_id, depth) = (SELECT {}) WHERE t.id = ?1
         RETURNING root_channel_id IS NOT NULL",
        placement_sql("t")
    ))?
    .query_row([channel_id], |r| r.get(0))
    .optional()
    .map(|placed| placed == Some(true))
}

/// The unplaced threads whose parent message is in `channel` (ACCESS.md §4.6: the cascade starts
/// from the changed parent): a projected parent through `message(channel_id)` and
/// `channel(parent_message_id)`, a purged one through its tombstone's `channel_id`
/// (`op_purged_send_channel`, a partial index over purged sends only).
fn waiting_under(conn: &Connection, channel: &str) -> rusqlite::Result<Vec<String>> {
    probe();
    conn.prepare_cached(&format!(
        "SELECT t.id FROM message m JOIN channel t ON t.parent_message_id = m.id
          WHERE m.channel_id = ?1 AND t.root_channel_id IS NULL AND t.kind = 'thread'
         UNION
         SELECT t.id FROM op o JOIN channel t ON t.parent_message_id = o.entity_id
          WHERE o.kind IN ('message.send', 'message.forward') AND {purged}
            AND json_extract(o.payload, '$.channel_id') = ?1
            AND t.root_channel_id IS NULL AND t.kind = 'thread'
            AND NOT EXISTS (SELECT 1 FROM message mm WHERE mm.id = o.entity_id)",
        purged = crate::data_locations::is_purged_sql("o"),
    ))?
    .query_map([channel], |r| r.get(0))?
    .collect()
}

/// Late fill, the whole subtree (§4.6): from channels just placed, place the threads waiting under
/// them, breadth first, advancing only from what each level placed (at most `MAX_THREAD_DEPTH`
/// levels). A backlog of threads waiting for parents that never arrive is never visited.
fn cascade(conn: &Connection, mut frontier: Vec<String>) -> rusqlite::Result<()> {
    for _ in 0..MAX_THREAD_DEPTH {
        let mut next = Vec::new();
        for channel in &frontier {
            for thread in waiting_under(conn, channel)? {
                if place_one(conn, &thread)? {
                    next.push(thread);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    Ok(())
}

/// A channel the projector has just created: place it from its structure and, when it is placed,
/// the threads already waiting below it. An op that does not create a channel or move its structure
/// (a permission, a rename, an archive) never calls this (Astra stage-A review, finding 7).
pub(crate) fn place_channel(conn: &Connection, channel_id: &str) -> rusqlite::Result<()> {
    if place_one(conn, channel_id)? {
        cascade(conn, vec![channel_id.to_string()])?;
    }
    Ok(())
}

/// A late `message.send`/`forward` (`message_id`), as a row or as a purged tombstone: every thread
/// waiting on it as its parent (the `channel(parent_message_id)` index, an empty probe for nearly
/// every message) is placed now if it can be, with its whole subtree. Each waiter is placed on its
/// own: threads in several spaces can name one parent, and only the one in the parent's own space
/// is placed (Astra stage-A review, finding 3).
pub(crate) fn place_waiting_on(conn: &Connection, message_id: &str) -> rusqlite::Result<()> {
    probe();
    let waiting: Vec<String> = conn
        .prepare_cached("SELECT id FROM channel WHERE parent_message_id = ?1 AND root_channel_id IS NULL")?
        .query_map([message_id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut placed = Vec::new();
    for thread in waiting {
        if place_one(conn, &thread)? {
            placed.push(thread);
        }
    }
    if !placed.is_empty() {
        cascade(conn, placed)?;
    }
    Ok(())
}

/// Whether any thread channel names `message_id` as its parent. Used by `access::notices` to skip
/// diffing `Receive` sets on ordinary messages that have no waiting thread.
pub(crate) fn has_waiting_thread(conn: &Connection, message_id: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM channel WHERE parent_message_id = ?1)")?
        .query_row([message_id], |r| r.get(0))
}

/// The structural links of the entity an op stores, as projected now: a channel's
/// `(space_id, kind, parent_message_id)`, a message's `channel_id` (row only; a purged tombstone never
/// changes). `None` when the op is not a channel or message write, or its row does not exist yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Structure {
    Channel(Option<String>, Option<String>, Option<String>),
    Message(Option<String>),
}

/// [`Structure`] of `o`'s entity.
pub(crate) fn structure_of(conn: &Connection, o: &chorus_core::op::Op) -> rusqlite::Result<Option<Structure>> {
    let Some(id) = o.entity() else { return Ok(None) };
    if o.kind.starts_with("channel.") {
        return conn
            .prepare_cached("SELECT space_id, kind, parent_message_id FROM channel WHERE id = ?1")?
            .query_row([id], |r| Ok(Structure::Channel(r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional();
    }
    if matches!(o.kind.as_str(), "message.send" | "message.forward") {
        return conn
            .prepare_cached("SELECT channel_id FROM message WHERE id = ?1")?
            .query_row([id], |r| Ok(Structure::Message(r.get(0)?)))
            .optional();
    }
    Ok(None)
}

/// Record every channel's root from scratch (the 0041 migration and the end of a rebuild): roots
/// first, then one thread level per statement, so the result is the same fixpoint the projector's
/// incremental placement reaches in any arrival order.
pub fn fill_roots(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute("UPDATE channel SET root_channel_id = NULL, depth = NULL", [])?;
    conn.execute(
        "UPDATE channel SET root_channel_id = id, depth = 0
          WHERE coalesce(kind, 'text') <> 'thread' AND coalesce(space_id, '') <> ''",
        [],
    )?;
    let mut st = conn.prepare(&format!(
        "UPDATE channel AS t SET (root_channel_id, depth) = (SELECT {})
          WHERE t.root_channel_id IS NULL AND t.kind = 'thread' AND coalesce(t.space_id, '') <> ''
            AND (SELECT rp.root_channel_id FROM channel rp
                  WHERE rp.id = {} AND rp.space_id = t.space_id AND rp.depth = ?1 - 1)
                IS NOT NULL",
        placement_sql("t"),
        message_channel_sql("nullif(t.parent_message_id, '')"),
    ))?;
    for level in 1..=MAX_THREAD_DEPTH as i64 {
        if st.execute([level])? == 0 {
            break;
        }
    }
    Ok(())
}

/// The recorded `(root_channel_id, depth)` of a channel (`None` when unknown or unplaced).
pub fn recorded_root(conn: &Connection, channel_id: &str) -> rusqlite::Result<Option<(String, usize)>> {
    conn.prepare_cached("SELECT root_channel_id, depth FROM channel WHERE id = ?1 AND root_channel_id IS NOT NULL")?
        .query_row([channel_id], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as usize)))
        .optional()
}
