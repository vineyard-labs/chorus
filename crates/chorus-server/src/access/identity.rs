//! Read-only assembly of the identity resolver's inputs from today's tables.
//!
//! `docs/IDENTITY.md` §1.2 says a device builds `Config` from its replica projection and the server
//! builds it from SQL rows. This is the server half for the first slice (`chorus_core::identity`,
//! I1). The loader itself writes nothing — call it with a read guard (`db.read(class)`): the cache
//! entries it fills live in this process (`Caches`), and the persisted side of the cache is the
//! `identity_cache` table (migration 0039) plus `server_meta.generation`, which the projector and
//! `db::migrate` write, never a reader.
//!
//! # Which table and column each input comes from
//!
//! | Input | Source |
//! | --- | --- |
//! | `Config.account_id` | the caller's account |
//! | `Config.time_rules` | `system.time_rules`, decoded through `identity::condition::from_fields` (R2b) |
//! | `Config.limit` | `pref` key `identity.limit`, device `''`; clamped 1..=32, else 8 |
//! | `Config.members[].archived` / `.deleted` | `member.archived_at` / `member.deleted_at` (not null) |
//! | `Config.members[].is_self` | `member.is_self` |
//! | `Config.members[].visibility` | `member.visibility` (the v1 `Audience`, as stored) |
//! | `Config.members[].notify_policy` | `member.notify_policy` |
//! | `Config.members[].composition` | none today (blend compositions are I5); empty |
//! | `Config.groups[]` | `member_group`: `kind`, `effective_parent_id`, `deleted_at`, `visibility` |
//! | `Config.groups[].members` | `group_membership` rows with `is_present`, by member id |
//! | `Config.states[]` | `custom_state`: `id`, `deleted_at` (I1 never reads states) |
//! | `Config.types` | `relationship_type` (R2a2): the stored columns under the projection's field names, effects four-state (D-537), read by core's `type_from_fields` exactly as `device_config` reads the projection |
//! | `Config.relations` | `relationship` with its provenance columns (`created_seq`, `created_hlc`, `link_hlc`, `link_op_id`, `explicit_ends`, `explicit_deleted`, migration 0044), `ends` as last written and `migration_source`, read by core's `relation_from_fields`: deletion through `RelationshipProvenance::row_deleted`, ends through `link_ends` (R2a2), and whose switches its effects are from those two (§3.6, S1a). Every reader that keeps a cheaper legacy answer asks [`uses_legacy_fast_path`] first |
//! | `Config.prefs.member_subsystem` | `pref` keys `member_subsystem:<member>`, device `''`: the value, `pref.hlc` (the winning clock) and `pref.op_id` (§3.6's tie-break, migration 0044) |
//! | `Config.prefs.hide_private` | `pref` key `chat.hide_private`: `false` turns it off, anything else leaves it on (§9.6) |
//! | `Config.prefs.fronting_layers` | `pref` key `identity.fronting_layers`, device `''`: the layer ids (D-260); absent means Fronting and Co-conscious |
//! | `Config.prefs.chat_exclude` | `pref` keys `chat_exclude:<channel>` (§5.7; I1 never applies them) |
//! | `Config.lineage` | `remap`, `remap_entry`, `remap_member` (migration 0042) through `remap::load` → `lineage::from_rows` (I3a/I3f) |
//! | `.layer_follow`, `.locks`, `.held` | none today: empty (I2/I6) |
//! | `Moment.presence` | a configured account: `front_system_cache` through `fronts::current_readonly`, refolded up to `at` from the account's front ops when any came later; a legacy account: `front_interval` rows live at `at`, as `System::legacy` |
//! | `Chats` | `channel` of the spaces in the account's `scope_access`: `kind`, `space.kind`, `member_ids` exactly as stored, `parent_message_id` resolved to the parent message's channel, `archived_at`, `deleted_at` |
//!
//! # The pref's op id
//!
//! `pref` keeps the winning value, its `hlc` and, since migration 0044, the winning op's id, which
//! §3.6's equal-clock tie-break compares against the stable bridge's link control. A row written
//! before 0044 has no id; the loader supplies the empty id for it, which loses to any id, exactly
//! as `device_config` reads a pref without one.
//!
//! # Cost
//!
//! Every statement is a lookup or a bounded read, never a scan of a table that grows with history:
//! members, groups, states and chats are per-account configuration rows; `message` is read by its
//! primary key for a thread's parent; `op` is read once, scoped to the account and served by
//! `op_scope_seq`, and only when a past time is asked for. [`STATEMENTS`] carries every statement so
//! the tests can print each plan.

use std::collections::BTreeMap;
use std::rc::Rc;

use chorus_core::front::SubjectType;
use chorus_core::front_projection::Current;
use chorus_core::front_system::{Presence, System};
use chorus_core::hlc::Hlc;
use chorus_core::identity::access::{self, ChannelKind, Chat, Malformed, SpaceKind};
use chorus_core::identity::{Config, DEFAULT_LIMIT, Group, GroupKind, Member, Prefs, State};
use chorus_core::op::Op;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use sha2::{Digest, Sha256};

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
/// account without a `chat_exclude:` row on this chain, or a DM that lists none of its members.
/// The rest (a DM with a D-098 list naming one of ours, or an account with an exclusion row on the
/// chain, even a cleared one) pay one cold load and resolve, which the cache of §4.3/D-448 then
/// answers from: 3.7–3.8 ms on §13's world for that first answer (`tests/identity_cost.rs`,
/// release), against SPEC §9's 0.5 ms for a whole ingested op. A fan-out pays it once per such
/// recipient of a message (outside a DM only for recipients it notifies; the worst case is that
/// cost × those recipients); the delivery worker once per chat notification it delivers; a write
/// once when it needs the speaker rule.
pub fn policy(conn: &Connection, account: &str, channel: &str, now: i64) -> anyhow::Result<access::ChatPolicy> {
    policy_walked(conn, account, channel, &crate::access::chain::walk(conn, channel)?, now)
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
///
/// **4c (slice 0, ACCESS.md §4.3).** A DM (`space.kind = 'dm'` strictly; `NULL` is
/// `SpaceKind::Internal`, never a DM) whose every hop is well formed and lists none of the account's
/// members has no D-098 speaker limit to apply — the same line answers it exactly. A list naming any
/// `member` row, archived or deleted included, keeps the limit (`Kept::Members`/`Speakers::Members`),
/// a malformed one is indeterminate (closed), and an exclusion on the chain narrows the speakers
/// (`Speakers::Except`), so none of them shortcuts.
pub fn policy_walked(
    conn: &Connection,
    account: &str,
    channel: &str,
    walk: &crate::access::chain::WalkOutcome,
    now: i64,
) -> anyhow::Result<access::ChatPolicy> {
    policy_on(conn, account, now, channel, walk, true)
}

/// [`chat_policy`] without its shortcut: always a cold load and resolve once the chain reaches its
/// root. Public only so the tests can compare the shortcut with it; nothing else calls it.
#[doc(hidden)]
pub fn resolved(conn: &Connection, account: &str, at: i64, channel: &str) -> anyhow::Result<access::ChatPolicy> {
    policy_on(conn, account, at, channel, &crate::access::chain::walk(conn, channel)?, false)
}

fn policy_on(
    conn: &Connection,
    account: &str,
    at: i64,
    channel: &str,
    walk: &crate::access::chain::WalkOutcome,
    shortcut: bool,
) -> anyhow::Result<access::ChatPolicy> {
    let crate::access::chain::WalkOutcome::Root { space_id, hops } = walk else {
        return Ok(CLOSED);
    };
    if !shortcut {
        return resolve_policy(conn, account, at, channel);
    }
    let space: Option<(Option<String>, bool, i64, String)> = conn
        .prepare_cached(SPACE_FOR_POLICY)?
        .query_row(params![account, space_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .optional()?;
    // a space that is not projected has no chats to load: the full resolve finds none either
    let Some((kind, readable, chats_seq, chats_op_id)) = space else { return Ok(CLOSED) };
    // a space the loader would not load is closed, exactly as the full resolve answers it
    if !readable {
        return Ok(CLOSED);
    }
    let readable_space = ReadableSpace;
    let shared = !matches!(kind.as_deref(), None | Some("internal" | "dm"));
    if shared && !exclusion_on_chain(conn, account, hops, &mut None)? {
        return Ok(shortcut_answer(readable, hops));
    }
    // 4c (ACCESS.md §4.3, slice 0): a DM whose every hop lists none of our members has no D-098
    // speaker limit to apply, and no exclusion on this chain, so the shared line above answers it
    // exactly. `kind` must be `"dm"` strictly: NULL is `SpaceKind::Internal`, never a DM.
    if kind.as_deref() == Some("dm")
        && !exclusion_on_chain(conn, account, hops, &mut None)?
        && dm_lists_none_of_ours(conn, account, hops)?
    {
        return Ok(shortcut_answer(readable, hops));
    }
    answer(conn, account, at, channel, space_id, chats_seq, &chats_op_id, readable_space)
}

/// The answer 4b and 4c agree on: open when the space is readable and no hop is archived or
/// deleted, closed otherwise.
fn shortcut_answer(readable: bool, hops: &[crate::access::chain::ChainStep]) -> access::ChatPolicy {
    let open = readable && !hops.iter().any(|h| h.channel.archived || h.channel.deleted);
    if open { OPEN } else { CLOSED }
}

/// Whether every hop of a `Root` walk's `member_ids` is well formed and names none of `account`'s
/// members. SQL `NULL` is the empty list (unlisted); JSON `"null"`, a non-array, or an array with a
/// non-string in it is malformed and never shortcuts (UI11b: malformed membership is never an
/// unrestricted list); a list naming any `member` row — archived or deleted included, matching
/// `Config.members.contains_key` — keeps the D-098 speaker limit, so it never shortcuts.
fn dm_lists_none_of_ours(
    conn: &Connection,
    account: &str,
    hops: &[crate::access::chain::ChainStep],
) -> anyhow::Result<bool> {
    for hop in hops {
        let Some(raw) = hop.channel.member_ids.as_deref() else { continue };
        let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw) else { return Ok(false) };
        if items.iter().any(|item| item.as_str().is_none()) {
            return Ok(false);
        }
        if items.is_empty() {
            continue;
        }
        let named: bool = conn.prepare_cached(MEMBER_NAMED)?.query_row(params![account, raw], |r| r.get(0))?;
        if named {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Stage 4's read answer for one account (`identity::access::chat`'s `visible`, what the
/// reference's G7 asks for `find`; D-188 enforces it in current-front search), resolved at most
/// once per reader and asked per chat. Search keeps its own D-098 rule and asks this on top, so it
/// only ever narrows (1a review r3: search returned results stage 4 hides, a leak).
///
/// Its stages 1–3 come from the identity cache ([`identity`], ACCESS.md §4.3) and its chats from the
/// same cache, one space at a time, so a request pays a few key reads once the thread is warm, not
/// a cold load per `CurrentView` (I3f r2 finding 6).
pub struct ChatReader {
    account: String,
    at: i64,
    /// [`uses_legacy_fast_path`] for this account at `at`, asked once.
    fast_path: Option<bool>,
    identity: Option<(Rc<Config>, Rc<chorus_core::identity::Resolution>)>,
    /// Stage 4's chats per space (`None`: a space the loader would not load for this account).
    chats: std::collections::HashMap<String, Option<Rc<access::Chats>>>,
}

impl ChatReader {
    pub fn new(account: &str, at: i64) -> Self {
        Self {
            account: account.to_string(),
            at,
            fast_path: None,
            identity: None,
            chats: std::collections::HashMap::new(),
        }
    }

    /// [`uses_legacy_fast_path`] for this reader's account and time, from its warm identity.
    fn fast_path(&mut self, conn: &Connection) -> anyhow::Result<bool> {
        if let Some(fast) = self.fast_path {
            return Ok(fast);
        }
        let fast = uses_legacy_fast_path(conn, &self.account, self.at)?;
        self.fast_path = Some(fast);
        Ok(fast)
    }

    fn identity(&mut self, conn: &Connection) -> anyhow::Result<(Rc<Config>, Rc<chorus_core::identity::Resolution>)> {
        if self.identity.is_none() {
            self.identity = Some(identity(conn, &self.account, self.at)?);
        }
        Ok(self.identity.clone().expect("resolved above"))
    }

    /// Stage 4 for `channel`, whose `Root` walk in `space_id` the caller already has (`hops`).
    /// `None` on the legacy fast path ([`uses_legacy_fast_path`]: no remap, no exclusion, no row
    /// beyond the plain legacy Contains link, the default fronting layers): then stage 4 reads
    /// nothing an exclusion, remap or relation changes, and the caller's own rules (liveness, and
    /// D-098's kept chats in `read::CurrentView`) stand. Otherwise `Some(visible)`.
    ///
    /// This is the only one of the reader's three paths with a shortcut: [`Self::front_and_audience_front`]
    /// and [`Self::kept_chat_rule`] always read the warm resolution, so the gate cannot drift
    /// between them (IDENTITY_STEP2 §4).
    pub fn visible(
        &mut self,
        conn: &Connection,
        channel: &str,
        space_id: &str,
        _hops: &[crate::access::chain::ChainStep],
    ) -> anyhow::Result<Option<bool>> {
        if self.fast_path(conn)? {
            return Ok(None);
        }
        Ok(Some(self.visible_without_shortcut(conn, channel, space_id)?))
    }

    /// [`Self::visible`]'s stage-4 answer without the fast-path shortcut: `access::chat` over this
    /// space's chats and the warm resolution at `self.at` (`false` for a space the loader would not
    /// load; a space holds no chat stage 4 could show). Public only so the fast-path equivalence
    /// test (`identity_fast_path`) can compare the shortcut's `None` with the full answer on a
    /// world where the fast path holds; production callers ask [`Self::visible`].
    #[doc(hidden)]
    pub fn visible_without_shortcut(
        &mut self,
        conn: &Connection,
        channel: &str,
        space_id: &str,
    ) -> anyhow::Result<bool> {
        let chats = match self.chats.get(space_id) {
            Some(chats) => chats.clone(),
            None => {
                let chats = space_chats(conn, &self.account, space_id)?;
                self.chats.insert(space_id.to_string(), chats.clone());
                chats
            }
        };
        // a space the loader would not load holds no chat stage 4 could show
        let Some(chats) = chats else { return Ok(false) };
        let (config, resolution) = self.identity(conn)?;
        Ok(access::chat(&config, resolution.counted.value(), &chats, channel, None).visible)
    }

    /// The reader's `(front, audience_front)` sets for `CurrentView`, always from the warm
    /// resolution at `self.at` (stages 1–3, [`identity`]): `front` is the account's `access` pool
    /// (fronting members read through lineage, `identity.fronting_layers` and the configured
    /// `access` selection applied), and `audience_front` holds every stored own member id whose
    /// `access::audience` intersects `counted.here`, keeping Rust (`CurrentView::audience`) and SQL
    /// (`find_message_sql`) equal to the core reference evaluator.
    ///
    /// There is no listing-only shortcut here: the raw front + co-conscious rows are not the access
    /// pool once the account selects other layers, so a shortcut made an unrelated remap (created,
    /// then reversed) change what REST and search show (I3f r3, Astra r2 finding 1).
    pub(crate) fn front_and_audience_front(
        &mut self,
        conn: &Connection,
    ) -> anyhow::Result<(std::collections::HashSet<String>, std::collections::HashSet<String>)> {
        let account = self.account.clone();
        let (config, resolution) = self.identity(conn)?;
        let counted = resolution.counted.value();
        let here: std::collections::HashSet<String> = counted.here.iter().map(|e| e.member.clone()).collect();
        let front: std::collections::HashSet<String> = counted
            .present
            .get(&account)
            .and_then(|purposes| purposes.get("access"))
            .map(|pool| pool.iter().map(|e| e.member.clone()).collect())
            .unwrap_or_else(|| here.clone());
        let mut audience_front = std::collections::HashSet::new();
        for id in config.members.keys() {
            let ok = match access::audience(&config, counted, Some(std::slice::from_ref(id))) {
                access::Readers::Any => true,
                access::Readers::Only(readers) => readers.iter().any(|r| here.contains(r)),
            };
            if ok {
                audience_front.insert(id.clone());
            }
        }
        Ok((front, audience_front))
    }

    /// The D-097/D-098 kept-chat rule for `CurrentView` (archived REST channels included) on one
    /// hop `channel` with its well-formed `listed`: core's one predicate, `access::kept_open`, with
    /// the reader's `front`, whether or not the account has remaps (I3f r2 finding 7). A chat that
    /// can keep nothing (`access::may_keep`) is answered without resolving anyone.
    pub(crate) fn kept_chat_rule(
        &mut self,
        conn: &Connection,
        channel: &str,
        kind: &str,
        space_kind: &str,
        listed: &[String],
        front: &std::collections::HashSet<String>,
    ) -> anyhow::Result<bool> {
        let (kind, space) = (channel_kind(Some(kind)), space_kind_of(Some(space_kind)));
        if !access::may_keep(space, kind, listed) {
            return Ok(true);
        }
        let (config, resolution) = self.identity(conn)?;
        Ok(access::kept_open(&config, resolution.counted.value(), channel, space, kind, listed, |m| front.contains(m)))
    }
}

/// THE server answer to "may a listing shortcut answer for `account` at `at`" (IDENTITY_STEP2 §3
/// and §4, R2a2, D-443): core's positive predicate `identity::legacy_fast_path` over the account's
/// warm `Config` ([`identity`]). `ChatReader`, the purpose pools ([`present_pool`]) and every other
/// server reader that keeps a cheaper legacy answer ask this, and nothing else; the fan-out's 4b/4c
/// ([`policy_walked`]) are exact for every account and ask nothing.
pub fn uses_legacy_fast_path(conn: &Connection, account: &str, at: i64) -> anyhow::Result<bool> {
    let (config, resolution) = identity(conn, account, at)?;
    Ok(chorus_core::identity::legacy_fast_path(&config, resolution.presence.value(), at))
}

/// One D-085 purpose pool as [`present_pool`] answers it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PurposePool {
    /// The legacy fast path holds: the caller's own reading (the channel front's pool through
    /// `fronts::purpose_members`, or the legacy front tables, as recorded ids it reads through
    /// lineage once) is exact.
    Legacy,
    /// Stage 3's `present[front][purpose]` (IDENTITY §2): already read through lineage and widened by
    /// `present` edges, in pool order. A caller never reads these ids through lineage again (a swap
    /// would map back, I3f r2).
    Current(Vec<chorus_core::identity::expand::Entry>),
}

/// The channel's selected front for every current purpose pool.
fn selected_front(conn: &Connection, account: &str, channel: &str) -> anyhow::Result<String> {
    Ok(if crate::fronts::current_readonly(conn, account)?.is_some() {
        crate::fronts::channel_front(conn, account, channel)?
    } else {
        account.to_string()
    })
}

/// Current ids, using the same counted pool and layer preference as the composer.
pub fn current_authorship(
    conn: &Connection,
    account: &str,
    channel: &str,
    at: i64,
) -> anyhow::Result<chorus_core::speaker::SpeakerContext> {
    let (_, resolution) = identity(conn, account, at)?;
    let front = selected_front(conn, account, channel)?;
    Ok(chorus_core::speaker::counted_authorship(resolution.counted.value(), &front))
}

/// THE server answer to "who is in `account`'s `purpose` pool for `channel` at `at`" (D-085,
/// IDENTITY §2 and §5.8, R2a2, D-443): `@front` mentions and chat alerts ask it. REST authors use
/// [`current_authorship`]. On the legacy fast path ([`uses_legacy_fast_path`]) the caller keeps its legacy reading;
/// otherwise the pool of the channel's selected front (`authorship_front:<channel>`, Body when
/// unset; Body for an unconfigured account) from the resolution at `at`. A front that is missing or
/// deleted reaches nobody.
pub fn present_pool(
    conn: &Connection,
    account: &str,
    channel: &str,
    purpose: &str,
    at: i64,
) -> anyhow::Result<PurposePool> {
    if uses_legacy_fast_path(conn, account, at)? {
        return Ok(PurposePool::Legacy);
    }
    Ok(PurposePool::Current(present_pool_current(conn, account, channel, purpose, at)?))
}

/// [`present_pool`]'s stage-3 answer (`Current`) without the fast-path decision: the pool of the
/// channel's selected front (`authorship_front:<channel>`, Body when unset or when the account is
/// unconfigured) from the warm resolution at `at`; a front that is missing or deleted reaches
/// nobody. Public only so the fast-path equivalence test (`identity_fast_path`) can compare this
/// arm with the legacy reading on a world where the fast path holds; production callers ask
/// [`present_pool`].
#[doc(hidden)]
pub fn present_pool_current(
    conn: &Connection,
    account: &str,
    channel: &str,
    purpose: &str,
    at: i64,
) -> anyhow::Result<Vec<chorus_core::identity::expand::Entry>> {
    let (_, resolution) = identity(conn, account, at)?;
    // an unconfigured account has Body alone (`System::legacy`), whatever a stray channel front says,
    // exactly as its legacy readers ignore it
    let front = selected_front(conn, account, channel)?;
    let counted = resolution.counted.value();
    let deleted = resolution.presence.value().fronts.get(&front).is_some_and(|f| f.deleted);
    Ok(if deleted {
        Vec::new()
    } else {
        counted.present.get(&front).and_then(|p| p.get(purpose)).cloned().unwrap_or_default()
    })
}

/// THE server answer to "what are this account's remaps" (IDENTITY §4.4, D-443): its `Lineage`,
/// empty for an account with no remap row (one indexed lookup). Otherwise from this thread's cache,
/// keyed on the account's config revision, which every remap op bumps (`Touch::Config`): one load
/// per revision per thread, never one per message or per recipient (I3f r2 finding 6).
///
/// Inside [`lineage_scope`] (one notification decision) an account's handle is read once and
/// reused, so a mention of many members asks SQL once, not once per target (I3f r3, Astra r2 6).
pub fn lineage(conn: &Connection, account: &str) -> anyhow::Result<Rc<chorus_core::identity::lineage::Lineage>> {
    if let Some(held) = LINEAGE_SCOPE.with(|s| s.borrow().as_ref().and_then(|m| m.get(account).cloned())) {
        return Ok(held);
    }
    let lineage = lineage_unscoped(conn, account)?;
    LINEAGE_SCOPE.with(|s| {
        if let Some(m) = s.borrow_mut().as_mut() {
            m.insert(account.to_string(), lineage.clone());
        }
    });
    Ok(lineage)
}

/// Runs `f` with request-local lineage handles: every [`lineage`] inside reads an account once.
/// Only for work that writes no remap row while it runs (`activity::on_op`, `process_due`); a
/// nested scope joins the outer one.
pub(crate) fn lineage_scope<R>(f: impl FnOnce() -> R) -> R {
    if LINEAGE_SCOPE.with(|s| s.borrow().is_some()) {
        return f();
    }
    struct End;
    impl Drop for End {
        fn drop(&mut self) {
            LINEAGE_SCOPE.with(|s| *s.borrow_mut() = None);
        }
    }
    LINEAGE_SCOPE.with(|s| *s.borrow_mut() = Some(std::collections::HashMap::new()));
    let _end = End;
    f()
}

fn lineage_unscoped(conn: &Connection, account: &str) -> anyhow::Result<Rc<chorus_core::identity::lineage::Lineage>> {
    LINEAGE_PROBES.with(|n| n.set(n.get() + 1));
    if !crate::remap::has_any(conn, account)? {
        return Ok(Rc::new(chorus_core::identity::lineage::Lineage::default()));
    }
    let (generation, config_seq, config_op_id, _, _) = identity_row(conn, account)?;
    let load = || -> anyhow::Result<Rc<chorus_core::identity::lineage::Lineage>> {
        LINEAGE_LOADS.with(|n| n.set(n.get() + 1));
        Ok(Rc::new(crate::remap::load(conn, account)?))
    };
    // no generation token: no key an op could invalidate (as `answer`), so never cached
    if generation.is_empty() {
        return load();
    }
    let cached = CACHES.with(|c| {
        let mut c = c.borrow_mut();
        let i = c.lineages.iter().position(|e| e.same_config(&generation, account, config_seq, &config_op_id))?;
        let lineage = c.lineages[i].lineage.clone();
        promote(&mut c.lineages, i);
        Some(lineage)
    });
    if let Some(lineage) = cached {
        return Ok(lineage);
    }
    let lineage = load()?;
    if filling() {
        CACHES.with(|c| {
            let mut c = c.borrow_mut();
            c.lineages.insert(
                0,
                LineageEntry {
                    generation,
                    account: account.to_string(),
                    config_seq,
                    config_op_id,
                    lineage: lineage.clone(),
                },
            );
            cap_revisions(&mut c.lineages, IDENTITY_REVISIONS, |e| (&e.generation, &e.account));
            c.lineages.truncate(IDENTITY_LRU);
        });
    }
    Ok(lineage)
}

/// THE server choke point for resolving recorded member ids under `Reading::Current` at `at`
/// (IDENTITY §4.4, D-443).
pub fn resolve_current(conn: &Connection, account: &str, ids: &[String], at: i64) -> anyhow::Result<Vec<String>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(chorus_core::identity::lineage::resolve_current(lineage(conn, account)?.as_ref(), ids, at))
}

/// Who a members' chat that lists `own`, members of `account`, is for now (IDENTITY §4.4, §4.5): whoever they read as,
/// or, once every one of them has ended, whoever stands in for them. Stage 4 has the same answer for who may see it
/// (core's `stand_in`, over the same members). Another account's id would read as somebody here: leave those out.
pub fn chat_heirs(conn: &Connection, account: &str, own: &[String], at: i64) -> anyhow::Result<Vec<String>> {
    let heirs = resolve_current(conn, account, own, at)?;
    let lineage = lineage(conn, account)?;
    if !heirs.is_empty() || lineage.remaps.iter().all(|r| r.maintainer.is_none()) {
        return Ok(heirs);
    }
    let (config, _) = identity(conn, account, at)?;
    let listed: Vec<&String> = own.iter().collect();
    let kept = chorus_core::identity::lineage::stand_in(&lineage, &|id| config.has_member(id), &listed, at);
    Ok(kept.into_iter().map(|(member, _)| member).collect())
}

/// "Reply as the mentioned member" for `account` (IDENTITY §4.4): core's one rule,
/// `identity::access::reply_as_mentioned`, over the warm identity's members and lineage (a unique
/// active, non-author heir the chat's `speakers` allow, or nobody). The caller checks the pref.
pub fn reply_as_mentioned(
    conn: &Connection,
    account: &str,
    speakers: &access::Speakers,
    mentioned: &[String],
    authors: &[String],
    at: i64,
) -> anyhow::Result<Option<String>> {
    let (config, _) = identity(conn, account, at)?;
    Ok(access::reply_as_mentioned(&config, speakers, mentioned, authors, at))
}

/// THE server choke point for `notify_member:<id>` (IDENTITY §4.4, D-443): checks the heir's own
/// rule for `which` (`"mentions"` | `"dms"`) first, then falls back through `lineage::ancestors`
/// (most recent ancestor first), else defaults (`"dms" => "fronting"`, others `"always"`).
pub fn member_notify_rule(
    conn: &Connection,
    account: &str,
    member: &str,
    which: &str,
    at: i64,
) -> anyhow::Result<String> {
    let read_rule = |id: &str| -> anyhow::Result<Option<String>> {
        let key = format!("notify_member:{id}");
        let raw: Option<String> =
            conn.prepare_cached(PREF_VALUE)?.query_row(params![account, key], |r| r.get(0)).optional()?;
        let val = raw.and_then(|s| serde_json::from_str::<Value>(&s).ok());
        Ok(match val.as_ref().and_then(|v| v.get(which)).and_then(Value::as_str) {
            Some(r @ ("always" | "fronting" | "never")) => Some(r.to_string()),
            _ => None,
        })
    };
    if let Some(rule) = read_rule(member)? {
        return Ok(rule);
    }
    for anc in chorus_core::identity::lineage::ancestors(lineage(conn, account)?.as_ref(), member, at) {
        if let Some(rule) = read_rule(&anc)? {
            return Ok(rule);
        }
    }
    Ok(if which == "dms" { "fronting".into() } else { "always".into() })
}

/// THE server answer to "who speaks here by default" (D-074, D-103, IDENTITY §4.4, D-443): reads
/// the account's `autoproxy:<channel>` pref (`mode` and sticky `member` or `members`), then asks
/// core's choke point with the account's lineage at `at`. The caller fills the rest of `c` (who
/// fronts, the latest authors here, who may speak). `members` mode calls
/// [`chorus_core::speaker::default_speaker_from_choices`] so core picks the first chosen speaker the
/// account may still write as through lineage before falling back (D-103), so a REST send never
/// writes every room speaker as a co-author; every other mode calls
/// [`chorus_core::speaker::default_speaker_over`]. `pool` says whether `c`'s fronting pool holds
/// recorded ids or [`present_pool`]'s current ones (never read through lineage twice). `None`: the
/// room is set to `off` with no chosen speakers, nobody by default.
pub fn default_speaker(
    conn: &Connection,
    account: &str,
    channel: &str,
    mut c: chorus_core::speaker::SpeakerContext,
    pool: chorus_core::speaker::FrontPool,
    at: i64,
) -> anyhow::Result<Option<Vec<String>>> {
    use chorus_core::speaker::Autoproxy;
    let key = format!("autoproxy:{channel}");
    let raw: Option<String> =
        conn.prepare_cached(PREF_VALUE)?.query_row(params![account, key], |r| r.get(0)).optional()?;
    let val = raw.and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or(Value::Null);
    let word = |k: &str| val.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let lineage = lineage(conn, account)?;
    let chosen = match val.get("mode").and_then(Value::as_str) {
        // core picks among the ordered choices, through lineage, before any fallback (D-103)
        Some("members") => {
            let choices: Vec<String> = val
                .get("members")
                .or_else(|| val.get("member_ids"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
            c.mode = Autoproxy::Member;
            chorus_core::speaker::default_speaker_from_choices_over(&c, &choices, lineage.as_ref(), at, pool)
        }
        mode => {
            (c.mode, c.member) = match mode {
                Some("off") => (Autoproxy::Off, None),
                Some("latch") => (Autoproxy::Latch, None),
                Some("member") => (Autoproxy::Member, word("member").or_else(|| word("member_id"))),
                _ => (Autoproxy::Front, None),
            };
            chorus_core::speaker::default_speaker_over(&c, lineage.as_ref(), at, pool)
        }
    };
    Ok((c.mode != Autoproxy::Off || !chosen.is_empty()).then_some(chosen))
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

/// The shortcut's open answer: nothing limits this chat's kept set or speakers.
const OPEN: access::ChatPolicy = access::ChatPolicy { kept: access::Kept::Open, speakers: access::Speakers::Open };

// ─── the cache (ACCESS.md §4.3, D-448) ───────────────────────────────────────────────────────────

/// How many resolved accounts one thread keeps. §13's account is a few hundred KB of `Config` plus
/// its resolved `Counted`, so this is a bounded few MB per thread and covers `fanout_50_accounts`
/// (Neon, ACCESS-0 r2 finding 7: 32 did not).
const IDENTITY_LRU: usize = 64;
/// How many spaces' `Chats` one thread keeps: a space's chats are its channels, never its history.
const CHATS_LRU: usize = 32;
/// How many accounts' front boundaries one thread keeps (one per presence revision seen).
const FRONTS_LRU: usize = 64;
/// How many stage-4 answers one thread keeps: `(identity entry, chats revision, channel)`.
const ANSWERS_LRU: usize = 128;
/// How many revisions of **one** account the identity and front caches keep: the current one and the
/// one before it (a `SAVEPOINT` may have filled during an op that then rolled back). Without this cap
/// one busy switcher fills the whole LRU with its own obsolete revisions and evicts every other
/// account on the thread.
const IDENTITY_REVISIONS: usize = 2;
const FRONT_REVISIONS: usize = 2;

/// One account's resolved stages 1–3 at one counter state, good for `[valid_from, valid_until)`.
///
/// The key is `(generation, account, config_seq, config_op_id, presence_seq, presence_op_id)`: the
/// generation is a random token per database and per rebuild/purge/restore, and each `*_op_id` is a
/// **chained** revision id ([`chained_rev`]) naming that counter's whole history, so an entry filled
/// inside a `SAVEPOINT` or a batch that later rolls back can never answer a later op (ACCESS.md
/// §4.3 "Rollback-safe cache key").
struct IdentityEntry {
    generation: String,
    account: String,
    config_seq: i64,
    config_op_id: String,
    presence_seq: i64,
    presence_op_id: String,
    valid_from: i64,
    valid_until: i64,
    config: Rc<Config>,
    resolution: Rc<chorus_core::identity::Resolution>,
    /// Stage 3's config-derived graph at this config revision: a presence-only re-resolve reuses
    /// it while the release and the timed window hold (R2a1 r3).
    graph: chorus_core::identity::GraphCache,
}

impl IdentityEntry {
    fn matches(&self, generation: &str, account: &str, key: (i64, &str, i64, &str)) -> bool {
        self.generation == generation
            && self.account == account
            && self.config_seq == key.0
            && self.config_op_id == key.1
            && self.presence_seq == key.2
            && self.presence_op_id == key.3
    }

    fn same_config(&self, generation: &str, account: &str, config_seq: i64, config_op_id: &str) -> bool {
        self.generation == generation
            && self.account == account
            && self.config_seq == config_seq
            && self.config_op_id == config_op_id
    }
}

/// One space's `Chats` at one revision of its channel rows (`space.(chats_seq, chats_op_id)`).
///
/// **Precondition (Opus, ACCESS-0 r3 finding N1):** the key carries no account, because the rows are
/// account-independent only once `SPACE_FOR_POLICY` has said this account may read the space and the
/// loader's `account_chats_in_space` has filtered `scope_access` for it. So a `Chats` row may only be
/// read or filled through a [`ReadableSpace`] proof: the readability gate in [`policy`] is the one
/// place that can make one, and it runs before any answer for this space.
struct ChatsEntry {
    generation: String,
    space_id: String,
    seq: i64,
    op_id: String,
    chats: Rc<access::Chats>,
}

/// Proof that the readability gate ([`SPACE_FOR_POLICY`]) said "readable" for this account and this
/// space in this snapshot, before anything read or filled the space's [`Chats`](access::Chats)
/// (ACCESS.md §4.3, D-443). [`policy`] is the only constructor, so a caller that skips the gate does
/// not compile rather than caching an empty chat list under a key every account shares (Opus, r3 N1).
#[derive(Clone, Copy)]
struct ReadableSpace;

/// The last applied front op or interval edge. Earlier queries bypass the current cache.
struct FrontEntry {
    generation: String,
    account: String,
    presence_seq: i64,
    presence_op_id: String,
    latest: i64,
}

/// Stage 4's answer for one channel, keyed on everything it reads: the identity entry's counters,
/// the space's chats revision and the channel itself, and good for the same
/// `[valid_from, valid_until)` as the identity entry it was computed from: a timed config row that
/// starts or ends inside that window changes the answer even when no op arrived (Neon, ACCESS-0 r2
/// finding 2).
struct AnswerEntry {
    generation: String,
    account: String,
    config_seq: i64,
    config_op_id: String,
    presence_seq: i64,
    presence_op_id: String,
    space_id: String,
    chats_seq: i64,
    chats_op_id: String,
    channel: String,
    valid_from: i64,
    valid_until: i64,
    policy: access::ChatPolicy,
}

/// One account's `Lineage` at one config revision ([`lineage`]): remaps are config (`Touch::Config`),
/// and `Lineage` is the same at every time (the time is an argument of every question asked of it).
struct LineageEntry {
    generation: String,
    account: String,
    config_seq: i64,
    config_op_id: String,
    lineage: Rc<chorus_core::identity::lineage::Lineage>,
}

impl LineageEntry {
    fn same_config(&self, generation: &str, account: &str, config_seq: i64, config_op_id: &str) -> bool {
        self.generation == generation
            && self.account == account
            && self.config_seq == config_seq
            && self.config_op_id == config_op_id
    }
}

#[derive(Default)]
struct Caches {
    /// Most recently used first.
    identity: Vec<IdentityEntry>,
    chats: Vec<ChatsEntry>,
    fronts: Vec<FrontEntry>,
    answers: Vec<AnswerEntry>,
    lineages: Vec<LineageEntry>,
}

thread_local! {
    static CACHES: std::cell::RefCell<Caches> = std::cell::RefCell::new(Caches::default());
    /// Set only by [`NoCacheFillGuard`]: a synthetic dry run's `SAVEPOINT` adds nothing.
    static NO_FILL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static HITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static MISSES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static WARM_FRONT_HITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static GRAPH_REUSES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static BYPASSES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// What the identity cache did on this thread since [`reset_cache_stats`].
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// An exact `(generation, account, config, presence)` hit inside its interval.
    pub hits: u64,
    /// A full load and resolve.
    pub misses: u64,
    /// A front change answered by re-resolving the cached `Config` with fresh presence only.
    pub warm_front_hits: u64,
    /// Of those, the ones that also reused stage 3's config-derived graph (R2a1 r3): every one,
    /// unless the release or a timed boundary changed since the config was cached.
    pub graph_reuses: u64,
    /// A question answered cold without reading or filling the LRU: a historical one (a front op
    /// after `at`), or any question on a database with no generation token.
    pub bypasses: u64,
}

/// [`CacheStats`] for this thread. The fan-out and equivalence tests read it; nothing else does.
#[doc(hidden)]
pub fn cache_stats() -> CacheStats {
    CacheStats {
        hits: HITS.with(std::cell::Cell::get),
        misses: MISSES.with(std::cell::Cell::get),
        warm_front_hits: WARM_FRONT_HITS.with(std::cell::Cell::get),
        graph_reuses: GRAPH_REUSES.with(std::cell::Cell::get),
        bypasses: BYPASSES.with(std::cell::Cell::get),
    }
}

#[doc(hidden)]
pub fn reset_cache_stats() {
    HITS.with(|c| c.set(0));
    MISSES.with(|c| c.set(0));
    WARM_FRONT_HITS.with(|c| c.set(0));
    GRAPH_REUSES.with(|c| c.set(0));
    BYPASSES.with(|c| c.set(0));
}

/// Disables cache fills on this thread for its lifetime (ACCESS.md §6.1 A.3): a synthetic dry run
/// that rolls its `SAVEPOINT` back adds no entry. Production fills inside `SAVEPOINT accept_op` and
/// `Db::read()` are deliberately allowed: every key carries a chained revision id ([`chained_rev`]),
/// which makes them rollback-safe by construction.
#[doc(hidden)]
pub struct NoCacheFillGuard {
    previous: bool,
}

impl NoCacheFillGuard {
    pub fn new() -> Self {
        NoCacheFillGuard { previous: NO_FILL.with(|n| n.replace(true)) }
    }
}

impl Default for NoCacheFillGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for NoCacheFillGuard {
    fn drop(&mut self) {
        NO_FILL.with(|n| n.set(self.previous));
    }
}

fn filling() -> bool {
    !NO_FILL.with(std::cell::Cell::get)
}

/// The identity entry for this exact revision at `at`, promoted to the front of the LRU.
fn cached_identity(
    generation: &str,
    account: &str,
    key: (i64, &str, i64, &str),
    at: i64,
) -> Option<(i64, i64, Rc<Config>, Rc<chorus_core::identity::Resolution>)> {
    CACHES.with(|c| {
        let mut c = c.borrow_mut();
        let i = c
            .identity
            .iter()
            .position(|e| e.matches(generation, account, key) && e.valid_from <= at && at < e.valid_until)?;
        let hit = {
            let entry = &c.identity[i];
            (entry.valid_from, entry.valid_until, entry.config.clone(), entry.resolution.clone())
        };
        promote(&mut c.identity, i);
        Some(hit)
    })
}

/// Move the entry at `i` to the front: a hit is the most recently used entry, so these caches are
/// LRUs, not FIFOs (the busiest account must not be the first one evicted).
fn promote<T>(entries: &mut [T], i: usize) {
    entries[..=i].rotate_right(1);
}

/// Keep at most `keep` entries per `(generation, account)` (the list is most recently used first), so
/// one account's revision churn cannot evict every other account from the LRU.
fn cap_revisions<T>(entries: &mut Vec<T>, keep: usize, key: impl Fn(&T) -> (&str, &str)) {
    let mut counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut over = Vec::with_capacity(entries.len());
    for entry in entries.iter() {
        let (generation, account) = key(entry);
        let n = counts.entry((generation.to_string(), account.to_string())).or_default();
        *n += 1;
        over.push(*n > keep);
    }
    let mut over = over.into_iter();
    entries.retain(|_| !over.next().unwrap_or(false));
}

/// A filled identity entry: the front of the LRU, the same revision replaced, one account's
/// revisions capped, the LRU bounded.
fn put_identity(entry: IdentityEntry) {
    CACHES.with(|c| {
        let mut c = c.borrow_mut();
        c.identity.retain(|e| {
            !e.matches(
                &entry.generation,
                &entry.account,
                (entry.config_seq, entry.config_op_id.as_str(), entry.presence_seq, entry.presence_op_id.as_str()),
            )
        });
        c.identity.insert(0, entry);
        cap_revisions(&mut c.identity, IDENTITY_REVISIONS, |e| (&e.generation, &e.account));
        c.identity.truncate(IDENTITY_LRU);
    });
}

/// A filled front-boundaries entry, placed and capped like [`put_identity`].
fn put_front(entry: FrontEntry) {
    CACHES.with(|c| {
        let mut c = c.borrow_mut();
        c.fronts.retain(|e| {
            !(e.generation == entry.generation
                && e.account == entry.account
                && e.presence_seq == entry.presence_seq
                && e.presence_op_id == entry.presence_op_id)
        });
        c.fronts.insert(0, entry);
        cap_revisions(&mut c.fronts, FRONT_REVISIONS, |e| (&e.generation, &e.account));
        c.fronts.truncate(FRONTS_LRU);
    });
}

/// The cache path of [`policy`]: an exact hit, a warm presence-only re-resolve, or a cold load.
///
/// A historical question (a front boundary after `at`) bypasses the LRU entirely: stages 2–3 are
/// folded per query there (IDENTITY §1.7). The front boundaries and stage 4's answer are memoized on
/// the same invalidation keys, so a fan-out's per-recipient cost is a few key reads: a 32-deep
/// restricted chat on §13's world cost ~0.37 ms per answer before (two scans and a 32-level walk
/// each), a few microseconds after.
#[allow(clippy::too_many_arguments)]
fn answer(
    conn: &Connection,
    account: &str,
    at: i64,
    channel: &str,
    space_id: &str,
    chats_seq: i64,
    chats_op_id: &str,
    readable: ReadableSpace,
) -> anyhow::Result<access::ChatPolicy> {
    let Some(w) = warm(conn, account, at)? else {
        return resolve_policy(conn, account, at, channel);
    };
    let key = (w.config_seq, w.config_op_id.as_str(), w.presence_seq, w.presence_op_id.as_str());
    answer_stage4(
        conn,
        &w.generation,
        account,
        key,
        space_id,
        chats_seq,
        chats_op_id,
        channel,
        at,
        w.valid_from,
        w.valid_until,
        &w.config,
        &w.resolution,
        readable,
    )
}

/// One account's stages 1–3 at one time, from (or into) the identity LRU, with the key and the
/// interval it holds for.
struct Warm {
    generation: String,
    config_seq: i64,
    config_op_id: String,
    presence_seq: i64,
    presence_op_id: String,
    valid_from: i64,
    valid_until: i64,
    config: Rc<Config>,
    resolution: Rc<chorus_core::identity::Resolution>,
}

/// THE server answer to "what are this account's stages 1–3 at `at`" (ACCESS.md §4.3, D-443): the
/// identity cache's entry, or a cold load and resolve when the question bypasses it. Every reader
/// of a `Config` or a `Resolution` outside a fan-out's [`policy`] asks this (`ChatReader`).
pub(crate) fn identity(
    conn: &Connection,
    account: &str,
    at: i64,
) -> anyhow::Result<(Rc<Config>, Rc<chorus_core::identity::Resolution>)> {
    if let Some(w) = warm(conn, account, at)? {
        return Ok((w.config, w.resolution));
    }
    let config = load_config(conn, account)?;
    let presence = presence(conn, account, at)?;
    let moment = chorus_core::identity::Moment { at, presence: &presence, reader: None };
    let resolution = chorus_core::identity::resolve(&config, &moment);
    Ok((Rc::new(config), Rc::new(resolution)))
}

/// The cache path of [`identity`]: an exact hit, a warm presence-only re-resolve, or a cold load
/// into the LRU. `None` when the question bypasses the LRU (counted as a bypass): no generation
/// token, or a front boundary after `at` (a historical question); the caller answers it cold.
fn warm(conn: &Connection, account: &str, at: i64) -> anyhow::Result<Option<Warm>> {
    let (generation, config_seq, config_op_id, presence_seq, presence_op_id) = identity_row(conn, account)?;
    // A database without a generation token (migrated before D-448 wrote it in the migration's own
    // transaction, or with the write lost) has no usable cache key: `IDENTITY_ROW` returns no row and
    // the collapsed ("", 0, "", 0, "") key would keep answering from an entry no op can invalidate.
    // Fail closed: bypass every LRU and answer from the cold resolve (Neon, ACCESS-0 r2 finding 5).
    if generation.is_empty() {
        BYPASSES.with(|c| c.set(c.get() + 1));
        return Ok(None);
    }
    let key = (config_seq, config_op_id.as_str(), presence_seq, presence_op_id.as_str());
    if let Some((valid_from, valid_until, config, resolution)) = cached_identity(&generation, account, key, at) {
        HITS.with(|c| c.set(c.get() + 1));
        return Ok(Some(Warm {
            generation,
            config_seq,
            config_op_id,
            presence_seq,
            presence_op_id,
            valid_from,
            valid_until,
            config,
            resolution,
        }));
    }
    let front_le = latest_front_boundary(conn, &generation, account, presence_seq, &presence_op_id)?;
    if at < front_le {
        BYPASSES.with(|c| c.set(c.get() + 1));
        return Ok(None);
    }
    let current = crate::fronts::current_readonly(conn, account)?;
    // stage 2's input once: the warm arm re-resolves from the cached config with it, the cold arm
    // loads the config and reuses the same presence (Neon, ACCESS-0 r2 finding 8)
    let presence = presence_at(conn, account, at, current, i64::MAX)?;
    // a front change keeps `Config` and the edges: reuse a cached config of this exact revision,
    // and its stage-3 graph (`resolve_reusing` checks the release and the timed window itself)
    let warm = CACHES.with(|c| {
        c.borrow()
            .identity
            .iter()
            .find(|e| e.same_config(&generation, account, config_seq, &config_op_id))
            .map(|e| (e.config.clone(), e.graph.clone()))
    });
    // the config revision the graph is keyed on: every part of `same_config`'s key
    let revision = format!("{generation}\u{0}{account}\u{0}{config_seq}\u{0}{config_op_id}");
    let (config, mut graph) = match warm {
        Some(warm) => {
            WARM_FRONT_HITS.with(|c| c.set(c.get() + 1));
            warm
        }
        None => {
            MISSES.with(|c| c.set(c.get() + 1));
            // only `Config` is needed here: stage 4 loads the answered chain's own space's chats, so
            // the whole-world chat read `load` would do is skipped (Neon, ACCESS-0 r2 finding 8)
            (Rc::new(load_config(conn, account)?), chorus_core::identity::GraphCache::default())
        }
    };
    let moment = chorus_core::identity::Moment { at, presence: &presence, reader: None };
    let resolution = Rc::new(chorus_core::identity::resolve_reusing(&config, &moment, &revision, &mut graph));
    if graph.reused() {
        GRAPH_REUSES.with(|c| c.set(c.get() + 1));
    }
    // IDENTITY §1.7: the presence fold and the timed rows bound how long this answer holds
    let (timed_le, timed_gt) = chorus_core::identity::timed_bounds(&config, at);
    let (valid_from, valid_until) = (front_le.max(timed_le), timed_gt);
    let entry = IdentityEntry {
        generation: generation.clone(),
        account: account.to_string(),
        config_seq,
        config_op_id: config_op_id.clone(),
        presence_seq,
        presence_op_id: presence_op_id.clone(),
        valid_from,
        valid_until,
        config: config.clone(),
        resolution: resolution.clone(),
        graph,
    };
    if filling() {
        put_identity(entry);
    }
    Ok(Some(Warm {
        generation,
        config_seq,
        config_op_id,
        presence_seq,
        presence_op_id,
        valid_from,
        valid_until,
        config,
        resolution,
    }))
}

/// Stage 4's chats of one space for `account` (a [`ChatReader`] asks per space it reads): `None`
/// when the loader would not load them (the space gone, or not in the account's `scope_access`),
/// else the space's `Chats` from the LRU at its revision, through the same readability gate as
/// [`policy`].
fn space_chats(conn: &Connection, account: &str, space_id: &str) -> anyhow::Result<Option<Rc<access::Chats>>> {
    let space: Option<(Option<String>, bool, i64, String)> = conn
        .prepare_cached(SPACE_FOR_POLICY)?
        .query_row(params![account, space_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .optional()?;
    let Some((_, readable, chats_seq, chats_op_id)) = space else { return Ok(None) };
    if !readable {
        return Ok(None);
    }
    let readable = ReadableSpace;
    let (generation, ..) = identity_row(conn, account)?;
    if generation.is_empty() {
        return Ok(Some(Rc::new(read_chats(conn, CHATS_IN_SPACE.as_str(), params![account, space_id])?)));
    }
    Ok(Some(chats_for(conn, readable, &generation, account, space_id, chats_seq, &chats_op_id)?))
}

/// Stage 4 for one channel, from the answer memo when this exact `(identity entry, chats revision,
/// channel)` was answered for a time inside the answer's `[valid_from, valid_until)`, else by the
/// one choke point and into the memo.
#[allow(clippy::too_many_arguments)]
fn answer_stage4(
    conn: &Connection,
    generation: &str,
    account: &str,
    key: (i64, &str, i64, &str),
    space_id: &str,
    chats_seq: i64,
    chats_op_id: &str,
    channel: &str,
    at: i64,
    valid_from: i64,
    valid_until: i64,
    config: &Rc<Config>,
    resolution: &Rc<chorus_core::identity::Resolution>,
    readable: ReadableSpace,
) -> anyhow::Result<access::ChatPolicy> {
    let cached = CACHES.with(|c| {
        let mut c = c.borrow_mut();
        let i = c.answers.iter().position(|e| {
            e.holds(generation, account, key, space_id, chats_seq, chats_op_id, channel) && e.covers(at)
        })?;
        let policy = c.answers[i].policy.clone();
        promote(&mut c.answers, i);
        Some(policy)
    });
    if let Some(policy) = cached {
        return Ok(policy);
    }
    let chats = chats_for(conn, readable, generation, account, space_id, chats_seq, chats_op_id)?;
    let policy = access::server_chat_policy(config, resolution.counted.value(), &chats, channel);
    if filling() {
        CACHES.with(|c| {
            let mut c = c.borrow_mut();
            // the same key answers for one interval at a time: a new interval replaces the old
            c.answers.retain(|e| !e.holds(generation, account, key, space_id, chats_seq, chats_op_id, channel));
            c.answers.insert(
                0,
                AnswerEntry {
                    generation: generation.to_string(),
                    account: account.to_string(),
                    config_seq: key.0,
                    config_op_id: key.1.to_string(),
                    presence_seq: key.2,
                    presence_op_id: key.3.to_string(),
                    space_id: space_id.to_string(),
                    chats_seq,
                    chats_op_id: chats_op_id.to_string(),
                    channel: channel.to_string(),
                    valid_from,
                    valid_until,
                    policy: policy.clone(),
                },
            );
            c.answers.truncate(ANSWERS_LRU);
        });
    }
    Ok(policy)
}

impl AnswerEntry {
    /// Whether this memo is about the same question (every key, but not the interval it holds for).
    #[allow(clippy::too_many_arguments)]
    fn holds(
        &self,
        generation: &str,
        account: &str,
        key: (i64, &str, i64, &str),
        space_id: &str,
        chats_seq: i64,
        chats_op_id: &str,
        channel: &str,
    ) -> bool {
        self.generation == generation
            && self.account == account
            && self.config_seq == key.0
            && self.config_op_id == key.1
            && self.presence_seq == key.2
            && self.presence_op_id == key.3
            && self.space_id == space_id
            && self.chats_seq == chats_seq
            && self.chats_op_id == chats_op_id
            && self.channel == channel
    }

    /// Whether the memo was computed for `at`, not for another time in the same revision.
    fn covers(&self, at: i64) -> bool {
        self.valid_from <= at && at < self.valid_until
    }
}

/// A current read needs only the greatest boundary. If any edge is later than
/// the query, warm() bypasses this cache and the historical reader folds at that time.
fn latest_front_boundary(
    conn: &Connection,
    generation: &str,
    account: &str,
    presence_seq: i64,
    presence_op_id: &str,
) -> anyhow::Result<i64> {
    let cached = CACHES.with(|c| {
        let mut c = c.borrow_mut();
        let i = c.fronts.iter().position(|e| {
            e.generation == generation
                && e.account == account
                && e.presence_seq == presence_seq
                && e.presence_op_id == presence_op_id
        })?;
        let latest = c.fronts[i].latest;
        promote(&mut c.fronts, i);
        Some(latest)
    });
    if let Some(latest) = cached {
        return Ok(latest);
    }
    let op: Option<i64> =
        conn.prepare_cached(LATEST_FRONT_OP)?.query_row([format!("account:{account}")], |r| r.get(0))?;
    let (start, end): (Option<i64>, Option<i64>) =
        conn.prepare_cached(LATEST_LEGACY_EDGES)?.query_row([account], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let latest = [op, start, end].into_iter().flatten().max().unwrap_or(i64::MIN);
    if filling() {
        put_front(FrontEntry {
            generation: generation.to_string(),
            account: account.to_string(),
            presence_seq,
            presence_op_id: presence_op_id.to_string(),
            latest,
        });
    }
    Ok(latest)
}

/// One space's chats, from the LRU when its revision matches, else from the database.
///
/// Takes the [`ReadableSpace`] proof rather than a bare `space_id`: the entry's key has no account
/// (see [`ChatsEntry`]), so the readability gate must have run for this caller first.
fn chats_for(
    conn: &Connection,
    _readable: ReadableSpace,
    generation: &str,
    account: &str,
    space_id: &str,
    seq: i64,
    op_id: &str,
) -> anyhow::Result<Rc<access::Chats>> {
    let cached = CACHES.with(|c| {
        let mut c = c.borrow_mut();
        let i = c
            .chats
            .iter()
            .position(|e| e.generation == generation && e.space_id == space_id && e.seq == seq && e.op_id == op_id)?;
        let chats = c.chats[i].chats.clone();
        promote(&mut c.chats, i);
        Some(chats)
    });
    if let Some(chats) = cached {
        return Ok(chats);
    }
    let chats = Rc::new(read_chats(conn, CHATS_IN_SPACE.as_str(), params![account, space_id])?);
    if filling() {
        CACHES.with(|c| {
            let mut c = c.borrow_mut();
            c.chats.retain(|e| {
                !(e.generation == generation && e.space_id == space_id && e.seq == seq && e.op_id == op_id)
            });
            c.chats.insert(
                0,
                ChatsEntry {
                    generation: generation.to_string(),
                    space_id: space_id.to_string(),
                    seq,
                    op_id: op_id.to_string(),
                    chats: chats.clone(),
                },
            );
            c.chats.truncate(CHATS_LRU);
        });
    }
    Ok(chats)
}

/// The account's cache row and the database's generation token, in one statement: together they are
/// the key every read below matches. A missing row is `(0, "", 0, "")` (ACCESS.md §4.3).
fn identity_row(conn: &Connection, account: &str) -> anyhow::Result<(String, i64, String, i64, String)> {
    Ok(conn
        .prepare_cached(IDENTITY_ROW)?
        .query_row(params![account, crate::db::GENERATION_KEY], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .optional()?
        .unwrap_or_else(|| (String::new(), 0, String::new(), 0, String::new())))
}

/// `(latest front boundary <= at, earliest front boundary > at)` for a configured account, in ONE
/// pass over its front ops (`op_scope_seq` covers `(scope, seq)`). `[i64::MIN, i64::MAX)` when it
/// has none. Includes every front kind, `front.unretract` among them.
fn op_front_bounds(conn: &Connection, account: &str, at: i64) -> anyhow::Result<(i64, i64)> {
    let (le, gt): (Option<i64>, Option<i64>) = conn
        .prepare_cached(FRONT_BOUNDS)?
        .query_row(params![format!("account:{account}"), at], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok((le.unwrap_or(i64::MIN), gt.unwrap_or(i64::MAX)))
}

/// The same pair for a legacy account, from its `front_interval` rows (IDENTITY §1.7).
fn legacy_front_bounds(conn: &Connection, account: &str, at: i64) -> anyhow::Result<(i64, i64)> {
    let (start_le, end_le, start_gt, end_gt): (Option<i64>, Option<i64>, Option<i64>, Option<i64>) = conn
        .prepare_cached(LEGACY_FRONT_BOUNDS)?
        .query_row(params![account, at], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    let le = [start_le, end_le].into_iter().flatten().max().unwrap_or(i64::MIN);
    let gt = [start_gt, end_gt].into_iter().flatten().min().unwrap_or(i64::MAX);
    Ok((le, gt))
}

// ─── invalidation: what an accepted op changes (ACCESS-0, D-448) ─────────────────────────────

/// Which part of the identity answer one op invalidates (`docs/ACCESS.md` §4.3 "Lazy
/// invalidation"). [`classify`] is the one classification, and [`after_project`] applies it inside
/// the op's transaction; the cache itself keys on the counters it writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Touch {
    /// Nothing the resolver reads: an ordinary message, a read mark, a reaction, a post, a draft.
    Nothing,
    /// A front op: stage 2's presence refolds, stages 1 and 3 stay (`presence_seq`).
    Presence,
    /// Resolving a held item can release lineage and change the front at once.
    ConfigAndPresence,
    /// A member, group, state, relation or identity-pref op: a cold resolve (`config_seq`).
    Config,
    /// A `channel.*` op: stage 4's own lists in that channel's space (`space.chats_seq`).
    Chats,
    /// A `space.create`/`space.set`: the space's own row, which stage 4 reads (its kind decides the
    /// D-098/D-264 branch and rides into every `Chat`) — the same revision as [`Touch::Chats`].
    SpaceChats,
    /// A message that may complete a waiting thread: [`Touch::Chats`] only when it is the parent of
    /// a thread channel (the projector resolves it against `channel(parent_message_id)`).
    ChatsIfParent,
}

/// The one place that decides which part of the identity answer an op kind changes. Every
/// `op::CATALOGUE` kind is listed, so the test at the bottom fails when a new one appears.
///
/// `pref.set` is [`Touch::Config`] here and narrowed on its key by [`classify`]: only the prefs the
/// loader reads as `Config` count (`chat_exclude:*`, `chat.hide_private`,
/// `identity.fronting_layers`, `identity.limit`, `member_subsystem:*`); `chat_hidden:`,
/// `notify_member:` and the rest reach nothing stages 1–3 read.
fn classified(kind: &str) -> Option<Touch> {
    use Touch::{Chats, ChatsIfParent, Config, Nothing, Presence, SpaceChats};
    Some(match kind {
        "front.review_resolve" => Touch::ConfigAndPresence,
        "front.switch" | "front.add" | "front.remove" | "front.update" | "front.retract" | "front.unretract"
        | "front.amend" | "front.define" | "front.layer" | "front.change" => Presence,

        // the resolver's configuration rows and the identity prefs
        "member.create"
        | "member.set"
        | "member.archive"
        | "member.unarchive"
        | "member.delete"
        | "member.restore"
        | "group.create"
        | "group.set"
        | "group.delete"
        | "group.restore"
        | "group.add_member"
        | "group.remove_member"
        | "state.create"
        | "state.set"
        | "state.delete"
        | "state.restore"
        | "reltype.set"
        | "reltype.delete"
        | "relationship.set"
        | "relationship.delete"
        | "remap.create"
        | "remap.reverse"
        | "pref.set"
        | "system.set" => Config,

        // stage 4 reads a channel row's own list and its thread parent channel
        "channel.create"
        | "channel.set"
        | "channel.archive"
        | "channel.unarchive"
        | "channel.delete"
        | "channel.restore"
        | "channel.set_permission" => Chats,
        // a space's own row: its kind decides the D-098/D-264 branch of every chat in it
        "space.create" | "space.set" => SpaceChats,
        // a late parent message fills a waiting thread's parent channel
        "message.send" | "message.forward" => ChatsIfParent,

        // everything else, kind by kind
        // (E2a: stage 1's key records change no identity configuration and no chat)
        "key.root"
        | "key.wrap"
        | "key.device"
        | "key.recovery"
        | "account.set"
        | "field.define"
        | "field.set_def"
        | "field.delete_def"
        | "field.set_value"
        | "space.delete"
        | "space.restore"
        | "space.join"
        | "space.leave"
        | "space.set_role"
        | "space.set_roles"
        | "space.set_permission"
        | "space.set_sharing"
        | "message.edit"
        | "message.delete"
        | "message.restore"
        | "message.pin"
        | "message.unpin"
        | "handover.ack"
        | "checklist.set"
        | "reaction.add"
        | "reaction.remove"
        | "read.mark"
        | "read.set"
        | "attachment.create"
        | "attachment.set"
        | "post.create"
        | "post.edit"
        | "post.delete"
        | "post.restore"
        | "post.set_visibility"
        | "post.react"
        | "post.unreact"
        | "post.attachment"
        | "draft.set"
        | "draft.delete"
        | "highlight.add"
        | "highlight.remove"
        | "highlight.reorder"
        | "poll.vote"
        | "message.poll_tally"
        | "post.poll_tally"
        | "message.poll_close"
        | "post.poll_close"
        | "poll.nudge"
        | "list.set"
        | "list.delete"
        | "list.add"
        | "list.remove"
        | "feed.set"
        | "feed.delete"
        | "bucket.set"
        | "bucket.delete"
        | "bucket.assign"
        | "bucket.unassign"
        | "follow.request"
        | "follow.accept"
        | "follow.set_ceiling"
        | "follow.set_prefs"
        | "follow.end"
        | "stage.save"
        | "stage.delete"
        | "emoji.create"
        | "emoji.set"
        | "emoji.delete"
        | "emoji.restore" => Nothing,

        // D-548: the record of an unpacked plan part; the ops it reports on carry their own touch
        "remap.unpacked" => Nothing,

        _ => return None,
    })
}

/// The prefs whose value the loader reads as `Config` (IDENTITY §1.2).
fn identity_pref(key: Option<&str>) -> bool {
    let Some(key) = key else { return false };
    key.starts_with("chat_exclude:")
        || key.starts_with("member_subsystem:")
        || matches!(key, "chat.hide_private" | "identity.fronting_layers" | "identity.limit")
}

/// Whether a stored op (kind and payload) changes identity config or chat lists: the answer a
/// waiting identity release re-judges on. [`classify`] decides; front ops only move presence.
pub fn changes_config(kind: &str, payload: &Value) -> bool {
    let op: Op = match serde_json::from_value(serde_json::json!({
        "id": "", "kind": kind, "scope": "", "hlc": chorus_core::hlc::Hlc::new(1, 0, 1),
        "device_at": 0, "payload": payload,
    })) {
        Ok(op) => op,
        // an op that cannot be classified parks the release: re-judging is the safe side
        Err(_) => return true,
    };
    !matches!(classify(&op), Touch::Nothing | Touch::Presence)
}

/// [`classified`], with a `pref.set` narrowed on its key and `front.review_resolve` on its version:
/// only v2 (a `held:` item) can let a remap in, v1 answers a D-037 card about the front alone.
pub fn classify(o: &Op) -> Touch {
    match classified(&o.kind) {
        Some(Touch::Config) if o.kind == "pref.set" => {
            // the loader reads only the account-wide pref (device `''`)
            if identity_pref(o.payload.get("key").and_then(Value::as_str))
                && o.payload.get("device").and_then(Value::as_str).unwrap_or("").is_empty()
            {
                Touch::Config
            } else {
                Touch::Nothing
            }
        }
        Some(Touch::ConfigAndPresence) if o.v != 2 => Touch::Presence,
        Some(touch) => touch,
        // a kind this build does not know (`op::validate` refuses it anyway): nothing to bump
        None => Touch::Nothing,
    }
}

/// Apply [`classify`] for one accepted op, inside its transaction (`project::after_insert`).
///
/// `o.seq` is the op's row in the log, set before projection; every counter below stores a
/// **chained** revision id rather than the op id ([`chained_rev`]), so a key names the whole
/// history of that counter — the op *as stored*, time stamp and payload included — and no
/// rolled-back fill can answer a later op (ACCESS.md §4.3). Nothing here writes
/// `identity_cache.config`: a read handle (`Db::query_only`) may run this only through an op's own
/// write transaction.
pub fn after_project(conn: &Connection, o: &Op) -> anyhow::Result<()> {
    let seq = o.seq.unwrap_or(0);
    match classify(o) {
        Touch::Nothing => Ok(()),
        Touch::ConfigAndPresence => {
            if let Some(account) = o.scope.strip_prefix("account:") {
                bump_config(conn, account, seq, o)?;
                bump_presence(conn, account, seq, o)?;
            }
            Ok(())
        }
        Touch::Presence => match o.scope.strip_prefix("account:") {
            Some(account) => bump_presence(conn, account, seq, o),
            None => Ok(()),
        },
        Touch::Config => match o.scope.strip_prefix("account:") {
            Some(account) => bump_config(conn, account, seq, o),
            None => Ok(()),
        },
        Touch::Chats => match o.entity() {
            Some(channel) => bump_chats(conn, CHATS_SPACES_BY_CHANNEL, channel, seq, o),
            None => Ok(()),
        },
        Touch::SpaceChats => match o.entity() {
            Some(space) => bump_chats(conn, CHATS_SPACES_BY_SPACE, space, seq, o),
            None => Ok(()),
        },
        Touch::ChatsIfParent => match o.entity() {
            Some(message) => {
                // the probe and the bump are one indexed lookup: no waiting thread, no row changed
                bump_chats(conn, CHATS_SPACES_BY_PARENT, message, seq, o)
            }
            None => Ok(()),
        },
    }
}

/// The fields of one op **as stored**, canonically encoded, 32 hex characters.
///
/// The chain below names a sequence of stored rows, and an op id does not determine one: a rolled-back
/// batch is resent with the same client-assigned id, while the server re-stamps `occurred_at` on every
/// attempt (`ingest::accept` → `time::correct`, from the receive time and the session's clock sample),
/// and a client's outbox may resent a queued id with a coalesced payload. Everything the
/// presence/config/chats readers fold goes in, so two stored rows with the same id but a different
/// time, HLC or payload are two revisions (Opus, ACCESS-0 r4 finding M1′).
///
/// In: `id`, `kind`, `v`, `scope`, `entity_id`, `member_id`, `hlc`, `occurred_at`, `device_at`, the
/// canonical payload, and `account_id` (the pref projection keys a `pref.set` on it, not on its scope).
/// Left out, each because no reader of these counters folds it (ACCESS-0 r4 N1):
///
/// - `seq`: a SQLite rowid; a rolled-back one is handed out again, so it would name no history;
/// - `received_at`: the server's receive stamp; the readers order by `occurred_at`/`hlc` (time rules,
///   fronts) and never by when the server got the op;
/// - `device_id`: a device pref names its device in the payload (`device`), which is in;
/// - `tz_offset_min`, `mono`, `boot_id`, `time_source`, `time_suspect`: clock evidence `time::correct`
///   already turned into `occurred_at`, which is in;
/// - `seen_seq`: the sender's sync cursor, never projected;
/// - `restored`, `unproven`: only the held ledger reads them; [`judged_op_digest`] adds them.
///
/// **A reader that starts folding another op column must add it here**, or two different histories
/// could share a revision and a cache entry.
fn stored_op_digest(o: &Op) -> String {
    fn field(b: &mut Vec<u8>, bytes: &[u8]) {
        b.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        b.extend_from_slice(bytes);
    }
    fn opt_field(b: &mut Vec<u8>, v: Option<&str>) {
        b.push(u8::from(v.is_some()));
        field(b, v.unwrap_or_default().as_bytes());
    }
    let mut b = Vec::with_capacity(128);
    field(&mut b, o.id.as_bytes());
    field(&mut b, o.kind.as_bytes());
    field(&mut b, &o.v.to_le_bytes());
    field(&mut b, o.scope.as_bytes());
    opt_field(&mut b, o.entity_id.as_deref());
    opt_field(&mut b, o.member_id.as_deref());
    field(&mut b, o.hlc.to_string().as_bytes());
    field(&mut b, &o.occurred_at.unwrap_or_default().to_le_bytes());
    b.push(u8::from(o.occurred_at.is_some()));
    field(&mut b, &o.device_at.to_le_bytes());
    opt_field(&mut b, o.account_id.as_deref());
    // the payload exactly as the projector reads it: `serde_json` prints one `Value` the same way
    // every time. Config and presence ops carry small payloads; a `message.send`/`forward` that is a
    // waiting thread's late parent (`Touch::ChatsIfParent`) carries the whole message, text included,
    // so `bump_chats` digests it once for all the spaces it bumps (ACCESS-0 r4 N2).
    field(&mut b, &serde_json::to_vec(&o.payload).unwrap_or_default());
    crate::hex(&Sha256::digest(&b)[..16])
}

/// One counter's revision id: `H(previous revision ‖ digest(op as stored))`, 32 hex characters.
///
/// The cache keys are `(generation, account, config_rev, presence_rev, …)` and
/// `(generation, space, chats_rev)`, and they must name one *history*, not one op: `op.seq` is a
/// SQLite rowid without AUTOINCREMENT, so a rolled-back seq is handed out again and the same
/// `(seq, op_id)` can arrive after a different committed prefix — and the same id can even be stored
/// with a different `occurred_at` or payload ([`stored_op_digest`]). Chaining the previous revision
/// makes reuse impossible by construction: a different history yields a different id (SHA-256), the
/// same history yields the same id, and the same history yields the same answer — whether the fill
/// happened in a committed op, a `SAVEPOINT accept_op` that rolled back, or a whole batch that did
/// (Opus, ACCESS-0 r3 finding M1, r4 finding M1′).
fn chained_rev(prev: &str, digest: &str) -> String {
    let mut h = Sha256::new();
    h.update(prev.as_bytes());
    h.update([0u8]);
    h.update(digest.as_bytes());
    crate::hex(&h.finalize()[..16])
}

/// The stored revision a bump chains onto (`''` when the row does not exist yet).
fn stored_rev(conn: &Connection, sql: &str, key: &str) -> anyhow::Result<String> {
    let rev: Option<String> = conn.prepare_cached(sql)?.query_row(params![key], |r| r.get(0)).optional()?;
    Ok(rev.unwrap_or_default())
}

/// The account's held ledger lets in or holds back earlier ops because of `o` (`held::AfterOp`):
/// its lineage and its front both changed, whatever `o` itself touches ([`classify`]).
pub(crate) fn after_held_shift(conn: &Connection, account: &str, o: &Op) -> anyhow::Result<()> {
    let seq = o.seq.unwrap_or(0);
    bump_config(conn, account, seq, o)?;
    bump_presence(conn, account, seq, o)
}

/// [`stored_op_digest`] and, while held review is on, whether the op is proven: the held ledger
/// holds an unproven op that it lets in when the same op arrives live, so after a rolled-back
/// restore the two are two histories.
fn judged_op_digest(conn: &Connection, o: &Op) -> anyhow::Result<String> {
    let digest = stored_op_digest(o);
    if !crate::held::is_enabled() {
        return Ok(digest);
    }
    let unproven: Option<bool> = conn
        .prepare_cached("SELECT restored = 1 OR unproven = 1 FROM op WHERE id = ?1")?
        .query_row([&o.id], |r| r.get(0))
        .optional()?;
    Ok(if unproven == Some(true) { format!("{digest}/unproven") } else { digest })
}

fn bump_presence(conn: &Connection, account: &str, seq: i64, o: &Op) -> anyhow::Result<()> {
    let rev = chained_rev(&stored_rev(conn, PRESENCE_REV, account)?, &judged_op_digest(conn, o)?);
    conn.prepare_cached(BUMP_PRESENCE)?.execute(params![account, seq, rev, chorus_core::identity::CONFIG_VERSION])?;
    Ok(())
}

fn bump_config(conn: &Connection, account: &str, seq: i64, o: &Op) -> anyhow::Result<()> {
    let rev = chained_rev(&stored_rev(conn, CONFIG_REV, account)?, &judged_op_digest(conn, o)?);
    conn.prepare_cached(BUMP_CONFIG)?.execute(params![account, seq, rev, chorus_core::identity::CONFIG_VERSION])?;
    Ok(())
}

/// The same bump for a space's chats: every reached space chains its own stored revision, so the
/// per-space key names that space's channel history (a message can be a waiting parent in more than
/// one space).
fn bump_chats(conn: &Connection, finder: &str, key: &str, seq: i64, o: &Op) -> anyhow::Result<()> {
    let spaces: Vec<(String, String)> = conn
        .prepare_cached(finder)?
        .query_map(params![key], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    if spaces.is_empty() {
        return Ok(());
    }
    // one digest of the op for every space it bumps (a late parent's payload is a whole message)
    let digest = stored_op_digest(o);
    for (space, prev) in spaces {
        conn.prepare_cached(BUMP_CHATS)?.execute(params![seq, chained_rev(&prev, &digest), space])?;
    }
    Ok(())
}

thread_local! {
    static LOADS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static LINEAGE_LOADS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static LINEAGE_PROBES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// [`lineage_scope`]'s handles by account; `None` outside a scope.
    static LINEAGE_SCOPE: std::cell::RefCell<Option<std::collections::HashMap<String, LineageHandle>>> =
        const { std::cell::RefCell::new(None) };
}

type LineageHandle = Rc<chorus_core::identity::lineage::Lineage>;

/// How many times [`lineage`] asked SQL whether an account has remaps (`remap::has_any`) on this
/// thread. The cost test pins that a notification decision asks once per account, not once per
/// mention target (I3f r3, Astra r2 6); nothing else reads it.
#[doc(hidden)]
pub fn lineage_probes_on_this_thread() -> u64 {
    LINEAGE_PROBES.with(std::cell::Cell::get)
}

/// How many times [`lineage`] read an account's remap rows on this thread (a cache miss). The cost
/// tests pin that a page or a fan-out reads them once per config revision, not per message or
/// recipient (I3f r2 finding 6); nothing else reads it.
#[doc(hidden)]
pub fn lineage_loads_on_this_thread() -> u64 {
    LINEAGE_LOADS.with(std::cell::Cell::get)
}

/// How many times a `Config` load ran on this thread ([`load`], or the cache's cold miss, which
/// loads the config alone). The write-path and fan-out tests pin which paths pay a cold resolve
/// (D3 r3 finding 2, D3 r10); nothing else reads it.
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
    hops: &[crate::access::chain::ChainStep],
    cache: &mut Option<std::collections::HashSet<String>>,
) -> anyhow::Result<bool> {
    if cache.is_none() {
        let mut st = conn.prepare_cached(EXCLUDED_CHANNELS)?;
        *cache = Some(st.query_map(params![account], |r| r.get::<_, String>(0))?.collect::<Result<_, _>>()?);
    }
    Ok(cache.as_ref().is_some_and(|set| hops.iter().any(|h| set.contains(&h.channel.id))))
}

/// The resolver's `Config` for `account` from today's tables. Read-only; counts as a load (the
/// write-path and fan-out tests pin which paths pay a cold resolve).
fn load_config(conn: &Connection, account: &str) -> anyhow::Result<Config> {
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
                // §3.6's equal-clock tie-break compares the pref's op id with the row's link op
                // (`pref.op_id`, migration 0044); a pref written before 0044 has none, and loses
                let op_id: String = row.get(3)?;
                member_subsystem.insert(member.to_string(), (group, clock, op_id));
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

    let lineage = crate::remap::load(conn, account)?;
    let (types, relations) = relation_rows(conn, account, &members)?;
    let rules_json: Option<String> = conn
        .query_row("SELECT time_rules FROM system WHERE account_id=?1", [account], |r| r.get(0))
        .optional()?
        .flatten();
    let time_rules = chorus_core::identity::condition::from_fields(
        &serde_json::json!({"time_rules":rules_json.and_then(|s|serde_json::from_str::<serde_json::Value>(&s).ok())}),
    );
    let config = Config {
        account_id: account.to_string(),
        time_rules,
        limit,
        members,
        groups,
        states,
        prefs,
        lineage,
        types,
        relations,
        ..Config::default()
    };
    Ok(config)
}

/// The relation rows this loader hands stages 1–3 (`Config.types`, `.relations`; R2a2): every
/// `relationship_type` and `relationship` row of the account, deleted ones included (the resolver
/// decides what is live), each read by core's one reading of a stored row
/// (`relations::type_from_fields`, `relation_from_fields`) from the same field names a device's
/// projection holds: `ends` as last written and `migration_source` beside `explicit_ends`, so that core
/// picks the ends of the winning link control and sees whose switches the effects are (§3.6). Its deletion
/// is `RelationshipProvenance::row_deleted` exactly as `device_config` decides it: the stable bridge with a
/// link clock follows its winning explicit link control both ways, and a deleted bridge keeps its ends, so
/// an older pref cannot relink it.
fn relation_rows(
    conn: &Connection,
    account: &str,
    members: &BTreeMap<String, Member>,
) -> anyhow::Result<(BTreeMap<String, chorus_core::identity::RelType>, Vec<chorus_core::identity::Relation>)> {
    use rusqlite::types::Value as Sql;
    // A column as the field a device projection holds: integers stay numbers, JSON text is parsed
    // where the field is JSON (`ends`, `condition`), and NULL is an absent field.
    fn plain(v: Sql) -> Option<Value> {
        match v {
            Sql::Null => None,
            Sql::Integer(i) => Some(Value::from(i)),
            Sql::Real(f) => Some(Value::from(f)),
            Sql::Text(s) => Some(Value::String(s)),
            Sql::Blob(_) => None,
        }
    }
    fn text(v: Sql) -> Option<String> {
        match v {
            Sql::Integer(i) => Some(i.to_string()),
            Sql::Real(f) => Some(f.to_string()),
            Sql::Text(s) => Some(s),
            Sql::Null | Sql::Blob(_) => None,
        }
    }
    fn json(v: Sql) -> Option<Value> {
        text(v).and_then(|s| serde_json::from_str(&s).ok())
    }
    fn boolean(v: Sql) -> Option<Value> {
        match v {
            Sql::Integer(i) => Some(Value::Bool(i != 0)),
            _ => None,
        }
    }
    // An effect column as its field (D-537: NULL inherits, `"null"` defers), the decoding the
    // projector's encoding pairs with (`identity::decode_sql_effect_override`).
    fn effect(key: &str, v: Sql) -> Option<Value> {
        let raw = text(v)?;
        if raw.starts_with('[') {
            return serde_json::from_str(&raw).ok();
        }
        chorus_core::identity::decode_sql_effect_override(key, Some(&raw))
    }
    const EFFECTS: [&str; 10] =
        ["see", "act", "side", "shown", "listed", "posts", "see_messages", "inseparable", "one_shown", "present"];

    let mut types = BTreeMap::new();
    {
        let mut st = conn.prepare_cached(REL_TYPES)?;
        let mut rows = st.query(params![account])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let mut f = serde_json::Map::new();
            let mut put = |k: &str, v: Option<Value>| {
                if let Some(v) = v {
                    f.insert(k.to_string(), v);
                }
            };
            put("is_symmetric", boolean(row.get(1)?));
            put("directional", boolean(row.get(2)?));
            put("reciprocal", boolean(row.get(3)?));
            put("transitive", boolean(row.get(4)?));
            put("exclusive", plain(row.get(5)?));
            put("arity", plain(row.get(6)?));
            put("template", plain(row.get(7)?));
            put("priority", plain(row.get(8)?));
            put("ends", json(row.get(9)?));
            put("deleted_at", plain(row.get(10)?));
            for (i, key) in EFFECTS.iter().enumerate() {
                put(key, effect(key, row.get(11 + i)?));
            }
            if let Some(ty) = chorus_core::identity::type_from_fields(&id, &Value::Object(f)) {
                types.insert(id, ty);
            }
        }
    }
    let mut relations = Vec::new();
    {
        let mut st = conn.prepare_cached(RELATIONS)?;
        let mut rows = st.query(params![account])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let mut f = serde_json::Map::new();
            let mut put = |k: &str, v: Option<Value>| {
                if let Some(v) = v {
                    f.insert(k.to_string(), v);
                }
            };
            put("type_id", plain(row.get(1)?));
            put("from_member_id", plain(row.get(2)?));
            put("to_kind", plain(row.get(3)?));
            put("to_id", plain(row.get(4)?));
            put("since_at", plain(row.get(5)?));
            put("until_at", plain(row.get(6)?));
            put("certain", boolean(row.get(7)?));
            put("priority", plain(row.get(9)?));
            put("deleted_at", plain(row.get(10)?));
            put("created_seq", plain(row.get(11)?));
            put("created_hlc", plain(row.get(12)?));
            put("link_hlc", plain(row.get(13)?));
            put("link_op_id", plain(row.get(14)?));
            put("explicit_ends", json(row.get(15)?));
            put("explicit_deleted", boolean(row.get(16)?));
            for (i, key) in EFFECTS.iter().enumerate() {
                put(key, effect(key, row.get(17 + i)?));
            }
            put("ends", json(row.get(27)?));
            put("migration_source", plain(row.get(28)?));
            chorus_core::identity::condition::insert_projected(&mut f, json(row.get(8)?));
            if let Some(rel) =
                chorus_core::identity::relation_from_fields(account, &id, &Value::Object(f), &types, members)
            {
                relations.push(rel);
            }
        }
    }
    Ok((types, relations))
}

/// Build the resolver's inputs for `account` at `at` from today's tables. Read-only.
/// The account's identity config for `identity_release` to scope to one viewer before core's
/// external `one_shown` pass (R2f2b). Live structure: never answer another account with it
/// directly; only a released revision reaches them.
pub(crate) fn release_config(conn: &Connection, account: &str) -> anyhow::Result<Config> {
    load_config(conn, account)
}

pub fn load(conn: &Connection, account: &str, at: i64) -> anyhow::Result<Loaded> {
    let config = load_config(conn, account)?;
    // ── chats ────────────────────────────────────────────────────────────────
    let chats = read_chats(conn, CHANNELS.as_str(), params![account])?;
    let presence = presence(conn, account, at)?;
    Ok(Loaded { config, presence, chats })
}

/// The [`CHANNELS`]-shaped rows a statement returns, as stage 4's `Chats`.
fn read_chats(conn: &Connection, sql: &str, args: impl rusqlite::Params) -> anyhow::Result<access::Chats> {
    let mut chats = BTreeMap::new();
    let mut st = conn.prepare_cached(sql)?;
    let mut rows = st.query(args)?;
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
    Ok(chats)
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

/// One chat row of [`crate::access::chain::ACCOUNT_CHATS`] as the core resolver reads it; the thread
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
        kind: channel_kind(kind.as_deref()),
        space: space_kind_of(space.as_deref()),
        listed,
        thread_parent_channel: parent,
        archived,
        deleted,
    }
}

/// `channel.kind` as stage 4 reads it.
fn channel_kind(kind: Option<&str>) -> ChannelKind {
    match kind {
        Some("thread") => ChannelKind::Thread,
        Some("member_dm") => ChannelKind::MemberDm,
        Some("text") | None => ChannelKind::Text,
        Some(_) => ChannelKind::Other,
    }
}

/// `space.kind` as stage 4 reads it: `NULL` is an internal space (D-097).
fn space_kind_of(kind: Option<&str>) -> SpaceKind {
    match kind {
        Some("dm") => SpaceKind::Dm,
        Some("shared") => SpaceKind::Shared,
        Some("internal") | None => SpaceKind::Internal,
        Some(_) => SpaceKind::Other,
    }
}

/// Stage 2's input: a configured account's current front system (refolded for a past time, as
/// `fronts::purpose_members` does), or a legacy account's `front_interval` rows as `System::legacy`.
fn presence(conn: &Connection, account: &str, at: i64) -> anyhow::Result<Current> {
    let current = crate::fronts::current_readonly(conn, account)?;
    // `next_front != i64::MAX` is exactly "a front op is later than `at`": the system is refolded
    presence_with_current(conn, account, at, current)
}

fn presence_with_current(
    conn: &Connection,
    account: &str,
    at: i64,
    current: Option<Current>,
) -> anyhow::Result<Current> {
    let next_front = if current.is_some() {
        op_front_bounds(conn, account, at)?.1
    } else {
        legacy_front_bounds(conn, account, at)?.1
    };
    presence_at(conn, account, at, current, next_front)
}

/// [`presence`] with the front boundaries already read: the cache path reads them first, because a
/// configured account with a front op after `at` bypasses the LRU entirely.
fn presence_at(
    conn: &Connection,
    account: &str,
    at: i64,
    current: Option<Current>,
    next_front: i64,
) -> anyhow::Result<Current> {
    if let Some(mut current) = current {
        if next_front != i64::MAX {
            let ops: Vec<chorus_core::op::Op> =
                crate::fronts::account_ops(conn, account)?.into_iter().filter(|o| o.time() <= at).collect();
            current = crate::fronts::index_from_ops(conn, account, &ops)?.current;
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

/// Keyed `(account_id, device_id, key)`: one account-wide pref value.
const PREF_VALUE: &str = "SELECT value FROM pref WHERE account_id = ?1 AND device_id = '' AND key = ?2";

/// Keyed `(account_id, device_id, key)`: one account's own preferences.
const PREFS: &str =
    "SELECT key, value, hlc, coalesce(op_id, '') FROM pref WHERE account_id = ?1 AND device_id = '' ORDER BY key";

/// The account's relation types, every column `relations::type_from_fields` reads (IDENTITY §3.3).
/// Configuration rows, bounded by the account's types (not by history), as [`GROUPS`] is.
const REL_TYPES: &str = "SELECT id, is_symmetric, is_directional, is_reciprocal, is_transitive, exclusive, arity,
        template, priority, ends, deleted_at, see, act, side, shown, listed, posts, see_messages, inseparable,
        one_shown, present FROM relationship_type WHERE account_id = ?1 ORDER BY id";

/// The account's relationship rows with their provenance (migration 0044) and effect overrides
/// (four-state, D-537).
const RELATIONS: &str = "SELECT id, type_id, from_member_id, to_kind, to_id, since_at, until_at, is_certain,
        condition, priority, deleted_at, created_seq, created_hlc, link_hlc, link_op_id, explicit_ends,
        explicit_deleted, see, act, side, shown, listed, posts, see_messages, inseparable, one_shown, present, ends,
        migration_source FROM relationship WHERE account_id = ?1 ORDER BY id";

/// The channels of `PREFS`'s `chat_exclude:` keys (the key after its 13-character prefix): `':'` is
/// followed by `';'` in byte order, so the range is exactly the prefix, served by the primary key
/// `(account_id, device_id, key)`.
const EXCLUDED_CHANNELS: &str = "SELECT substr(key, 14) FROM pref WHERE account_id = ?1 AND device_id = ''
        AND key >= 'chat_exclude:' AND key < 'chat_exclude;'";

/// A walked chain's space for [`chat_policy_after`]: its kind, whether the loader would load its
/// chats for `?1` (live, and in the account's `scope_access`, as [`CHANNELS`] reads them), and the
/// `Chats` revision the projector bumps. Primary-key lookups on `space` and `scope_access`, at no
/// extra query: the revision rides along with the kind.
const SPACE_FOR_POLICY: &str = "SELECT s.kind, s.deleted_at IS NULL
        AND EXISTS (SELECT 1 FROM scope_access WHERE account_id = ?1 AND scope = 'space:' || s.id),
        s.chats_seq, s.chats_op_id
        FROM space s WHERE s.id = ?2";

/// The account's own spaces come from `scope_access` (primary key `(account_id, scope)`); each
/// thread's parent channel is one primary-key hop, resolved in the ancestry module (D-443). The
/// statement is built once (it names the message-channel choke point) and cached.
static CHANNELS: std::sync::LazyLock<String> = std::sync::LazyLock::new(crate::access::chain::account_chats);

/// [`CHANNELS`] for one space (`?2`): stage 4's `Chats` for the space the answered chain is in.
static CHATS_IN_SPACE: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(crate::access::chain::account_chats_in_space);

/// The account's invalidation counters and the database's generation token, one statement (the
/// generation is a single `server_meta` row; the counters a primary-key lookup). `?2` is
/// [`crate::db::GENERATION_KEY`], so the key is named once for the whole server.
const IDENTITY_ROW: &str = "SELECT m.value, coalesce(c.config_seq, 0), coalesce(c.config_op_id, ''),
        coalesce(c.presence_seq, 0), coalesce(c.presence_op_id, '')
        FROM server_meta m LEFT JOIN identity_cache c ON c.account_id = ?1
        WHERE m.key = ?2";

/// Whether a DM hop's stored list (`?2`, the JSON text when it is an array of strings) names any of
/// `?1`'s members. Every `member` row counts, archived and deleted included, exactly as
/// `Config.members` holds them (ACCESS.md §4.3 4c). `member_account` covers `account_id`; the list
/// is a handful of ids.
const MEMBER_NAMED: &str = "SELECT EXISTS(SELECT 1 FROM member m JOIN json_each(?2) j ON m.id = j.value
        WHERE m.account_id = ?1)";

/// `fi_account_end` / `fi_account_time` cover these rows.
// Disjoint index ranges keep a current read proportional to open intervals, while
// historical reads still include every interval with an end strictly after the query.
const LEGACY_FRONT: &str = "SELECT subject_type, subject_id, level, is_primary, position, rowid
        FROM front_interval INDEXED BY fi_account_end
        WHERE account_id = ?1 AND end_at IS NULL AND start_at <= ?2
        UNION ALL SELECT subject_type, subject_id, level, is_primary, position, rowid
        FROM front_interval INDEXED BY fi_account_end
        WHERE account_id = ?1 AND end_at > ?2 AND start_at <= ?2
        ORDER BY position, rowid";

/// A legacy account's front boundaries (§1.7): the latest interval edge at or before `at` and the
/// earliest one after it. `fi_account_end` / `fi_account_time` cover these rows.
const LEGACY_FRONT_BOUNDS: &str = "SELECT max(CASE WHEN start_at <= ?2 THEN start_at END),
        max(CASE WHEN end_at IS NOT NULL AND end_at <= ?2 THEN end_at END),
        min(CASE WHEN start_at > ?2 THEN start_at END),
        min(CASE WHEN end_at IS NOT NULL AND end_at > ?2 THEN end_at END)
        FROM front_interval WHERE account_id = ?1";

/// Which front ops bound presence: every applied front op of the account. One definition (D-443):
/// the cold one-pass bounds [`FRONT_BOUNDS`] and the cached latest time [`LATEST_FRONT_OP`] both build
/// their `WHERE` from it, so the cache's bypass and interval cannot drift from the cold resolve when
/// a kind is added to one list (Opus, ACCESS-0 r3 finding L1).
///
/// The partial `op_front_scope_seq` index (migration 0010) covers `(scope, seq)` for front ops only,
/// and SQLite matches it only when the statement itself says `kind GLOB 'front.*'`; the `IN` list
/// alone falls back to `op_scope_seq` and reads every op of the account (Neon, ACCESS-0 r2 finding
/// 6). Every front kind is here — `'front.unretract'` was missing from the old "is anything later"
/// probe, so an unretract after `at` left the system unrefolded.
macro_rules! front_ops_where {
    () => {
        "status = 'applied'
          AND kind GLOB 'front.*'
          AND kind IN ('front.define','front.layer','front.change','front.switch','front.add',
                       'front.remove','front.update','front.retract','front.unretract','front.amend')"
    };
}

/// A configured account's front boundaries (§1.7), in ONE pass over its front ops: the latest front
/// op at or before `?2`, and the earliest one after it.
const FRONT_BOUNDS: &str = concat!(
    "SELECT max(CASE WHEN coalesce(occurred_at, device_at) <= ?2
                     THEN coalesce(occurred_at, device_at) END),
        min(CASE WHEN coalesce(occurred_at, device_at) > ?2 THEN coalesce(occurred_at, device_at) END)
        FROM op WHERE scope = ?1 AND ",
    front_ops_where!()
);

/// The time of an account's latest front op. Seek from the newest end of the partial expression index
/// (0047).
pub(crate) const LATEST_FRONT_OP: &str = concat!(
    "SELECT max(coalesce(occurred_at, device_at)) FROM op INDEXED BY op_front_time WHERE scope = ?1 AND ",
    front_ops_where!()
);

/// Separate scalar maxima let SQLite seek once per index instead of scanning all intervals.
const LATEST_LEGACY_EDGES: &str = "SELECT
    (SELECT max(start_at) FROM front_interval WHERE account_id = ?1),
    (SELECT max(end_at) FROM front_interval WHERE account_id = ?1)";

/// The accounts in the identity cache's own rows are bumped by their own ops only, in the op's
/// transaction (`after_project`): `config_seq` is the last op that changed a `Config` input, and
/// `presence_seq` the last front op. Each stores a **chained** revision id ([`chained_rev`]), not
/// the op id, so the key names the counter's whole history and a rolled-back `(seq, op_id)` cannot
/// answer after another prefix — nor can the same id re-stamped or re-payloaded by a retry
/// (ACCESS.md §4.3, Opus r3 M1, r4 M1′).
const CONFIG_REV: &str = "SELECT coalesce(config_op_id, '') FROM identity_cache WHERE account_id = ?1";

const PRESENCE_REV: &str = "SELECT coalesce(presence_op_id, '') FROM identity_cache WHERE account_id = ?1";

/// Each bump also stamps `version`, the `Config` shape a stored `config` follows
/// (`identity::CONFIG_VERSION`, IDENTITY §3.4); `config` itself stays NULL (ACCESS §4.3).
const BUMP_CONFIG: &str =
    "INSERT INTO identity_cache(account_id, config_seq, config_op_id, version) VALUES (?1, ?2, ?3, ?4)
        ON CONFLICT(account_id) DO UPDATE SET config_seq = excluded.config_seq, config_op_id = excluded.config_op_id,
            version = excluded.version";

const BUMP_PRESENCE: &str = "INSERT INTO identity_cache(account_id, presence_seq, presence_op_id, version) VALUES (?1, ?2, ?3, ?4)
        ON CONFLICT(account_id) DO UPDATE SET presence_seq = excluded.presence_seq, presence_op_id = excluded.presence_op_id,
            version = excluded.version";

/// A `channel.*` op's space: through the channel row it just projected (primary key). Stage 4 is the
/// only reader of the revision.
const CHATS_SPACES_BY_CHANNEL: &str =
    "SELECT s.id, s.chats_op_id FROM space s WHERE s.id IN (SELECT space_id FROM channel WHERE id = ?1)";

/// A `space.create`/`space.set` op's own row (the entity): the same revision, because the space's
/// kind is part of what stage 4 reads, and a later create is an LWW upsert that leaves this pair
/// alone (Neon, ACCESS-0 r2 finding 3).
const CHATS_SPACES_BY_SPACE: &str = "SELECT id, chats_op_id FROM space WHERE id = ?1";

/// A message that is a waiting thread's parent: the same bump, found through `channel`'s
/// `parent_message_id` index (`0026_scope_digest.sql`), so an ordinary message changes no row.
const CHATS_SPACES_BY_PARENT: &str = "SELECT s.id, s.chats_op_id FROM space s
        WHERE s.id IN (SELECT space_id FROM channel WHERE parent_message_id = ?1 AND kind = 'thread')";

/// One space's chats revision: `(seq, chained revision id)`. `rebuild` resets it to `(0, '')`.
const BUMP_CHATS: &str = "UPDATE space SET chats_seq = ?1, chats_op_id = ?2 WHERE id = ?3";

/// Every statement the loader runs, for the plan test.
pub fn statements() -> Vec<(&'static str, String)> {
    vec![
        ("members", MEMBERS.to_string()),
        ("groups", GROUPS.to_string()),
        ("group members", GROUP_MEMBERS.to_string()),
        ("states", STATES.to_string()),
        ("prefs", PREFS.to_string()),
        ("relation types", REL_TYPES.to_string()),
        ("relations", RELATIONS.to_string()),
        ("pref value", PREF_VALUE.to_string()),
        ("excluded channels", EXCLUDED_CHANNELS.to_string()),
        ("space for policy", SPACE_FOR_POLICY.to_string()),
        ("identity row", IDENTITY_ROW.to_string()),
        ("named members", MEMBER_NAMED.to_string()),
        ("channels", CHANNELS.clone()),
        ("chats in space", CHATS_IN_SPACE.clone()),
        ("legacy front", LEGACY_FRONT.to_string()),
        ("legacy front bounds", LEGACY_FRONT_BOUNDS.to_string()),
        ("front bounds", FRONT_BOUNDS.to_string()),
        ("latest front op", LATEST_FRONT_OP.to_string()),
        ("latest legacy edges", LATEST_LEGACY_EDGES.to_string()),
        ("config revision", CONFIG_REV.to_string()),
        ("presence revision", PRESENCE_REV.to_string()),
        ("chats spaces by channel", CHATS_SPACES_BY_CHANNEL.to_string()),
        ("chats spaces by space", CHATS_SPACES_BY_SPACE.to_string()),
        ("chats spaces by parent", CHATS_SPACES_BY_PARENT.to_string()),
        ("bump config", BUMP_CONFIG.to_string()),
        ("bump presence", BUMP_PRESENCE.to_string()),
        ("bump chats", BUMP_CHATS.to_string()),
    ]
    .into_iter()
    .chain(crate::remap::statements())
    .collect()
}

// ─── G7 for writes and notifications (formerly in `perms.rs`) ────────────────────────────────

/// D-098's notification rule at `now`, including closed chats and hard exclusions (formerly
/// `perms::kept_answer`, which read the wall clock). Read-only.
pub fn kept(conn: &Connection, account: &str, channel: &str, now: i64) -> anyhow::Result<access::Kept> {
    Ok(policy(conn, account, channel, now)?.kept)
}

fn member_account(conn: &Connection, member: &str) -> rusqlite::Result<Option<String>> {
    conn.prepare_cached("SELECT account_id FROM member WHERE id = ?1")?
        .query_row([member], |r| r.get(0))
        .optional()
        .map(Option::flatten)
}

fn string_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// D-098, private chats in a DM space (D-155): an account whose members a chat is kept
/// to (`member_ids`) speaks there only as them; `member_ids` names only members of the space's
/// accounts; and only an account changes which of its own members are listed, so the other side
/// can't open someone's private chat to the rest of their system. `Some(reason)`: refused. G7 for a
/// write (ACCESS.md §2.10), judged at `now` (formerly `perms::private_chat`).
pub(crate) fn speaker_denial(
    conn: &Connection,
    author: &str,
    o: &Op,
    space: &str,
    kind: Option<&str>,
    now: i64,
) -> anyhow::Result<Option<String>> {
    let p = &o.payload;
    let k = o.kind.as_str();
    if matches!(k, "channel.create" | "channel.set") {
        // D-155: `member_ids` has no effect outside a DM space, so this half runs only there.
        if kind != Some("dm") {
            return Ok(None);
        }
        let Some(listed) = p.get("member_ids") else { return Ok(None) };
        let listed = string_list(Some(listed));
        for id in &listed {
            // a member not projected yet is left alone, like any early reference
            if let Some(account) = member_account(conn, id)?
                && !crate::access::rights::is_member(conn, &account, space)?
            {
                return Ok(Some("a private chat can only name members of the accounts in it".into()));
            }
        }
        if let Some(channel) = o.entity() {
            let before: Option<Option<String>> = conn
                .prepare_cached("SELECT member_ids FROM channel WHERE id = ?1")?
                .query_row([channel], |r| r.get(0))
                .optional()?;
            // Create is a field-level LWW upsert too. A fresh op id targeting an existing
            // channel must preserve the peer's entries exactly as a set would. A first create
            // may still name either side, and an omitted list does not write this field.
            let Some(before) = before else { return Ok(None) };
            let before = string_list(before.and_then(|s| serde_json::from_str::<Value>(&s).ok()).as_ref());
            let others = |ids: &[String]| -> rusqlite::Result<std::collections::BTreeSet<String>> {
                let mut out = std::collections::BTreeSet::new();
                for id in ids {
                    if member_account(conn, id)?.as_deref() != Some(author) {
                        out.insert(id.clone());
                    }
                }
                Ok(out)
            };
            if others(&before)? != others(&listed)? {
                return Ok(Some("only an account changes which of its members a private chat is kept to".into()));
            }
        }
        return Ok(None);
    }
    let Some(channel) = crate::access::state::chat_target(conn, o)? else { return Ok(None) };
    let dm = kind == Some("dm");
    // D-155/D-264: a shared chat has no speaker rule but an exclusion's. `chat_policy` answers a
    // shared chat for an author without exclusions from the walk alone (D3 r10: this was the
    // write path's own shortcut; it is now the one copy, shared with fan-out and delivery).
    let policy = policy(conn, author, &channel, now)?;
    if matches!(policy.speakers, access::Speakers::Closed) {
        // A truly unprojected channel is an early reference. An existing channel whose policy
        // is closed (including a broken thread or a deleted space) refuses every write here.
        // Outside a DM, `read_only` answered every chat that is not available first (D-271);
        // what is left is a chain `read_only` could not read, which is closed too.
        let exists: bool = conn
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM channel WHERE id = ?1)")?
            .query_row([&channel], |r| r.get(0))?;
        return Ok(exists.then(|| refusal(dm)));
    }
    // §4.11: the stored speakers are read through the author's lineage at the same `now` as the
    // policy (core's one rule for recorded attribution; the reference's G7 asks it too)
    let units = attribution(conn, o)?;
    let allowed = policy.speakers.allows_recorded(lineage(conn, author)?.as_ref(), &units, now);
    Ok((!allowed).then(|| refusal(dm)))
}

/// Who the record `o` projects speaks as, read from the pure core fold (`chorus_core::model::fold_message`)
/// for messages and from `member_id` for reactions (D3 r5 Astra 2, Opus M2, D3 r7 Group C):
///
/// - For `message.send`, `message.forward`, and `message.edit`: folds all existing applied ops
///   for the message entity together with `o` through `chorus_core::model::project`, respecting
///   per-field LWW clocks (so an offline edit whose `segments` lose LWW while `text` wins is judged
///   against the surviving stored speakers). An edit can't change a message's `authors` or
///   `attachments` (D-227, ENCRYPTION §3.3: sealed fields bind the creating op's values), so the fold
///   keeps the creating op's `authors` and the implicit segment made from them; an edit attributes
///   words only through `segments`. Empty author strings are filtered out so `""` counts as
///   unattributed (D-272).
/// - For `reaction.add` / `reaction.remove`: `payload.member_id`.
fn attribution(conn: &Connection, o: &Op) -> anyhow::Result<Vec<Vec<String>>> {
    let p = &o.payload;
    Ok(match o.kind.as_str() {
        "message.send" | "message.forward" | "message.edit" => {
            let id = crate::access::subject::of(o).unwrap_or_default();
            let existing = if id.is_empty() { Vec::new() } else { crate::oplog::for_entity(conn, id)? };
            chorus_core::model::fold_message(existing.iter(), o, id).attribution
        }
        "reaction.add" | "reaction.remove" => {
            vec![
                p.get("member_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .into_iter()
                    .collect(),
            ]
        }
        _ => Vec::new(),
    })
}

/// The refusal text. In a DM it is D-098's (§5.7 reuses it for an exclusion there): the chat is
/// kept to some of the author's members, or cannot be read at all. Outside a DM the only speaker
/// rule is D-264's exclusion, and a shared room is not a private chat, so D-098's sentence would be
/// false there (D3 r3 finding 6).
fn refusal(dm: bool) -> String {
    if dm {
        "this private chat is kept to some of your members: only they can speak here".into()
    } else {
        "this chat is closed to some of your members: they can't speak here".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The revision a bump of `o` chains onto `prev` (production digests the op once per bump).
    fn chained_rev(prev: &str, o: &Op) -> String {
        super::chained_rev(prev, &stored_op_digest(o))
    }
    use chorus_core::hlc::Hlc;
    use serde_json::json;

    fn op(kind: &str, scope: &str, entity: &str, payload: Value, seq: i64) -> Op {
        Op {
            id: format!("op-{seq}"),
            kind: kind.into(),
            v: 1,
            scope: scope.into(),
            entity_id: Some(entity.into()),
            hlc: Hlc::new(1, 0, 1),
            device_at: 1,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: chorus_core::time::TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload,
            seq: Some(seq),
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        }
    }

    /// ACCESS-0 (D-448, ACCESS.md §5.1): every kind `chorus_core::op::CATALOGUE` allows must be
    /// classified here, so a new op kind cannot invalidate nothing by accident.
    #[test]
    fn every_catalogue_kind_is_classified() {
        let unknown: Vec<&str> =
            chorus_core::op::CATALOGUE.iter().map(|k| k.kind).filter(|k| classified(k).is_none()).collect();
        assert!(unknown.is_empty(), "no `classified` arm for: {unknown:?}");
        // a kind outside the catalogue is never classified either (the table lists only real kinds)
        assert_eq!(classified("no.such_kind"), None);
    }

    /// Only the prefs `identity_load::load` reads as `Config` bump it; `chat_hidden:`,
    /// `notify_member:` and the rest reach no stage.
    #[test]
    fn only_the_identity_prefs_change_the_config_revision() {
        let touch = |key: Value| classify(&op("pref.set", "account:a", "p", json!({"key": key}), 1));
        for key in [
            "chat_exclude:c1",
            "chat.hide_private",
            "identity.fronting_layers",
            "identity.limit",
            "member_subsystem:m1",
        ] {
            assert_eq!(touch(json!(key)), Touch::Config, "{key} is a `Config` input");
        }
        for key in ["chat_hidden:c1", "notify_member:m1.dms", "notify_channel:c1", "follow_ceiling"] {
            assert_eq!(touch(json!(key)), Touch::Nothing, "{key} reaches no stage");
        }
        // a payload with no key, or a non-string one, is not an identity pref
        assert_eq!(classify(&op("pref.set", "account:a", "p", json!({}), 1)), Touch::Nothing);
        assert_eq!(classify(&op("pref.set", "account:a", "p", json!({"key": 3}), 1)), Touch::Nothing);
    }

    /// ACCESS-0 (Neon r2 finding 2): a timed row bounds how long a cached answer holds, and stage 4's
    /// memo must respect that interval too. `timed_bounds` ignored `config.relations` entirely and
    /// always considered `TimeRules::default().covered_until == 0`, clamping the interval to `[0, …)`
    /// and letting a stale `Kept::Closed` answer survive a timed boundary.
    #[test]
    fn answer_memo_and_timed_bounds_respect_timed_config_edges() {
        let config = Config {
            account_id: "a".into(),
            relations: vec![chorus_core::identity::Relation {
                id: "r".into(),
                type_id: "see".into(),
                since_at: Some(200),
                until_at: Some(400),
                ..chorus_core::identity::Relation::default()
            }],
            ..Config::default()
        };
        assert_eq!(
            chorus_core::identity::timed_bounds(&config, 100),
            (i64::MIN, 200),
            "before the relation: only its start bounds"
        );
        assert_eq!(chorus_core::identity::timed_bounds(&config, 300), (200, 400), "inside it: both edges bound");

        // stage 4: an answer memoized for [100, 200) must not answer at 250, even though no op moved
        // a counter — the re-resolved [200, MAX) interval changes the policy (Closed -> Open)
        CACHES.with(|c| *c.borrow_mut() = Caches::default());
        let conn = crate::db::open_memory().unwrap();
        let chats: Rc<access::Chats> = Rc::new(std::collections::BTreeMap::from([(
            "ch".to_string(),
            access::Chat {
                id: "ch".into(),
                kind: access::ChannelKind::Text,
                space: access::SpaceKind::Shared,
                listed: Ok(Vec::new()),
                thread_parent_channel: None,
                archived: false,
                deleted: false,
            },
        )]));
        CACHES.with(|c| {
            let mut c = c.borrow_mut();
            c.chats.insert(
                0,
                ChatsEntry { generation: "gen".into(), space_id: "s".into(), seq: 7, op_id: "op-s".into(), chats },
            );
            c.answers.insert(
                0,
                AnswerEntry {
                    generation: "gen".into(),
                    account: "a".into(),
                    config_seq: 3,
                    config_op_id: "op-c".into(),
                    presence_seq: 4,
                    presence_op_id: "op-p".into(),
                    space_id: "s".into(),
                    chats_seq: 7,
                    chats_op_id: "op-s".into(),
                    channel: "ch".into(),
                    valid_from: 100,
                    valid_until: 200,
                    policy: CLOSED,
                },
            );
        });
        // at 250: an empty legacy system, so stage 4 reads only the chats row and the counters
        let system = System::legacy("a", Vec::new());
        let presence = Current { resolved: system.resolve(), system };
        let moment = chorus_core::identity::Moment { at: 250, presence: &presence, reader: None };
        let resolution = Rc::new(chorus_core::identity::resolve(&config, &moment));
        let policy = answer_stage4(
            &conn,
            "gen",
            "a",
            (3, "op-c", 4, "op-p"),
            "s",
            7,
            "op-s",
            "ch",
            250,
            200,
            i64::MAX,
            &Rc::new(config.clone()),
            &resolution,
            ReadableSpace,
        )
        .unwrap();
        assert_eq!(policy, OPEN, "a timed boundary must invalidate stage 4's memo");
        let memoized = CACHES.with(|c| {
            c.borrow()
                .answers
                .iter()
                .find(|e| e.channel == "ch")
                .map(|e| (e.valid_from, e.valid_until, e.policy.clone()))
        });
        assert_eq!(memoized, Some((200, i64::MAX, OPEN)), "and the new interval is what is memoized");
    }

    fn identity_entry(generation: &str, account: &str, config_seq: i64, presence_seq: i64) -> IdentityEntry {
        let config = Rc::new(Config::default());
        let system = System::legacy(account, Vec::new());
        let presence = Current { resolved: system.resolve(), system };
        let moment = chorus_core::identity::Moment { at: 0, presence: &presence, reader: None };
        IdentityEntry {
            generation: generation.into(),
            account: account.into(),
            config_seq,
            config_op_id: format!("c{config_seq}"),
            presence_seq,
            presence_op_id: format!("p{presence_seq}"),
            valid_from: i64::MIN,
            valid_until: i64::MAX,
            resolution: Rc::new(chorus_core::identity::resolve(&config, &moment)),
            config,
            graph: Default::default(),
        }
    }

    /// ACCESS-0 (Neon r2 finding 7): a hit promotes (these are LRUs, not FIFOs), 50 follow-up
    /// recipients fit, and one account's revision churn keeps only its two newest revisions.
    #[test]
    fn the_identity_lrus_promote_hits_and_cap_one_accounts_revisions() {
        CACHES.with(|c| *c.borrow_mut() = Caches::default());
        const { assert!(IDENTITY_LRU >= 50, "the identity LRU must cover fanout_50_accounts") };
        const { assert!(FRONTS_LRU >= 50, "one boundary list per recipient of a 50-way fan-out") };
        const { assert!(ANSWERS_LRU >= 128, "the stage-4 memo holds a fan-out's channels at once") };

        for i in 0..50 {
            put_identity(identity_entry("g", &format!("a{i:02}"), 1, 1));
        }
        assert_eq!(CACHES.with(|c| c.borrow().identity.len()), 50, "a 50-recipient fan-out fits");
        assert!(cached_identity("g", "a00", (1, "c1", 1, "p1"), 0).is_some(), "the first entry is usable");
        assert_eq!(CACHES.with(|c| c.borrow().identity[0].account.clone()), "a00", "a hit is promoted to the front");

        for i in 50..65 {
            put_identity(identity_entry("g", &format!("a{i:02}"), 1, 1));
        }
        let accounts: Vec<String> = CACHES.with(|c| c.borrow().identity.iter().map(|e| e.account.clone()).collect());
        assert_eq!(accounts.len(), IDENTITY_LRU);
        assert!(accounts.iter().any(|a| a == "a00"), "the promoted entry survived the eviction");
        assert!(!accounts.iter().any(|a| a == "a01"), "the oldest unpromoted entry went instead: {accounts:?}");

        // one account switching fronts 32 times keeps only its two newest revisions ...
        for seq in 2..34 {
            put_identity(identity_entry("g", "busy", 1, seq));
        }
        let busy: Vec<i64> = CACHES
            .with(|c| c.borrow().identity.iter().filter(|e| e.account == "busy").map(|e| e.presence_seq).collect());
        assert_eq!(busy, vec![33, 32], "the two newest revisions, most recent first");
        // ... and the other accounts stay in the cache
        let others = CACHES.with(|c| c.borrow().identity.iter().filter(|e| e.account != "busy").count());
        assert!(others >= 47, "the busy account evicted everyone else: {others}");

        for seq in 2..34 {
            put_front(FrontEntry {
                generation: "g".into(),
                account: "busy".into(),
                presence_seq: seq,
                presence_op_id: format!("p{seq}"),
                latest: i64::MIN,
            });
        }
        let fronts: Vec<i64> =
            CACHES.with(|c| c.borrow().fronts.iter().filter(|e| e.account == "busy").map(|e| e.presence_seq).collect());
        assert_eq!(fronts, vec![33, 32], "the front cache caps the same way: {fronts:?}");
        CACHES.with(|c| *c.borrow_mut() = Caches::default());
    }

    fn chats(conn: &Connection) -> (i64, String) {
        conn.query_row("SELECT chats_seq, chats_op_id FROM space WHERE id = 's'", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
    }

    fn cache(conn: &Connection) -> (i64, String, i64, String) {
        conn.query_row(
            "SELECT config_seq, config_op_id, presence_seq, presence_op_id FROM identity_cache WHERE account_id = 'a'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap()
    }

    /// `after_project` writes one counter pair per op and leaves every other column alone; `config`
    /// stays NULL (the resolved `Config` lives in the process LRU: a read handle may run this under
    /// `PRAGMA query_only`, which must never write it). The revision ids are chained
    /// ([`chained_rev`]), so the assertion walks the same chain the projector builds (Opus r3 M1).
    #[test]
    fn only_a_held_resolution_invalidates_both_identity_inputs() {
        let bumped = |v: u32| {
            let mut c = crate::db::open_memory().unwrap();
            crate::db::migrate(&mut c).unwrap();
            let review = Op { v, ..op("front.review_resolve", "account:a", "r", json!({}), 17) };
            after_project(&c, &review).unwrap();
            (cache(&c), chained_rev("", &review))
        };
        let (cache, revision) = bumped(1);
        assert_eq!(cache, (0, String::new(), 17, revision), "v1 answers a D-037 card: no remap depends on it");
        let (cache, revision) = bumped(2);
        assert_eq!(cache, (17, revision.clone(), 17, revision), "v2 can let a held remap in");
    }

    #[test]
    fn the_projector_bumps_only_the_counters_an_op_changes() {
        let mut c = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut c).unwrap();
        c.execute("INSERT INTO space(id, kind, owner_account_id, created_at) VALUES ('s','internal','a',0)", [])
            .unwrap();
        c.execute("INSERT INTO channel(id, space_id, kind, name, created_at) VALUES ('c','s','text','c',0)", [])
            .unwrap();

        // an ordinary message is nobody's parent: nothing at all, no row even
        after_project(&c, &op("message.send", "space:s", "m1", json!({}), 1)).unwrap();
        let rows: i64 = c.query_row("SELECT count(*) FROM identity_cache", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "a message created an identity_cache row");
        assert_eq!(chats(&c), (0, String::new()));

        // a front op bumps presence only
        let f1 = op("front.switch", "account:a", "f1", json!({}), 2);
        let p2 = chained_rev("", &f1);
        after_project(&c, &f1).unwrap();
        assert_eq!(cache(&c), (0, String::new(), 2, p2.clone()));
        // a member op bumps config only, keeping presence
        let m1 = op("member.set", "account:a", "m1", json!({}), 3);
        let c3 = chained_rev("", &m1);
        after_project(&c, &m1).unwrap();
        assert_eq!(cache(&c), (3, c3.clone(), 2, p2.clone()));
        // a non-identity pref changes nothing
        after_project(&c, &op("pref.set", "account:a", "p1", json!({"key": "chat_hidden:c"}), 4)).unwrap();
        assert_eq!(cache(&c), (3, c3.clone(), 2, p2.clone()));
        // an identity pref does, and chains the config revision it found
        let c5 = chained_rev(&c3, &op("pref.set", "account:a", "p2", json!({"key": "chat_exclude:c"}), 5));
        after_project(&c, &op("pref.set", "account:a", "p2", json!({"key": "chat_exclude:c"}), 5)).unwrap();
        assert_eq!(cache(&c), (5, c5.clone(), 2, p2.clone()));
        // a channel op bumps its space's chats
        let ch6 = op("channel.set", "space:s", "c", json!({}), 6);
        let s6 = chained_rev("", &ch6);
        after_project(&c, &ch6).unwrap();
        assert_eq!(chats(&c), (6, s6.clone()));
        // a message nobody waits under changes nothing ...
        after_project(&c, &op("message.send", "space:s", "m2", json!({}), 7)).unwrap();
        assert_eq!(chats(&c), (6, s6.clone()));
        // ... but the one a thread is waiting for fills it
        c.execute(
            "INSERT INTO channel(id, space_id, kind, name, parent_message_id, created_at)
             VALUES ('t','s','thread','t','m3',0)",
            [],
        )
        .unwrap();
        let m8 = op("message.send", "space:s", "m3", json!({}), 8);
        let s8 = chained_rev(&s6, &m8);
        after_project(&c, &m8).unwrap();
        assert_eq!(chats(&c), (8, s8.clone()));
        // a config op outside an account scope (it never validates) still writes nothing
        after_project(&c, &op("member.set", "space:s", "m1", json!({}), 9)).unwrap();
        assert_eq!(cache(&c), (5, c5.clone(), 2, p2.clone()));
        // remap ops change `Config.lineage` and bump config only (I3f)
        let rm12 = op("remap.create", "account:a", "r1", json!({}), 12);
        let c12 = chained_rev(&c5, &rm12);
        after_project(&c, &rm12).unwrap();
        assert_eq!(cache(&c), (12, c12.clone(), 2, p2.clone()));
        let rr13 = op("remap.reverse", "account:a", "r1", json!({"reversed": true}), 13);
        let c13 = chained_rev(&c12, &rr13);
        after_project(&c, &rr13).unwrap();
        assert_eq!(cache(&c), (13, c13, 2, p2));
        // a space's own row is stage 4's too: a second create is an LWW upsert that can change the
        // space's kind (and with it every chat's D-098/D-264 branch) without touching a channel
        let sp10 = op("space.create", "space:s", "s", json!({"kind": "dm"}), 10);
        let s10 = chained_rev(&s8, &sp10);
        after_project(&c, &sp10).unwrap();
        assert_eq!(chats(&c), (10, s10.clone()));
        let sp11 = op("space.set", "space:s", "s", json!({"name": "Renamed"}), 11);
        let s11 = chained_rev(&s10, &sp11);
        after_project(&c, &sp11).unwrap();
        assert_eq!(chats(&c), (11, s11));

        let config: Option<String> =
            c.query_row("SELECT config FROM identity_cache WHERE account_id = 'a'", [], |r| r.get(0)).unwrap();
        assert!(config.is_none(), "the row's `config` is the writer's alone (NULL in slice 0)");
        let version: i64 =
            c.query_row("SELECT version FROM identity_cache WHERE account_id = 'a'", [], |r| r.get(0)).unwrap();
        assert_eq!(version, chorus_core::identity::CONFIG_VERSION, "a bump stamps the Config shape (IDENTITY §3.4)");
    }

    /// ACCESS-0 (Opus r4 M1′): the chain names the op **as stored**. An op id does not determine a
    /// stored row — the server re-stamps `occurred_at` on every attempt, and a client's outbox may
    /// resend an id with a coalesced payload — so every field the readers fold is in the digest.
    #[test]
    fn the_revision_is_the_stored_row_not_the_op_id() {
        let base = op("front.switch", "account:a", "f1", json!({"entries": []}), 1);
        let same = base.clone();
        assert_eq!(stored_op_digest(&base), stored_op_digest(&same), "one stored row, one digest");
        assert_eq!(chained_rev("", &base), chained_rev("", &same));

        let mut restamped = base.clone();
        restamped.occurred_at = Some(9_000);
        let mut repayloaded = base.clone();
        repayloaded.payload = json!({"entries": [{"subject_id": "am"}]});
        let mut rehlc = base.clone();
        rehlc.hlc = Hlc::new(2, 0, 9);
        let mut rekinded = base.clone();
        rekinded.kind = "front.define".into();
        // the pref projection keys on the op's account, not its scope (ACCESS-0 r4 N1)
        let mut reaccounted = base.clone();
        reaccounted.account_id = Some("another".into());
        for (why, other) in [
            ("a re-stamped time", &restamped),
            ("a changed payload", &repayloaded),
            ("another HLC", &rehlc),
            ("another kind", &rekinded),
            ("another account", &reaccounted),
        ] {
            assert_ne!(stored_op_digest(&base), stored_op_digest(other), "{why} must be another digest");
            assert_ne!(chained_rev("", &base), chained_rev("", other), "{why} must be another revision");
        }
        // `seq` is the log's rowid, handed out again after a rollback: not part of the row's identity
        let mut resequenced = base.clone();
        resequenced.seq = Some(4242);
        assert_eq!(stored_op_digest(&base), stored_op_digest(&resequenced), "the seq is not the row");
        // and the chain still names the whole sequence, not just the last row
        assert_ne!(
            chained_rev(&chained_rev("", &restamped), &base),
            chained_rev(&chained_rev("", &repayloaded), &base),
            "the same last op over another prefix is another history"
        );
    }
}
