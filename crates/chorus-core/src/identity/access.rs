//! Stage 4: access — chats, speakers, side and profile posts (§1.3, §2, §5.6, §5.7).
//!
//! Every answer here is "today's" answer for an account with no new record: D-097 s members'
//! private chats, D-098 s private chats in a DM, D-110 s recursion into a subsystem and never
//! upward, D-155 (D-097/D-098 apply to internal and DM spaces only, never to a shared space, and
//! Read as never opens a D-098 chat), D-102/D-103 side. The `kept` set is `perms::kept_to`:
//! `member_ids` in their listed order, then everyone inside a subsystem listed there, discovered
//! breadth-first — which is exactly `with_parts` s append order.
//!
//! §5.7 chat exclusions (`chat_exclude:<channel>`, D-189/D-264) are applied here through lineage
//! (`Current`), thread parent chains and `inseparable` closure: hard outside our own space, soft
//! in internal chats. `Excluded`, `closed_for_us` and lineage are named where they belong.

use crate::map::{Map as BTreeMap, Set as BTreeSet};

use serde::{Deserialize, Serialize};

use super::expand::{Counted, Entry, Pool, Walk, reach};
use super::lineage::{self, Reading};
use super::{Config, Effect, Reason};

/// D-442: threads nest at most this many levels under a root channel (root = depth 0, threads at
/// depths 1..=32). The server refuses `channel.create` past it and fails closed on a pre-existing
/// chain past it, so the device-side resolver below must answer the same way: this is the ONE
/// definition (`crates/chorus-server/src/ancestry.rs` re-exports it rather than restating 32).
pub const MAX_THREAD_DEPTH: usize = 32;

/// IDENTITY §3.2/§5.7: the account pref key prefix for a channel's exclusions
/// (`chat_exclude:<channel>`). One constant for validation and ownership; the loaders read the
/// same key.
pub const CHAT_EXCLUDE_PREFIX: &str = "chat_exclude:";

/// The channel id a `chat_exclude:<channel>` pref key names, or `None` for another key or an
/// empty channel id. The channel suffix is a non-empty string (IDENTITY §3.2, R2c).
pub fn chat_exclude_channel(key: &str) -> Option<&str> {
    key.strip_prefix(CHAT_EXCLUDE_PREFIX).filter(|channel| !channel.is_empty())
}

/// The shape a new `pref.set` of a `chat_exclude:<channel>` key must have (IDENTITY §3.2, §5.7):
/// `null` (clear) or a list of non-empty member ids. `[]` is a valid empty list and duplicates are
/// kept as written, matching the other member-id list fields.
pub fn chat_exclude_shape_problem(value: &serde_json::Value) -> Option<&'static str> {
    match value {
        serde_json::Value::Null => None,
        serde_json::Value::Array(ids) => {
            if ids.iter().all(|id| id.as_str().is_some_and(|id| !id.is_empty())) {
                None
            } else {
                Some("every chat_exclude entry must be a non-empty member id")
            }
        }
        _ => Some("chat_exclude must be a list of member ids or null"),
    }
}

/// §1.2: channels live in `space:` scopes, so they are passed beside `Config` (§1.7).
pub type Chats = BTreeMap<String, Chat>;

/// §1.3 (D-265): who a message's `members` audience is for. `Any` only when the message has no
/// `members` audience; a `members` list always gives `Only`, even when it reads as nobody (an empty
/// `Only` is "restricted to nobody", never "unrestricted").
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Readers {
    Any,
    Only(Vec<String>),
}

/// §1.2. A malformed `member_ids` is a distinct state, never an empty (unrestricted) list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Malformed;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    #[default]
    Text,
    /// A chat among members (D-097) or a private D-098 chat.
    MemberDm,
    /// A thread is as private as its parent's channel.
    Thread,
    /// Any other kind: not a member chat, so it never limits.
    #[serde(other)]
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpaceKind {
    /// The system's own space (D-097).
    #[default]
    Internal,
    /// A one-to-one space with another account: D-098 guided by D-155.
    Dm,
    /// A shared space: `member_ids` never limits there (D-155).
    Shared,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chat {
    pub id: String,
    #[serde(default)]
    pub kind: ChannelKind,
    #[serde(default)]
    pub space: SpaceKind,
    /// The chat's own listed members (our side only; other accounts' ids never limit us).
    #[serde(default = "unlisted", with = "listed")]
    pub listed: Result<Vec<String>, Malformed>,
    #[serde(default)]
    pub thread_parent_channel: Option<String>,
    /// The channel row's own flags. `CurrentView::channel` hides an archived or deleted channel
    /// (and everything under it) before anything else, so stage 4 does too.
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub deleted: bool,
}

fn unlisted() -> Result<Vec<String>, Malformed> {
    Ok(Vec::new())
}

impl Default for Chat {
    fn default() -> Self {
        Chat {
            id: String::new(),
            kind: ChannelKind::Text,
            space: SpaceKind::Internal,
            listed: Ok(Vec::new()),
            thread_parent_channel: None,
            archived: false,
            deleted: false,
        }
    }
}

/// §1.2 writes `listed` as a `Result`; JSON has no `Err`, so a list of strings is `Ok` and
/// anything else — `null`, a number, an object, a non-string element — is `Malformed`.
mod listed {
    use super::Malformed;
    use serde::ser::Error as _;
    use serde::{Deserialize, Serialize};
    use serde_json::Value;

    pub fn serialize<S: serde::Serializer>(v: &Result<Vec<String>, Malformed>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Ok(ids) => ids.serialize(s),
            Err(_) => Err(S::Error::custom("a malformed member list has no JSON form")),
        }
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Result<Vec<String>, Malformed>, D::Error> {
        let v = Value::deserialize(d)?;
        let Some(items) = v.as_array() else { return Ok(Err(Malformed)) };
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            match item.as_str() {
                Some(id) => out.push(id.to_string()),
                None => return Ok(Err(Malformed)),
            }
        }
        Ok(Ok(out))
    }
}

/// §1.3.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChatAccess {
    pub visible: bool,
    /// Display ids for the chat. Permission and notification consumers use [`server_chat_policy`].
    pub kept: Vec<String>,
    /// Display ids for a D-098 composer. Use [`may_speak`] for an access decision.
    pub speakers: Vec<String>,
    /// Our listed members all ended and nobody stands in for them (§4.5).
    pub closed_for_us: bool,
    pub why: Vec<Reason>,
}

impl ChatAccess {
    fn hidden(why: Vec<Reason>) -> Self {
        ChatAccess { visible: false, kept: Vec::new(), speakers: Vec::new(), closed_for_us: false, why }
    }
}

/// Member ids with at least one entry. A restricted policy cannot carry an empty membership.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NonEmptyMembers(Vec<String>);

impl NonEmptyMembers {
    fn from_ids(ids: Vec<String>) -> Option<Self> {
        (!ids.is_empty()).then_some(Self(ids))
    }

    pub fn as_slice(&self) -> &[String] {
        &self.0
    }

    pub fn first(&self) -> &str {
        &self.0[0]
    }
}

/// Whether to consider ordinary notifications, apply D-098's member rule, or stay silent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    Open,
    Members(NonEmptyMembers),
    Closed,
}

/// The speaker restriction, including exclusions in otherwise open chats.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Speakers {
    Open,
    Except(NonEmptyMembers),
    Members(NonEmptyMembers),
    Closed,
}

impl Speakers {
    /// `None` is an unattributed write. It requires a chat without a speaker restriction.
    pub fn allows(&self, member: Option<&str>) -> bool {
        match (self, member) {
            (Self::Open, _) => true,
            (Self::Except(excluded), Some(member)) => !excluded.as_slice().iter().any(|id| id == member),
            (Self::Members(members), Some(member)) => members.as_slice().iter().any(|id| id == member),
            _ => false,
        }
    }

    /// THE rule for a write's stored attribution (D-098, D-264, IDENTITY §4.4, §4.11; I3f r2): may
    /// these recorded speakers stand here at `at`? `units` is the write's attribution (one list
    /// per segment; empty, or an empty unit, is unattributed). Each recorded id is also read
    /// through `lineage` (`Current` at `at`): ops are stored unchanged, so an edit of a message
    /// recorded as Wren, a reaction removed as Wren, or a send from a device that had not seen
    /// Wren → Ember is Ember's.
    ///
    /// - A speaker list (`Members`) admits a recorded id that is itself a speaker (a live choice,
    ///   never mapped a second time: after a swap A ↔ B the chat kept to A is B's, and B is
    ///   chosen) or whose heirs are all speakers (an older record of A). An `ended` id has no heirs
    ///   and stays refused.
    /// - An exclusion (`Except`) is hard on every effective author: the recorded id and each of
    ///   its heirs. An exclusion of Wren moved to Ember, so an offline send as Wren is refused.
    ///
    /// This grants no privilege: the account could already write as the heir.
    pub fn allows_recorded(&self, lineage: &lineage::Lineage, units: &[Vec<String>], at: i64) -> bool {
        let one = |member: &str| -> bool {
            match self {
                Self::Open => true,
                Self::Closed => false,
                Self::Members(_) => {
                    self.allows(Some(member)) || {
                        let heirs = lineage::resolve(lineage, member, 0, at, Reading::Current).ids;
                        !heirs.is_empty() && heirs.iter().all(|h| self.allows(Some(h)))
                    }
                }
                Self::Except(_) => {
                    self.allows(Some(member))
                        && lineage::resolve(lineage, member, 0, at, Reading::Current)
                            .ids
                            .iter()
                            .all(|h| self.allows(Some(h)))
                }
            }
        };
        if units.is_empty() {
            return self.allows(None);
        }
        units.iter().all(|unit| match unit.as_slice() {
            [] => self.allows(None),
            speakers => speakers.iter().all(|s| one(s)),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatPolicy {
    pub kept: Kept,
    pub speakers: Speakers,
}

/// THE "reply as the mentioned member" choice (IDENTITY §4.4, `notify_chat.reply_as_mentioned`;
/// server `activity` and the reference's `notify_payload` both ask it): for each mention of one of
/// `cfg`'s own members, in order, its heirs (`Current` at `at`) that are active, not among the
/// message's `authors` (read through lineage too) and allowed by `speakers`. The first mention
/// with exactly one such heir supplies it; a mention with none, or with two or more (a split whose
/// heirs could each reply), supplies nothing: no suggested reply rather than a guess
/// (I3f r3, Astra r2 4).
pub fn reply_as_mentioned(
    cfg: &Config,
    speakers: &Speakers,
    mentioned: &[String],
    authors: &[String],
    at: i64,
) -> Option<String> {
    let authors = lineage::resolve_current(&cfg.lineage, authors, at);
    for m in mentioned.iter().filter(|m| cfg.members.contains_key(m.as_str())) {
        let mut eligible = lineage::resolve_current(&cfg.lineage, std::slice::from_ref(m), at)
            .into_iter()
            .filter(|h| cfg.members.get(h.as_str()).is_some_and(|rec| rec.active()))
            .filter(|h| !authors.contains(h) && speakers.allows(Some(h)));
        if let (Some(one), None) = (eligible.next(), eligible.next()) {
            return Some(one);
        }
    }
    None
}

/// Client display and the server's switched D-155 paths handle malformed shared lists differently.
#[derive(Clone, Copy)]
enum Membership {
    Strict,
    Server,
}

impl Membership {
    fn ignores_malformed(self, space: SpaceKind) -> bool {
        matches!(self, Self::Server) && matches!(space, SpaceKind::Shared | SpaceKind::Other)
    }
}

pub(super) struct Answer {
    pub(super) access: ChatAccess,
    /// Root chat's listed members after lineage, before reachability.
    pub(super) seeds: Pool,
    determined: bool,
    malformed: bool,
    /// Our members this chat is closed to (§5.7), the chain's exclusions included.
    pub(super) excluded: Vec<String>,
    /// The root channel's space. A thread inherits whether the exclusions are hard.
    pub(super) space: SpaceKind,
    /// D-098: the chat has a real speaker list, even if exclusions remove every speaker.
    speaker_limited: bool,
}

impl Answer {
    /// A chat whose access cannot be read: hidden, nobody kept, nobody may speak.
    fn unknown(why: Vec<Reason>) -> Answer {
        Answer {
            access: ChatAccess::hidden(why),
            seeds: Vec::new(),
            determined: false,
            malformed: false,
            excluded: Vec::new(),
            space: SpaceKind::Internal,
            speaker_limited: false,
        }
    }

    fn into_speakers(self) -> Speakers {
        if !self.determined || self.access.closed_for_us {
            return Speakers::Closed;
        }
        if self.speaker_limited {
            return NonEmptyMembers::from_ids(self.access.speakers).map_or(Speakers::Closed, Speakers::Members);
        }
        if self.space == SpaceKind::Internal {
            return Speakers::Open;
        }
        NonEmptyMembers::from_ids(self.excluded).map_or(Speakers::Open, Speakers::Except)
    }

    /// D-442: the chain was deeper than the server allows, so this is the closed answer every
    /// level above it must pass through unchanged.
    fn is_too_deep(&self) -> bool {
        self.access.why.iter().any(|r| matches!(r, Reason::Default { rule: "too_deep" }))
    }
}

/// §5.7: `chat_exclude:<channel>` for this channel and, for a thread, its parent channel's, the
/// outermost first ("the parent channel's together with its own"), read through lineage
/// (`Current` at `c.at`, §4.4/§5.7). Entries naming members that are not ours are ignored, and an
/// `ended` member's exclusion drops.
pub fn exclusions(cfg: &Config, c: &Counted, chats: &Chats, channel: &str) -> Vec<String> {
    // Only `chat_exclude` entries start the list (the closure below adds to it, never seeds it):
    // with none, there is nothing to find on the chain, so it is not walked (a thread at depth n
    // asks this at each of its n levels, D3 r9).
    if cfg.prefs.chat_exclude.is_empty() {
        return Vec::new();
    }
    let mut chain = vec![channel.to_string()];
    let mut seen = BTreeSet::new();
    seen.insert(channel.to_string());
    let mut next = channel;
    // D-442: never past the cap. A depth-32 chain needs 32 parent hops to reach its root channel
    // (whose `chat_exclude:` row it reads, §5.7); a row one hop further up is never read, and the
    // caller answers `too_deep` for such a chain anyway, so exclusions past the cap widen nothing.
    let mut hops = 0usize;
    while let Some(chat) = chats.get(next) {
        let Some(parent) = chat.thread_parent_channel.as_ref().filter(|_| chat.kind == ChannelKind::Thread) else {
            break;
        };
        if hops >= MAX_THREAD_DEPTH {
            break;
        }
        if !seen.insert(parent.clone()) {
            break;
        }
        chain.push(parent.clone());
        hops += 1;
        next = parent;
    }
    let mut out: Vec<String> = Vec::new();
    for ch in chain.iter().rev() {
        for id in cfg.prefs.chat_exclude.get(ch).into_iter().flatten() {
            if !cfg.members.contains_key(id.as_str()) {
                continue;
            }
            for heir in lineage::resolve(&cfg.lineage, id, 0, c.at, Reading::Current).ids {
                if !out.contains(&heir) {
                    out.push(heir);
                }
            }
        }
    }
    // §5.7: exclusions are closed under `inseparable`; a member inseparable from an excluded one
    // is excluded too. The classes come from stage 3 (§5.3 step 5).
    let mut closed = out.clone();
    for member in &out {
        if let Some(class) = c.inseparable.get(member) {
            for other in class {
                if !closed.contains(other) {
                    closed.push(other.clone());
                }
            }
        }
    }
    closed
}

/// §1.3 stage 4: what one account sees in one channel. `reader` is "Read as" (devices only).
pub fn chat(cfg: &Config, c: &Counted, chats: &Chats, channel: &str, reader: Option<&str>) -> ChatAccess {
    chat_answer(cfg, c, chats, channel, reader).access
}

pub(super) fn chat_answer(cfg: &Config, c: &Counted, chats: &Chats, channel: &str, reader: Option<&str>) -> Answer {
    chat_at(cfg, c, chats, channel, reader, &mut Descent::default(), Membership::Strict)
}

/// One descent into a thread chain: the channels already visited (cycle safety) and how many thread
/// levels have been entered so far (D-442's cap).
#[derive(Default)]
struct Descent {
    seen: BTreeSet<String>,
    levels: usize,
}

/// A change to who is kept, who speaks or who is excluded because of a relation must reach
/// [`ChatBase`] too; debug builds of the preview compare the two.
fn chat_at(
    cfg: &Config,
    c: &Counted,
    chats: &Chats,
    channel: &str,
    reader: Option<&str>,
    walk: &mut Descent,
    membership: Membership,
) -> Answer {
    if !walk.seen.insert(channel.to_string()) {
        // A thread whose parent chain returns to it: never visible, never a loop.
        return Answer::unknown(vec![Reason::ClosedCycle { members: vec![channel.to_string()] }]);
    }
    let Some(chat) = chats.get(channel) else {
        // Not loaded (or gone): nothing to show. §2: `CurrentView` answers the same for a channel
        // its query did not find.
        return Answer::unknown(Vec::new());
    };
    // D-442: threads nest at most [`MAX_THREAD_DEPTH`] levels under a root channel. A thread at
    // depth 1..=32 is answered as its root allows; the 33rd level fails closed, exactly where the
    // server's walk stops (`WalkOutcome::TooDeep`, which `chain_admits` refuses) and refuses
    // `channel.create`. The cycle check above comes first, as the server's does, so a cycle that
    // completes within the cap is still `ClosedCycle`.
    if chat.kind == ChannelKind::Thread && walk.levels >= MAX_THREAD_DEPTH {
        return Answer::unknown(vec![Reason::Default { rule: "too_deep" }]);
    }
    if chat.archived || chat.deleted {
        // `search_view::CurrentView::channel` requires `deleted_at IS NULL AND archived_at IS NULL`
        // on the channel before anything else; nothing is kept, spoken or shown.
        let rule = if chat.deleted { "deleted_channel" } else { "archived_channel" };
        return Answer::unknown(vec![Reason::Default { rule }]);
    }
    if chat.kind == ChannelKind::Thread {
        // §1.2/UI11b and the server's `CurrentView`: a thread's own stored list is checked before
        // its parent message is followed; malformed membership is never unrestricted.
        if chat.listed.is_err() && !membership.ignores_malformed(chat.space) {
            return Answer::unknown(vec![Reason::Default { rule: "malformed" }]);
        }
        let Some(parent) = &chat.thread_parent_channel else {
            return Answer::unknown(vec![Reason::Default { rule: "thread_parent" }]);
        };
        walk.levels += 1;
        let mut answer = chat_at(cfg, c, chats, parent, reader, walk, membership);
        walk.levels -= 1;
        // Past the cap the parent's answer is THE answer: every level above would only repeat
        // `thread_parent`, and `exclusions` past the cap must widen nothing (D-442).
        if answer.is_too_deep() {
            return answer;
        }
        answer.malformed |= chat.listed.is_err();
        answer.access.why.insert(0, Reason::Default { rule: "thread_parent" });
        // §5.7: a thread's exclusions are its parent's together with its own, hard exactly where
        // the parent's are. The parent's answer already carries the parent's part.
        let chain = exclusions(cfg, c, chats, channel);
        for member in &chain {
            if !answer.excluded.contains(member) {
                answer.excluded.push(member.clone());
            }
        }
        // §5.7: a thread is hard exactly as its parent is, whatever its own `space` says (a thread
        // row may carry the default; the parent channel's space is the authority). The parent's
        // answer already carries its space, so it is kept, not recomputed.
        // (`apply_exclusions` does nothing without exclusions or in our own space, so the `here`
        // pool is only built when it will be read.)
        if answer.determined && !answer.excluded.is_empty() && answer.space != SpaceKind::Internal {
            let here = here_pool(cfg, c);
            apply_exclusions(&mut answer, channel, &here, false);
        }
        return answer;
    }

    let malformed = chat.listed.is_err();
    let indeterminate = malformed && !membership.ignores_malformed(chat.space);
    let listed: &[String] = chat.listed.as_ref().map(Vec::as_slice).unwrap_or(&[]);
    let own = own_listed(cfg, listed);
    let (seeds, listed_why) = listed_seeds(cfg, c, &chat.id, &own);
    let limits = matches!(chat.space, SpaceKind::Internal | SpaceKind::Dm) && !malformed;
    let act = c.edges.get(&Effect::Act).map(Vec::as_slice).unwrap_or(&[]);
    let kept_pool: Pool = if limits { kept_pool(c, &seeds) } else { Vec::new() };
    let kept: Vec<String> = kept_pool.iter().map(|e| e.member.clone()).collect();
    // §4.5: all our listed members ended with no maintainer -> hidden and closed for us.
    let closed_for_us = limits && !own.is_empty() && kept.is_empty();
    // A D-098 limit comes from our listed members. Lineage ending or exclusions may empty the
    // resulting speaker set without making the chat open.
    let speaker_limited =
        limits && chat.space == SpaceKind::Dm && keeps(chat.space, chat.kind, listed, !own.is_empty());
    let mut speakers: Vec<String> = if speaker_limited {
        reach(&seeds, Effect::Act, act, Walk::Against).into_iter().map(|e| e.member).collect()
    } else {
        Vec::new()
    };

    // §5.7: inclusion reads `present[access]`; exclusions read recorded `here` only. An inferred
    // access member (a D-263 present edge, for instance) can open a chat but invents no arrival,
    // so it must not trigger an exclusion.
    let here: BTreeSet<&str> = c
        .present
        .get(&cfg.account_id)
        .and_then(|purposes| purposes.get("access"))
        .map(|pool| pool.iter().map(|e| e.member.as_str()).collect())
        .unwrap_or_default();
    let recorded = here_pool(cfg, c);
    let excluded = exclusions(cfg, c, chats, channel);
    let internal = chat.space == SpaceKind::Internal;
    // §5.3 step 5: `act` reaches the speakers "minus exclusions"; a D-098 DM with a kept set keeps
    // its limit even when that empties the list (an empty list is "not limited" only where there is
    // no list at all, §1.2/§5.7).
    if !internal {
        speakers.retain(|m| !excluded.contains(m));
    }
    // The reasons of the answer: each listed member (only where the list limits) plus any lineage
    // steps, then every edge that put an inferred member there, once, then the rule that decided
    // visibility (§1.5).
    let mut why: Vec<Reason> = if limits { listed_why } else { Vec::new() };
    for reason in kept_pool.iter().flat_map(|e| e.why.iter()) {
        if matches!(reason, Reason::Edge { .. }) && !why.contains(reason) {
            why.push(reason.clone());
        }
    }
    let mut decision: Vec<Reason> = Vec::new();
    // §5.7: an exclusion beats any inclusion — the chat is hidden while any excluded member is
    // here, whoever else is — and it is hard only outside our own space (D-264).
    let excluded_here: Vec<&String> = excluded.iter().filter(|m| recorded.contains(m.as_str())).collect();
    let hard = !internal && !excluded.is_empty();
    let visible = if hard && !excluded_here.is_empty() {
        for member in &excluded_here {
            decision.push(Reason::Excluded { chat: channel.to_string(), member: (*member).clone(), via: None });
        }
        false
    } else if indeterminate {
        // UI11b: malformed membership is never an unrestricted list.
        decision.push(Reason::Default { rule: "malformed" });
        false
    } else if closed_for_us {
        // §4.5: our listed members all ended with no maintainer: hidden even when hide_private is
        // off or Read as is set, and nobody in our system may speak.
        decision.push(Reason::Default { rule: "no_longer_present" });
        false
    } else {
        match chat.space {
            SpaceKind::Internal => {
                if !keeps(chat.space, chat.kind, listed, !own.is_empty()) {
                    decision.push(Reason::Default { rule: "not_limited" });
                    true
                } else if !cfg.prefs.hide_private {
                    decision.push(Reason::Default { rule: "hide_private_off" });
                    true
                } else if kept.iter().any(|m| here.contains(m.as_str())) {
                    true
                } else if reader.is_some_and(|r| kept.iter().any(|m| m == r)) {
                    // D-097: reading as one of its members opens it; D-098 (below) never.
                    decision.push(Reason::ReadAs);
                    true
                } else {
                    decision.push(Reason::Default { rule: "hide_private" });
                    false
                }
            }
            SpaceKind::Dm => {
                if speaker_limited {
                    kept.iter().any(|m| here.contains(m.as_str()))
                } else {
                    decision.push(Reason::Default { rule: "not_limited" });
                    true
                }
            }
            // D-155: a shared space's `member_ids` has no such effect.
            SpaceKind::Shared | SpaceKind::Other => {
                decision.push(Reason::Default { rule: "shared_space" });
                true
            }
        }
    };
    why.extend(decision);
    Answer {
        seeds,
        access: ChatAccess { visible, kept, speakers, closed_for_us, why },
        determined: !indeterminate,
        malformed,
        excluded,
        space: chat.space,
        speaker_limited,
    }
}

/// `member → its class`, as [`Counted::inseparable`].
pub(super) type Classes = BTreeMap<String, BTreeSet<String>>;

/// What one chat's answer is made of besides the relations, for a caller that asks the same chat
/// under many graphs (the effect-change preview, D-545). It is read off [`chat_answer`]'s own
/// answer with no relation acting, so threads, spaces, lineage and malformed lists stay that
/// function's business; relations then only add who reaches a seed, and widen the exclusions.
pub(super) struct ChatBase {
    /// The listed members after lineage: the kept and speaking sets grow from these.
    seeds: BTreeSet<String>,
    kept: bool,
    speaker_limited: bool,
    /// Before the `inseparable` closure.
    excluded: Vec<String>,
    internal: bool,
}

impl ChatBase {
    /// `bare` is stage 3 of `cfg` with no row acting.
    pub(super) fn of(cfg: &Config, bare: &Counted, chats: &Chats, channel: &str) -> Self {
        let answer = chat_answer(cfg, bare, chats, channel, None);
        ChatBase {
            kept: !answer.access.kept.is_empty(),
            speaker_limited: answer.speaker_limited,
            internal: answer.space == SpaceKind::Internal,
            excluded: answer.excluded,
            seeds: crate::sort::set(answer.seeds.into_iter().map(|e| e.member)),
        }
    }

    pub(super) fn has_seed(&self, member: &str) -> bool {
        self.seeds.contains(member)
    }

    fn reaches(&self, member: &str, reached: &[&str]) -> bool {
        self.has_seed(member) || reached.iter().any(|to| self.has_seed(to))
    }

    /// Whether the chat is kept to `member`, who reaches `sees` through `see`.
    pub(super) fn keeps(&self, member: &str, sees: &[&str]) -> bool {
        self.kept && self.reaches(member, sees)
    }

    /// Whether `member`, who reaches `acts` through `act`, is one of the chat's listed speakers.
    pub(super) fn speaks(&self, member: &str, acts: &[&str], classes: &Classes) -> bool {
        self.speaker_limited && self.reaches(member, acts) && !self.excludes(member, classes)
    }

    /// Whether the chat is closed to `member` (§5.7); never in our own space.
    pub(super) fn excludes(&self, member: &str, classes: &Classes) -> bool {
        !self.internal
            && self
                .excluded
                .iter()
                .any(|id| id == member || classes.get(id).is_some_and(|class| class.contains(member)))
    }
}

/// The recorded `here` set: Body's recorded `access` seeds, never the expanded `present[access]`
/// pool (§5.7: "exclusions still use recorded `here` only").
fn here_pool<'a>(_cfg: &Config, c: &'a Counted) -> BTreeSet<&'a str> {
    c.here.iter().map(|e| e.member.as_str()).collect()
}

/// §5.7/D-264: an excluded member who is here hides the chat, and in a hard chat the excluded
/// members are never speakers. `hard` for a thread is its parent's answer's rule.
fn apply_exclusions(answer: &mut Answer, channel: &str, here: &BTreeSet<&str>, internal: bool) {
    if answer.excluded.is_empty() || internal {
        return;
    }
    let excluded_here: Vec<String> = answer.excluded.iter().filter(|m| here.contains(m.as_str())).cloned().collect();
    answer.access.speakers.retain(|m| !answer.excluded.contains(m));
    if excluded_here.is_empty() {
        return;
    }
    answer.access.visible = false;
    let mut reasons: Vec<Reason> = excluded_here
        .into_iter()
        .map(|member| Reason::Excluded { chat: channel.to_string(), member, via: None })
        .collect();
    // The decision reasons replace any rule reason already there; kept and speakers stay computed.
    answer.access.why.retain(|r| !matches!(r, Reason::Default { rule } if *rule != "thread_parent"));
    let at = answer
        .access
        .why
        .iter()
        .position(|r| matches!(r, Reason::Default { rule: "thread_parent" }))
        .map_or(answer.access.why.len(), |i| i + 1);
    answer.access.why.splice(at..at, reasons.drain(..));
}

/// §5.7: decisions for the server's notification and write paths, resolved from the full parent
/// chain. Notification suppression uses recorded presence; a speaker exclusion applies even
/// while the excluded member is away.
pub fn server_chat_policy(cfg: &Config, c: &Counted, chats: &Chats, channel: &str) -> ChatPolicy {
    let mut walk = Descent::default();
    let mut answer = chat_at(cfg, c, chats, channel, None, &mut walk, Membership::Server);
    let hidden_by_exclusion =
        answer.space != SpaceKind::Internal && c.here.iter().any(|entry| answer.excluded.contains(&entry.member));
    let kept = if !answer.determined || answer.access.closed_for_us || hidden_by_exclusion {
        Kept::Closed
    } else if answer.speaker_limited {
        NonEmptyMembers::from_ids(std::mem::take(&mut answer.access.kept)).map_or(Kept::Closed, Kept::Members)
    } else {
        Kept::Open
    };
    // Preserve the narrower speaking answer for nested shared threads with a malformed list
    // and an applicable exclusion. A valid shared room or direct thread uses D-155.
    let malformed_nested_shared_thread = walk.seen.len() > 2
        && answer.malformed
        && Membership::Server.ignores_malformed(answer.space)
        && !answer.excluded.is_empty();
    let speakers = if malformed_nested_shared_thread { Speakers::Closed } else { answer.into_speakers() };
    ChatPolicy { kept, speakers }
}

/// §1.3 stage 4: whether a member can speak under the strict, cross-language chat rules.
pub fn may_speak(cfg: &Config, c: &Counted, chats: &Chats, channel: &str, member: &str) -> bool {
    speaker_policy(cfg, c, chats, channel).allows(Some(member))
}

fn speaker_policy(cfg: &Config, c: &Counted, chats: &Chats, channel: &str) -> Speakers {
    chat_at(cfg, c, chats, channel, None, &mut Descent::default(), Membership::Strict).into_speakers()
}

/// §1.3 stage 4 / D-102, D-103: the members whose messages sit on our side when `speakers` speak.
pub fn side(cfg: &Config, c: &Counted, speakers: &[String]) -> BTreeSet<String> {
    let mut out: BTreeSet<String> =
        crate::sort::set(speakers.iter().filter(|m| cfg.members.contains_key(m.as_str())).cloned());
    if out.is_empty() {
        return out;
    }
    let seeds: Pool =
        out.iter().map(|m| Entry { member: m.clone(), layers: Vec::new(), primary: false, why: Vec::new() }).collect();
    let edges = c.edges.get(&Effect::Side).map(Vec::as_slice).unwrap_or(&[]);
    for entry in reach(&seeds, Effect::Side, edges, Walk::Against) {
        out.insert(entry.member);
    }
    out
}

/// Our own members among a chat's `listed` ids (today's `listed_in` joins `member`): archived and
/// deleted ones included, others' never.
pub(super) fn own_listed<'a>(cfg: &Config, listed: &'a [String]) -> Vec<&'a String> {
    listed.iter().filter(|id| cfg.members.contains_key(id.as_str())).collect()
}

/// D-097/D-098: whether a chat's well-formed `listed` keeps it to some of our members. In our own
/// space a member DM or any list does; in a DM space a list naming one of ours (`own`) does; in a
/// shared space `member_ids` has no such effect (D-155). The one rule [`chat_at`] and
/// [`kept_open`] both read.
fn keeps(space: SpaceKind, kind: ChannelKind, listed: &[String], own: bool) -> bool {
    match space {
        SpaceKind::Internal => kind == ChannelKind::MemberDm || !listed.is_empty(),
        SpaceKind::Dm => own,
        SpaceKind::Shared | SpaceKind::Other => false,
    }
}

/// Whether [`keeps`] could hold for some account: `false` means the chat is open to every reader
/// whoever its listed members are, so a caller need not resolve anyone to answer [`kept_open`].
pub fn may_keep(space: SpaceKind, kind: ChannelKind, listed: &[String]) -> bool {
    keeps(space, kind, listed, !listed.is_empty())
}

/// The kept set's seeds: our listed members `own` read through lineage (`Current` at `c.at`,
/// §4.4), each once, with the reasons (the listing, then the lineage steps); once all of them have
/// ended, whoever stands in for them (§4.5, [`lineage::stand_in`]).
fn listed_seeds(cfg: &Config, c: &Counted, chat: &str, own: &[&String]) -> (Pool, Vec<Reason>) {
    let mut seeds: Pool = Vec::new();
    let mut seen_seeds: BTreeSet<String> = BTreeSet::new();
    let mut listed_why: Vec<Reason> = Vec::new();
    for m in own {
        let listed_reason = Reason::Listed { chat: chat.to_string(), member: (*m).clone() };
        listed_why.push(listed_reason.clone());
        let (paths, step_why) = lineage::paths_and_why(&cfg.lineage, m, 0, c.at, Reading::Current);
        for reason in step_why {
            if !listed_why.contains(&reason) {
                listed_why.push(reason);
            }
        }
        for (heir, steps) in paths {
            if seen_seeds.insert(heir.clone()) {
                let mut why = vec![listed_reason.clone()];
                why.extend(steps);
                seeds.push(Entry { member: heir, layers: Vec::new(), primary: false, why });
            }
        }
    }
    if seeds.is_empty() {
        for (member, why) in lineage::stand_in(&cfg.lineage, &|id| cfg.has_member(id), own, c.at) {
            for reason in &why {
                if !listed_why.contains(reason) {
                    listed_why.push(reason.clone());
                }
            }
            seeds.push(Entry { member, layers: Vec::new(), primary: false, why });
        }
    }
    (seeds, listed_why)
}

/// §4.4/§5.7: the kept set from its seeds, everyone reaching them through `Effect::See`.
fn kept_pool(c: &Counted, seeds: &Pool) -> Pool {
    let see = c.edges.get(&Effect::See).map(Vec::as_slice).unwrap_or(&[]);
    reach(seeds, Effect::See, see, Walk::Against)
}

/// D-097/D-098, THE kept-chat predicate for a reader that brings its own front (D-443): open when
/// the chat keeps nothing ([`keeps`]), otherwise while `front` holds one of its kept set, which is
/// [`chat_at`]'s own (lineage, then `see`). Unlike [`chat`] it reads no `hide_private` and no "Read
/// as": search and the REST readers always use the recorded current front. `listed` is one hop's
/// well-formed `member_ids`; the caller handles a malformed list and the thread chain.
pub fn kept_open(
    cfg: &Config,
    c: &Counted,
    chat: &str,
    space: SpaceKind,
    kind: ChannelKind,
    listed: &[String],
    front: impl Fn(&str) -> bool,
) -> bool {
    let own = own_listed(cfg, listed);
    if !keeps(space, kind, listed, !own.is_empty()) {
        return true;
    }
    let (seeds, _) = listed_seeds(cfg, c, chat, &own);
    kept_pool(c, &seeds).iter().any(|e| front(&e.member))
}

/// §1.3 stage 4 / D-265: who a message's `members` audience reaches. No `members` audience is
/// `Any`; a list is read through lineage (`Current` at `c.at`, §4.4) and then everyone reaching a
/// listed member through `see_messages` edges, the listed members first in their own order. `see`
/// and `present` never widen an audience (`see_messages` is the one widening path, §1.4). If every
/// listed member has ended, the result is `Readers::Only([])` (never `Readers::Any`).
pub fn audience(cfg: &Config, c: &Counted, listed: Option<&[String]>) -> Readers {
    let Some(listed) = listed else { return Readers::Any };
    let mut seen = BTreeSet::new();
    let mut seeds: Pool = Vec::new();
    for id in listed.iter().filter(|id| cfg.members.contains_key(id.as_str())) {
        for heir in lineage::resolve(&cfg.lineage, id, 0, c.at, Reading::Current).ids {
            if seen.insert(heir.clone()) {
                seeds.push(Entry { member: heir, layers: Vec::new(), primary: false, why: Vec::new() });
            }
        }
    }
    let edges = c.edges.get(&Effect::SeeMessages).map(Vec::as_slice).unwrap_or(&[]);
    Readers::Only(reach(&seeds, Effect::SeeMessages, edges, Walk::Against).into_iter().map(|e| e.member).collect())
}

/// §1.3 stage 4 / §5.9 / D-441: the authors `member`'s profile lists on our own devices:
/// `member` first, then active members reached by a single direct `posts` edge (1-level).
pub fn profile_posts(cfg: &Config, c: &Counted, member: &str) -> Vec<String> {
    let mut out = vec![member.to_string()];
    let edges = c.edges.get(&Effect::Posts).map(Vec::as_slice).unwrap_or(&[]);
    for e in edges {
        if e.from == member
            && cfg.members.get(e.to.as_str()).is_some_and(|m| m.active())
            && !out.iter().any(|o| e.to == *o)
        {
            out.push(e.to.to_string());
        }
    }
    out
}

/// R2r device resolver's optional stage-4 query answers, one DTO field each.
pub struct QueryAnswers {
    /// Only with [`Query::recorded`].
    pub recorded_allowed: Option<bool>,
    pub device_speakers: Option<Vec<String>>,
    pub device_excluded: Vec<String>,
    pub chat: Option<ChatAccess>,
    pub speak: Option<bool>,
    pub side: Option<BTreeSet<String>>,
    pub profile_posts: Option<Vec<String>>,
    pub audience: Option<Readers>,
}

/// R2r query inputs: `None` means the key was absent (not asked). `listed` nests so an explicit
/// `null` (`Some(None)` = `Any`) stays distinct from an absent key (`None`) and an explicit list
/// (`Some(Some(list))`, where `[]` is restricted to nobody).
#[derive(Clone, Copy, Debug, Default)]
pub struct Query<'a> {
    pub device_speakers: bool,
    /// §5.7: account-local lists and composer also respect internal exclusions.
    pub device_view: bool,
    pub channel: Option<&'a str>,
    pub member: Option<&'a str>,
    pub speakers: Option<&'a [String]>,
    pub listed: Option<Option<&'a [String]>>,
    /// Members a record in `channel` names, and the moment: may that record be changed, taking back a
    /// reaction, say? The server's rule for what is recorded ([`Speakers::allows_recorded`]), where a new one
    /// asks for a live choice (`member`).
    pub recorded: Option<(&'a [String], i64)>,
}

/// The five optional stage-4 queries for one resolved account (R2r). Each answer is computed
/// only when its query input was present. Missing, empty or unknown inputs never become a
/// permission grant: `chat` is absent without a channel id (an unknown/empty id is the normal
/// hidden answer), `speak` needs both a channel id and a non-empty own member id (empty or
/// unknown member id is `false` rather than asking `Speakers::Open` about a stranger),
/// `profile_posts` needs a non-empty own member id (otherwise `[]`), `side` takes an explicit
/// speaker list (`[]` stays `[]`), and `audience` distinguishes an absent `listed` key (`None`)
/// from explicit `null` (`Some(None)` = `Any`) and an explicit list (`Some(Some(list))`, where
/// `[]` is restricted to nobody).
pub fn resolve_queries(cfg: &Config, c: &Counted, chats: &Chats, reader: Option<&str>, q: Query<'_>) -> QueryAnswers {
    let mut composer_open = true;
    let mut device_excluded = Vec::new();
    let chat_answer = q.channel.map(|ch| {
        let mut answer = chat_at(cfg, c, chats, ch, reader, &mut Descent::default(), Membership::Strict);
        if q.device_view {
            // The root determines a thread's space. The descent has already collected
            // ancestor and local exclusions, including lineage and inseparable members.
            if answer.determined && answer.space == SpaceKind::Internal && !answer.excluded.is_empty() {
                apply_exclusions(&mut answer, ch, &here_pool(cfg, c), false);
            }
            composer_open = answer.determined && !answer.malformed && answer.access.visible;
            device_excluded = answer.excluded;
        }
        answer.access
    });
    let batch = q.device_view && q.device_speakers;
    let policy = q
        .channel
        .filter(|_| batch || q.member.is_some() || q.recorded.is_some())
        .map(|ch| speaker_policy(cfg, c, chats, ch));
    let allows = |m: &str| {
        composer_open
            && !m.is_empty()
            && cfg.members.contains_key(m)
            && !device_excluded.iter().any(|id| id == m)
            && policy.as_ref().is_some_and(|p| p.allows(Some(m)))
    };
    let speak_answer = q.channel.and(q.member).map(allows);
    let device_speakers = batch.then(|| cfg.members.keys().filter(|m| allows(m)).cloned().collect());
    // whoever is kept out here stays out, also as who a recorded member is now
    let recorded_allowed = q.recorded.map(|(ids, at)| {
        let kept_out = |m: &String| device_excluded.contains(m);
        composer_open
            && !ids.is_empty()
            && ids.iter().all(|m| {
                cfg.members.contains_key(m)
                    && !kept_out(m)
                    && !lineage::resolve(&cfg.lineage, m, 0, at, Reading::Current).ids.iter().any(kept_out)
            })
            && policy.as_ref().is_some_and(|p| p.allows_recorded(&cfg.lineage, &[ids.to_vec()], at))
    });
    let side_answer = q.speakers.map(|speakers| side(cfg, c, speakers));
    let posts_answer = q
        .member
        .map(|m| if m.is_empty() || !cfg.members.contains_key(m) { Vec::new() } else { profile_posts(cfg, c, m) });
    let audience_answer = q.listed.map(|listed| audience(cfg, c, listed));
    QueryAnswers {
        recorded_allowed,
        device_speakers,
        device_excluded,
        chat: chat_answer,
        speak: speak_answer,
        side: side_answer,
        profile_posts: posts_answer,
        audience: audience_answer,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::lineage::{Lineage, Remap, RemapEntry, RemapMode};

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_string()).collect()
    }

    /// I3f r2: a recorded speaker reads through lineage (`Current`), a live choice is not mapped
    /// twice, an ended one stays refused, and an exclusion is hard on every effective author.
    #[test]
    fn recorded_speakers_read_through_lineage_once() {
        let entry = |id: &str, from: &[&str], to: &[&str], mode: RemapMode| RemapEntry {
            id: id.into(),
            from: ids(from),
            to: ids(to),
            mode,
            ..Default::default()
        };
        let l = Lineage {
            remaps: vec![Remap {
                id: "r".into(),
                effective_at: 100,
                entries: vec![
                    entry("e1", &["wren"], &["ember"], RemapMode::Replaced),
                    entry("e2", &["gone"], &[], RemapMode::Ended),
                    entry("e3", &["a"], &["b"], RemapMode::Replaced),
                    entry("e4", &["b"], &["a"], RemapMode::Replaced),
                ],
                ..Default::default()
            }],
        };
        let one = |m: &str| vec![ids(&[m])];
        let kept = Speakers::Members(NonEmptyMembers::from_ids(ids(&["ember", "b"])).unwrap());
        assert!(kept.allows_recorded(&l, &one("wren"), 150), "an old record of wren is ember's");
        assert!(!kept.allows_recorded(&l, &one("wren"), 50), "before the remap wren is wren");
        assert!(kept.allows_recorded(&l, &one("ember"), 150));
        assert!(kept.allows_recorded(&l, &one("b"), 150), "the live choice after a swap stands");
        assert!(kept.allows_recorded(&l, &one("a"), 150), "an old record of a reads as b");
        assert!(!kept.allows_recorded(&l, &one("other"), 150));
        // a chat listing [gone, ember] reads as [ember]: an ended id has no heir there
        assert!(!kept.allows_recorded(&l, &one("gone"), 150), "an ended id has no heir");
        assert!(!kept.allows_recorded(&l, &[ids(&["ember"]), ids(&["other"])], 150), "every unit");
        assert!(!kept.allows_recorded(&l, &[], 150), "unattributed needs an open chat");

        let except = Speakers::Except(NonEmptyMembers::from_ids(ids(&["ember"])).unwrap());
        assert!(!except.allows_recorded(&l, &one("wren"), 150), "the exclusion follows wren onto ember");
        assert!(except.allows_recorded(&l, &one("wren"), 50));
        assert!(except.allows_recorded(&l, &one("gone"), 150), "an ended author is excluded by nobody");
        assert!(Speakers::Open.allows_recorded(&l, &[], 150));
        assert!(!Speakers::Closed.allows_recorded(&l, &one("ember"), 150));
    }
}
