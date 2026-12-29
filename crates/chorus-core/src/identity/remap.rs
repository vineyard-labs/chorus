//! §4.6 `remap::preview`: what a remap would change, before anything is written.
//!
//! Step 1's subset (§4.11, D-520). The preview re-runs the resolver with the remap added, and with
//! the companions the screen ticks by default (archives, creations), and compares that with the
//! account as it stands. It writes nothing and decides nothing: the remap screen (I3b/I3c) builds
//! its sentences from these structures. Names never enter core, so every item is ids and counts.
//!
//! What step 1 covers, and what it leaves to later slices:
//! - `settled`/`rounds` re-run stages 2 and 3 as they stand: Contains and the existing front-level
//!   following (D-080). General relations and layer rounds are I4/I6; those traces stay empty.
//! - `gains`/`losses` read every reference §4.4 reads with `Current`: D-097/D-098 chat lists,
//!   Contains and other relation rows (through stage 3's own rows, `expand::row_views`), member
//!   lists, groups, sticky speakers (`autoproxy:` prefs) and `notify_member:` fallback rules. The
//!   caller passes what `Config` does not hold ([`Inputs`]). Post-alert subscribers are I3f's.
//! - `dangling` (§4.5): a chat whose listed members all read as nobody is "no longer present", or kept by a
//!   maintainer, and a relation row an `ended` member leaves is inactive.
//! - `converging` counts open polls and reactions the caller passes; polls keep recorded
//!   counts, reactions count as one on our own devices (`counting`, D-564).
//! - `past_switches` (§4.11): the switches recorded at or after `effective_at` that name a `from`
//!   member, so a past date can offer "Read them as …" or "Move them to Trash".
//!
//! Pure as the rest of core: every time is a parameter and every collection is ordered.

use crate::map::{Map as BTreeMap, Set as BTreeSet};

use serde::{Deserialize, Serialize};

use super::access::{self, ChannelKind, Chat, Chats, SpaceKind};
use super::expand::{self, Counted, RowView};
use super::lineage::{self, Counts, Handles, Lineage, Past, Reading, Remap, RemapMode, RemapScope};
use super::{Config, EndKind, EndRole, Member, Moment, Reason, Settle};
use crate::front::SubjectType;
use crate::sort;

/// What the preview needs that `Config` does not hold (§4.6). Every map is keyed by member id.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Inputs {
    /// Member lists (`list.*`) and feeds' `from:` filters: list id → the member ids it names.
    pub lists: BTreeMap<String, Vec<String>>,
    /// Sticky speakers: `autoproxy:` pref key → the member ids it names.
    pub sticky: BTreeMap<String, Vec<String>>,
    /// `notify_member:<id>` rules on this device: member id → how many.
    pub notify_rules: BTreeMap<String, u32>,
    /// Claimed handles (D-126, D-146): member id → its handles.
    pub handles: BTreeMap<String, Vec<String>>,
    /// The recorded times of the switches that name each member (§4.11's past date).
    pub switches: BTreeMap<String, Vec<i64>>,
    /// Open polls a member has voted in.
    pub polls: BTreeMap<String, u32>,
    /// A member's active reactions.
    pub reactions: BTreeMap<String, u32>,
    /// D-525: the sheet's answer to "Archive the swapped members?" (default no, keep them).
    pub archive_swapped: bool,
    /// The person's own archive ticks (§4.11): member id → archived or not. A member without one
    /// keeps the default tick, and a member the preview offers no archive for is ignored, so the
    /// preview shows what confirming the ticks as they stand would do.
    pub archive: serde_json::Map<String, serde_json::Value>,
}

/// §4.6, step 1's subset plus `past_switches` (§4.11).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Preview {
    pub settled: bool,
    pub rounds: Vec<Round>,
    pub members: Vec<MemberChange>,
    /// D-525: the `from` members that are also a `to` of this remap (a swap), sorted. Each goes on
    /// as the other's heir, so it is not archived unless `Inputs::archive_swapped`; the sheet asks
    /// when this is not empty.
    pub swapped: Vec<String>,
    pub gains: Vec<Gain>,
    pub losses: Vec<Loss>,
    /// Private DMs where speaking changes independently of seeing. Before and after ids.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub speaker_changes: BTreeMap<String, (Vec<String>, Vec<String>)>,
    pub dangling: Vec<Dangling>,
    pub converging: Vec<Converging>,
    pub handles: Vec<HandleChoice>,
    pub conflicts: Vec<Conflict>,
    pub bounded: Option<Bounded>,
    pub fronting: Vec<String>,
    pub past_switches: Vec<PastSwitches>,
    /// Always true: the screen asks for a full export (D-068) first.
    pub export_first: bool,
}

/// One stage of the resolver re-run with the remap (§1.6): how many rounds it took, whether it
/// settled, and the closed cycles it reported. Step 1 iterates nowhere, so `rounds` is 0.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Round {
    pub stage: u8,
    pub rounds: u8,
    pub settled: bool,
    pub closed: Vec<Vec<String>>,
}

/// One entry of the remap (§4.1): what it does and the companions the device writes by default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MemberChange {
    pub entry: String,
    pub from: Vec<String>,
    pub to: Vec<String>,
    pub mode: RemapMode,
    /// The entry's own choice.
    pub past: Past,
    /// §4.1's default for the mode, which the screen preselects.
    pub past_default: Past,
    /// `member.archive` of `from` members (§4.1's table).
    pub archive: Vec<Archive>,
    /// `to` members that do not exist yet: the device creates them, audience only us (§4.11).
    pub create: Vec<String>,
}

/// A companion archive. §4.11: a member visible beyond only us is unticked by default, and the
/// screen says "Friends who can see Wren will see Wren archived as soon as you confirm."
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Archive {
    pub member: String,
    pub ticked: bool,
    pub beyond_us: bool,
}

/// What a reference is (§4.4's rows that read `Current`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    /// An internal members' chat (D-097).
    Chat,
    /// A private chat in a DM (D-098).
    PrivateChat,
    /// A Contains row (§5.6): as the container or as a part.
    Contains,
    /// Any other relation row (§5.2).
    Relation,
    /// A member list (`list.*`) or a feed's `from:`.
    List,
    /// A group's membership (display, `@group`, D-126 handle paths). The screen offers to add the
    /// heir to it, a real op (§4.4).
    Group,
    /// A sticky speaker (`autoproxy:`).
    Sticky,
    /// A `notify_member:` rule the heir falls back to while it has none of its own.
    NotifyRule,
}

/// A heir newly reached by a reference, and the `from` id it comes through. A chat also reaches
/// everyone inside a subsystem it lists (D-110): `via` is then the `from` id that brought them in,
/// or, when no step of the remap did (a row another row had set aside), the listed member.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Gain {
    pub heir: String,
    pub what: What,
    /// The chat, row, list, group or pref key; for a notify rule, the member the rule is for.
    pub id: String,
    pub via: String,
    /// How many rules, for `notify_rule` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
}

/// A member a reference stops reaching now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Loss {
    pub member: String,
    pub what: What,
    pub id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fate {
    /// A chat whose listed members all read as nobody (§4.5): hidden or closed for us, and Chat
    /// info says "Kai is no longer present".
    NoLongerPresent,
    /// Such a chat that a maintainer keeps open (§4.5); the gains name who.
    Maintainer,
    /// A relation row an end of which now reads as nobody (§4.4: never the maintainer).
    Inactive,
}

/// A reference whose `Current` reading becomes nobody (§4.5), with the members the remap takes off it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Dangling {
    pub what: What,
    pub id: String,
    pub members: Vec<String>,
    pub fate: Fate,
}

/// Several existing members who read as one heir (§4.9): "Count as one in polls and reactions?"
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Converging {
    pub heir: String,
    pub from: Vec<String>,
    pub polls: u32,
    pub reactions: u32,
    /// The choice, from the last entry whose `to` names the heir; `split` when none does (§4.9).
    pub counts: Counts,
}

/// Claimed handles on a `from` member (§4.4): they stay unless the entry passes them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HandleChoice {
    pub entry: String,
    pub member: String,
    pub handles: Vec<String>,
    pub choice: Handles,
}

/// Internally tagged by `kind`, through [`crate::tagged!`] (serde's own `tag` costs wasm, NOTES).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", rename_all = "snake_case")]
pub enum Conflict {
    /// An applied remap of the account that touches the same members (§4.11: both apply, in order).
    Overlap { remap: String, members: Vec<String> },
    /// A `full` remap that names neither side of these active members (§4.1).
    Missing { members: Vec<String> },
    /// A relation row whose ends collapse into fewer than two keys (§5.3 step 1).
    Degenerate { relation: String },
    /// A row of an exclusive type that loses its endpoint to another row (§5.3 step 2).
    SetAside { relation: String },
    /// A local remap's member another container also holds (D-521): "Also inside San Tiago".
    AlsoInside { entry: String, member: String, container: String },
}

crate::tagged!(Conflict, "kind");

/// D-270, only with `until_at`: what Record keeps and what Current gives back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Bounded {
    pub until_at: i64,
    pub kept: Vec<Kept>,
    pub expires: Vec<Expiry>,
}

/// A `from` member's records written within the epoch read as `heirs` after `until_at`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Kept {
    pub member: String,
    pub heirs: Vec<String>,
    /// Switches already recorded within the epoch that name the member.
    pub switches: u32,
}

/// A `from` member reads as `during` within the epoch and as `after` for access from `until_at`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Expiry {
    pub member: String,
    pub during: Vec<String>,
    pub after: Vec<String>,
}

/// §4.11: switches recorded at or after `effective_at` (and before `until_at`) that name a `from`
/// member: "<n> switches after <date> name Wren", read as `heirs` by default. Another remap may
/// make some of them read as someone else, so there is one row per member and set of heirs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PastSwitches {
    pub entry: String,
    pub member: String,
    pub heirs: Vec<String>,
    pub count: u32,
    pub first: i64,
    pub last: i64,
}

/// §4.1's default `past` per mode.
pub fn past_default(mode: RemapMode) -> Past {
    match mode {
        RemapMode::Recreated | RemapMode::Replaced => Past::Heirs,
        RemapMode::Shared => Past::Both,
        RemapMode::Dormant | RemapMode::Unknown | RemapMode::Ended => Past::Keep,
    }
}

/// §4.11: "only us" is an absent audience or `{"mode":"private"}`; anything else reaches a friend.
fn beyond_us(m: &Member) -> bool {
    match &m.visibility {
        serde_json::Value::Null => false,
        v => v.get("mode").and_then(|x| x.as_str()) != Some("private"),
    }
}

fn is_contains(cfg: &Config, type_id: &str) -> bool {
    super::relations::is_contains(type_id, &cfg.account_id)
}

/// D-525: the `from` members that are also a `to` of the same remap (A → B with B → A), sorted.
fn swapped(remap: &Remap) -> BTreeSet<&String> {
    let to: BTreeSet<&String> = sort::set(remap.entries.iter().flat_map(|e| &e.to));
    sort::set(remap.entries.iter().flat_map(|e| &e.from).filter(|x| to.contains(x)))
}

fn member_changes(cfg: &Config, remap: &Remap, inputs: &Inputs) -> Vec<MemberChange> {
    let mut created: BTreeSet<&str> = BTreeSet::new();
    // A swapped member goes on as the other's heir, so it is kept unless the sheet's answer is to
    // archive it (D-525); then it is an archive like any other (§4.11's tick rule).
    let kept: BTreeSet<&String> = if inputs.archive_swapped { BTreeSet::new() } else { swapped(remap) };
    remap
        .entries
        .iter()
        .map(|e| {
            let archive = match e.mode {
                RemapMode::Dormant | RemapMode::Replaced | RemapMode::Ended => e
                    .from
                    .iter()
                    .filter(|x| !kept.contains(x))
                    .filter_map(|x| cfg.members.get(x))
                    .filter(|m| m.active())
                    .map(|m| {
                        let beyond = beyond_us(m);
                        let ticked = inputs.archive.get(&m.id).and_then(serde_json::Value::as_bool).unwrap_or(!beyond);
                        Archive { member: m.id.clone(), ticked, beyond_us: beyond }
                    })
                    .collect(),
                RemapMode::Recreated | RemapMode::Shared | RemapMode::Unknown => Vec::new(),
            };
            // A heir must exist to be read as: every `to` the account does not have yet is created,
            // once, whichever entry names it first.
            let create =
                e.to.iter().filter(|x| !cfg.members.contains_key(*x) && created.insert(x.as_str())).cloned().collect();
            MemberChange {
                entry: e.id.clone(),
                from: e.from.clone(),
                to: e.to.clone(),
                mode: e.mode,
                past: e.past,
                past_default: past_default(e.mode),
                archive,
                create,
            }
        })
        .collect()
}

/// The account as it would be once the remap and its default companions are confirmed.
fn with_remap(cfg: &Config, remap: &Remap, changes: &[MemberChange]) -> Config {
    let mut after = cfg.clone();
    let mut r = remap.clone();
    r.reversed = false;
    after.lineage.remaps.retain(|x| x.id != r.id);
    after.lineage.remaps.push(r);
    for change in changes {
        for a in change.archive.iter().filter(|a| a.ticked) {
            if let Some(m) = after.members.get_mut(&a.member) {
                m.archived = true;
            }
        }
        for id in &change.create {
            after.members.insert(id.clone(), Member { id: id.clone(), ..Member::default() });
        }
    }
    after
}

/// The `from` of `remap`'s step on a heir's own path.
fn step_from(remap: &str, path: Vec<Reason>) -> Option<String> {
    path.into_iter().find_map(|w| match w {
        Reason::Lineage { remap: r, from, .. } if r == remap => Some(from),
        _ => None,
    })
}

/// Every id `ids` reads as now (§4.2 `Current`), first positions kept, each with the id it came
/// through: the `from` of this remap's step on that heir's own path, else the recorded id.
fn reach(l: &Lineage, remap: &str, ids: &[String], at: i64) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for id in ids {
        for (heir, path) in lineage::paths(l, id, 0, at, Reading::Current) {
            if out.iter().any(|(h, _)| *h == heir) {
                continue;
            }
            let via = step_from(remap, path).unwrap_or_else(|| id.clone());
            out.push((heir, via));
        }
    }
    out
}

struct Diff<'a> {
    remap: &'a str,
    before: &'a Lineage,
    after: &'a Lineage,
    at: i64,
    gains: Vec<Gain>,
    losses: Vec<Loss>,
}

impl Diff<'_> {
    /// One reference listing `ids`: who it reaches before and after. Returns both, for `dangling`.
    fn list(&mut self, what: What, id: &str, ids: &[String]) -> (Vec<String>, Vec<String>) {
        let before = reach(self.before, self.remap, ids, self.at);
        let after = reach(self.after, self.remap, ids, self.at);
        self.sets(what, id, &before, &after)
    }

    fn sets(
        &mut self,
        what: What,
        id: &str,
        before: &[(String, String)],
        after: &[(String, String)],
    ) -> (Vec<String>, Vec<String>) {
        let had: BTreeSet<&str> = sort::set(before.iter().map(|(h, _)| h.as_str()));
        let has: BTreeSet<&str> = sort::set(after.iter().map(|(h, _)| h.as_str()));
        for (heir, via) in after.iter().filter(|(h, _)| !had.contains(h.as_str())) {
            self.gains.push(Gain { heir: heir.clone(), what, id: id.to_string(), via: via.clone(), count: None });
        }
        for (member, _) in before.iter().filter(|(h, _)| !has.contains(h.as_str())) {
            self.losses.push(Loss { member: member.clone(), what, id: id.to_string() });
        }
        (before.iter().map(|(h, _)| h.clone()).collect(), after.iter().map(|(h, _)| h.clone()).collect())
    }
}

/// A row's members: every expanded end, in stored end order, first positions kept, each with the
/// `from` id it came through ([`reach`]): of the member end, or of the group's stored member.
fn row_members(cfg: &Config, row: &RowView, remap: &str, at: i64) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (end, (_, ids)) in row.ends.iter().zip(&row.expanded) {
        let stored: &[String] = match end.kind {
            EndKind::Member => std::slice::from_ref(&end.id),
            EndKind::Group => cfg.groups.get(&end.id).map_or(&[], |g| g.members.as_slice()),
            EndKind::State => &[],
        };
        let through: BTreeMap<String, String> = sort::map(reach(&cfg.lineage, remap, stored, at));
        for heir in ids {
            if !out.iter().any(|(h, _)| h == heir) {
                out.push((heir.clone(), through.get(heir).unwrap_or(heir).clone()));
            }
        }
    }
    out
}

/// One side of the comparison: the account before or after the remap, as stages 1 to 3 read it.
struct Side<'a> {
    cfg: &'a Config,
    counted: &'a Counted,
    /// Relation id → its members and what each came through ([`row_members`]).
    rows: BTreeMap<&'a str, Vec<(String, String)>>,
}

impl Side<'_> {
    /// Who `chat` counts as listing (§4.4), or who stands in for them (§4.5), each with what they came through.
    fn listed(&self, chat: &Chat, remap: &str, at: i64) -> Vec<(String, String)> {
        let stored = chat.listed.as_deref().unwrap_or_default();
        let mut out = reach(&self.cfg.lineage, remap, stored, at);
        let own = access::own_listed(self.cfg, stored);
        for (heir, path) in lineage::stand_in(&self.cfg.lineage, &|id| self.cfg.has_member(id), &own, at) {
            let via = step_from(remap, path).unwrap_or_else(|| heir.clone());
            out.push((heir, via));
        }
        out
    }

    /// Everyone of ours who can see `chat` (D-097, D-098): the members it lists and everyone inside
    /// them, however deep (D-110). Stage 4 answers it (`ChatAccess.kept`); `listed` is [`Side::listed`].
    fn seers(&self, listed: &[(String, String)], answer: &access::ChatAccess) -> Vec<(String, String)> {
        let via = |h: &String| self.came_through(h, listed, &answer.why);
        answer.kept.iter().map(|h| (h.clone(), via(h))).collect()
    }

    /// What brought `member` into a chat: walking stage 4's own edges toward the listed member, the
    /// first step that reads through the remap, else that listed member.
    fn came_through(&self, member: &String, listed: &[(String, String)], why: &[Reason]) -> String {
        let mut node = member;
        for _ in 0..=why.len() {
            if let Some((_, via)) = listed.iter().find(|(h, _)| h == node) {
                return via.clone();
            }
            let edge = why.iter().find_map(|w| match w {
                Reason::Edge { relation, from, to, .. } if from == node => Some((relation, to)),
                _ => None,
            });
            let Some((relation, to)) = edge else { break };
            let row = self.rows.get(relation.as_str()).map_or(&[][..], Vec::as_slice);
            let step = |x: &String| row.iter().find(|(h, via)| h == x && via != x).map(|(_, via)| via.clone());
            if let Some(via) = step(node).or_else(|| step(to)) {
                return via;
            }
            node = to;
        }
        node.clone()
    }
}

fn round<T>(stage: u8, s: &Settle<T>) -> Round {
    match s {
        Settle::Settled { rounds, closed, .. } => {
            Round { stage, rounds: *rounds, settled: true, closed: closed.clone() }
        }
        Settle::Unsettled { trace, .. } => {
            Round { stage, rounds: u8::try_from(trace.len()).unwrap_or(u8::MAX), settled: false, closed: Vec::new() }
        }
    }
}

/// §4.6: what `remap` would change for `cfg` at `m`, before it is written. `chats` are the
/// account's channels (§1.2), `inputs` what `Config` does not hold. The remap's own date decides
/// the reading: the preview reads the account at `max(m.at, effective_at)`, so a remap dated in
/// the future still shows what it will change.
pub fn preview(cfg: &Config, m: &Moment<'_>, chats: &Chats, inputs: &Inputs, remap: &Remap) -> Preview {
    let at = m.at.max(remap.effective_at);
    let members = member_changes(cfg, remap, inputs);
    let after = with_remap(cfg, remap, &members);
    let mut diff = Diff {
        remap: &remap.id,
        before: &cfg.lineage,
        after: &after.lineage,
        at,
        gains: Vec::new(),
        losses: Vec::new(),
    };
    let mut speaker_changes = BTreeMap::new();
    let mut dangling: Vec<Dangling> = Vec::new();
    let mut conflicts: Vec<Conflict> = Vec::new();

    // The resolver on both sides (§1.6): `settled`, `rounds`, and who each chat reaches.
    let moment = Moment { at, presence: m.presence, reader: None };
    let resolved_before = super::resolve(cfg, &moment);
    let resolved = super::resolve(&after, &moment);
    let recorded = super::condition::recorded(&resolved_before.presence.value().fronts);
    let (rows_before, _) = expand::row_views_with_presence(cfg, at, &recorded);
    let (rows_after, aside_after) = expand::row_views_with_presence(&after, at, &recorded);
    let members_of = |cfg: &Config, r: &RowView| row_members(cfg, r, &remap.id, at);
    let was = Side {
        cfg,
        counted: resolved_before.counted.value(),
        rows: sort::map(rows_before.iter().map(|r| (r.id.as_str(), members_of(cfg, r)))),
    };
    let now_reads = Side {
        cfg: &after,
        counted: resolved.counted.value(),
        rows: sort::map(rows_after.iter().map(|r| (r.id.as_str(), members_of(&after, r)))),
    };

    // D-097/D-098 chats (§4.4 Current): everyone who can see each one, through the subsystems it
    // lists too. Shared spaces never limit (D-155), threads follow their parent.
    for (id, chat) in chats {
        if chat.deleted || chat.archived || chat.kind != ChannelKind::MemberDm {
            continue;
        }
        let what = match chat.space {
            SpaceKind::Internal => What::Chat,
            SpaceKind::Dm => What::PrivateChat,
            SpaceKind::Shared | SpaceKind::Other => continue,
        };
        let Ok(listed) = &chat.listed else { continue };
        if listed.is_empty() {
            continue;
        }
        let old = access::chat(cfg, was.counted, chats, id, None);
        let new = access::chat(&after, now_reads.counted, chats, id, None);
        let (old_listed, new_listed) = (was.listed(chat, &remap.id, at), now_reads.listed(chat, &remap.id, at));
        let had = was.seers(&old_listed, &old);
        let has = now_reads.seers(&new_listed, &new);
        if chat.space == SpaceKind::Dm
            && old.speakers != new.speakers
            && (old.kept != old.speakers || new.kept != new.speakers)
        {
            speaker_changes.insert(id.clone(), (old.speakers, new.speakers));
        }
        let (before, after_ids) = diff.sets(what, id, &had, &has);
        if !before.is_empty() && after_ids.is_empty() {
            dangling.push(Dangling { what, id: id.clone(), members: before, fate: Fate::NoLongerPresent });
        } else if new.why.iter().any(|w| matches!(w, Reason::Maintainer { .. }))
            && old_listed.iter().any(|(x, _)| !new_listed.iter().any(|(y, _)| x == y))
        {
            // The remap took off the last listed member, or whoever stood in until now.
            let members = before.into_iter().filter(|x| !after_ids.contains(x)).collect();
            dangling.push(Dangling { what, id: id.clone(), members, fate: Fate::Maintainer });
        }
    }

    // Relation rows, Contains first among them, through stage 3's own rows.
    let after_by_id: BTreeMap<&str, &RowView> = sort::map(rows_after.iter().map(|r| (r.id.as_str(), r)));
    let before_ids: BTreeSet<&str> = sort::set(rows_before.iter().map(|r| r.id.as_str()));
    for row in &rows_before {
        let what = if is_contains(cfg, &row.type_id) { What::Contains } else { What::Relation };
        let had = &was.rows[row.id.as_str()];
        let ends_before_ok = row.expanded.iter().all(|(_, ids)| !ids.is_empty());
        match after_by_id.get(row.id.as_str()) {
            Some(now) if now.expanded.iter().all(|(_, ids)| !ids.is_empty()) => {
                diff.sets(what, &row.id, had, &now_reads.rows[now.id.as_str()]);
            }
            Some(now) => {
                if ends_before_ok {
                    let has: BTreeSet<&String> = sort::set(now_reads.rows[now.id.as_str()].iter().map(|(h, _)| h));
                    let gone = had.iter().map(|(h, _)| h.clone()).filter(|h| !has.contains(h)).collect();
                    dangling.push(Dangling { what, id: row.id.clone(), members: gone, fate: Fate::Inactive });
                }
            }
            None if !ends_before_ok => {}
            None => {
                // The row left stage 3: an end now reads as nobody, its ends collapsed, or an
                // exclusive tie went to another row.
                let ended: Vec<String> = row
                    .ends
                    .iter()
                    .filter(|e| e.kind == EndKind::Member)
                    .filter(|e| lineage::resolve(&after.lineage, &e.id, 0, at, Reading::Current).ended)
                    .map(|e| e.id.clone())
                    .collect();
                if !ended.is_empty() {
                    // As in the branch above: the members the remap takes off the row, not the
                    // ones still there (the row reaches none of them while it is inactive).
                    let stays = |h: &String| {
                        after.members.get(h).is_some_and(|mb| mb.active())
                            && lineage::resolve(&after.lineage, h, 0, at, Reading::Current).ids.contains(h)
                    };
                    let gone = had.iter().map(|(h, _)| h.clone()).filter(|h| !stays(h)).collect();
                    dangling.push(Dangling { what, id: row.id.clone(), members: gone, fate: Fate::Inactive });
                } else if aside_after.contains(&row.id) {
                    conflicts.push(Conflict::SetAside { relation: row.id.clone() });
                } else {
                    conflicts.push(Conflict::Degenerate { relation: row.id.clone() });
                }
            }
        }
    }
    for row in rows_after.iter().filter(|r| !before_ids.contains(r.id.as_str())) {
        if row.expanded.iter().any(|(_, ids)| ids.is_empty()) {
            continue;
        }
        let what = if is_contains(cfg, &row.type_id) { What::Contains } else { What::Relation };
        diff.sets(what, &row.id, &[], &now_reads.rows[row.id.as_str()]);
    }

    for (id, ids) in &inputs.lists {
        diff.list(What::List, id, ids);
    }
    for (id, group) in cfg.groups.iter().filter(|(_, g)| !g.deleted) {
        diff.list(What::Group, id, &group.members);
    }
    for (key, ids) in &inputs.sticky {
        diff.list(What::Sticky, key, ids);
    }
    // `notify_member:` rules fall back to the heir while it has none of its own (§4.4).
    for (member, count) in inputs.notify_rules.iter().filter(|(_, n)| **n > 0) {
        let before: BTreeSet<String> = sort::set(lineage::resolve(&cfg.lineage, member, 0, at, Reading::Current).ids);
        for (heir, via) in reach(&after.lineage, &remap.id, std::slice::from_ref(member), at) {
            if heir == *member || before.contains(&heir) || inputs.notify_rules.get(&heir).is_some_and(|n| *n > 0) {
                continue;
            }
            diff.gains.push(Gain { heir, what: What::NotifyRule, id: member.clone(), via, count: Some(*count) });
        }
    }
    let Diff { mut gains, mut losses, .. } = diff;
    sort::by(&mut gains, |a, b| (a.what, &a.id, &a.heir, &a.via).cmp(&(b.what, &b.id, &b.heir, &b.via)));
    sort::by(&mut losses, |a, b| (a.what, &a.id, &a.member).cmp(&(b.what, &b.id, &b.member)));
    sort::by(&mut dangling, |a, b| (a.what, &a.id).cmp(&(b.what, &b.id)));

    // Conflicts: overlapping applied remaps, a full scope that misses members, rows (above), and
    // a local remap's members another container also holds.
    let touched: BTreeSet<&String> = sort::set(remap.entries.iter().flat_map(|e| e.from.iter().chain(&e.to)));
    let mut overlaps: Vec<&Remap> = cfg.lineage.remaps.iter().filter(|r| !r.reversed && r.id != remap.id).collect();
    sort::by(&mut overlaps, |a, b| (a.effective_at, a.hlc, &a.id).cmp(&(b.effective_at, b.hlc, &b.id)));
    let mut head: Vec<Conflict> = Vec::new();
    for r in overlaps {
        let theirs: BTreeSet<&String> = sort::set(r.entries.iter().flat_map(|e| e.from.iter().chain(&e.to)));
        let mut members: Vec<String> = touched.intersection(&theirs).map(|x| (*x).clone()).collect();
        members.extend(super::held::touching(remap, r));
        sort::by(&mut members, Ord::cmp);
        members.dedup();
        if !members.is_empty() {
            head.push(Conflict::Overlap { remap: r.id.clone(), members });
        }
    }
    if remap.scope == RemapScope::Full {
        let members: Vec<String> =
            cfg.members.values().filter(|m| m.active() && !touched.contains(&m.id)).map(|m| m.id.clone()).collect();
        if !members.is_empty() {
            head.push(Conflict::Missing { members });
        }
    }
    sort::by(&mut conflicts, |a, b| relation_of(a).cmp(relation_of(b)));
    head.append(&mut conflicts);
    let mut conflicts = head;
    if remap.scope == RemapScope::Local
        && let Some(root) = &remap.root
    {
        conflicts.extend(also_inside(cfg, &rows_before, root, remap));
    }

    let rounds = vec![round(2, &resolved.presence), round(3, &resolved.counted)];
    let settled = rounds.iter().all(|r| r.settled);

    // From-members fronting now: followers see the change at their next reveal (§4.8).
    let now = super::resolve(cfg, m);
    let present: BTreeSet<&str> = sort::set(
        now.presence
            .value()
            .access
            .values()
            .flatten()
            .filter(|p| p.subject_type == SubjectType::Member)
            .map(|p| p.subject_id.as_str()),
    );
    let mut fronting: Vec<String> = Vec::new();
    for x in remap.entries.iter().flat_map(|e| &e.from) {
        if present.contains(x.as_str()) && !fronting.contains(x) {
            fronting.push(x.clone());
        }
    }

    Preview {
        settled,
        rounds,
        converging: converging(cfg, &after.lineage, remap, inputs, at),
        handles: handle_choices(remap, inputs),
        bounded: bounded(&after.lineage, remap, inputs),
        past_switches: past_switches(&after.lineage, remap, inputs, at),
        members,
        swapped: swapped(remap).into_iter().cloned().collect(),
        gains,
        losses,
        dangling,
        conflicts,
        fronting,
        export_first: true,
        speaker_changes,
    }
}

fn relation_of(c: &Conflict) -> &str {
    match c {
        Conflict::Degenerate { relation } | Conflict::SetAside { relation } => relation,
        _ => "",
    }
}

/// D-521: for a local remap inside `root`, each entry member that a container outside `root`'s own
/// tree holds directly.
fn also_inside(cfg: &Config, rows: &[RowView], root: &str, remap: &Remap) -> Vec<Conflict> {
    let mut containers: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut parts: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for row in rows.iter().filter(|r| is_contains(cfg, &r.type_id)) {
        let side = |role: EndRole| row.expanded.iter().filter(move |(r, _)| *r == role).flat_map(|(_, ids)| ids);
        for c in side(EndRole::From) {
            for p in side(EndRole::To) {
                if c != p {
                    containers.entry(p.as_str()).or_default().insert(c.as_str());
                    parts.entry(c.as_str()).or_default().insert(p.as_str());
                }
            }
        }
    }
    // `root` and every container inside it, however deep.
    let mut inside: BTreeSet<&str> = BTreeSet::from([root]);
    let mut queue = vec![root];
    while let Some(c) = queue.pop() {
        for p in parts.get(c).into_iter().flatten() {
            if inside.insert(p) {
                queue.push(p);
            }
        }
    }
    let mut out = Vec::new();
    for e in &remap.entries {
        for x in &e.from {
            for c in containers.get(x.as_str()).into_iter().flatten() {
                if !inside.contains(c) && *c != x.as_str() {
                    out.push(Conflict::AlsoInside {
                        entry: e.id.clone(),
                        member: x.clone(),
                        container: (*c).to_string(),
                    });
                }
            }
        }
    }
    out
}

/// §4.9: the heirs this remap gives that several existing members now read as.
fn converging(cfg: &Config, after: &Lineage, remap: &Remap, inputs: &Inputs, at: i64) -> Vec<Converging> {
    // Every id this remap makes something read as, asked of lineage itself (D-443), so a dormant
    // member another member already reads as is a heir here as it is in the fold.
    // Each heir keeps the counts of the last entry that names it.
    let mut heirs: BTreeMap<String, Counts> = BTreeMap::new();
    for e in &remap.entries {
        for x in &e.from {
            for h in lineage::heirs(e, x) {
                heirs.insert(h, e.counts);
            }
        }
    }
    let mut by_heir: BTreeMap<&String, BTreeSet<&String>> = BTreeMap::new();
    for id in cfg.members.keys() {
        for h in lineage::resolve(after, id, 0, at, Reading::Current).ids {
            if let Some((heir, _)) = heirs.get_key_value(&h) {
                by_heir.entry(heir).or_default().insert(id);
            }
        }
    }
    by_heir
        .into_iter()
        .filter(|(_, from)| from.len() >= 2)
        .map(|(heir, from)| {
            let counts = heirs[heir];
            Converging {
                heir: heir.clone(),
                polls: from.iter().map(|x| inputs.polls.get(*x).copied().unwrap_or(0)).sum(),
                reactions: from.iter().map(|x| inputs.reactions.get(*x).copied().unwrap_or(0)).sum(),
                from: from.into_iter().cloned().collect(),
                counts,
            }
        })
        .collect()
}

fn handle_choices(remap: &Remap, inputs: &Inputs) -> Vec<HandleChoice> {
    let mut out = Vec::new();
    for e in &remap.entries {
        for x in &e.from {
            if let Some(handles) = inputs.handles.get(x).filter(|h| !h.is_empty()) {
                out.push(HandleChoice {
                    entry: e.id.clone(),
                    member: x.clone(),
                    handles: handles.clone(),
                    choice: e.handles,
                });
            }
        }
    }
    out
}

/// The `from` members, each once, in entry order.
fn from_members(remap: &Remap) -> Vec<(&str, &str)> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for e in &remap.entries {
        for x in &e.from {
            if seen.insert(x.as_str()) {
                out.push((e.id.as_str(), x.as_str()));
            }
        }
    }
    out
}

fn in_epoch(remap: &Remap, t: i64) -> bool {
    remap.effective_at <= t && remap.until_at.is_none_or(|u| t < u)
}

/// Each switch reads as history will show it at `at`: `Record`, at its own time. Rows follow the
/// entries, then each member's earliest switch.
fn past_switches(after: &Lineage, remap: &Remap, inputs: &Inputs, at: i64) -> Vec<PastSwitches> {
    let mut out: Vec<PastSwitches> = Vec::new();
    for (entry, x) in from_members(remap) {
        let start = out.len();
        let mut times: Vec<i64> =
            inputs.switches.get(x).into_iter().flatten().copied().filter(|t| in_epoch(remap, *t)).collect();
        sort::ord(&mut times);
        for t in times {
            let heirs = lineage::resolve(after, x, t, at, Reading::Record).ids;
            if let Some(row) = out[start..].iter_mut().find(|r| r.heirs == heirs) {
                row.count = row.count.saturating_add(1);
                row.last = t;
            } else {
                out.push(PastSwitches {
                    entry: entry.to_string(),
                    member: x.to_string(),
                    heirs,
                    count: 1,
                    first: t,
                    last: t,
                });
            }
        }
    }
    out
}

fn bounded(after: &Lineage, remap: &Remap, inputs: &Inputs) -> Option<Bounded> {
    let until_at = remap.until_at?;
    let mut kept = Vec::new();
    let mut expires = Vec::new();
    for (_, x) in from_members(remap) {
        let switches = inputs.switches.get(x).into_iter().flatten().filter(|t| in_epoch(remap, **t)).count();
        kept.push(Kept {
            member: x.to_string(),
            heirs: lineage::resolve(after, x, remap.effective_at, until_at, Reading::Record).ids,
            switches: u32::try_from(switches).unwrap_or(u32::MAX),
        });
        expires.push(Expiry {
            member: x.to_string(),
            during: lineage::resolve(after, x, 0, remap.effective_at, Reading::Current).ids,
            after: lineage::resolve(after, x, 0, until_at, Reading::Current).ids,
        });
    }
    Some(Bounded { until_at, kept, expires })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::front_projection::Current;
    use crate::front_system::System;
    use crate::identity::access::Chat;
    use crate::identity::lineage::RemapEntry;

    fn account() -> Config {
        let mut cfg = Config { account_id: "acct".into(), ..Config::default() };
        for id in ["wren", "ember"] {
            cfg.members.insert(id.into(), Member { id: id.into(), ..Member::default() });
        }
        cfg
    }

    fn chats() -> Chats {
        let chat = Chat {
            id: "c".into(),
            kind: ChannelKind::MemberDm,
            space: SpaceKind::Internal,
            listed: Ok(vec!["wren".into()]),
            ..Chat::default()
        };
        Chats::from([("c".to_string(), chat)])
    }

    fn wren_to_ember(effective_at: i64) -> Remap {
        Remap {
            id: "rm".into(),
            effective_at,
            entries: vec![RemapEntry {
                id: "e1".into(),
                from: vec!["wren".into()],
                to: vec!["ember".into()],
                mode: RemapMode::Replaced,
                past: Past::Heirs,
                ..RemapEntry::default()
            }],
            ..Remap::default()
        }
    }

    fn run(cfg: &Config, remap: &Remap, at: i64) -> Preview {
        let system = System::default();
        let presence = Current { resolved: system.resolve(), system };
        preview(cfg, &Moment { at, presence: &presence, reader: None }, &chats(), &Inputs::default(), remap)
    }

    #[test]
    fn preview_distinguishes_speaking_from_seeing() {
        let mut cfg = account();
        cfg.members.insert("ash".into(), Member { id: "ash".into(), ..Default::default() });
        cfg.types.insert(
            "t".into(),
            serde_json::from_value(serde_json::json!({"id":"t","directional":true,"effects":{"act":"forward"}}))
                .unwrap(),
        );
        cfg.relations.push(serde_json::from_value(serde_json::json!({"id":"r","type_id":"t","ends":[{"role":"from","kind":"member","id":"ash"},{"role":"to","kind":"member","id":"ember"}]})).unwrap());
        let mut dm = chats();
        dm.get_mut("c").unwrap().space = SpaceKind::Dm;
        let system = System::default();
        let presence = Current { resolved: system.resolve(), system };
        let p = preview(
            &cfg,
            &Moment { at: 0, presence: &presence, reader: None },
            &dm,
            &Inputs::default(),
            &wren_to_ember(0),
        );
        assert!(p.speaker_changes["c"].1.contains(&"ash".to_string()));
    }

    #[test]
    fn the_default_past_follows_the_mode_table() {
        let table = [
            (RemapMode::Dormant, Past::Keep),
            (RemapMode::Recreated, Past::Heirs),
            (RemapMode::Replaced, Past::Heirs),
            (RemapMode::Shared, Past::Both),
            (RemapMode::Unknown, Past::Keep),
            (RemapMode::Ended, Past::Keep),
        ];
        for (mode, past) in table {
            assert_eq!(past_default(mode), past, "{mode:?}");
        }
    }

    #[test]
    fn a_remap_dated_later_previews_what_it_will_change() {
        // Read at the remap's own date: at 100 a remap from 500 does not apply yet, but its preview
        // must still say that ember will reach the chat.
        let p = run(&account(), &wren_to_ember(500), 100);
        assert_eq!(p.gains.len(), 1);
        assert_eq!((p.gains[0].heir.as_str(), p.gains[0].what, p.gains[0].via.as_str()), ("ember", What::Chat, "wren"));
        assert!(p.export_first);
    }

    #[test]
    fn a_remap_already_applied_or_reversed_is_previewed_as_if_written_now() {
        // Previewing the same remap again (or a reversed one being re-applied) reads it once, applied.
        let mut cfg = account();
        let mut applied = wren_to_ember(100);
        applied.reversed = true;
        cfg.lineage.remaps.push(applied.clone());
        let p = run(&cfg, &applied, 200);
        assert_eq!(p.gains.iter().map(|g| g.heir.as_str()).collect::<Vec<_>>(), ["ember"]);
        assert!(p.conflicts.is_empty(), "a remap never overlaps itself: {:?}", p.conflicts);
    }
}
