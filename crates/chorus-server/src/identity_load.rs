//! Read-only assembly of the identity resolver's inputs from today's tables.
//!
//! `docs/IDENTITY.md` §1.2 says a device builds `Config` from its replica projection and the server
//! builds it from SQL rows. This is the server half for the first slice (`chorus_core::identity`,
//! I1), so the resolver can be compared with today's code before any call site is switched. It reads
//! tables that exist today and nothing else: no new table, column, op kind or field, no migration,
//! and no write — call it with a read guard (`db.read(class)`).
//!
//! # Which table and column each input comes from
//!
//! | Input | Source |
//! | --- | --- |
//! | `Config.account_id` | the caller's account |
//! | `Config.limit` | `pref` key `identity.limit`, device `''`; clamped 1..=32, else 8 |
//! | `Config.members[].archived` / `.deleted` | `member.archived_at` / `member.deleted_at` (not null) |
//! | `Config.members[].is_self` | `member.is_self` |
//! | `Config.members[].visibility` | `member.visibility` (the v1 `Audience`, as stored) |
//! | `Config.members[].notify_policy` | `member.notify_policy` |
//! | `Config.members[].composition` | none today (blend compositions are I5); empty |
//! | `Config.groups[]` | `member_group`: `kind`, `effective_parent_id`, `deleted_at`, `visibility` |
//! | `Config.groups[].members` | `group_membership` rows with `is_present`, by member id |
//! | `Config.states[]` | `custom_state`: `id`, `deleted_at` (I1 never reads states) |
//! | `Config.types`, `.relations` | none: today's relation rows are v1 with no effects, and no Contains row exists, so containment comes from the `member_subsystem:` pref alone (§3.6) |
//! | `Config.prefs.member_subsystem` | `pref` keys `member_subsystem:<member>`, device `''`: the value and `pref.hlc` (the winning clock) |
//! | `Config.prefs.hide_private` | `pref` key `chat.hide_private`: `false` turns it off, anything else leaves it on (§9.6) |
//! | `Config.prefs.fronting_layers` | `pref` key `identity.fronting_layers`, device `''`: the layer ids (D-260); absent means Fronting and Co-conscious |
//! | `Config.prefs.chat_exclude` | `pref` keys `chat_exclude:<channel>` (§5.7; I1 never applies them) |
//! | `Config.lineage`, `.layer_follow`, `.locks`, `.held` | none today: empty (I2/I3/I6) |
//! | `Moment.presence` | a configured account: `front_system_cache` through `fronts::current`, refolded up to `at` from the account's front ops when any came later; a legacy account: `front_interval` rows live at `at`, as `System::legacy` |
//! | `Chats` | `channel` of the spaces in the account's `scope_access`: `kind`, `space.kind`, `member_ids` exactly as stored, `parent_message_id` resolved to the parent message's channel, `archived_at`, `deleted_at` |
//!
//! # The pref's op id
//!
//! `pref` keeps the winning value, its `hlc`, and no op id (the projection's `lww_keyed` writes the
//! clock only). §3.6's equal-clock tie-break therefore has nothing to compare on today's data: the
//! loader supplies the empty id, which loses to any id, and nothing competes with a pref today
//! because there are no relation rows. When I1's rows land, an explicit link and its pref write are
//! one batch, so the row's own id is what §3.6 compares.
//!
//! # Cost
//!
//! Every statement is a lookup or a bounded read, never a scan of a table that grows with history:
//! members, groups, states and chats are per-account configuration rows; `message` is read by its
//! primary key for a thread's parent; `op` is read once, scoped to the account and served by
//! `op_scope_seq`, and only when a past time is asked for. [`STATEMENTS`] carries every statement so
//! the tests can print each plan.

use std::collections::BTreeMap;

use chorus_core::front::SubjectType;
use chorus_core::front_projection::{Current, Index};
use chorus_core::front_system::{Presence, System};
use chorus_core::hlc::Hlc;
use chorus_core::identity::access::{self, ChannelKind, Chat, Malformed, SpaceKind};
use chorus_core::identity::{Config, DEFAULT_LIMIT, Group, GroupKind, Member, Prefs, State};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

/// The resolver's inputs for one account at one time: `Config`, the presence stage 2 reads, and the
/// chats stage 4 judges.
pub struct Loaded {
    pub config: Config,
    pub presence: Current,
    pub chats: access::Chats,
}

/// Resolve one account's chat policy at `at`. Server consumers receive the stage 4 decision
/// without having to interpret missing chats or empty member lists.
///
/// Each call is a cold resolve (about 2 ms on §13's world) until `identity_cache` (§3.3) exists:
/// `activity::on_op` and `queue` pay one per recipient of a message, the delivery worker one per
/// chat notification it delivers, and a write one when it needs the speaker rule.
pub fn chat_policy(conn: &Connection, account: &str, at: i64, channel: &str) -> anyhow::Result<access::ChatPolicy> {
    let loaded = load(conn, account, at)?;
    let moment = chorus_core::identity::Moment { at, presence: &loaded.presence, reader: None };
    let resolution = chorus_core::identity::resolve(&loaded.config, &moment);
    Ok(access::server_chat_policy(&loaded.config, resolution.counted.value(), &loaded.chats, channel))
}

thread_local! {
    static LOADS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many times [`load`] ran on this thread. The write-path tests pin which writes pay a cold
/// resolve (D3 r3 finding 2); nothing else reads it.
#[doc(hidden)]
pub fn loads_on_this_thread() -> u64 {
    LOADS.with(std::cell::Cell::get)
}

/// Whether `account` has any `chat_exclude:` pref (cleared ones included: a row with a null value
/// still counts, which only makes a caller resolve when it need not). One range read of `pref`'s
/// primary key; the exact keys the loader turns into `Config.prefs.chat_exclude`.
pub fn has_exclusions(conn: &Connection, account: &str) -> anyhow::Result<bool> {
    Ok(conn.prepare_cached(HAS_EXCLUSIONS)?.query_row(params![account], |r| r.get(0))?)
}

/// The shared write shortcut still needs a live channel chain. An unprojected target is an
/// early reference; a projected one must lead to a live non-thread channel in the same space.
pub fn shared_write_target_available(
    conn: &Connection,
    account: &str,
    space: &str,
    channel: &str,
) -> rusqlite::Result<bool> {
    conn.prepare_cached(SHARED_WRITE_TARGET)?.query_row(params![account, space, channel], |r| r.get(0))
}

/// Build the resolver's inputs for `account` at `at` from today's tables. Read-only.
pub fn load(conn: &Connection, account: &str, at: i64) -> anyhow::Result<Loaded> {
    LOADS.with(|n| n.set(n.get() + 1));
    // ── prefs ────────────────────────────────────────────────────────────────
    let mut prefs = Prefs::default();
    let mut member_subsystem = BTreeMap::new();
    let mut chat_exclude = BTreeMap::new();
    let mut limit = DEFAULT_LIMIT;
    {
        let mut st = conn.prepare_cached(PREFS)?;
        let mut rows = st.query(params![account])?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let raw: String = row.get(1)?;
            let value: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
            if key == "chat.hide_private" {
                prefs.hide_private = value.as_bool() != Some(false);
            } else if key == "identity.fronting_layers" {
                // Parse exactly as core does: null or absent is unset, and a value with a non-string
                // element is not a list of layer ids (core rejects the whole pref; the loader's
                // fallback to the default is the same conservative reading).
                prefs.fronting_layers = serde_json::from_value(value).unwrap_or_default();
            } else if key == "identity.limit" {
                limit = value.as_u64().map(|n| n.clamp(1, 32) as u8).unwrap_or(DEFAULT_LIMIT);
            } else if let Some(member) = key.strip_prefix("member_subsystem:") {
                let group = value.as_str().map(str::to_string);
                let clock: Hlc = row.get::<_, String>(2)?.parse().unwrap_or_default();
                member_subsystem.insert(member.to_string(), (group, clock, String::new()));
            } else if let Some(channel) = key.strip_prefix("chat_exclude:") {
                let ids =
                    value.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
                chat_exclude.insert(channel.to_string(), ids);
            }
        }
    }
    prefs.member_subsystem = member_subsystem;
    prefs.chat_exclude = chat_exclude;

    // ── members ──────────────────────────────────────────────────────────────
    let mut members = BTreeMap::new();
    {
        let mut st = conn.prepare_cached(MEMBERS)?;
        let mut rows = st.query(params![account])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let visibility: Option<String> = row.get(3)?;
            let notify_policy: Option<String> = row.get(4)?;
            members.insert(
                id.clone(),
                Member {
                    id,
                    archived: row.get(1)?,
                    deleted: row.get(2)?,
                    is_self: row.get(5)?,
                    composition: Vec::new(),
                    visibility: visibility.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or(Value::Null),
                    notify_policy: notify_policy.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default(),
                },
            );
        }
    }

    // ── groups and states ────────────────────────────────────────────────────
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    {
        let mut st = conn.prepare_cached(GROUPS)?;
        let mut rows = st.query(params![account])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let kind: Option<String> = row.get(1)?;
            let visibility: Option<String> = row.get(4)?;
            groups.insert(
                id.clone(),
                Group {
                    id,
                    kind: if kind.as_deref() == Some("subsystem") { GroupKind::Subsystem } else { GroupKind::Group },
                    parent: row.get(2)?,
                    deleted: row.get(3)?,
                    visibility: visibility.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or(Value::Null),
                    members: Vec::new(),
                },
            );
        }
        let mut st = conn.prepare_cached(GROUP_MEMBERS)?;
        let mut rows = st.query(params![account])?;
        while let Some(row) = rows.next()? {
            let group: String = row.get(0)?;
            let member: String = row.get(1)?;
            if let Some(group) = groups.get_mut(&group) {
                group.members.push(member);
            }
        }
    }
    let mut states = BTreeMap::new();
    {
        let mut st = conn.prepare_cached(STATES)?;
        let mut rows = st.query(params![account])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            states.insert(id.clone(), State { id, deleted: row.get(1)?, composition: Vec::new() });
        }
    }

    // ── chats ────────────────────────────────────────────────────────────────
    let mut chats = BTreeMap::new();
    {
        let mut st = conn.prepare_cached(CHANNELS)?;
        let mut rows = st.query(params![account])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let kind: Option<String> = row.get(1)?;
            let space: Option<String> = row.get(2)?;
            let listed = match row.get::<_, Option<String>>(3)? {
                None => Ok(Vec::new()),
                Some(raw) => listed(&raw),
            };
            let thread = row.get::<_, Option<String>>(4)?;
            let parent = match (kind.as_deref(), thread) {
                (Some("thread"), Some(message)) => parent_channel(conn, &message, row.get_ref(7)?.as_str()?)?,
                _ => None,
            };
            chats.insert(
                id.clone(),
                Chat {
                    id,
                    kind: match kind.as_deref() {
                        Some("thread") => ChannelKind::Thread,
                        Some("member_dm") => ChannelKind::MemberDm,
                        Some("text") | None => ChannelKind::Text,
                        Some(_) => ChannelKind::Other,
                    },
                    space: match space.as_deref() {
                        Some("dm") => SpaceKind::Dm,
                        Some("shared") => SpaceKind::Shared,
                        Some("internal") | None => SpaceKind::Internal,
                        Some(_) => SpaceKind::Other,
                    },
                    listed,
                    thread_parent_channel: parent,
                    archived: row.get(5)?,
                    deleted: row.get(6)?,
                },
            );
        }
    }

    let presence = presence(conn, account, at)?;
    Ok(Loaded {
        config: Config { account_id: account.to_string(), limit, members, groups, states, prefs, ..Config::default() },
        presence,
        chats,
    })
}

/// `member_ids` exactly as §1.2 wants it: a list of ids, or `Malformed` for any other stored shape
/// (a number, an object, a string, an array with a non-string in it) — never an empty list, which
/// would be unrestricted (UI11b).
fn listed(raw: &str) -> Result<Vec<String>, Malformed> {
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw) else { return Err(Malformed) };
    let mut ids = Vec::with_capacity(items.len());
    for item in &items {
        match item.as_str() {
            Some(id) => ids.push(id.to_string()),
            None => return Err(Malformed),
        }
    }
    Ok(ids)
}

fn parent_channel(conn: &Connection, message: &str, space: &str) -> anyhow::Result<Option<String>> {
    Ok(conn
        .prepare_cached(THREAD_PARENT)?
        .query_row([message, space], |r| r.get::<_, Option<String>>(0))
        .optional()?
        .flatten())
}

/// Stage 2's input: a configured account's current front system (refolded for a past time, as
/// `fronts::purpose_members` does), or a legacy account's `front_interval` rows as `System::legacy`.
fn presence(conn: &Connection, account: &str, at: i64) -> anyhow::Result<Current> {
    if let Some(mut current) = crate::fronts::current(conn, account)? {
        if front_ops_later(conn, account, at)? {
            let ops: Vec<chorus_core::op::Op> =
                crate::fronts::account_ops(conn, account)?.into_iter().filter(|o| o.time() <= at).collect();
            current = Index::from_ops(account, &ops).current;
        }
        return Ok(current);
    }
    let mut entries = Vec::new();
    {
        let mut st = conn.prepare_cached(LEGACY_FRONT)?;
        let mut rows = st.query(params![account, at])?;
        while let Some(row) = rows.next()? {
            let subject_type: String = row.get(0)?;
            entries.push(Presence {
                subject_type: match subject_type.as_str() {
                    "group" => SubjectType::Group,
                    "state" => SubjectType::State,
                    _ => SubjectType::Member,
                },
                subject_id: row.get(1)?,
                layer_id: row.get::<_, Option<String>>(2)?.unwrap_or_else(|| "front".into()),
                is_primary: row.get(3)?,
            });
        }
    }
    let system = System::legacy(account, entries);
    Ok(Current { resolved: system.resolve(), system })
}

fn front_ops_later(conn: &Connection, account: &str, at: i64) -> anyhow::Result<bool> {
    let later: Option<i64> = conn
        .prepare_cached(FRONT_LATER)?
        .query_row(params![format!("account:{account}"), at], |r| r.get(0))
        .optional()?
        .flatten();
    Ok(later.is_some())
}

// ─── statements (each with its plan printed by the tests) ─────────────────────

/// `member_account` covers `account_id`.
const MEMBERS: &str = "SELECT id, archived_at IS NOT NULL, deleted_at IS NOT NULL, visibility, notify_policy,
        is_self FROM member WHERE account_id = ?1 ORDER BY id";

/// Configuration rows, bounded by the account's groups (not by history).
const GROUPS: &str = "SELECT id, kind, effective_parent_id, deleted_at IS NOT NULL, visibility
        FROM member_group WHERE account_id = ?1 ORDER BY id";

/// `group_membership` is keyed `(group_id, member_id)`; the join filters by account.
const GROUP_MEMBERS: &str = "SELECT gm.group_id, gm.member_id FROM group_membership gm
        JOIN member_group g ON g.id = gm.group_id WHERE g.account_id = ?1 AND gm.is_present
        ORDER BY gm.group_id, gm.member_id";

const STATES: &str = "SELECT id, deleted_at IS NOT NULL FROM custom_state WHERE account_id = ?1 ORDER BY id";

/// Keyed `(account_id, device_id, key)`: one account's own preferences.
const PREFS: &str = "SELECT key, value, hlc FROM pref WHERE account_id = ?1 AND device_id = '' ORDER BY key";

/// The same rows as `PREFS`'s `chat_exclude:` keys: `':'` is followed by `';'` in byte order, so the
/// range is exactly the prefix, served by the primary key `(account_id, device_id, key)`.
const HAS_EXCLUSIONS: &str = "SELECT EXISTS (SELECT 1 FROM pref WHERE account_id = ?1 AND device_id = ''
        AND key >= 'chat_exclude:' AND key < 'chat_exclude;')";

/// Each hop is a primary-key lookup. UNION visits each channel once, even in a cycle.
const SHARED_WRITE_TARGET: &str = "WITH RECURSIVE chain(id, kind, parent_message_id) AS (
    SELECT c.id, coalesce(c.kind, 'text'), c.parent_message_id
    FROM channel c JOIN space s ON s.id = c.space_id
    WHERE c.id = ?3 AND s.id = ?2 AND s.deleted_at IS NULL
      AND c.deleted_at IS NULL AND c.archived_at IS NULL
      AND EXISTS (SELECT 1 FROM scope_access WHERE account_id = ?1 AND scope = 'space:' || ?2)
    UNION
    SELECT c.id, coalesce(c.kind, 'text'), c.parent_message_id
    FROM chain JOIN message m ON m.id = chain.parent_message_id AND m.deleted_at IS NULL JOIN channel c ON c.id = m.channel_id
    WHERE chain.kind = 'thread' AND c.space_id = ?2 AND c.deleted_at IS NULL AND c.archived_at IS NULL
) SELECT NOT EXISTS (SELECT 1 FROM channel WHERE id = ?3)
     OR EXISTS (SELECT 1 FROM chain WHERE kind <> 'thread')";

/// The account's own spaces come from `scope_access` (primary key `(account_id, scope)`).
const CHANNELS: &str = "SELECT c.id, c.kind, s.kind, c.member_ids, c.parent_message_id,
        c.archived_at IS NOT NULL, c.deleted_at IS NOT NULL, c.space_id
        FROM channel c JOIN space s ON s.id = c.space_id
        WHERE s.deleted_at IS NULL
          AND EXISTS (SELECT 1 FROM scope_access sa WHERE sa.account_id = ?1 AND sa.scope = 'space:' || s.id)
        ORDER BY c.id";

/// A primary-key lookup, never a scan. Soft-deleted parents (`deleted_at IS NOT NULL`) close
/// the thread like a purged parent until restored (D-273, D3 r7 Group F / Astra 9).
const THREAD_PARENT: &str = "SELECT m.channel_id FROM message m JOIN channel c ON c.id = m.channel_id
        WHERE m.id = ?1 AND m.deleted_at IS NULL AND c.space_id = ?2";

/// `fi_account_end` / `fi_account_time` cover these rows.
const LEGACY_FRONT: &str = "SELECT subject_type, subject_id, level, is_primary FROM front_interval
        WHERE account_id = ?1 AND start_at <= ?2 AND (end_at IS NULL OR end_at > ?2) ORDER BY position";

/// `op_scope_seq` covers `(scope, seq)`; this asks whether any front op is later than `at`.
const FRONT_LATER: &str = "SELECT max(coalesce(occurred_at, device_at)) FROM op
        WHERE scope = ?1 AND status = 'applied'
          AND kind IN ('front.define','front.layer','front.change','front.switch','front.add',
                       'front.remove','front.update','front.retract','front.amend')
          AND coalesce(occurred_at, device_at) > ?2";

/// Every statement the loader runs, for the plan test.
pub const STATEMENTS: &[(&str, &str)] = &[
    ("members", MEMBERS),
    ("groups", GROUPS),
    ("group members", GROUP_MEMBERS),
    ("states", STATES),
    ("prefs", PREFS),
    ("has exclusions", HAS_EXCLUSIONS),
    ("shared write target", SHARED_WRITE_TARGET),
    ("channels", CHANNELS),
    ("thread parent", THREAD_PARENT),
    ("legacy front", LEGACY_FRONT),
    ("front later", FRONT_LATER),
];
