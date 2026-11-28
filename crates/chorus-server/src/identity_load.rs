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

/// Resolve one account's chat policy at `at`: THE answer to "what is this account's chat policy
/// here" (D-443) for the write path, notification fan-out and the delivery worker alike.
/// Server consumers receive the stage 4 decision without having to interpret missing chats or
/// empty member lists.
///
/// Most chats are answered without a resolve ([`chat_policy_after`]): a shared space for an
/// account without a `chat_exclude:` row on this chain. The rest (a DM, or an account with an
/// exclusion row on the chain, even a cleared one) pay a cold load and resolve until
/// `identity_cache` (§3.3) exists: 3.7–3.8 ms on §13's world (`tests/identity_cost.rs`, release),
/// against SPEC §9's 0.5 ms for a whole ingested op. A fan-out pays it once per such recipient of a
/// message (outside a DM only for recipients it notifies; the worst case is that cost × those
/// recipients); the delivery worker once per chat notification it delivers; a write once when it
/// needs the speaker rule.
pub fn chat_policy(conn: &Connection, account: &str, at: i64, channel: &str) -> anyhow::Result<access::ChatPolicy> {
    chat_policy_after(conn, account, at, channel, &crate::ancestry::walk(conn, channel)?)
}

/// [`chat_policy`] with `channel`'s ancestry already walked: a fan-out walks it once per op and
/// judges every recipient's policy against the same outcome (D3 r9).
///
/// A chain that does not reach its root is closed. In a shared (or any non-DM, non-internal)
/// space, an account without a `chat_exclude:` row on one of the walk's hops is answered from the
/// walk, one primary-key read of the space and one range read of its `chat_exclude:` rows,
/// without loading or resolving anything (D3 r10; it was the
/// write path's own shortcut, now the one copy; since the D3 merge exclusions off the chain no
/// longer turn it off). That answer is exactly the full resolve's
/// (`fanout_agreement::the_chat_policy_shortcut_equals_the_full_resolve` checks it on generated
/// worlds), because there stage 4 reads nothing the resolve computes:
///
/// - D-098's speaker limit and kept set exist only in a DM space (`limits` needs a DM or internal
///   space, `speaker_limited` a DM), so `Kept::Members` and `Speakers::Members` cannot arise.
/// - With no `chat_exclude:` row on the chain, the exclusion map has no key stage 4 reads here
///   (it reads only the channel's and its thread parents' keys, the walk's hops), so no exclusion
///   hides the chat or narrows its speakers (`Speakers::Except`, the malformed nested thread rule).
/// - A malformed `member_ids` is ignored in a shared space on the server (`Membership::Server`),
///   and a walked chain stays in one space, so no hop is indeterminate for it.
/// - What is left is whether the chat could be read at all: a hop archived or deleted, the space
///   deleted or missing, or not in the account's `scope_access` (the loader would not load the
///   chat): closed. Anything else: open.
pub fn chat_policy_after(
    conn: &Connection,
    account: &str,
    at: i64,
    channel: &str,
    walk: &crate::ancestry::WalkOutcome,
) -> anyhow::Result<access::ChatPolicy> {
    policy(conn, account, at, channel, walk, true)
}

/// [`chat_policy`] without its shortcut: always a cold load and resolve once the chain reaches its
/// root. Public only so the tests can compare the shortcut with it; nothing else calls it.
#[doc(hidden)]
pub fn resolved(conn: &Connection, account: &str, at: i64, channel: &str) -> anyhow::Result<access::ChatPolicy> {
    policy(conn, account, at, channel, &crate::ancestry::walk(conn, channel)?, false)
}

fn policy(
    conn: &Connection,
    account: &str,
    at: i64,
    channel: &str,
    walk: &crate::ancestry::WalkOutcome,
    shortcut: bool,
) -> anyhow::Result<access::ChatPolicy> {
    let crate::ancestry::WalkOutcome::Root { space_id, hops } = walk else {
        return Ok(CLOSED);
    };
    if !shortcut {
        return resolve_policy(conn, account, at, channel);
    }
    let space: Option<(Option<String>, bool)> = conn
        .prepare_cached(SPACE_FOR_POLICY)?
        .query_row(params![account, space_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    // a space that is not projected has no chats to load: the full resolve finds none either
    let Some((kind, readable)) = space else { return Ok(CLOSED) };
    let shared = !matches!(kind.as_deref(), None | Some("internal" | "dm"));
    if shared && !exclusion_on_chain(conn, account, hops, &mut None)? {
        let open = readable && !hops.iter().any(|h| h.channel.archived || h.channel.deleted);
        return Ok(if open {
            access::ChatPolicy { kept: access::Kept::Open, speakers: access::Speakers::Open }
        } else {
            CLOSED
        });
    }
    resolve_policy(conn, account, at, channel)
}

/// Stage 4's read answer for one account (`identity::access::chat`'s `visible`, what the
/// reference's G7 asks for `find`; D-188 enforces it in current-front search), resolved at most
/// once per reader and asked per chat. Search keeps its own D-098 rule and asks this on top, so it
/// only ever narrows (1a review r3: search returned results stage 4 hides, a leak).
pub struct ChatReader {
    account: String,
    at: i64,
    /// The account's `chat_exclude:` channels, read once (one range read of `pref`).
    excluded: Option<std::collections::HashSet<String>>,
    resolved: Option<(Loaded, chorus_core::identity::Resolution)>,
}

impl ChatReader {
    pub fn new(account: &str, at: i64) -> Self {
        Self { account: account.to_string(), at, excluded: None, resolved: None }
    }

    /// Stage 4 for `channel`, whose `Root` walk the caller already has (`hops`). `None` when no
    /// `chat_exclude:` row of the account lies on the chain: then stage 4 reads nothing an
    /// exclusion changes, and the caller's own rules (liveness, and D-098's kept chats from the
    /// recorded front in `search_view`) stand. Otherwise `Some(visible)`, after at most one load
    /// and resolve per reader, so search pays the resolve only for an excluded chat (SPEC §9).
    pub fn visible(
        &mut self,
        conn: &Connection,
        channel: &str,
        hops: &[crate::ancestry::ChainStep],
    ) -> anyhow::Result<Option<bool>> {
        if !exclusion_on_chain(conn, &self.account, hops, &mut self.excluded)? {
            return Ok(None);
        }
        self.resolved_visible(conn, channel).map(Some)
    }

    fn resolved_visible(&mut self, conn: &Connection, channel: &str) -> anyhow::Result<bool> {
        if self.resolved.is_none() {
            let loaded = load(conn, &self.account, self.at)?;
            let moment = chorus_core::identity::Moment { at: self.at, presence: &loaded.presence, reader: None };
            let resolution = chorus_core::identity::resolve(&loaded.config, &moment);
            self.resolved = Some((loaded, resolution));
        }
        let (loaded, resolution) = self.resolved.as_ref().expect("resolved above");
        Ok(access::chat(&loaded.config, resolution.counted.value(), &loaded.chats, channel, None).visible)
    }
}

/// Stage 4 through a cold load and resolve.
fn resolve_policy(conn: &Connection, account: &str, at: i64, channel: &str) -> anyhow::Result<access::ChatPolicy> {
    let loaded = load(conn, account, at)?;
    let moment = chorus_core::identity::Moment { at, presence: &loaded.presence, reader: None };
    let resolution = chorus_core::identity::resolve(&loaded.config, &moment);
    Ok(access::server_chat_policy(&loaded.config, resolution.counted.value(), &loaded.chats, channel))
}

const CLOSED: access::ChatPolicy =
    access::ChatPolicy { kept: access::Kept::Closed, speakers: access::Speakers::Closed };

thread_local! {
    static LOADS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many times [`load`] ran on this thread. The write-path and fan-out tests pin which paths
/// pay a cold resolve (D3 r3 finding 2, D3 r10); nothing else reads it.
#[doc(hidden)]
pub fn loads_on_this_thread() -> u64 {
    LOADS.with(std::cell::Cell::get)
}

/// Whether `account` has a `chat_exclude:` row (cleared ones included: a row with a null value
/// still counts, which only makes a caller resolve when it need not) on one of a `Root` walk's
/// hops. Stage 4 reads `chat_exclude:<ch>` only for the channel and its thread parent channels,
/// which for a `Root` walk are exactly its hops, so a row anywhere else changes no answer here
/// (D3 merge, review finding 4b; before, any row of the account turned the shortcut off). One range
/// read of `pref`'s primary key, over the exact keys the loader turns into
/// `Config.prefs.chat_exclude` (an account has few), matched against the hops in memory.
///
/// **The one answer** to that question for both callers (1a review r4 medium): the fan-out shortcut
/// (`policy`) and search's `ChatReader` ask this, so which ancestors count cannot drift between
/// them. `cache` keeps search's per-request read (the same set is asked per chat); the fan-out
/// passes a fresh `None`, as it asks once per op.
fn exclusion_on_chain(
    conn: &Connection,
    account: &str,
    hops: &[crate::ancestry::ChainStep],
    cache: &mut Option<std::collections::HashSet<String>>,
) -> anyhow::Result<bool> {
    if cache.is_none() {
        let mut st = conn.prepare_cached(EXCLUDED_CHANNELS)?;
        *cache = Some(st.query_map(params![account], |r| r.get::<_, String>(0))?.collect::<Result<_, _>>()?);
    }
    Ok(cache.as_ref().is_some_and(|set| hops.iter().any(|h| set.contains(&h.channel.id))))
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
        let mut st = conn.prepare_cached(CHANNELS.as_str())?;
        let mut rows = st.query(params![account])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let kind: Option<String> = row.get(1)?;
            let space: Option<String> = row.get(2)?;
            let listed = match row.get::<_, Option<String>>(3)? {
                None => Ok(Vec::new()),
                Some(raw) => listed(&raw),
            };
            let chat = chat(id.clone(), kind, space, listed, row.get(4)?, row.get(5)?, row.get(6)?);
            chats.insert(id, chat);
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

/// One chat row of [`crate::ancestry::ACCOUNT_CHATS`] as the core resolver reads it; the thread
/// parent channel (one hop) is resolved by that statement, inside the ancestry module (D-443).
fn chat(
    id: String,
    kind: Option<String>,
    space: Option<String>,
    listed: Result<Vec<String>, Malformed>,
    parent: Option<String>,
    archived: bool,
    deleted: bool,
) -> Chat {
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
        archived,
        deleted,
    }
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

/// The channels of `PREFS`'s `chat_exclude:` keys (the key after its 13-character prefix): `':'` is
/// followed by `';'` in byte order, so the range is exactly the prefix, served by the primary key
/// `(account_id, device_id, key)`.
const EXCLUDED_CHANNELS: &str = "SELECT substr(key, 14) FROM pref WHERE account_id = ?1 AND device_id = ''
        AND key >= 'chat_exclude:' AND key < 'chat_exclude;'";

/// A walked chain's space for [`chat_policy_after`]: its kind, and whether the loader would load
/// its chats for `?1` (live, and in the account's `scope_access`, as [`CHANNELS`] reads them).
/// Primary-key lookups on `space` and `scope_access`.
const SPACE_FOR_POLICY: &str = "SELECT s.kind, s.deleted_at IS NULL
        AND EXISTS (SELECT 1 FROM scope_access WHERE account_id = ?1 AND scope = 'space:' || s.id)
        FROM space s WHERE s.id = ?2";

/// The account's own spaces come from `scope_access` (primary key `(account_id, scope)`); each
/// thread's parent channel is one primary-key hop, resolved in the ancestry module (D-443). The
/// statement is built once (it names the message-channel choke point) and cached.
static CHANNELS: std::sync::LazyLock<String> = std::sync::LazyLock::new(crate::ancestry::account_chats);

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
pub fn statements() -> Vec<(&'static str, String)> {
    vec![
        ("members", MEMBERS.to_string()),
        ("groups", GROUPS.to_string()),
        ("group members", GROUP_MEMBERS.to_string()),
        ("states", STATES.to_string()),
        ("prefs", PREFS.to_string()),
        ("excluded channels", EXCLUDED_CHANNELS.to_string()),
        ("space for policy", SPACE_FOR_POLICY.to_string()),
        ("channels", CHANNELS.clone()),
        ("legacy front", LEGACY_FRONT.to_string()),
        ("front later", FRONT_LATER.to_string()),
    ]
}
