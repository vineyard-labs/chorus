//! IDENTITY_STEP2 §5 / D-545: exhaustive-or-warn effect-change preview over a supported-input gate.
//! Changes are complete editor snapshots, never LWW patches.
use super::*;
use crate::front::SubjectType;
use crate::front_system::{Front, Presence, System};
use access::Chats;
use expand::{ActingRows, Counted, Entry, PairScopes, Walk};
use explain::{Copy, Words};
use std::collections::VecDeque;

/// Combined atom budget (presence atoms + future time boundaries) and deterministic work caps
/// (D-545). Above any cap or outside the supported-input gate, preview does not sample: it marks
/// all relevant rows incomplete.
const ATOM_CAP: usize = 8;
const MAX_ASSIGNMENTS: usize = 1 << ATOM_CAP;
const MAX_ROW_EVALS: usize = 4_000;
const MAX_WORK_BUDGET: usize = 30_000;
const MAX_STAGE4_WORK: usize = 4_000;
const MAX_CHANGED_FACTS: usize = 2_000;
const MAX_CUBES_PER_FACT: usize = ATOM_CAP;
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
    fn set_warning(&mut self, partial_conditional: bool) {
        if !self.incomplete.is_empty() {
            let n = self.incomplete.len();
            let suffix = if n == 1 { "" } else { "s" };
            self.incomplete_warning = Some(if partial_conditional {
                format!(
                    "Some conditional changes weren't fully checked ({n} relationship{suffix}). They may change access too."
                )
            } else {
                format!("Some changes weren't fully checked ({n} relationship{suffix}). They may change access.")
            });
        }
    }
}

type Fact = (Effect, String, String, String);
type Facts = BTreeSet<Fact>;
type Delta = BTreeSet<(bool, Fact)>;
/// Chats by their place in the relevant chats' order, ascending.
type ChatSet = Vec<usize>;

fn diff_facts(a: &Facts, b: &Facts) -> Delta {
    a.difference(b).map(|f| (false, f.clone())).chain(b.difference(a).map(|f| (true, f.clone()))).collect()
}

fn display(effect: Effect) -> bool {
    matches!(effect, Effect::Listed | Effect::Shown | Effect::Side | Effect::Posts | Effect::OneShown)
}

fn facts(cfg: &Config, c: &Counted, scopes: PairScopes) -> Facts {
    let mut result = Facts::new();
    for ((a, b), scopes) in scopes {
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

fn row_nodes(cfg: &Config, row: &Relation, at: i64) -> BTreeSet<String> {
    let mut ids: BTreeSet<String> = row.ends.iter().map(|e| e.id.clone()).collect();
    if !cfg.lineage.remaps.is_empty() || row.ends.iter().any(|e| e.kind == EndKind::Group) {
        for (_, expanded) in expand::expanded_ends(cfg, &row.ends, at) {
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

#[derive(Clone, Debug)]
struct Assignment {
    interval_idx: usize,
    /// Which atoms are here.
    bits: u32,
    eval_idx: usize,
}

/// What stage 3 enumerates: every presence of `atoms` in every interval, before and after.
struct Enumerable<'a> {
    before: &'a Config,
    after: &'a Config,
    presence: &'a System,
    interval_starts: &'a [i64],
    atoms: &'a [String],
    chats: &'a Chats,
    /// The edited rows, whose conditions are checked for ever holding.
    edited: &'a [Relation],
}

struct Enumeration<'a> {
    assignments: Vec<Assignment>,
    /// The edited rows whose condition holds in some assignment.
    matched: BTreeSet<String>,
    evals: Box<dyn Evals + 'a>,
}

/// The answers of an enumeration, by [`Assignment::eval_idx`].
trait Evals {
    fn delta(&self, eval: usize) -> &Delta;
    /// The chats in which a fact of `delta(eval)` changes something.
    fn chats_for(&self, eval: usize, change: &(bool, Fact)) -> ChatSet;
    /// `(id, type id)` of every row acting before or after.
    fn live(&self, eval: usize) -> BTreeSet<(String, String)>;
}

/// One side under one set of acting rows. Presence reaches the preview's facts only by deciding
/// which rows act, so assignments with the same acting rows share this.
struct World<'a> {
    rows: ActingRows<'a>,
    facts: Facts,
    classes: access::Classes,
    /// The graph itself, for [`Compared::check`].
    #[cfg(debug_assertions)]
    counted: Counted,
}

impl World<'_> {
    /// Everyone `member` reaches through `effect`.
    fn reached(&self, effect: Effect, member: &str) -> Vec<&str> {
        let start: Fact = (effect, member.to_owned(), String::new(), String::new());
        self.facts
            .range(start..)
            .take_while(|(e, from, ..)| *e == effect && from == member)
            .map(|(_, _, to, _)| to.as_str())
            .collect()
    }
}

/// The worlds of one side so far, by [`ActingRows::key`].
struct Side<'a> {
    cfg: &'a Config,
    slots: Vec<Option<usize>>,
    by_rows: BTreeMap<Vec<usize>, usize>,
    worlds: Vec<World<'a>>,
}

impl<'a> Side<'a> {
    fn new(cfg: &'a Config, questions: &mut condition::Questions<'a>) -> Self {
        Side { cfg, slots: questions.slots(&cfg.relations), by_rows: BTreeMap::new(), worlds: Vec::new() }
    }

    fn world(&mut self, answers: &[bool], at: i64) -> usize {
        let rows = ActingRows::of(self.cfg, at, &condition::Questions::eligibility(&self.slots, answers));
        *self.by_rows.entry(rows.key()).or_insert_with(|| {
            let (counted, scopes) = rows.graph(self.cfg, at);
            let facts = facts(self.cfg, &counted, scopes);
            self.worlds.push(World {
                rows,
                facts,
                #[cfg(debug_assertions)]
                counted: counted.clone(),
                classes: counted.inseparable,
            });
            self.worlds.len() - 1
        })
    }
}

/// [`Evals`] over shared [`World`]s. A changed chat is read off the changed facts: who reaches a
/// listed member, and who is inseparable from an excluded one, is exactly what the facts say.
struct Compared<'a> {
    before: Vec<World<'a>>,
    after: Vec<World<'a>>,
    chats: Vec<access::ChatBase>,
    evals: Vec<(usize, usize, Delta)>,
}

#[cfg(debug_assertions)]
impl Compared<'_> {
    /// [`access::ChatBase`] gives the lists of [`access::chat_answer`], the one owner of the rule
    /// (D-443), in every world and chat.
    fn check(&self, e: &Enumerable<'_>) {
        for (cfg, worlds) in [(e.before, &self.before), (e.after, &self.after)] {
            for world in worlds {
                for (chat, id) in self.chats.iter().zip(e.chats.keys()) {
                    let answer = access::chat_answer(cfg, &world.counted, e.chats, id, None);
                    let (kept, speakers) = (&answer.access.kept, &answer.access.speakers);
                    for m in cfg.members.keys().chain(kept).chain(speakers) {
                        let now = (
                            chat.keeps(m, &world.reached(Effect::See, m)),
                            chat.speaks(m, &world.reached(Effect::Act, m), &world.classes),
                            chat.excludes(m, &world.classes),
                        );
                        let own = answer.space == access::SpaceKind::Internal;
                        let rule = (kept.contains(m), speakers.contains(m), !own && answer.excluded.contains(m));
                        assert_eq!(now, rule, "ChatBase and chat_answer differ (kept, speaks, excluded): {id}, {m}");
                    }
                }
            }
        }
    }
}

impl Evals for Compared<'_> {
    fn delta(&self, eval: usize) -> &Delta {
        &self.evals[eval].2
    }

    fn chats_for(&self, eval: usize, (gain, (effect, u, v, _)): &(bool, Fact)) -> ChatSet {
        let (b, a, _) = &self.evals[eval];
        let (b, a) = (&self.before[*b], &self.after[*a]);
        let (from, to) = if *gain { (b, a) } else { (a, b) };
        let chosen = |test: &dyn Fn(&access::ChatBase) -> bool| {
            self.chats.iter().enumerate().filter(|(_, chat)| test(chat)).map(|(i, _)| i).collect()
        };
        match effect {
            Effect::See | Effect::Act => {
                let (was, now) = (from.reached(*effect, u), to.reached(*effect, u));
                let has = |chat: &access::ChatBase, world: &World<'_>, reached: &[&str]| match effect {
                    Effect::See => chat.keeps(u, reached),
                    _ => chat.speaks(u, reached, &world.classes),
                };
                chosen(&|chat| chat.has_seed(v) && has(chat, to, &now) && !has(chat, from, &was))
            }
            Effect::Inseparable => chosen(&|chat| {
                chat.excludes(u, &from.classes) != chat.excludes(v, &from.classes)
                    && chat.excludes(u, &to.classes)
                    && chat.excludes(v, &to.classes)
            }),
            _ => ChatSet::new(),
        }
    }

    fn live(&self, eval: usize) -> BTreeSet<(String, String)> {
        let (b, a, _) = &self.evals[eval];
        crate::sort::set(self.before[*b].rows.ids().chain(self.after[*a].rows.ids()))
    }
}

/// Stage 3: exhaustive enumeration over every (interval, presence bits) assignment on the
/// sub-configs. `None` when one assignment changes more than [`MAX_CHANGED_FACTS`] facts.
///
/// The supported-input gate comes first: the conditions of relevant rows read Body alone, and no
/// remap starts or ends after `interval_starts[0]`. An edited row that has ended is not relevant, so
/// its condition may still read another front: every assignment keeps the whole presence.
fn enumerate<'a>(e: &Enumerable<'a>) -> Option<Enumeration<'a>> {
    let mut questions = condition::Questions::default();
    let edited = questions.slots(e.edited);
    let mut before = Side::new(e.before, &mut questions);
    let mut after = Side::new(e.after, &mut questions);
    let mut assignments = Vec::with_capacity(e.interval_starts.len() << e.atoms.len());
    let mut matched = BTreeSet::new();
    let mut evals = Vec::new();
    let mut by_worlds: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    for (interval_idx, &at) in e.interval_starts.iter().enumerate() {
        for p_mask in 0..(1usize << e.atoms.len()) {
            let fronts = build_system(e.before, e.presence, at, e.atoms, p_mask).resolve();
            let answers = questions.answer(e.before, &condition::recorded(&fronts), at);
            for (r, slot) in e.edited.iter().zip(&edited) {
                if slot.is_some_and(|i| answers[i]) && r.since_at.is_none_or(|s| s <= at) {
                    matched.insert(r.id.clone());
                }
            }
            let (b, a) = (before.world(&answers, at), after.world(&answers, at));
            let eval_idx = *by_worlds.entry((b, a)).or_insert_with(|| {
                evals.push((b, a, diff_facts(&before.worlds[b].facts, &after.worlds[a].facts)));
                evals.len() - 1
            });
            if evals[eval_idx].2.len() > MAX_CHANGED_FACTS {
                return None;
            }
            assignments.push(Assignment { interval_idx, bits: p_mask as u32, eval_idx });
        }
    }
    let (bare, _) = ActingRows::none().graph(e.before, e.interval_starts[0]);
    let chats = e.chats.keys().map(|id| access::ChatBase::of(e.before, &bare, e.chats, id)).collect();
    let compared = Compared { before: before.worlds, after: after.worlds, chats, evals };
    #[cfg(debug_assertions)]
    compared.check(e);
    Some(Enumeration { assignments, matched, evals: Box::new(compared) })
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

/// The chats whose answer differs, as the client's scenario lists them.
fn chat_deltas(cfg: &Config, x: &Counted, after: &Config, y: &Counted, chats: &Chats) -> BTreeMap<String, ChatDelta> {
    let mut deltas = BTreeMap::new();
    for id in chats.keys() {
        let a = access::chat(cfg, x, chats, id, None);
        let b = access::chat(after, y, chats, id, None);
        if a.visible == b.visible && a.kept == b.kept && a.speakers == b.speakers {
            continue;
        }
        let added = |new: &[String], old: &[String]| {
            let old_set: BTreeSet<&str> = old.iter().map(String::as_str).collect();
            new.iter().filter(|m| !old_set.contains(m.as_str())).cloned().collect()
        };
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
    }
    deltas
}

fn push_line(
    p: &mut ImpactPreview,
    conditional_access: &mut bool,
    prefix: &str,
    effect: Effect,
    gain: bool,
    line: String,
) {
    if prefix.is_empty() {
        let dest = if display(effect) {
            &mut p.display
        } else if gain != (effect == Effect::Inseparable) {
            &mut p.gains
        } else {
            &mut p.losses
        };
        dest.insert(line);
    } else {
        *conditional_access |= !display(effect);
        p.conditional.insert(format!("{prefix}{line}"));
    }
}

fn render_fact_line(
    p: &mut ImpactPreview,
    conditional_access: &mut bool,
    copy: &Copy<'_>,
    prefix: &str,
    fact_delta: &(bool, Fact),
    ids: &[String],
    cube_delta: &Delta,
) {
    let (gain, (effect, u, v, key)) = fact_delta;
    let gain = *gain;
    let will = if gain { "will" } else { "will no longer" };
    let (a, b, fronting) = (copy.name(u), copy.name(v), copy.term("fronting"));
    let line = match effect {
        Effect::See => {
            let while_here = if gain && prefix.is_empty() { format!("While {a} is here, ") } else { String::new() };
            let count = if gain || ids.is_empty() {
                copy.chats(ids, false)
            } else {
                format!(" ({} chat{})", ids.len(), if ids.len() == 1 { "" } else { "s" })
            };
            format!("{while_here}{a} {will} see {b}'s private chats{count}.")
        }
        Effect::Act => {
            if ids.is_empty() {
                format!("{a} {} speak in private chats kept to {b}.", if gain { "can" } else { "can no longer" })
            } else {
                format!("{a} {will} be able to speak in {}.", copy.chats(ids, true))
            }
        }
        Effect::SeeMessages => {
            format!("While {a} is {fronting} or co-conscious, {a} {will} read messages kept to {b}.")
        }
        Effect::Inseparable => {
            format!(
                "{a} and {b} {will} both be excluded from chats where either is excluded{}.",
                copy.chats(ids, false)
            )
        }
        Effect::Present => {
            let has = |k: &str| cube_delta.contains(&(gain, (*effect, u.clone(), v.clone(), k.to_owned())));
            if expand::PURPOSES.iter().find(|k| has(k)).copied() != Some(key.as_str()) {
                return;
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
                    .filter(|(k, _)| cube_delta.contains(&(gain, (*effect, u.clone(), v.clone(), (*k).into()))))
                    .map(|(_, s)| s)
                    .collect();
                format!("{subject}{} {}.", if gain { " at a time" } else { "" }, copy.scopes(&changed))
            }
        }
    };
    push_line(p, conditional_access, prefix, *effect, gain, line);
}

fn describe_cube(cube: Cube, interval_dates: &[Option<i64>], pres_atoms: &[String], copy: &Copy<'_>) -> String {
    let mut here = vec![];
    let mut parts = vec![];
    for (i, id) in pres_atoms.iter().enumerate() {
        if (cube.mask >> i) & 1 == 0 {
            continue;
        }
        let name = copy.name(id);
        if (cube.value >> i) & 1 != 0 {
            here.push(name.to_owned());
        } else {
            parts.push(format!("{name} is away"));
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
        format!("Starting {}", crate::front::civil_date(interval_dates[cube.min_interval].unwrap()))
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

/// True when `e` enables or vetoes any effect (a name-only row with all `None` cannot alter facts).
fn has_any_effect_or_veto(e: &Effects) -> bool {
    e.inseparable.is_some()
        || e.one_shown.is_some()
        || e.present.is_some()
        || expand::DIRECT_EFFECTS.iter().any(|&eff| e.of(eff).is_some_and(|d| d.forward.is_some() || d.back.is_some()))
}

/// True when a non-edited row can affect any resolved fact, exclusivity winner, or reciprocal unit.
fn row_can_act(cfg: &Config, row: &Relation) -> bool {
    let acts = |ty: &RelType| {
        !ty.deleted
            && (ty.reciprocal
                || ty.exclusive != Exclusive::Off
                || if row.effects.is_all_inherit() {
                    has_any_effect_or_veto(&ty.effects)
                } else {
                    has_any_effect_or_veto(&row.effects.merged_over(&ty.effects))
                })
    };
    // Asked of every row of the account: borrow the type, and leave the shipped fallback to the rest.
    match cfg.types.get(&row.type_id) {
        Some(ty) => acts(ty),
        None => lookup_type(cfg, &row.type_id).is_some_and(|ty| acts(&ty)),
    }
}

/// Weighted count of active effects on `e` for deterministic work estimation (fox r10 M1):
/// direct effects = 1 each, `one_shown` = 1, `inseparable` = 2, `present` = 5, at least 1.
fn live_effect_weight(e: &Effects) -> usize {
    let mut n = expand::DIRECT_EFFECTS
        .iter()
        .filter(|&&eff| e.of(eff).is_some_and(|d| d.forward == Some(true) || d.back == Some(true)))
        .count();
    if e.inseparable == Some(true) {
        n += 2;
    }
    if matches!(&e.one_shown, Some(OneShown::In(scopes)) if !scopes.is_empty()) {
        n += 1;
    }
    if matches!(
        &e.present,
        Some(PresentValue::ByPurpose(map)) if map.values().any(|d| d.forward == Some(true) || d.back == Some(true))
    ) {
        n += 5;
    }
    n.max(1)
}

/// Deterministic per-side edge expansion and connected-component transitive work (fox r10 M1, M2).
fn side_work_estimate(src: &Config, rows: &[&Relation], at: i64) -> (usize, usize) {
    let mut edges = 0usize;
    let mut trans_adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut trans_rows: Vec<(BTreeSet<String>, BTreeSet<String>)> = Vec::new();
    for r in rows {
        let Some(t) = lookup_type(src, &r.type_id) else {
            continue;
        };
        let merged = r.effects.merged_over(&t.effects);
        let expanded = expand::expanded_ends(src, &r.ends, at);
        let pair_count = expanded.iter().fold(1usize, |acc, (_, ids)| acc.saturating_mul(ids.len())).max(1);
        edges = edges.saturating_add(pair_count.saturating_mul(live_effect_weight(&merged)));
        if t.transitive || merged.inseparable == Some(true) {
            let mut all_ids = BTreeSet::new();
            let mut target_ids = BTreeSet::new();
            for (role, ids) in expanded {
                if role != EndRole::From || !t.directional {
                    target_ids.extend(ids.iter().cloned());
                }
                all_ids.extend(ids);
            }
            link_all(&mut trans_adj, &all_ids);
            trans_rows.push((all_ids, target_ids));
        }
    }
    let mut trans_work = 0usize;
    if !trans_rows.is_empty() {
        let mut node_group: BTreeMap<String, usize> = BTreeMap::new();
        let mut next_group = 0usize;
        for node in trans_adj.keys() {
            if node_group.contains_key(node) {
                continue;
            }
            let comp = component_from(&trans_adj, &BTreeSet::from([node.clone()]));
            for member in comp {
                node_group.insert(member, next_group);
            }
            next_group += 1;
        }
        let mut group_counts = vec![0usize; next_group];
        let mut group_targets: Vec<BTreeSet<String>> = vec![BTreeSet::new(); next_group];
        for (all_ids, target_ids) in trans_rows {
            if let Some(gid) = all_ids.iter().find_map(|id| node_group.get(id).copied()) {
                group_counts[gid] += 1;
                group_targets[gid].extend(target_ids);
            } else if !target_ids.is_empty() {
                trans_work = trans_work.saturating_add(target_ids.len());
            }
        }
        for (cnt, targets) in group_counts.into_iter().zip(group_targets) {
            trans_work = trans_work.saturating_add(cnt.saturating_mul(targets.len()));
        }
    }
    (edges, trans_work)
}

/// All member ids (listed, lineage-resolved, excluded) across `chat_id` and its `parent_id` chain.
fn chat_chain_members(cfg: &Config, chats: &Chats, chat_id: &str, at: i64) -> (BTreeSet<String>, Vec<String>) {
    let mut members = BTreeSet::new();
    let mut chain = Vec::new();
    let mut cur = Some(chat_id);
    while let Some(id) = cur {
        if chain.iter().any(|seen: &String| seen == id) {
            break;
        }
        chain.push(id.to_owned());
        members.extend(cfg.prefs.chat_exclude.get(id).into_iter().flatten().cloned());
        let Some(chat) = chats.get(id) else {
            break;
        };
        if let Ok(listed) = &chat.listed {
            for m in listed {
                members.insert(m.clone());
                members.extend(lineage::resolve_current(&cfg.lineage, std::slice::from_ref(m), at));
            }
        }
        cur = chat.thread_parent_channel.as_deref();
    }
    (members, chain)
}

/// Restrict `src` to the connected component of the edited rows, its condition members, and
/// relevant chats/remaps. Unrelated rows/chats are disjoint from `comp_nodes` and cannot change
/// any relevant diff fact or chat answer.
fn restrict_config(
    src: &Config,
    keep_rows: &BTreeSet<String>,
    comp_nodes: &BTreeSet<String>,
    keep_members: &BTreeSet<String>,
    keep_groups: &BTreeSet<String>,
    keep_chats: &Chats,
    keep_types: &BTreeSet<String>,
) -> Config {
    let mut members = BTreeMap::new();
    for id in keep_members {
        if let Some(m) = src.members.get(id) {
            members.insert(id.clone(), m.clone());
        }
    }
    let mut groups = BTreeMap::new();
    for id in keep_groups {
        if let Some(g) = src.groups.get(id) {
            for mid in &g.members {
                if let Some(m) = src.members.get(mid) {
                    members.entry(mid.clone()).or_insert_with(|| m.clone());
                }
            }
            groups.insert(id.clone(), g.clone());
        }
    }
    let mut types = BTreeMap::new();
    for id in keep_types {
        if let Some(t) = src.types.get(id) {
            types.insert(id.clone(), t.clone());
        }
    }
    let member_subsystem: BTreeMap<_, _> = src
        .prefs
        .member_subsystem
        .iter()
        .filter(|(m, link)| comp_nodes.contains(*m) && link.0.as_ref().is_none_or(|g| keep_groups.contains(g)))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let relations: Vec<Relation> = src
        .relations
        .iter()
        .filter(|r| {
            keep_rows.contains(&r.id)
                || (r.ends.iter().any(|e| e.role == EndRole::From && member_subsystem.contains_key(&e.id))
                    && is_stable_bridge(&src.account_id, &r.id, Some(&r.type_id), RowEnds::Decoded(&r.ends)))
        })
        .cloned()
        .collect();
    let remaps = src
        .lineage
        .remaps
        .iter()
        .filter(|rm| {
            !rm.reversed
                && rm.entries.iter().any(|e| e.from.iter().chain(e.to.iter()).any(|id| members.contains_key(id)))
        })
        .cloned()
        .collect();
    let chat_exclude = src
        .prefs
        .chat_exclude
        .iter()
        .filter(|(cid, _)| keep_chats.contains_key(*cid))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    Config {
        account_id: src.account_id.clone(),
        time_rules: src.time_rules.clone(),
        limit: src.limit,
        members,
        groups,
        states: src.states.clone(),
        types,
        relations,
        lineage: lineage::Lineage { remaps },
        layer_follow: src.layer_follow.clone(),
        locks: src.locks.clone(),
        prefs: Prefs {
            hide_private: src.prefs.hide_private,
            fronting_layers: src.prefs.fronting_layers.clone(),
            member_subsystem,
            chat_exclude,
        },
        held: src.held.clone(),
        release_caps: src.release_caps,
    }
}

/// Supported-input gate for conditions: exact enumeration accepts only valid conditions using
/// unlayered Body-front `present(member)` clauses resolving to at most one active member (including
/// finished 1-to-1 / many-to-1 remaps; no `time`, `layers`, `group`, `anyone`, named fronts, or
/// split/shared remaps). Returns `(atoms, unsupported_or_over_cap)`.
fn collect_supported_atoms(cfg: &Config, relevant_rows: &[&Relation], at: i64) -> (Vec<String>, bool) {
    let mut atoms = BTreeSet::new();
    let mut unsupported = false;
    for r in relevant_rows {
        let Some(expr) = &r.condition else { continue };
        if !condition::valid(expr) {
            return (Vec::new(), true);
        }
        condition::visit_time(expr, &mut |_| unsupported = true);
        if unsupported {
            return (Vec::new(), true);
        }
        condition::visit_present(expr, &mut |p| {
            let Some(member_id) = p.who_member else {
                unsupported = true;
                return;
            };
            if p.front.is_some_and(|f| f != cfg.account_id) || !p.layers.is_empty() || p.bad_layers {
                unsupported = true;
                return;
            }
            let subjects = condition::active_subjects(cfg, at, Some(member_id), None);
            if subjects.is_empty() {
                return; // Inactive/deleted member: clause is always false.
            }
            if subjects.len() == 1 {
                atoms.insert(subjects[0].clone());
            } else {
                unsupported = true; // Split or shared remap producing multiple active subjects.
            }
        });
        if unsupported || atoms.len() > ATOM_CAP {
            return (Vec::new(), true);
        }
    }
    (atoms.into_iter().collect(), false)
}

fn entry_matches_atom(cfg: &Config, at: i64, p: &Presence, atom_id: &str) -> bool {
    if p.subject_type != SubjectType::Member {
        return false;
    }
    if cfg.lineage.remaps.is_empty() {
        p.subject_id == atom_id
    } else {
        lineage::resolve_current(&cfg.lineage, std::slice::from_ref(&p.subject_id), at).iter().any(|id| id == atom_id)
    }
}

fn build_system(cfg: &Config, base: &System, at: i64, atoms: &[String], p_mask: usize) -> System {
    let mut sys = base.clone();
    if atoms.is_empty() {
        return sys;
    }
    let f = sys
        .fronts
        .entry(cfg.account_id.clone())
        .or_insert_with(|| Front::new(cfg.account_id.clone(), cfg.account_id.clone()));
    for (i, id) in atoms.iter().enumerate() {
        let on = (p_mask >> i) & 1 != 0;
        if on {
            if !f.own.iter().any(|p| entry_matches_atom(cfg, at, p, id)) {
                f.own.push(Presence {
                    subject_type: SubjectType::Member,
                    subject_id: id.clone(),
                    layer_id: "front".into(),
                    is_primary: false,
                });
            }
        } else {
            // Turning an unlayered member atom off removes every Body entry (in any layer,
            // including past-remapped old ids) that resolves to this atom's member.
            f.own.retain(|p| !entry_matches_atom(cfg, at, p, id));
        }
    }
    sys
}

/// Returns `(local_civil_day, is_exact_local_midnight)` when `rules` covers `at`.
fn local_day_start(rules: &TimeRules, at: i64) -> Option<(i64, bool)> {
    let off = condition::offset_at(rules, at)?;
    let local = i128::from(at) + i128::from(off) * 60_000;
    Some((local.div_euclid(86_400_000) as i64, local.rem_euclid(86_400_000) == 0))
}

/// Returns the local civil day only when `at` is the FIRST exact local midnight of that day
/// (`at - 1` ms falls on an earlier local day, rejecting repeated 00:00 midnights on DST fall-back).
fn exact_first_local_midnight(rules: &TimeRules, at: i64) -> Option<i64> {
    let (cur_day, true) = local_day_start(rules, at)? else {
        return None;
    };
    let (prev_ms_day, _) = local_day_start(rules, at.checked_sub(1)?)?;
    (prev_ms_day < cur_day).then_some(cur_day)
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

fn edited_rows<'a>(effective_relations: &'a [Relation], ty: &RelType, row_id: &Option<String>) -> Vec<&'a Relation> {
    effective_relations
        .iter()
        // Every row of an edited type, or the one edited row.
        .filter(|r| r.type_id == ty.id && row_id.as_ref().is_none_or(|id| *id == r.id))
        .collect()
}

/// An edit proved over the row cap before any adjacency is built.
struct OverRowCap {
    /// The part of the config the edited rows' counts need, when that is less than all of it.
    counts: Option<Config>,
    /// Every relevant row, sorted.
    ids: Vec<String>,
}

/// Prove the row cap before building adjacency when every acting row already touches
/// an edited end. Otherwise only the full component walk can establish the warning ids.
/// For counts, reciprocal units and exclusive claims compete within a type. Keep every
/// edited row and every member its condition names, and leave group ends, conditions with a
/// `present` clause that names no member, bridge preferences and remaps to the normal path.
fn over_row_cap(cfg: &Config, change: &Change, at: i64) -> Option<OverRowCap> {
    let Change::Type(ty) = change else { return None };
    if cfg.relations.len() <= MAX_ROW_EVALS || !cfg.prefs.member_subsystem.is_empty() || !cfg.lineage.remaps.is_empty()
    {
        return None;
    }
    // With no pref bridges or tombstones, preview_rows would simply clone every row.
    let rows = &cfg.relations;
    if rows.iter().any(|r| r.deleted) {
        return None;
    }
    let live = |r: &Relation| r.until_at.is_none_or(|u| u > at);
    let selected = edited_rows(rows, ty, &None);
    let mut seeds = BTreeSet::new();
    for r in &selected {
        let mut named = true;
        if let Some(expr) = &r.condition {
            condition::visit_present(expr, &mut |p| named &= p.who_member.is_some());
        }
        if !named || r.ends.iter().any(|e| e.kind != EndKind::Member) {
            return None;
        }
        if live(r) {
            seeds.extend(r.ends.iter().map(|e| e.id.as_str()));
        }
    }
    // The usual large edit is of the account's only type: then there is nothing to tell apart.
    let all_edited = selected.len() == rows.len();
    let edited: BTreeSet<&str> =
        if all_edited { BTreeSet::new() } else { crate::sort::set(selected.iter().map(|r| r.id.as_str())) };
    let mut ids = Vec::with_capacity(rows.len());
    for r in rows.iter().filter(|r| live(r)) {
        if !all_edited && !edited.contains(r.id.as_str()) {
            if !row_can_act(cfg, r) {
                continue;
            }
            if !r.ends.iter().any(|e| seeds.contains(e.id.as_str())) {
                return None;
            }
        }
        ids.push(r.id.as_str());
    }
    crate::sort::by(&mut ids, Ord::cmp);
    ids.dedup();
    if ids.len() <= MAX_ROW_EVALS {
        return None;
    }
    let ids = ids.into_iter().map(str::to_owned).collect();
    if all_edited {
        return Some(OverRowCap { counts: None, ids });
    }
    let mut members = BTreeSet::new();
    for r in &selected {
        members.extend(r.ends.iter().map(|e| e.id.clone()));
        if let Some(expr) = &r.condition {
            condition::visit_present(expr, &mut |p| members.extend(p.who_member.map(str::to_owned)));
        }
    }
    let counts = restrict_config(
        cfg,
        &edited.into_iter().map(str::to_owned).collect(),
        &members,
        &members,
        &BTreeSet::new(),
        &Chats::new(),
        &BTreeSet::from([ty.id.clone()]),
    );
    Some(OverRowCap { counts: Some(counts), ids })
}

/// The banner's current-moment counts of the edited `rows`, from recorded presence. `old` is the
/// edited type before and after, when the edit is of a type.
fn count_rows(
    p: &mut ImpactPreview,
    after: &Config,
    m: &Moment<'_>,
    rows: &[Relation],
    old: Option<(&RelType, &RelType)>,
) {
    let fronting = after.prefs.fronting_layers();
    let presence = presence::resolve(&m.presence.system, &after.layer_follow, &after.locks, after.limit, &fronting);
    let recorded = condition::recorded(&presence.value().fronts);
    let (active, aside) = expand::row_views_with_presence(after, m.at, &recorded);
    let active_keys: BTreeSet<(&str, &str)> = active
        .iter()
        .filter(|v| !expand::inactive_after_expansion(&v.expanded))
        .map(|v| (v.id.as_str(), v.type_id.as_str()))
        .collect();
    let aside: BTreeSet<&str> = crate::sort::set(aside.iter().map(String::as_str));
    for r in rows {
        if let Some((old, new)) = old {
            let (partial, full) = overrides(r, old, new);
            p.partially_overridden += usize::from(partial);
            p.fully_overridden += usize::from(full);
        }
        if active_keys.contains(&(r.id.as_str(), r.type_id.as_str())) {
            p.active_now += 1;
        }
        let future = r.since_at.is_some_and(|at| at > m.at);
        let conditional = r.condition.as_ref().is_some_and(|e| !condition::eval(after, &recorded, m.at, e));
        let lost = aside.contains(r.id.as_str());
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
    }
}

pub fn impact(
    cfg: &Config,
    m: &Moment<'_>,
    chats: &Chats,
    change: Change,
    names: &Words,
    terminology: &Words,
) -> ImpactPreview {
    let capped = over_row_cap(cfg, &change, m.at);
    impact_by(cfg, m, chats, change, names, terminology, capped, enumerate)
}

/// [`impact`] given its two shortcuts, which the tests also run without: the row cap's early proof
/// and stage 3.
#[allow(clippy::too_many_arguments)]
fn impact_by(
    cfg: &Config,
    m: &Moment<'_>,
    chats: &Chats,
    change: Change,
    names: &Words,
    terminology: &Words,
    capped: Option<OverRowCap>,
    enumerate: for<'a> fn(&Enumerable<'a>) -> Option<Enumeration<'a>>,
) -> ImpactPreview {
    let mut p = ImpactPreview::default();
    let cfg = capped.as_ref().and_then(|c| c.counts.as_ref()).unwrap_or(cfg);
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
    let eff_after = expand::preview_rows(&after);
    let rows: Vec<Relation> = edited_rows(&eff_after, &ty, &row_id).into_iter().cloned().collect();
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

    let type_edit = row_id.is_none().then_some((&old, &ty));
    if let Some(OverRowCap { ids, .. }) = capped {
        count_rows(&mut p, &after, m, &rows, type_edit);
        p.incomplete = ids;
        p.banner();
        p.set_warning(false);
        return p;
    }

    let eff_before = expand::preview_rows(cfg);
    // Stage 1: relevant effective rows, chats, and remaps via connected component closure.
    // An effectless partner can complete a reciprocal unit or claim an exclusive slot.
    let is_edited = |r: &Relation| row_id.as_ref().map_or(r.type_id == ty.id, |id| r.id == *id);
    let not_expired = |r: &Relation| r.until_at.is_none_or(|u| u > m.at);
    let mut seed_nodes = BTreeSet::new();
    let mut adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut remap_adj: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for rm in cfg.lineage.remaps.iter().filter(|r| !r.reversed) {
        let mut rm_ids = BTreeSet::new();
        for e in &rm.entries {
            rm_ids.extend(e.from.iter().chain(e.to.iter()).cloned());
        }
        // a chat of an ended member may be the maintainer's now (§4.5)
        rm_ids.extend(rm.maintainer.clone());
        link_all(&mut adj, &rm_ids);
        link_all(&mut remap_adj, &rm_ids);
    }
    for (src, list) in [(cfg, &eff_before), (&after, &eff_after)] {
        for r in list.iter().filter(|r| not_expired(r) && (is_edited(r) || row_can_act(src, r))) {
            let ids = row_nodes(src, r, m.at);
            if is_edited(r) {
                seed_nodes.extend(ids.iter().cloned());
            }
            link_all(&mut adj, &ids);
        }
    }
    let mut chat_members_map: BTreeMap<String, (BTreeSet<String>, Vec<String>)> = BTreeMap::new();
    for chat_id in chats.keys() {
        let (members, chain) = chat_chain_members(cfg, chats, chat_id, m.at);
        link_all(&mut adj, &members);
        chat_members_map.insert(chat_id.clone(), (members, chain));
    }
    let comp_nodes = component_from(&adj, &seed_nodes);

    let mut relevant_entries: Vec<(&Config, &Relation)> = Vec::new();
    let mut relevant_rows: Vec<&Relation> = Vec::new();
    let mut relevant_ids = BTreeSet::new();
    let mut edited_ids = BTreeSet::new();
    let mut keep_groups = BTreeSet::new();
    let mut keep_types = BTreeSet::from([ty.id.clone()]);
    for (src, list) in [(cfg, &eff_before), (&after, &eff_after)] {
        for r in list {
            let ed = is_edited(r);
            if ed {
                edited_ids.insert(r.id.clone());
            }
            let acting_row = not_expired(r) && (ed || row_can_act(src, r));
            if acting_row && (ed || row_nodes(src, r, m.at).iter().any(|id| comp_nodes.contains(id))) {
                relevant_ids.insert(r.id.clone());
                relevant_rows.push(r);
                relevant_entries.push((src, r));
                keep_types.insert(r.type_id.clone());
                for e in &r.ends {
                    if e.kind == EndKind::Group {
                        keep_groups.insert(e.id.clone());
                    }
                }
            }
        }
    }
    let mut relevant_chats: Chats = BTreeMap::new();
    for (chat_id, (members, chain)) in &chat_members_map {
        if members.iter().any(|id| comp_nodes.contains(id)) {
            for cid in chain {
                if let Some(chat) = chats.get(cid) {
                    relevant_chats.insert(cid.clone(), chat.clone());
                }
            }
        }
        let _ = chat_id;
    }

    // Collect condition members/groups (closed over remap_adj) so relevant remaps & sub-configs
    // include every member a relevant condition can read, while unrelated remaps stay excluded.
    let mut cond_seeds = BTreeSet::new();
    for r in &relevant_rows {
        let Some(expr) = &r.condition else { continue };
        condition::visit_present(expr, &mut |pr| {
            if let Some(mid) = pr.who_member {
                cond_seeds.insert(mid.to_owned());
            }
            if let Some(gid) = pr.who_group {
                keep_groups.insert(gid.to_owned());
                if let Some(g) = cfg.groups.get(gid) {
                    cond_seeds.extend(g.members.iter().cloned());
                }
            }
        });
    }
    let cond_lineage_nodes = component_from(&remap_adj, &cond_seeds);
    let mut keep_members = comp_nodes.clone();
    keep_members.extend(cond_lineage_nodes.iter().cloned());
    if let Some(body) = m.presence.system.fronts.get(&cfg.account_id) {
        for entry in &body.own {
            if entry.subject_type == SubjectType::Member {
                let resolved = lineage::resolve_current(&cfg.lineage, std::slice::from_ref(&entry.subject_id), m.at);
                if keep_members.contains(&entry.subject_id) || resolved.iter().any(|id| keep_members.contains(id)) {
                    keep_members.insert(entry.subject_id.clone());
                    keep_members.extend(resolved);
                }
            }
        }
    }
    let mut keep_rows = relevant_ids.clone();
    keep_rows.extend(edited_ids.iter().cloned());
    let sub_before =
        restrict_config(cfg, &keep_rows, &comp_nodes, &keep_members, &keep_groups, &relevant_chats, &keep_types);
    let sub_after =
        restrict_config(&after, &keep_rows, &comp_nodes, &keep_members, &keep_groups, &relevant_chats, &keep_types);

    // Current-moment counts (uses recorded presence "now" without running stage-3 graph expansion
    // before the Stage-2 work budget gate).
    count_rows(&mut p, &sub_after, m, &rows, type_edit);
    let mut ends = BTreeSet::new();
    for r in &rows {
        for (_, ids) in expand::expanded_ends(&sub_before, &r.ends, m.at) {
            ends.extend(ids);
        }
    }

    let cond_or_timed = |r: &Relation| {
        r.condition.is_some() || r.since_at.is_some_and(|s| s > m.at) || r.until_at.is_some_and(|u| u > m.at)
    };
    let cond_or_timed_ids: BTreeSet<&str> =
        relevant_rows.iter().filter(|r| cond_or_timed(r)).map(|r| r.id.as_str()).collect();
    let incomplete_has_cond_or_timed = |ids: &[String]| ids.iter().any(|id| cond_or_timed_ids.contains(id.as_str()));

    // Stage 2: supported-input gate (scoped to relevant component), atoms, boundaries, work budget.
    let has_future_or_expiring_remap = sub_before
        .lineage
        .remaps
        .iter()
        .any(|r| !r.reversed && (r.effective_at > m.at || r.until_at.is_some_and(|u| u > m.at)));
    let body_front_unusable =
        m.presence.system.fronts.get(&cfg.account_id).is_some_and(|f| f.deleted || f.follow.is_some());

    let mut interval_starts = vec![m.at];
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

    let (pres_atoms, cond_unsupported) = collect_supported_atoms(&sub_before, &relevant_rows, m.at);
    let atom_set: BTreeSet<&str> = pres_atoms.iter().map(String::as_str).collect();
    // Opus H1 guard: if a Body front entry resolves via a shared/split remap to multiple active
    // members and touches an atom, toggling that entry cannot isolate the atom -> gate it.
    let front_remap_ambiguous = !sub_before.lineage.remaps.is_empty()
        && m.presence.system.fronts.get(&cfg.account_id).is_some_and(|f| {
            f.own.iter().any(|entry| {
                if entry.subject_type != SubjectType::Member {
                    return false;
                }
                let active_targets = condition::active_subjects(&sub_before, m.at, Some(&entry.subject_id), None);
                active_targets.len() > 1 && active_targets.iter().any(|t| atom_set.contains(t.as_str()))
            })
        });

    let k_total = pres_atoms.len().saturating_add(interval_starts.len() - 1);
    let total_assignments =
        1usize.checked_shl(pres_atoms.len() as u32).and_then(|n| n.checked_mul(interval_starts.len()));
    let rel_count = relevant_ids.len();
    let chat_weight: usize = relevant_chats
        .iter()
        .map(|(id, c)| {
            1usize
                .saturating_add(c.listed.as_ref().map_or(0, Vec::len))
                .saturating_add(sub_before.prefs.chat_exclude.get(id).map_or(0, Vec::len))
        })
        .sum();
    let before_rel_rows: Vec<&Relation> =
        relevant_entries.iter().filter_map(|(src, r)| std::ptr::eq(*src, cfg).then_some(*r)).collect();
    let after_rel_rows: Vec<&Relation> =
        relevant_entries.iter().filter_map(|(src, r)| std::ptr::eq(*src, &after).then_some(*r)).collect();
    let (edges_before, trans_before) = side_work_estimate(&sub_before, &before_rel_rows, m.at);
    let (edges_after, trans_after) = side_work_estimate(&sub_after, &after_rel_rows, m.at);
    let edges = edges_before.max(edges_after);
    let trans_work = trans_before.max(trans_after);
    let front_entries: usize = m.presence.system.fronts.values().map(|f| f.own.len()).sum();
    let edge_work = edges
        .saturating_mul(4)
        .saturating_add(edges.saturating_mul(edges) / 128)
        .saturating_add(front_entries.saturating_mul(5));
    let chat_quad = relevant_chats.len().saturating_mul(rel_count).saturating_mul(rel_count) / 256;
    let trans_mult = 6usize.saturating_add(relevant_chats.len().saturating_mul(2));
    let per_eval_work = edge_work
        .saturating_add(chat_weight)
        .saturating_add(rel_count.saturating_mul(chat_weight) / 8)
        .saturating_add(chat_quad)
        .saturating_add(trans_work.saturating_mul(trans_mult));
    let est_work = total_assignments.and_then(|n| n.checked_mul(per_eval_work));
    let over_work = total_assignments
        .is_none_or(|n| n > MAX_ASSIGNMENTS || n.saturating_mul(rel_count) > MAX_ROW_EVALS)
        || est_work.is_none_or(|w| w > MAX_WORK_BUDGET);

    if has_future_or_expiring_remap
        || body_front_unusable
        || cond_unsupported
        || front_remap_ambiguous
        || k_total > ATOM_CAP
        || over_work
    {
        p.incomplete.extend(if relevant_ids.is_empty() { &edited_ids } else { &relevant_ids }.iter().cloned());
        p.banner();
        p.set_warning(false);
        return p;
    }

    // Timezone-aware first local midnight check for each future boundary (Astra M2, Opus L3/L1).
    // Without timezone coverage, on a non-midnight boundary, or on a repeated DST fall-back
    // midnight, interval_dates[j] is None (warns).
    let mut interval_dates: Vec<Option<i64>> = vec![None; interval_starts.len()];
    for j in 1..interval_starts.len() {
        if let (Some((prev_day, _)), Some(cur_day)) = (
            local_day_start(&sub_before.time_rules, interval_starts[j - 1]),
            exact_first_local_midnight(&sub_before.time_rules, interval_starts[j]),
        ) && cur_day > prev_day
        {
            interval_dates[j] = Some(cur_day);
        }
    }
    let interval_renderable: Vec<bool> =
        (0..interval_starts.len()).map(|j| j == 0 || interval_dates[j].is_some()).collect();

    let p_count = pres_atoms.len();
    let enumeration = enumerate(&Enumerable {
        before: &sub_before,
        after: &sub_after,
        presence: &m.presence.system,
        interval_starts: &interval_starts,
        atoms: &pres_atoms,
        chats: &relevant_chats,
        edited: &rows,
    });
    let Some(Enumeration { assignments, matched, evals }) = enumeration else {
        p.incomplete.extend(if relevant_ids.is_empty() { &edited_ids } else { &relevant_ids }.iter().cloned());
        p.banner();
        p.set_warning(false);
        return p;
    };

    p.impossible_conditions
        .extend(rows.iter().filter(|r| r.condition.is_some() && !matched.contains(&r.id)).map(|r| r.id.clone()));
    p.banner();

    // Stage 5a: collect changed-fact sets before Stage 4 so an over-cap fact explosion bails cleanly.
    let mut change_sets: BTreeMap<(bool, Fact), Vec<usize>> = BTreeMap::new();
    for (idx, a) in assignments.iter().enumerate() {
        for d in evals.delta(a.eval_idx) {
            change_sets.entry(d.clone()).or_default().push(idx);
            if change_sets.len() > MAX_CHANGED_FACTS {
                p.incomplete.extend(if relevant_ids.is_empty() { &edited_ids } else { &relevant_ids }.iter().cloned());
                p.set_warning(false);
                return p;
            }
        }
    }

    // Stage 4: record actual chat-visibility scenarios ("now" + work-budgeted single-end probes).
    if !relevant_chats.is_empty() {
        let mut left = GraphCache::default();
        let mut right = GraphCache::default();
        let x_now = resolve_reusing(&sub_before, m, "now", &mut left);
        let y_now = resolve_reusing(&sub_after, m, "now", &mut right);
        let push_situation = |scenarios: &mut Vec<Situation>, x: &Counted, y: &Counted| {
            let deltas = chat_deltas(&sub_before, x, &sub_after, y, &relevant_chats);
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
        let probe_cost = rel_count
            .saturating_add(chat_weight)
            .saturating_add(rel_count.saturating_mul(chat_weight) / 8)
            .saturating_add(chat_quad)
            .max(1);
        let max_probes = (MAX_STAGE4_WORK / probe_cost).min(MAX_SCENARIOS);
        for id in ends.into_iter().take(max_probes) {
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
            let x = resolve_reusing(&sub_before, &moment, "now", &mut left);
            let y = resolve_reusing(&sub_after, &moment, "now", &mut right);
            push_situation(&mut p.scenarios, x.counted.value(), y.counted.value());
        }
    }

    // Stage 5: exact §6.3 cube cover for every changed fact AND its per-assignment chat deltas.
    let renderable_mask = if p_count == 0 { 0 } else { (1u32 << p_count) - 1 };

    let mut rendered: Vec<(Cube, (bool, Fact), ChatSet)> = Vec::new();
    let mut by_cube_facts: BTreeMap<Cube, Delta> = BTreeMap::new();
    let mut uncovered: Vec<((bool, Fact), Vec<usize>)> = Vec::new();

    for (d, set) in change_sets {
        let Some(cubes) = find_cover(&assignments, &set, renderable_mask, &interval_renderable, p_count) else {
            uncovered.push((d, set));
            continue;
        };
        for cube in cubes {
            // The changed chats in every assignment the cube covers, and those in all of them.
            let matching: Vec<(usize, ChatSet)> = assignments
                .iter()
                .enumerate()
                .filter(|(_, a)| cube.matches(a))
                .map(|(i, a)| (i, evals.chats_for(a.eval_idx, &d)))
                .collect();
            let mut common = matching.first().map(|(_, cset)| cset.clone()).unwrap_or_default();
            for (_, cset) in &matching {
                common.retain(|c| cset.binary_search(c).is_ok());
            }
            by_cube_facts.entry(cube).or_default().insert(d.clone());
            rendered.push((cube, d.clone(), common.clone()));

            // If some assignments matching this cube lose/gain extra chats not present in all of
            // them, split those extra chat sets under their own exact §6.3 conditions (or warn).
            if matching.iter().any(|(_, cset)| *cset != common) {
                let mut by_chat_set: BTreeMap<ChatSet, Vec<usize>> = BTreeMap::new();
                for (idx, cset) in matching {
                    if cset != common {
                        by_chat_set.entry(cset).or_default().push(idx);
                    }
                }
                for (cset, subset) in by_chat_set {
                    if let Some(sub_cubes) =
                        find_cover(&assignments, &subset, renderable_mask, &interval_renderable, p_count)
                    {
                        for sc in sub_cubes {
                            by_cube_facts.entry(sc).or_default().insert(d.clone());
                            rendered.push((sc, d.clone(), cset.clone()));
                        }
                    } else {
                        uncovered.push((d.clone(), subset));
                    }
                }
            }
        }
    }

    let chat_names: Vec<&String> = relevant_chats.keys().collect();
    let mut conditional_access = false;
    for (cube, fact_delta, chat_set) in &rendered {
        let prefix = describe_cube(*cube, &interval_dates, &pres_atoms, &copy);
        let cube_delta = &by_cube_facts[cube];
        let ids: Vec<String> = chat_set.iter().map(|&i| chat_names[i].clone()).collect();
        render_fact_line(&mut p, &mut conditional_access, &copy, &prefix, fact_delta, &ids, cube_delta);
    }

    // Lazily attribute any uncoverable fact to the relevant rows causing/gating it.
    if !uncovered.is_empty() {
        let mut live_by_eval: BTreeMap<usize, BTreeSet<(String, String)>> = BTreeMap::new();
        for a in &assignments {
            live_by_eval.entry(a.eval_idx).or_insert_with(|| evals.live(a.eval_idx));
        }
        let mut row_node_map: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
        for (src, r) in &relevant_entries {
            row_node_map.entry((r.id.clone(), r.type_id.clone())).or_default().extend(row_nodes(src, r, m.at));
        }
        let mut incomplete_set: BTreeSet<String> = p.incomplete.iter().cloned().collect();
        for ((_, (_, u, v, _)), set) in &uncovered {
            let mut in_set = vec![false; assignments.len()];
            for &i in set {
                in_set[i] = true;
            }
            let (mut active_in, mut active_out) = (BTreeSet::new(), BTreeSet::new());
            for (idx, a) in assignments.iter().enumerate() {
                let live = &live_by_eval[&a.eval_idx];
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

    let has_cond = incomplete_has_cond_or_timed(&p.incomplete);
    p.set_warning(has_cond);
    if p.gains.is_empty() && p.losses.is_empty() && !conditional_access && p.incomplete.is_empty() {
        p.no_access_change = Some(format!("No {}'s chat or speaking access changes.", copy.term("member")));
    }

    // Debug invariant (D-545): over the enumerated assignments, every rendered (cube, fact, chats)
    // is sound for both the fact AND its chat list, and every changed fact and chat in every
    // assignment is covered by a rendered line true in that assignment or the warning is on.
    #[cfg(debug_assertions)]
    {
        for (cube, d, chat_set) in &rendered {
            for a in &assignments {
                if cube.matches(a) {
                    debug_assert!(
                        evals.delta(a.eval_idx).contains(d),
                        "unsound preview cube {cube:?} for fact {d:?} at assignment {a:?}"
                    );
                    let actual_chats = evals.chats_for(a.eval_idx, d);
                    debug_assert!(
                        chat_set.iter().all(|c| actual_chats.contains(c)),
                        "unsound chat annotation {chat_set:?} (actual {actual_chats:?}) on cube {cube:?} for {d:?} at {a:?}"
                    );
                }
            }
        }
        if p.incomplete_warning.is_none() {
            for a in &assignments {
                for d in evals.delta(a.eval_idx) {
                    let fact_ok = rendered.iter().any(|(cube, rd, _)| rd == d && cube.matches(a));
                    debug_assert!(fact_ok, "uncovered preview fact {d:?} at assignment {a:?} with no warning");
                    for ch in evals.chats_for(a.eval_idx, d) {
                        let chat_ok =
                            rendered.iter().any(|(cube, rd, cids)| rd == d && cube.matches(a) && cids.contains(&ch));
                        debug_assert!(
                            chat_ok,
                            "uncovered chat {ch} for fact {d:?} at assignment {a:?} with no warning"
                        );
                    }
                }
            }
        }
    }

    p
}

#[cfg(test)]
mod reference;
#[cfg(test)]
mod tests;
