//! Stage 4: access — chats, speakers, side and profile posts (§1.3, §2, §5.6, §5.7).
//!
//! Every answer here is "today's" answer for an account with no new record: D-097 s members'
//! private chats, D-098 s private chats in a DM, D-110 s recursion into a subsystem and never
//! upward, D-155 (D-097/D-098 apply to internal and DM spaces only, never to a shared space, and
//! Read as never opens a D-098 chat), D-102/D-103 side. The `kept` set is `perms::kept_to`:
//! `member_ids` in their listed order, then everyone inside a subsystem listed there, discovered
//! breadth-first — which is exactly `with_parts` s append order.
//!
//! I1 leaves out what §5.7 adds later: `chat_exclude` (`Excluded`), lineage (`closed_for_us`,
//! I3) and exclusions through `inseparable`. Each is named where it belongs.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::expand::{Counted, Entry, Pool, Walk, reach};
use super::{Config, Effect, Reason};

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
    /// Members who would see it if here: today's `kept_to`.
    pub kept: Vec<String>,
    /// Members who may speak (D-098 chats); empty = not limited.
    pub speakers: Vec<String>,
    /// Our listed members all ended with no maintainer (§4.5). I3: never true in I1.
    pub closed_for_us: bool,
    pub why: Vec<Reason>,
}

impl ChatAccess {
    fn hidden(why: Vec<Reason>) -> Self {
        ChatAccess { visible: false, kept: Vec::new(), speakers: Vec::new(), closed_for_us: false, why }
    }
}

/// An answer, and whether the chat could be read at all. `chat` reports the answer; `may_speak`
/// must not read an unreadable chat's empty speaker list as "not limited" (§1.2: a malformed list
/// is never unrestricted, and a thread is as private as its parent).
struct Answer {
    access: ChatAccess,
    determined: bool,
    /// Our members this chat is closed to (§5.7), the chain's exclusions included: a hard refusal
    /// in a non-internal chat, a soft preference in an internal one.
    excluded: Vec<String>,
    /// The chat's space, kept so the thread branch can decide "hard exactly as the parent is".
    internal: bool,
    /// D-098: this chat has a real speaker list (a DM with a kept set). An empty list then means
    /// "nobody", never "not limited" — which matters once exclusions empty it.
    speaker_limited: bool,
}

impl Answer {
    /// A chat whose access cannot be read: hidden, nobody kept, nobody may speak.
    fn unknown(why: Vec<Reason>) -> Answer {
        Answer {
            access: ChatAccess::hidden(why),
            determined: false,
            excluded: Vec::new(),
            internal: true,
            speaker_limited: false,
        }
    }
}

/// §5.7: `chat_exclude:<channel>` for this channel and, for a thread, its parent channel's, the
/// outermost first ("the parent channel's together with its own"). Ids are used as stored; their
/// lineage reading (§5.7, Current) needs the moment stage 4's signature does not carry yet and
/// lands with I3. Entries naming members that are not ours are ignored, as today.
pub fn exclusions(cfg: &Config, c: &Counted, chats: &Chats, channel: &str) -> Vec<String> {
    let mut chain = vec![channel.to_string()];
    let mut seen = BTreeSet::new();
    seen.insert(channel.to_string());
    let mut next = channel;
    while let Some(chat) = chats.get(next) {
        let Some(parent) = chat.thread_parent_channel.as_ref().filter(|_| chat.kind == ChannelKind::Thread) else {
            break;
        };
        if !seen.insert(parent.clone()) {
            break;
        }
        chain.push(parent.clone());
        next = parent;
    }
    let mut out: Vec<String> = Vec::new();
    for ch in chain.iter().rev() {
        for id in cfg.prefs.chat_exclude.get(ch).into_iter().flatten() {
            if cfg.members.contains_key(id.as_str()) && !out.contains(id) {
                out.push(id.clone());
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
    let mut seen = BTreeSet::new();
    chat_at(cfg, c, chats, channel, reader, &mut seen).access
}

fn chat_at(
    cfg: &Config,
    c: &Counted,
    chats: &Chats,
    channel: &str,
    reader: Option<&str>,
    seen: &mut BTreeSet<String>,
) -> Answer {
    if !seen.insert(channel.to_string()) {
        // A thread whose parent chain returns to it: never visible, never a loop.
        return Answer::unknown(vec![Reason::ClosedCycle { members: vec![channel.to_string()] }]);
    }
    let Some(chat) = chats.get(channel) else {
        // Not loaded (or gone): nothing to show. §2: `CurrentView` answers the same for a channel
        // its query did not find.
        return Answer::unknown(Vec::new());
    };
    if chat.archived || chat.deleted {
        // `search_view::CurrentView::channel` requires `deleted_at IS NULL AND archived_at IS NULL`
        // on the channel before anything else; nothing is kept, spoken or shown.
        let rule = if chat.deleted { "deleted_channel" } else { "archived_channel" };
        return Answer::unknown(vec![Reason::Default { rule }]);
    }
    if chat.kind == ChannelKind::Thread {
        // §1.2/UI11b and the server's `CurrentView`: a thread's own stored list is checked before
        // its parent message is followed; malformed membership is never unrestricted.
        if chat.listed.is_err() {
            return Answer::unknown(vec![Reason::Default { rule: "malformed" }]);
        }
        let Some(parent) = &chat.thread_parent_channel else {
            return Answer::unknown(vec![Reason::Default { rule: "thread_parent" }]);
        };
        let mut answer = chat_at(cfg, c, chats, parent, reader, seen);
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
        // answer already carries its `internal`, so it is kept, not recomputed.
        if answer.determined {
            let internal = answer.internal;
            let here = here_pool(cfg, c);
            apply_exclusions(&mut answer, channel, &here, internal);
        }
        return answer;
    }

    let malformed = chat.listed.is_err();
    let listed: &[String] = chat.listed.as_ref().map(Vec::as_slice).unwrap_or(&[]);
    // Only our own members can be listed on our side (today's `listed_in` joins `member`).
    let own: Vec<&String> = listed.iter().filter(|id| cfg.members.contains_key(id.as_str())).collect();
    let seeds: Pool = own
        .iter()
        .map(|m| Entry {
            member: (*m).clone(),
            layers: Vec::new(),
            primary: false,
            why: vec![Reason::Listed { chat: chat.id.clone(), member: (*m).clone() }],
        })
        .collect();
    let limits = matches!(chat.space, SpaceKind::Internal | SpaceKind::Dm) && !malformed;
    let see = c.edges.get(&Effect::See).map(Vec::as_slice).unwrap_or(&[]);
    let act = c.edges.get(&Effect::Act).map(Vec::as_slice).unwrap_or(&[]);
    let kept_pool: Pool = if limits { reach(&seeds, Effect::See, see, Walk::Against) } else { Vec::new() };
    let kept: Vec<String> = kept_pool.iter().map(|e| e.member.clone()).collect();
    // D-098: speakers are the ones who reach a listed member through `act`; an internal chat is
    // soft (D-097), and a shared space never limits. Empty = not limited.
    let mut speakers: Vec<String> = if !limits || chat.space != SpaceKind::Dm || kept.is_empty() {
        Vec::new()
    } else {
        reach(&seeds, Effect::Act, act, Walk::Against).into_iter().map(|e| e.member).collect()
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
    let speaker_limited = limits && chat.space == SpaceKind::Dm && !kept.is_empty();
    // The reasons of the answer: each listed member (only where the list limits), then every edge
    // that put an inferred member there, once, then the rule that decided visibility (§1.5).
    let mut why: Vec<Reason> =
        if limits { seeds.iter().flat_map(|e| e.why.iter().cloned()).collect() } else { Vec::new() };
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
    } else if malformed {
        // UI11b: malformed membership is never an unrestricted list.
        decision.push(Reason::Default { rule: "malformed" });
        false
    } else {
        match chat.space {
            SpaceKind::Internal => {
                let private = chat.kind == ChannelKind::MemberDm || !listed.is_empty();
                if !private {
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
                if kept.is_empty() {
                    decision.push(Reason::Default { rule: "not_limited" });
                    true
                } else {
                    kept.iter().any(|m| here.contains(m.as_str()))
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
        access: ChatAccess { visible, kept, speakers, closed_for_us: false, why },
        determined: !malformed,
        excluded,
        internal,
        speaker_limited,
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

/// Whether a text-only edit can leave the existing attribution intact in this chat.
pub fn may_edit_body(cfg: &Config, c: &Counted, chats: &Chats, channel: &str) -> bool {
    chat_at(cfg, c, chats, channel, None, &mut BTreeSet::new()).determined
}

/// §1.3 stage 4: may `member` speak in `channel`? Empty speakers = not limited (today's
/// `private_chat` allows everyone when the chat is kept to nobody) — but only for a chat whose
/// member list could be read at all: a malformed list, an unknown channel or a broken thread
/// answers nobody.
pub fn may_speak(cfg: &Config, c: &Counted, chats: &Chats, channel: &str, member: &str) -> bool {
    let mut seen = BTreeSet::new();
    let answer = chat_at(cfg, c, chats, channel, None, &mut seen);
    if !answer.determined {
        return false;
    }
    // §5.7: an excluded member is refused in a hard chat (D-264), and the speaker list is short of
    // them in every chat whose list is a real limit.
    if !answer.internal && answer.excluded.iter().any(|m| m == member) {
        return false;
    }
    if answer.speaker_limited {
        // D-098: the kept set makes this list decide; empty means nobody, not everyone.
        return answer.access.speakers.iter().any(|m| m == member);
    }
    answer.access.speakers.is_empty() || answer.access.speakers.iter().any(|m| m == member)
}

/// §1.3 stage 4 / D-102, D-103: the members whose messages sit on our side when `speakers` speak.
pub fn side(cfg: &Config, c: &Counted, speakers: &[String]) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = speakers.iter().filter(|m| cfg.members.contains_key(m.as_str())).cloned().collect();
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

/// §1.3 stage 4 / D-265: who a message's `members` audience reaches. No `members` audience is
/// `Any`; a list is read through lineage (ids as stored for now: their Current reading needs the
/// moment stage 4 does not carry, as for exclusions) and then everyone reaching a listed member
/// through `see_messages` edges, the listed members first in their own order. `see` and `present`
/// never widen an audience (`see_messages` is the one widening path, §1.4).
pub fn audience(cfg: &Config, c: &Counted, listed: Option<&[String]>) -> Readers {
    let Some(listed) = listed else { return Readers::Any };
    let seeds: Pool = listed
        .iter()
        .filter(|id| cfg.members.contains_key(id.as_str()))
        .map(|m| Entry { member: m.clone(), layers: Vec::new(), primary: false, why: Vec::new() })
        .collect();
    let edges = c.edges.get(&Effect::SeeMessages).map(Vec::as_slice).unwrap_or(&[]);
    Readers::Only(reach(&seeds, Effect::SeeMessages, edges, Walk::Against).into_iter().map(|e| e.member).collect())
}

/// §1.3 stage 4 / §5.9: the authors `member`'s profile lists, `member` first, then everyone it
/// reaches through `posts` (the parts of a subsystem, recursively, by default).
pub fn profile_posts(cfg: &Config, c: &Counted, member: &str) -> Vec<String> {
    let seeds: Pool = vec![Entry { member: member.to_string(), layers: Vec::new(), primary: false, why: Vec::new() }];
    let edges = c.edges.get(&Effect::Posts).map(Vec::as_slice).unwrap_or(&[]);
    let _ = cfg;
    reach(&seeds, Effect::Posts, edges, Walk::With).into_iter().map(|e| e.member).collect()
}
