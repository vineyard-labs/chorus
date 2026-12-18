//! IDENTITY_STEP2 §5. Compare two ordinary resolutions, including synthetic moments.
//! Changes are complete editor snapshots, never LWW patches.
use super::*;
use crate::front::SubjectType;
use crate::front_system::{Presence, System};
use access::Chats;
use expand::{Counted, Entry, Walk};
use explain::{Copy, Words};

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
    let mut ids = vec![];
    for row in expand::preview_rows(cfg) {
        if row.type_id == ty.id && (ty.deleted || !ends_fit_type(ty, &row.ends)) {
            ids.push(row.id);
        }
    }
    crate::sort::by(&mut ids, Ord::cmp);
    ids
}

// Compare only changed slots. A row overriding an unrelated effect still inherits
// this edit. Use D-537's merge for both sides, including purpose-level resets.
fn overrides(row: &Relation, old: &RelType, new: &RelType) -> (bool, bool) {
    let a = &old.effects;
    let b = &new.effects;
    let x = row.effects.merged_over(a);
    let y = row.effects.merged_over(b);
    let mut kept = false;
    let mut changed =
        old.transitive != new.transitive || old.exclusive != new.exclusive || old.reciprocal != new.reciprocal;
    let mut slot = |diff: bool, applies: bool| {
        if diff {
            kept |= !applies;
            changed |= applies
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
        let plural = |n| if n == 1 { "" } else { "s" };
        if p + f == 0 {
            self.banner.push(format!("Applies to {n} relationship{}.", plural(n)));
        } else {
            let mut clauses = vec![];
            if p > 0 {
                clauses.push(format!("{p} partially overridden"));
            }
            if f > 0 {
                clauses.push(format!("{f} kept by their own overrides"));
            }
            self.banner.push(format!(
                "Applies to {} of {n} relationship{} ({}).",
                n - f,
                plural(n),
                clauses.join(", ")
            ));
        }
        if c > 0 {
            self.banner.push(format!("Includes {c} conditional or future relationship{}.", plural(c)));
        }
        if i > 0 {
            self.banner.push(format!(
                "{i} relationship{} {} a condition that can never match.",
                plural(i),
                if i == 1 { "has" } else { "have" }
            ));
        }
    }
}

type Fact = (Effect, String, String, String);
type Facts = BTreeSet<Fact>;

// Classify the sentences after all witnesses have been evaluated. A grant that is
// already independent of conditions must not be attributed to every other row's
// witness. Conversely a single-member probe can itself satisfy a condition.
#[derive(Default)]
struct Lines {
    independent: [Facts; 2],
    ordinary: BTreeMap<(bool, Fact), String>,
    observed: BTreeMap<(bool, Fact), String>,
    qualified: BTreeMap<(bool, Fact), BTreeSet<String>>,
}

impl Lines {
    fn classify(&mut self, before: &Config, after: &Config, moment: &Moment<'_>) {
        let unconditional = |cfg: &Config| {
            let mut cfg = cfg.clone();
            cfg.relations.retain(condition::row_is_unconditional);
            let mut cache = GraphCache::default();
            let r = resolve_reusing(&cfg, moment, "independent", &mut cache);
            facts(&cfg, r.counted.value(), &cache)
        };
        let a = unconditional(before);
        let b = unconditional(after);
        self.independent = [a.difference(&b).cloned().collect(), b.difference(&a).cloned().collect()];
    }
    fn finish(mut self, p: &mut ImpactPreview) -> bool {
        let mut conditional_access = false;
        // A checked witness is more specific than a coincident capped row.
        for (key, line) in self.observed {
            self.qualified.entry(key).or_insert_with(|| BTreeSet::from([line]));
        }
        for ((gain, fact), lines) in self.qualified {
            let key = (gain, fact);
            if self.independent[usize::from(gain)].contains(&key.1) && self.ordinary.contains_key(&key) {
                continue;
            }
            self.ordinary.remove(&key);
            conditional_access |= !display(key.1.0);
            p.conditional.extend(lines);
        }
        for ((gain, (effect, _, _, _)), line) in self.ordinary {
            let dest = if display(effect) {
                &mut p.display
            } else if gain != (effect == Effect::Inseparable) {
                &mut p.gains
            } else {
                &mut p.losses
            };
            dest.insert(line);
        }
        conditional_access
    }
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

struct Scenario<'a> {
    copy: &'a Copy<'a>,
    chats: &'a Chats,
    prefix: &'a str,
    observed: &'a [(BTreeSet<String>, String)],
}

impl Scenario<'_> {
    fn compare(
        &self,
        p: &mut ImpactPreview,
        lines: &mut Lines,
        old: (&Config, &Counted, &GraphCache),
        new: (&Config, &Counted, &GraphCache),
    ) {
        let (cfg, x, left) = old;
        let (after, y, right) = new;
        let mut changed_chats = BTreeMap::<(Effect, bool, String, String), Vec<String>>::new();
        let mut exclusions = Vec::new();
        let mut chats = BTreeMap::new();
        for id in self.chats.keys() {
            let old = access::chat_answer(cfg, x, self.chats, id, None);
            let new = access::chat_answer(after, y, self.chats, id, None);
            if old.space != access::SpaceKind::Internal && old.excluded != new.excluded {
                exclusions.push((id, old.excluded, new.excluded));
            }
            let a = old.access;
            let b = new.access;
            if a.visible == b.visible && a.kept == b.kept && a.speakers == b.speakers {
                continue;
            }
            let added = |new: &[String], old: &[String]| new.iter().filter(|m| !old.contains(m)).cloned().collect();
            chats.insert(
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
            // A fact reaches a listed seed, not every other member kept by that chat.
            for (effect, was, now) in [(Effect::See, a.kept, b.kept), (Effect::Act, a.speakers, b.speakers)] {
                for (gain, from, to, seeds) in [(true, &was, &now, &new.seeds), (false, &now, &was, &old.seeds)] {
                    for member in to.iter().filter(|m| !from.contains(m)) {
                        for seed in seeds {
                            changed_chats
                                .entry((effect, gain, member.clone(), seed.member.clone()))
                                .or_default()
                                .push(id.clone());
                        }
                    }
                }
            }
        }
        if !chats.is_empty() {
            p.scenarios.push(Situation {
                at: y.at,
                here: y.here.iter().map(|e| e.member.clone()).collect(),
                when: self.prefix.into(),
                chats,
            });
        }
        if left.reused() && right.reused() && self.prefix.is_empty() {
            return;
        }
        let a = facts(cfg, x, left);
        let b = facts(after, y, right);
        for (gain, from, to) in [(true, &a, &b), (false, &b, &a)] {
            let will = if gain { "will" } else { "will no longer" };
            for fact @ (effect, u, v, key) in to.difference(from) {
                let independent = lines.independent[usize::from(gain)].contains(fact);
                let combined;
                let prefix = if self.prefix.is_empty() && !independent && !self.observed.is_empty() {
                    // Prefer the row's own endpoints. A transitive change may span
                    // several rows, so retain the observed situation in that case.
                    let direct = self.observed.iter().any(|(ends, _)| ends.contains(u) && ends.contains(v));
                    let parts = self
                        .observed
                        .iter()
                        .filter(|(ends, _)| !direct || (ends.contains(u) && ends.contains(v)))
                        .map(|(_, summary)| summary.as_str())
                        .collect::<BTreeSet<_>>();
                    combined = format!("When {}: ", parts.into_iter().collect::<Vec<_>>().join(" and "));
                    &combined
                } else {
                    self.prefix
                };
                let a = self.copy.name(u);
                let b = self.copy.name(v);
                let fronting = self.copy.term("fronting");
                let ids =
                    || changed_chats.get(&(*effect, gain, u.clone(), v.clone())).map(Vec::as_slice).unwrap_or_default();
                let line = match effect {
                    Effect::See => {
                        let ids = ids();
                        let named = gain && prefix.is_empty();
                        let while_here = if named { format!("While {a} is here, ") } else { String::new() };
                        let count = if gain || ids.is_empty() {
                            self.copy.chats(ids, false)
                        } else {
                            let plural = if ids.len() == 1 { "" } else { "s" };
                            format!(" ({} chat{plural})", ids.len())
                        };
                        format!("{while_here}{a} {will} see {b}'s private chats{count}.")
                    }
                    Effect::Act => {
                        let ids = ids();
                        if ids.is_empty() {
                            let can = if gain { "can" } else { "can no longer" };
                            format!("{a} {can} speak in private chats kept to {b}.")
                        } else {
                            format!("{a} {will} be able to speak in {}.", self.copy.chats(ids, true))
                        }
                    }
                    Effect::SeeMessages => {
                        format!("While {a} is {fronting} or co-conscious, {a} {will} read messages kept to {b}.")
                    }
                    Effect::Inseparable => {
                        let ids: Vec<_> = exclusions
                            .iter()
                            .filter_map(|(id, old, new)| {
                                let (from, to) = if gain { (old, new) } else { (new, old) };
                                // Joining the pair spreads an existing exclusion to its other end.
                                ((from.contains(u) != from.contains(v)) && to.contains(u) && to.contains(v))
                                    .then(|| (*id).clone())
                            })
                            .collect();
                        format!(
                            "{a} and {b} {will} both be excluded from chats where either is excluded{}.",
                            self.copy.chats(&ids, false)
                        )
                    }
                    Effect::Present => {
                        let has = |k: &str| {
                            let t = (*effect, u.clone(), v.clone(), k.to_owned());
                            to.contains(&t) && !from.contains(&t)
                        };
                        if expand::PURPOSES.iter().find(|k| has(k)).copied() != Some(key.as_str()) {
                            continue;
                        }
                        format!("When {b} counts for {}, {a} {will} count too.", explain::purposes(has))
                    }
                    Effect::Shown => format!("{a} {will} show as {fronting} with {b} on your own screens."),
                    Effect::Side => format!("{a}'s messages {will} sit on your side when {b} is speaking."),
                    Effect::Listed => format!("{a} {will} be listed as \"{}\" on {b}'s profile.", self.copy.name(key)),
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
                            let mut changed = vec![];
                            for (k, scope) in [("fronts", ShowScope::Fronts), ("lists", ShowScope::Lists)] {
                                let f = (*effect, u.clone(), v.clone(), k.into());
                                if to.contains(&f)
                                    && !from.contains(&f)
                                    && lines.independent[usize::from(gain)].contains(&f) == independent
                                {
                                    changed.push(scope);
                                }
                            }
                            let timing = if gain { " at a time" } else { "" };
                            format!("{subject}{timing} {}.", self.copy.scopes(&changed))
                        }
                    }
                };
                let key = (gain, fact.clone());
                if prefix.is_empty() {
                    lines.ordinary.entry(key).or_insert(line);
                } else if self.prefix.is_empty() {
                    lines.observed.entry(key).or_insert_with(|| format!("{prefix}{line}"));
                } else {
                    lines.qualified.entry(key).or_default().insert(format!("{prefix}{line}"));
                }
            }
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
            let Some(ty) = cfg.types.get(&r.type_id).cloned().or_else(|| {
                (r.type_id == contains_type_id(&cfg.account_id)).then(|| RelType::contains_for(&cfg.account_id))
            }) else {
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
    let old = cfg.types.get(&ty.id).cloned().unwrap_or_else(|| {
        if ty.id == contains_type_id(&cfg.account_id) {
            RelType::contains_for(&cfg.account_id)
        } else {
            RelType::default()
        }
    });
    let rows: Vec<_> = expand::preview_rows(&after)
        .into_iter()
        .filter(|r| r.type_id == ty.id && row_id.as_ref().is_none_or(|id| *id == r.id))
        .collect();
    p.total_rows = rows.len();
    let row = row_id.as_ref().and_then(|_| rows.first());
    let effects = row.map_or_else(|| ty.effects.clone(), |r| r.effects.merged_over(&ty.effects));
    let mut a = "From";
    let mut b = "To";
    if let Some(r) = row {
        if let Some(end) = r.ends.iter().find(|e| e.role != EndRole::To) {
            a = copy.name(&end.id)
        }
        if let Some(end) = r.ends.iter().rev().find(|e| e.role != EndRole::From) {
            b = copy.name(&end.id)
        }
    }
    p.sentences = copy.sentences(&ty, &effects, a, b);
    if row.is_some_and(|r| !r.certain) && !p.sentences[0].starts_with("Name only.") {
        p.uncertain_warning = Some(format!(
            "Marked uncertain, but it still changes who sees and speaks: {} Turn off its effects below if you only want a label.",
            p.sentences.join(" ")
        ));
    }
    p.footer =
        copy.footer(matches!(&effects.one_shown,Some(OneShown::In(scopes)) if scopes.contains(&ShowScope::Others)));
    p.title = if rows.is_empty() && row_id.is_none() {
        "What this type will do".into()
    } else {
        format!("Review changes to \"{}\"", copy.name(&ty.id))
    };
    if rows.is_empty() && row_id.is_none() {
        return p;
    }

    let mut left = GraphCache::default();
    let mut right = GraphCache::default();
    let x = resolve_reusing(cfg, m, "now", &mut left);
    let y = resolve_reusing(&after, m, "now", &mut right);
    let recorded = condition::recorded(&y.presence.value().fronts);
    let (active, aside) = expand::row_views_with_presence(&after, m.at, &recorded);
    let mut ends = BTreeSet::new();
    let mut cases = vec![];
    let mut hypothetical = after.clone();
    hypothetical.time_rules = condition::preview_rules(&after.time_rules, m.at);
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
            p.active_now += 1
        }
        let future = r.since_at.is_some_and(|at| at > m.at);
        let conditional = r.condition.as_ref().is_some_and(|e| !condition::eval(&after, &recorded, m.at, e));
        let lost = aside.contains(&r.id);
        if future {
            p.future.push(r.id.clone())
        }
        if conditional {
            p.false_condition.push(r.id.clone())
        }
        if lost {
            p.set_aside.push(r.id.clone())
        }
        if future || conditional || lost {
            p.conditional_or_future += 1
        }
        for (_, ids) in expand::expanded_ends(cfg, &r.ends, m.at) {
            ends.extend(ids);
        }
    }
    // Check both conditions on a row edit: removing a condition can revoke the old grant.
    let prior = cfg.relations.iter().filter(|r| {
        row_id.as_ref() == Some(&r.id)
            && !r.deleted
            && !rows.iter().any(|new| new.condition == r.condition && new.since_at == r.since_at)
    });
    const MAX_CASES: usize = 32;
    let mut budget = condition::scenarios::Budget::new();
    let mut checked = Vec::new();
    let mut capped = Vec::new();
    for r in rows.iter().chain(prior) {
        let start = m.at.max(r.since_at.unwrap_or(m.at));
        let future = start > m.at;
        let date = if future {
            format!("Starting {}", crate::front::civil_date(start.div_euclid(86400000)))
        } else {
            String::new()
        };
        if r.condition.is_none() && !future {
            continue;
        }
        let key = (start, r.condition.as_ref());
        // Equal expressions at the same instant reuse the entire search, including
        // truncation or contradiction. Distinct expressions can share individual cases.
        let (limited, impossible) = if let Some((_, status)) = checked.iter().find(|(k, _)| *k == key) {
            *status
        } else {
            let (witnesses, mut limited) = if cases.len() == MAX_CASES && r.condition.is_some() {
                (vec![], true)
            } else if let Some(e) = &r.condition {
                condition::scenarios::witnesses(&hypothetical, e, start, &copy, &mut budget)
            } else {
                (vec![(m.presence.system.clone(), start, String::new())], false)
            };
            let impossible = witnesses.is_empty() && !limited;
            for (system, at, summary) in witnesses {
                let mut prefix = date.clone();
                if !summary.is_empty() {
                    prefix.push_str(if future { ", when " } else { "When " });
                    prefix.push_str(&summary);
                }
                prefix.push_str(": ");
                let case = (system, at, prefix);
                if cases.contains(&case) {
                    continue;
                }
                if cases.len() == MAX_CASES {
                    limited = true;
                    break;
                }
                cases.push(case);
            }
            let status = (limited, impossible);
            if checked.len() < 256 {
                checked.push((key, status));
            }
            status
        };
        if limited {
            if !p.incomplete.contains(&r.id) {
                p.incomplete.push(r.id.clone());
            }
            if !future && let Some(expr) = &r.condition {
                let members = expand::expanded_ends(cfg, &r.ends, m.at)
                    .into_iter()
                    .flat_map(|(_, ids)| ids)
                    .collect::<BTreeSet<_>>();
                capped.push((members, expr));
            }
        } else if impossible && rows.contains(r) {
            p.impossible_conditions.push(r.id.clone());
        }
    }
    p.banner();
    let mut lines = Lines::default();
    if !p.incomplete.is_empty() {
        let n = p.incomplete.len();
        let suffix = if n == 1 { "" } else { "s" };
        p.incomplete_warning = Some(format!(
            "Some conditional changes weren't fully checked ({n} relationship{suffix}). They may change access too."
        ));
    }
    if !cases.is_empty() || !capped.is_empty() {
        lines.classify(cfg, &after, m);
    }
    let observed = |fronts: &condition::Recorded<'_>| {
        capped
            .iter()
            .filter_map(|(ends, expr)| {
                let summary = condition::scenarios::observed(&after, fronts, m.at, expr, &copy)?;
                Some((ends.clone(), summary))
            })
            .collect::<Vec<_>>()
    };
    Scenario { copy: &copy, chats, prefix: "", observed: &observed(&recorded) }.compare(
        &mut p,
        &mut lines,
        (cfg, x.counted.value(), &left),
        (&after, y.counted.value(), &right),
    );
    let mut before = cfg.clone();
    before.time_rules = hypothetical.time_rules.clone();
    let ordinary = ends.into_iter().map(|id| {
        (
            System::legacy(
                &cfg.account_id,
                vec![Presence {
                    subject_type: SubjectType::Member,
                    subject_id: id,
                    layer_id: "front".into(),
                    is_primary: true,
                }],
            ),
            m.at,
            String::new(),
        )
    });
    for (system, at, prefix) in ordinary.chain(cases) {
        let presence = crate::front_projection::Current { resolved: system.resolve(), system };
        let moment = Moment { at, presence: &presence, reader: None };
        let (l, r, revision) =
            if prefix.is_empty() { (cfg, &after, "now") } else { (&before, &hypothetical, "example") };
        let x = resolve_reusing(l, &moment, revision, &mut left);
        let y = resolve_reusing(r, &moment, revision, &mut right);
        let fallback = if prefix.is_empty() && !capped.is_empty() && !(left.reused() && right.reused()) {
            observed(&condition::recorded(&y.presence.value().fronts))
        } else {
            vec![]
        };
        Scenario { copy: &copy, chats, prefix: &prefix, observed: &fallback }.compare(
            &mut p,
            &mut lines,
            (l, x.counted.value(), &left),
            (r, y.counted.value(), &right),
        );
    }
    let conditional_access = lines.finish(&mut p);
    if p.gains.is_empty() && p.losses.is_empty() && !conditional_access && p.incomplete.is_empty() {
        p.no_access_change = Some(format!("No {}'s chat or speaking access changes.", copy.term("member")));
    }
    p
}
