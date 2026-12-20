//! IDENTITY_STEP2 §5 / D-545: exhaustive-or-warn effect-change preview over condition atoms.
//! Changes are complete editor snapshots, never LWW patches.
use super::*;
use crate::front::SubjectType;
use crate::front_system::{Front, Presence, System};
use access::Chats;
use expand::{Counted, Entry, Walk};
use explain::{Copy, Words};
use std::collections::VecDeque;

/// Maximum presence-atom budget (2^ATOM_CAP assignments) for exhaustive enumeration (D-545).
/// Above this cap, preview does not sample: it marks all relevant rows incomplete.
const ATOM_CAP: usize = 8;
const MAX_ASSIGNMENTS: usize = 1 << ATOM_CAP;
const MAX_CUBES_PER_FACT: usize = ATOM_CAP;
const MAX_TIME_STEPS: usize = 1024;
const MAX_SCENARIOS: usize = 32;

pub enum Change {
    Type(RelType),
    Relation(Relation),
}

#[derive(Serialize)]
pub struct ChatDelta {
    pub visible_before: bool,
    pub visible_after: bool,
    pub kept_added: Vec<String>,
    pub kept_removed: Vec<String>,
    pub speakers_added: Vec<String>,
    pub speakers_removed: Vec<String>,
}

#[derive(Serialize)]
pub struct Situation {
    pub at: i64,
    pub here: Vec<String>,
    pub when: String,
    pub chats: BTreeMap<String, ChatDelta>,
}

#[derive(Default, Serialize)]
pub struct ImpactPreview {
    pub scenarios: Vec<Situation>,
    pub blocking_rows: Vec<String>,
    pub total_rows: usize,
    pub active_now: usize,
    pub conditional_or_future: usize,
    pub partially_overridden: usize,
    pub fully_overridden: usize,
    pub impossible_conditions: Vec<String>,
    pub incomplete: Vec<String>,
    pub incomplete_warning: Option<String>,
    pub future: Vec<String>,
    pub false_condition: Vec<String>,
    pub set_aside: Vec<String>,
    pub title: String,
    pub banner: Vec<String>,
    pub sentences: Vec<String>,
    pub footer: String,
    pub gains: BTreeSet<String>,
    pub losses: BTreeSet<String>,
    pub conditional: BTreeSet<String>,
    pub display: BTreeSet<String>,
    pub no_access_change: Option<String>,
    pub uncertain_warning: Option<String>,
}

pub fn validate_shape_compatibility(cfg: &Config, ty: &RelType) -> Vec<String> {
    let mut ids: Vec<_> = expand::preview_rows(cfg)
        .into_iter()
        .filter(|row| row.type_id == ty.id && (ty.deleted || !ends_fit_type(ty, &row.ends)))
        .map(|row| row.id)
        .collect();
    crate::sort::by(&mut ids, Ord::cmp);
    ids
}

// Compare only changed slots. A row overriding an unrelated effect still inherits
// this edit. Use D-537's merge for both sides, including purpose-level resets.
fn overrides(row: &Relation, old: &RelType, new: &RelType) -> (bool, bool) {
    let (a, b) = (&old.effects, &new.effects);
    let (x, y) = (row.effects.merged_over(a), row.effects.merged_over(b));
    let mut kept = false;
    let mut changed =
        old.transitive != new.transitive || old.exclusive != new.exclusive || old.reciprocal != new.reciprocal;
    let mut slot = |diff: bool, applies: bool| {
        if diff {
            kept |= !applies;
            changed |= applies;
        }
    };
    slot(old.priority != new.priority, row.priority.is_none());
    slot(a.inseparable != b.inseparable, x.inseparable != y.inseparable);
    slot(a.one_shown != b.one_shown, x.one_shown != y.one_shown);
    for forward in [true, false] {
        for effect in expand::DIRECT_EFFECTS {
            let read = |e: &Effects| e.of(effect).and_then(|d| d.in_direction(forward));
            slot(read(a) != read(b), read(&x) != read(&y));
        }
        for p in expand::PURPOSES {
            let read = |e: &Effects| match &e.present {
                None => None,
                Some(PresentValue::Off) => Some(false),
                Some(PresentValue::ByPurpose(m)) => m.get(p).and_then(|d| d.in_direction(forward)),
            };
            slot(read(a) != read(b), read(&x) != read(&y));
        }
    }
    (kept && changed, kept && !changed)
}

impl ImpactPreview {
    fn banner(&mut self) {
        let (n, p, f, c, i) = (
            self.total_rows,
            self.partially_overridden,
            self.fully_overridden,
            self.conditional_or_future,
            self.impossible_conditions.len(),
        );
        if n == 0 {
            return;
        }
        let s = |k| if k == 1 { "" } else { "s" };
        if p + f == 0 {
            self.banner.push(format!("Applies to {n} relationship{}.", s(n)));
        } else {
            let mut clauses = vec![];
            if p > 0 {
                clauses.push(format!("{p} partially overridden"));
            }
            if f > 0 {
                clauses.push(format!("{f} kept by their own overrides"));
            }
            self.banner.push(format!("Applies to {} of {n} relationship{} ({}).", n - f, s(n), clauses.join(", ")));
        }
        if c > 0 {
            self.banner.push(format!("Includes {c} conditional or future relationship{}.", s(c)));
        }
        if i > 0 {
            self.banner.push(format!(
                "{i} relationship{} {} a condition that can never match.",
                s(i),
                if i == 1 { "has" } else { "have" }
            ));
        }
    }
    fn set_warning(&mut self) {
        if !self.incomplete.is_empty() {
            let n = self.incomplete.len();
            let suffix = if n == 1 { "" } else { "s" };
            self.incomplete_warning = Some(format!(
                "Some conditional changes weren't fully checked ({n} relationship{suffix}). They may change access too."
            ));
        }
    }
}

type Fact = (Effect, String, String, String);
type Facts = BTreeSet<Fact>;
type Delta = BTreeSet<(bool, Fact)>;
type ChatMap = BTreeMap<(Effect, bool, String, String), BTreeSet<String>>;
type ExclEntry = (String, Vec<String>, Vec<String>);

fn diff_facts(a: &Facts, b: &Facts) -> Delta {
    a.difference(b).map(|f| (false, f.clone())).chain(b.difference(a).map(|f| (true, f.clone()))).collect()
}

fn display(effect: Effect) -> bool {
    matches!(effect, Effect::Listed | Effect::Shown | Effect::Side | Effect::Posts | Effect::OneShown)
}

fn facts(cfg: &Config, c: &Counted, cache: &GraphCache) -> Facts {
    let mut result = Facts::new();
    for ((a, b), scopes) in cache.preview_scopes() {
        for scope in scopes {
            let key = match scope {
                ShowScope::Fronts => "fronts",
                ShowScope::Lists => "lists",
                ShowScope::Others => "others",
            };
            result.insert((Effect::OneShown, a.clone(), b.clone(), key.into()));
        }
    }
    for (effect, edges, purpose) in c
        .edges
        .iter()
        .map(|(k, v)| (*k, v, ""))
        .chain(c.present_edges.iter().map(|(k, v)| (Effect::Present, v, k.as_str())))
    {
        let mut seen = BTreeSet::new();
        for edge in edges {
            let to = edge.to.as_str();
            if effect == Effect::Listed {
                result.insert((effect, edge.from.to_string(), to.into(), edge.reltype.to_string()));
                continue;
            }
            if effect == Effect::Posts {
                let from = edge.from.as_str();
                if seen.insert(from) {
                    for id in access::profile_posts(cfg, c, from).into_iter().skip(1) {
                        result.insert((effect, from.into(), id, String::new()));
                    }
                }
                continue;
            }
            if !seen.insert(to) {
                continue;
            }
            let id = to.to_string();
            let seeds = std::slice::from_ref(&id);
            let ids: Vec<String> = match effect {
                Effect::SeeMessages => match access::audience(cfg, c, Some(seeds)) {
                    access::Readers::Only(ids) => ids,
                    access::Readers::Any => vec![],
                },
                Effect::Side => access::side(cfg, c, seeds).into_iter().collect(),
                _ => expand::reach(
                    &vec![Entry { member: id.clone(), primary: false, layers: vec![], why: vec![] }],
                    effect,
                    edges,
                    Walk::Against,
                )
                .into_iter()
                .map(|e| e.member)
                .collect(),
            };
            for from in ids {
                if from != to {
                    result.insert((effect, from, id.clone(), purpose.into()));
                }
            }
        }
    }
    for (a, group) in &c.inseparable {
        for b in group {
            if a < b {
                result.insert((Effect::Inseparable, a.clone(), b.clone(), String::new()));
            }
        }
    }
    result
}

fn row_nodes(cfg: &Config, row: &Relation, times: &[i64]) -> BTreeSet<String> {
    let mut ids: BTreeSet<String> = row.ends.iter().map(|e| e.id.clone()).collect();
    for &t in times {
        for (_, expanded) in expand::expanded_ends(cfg, &row.ends, t) {
            ids.extend(expanded);
        }
    }
    ids
}

fn link_all(adj: &mut BTreeMap<String, BTreeSet<String>>, ids: &BTreeSet<String>) {
    if let Some(first) = ids.iter().next() {
        for other in ids.iter().skip(1) {
            adj.entry(first.clone()).or_default().insert(other.clone());
            adj.entry(other.clone()).or_default().insert(first.clone());
        }
    }
}

fn component_from(adj: &BTreeMap<String, BTreeSet<String>>, seeds: &BTreeSet<String>) -> BTreeSet<String> {
    let mut comp = seeds.clone();
    let mut q: VecDeque<String> = seeds.iter().cloned().collect();
    while let Some(node) = q.pop_front() {
        for next in adj.get(&node).into_iter().flatten() {
            if comp.insert(next.clone()) {
                q.push_back(next.clone());
            }
        }
    }
    comp
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum AtomLabel {
    Member(String),
    Group(String),
    Anyone,
}

#[derive(Clone, Debug)]
struct PresenceAtom {
    front: String,
    layer: Option<String>,
    members: Vec<String>,
    rep: String,
    label: AtomLabel,
    renderable: bool,
}

#[derive(Clone, Debug)]
struct TimeSlice {
    interval_idx: usize,
    tw_bits: u32,
    at: i64,
}

#[derive(Clone, Debug)]
struct Assignment {
    interval_idx: usize,
    bits: u32,
    at: i64,
    p_mask: usize,
    eval_idx: usize,
}

struct EvalResult {
    delta: Delta,
    changed_chats: ChatMap,
    exclusions: Vec<ExclEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Cube {
    min_interval: usize,
    mask: u32,
    value: u32,
}

impl Cube {
    fn matches(self, a: &Assignment) -> bool {
        a.interval_idx >= self.min_interval && (a.bits & self.mask) == self.value
    }
    fn is_sound(self, assignments: &[Assignment], in_set: &[bool]) -> bool {
        assignments.iter().enumerate().all(|(i, a)| !self.matches(a) || in_set[i])
    }
    fn complexity(self) -> usize {
        self.mask.count_ones() as usize + usize::from(self.min_interval > 0)
    }
}

fn chat_compare(
    cfg: &Config,
    x: &Counted,
    after: &Config,
    y: &Counted,
    chats: &Chats,
    record_deltas: bool,
) -> (BTreeMap<String, ChatDelta>, ChatMap, Vec<ExclEntry>) {
    let mut changed_chats: ChatMap = BTreeMap::new();
    let mut exclusions: Vec<ExclEntry> = Vec::new();
    let mut deltas = BTreeMap::new();
    for id in chats.keys() {
        let old = access::chat_answer(cfg, x, chats, id, None);
        let new = access::chat_answer(after, y, chats, id, None);
        if old.space != access::SpaceKind::Internal && old.excluded != new.excluded {
            exclusions.push((id.clone(), old.excluded, new.excluded));
        }
        let (a, b) = (old.access, new.access);
        if a.visible == b.visible && a.kept == b.kept && a.speakers == b.speakers {
            continue;
        }
        if record_deltas {
            let added = |new: &[String], old: &[String]| new.iter().filter(|m| !old.contains(m)).cloned().collect();
            deltas.insert(
                id.clone(),
                ChatDelta {
                    visible_before: a.visible,
                    visible_after: b.visible,
                    kept_added: added(&b.kept, &a.kept),
                    kept_removed: added(&a.kept, &b.kept),
                    speakers_added: added(&b.speakers, &a.speakers),
                    speakers_removed: added(&a.speakers, &b.speakers),
                },
            );
        } else {
            for (effect, was, now) in [(Effect::See, a.kept, b.kept), (Effect::Act, a.speakers, b.speakers)] {
                for (gain, from, to, seeds) in [(true, &was, &now, &new.seeds), (false, &now, &was, &old.seeds)] {
                    for member in to.iter().filter(|m| !from.contains(m)) {
                        for seed in seeds {
                            changed_chats
                                .entry((effect, gain, member.clone(), seed.member.clone()))
                                .or_default()
                                .insert(id.clone());
                        }
                    }
                }
            }
        }
    }
    (deltas, changed_chats, exclusions)
}

fn render_delta(
    p: &mut ImpactPreview,
    conditional_access: &mut bool,
    copy: &Copy<'_>,
    prefix: &str,
    delta: &Delta,
    changed_chats: &ChatMap,
    exclusions: &[ExclEntry],
) {
    for (gain, (effect, u, v, key)) in delta {
        let gain = *gain;
        let will = if gain { "will" } else { "will no longer" };
        let (a, b, fronting) = (copy.name(u), copy.name(v), copy.term("fronting"));
        let ids_vec = || -> Vec<String> {
            changed_chats
                .get(&(*effect, gain, u.clone(), v.clone()))
                .map(|s| s.iter().cloned().collect())
                .unwrap_or_default()
        };
        let line = match effect {
            Effect::See => {
                let ids = ids_vec();
                let while_here = if gain && prefix.is_empty() { format!("While {a} is here, ") } else { String::new() };
                let count = if gain || ids.is_empty() {
                    copy.chats(&ids, false)
                } else {
                    format!(" ({} chat{})", ids.len(), if ids.len() == 1 { "" } else { "s" })
                };
                format!("{while_here}{a} {will} see {b}'s private chats{count}.")
            }
            Effect::Act => {
                let ids = ids_vec();
                if ids.is_empty() {
                    format!("{a} {} speak in private chats kept to {b}.", if gain { "can" } else { "can no longer" })
                } else {
                    format!("{a} {will} be able to speak in {}.", copy.chats(&ids, true))
                }
            }
            Effect::SeeMessages => {
                format!("While {a} is {fronting} or co-conscious, {a} {will} read messages kept to {b}.")
            }
            Effect::Inseparable => {
                let ids: Vec<String> = exclusions
                    .iter()
                    .filter_map(|(id, old, new)| {
                        let (from, to) = if gain { (old, new) } else { (new, old) };
                        ((from.contains(u) != from.contains(v)) && to.contains(u) && to.contains(v)).then(|| id.clone())
                    })
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                format!(
                    "{a} and {b} {will} both be excluded from chats where either is excluded{}.",
                    copy.chats(&ids, false)
                )
            }
            Effect::Present => {
                let has = |k: &str| delta.contains(&(gain, (*effect, u.clone(), v.clone(), k.to_owned())));
                if expand::PURPOSES.iter().find(|k| has(k)).copied() != Some(key.as_str()) {
                    continue;
                }
                format!("When {b} counts for {}, {a} {will} count too.", explain::purposes(has))
            }
            Effect::Shown => format!("{a} {will} show as {fronting} with {b} on your own screens."),
            Effect::Side => format!("{a}'s messages {will} sit on your side when {b} is speaking."),
            Effect::Listed => format!("{a} {will} be listed as \"{}\" on {b}'s profile.", copy.name(key)),
            Effect::Posts => format!("{a}'s profile {will} list {b}'s posts on your devices."),
            Effect::OneShown => {
                let subject = if gain {
                    format!("Only one of {a} and {b} will show")
                } else {
                    format!("{a} and {b} will be able to show together")
                };
                if key == "others" {
                    format!("{subject} to friends (at your next normal reveal, if shared).")
                } else {
                    let changed: Vec<_> = [("fronts", ShowScope::Fronts), ("lists", ShowScope::Lists)]
                        .into_iter()
                        .filter(|(k, _)| delta.contains(&(gain, (*effect, u.clone(), v.clone(), (*k).into()))))
                        .map(|(_, s)| s)
                        .collect();
                    format!("{subject}{} {}.", if gain { " at a time" } else { "" }, copy.scopes(&changed))
                }
            }
        };
        if prefix.is_empty() {
            let dest = if display(*effect) {
                &mut p.display
            } else if gain != (*effect == Effect::Inseparable) {
                &mut p.gains
            } else {
                &mut p.losses
            };
            dest.insert(line);
        } else {
            *conditional_access |= !display(*effect);
            p.conditional.insert(format!("{prefix}{line}"));
        }
    }
}

fn describe_cube(
    cube: Cube,
    account_id: &str,
    interval_starts: &[i64],
    pres_atoms: &[PresenceAtom],
    time_leaves: &[serde_json::Value],
    copy: &Copy<'_>,
) -> String {
    let mut here = vec![];
    let mut parts = vec![];
    for (i, atom) in pres_atoms.iter().enumerate() {
        if (cube.mask >> i) & 1 == 0 {
            continue;
        }
        let on = (cube.value >> i) & 1 != 0;
        let name = match &atom.label {
            AtomLabel::Member(id) | AtomLabel::Group(id) => copy.name(id),
            AtomLabel::Anyone => copy.name("anyone"),
        };
        if atom.front == account_id && atom.layer.is_none() {
            if on { here.push(name.to_owned()) } else { parts.push(format!("{name} is away")) }
        } else {
            let layer = atom.layer.as_deref().map_or_else(String::new, |l| format!(" ({})", copy.name(l)));
            parts.push(format!("{name} is {}in {}{layer}", if on { "" } else { "not " }, copy.name(&atom.front)));
        }
    }
    for (j, leaf) in time_leaves.iter().enumerate() {
        let bit = pres_atoms.len() + j;
        if (cube.mask >> bit) & 1 != 0 {
            parts.push(condition::describe_time(leaf, (cube.value >> bit) & 1 != 0, copy.term("system")));
        }
    }
    if !here.is_empty() {
        let verb = match here.len() {
            1 => "is here",
            2 => "are both here",
            _ => "are here",
        };
        parts.insert(0, format!("{} {verb}", here.join(" and ")));
    }
    let summary = parts.join(" and ");
    let mut prefix = if cube.min_interval > 0 {
        format!("Starting {}", crate::front::civil_date(interval_starts[cube.min_interval].div_euclid(86_400_000)))
    } else {
        String::new()
    };
    if !summary.is_empty() {
        prefix.push_str(if cube.min_interval > 0 { ", when " } else { "When " });
        prefix.push_str(&summary);
    }
    if !prefix.is_empty() {
        prefix.push_str(": ");
    }
    prefix
}

fn collect_presence_atoms(
    cfg: &Config,
    relevant_rows: &[&Relation],
    interval_starts: &[i64],
) -> (Vec<PresenceAtom>, Vec<serde_json::Value>, bool) {
    struct Clause {
        members: Vec<String>,
        who_member: Option<String>,
        who_group: Option<String>,
        who_anyone: bool,
    }
    let mut by_front: BTreeMap<String, (BTreeSet<String>, bool, Vec<Clause>)> = BTreeMap::new();
    let mut time_leaves: Vec<serde_json::Value> = Vec::new();
    let active_all: Vec<String> = cfg.members.iter().filter(|(_, m)| m.active()).map(|(id, _)| id.clone()).collect();

    for r in relevant_rows {
        let Some(expr) = r.condition.as_ref().filter(|e| condition::valid(e)) else { continue };
        condition::visit_time(expr, &mut |leaf| {
            if !time_leaves.contains(leaf) {
                time_leaves.push(leaf.clone());
            }
        });
        condition::visit_present(expr, &mut |p| {
            let entry = by_front
                .entry(p.front.unwrap_or(&cfg.account_id).to_owned())
                .or_insert_with(|| (BTreeSet::new(), false, Vec::new()));
            if p.layers.is_empty() {
                entry.1 = true;
            } else {
                entry.0.extend(p.layers.iter().map(|l| (*l).to_owned()));
            }
            let members = if p.who_anyone {
                active_all.clone()
            } else {
                interval_starts
                    .iter()
                    .flat_map(|&t| condition::active_subjects(cfg, t, p.who_member, p.who_group))
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect()
            };
            if !members.is_empty() {
                entry.2.push(Clause {
                    members,
                    who_member: p.who_member.map(str::to_owned),
                    who_group: p.who_group.map(str::to_owned),
                    who_anyone: p.who_anyone,
                });
            }
        });
    }
    crate::sort::by(&mut time_leaves, |a, b| a.to_string().cmp(&b.to_string()));

    let mut atoms = Vec::new();
    for (front, (explicit_layers, has_unlayered, clauses)) in by_front {
        let mut layer_slots: Vec<(Option<String>, bool)> = if explicit_layers.is_empty() {
            vec![(None, true)]
        } else {
            let mut slots: Vec<_> = explicit_layers.iter().map(|l| (Some(l.clone()), true)).collect();
            if has_unlayered {
                let fb = ["front", "cocon", "present", "__other"]
                    .into_iter()
                    .find(|&l| !explicit_layers.contains(l))
                    .unwrap_or("__other");
                slots.push((Some(fb.to_owned()), false));
            }
            slots
        };
        let mut sigs: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (ci, c) in clauses.iter().enumerate() {
            for m in &c.members {
                sigs.entry(m.clone()).or_default().push(ci);
            }
        }
        let mut classes: BTreeMap<Vec<usize>, Vec<String>> = BTreeMap::new();
        for (m, sig) in sigs {
            classes.entry(sig).or_default().push(m);
        }
        for (sig, members) in classes {
            let same_group = clauses[sig[0]]
                .who_group
                .as_deref()
                .filter(|&g| sig.iter().all(|&ci| clauses[ci].who_group.as_deref() == Some(g)));
            let same_member = clauses[sig[0]]
                .who_member
                .as_deref()
                .filter(|&m| sig.iter().all(|&ci| clauses[ci].who_member.as_deref() == Some(m)));
            let units: Vec<(Vec<String>, AtomLabel, bool)> = if members.len() == 1 {
                let id = members[0].clone();
                vec![(members, AtomLabel::Member(id), true)]
            } else if let Some(g) = same_group
                && clauses[sig[0]].members == members
            {
                vec![(members, AtomLabel::Group(g.to_owned()), true)]
            } else if sig.iter().all(|&ci| clauses[ci].who_anyone) && members == active_all {
                vec![(members, AtomLabel::Anyone, true)]
            } else if let Some(m) = same_member
                && clauses[sig[0]].members == members
            {
                vec![(members, AtomLabel::Member(m.to_owned()), true)]
            } else if members.len() <= ATOM_CAP {
                members.into_iter().map(|id| (vec![id.clone()], AtomLabel::Member(id), true)).collect()
            } else {
                vec![(members, AtomLabel::Anyone, false)]
            };
            for (ms, label, unit_ok) in units {
                for (layer, layer_ok) in &mut layer_slots {
                    atoms.push(PresenceAtom {
                        front: front.clone(),
                        layer: layer.clone(),
                        rep: ms[0].clone(),
                        members: ms.clone(),
                        label: label.clone(),
                        renderable: unit_ok && *layer_ok,
                    });
                    if atoms.len() > ATOM_CAP {
                        return (atoms, time_leaves, true);
                    }
                }
            }
        }
    }
    crate::sort::by(&mut atoms, |a, b| (&a.front, &a.rep, &a.layer).cmp(&(&b.front, &b.rep, &b.layer)));
    (atoms, time_leaves, false)
}

fn build_system(base: &System, atoms: &[PresenceAtom], p_mask: usize) -> System {
    let mut sys = base.clone();
    for (i, atom) in atoms.iter().enumerate() {
        let f =
            sys.fronts.entry(atom.front.clone()).or_insert_with(|| Front::new(atom.front.clone(), atom.front.clone()));
        f.deleted = false;
        f.follow = None;
        f.overridden = false;
        let matches_entry = |p: &Presence| {
            p.subject_type == SubjectType::Member
                && atom.members.contains(&p.subject_id)
                && atom.layer.as_deref().is_none_or(|l| p.layer_id == l)
        };
        if (p_mask >> i) & 1 != 0 {
            if !f.own.iter().any(matches_entry) {
                f.own.push(Presence {
                    subject_type: SubjectType::Member,
                    subject_id: atom.rep.clone(),
                    layer_id: atom.layer.clone().unwrap_or_else(|| "front".into()),
                    is_primary: false,
                });
            }
        } else {
            f.own.retain(|p| !matches_entry(p));
        }
    }
    sys
}

fn find_cover(
    assignments: &[Assignment],
    change_set: &[usize],
    renderable_mask: u32,
    interval_renderable: &[bool],
    k_bool: usize,
) -> Option<Vec<Cube>> {
    if change_set.len() == assignments.len() {
        return Some(vec![Cube { min_interval: 0, mask: 0, value: 0 }]);
    }
    let mut in_set = vec![false; assignments.len()];
    for &i in change_set {
        in_set[i] = true;
    }
    let max_ok_le = |idx: usize| (0..=idx).rev().find(|&j| interval_renderable[j]).unwrap_or(0);
    let c_min = |a: &Assignment| Cube {
        min_interval: max_ok_le(a.interval_idx),
        mask: renderable_mask,
        value: a.bits & renderable_mask,
    };
    if change_set.iter().any(|&i| !c_min(&assignments[i]).is_sound(assignments, &in_set)) {
        return None;
    }
    let minimize = |mut cube: Cube| -> Cube {
        for j in (0..cube.min_interval).rev() {
            if interval_renderable[j] {
                let t = Cube { min_interval: j, ..cube };
                if t.is_sound(assignments, &in_set) {
                    cube = t;
                }
            }
        }
        for drop_val in [0u32, 1u32] {
            for b in 0..k_bool {
                let bit = 1u32 << b;
                if (cube.mask & bit) != 0 && ((cube.value >> b) & 1) == drop_val {
                    let t = Cube { mask: cube.mask & !bit, value: cube.value & !bit, ..cube };
                    if t.is_sound(assignments, &in_set) {
                        cube = t;
                    }
                }
            }
        }
        cube
    };

    // Fast path: single-cube exact cover via bounding cube.
    let min_int = max_ok_le(change_set.iter().map(|&i| assignments[i].interval_idx).min().unwrap());
    let same_ones = change_set.iter().fold(!0u32, |acc, &i| acc & assignments[i].bits);
    let same_zeros = change_set.iter().fold(!0u32, |acc, &i| acc & !assignments[i].bits);
    let b_mask = (same_ones | same_zeros) & renderable_mask;
    let bounding = Cube { min_interval: min_int, mask: b_mask, value: same_ones & b_mask };
    if bounding.is_sound(assignments, &in_set) {
        return Some(vec![minimize(bounding)]);
    }

    // Multi-cube cover: primes of complexity 1, then 2, then greedy generalization.
    let mut primes: Vec<Cube> = Vec::new();
    let mut covered = vec![false; assignments.len()];
    let try_add = |c: Cube, require_new: bool, primes: &mut Vec<Cube>, covered: &mut [bool]| {
        if !c.is_sound(assignments, &in_set) {
            return;
        }
        if require_new && !change_set.iter().any(|&i| !covered[i] && c.matches(&assignments[i])) {
            return;
        }
        let c = minimize(c);
        let mut hits = false;
        for &i in change_set {
            if c.matches(&assignments[i]) {
                hits = true;
                covered[i] = true;
            }
        }
        if hits && !primes.contains(&c) {
            primes.push(c);
        }
    };

    let ok_ints: Vec<usize> =
        interval_renderable.iter().enumerate().skip(1).filter(|&(_, ok)| *ok).map(|(j, _)| j).collect();
    let ok_bits: Vec<usize> = (0..k_bool).filter(|&b| (renderable_mask >> b) & 1 != 0).collect();
    for &j in &ok_ints {
        try_add(Cube { min_interval: j, mask: 0, value: 0 }, false, &mut primes, &mut covered);
    }
    for &b in &ok_bits {
        let bit = 1u32 << b;
        try_add(Cube { min_interval: 0, mask: bit, value: bit }, false, &mut primes, &mut covered);
        try_add(Cube { min_interval: 0, mask: bit, value: 0 }, false, &mut primes, &mut covered);
    }
    if change_set.iter().any(|&i| !covered[i]) {
        for &j in &ok_ints {
            for &b in &ok_bits {
                let bit = 1u32 << b;
                try_add(Cube { min_interval: j, mask: bit, value: bit }, true, &mut primes, &mut covered);
                try_add(Cube { min_interval: j, mask: bit, value: 0 }, true, &mut primes, &mut covered);
            }
        }
        for (ia, &b1) in ok_bits.iter().enumerate() {
            for &b2 in &ok_bits[ia + 1..] {
                let mask = (1u32 << b1) | (1u32 << b2);
                for v1 in [1u32 << b1, 0] {
                    for v2 in [1u32 << b2, 0] {
                        try_add(Cube { min_interval: 0, mask, value: v1 | v2 }, true, &mut primes, &mut covered);
                    }
                }
            }
        }
    }
    for &i in change_set {
        if !covered[i] {
            try_add(c_min(&assignments[i]), false, &mut primes, &mut covered);
        }
    }

    // Minimal set cover: essential primes first, then greedy largest-uncovered.
    let mut selected: Vec<Cube> = Vec::new();
    let mut done = vec![false; assignments.len()];
    let pick = |c: Cube, selected: &mut Vec<Cube>, done: &mut [bool]| {
        if !selected.contains(&c) {
            selected.push(c);
            for &k in change_set {
                if c.matches(&assignments[k]) {
                    done[k] = true;
                }
            }
        }
    };
    for &i in change_set {
        if done[i] {
            continue;
        }
        let mut sole = None;
        for &c in &primes {
            if c.matches(&assignments[i]) {
                if sole.is_some() {
                    sole = None;
                    break;
                }
                sole = Some(c);
            }
        }
        if let Some(c) = sole {
            pick(c, &mut selected, &mut done);
        }
    }
    while change_set.iter().any(|&i| !done[i]) {
        if selected.len() >= MAX_CUBES_PER_FACT {
            return None;
        }
        let best = primes
            .iter()
            .filter(|c| !selected.contains(c))
            .map(|&c| (change_set.iter().filter(|&&i| !done[i] && c.matches(&assignments[i])).count(), c))
            .filter(|(gain, _)| *gain > 0)
            .max_by(|(ga, ca), (gb, cb)| {
                ga.cmp(gb)
                    .then_with(|| cb.complexity().cmp(&ca.complexity()))
                    .then_with(|| cb.min_interval.cmp(&ca.min_interval))
                    .then_with(|| cb.cmp(ca))
            })
            .map(|(_, c)| c)?;
        pick(best, &mut selected, &mut done);
    }
    (selected.len() <= MAX_CUBES_PER_FACT).then_some(selected)
}

pub fn impact(
    cfg: &Config,
    m: &Moment<'_>,
    chats: &Chats,
    change: Change,
    names: &Words,
    terminology: &Words,
) -> ImpactPreview {
    let mut p = ImpactPreview::default();
    let copy = Copy { names, terms: terminology };
    let mut after = cfg.clone();
    let mut row_id = None;
    let ty = match change {
        Change::Type(ty) => {
            p.blocking_rows = validate_shape_compatibility(cfg, &ty);
            after.types.insert(ty.id.clone(), ty.clone());
            ty
        }
        Change::Relation(r) => {
            let Some(ty) = lookup_type(cfg, &r.type_id) else {
                p.blocking_rows.push(r.id);
                return p;
            };
            if !r.deleted && !ends_fit_type(&ty, &r.ends) {
                p.blocking_rows.push(r.id);
                return p;
            }
            row_id = Some(r.id.clone());
            after.relations.retain(|old| old.id != r.id);
            after.relations.push(r);
            ty
        }
    };
    if !p.blocking_rows.is_empty() {
        return p;
    }
    let old = lookup_type(cfg, &ty.id).unwrap_or_default();
    let eff_before = expand::preview_rows(cfg);
    let eff_after = expand::preview_rows(&after);
    let rows: Vec<_> = eff_after
        .iter()
        .filter(|r| r.type_id == ty.id && row_id.as_ref().is_none_or(|id| *id == r.id))
        .cloned()
        .collect();
    p.total_rows = rows.len();
    let row = row_id.as_ref().and_then(|_| rows.first());
    let effects = row.map_or_else(|| ty.effects.clone(), |r| r.effects.merged_over(&ty.effects));
    let a = row.and_then(|r| r.ends.iter().find(|e| e.role != EndRole::To)).map_or("From", |e| copy.name(&e.id));
    let b = row.and_then(|r| r.ends.iter().rev().find(|e| e.role != EndRole::From)).map_or("To", |e| copy.name(&e.id));
    p.sentences = copy.sentences(&ty, &effects, a, b);
    if row.is_some_and(|r| !r.certain) && !p.sentences[0].starts_with("Name only.") {
        p.uncertain_warning = Some(format!(
            "Marked uncertain, but it still changes who sees and speaks: {} Turn off its effects below if you only want a label.",
            p.sentences.join(" ")
        ));
    }
    p.footer =
        copy.footer(matches!(&effects.one_shown, Some(OneShown::In(scopes)) if scopes.contains(&ShowScope::Others)));
    p.title = if rows.is_empty() && row_id.is_none() {
        "What this type will do".into()
    } else {
        format!("Review changes to \"{}\"", copy.name(&ty.id))
    };
    if rows.is_empty() && row_id.is_none() {
        return p;
    }

    // Current-moment counts (always use recorded time_rules and real presence "now").
    let mut left = GraphCache::default();
    let mut right = GraphCache::default();
    let x_now = resolve_reusing(cfg, m, "now", &mut left);
    let y_now = resolve_reusing(&after, m, "now", &mut right);
    let recorded_now = condition::recorded(&y_now.presence.value().fronts);
    let (active, aside) = expand::row_views_with_presence(&after, m.at, &recorded_now);
    let mut ends = BTreeSet::new();
    for r in &rows {
        if row_id.is_none() {
            let (partial, full) = overrides(r, &old, &ty);
            p.partially_overridden += usize::from(partial);
            p.fully_overridden += usize::from(full);
        }
        if active
            .iter()
            .any(|v| v.id == r.id && v.type_id == r.type_id && !expand::inactive_after_expansion(&v.expanded))
        {
            p.active_now += 1;
        }
        let future = r.since_at.is_some_and(|at| at > m.at);
        let conditional = r.condition.as_ref().is_some_and(|e| !condition::eval(&after, &recorded_now, m.at, e));
        let lost = aside.contains(&r.id);
        if future {
            p.future.push(r.id.clone());
        }
        if conditional {
            p.false_condition.push(r.id.clone());
        }
        if lost {
            p.set_aside.push(r.id.clone());
        }
        if future || conditional || lost {
            p.conditional_or_future += 1;
        }
        for (_, ids) in expand::expanded_ends(cfg, &r.ends, m.at) {
            ends.extend(ids);
        }
    }

    // Stage 1: relevant effective rows via connected component closure from edited rows.
    let mut remap_times = vec![m.at];
    remap_times
        .extend(cfg.lineage.remaps.iter().filter(|r| !r.reversed && r.effective_at > m.at).map(|r| r.effective_at));
    crate::sort::by(&mut remap_times, Ord::cmp);
    remap_times.dedup();

    let is_edited = |r: &Relation| row_id.as_ref().map_or(r.type_id == ty.id, |id| r.id == *id);
    let not_expired = |r: &Relation| r.until_at.is_none_or(|u| u > m.at);
    let mut seed_nodes = BTreeSet::new();
    let mut adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (src, list) in [(cfg, &eff_before), (&after, &eff_after)] {
        for r in list.iter().filter(|r| not_expired(r)) {
            let ids = row_nodes(src, r, &remap_times);
            if is_edited(r) {
                seed_nodes.extend(ids.iter().cloned());
            }
            link_all(&mut adj, &ids);
        }
    }
    for (chat_id, chat) in chats {
        let mut chat_members: BTreeSet<String> =
            cfg.prefs.chat_exclude.get(chat_id).into_iter().flatten().cloned().collect();
        if let Ok(listed) = &chat.listed {
            for id in listed {
                chat_members.insert(id.clone());
                for &t in &remap_times {
                    chat_members.extend(lineage::resolve_current(&cfg.lineage, std::slice::from_ref(id), t));
                }
            }
        }
        link_all(&mut adj, &chat_members);
    }
    let comp_nodes = component_from(&adj, &seed_nodes);

    let mut relevant_rows: Vec<&Relation> = Vec::new();
    let mut relevant_ids = BTreeSet::new();
    let mut edited_ids = BTreeSet::new();
    for (src, list) in [(cfg, &eff_before), (&after, &eff_after)] {
        for r in list {
            let ed = is_edited(r);
            if ed {
                edited_ids.insert(r.id.clone());
            }
            if not_expired(r) && (ed || row_nodes(src, r, &remap_times).iter().any(|id| comp_nodes.contains(id))) {
                relevant_ids.insert(r.id.clone());
                relevant_rows.push(r);
            }
        }
    }

    // Stage 2: deduplicated timeline boundaries, presence atoms, and reachable time slices.
    let mut interval_starts = remap_times.clone();
    for r in &relevant_rows {
        if r.since_at.zip(r.until_at).is_some_and(|(s, u)| s >= u) {
            continue;
        }
        for t in [r.since_at, r.until_at].into_iter().flatten().filter(|&t| t > m.at) {
            interval_starts.push(t);
        }
    }
    crate::sort::by(&mut interval_starts, Ord::cmp);
    interval_starts.dedup();
    let interval_renderable: Vec<bool> = (0..interval_starts.len())
        .map(|j| j == 0 || interval_starts[j].div_euclid(86_400_000) > interval_starts[j - 1].div_euclid(86_400_000))
        .collect();

    let (pres_atoms, time_leaves, mut exhausted) = collect_presence_atoms(cfg, &relevant_rows, &interval_starts);
    exhausted |= time_leaves.len() > 16;

    let mut before_hyp = cfg.clone();
    before_hyp.time_rules = condition::preview_rules(&cfg.time_rules, m.at);
    let mut after_hyp = after.clone();
    after_hyp.time_rules = condition::preview_rules(&after.time_rules, m.at);

    let mut time_slices: Vec<TimeSlice> = Vec::new();
    if !exhausted {
        'intervals: for (j, &start) in interval_starts.iter().enumerate() {
            let end = interval_starts.get(j + 1).copied().unwrap_or(i64::MAX);
            if time_leaves.is_empty() {
                time_slices.push(TimeSlice { interval_idx: j, tw_bits: 0, at: start });
                continue;
            }
            if !condition::has_offset(&after_hyp.time_rules, start) {
                exhausted = true;
                break;
            }
            let mut seen_masks = BTreeSet::new();
            let mut at = start;
            for step in 0..=MAX_TIME_STEPS {
                if step == MAX_TIME_STEPS {
                    exhausted = true;
                    break 'intervals;
                }
                let mask = time_leaves
                    .iter()
                    .enumerate()
                    .fold(0u32, |acc, (ti, leaf)| acc | (u32::from(condition::eval(&after_hyp, &[], at, leaf)) << ti));
                if seen_masks.insert(mask) {
                    time_slices.push(TimeSlice { interval_idx: j, tw_bits: mask, at });
                }
                let (_, next) = condition::next_time_bounds_for(&after_hyp.time_rules, time_leaves.iter(), at);
                if next == i64::MAX || next >= end || next.saturating_sub(start) > 8 * 86_400_000 {
                    break;
                }
                at = next;
            }
        }
    }

    let total_assignments = 1usize.checked_shl(pres_atoms.len() as u32).and_then(|n| n.checked_mul(time_slices.len()));
    if exhausted || pres_atoms.len() > ATOM_CAP || total_assignments.is_none_or(|n| n > MAX_ASSIGNMENTS) {
        p.incomplete.extend(if relevant_ids.is_empty() { &edited_ids } else { &relevant_ids }.iter().cloned());
        p.banner();
        p.set_warning();
        return p;
    }

    // Stage 3: exhaustive enumeration over every (time_slice, presence_bits) assignment.
    let mut eval_results: Vec<EvalResult> = Vec::new();
    let mut eval_cache: BTreeMap<(usize, Vec<bool>, Vec<bool>), usize> = BTreeMap::new();
    let mut assignments: Vec<Assignment> = Vec::with_capacity(total_assignments.unwrap());
    let mut ever_matched: BTreeMap<String, bool> =
        rows.iter().filter(|r| r.condition.is_some()).map(|r| (r.id.clone(), false)).collect();
    let (mut l_hyp, mut r_hyp) = (GraphCache::default(), GraphCache::default());
    let p_count = pres_atoms.len();

    for ts in &time_slices {
        for p_mask in 0..(1usize << p_count) {
            let sys = build_system(&m.presence.system, &pres_atoms, p_mask);
            let cur = crate::front_projection::Current { resolved: sys.resolve(), system: sys };
            let mom = Moment { at: ts.at, presence: &cur, reader: None };
            let rec = condition::recorded(&cur.resolved);
            let eb = condition::eligibility(&before_hyp, &rec, ts.at);
            let ea = condition::eligibility(&after_hyp, &rec, ts.at);

            for r in &rows {
                if let Some(e) = &r.condition
                    && !ever_matched.get(&r.id).copied().unwrap_or(true)
                    && r.since_at.is_none_or(|s| s <= ts.at)
                    && condition::eval(&after_hyp, &rec, ts.at, e)
                {
                    ever_matched.insert(r.id.clone(), true);
                }
            }

            let eval_idx = *eval_cache.entry((ts.interval_idx, eb, ea)).or_insert_with(|| {
                let rx = resolve_reusing(&before_hyp, &mom, "enum", &mut l_hyp);
                let ry = resolve_reusing(&after_hyp, &mom, "enum", &mut r_hyp);
                let delta = diff_facts(
                    &facts(&before_hyp, rx.counted.value(), &l_hyp),
                    &facts(&after_hyp, ry.counted.value(), &r_hyp),
                );
                let (changed_chats, exclusions) = if !chats.is_empty() && !delta.is_empty() {
                    let (_, cc, ex) =
                        chat_compare(&before_hyp, rx.counted.value(), &after_hyp, ry.counted.value(), chats, false);
                    (cc, ex)
                } else {
                    (BTreeMap::new(), Vec::new())
                };
                let idx = eval_results.len();
                eval_results.push(EvalResult { delta, changed_chats, exclusions });
                idx
            });
            assignments.push(Assignment {
                interval_idx: ts.interval_idx,
                bits: (p_mask as u32) | (ts.tw_bits << p_count),
                at: ts.at,
                p_mask,
                eval_idx,
            });
        }
    }

    p.impossible_conditions.extend(
        rows.iter()
            .filter(|r| r.condition.is_some() && !ever_matched.get(&r.id).copied().unwrap_or(true))
            .map(|r| r.id.clone()),
    );
    p.banner();

    // Stage 4: record actual chat-visibility scenarios ("now" + single-end probes when chats exist).
    if !chats.is_empty() {
        let push_situation = |scenarios: &mut Vec<Situation>, x: &Counted, y: &Counted| {
            let (deltas, _, _) = chat_compare(cfg, x, &after, y, chats, true);
            if !deltas.is_empty() {
                scenarios.push(Situation {
                    at: y.at,
                    here: y.here.iter().map(|e| e.member.clone()).collect(),
                    when: String::new(),
                    chats: deltas,
                });
            }
        };
        push_situation(&mut p.scenarios, x_now.counted.value(), y_now.counted.value());
        for id in ends {
            if p.scenarios.len() >= MAX_SCENARIOS {
                break;
            }
            let system = System::legacy(
                &cfg.account_id,
                vec![Presence {
                    subject_type: SubjectType::Member,
                    subject_id: id,
                    layer_id: "front".into(),
                    is_primary: true,
                }],
            );
            let presence = crate::front_projection::Current { resolved: system.resolve(), system };
            let moment = Moment { at: m.at, presence: &presence, reader: None };
            let x = resolve_reusing(cfg, &moment, "now", &mut left);
            let y = resolve_reusing(&after, &moment, "now", &mut right);
            push_situation(&mut p.scenarios, x.counted.value(), y.counted.value());
        }
    }

    // Stage 5: exact §6.3 cube cover for every changed fact across all assignments.
    let mut change_sets: BTreeMap<(bool, Fact), Vec<usize>> = BTreeMap::new();
    for (idx, a) in assignments.iter().enumerate() {
        for d in &eval_results[a.eval_idx].delta {
            change_sets.entry(d.clone()).or_default().push(idx);
        }
    }
    let k_bool = p_count + time_leaves.len();
    let renderable_mask =
        pres_atoms.iter().enumerate().fold(0u32, |acc, (i, atom)| acc | (u32::from(atom.renderable) << i))
            | (0..time_leaves.len()).fold(0u32, |acc, j| acc | (1u32 << (p_count + j)));

    let mut by_cube: BTreeMap<Cube, Delta> = BTreeMap::new();
    let mut uncovered: Vec<((bool, Fact), Vec<usize>)> = Vec::new();
    for (d, set) in change_sets {
        if let Some(cubes) = find_cover(&assignments, &set, renderable_mask, &interval_renderable, k_bool) {
            for c in cubes {
                by_cube.entry(c).or_default().insert(d.clone());
            }
        } else {
            uncovered.push((d, set));
        }
    }

    let mut conditional_access = false;
    for (&cube, delta) in &by_cube {
        let prefix = describe_cube(cube, &cfg.account_id, &interval_starts, &pres_atoms, &time_leaves, &copy);
        let mut union_chats: ChatMap = BTreeMap::new();
        let mut union_excls: Vec<ExclEntry> = Vec::new();
        let mut seen_evals = BTreeSet::new();
        for a in &assignments {
            if cube.matches(a) && seen_evals.insert(a.eval_idx) {
                let ev = &eval_results[a.eval_idx];
                for (k, ids) in &ev.changed_chats {
                    union_chats.entry(k.clone()).or_default().extend(ids.iter().cloned());
                }
                union_excls.extend(ev.exclusions.iter().cloned());
            }
        }
        render_delta(&mut p, &mut conditional_access, &copy, &prefix, delta, &union_chats, &union_excls);
    }

    // Lazily attribute any uncoverable fact to the relevant rows causing/gating it.
    if !uncovered.is_empty() {
        let mut live_by_eval: Vec<Option<BTreeSet<(String, String)>>> = vec![None; eval_results.len()];
        for a in &assignments {
            if live_by_eval[a.eval_idx].is_none() {
                let sys = build_system(&m.presence.system, &pres_atoms, a.p_mask);
                let resolved = sys.resolve();
                let rec = condition::recorded(&resolved);
                let mut live = expand::active_row_ids(&before_hyp, a.at, &rec);
                live.extend(expand::active_row_ids(&after_hyp, a.at, &rec));
                live_by_eval[a.eval_idx] = Some(live);
            }
        }
        let mut row_node_map: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
        for (src, list) in [(cfg, &eff_before), (&after, &eff_after)] {
            for r in list.iter().filter(|r| not_expired(r)) {
                row_node_map.entry((r.id.clone(), r.type_id.clone())).or_default().extend(row_nodes(
                    src,
                    r,
                    &remap_times,
                ));
            }
        }
        let cond_or_timed = |r: &Relation| {
            r.condition.is_some() || r.since_at.is_some_and(|s| s > m.at) || r.until_at.is_some_and(|u| u > m.at)
        };
        let mut incomplete_set: BTreeSet<String> = p.incomplete.iter().cloned().collect();
        for ((_, (_, u, v, _)), set) in &uncovered {
            let mut in_set = vec![false; assignments.len()];
            for &i in set {
                in_set[i] = true;
            }
            let (mut active_in, mut active_out) = (BTreeSet::new(), BTreeSet::new());
            for (idx, a) in assignments.iter().enumerate() {
                let live = live_by_eval[a.eval_idx].as_ref().unwrap();
                if in_set[idx] {
                    active_in.extend(live.iter().cloned());
                } else {
                    active_out.extend(live.iter().cloned());
                }
            }
            let mut active_adj = BTreeMap::new();
            for (key, nodes) in &row_node_map {
                if active_in.contains(key) {
                    link_all(&mut active_adj, nodes);
                }
            }
            let endpoints = BTreeSet::from([u.clone(), v.clone()]);
            let active_comp = component_from(&active_adj, &endpoints);
            let static_comp = component_from(&adj, &endpoints);
            let mut causing = BTreeSet::new();
            for r in &relevant_rows {
                let key = (r.id.clone(), r.type_id.clone());
                let Some(nodes) = row_node_map.get(&key) else { continue };
                let in_act = active_in.contains(&key) && nodes.iter().any(|n| active_comp.contains(n));
                let gates = cond_or_timed(r)
                    && (active_in.contains(&key) != active_out.contains(&key))
                    && nodes.iter().any(|n| static_comp.contains(n));
                if (in_act && (is_edited(r) || cond_or_timed(r))) || gates {
                    causing.insert(r.id.clone());
                }
            }
            if causing.is_empty() {
                causing = if !edited_ids.is_empty() { edited_ids.clone() } else { relevant_ids.clone() };
            }
            incomplete_set.extend(causing);
        }
        p.incomplete = incomplete_set.into_iter().collect();
    }

    p.set_warning();
    if p.gains.is_empty() && p.losses.is_empty() && !conditional_access && p.incomplete.is_empty() {
        p.no_access_change = Some(format!("No {}'s chat or speaking access changes.", copy.term("member")));
    }

    // Debug invariant (D-545): every rendered cube is sound, and every changed fact in every
    // assignment is covered by a rendered cube true in that assignment or the warning is on.
    #[cfg(debug_assertions)]
    {
        for (&cube, delta) in &by_cube {
            for a in &assignments {
                if cube.matches(a) {
                    for d in delta {
                        debug_assert!(
                            eval_results[a.eval_idx].delta.contains(d),
                            "unsound preview cube {cube:?} for fact {d:?} at assignment {a:?}"
                        );
                    }
                }
            }
        }
        if p.incomplete_warning.is_none() {
            for a in &assignments {
                for d in &eval_results[a.eval_idx].delta {
                    let ok = by_cube.iter().any(|(&cube, delta)| delta.contains(d) && cube.matches(a));
                    debug_assert!(ok, "uncovered preview fact {d:?} at assignment {a:?} with no warning");
                }
            }
        }
    }

    p
}
