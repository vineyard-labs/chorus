//! Stage 3: expansion — rows to edges, then the pools every surface reads (§5.3, §1.6).
//!
//! I1 applies **containment**: the `Contains` type's rows (`from`: the subsystem member, `to`: its
//! group) and, where a link has not been migrated, the `member_subsystem:` pref (§5.6, §3.6). The
//! steps below are §5.3's steps 1–5 written over rows of any type, because that is what the
//! document specifies; I1 ships no other template and evaluates none of §5.3's conditions, the
//! `one_shown` pass (Φ₃), reciprocal units, state ends or exclusions — those are I4/I5/I6 and are
//! named where they would be applied.
//!
//! Deterministic: rows are visited in a documented order, edges are sorted, and every pool keeps
//! recorded seeds first and then breadth-first discovery order (§1.3).

use crate::map::{Map as BTreeMap, Set as BTreeSet};

use serde::Serialize;

use crate::front::SubjectType;
use crate::front_system::Presence;
use crate::hlc::Hlc;
use crate::sort;

use super::lineage::{self, Reading};
use super::presence::Fronts;
use super::{
    Config, Directed, Effect, Effects, End, EndKind, EndRole, Exclusive, GroupKind, PresentValue, Reason, RelType,
    Relation, Settle,
};

/// §1.3's pool entry: the member, the front layer(s) it is recorded in (none for an inferred
/// entry), whether it is primary there, and why it is in the pool. The layer and the primary flag
/// are what `speaker::default_speaker` and `reading::readers_for_front` need, so a consumer can
/// answer from stage 3 alone; an inferred entry is never primary (§1.4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub member: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub primary: bool,
    pub why: Vec<Reason>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// §1.3: an ordered pool. Recorded seeds first, in their order, then inferred ids as discovered
/// breadth-first (§5.3 step 5). A map keyed by id would put an inferred "aaron" before a fronting
/// "moss".
pub type Pool = Vec<Entry>;

/// The five D-085 purposes of §1.4. `access` is new; the others are `front_system`'s.
pub const PURPOSES: [&str; 5] = ["access", "authorship", "chat_alerts", "mentions", "reading"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    /// A pair one live row gives (§5.3 step 3).
    Direct,
    /// A pair a transitive closure gives. I1 stores none: closures are computed per query
    /// ([`reach`]) because `Counted` holds the row edges only.
    Transitive,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub relation: String,
    /// The type id of the row that decided this pair, for [`Reason::Edge`] (§1.5). Stage 4 sees
    /// only `Counted`, so the type travels with the edge.
    pub reltype: String,
    pub kind: EdgeKind,
    /// The deciding type's `transitive` flag (§5.1): §5.3 step 5 lets a path use at most one edge
    /// whose flag is false.
    pub transitive: bool,
}

/// §1.3.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Counted {
    /// The moment at which stage 3 resolved; stage 4 reads `Config.lineage` at the same instant
    /// without altering the serialized `Counted` fixture contract (§1.3, §4.4).
    #[serde(skip)]
    pub at: i64,
    /// Body's `access` pool, recorded (§1.4).
    pub here: Pool,
    /// Body's recorded member entries in the fronting layers (D-260), in Body's entry order: the
    /// one pool member counts and the fronting list read.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fronting: Pool,
    /// After priority resolution (§5.3 step 4): one edge per (effect, from, to), sorted by
    /// (`to`, `from`, `relation`). Closures are computed per query from these.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub edges: BTreeMap<Effect, Vec<Edge>>,
    /// `present` is resolved per purpose (§5.3 step 4), which §1.3's `Effect` key cannot express:
    /// one list per purpose, beside `edges`, so the per-subsystem `present` switch (§5.6) has its
    /// answer.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub present_edges: BTreeMap<String, Vec<Edge>>,
    /// Own display: `here`, then `shown` edges.
    pub shown: Pool,
    /// front → purpose → its pool, for every front stage 2 resolved. §1.3's `present` is one map
    /// per purpose; the default speaker and the readers read a named front's pool as well as
    /// Body's, so the front is part of the key.
    pub present: BTreeMap<String, BTreeMap<String, Pool>>,
    /// `inseparable` classes of the live rows (§5.3 step 5: the undirected closure), member → its
    /// class. Stage 4 closes a chat's exclusions through them (§5.7); empty when no row is
    /// inseparable, which is every I1 account.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub inseparable: BTreeMap<String, BTreeSet<String>>,
    /// The fronts whose authorship layers are unconfigured (D-080): the default speaker prefers the
    /// `front` layer for these and the listed order otherwise, and only the pools' own order cannot
    /// say which it is.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub authorship_layers_unset: BTreeSet<String>,
    /// `one_shown` scope `fronts`: front id → hidden (§1.6). I1: `Contains` turns `one_shown`
    /// off, so this is empty until I4's general rows and the Φ₃ pass.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub hidden_fronts: BTreeMap<String, BTreeSet<String>>,
    /// `one_shown` scope `lists` (§1.6). Empty for the same reason.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub hidden_lists: BTreeSet<String>,
    /// Relation ids losing an `exclusive` tie (§5.3 step 2), in visit order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub exclusive_set_aside: Vec<String>,
}

/// Stage 3 (§1.3). I1 never iterates, so the result is always `Settled` with 0 rounds; a
/// containment cycle is monotone and reported as a closed cycle, never as an error (§1.6, §5.6).
pub fn counted(cfg: &Config, fronts: &Fronts, at: i64) -> Settle<Counted> {
    counted_for::<false>(cfg, fronts, at)
}

// The pre-D-521 conformance suite exercises the full graph engine, including
// effects that are dormant in step 1. Only its unit-test runner instantiates true.
pub(super) fn counted_for<const FULL_GRAPH: bool>(cfg: &Config, fronts: &Fronts, at: i64) -> Settle<Counted> {
    let (rows, exclusive_set_aside) = eligible::<FULL_GRAPH>(cfg, at);
    let active: Vec<_> =
        fronts.fronts.iter().filter(|(_, f)| !f.deleted).map(|(id, f)| (id.as_str(), f.effective.as_slice())).collect();
    let hidden = display(cfg, &active, at, &rows);
    let Graph { effects: edges, present: present_edges, inseparable } = edges(cfg, at, &rows);
    let body = cfg.account_id.as_str();
    let front = fronts.fronts.get(body).filter(|f| !f.deleted);
    let _ = front;
    let access_entries = fronts.access.get(body).map(Vec::as_slice).unwrap_or(&[]);
    let here = seeds(cfg, at, access_entries, body);
    let fronting_layers = fronts.fronting_layers.clone();
    let fronting_entries: Vec<Presence> = fronts
        .fronts
        .get(body)
        .filter(|f| !f.deleted)
        .map(|f| {
            f.effective
                .iter()
                .filter(|e| e.subject_type == SubjectType::Member && fronting_layers.iter().any(|l| l == &e.layer_id))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let fronting = seeds(cfg, at, &fronting_entries, body);
    let mut present: BTreeMap<String, BTreeMap<String, Pool>> = BTreeMap::new();
    for (front_id, resolved) in &fronts.fronts {
        let mut pools = BTreeMap::new();
        for purpose in PURPOSES {
            let entries: &[Presence] = match purpose {
                "access" => fronts.access.get(front_id).map(Vec::as_slice).unwrap_or(&[]),
                "authorship" => resolved.authorship.as_slice(),
                other => resolved.purpose_candidates.get(other).map(Vec::as_slice).unwrap_or(&[]),
            };
            let expansion = present_edges.get(purpose).map(Vec::as_slice).unwrap_or(&[]);
            pools.insert(
                purpose.to_string(),
                reach(&seeds(cfg, at, entries, front_id), Effect::Present, expansion, Walk::Against),
            );
        }
        present.insert(front_id.clone(), pools);
    }
    // Body is the account's own front: a caller reading its pools always finds the five, even on
    // an account whose front system has no Body entry at all.
    present.entry(body.to_string()).or_insert_with(|| sort::map(PURPOSES.iter().map(|p| (p.to_string(), Vec::new()))));
    let shown = reach(&here, Effect::Shown, edges.get(&Effect::Shown).map(Vec::as_slice).unwrap_or(&[]), Walk::Against);
    let closed = closed_cycles(&edges, &present_edges);
    Settle::Settled {
        value: Counted {
            at,
            here,
            fronting,
            inseparable,
            edges,
            present_edges,
            shown,
            present,
            authorship_layers_unset: fronts.authorship_layers_unset.clone(),
            hidden_fronts: hidden.hidden_fronts,
            hidden_lists: hidden.hidden_lists,
            exclusive_set_aside,
        },
        rounds: 0,
        closed,
    }
}

/// §1.6: a cycle in a closure is a **closed cycle**, shown as such in Advanced, never an error.
/// Every effect (and every `present` purpose) has its own closure, so a cycle is a strongly
/// connected component of one of those graphs, not of their union: a `posts` edge one way and a
/// `see` edge the other is no cycle. A component is only a cycle when a directed cycle in it turns
/// through more than one relation ([`has_cycle_through_two_relations`]); components are sorted, and
/// reported in a stable order.
pub fn closed_cycles(edges: &BTreeMap<Effect, Vec<Edge>>, present: &BTreeMap<String, Vec<Edge>>) -> Vec<Vec<String>> {
    let mut cycles: BTreeSet<Vec<String>> = BTreeSet::new();
    for list in edges.values().chain(present.values()) {
        for component in strongly_connected(list) {
            cycles.insert(component);
        }
    }
    cycles.into_iter().collect()
}

/// The strongly connected components of `edges` with more than one member, each sorted. One
/// iterative Tarjan pass per graph: the closures run on send and switch paths (SPEC §9), so the
/// walk must not be quadratic in the account's size.
fn strongly_connected(edges: &[Edge]) -> Vec<Vec<String>> {
    let mut adjacency: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut nodes: BTreeSet<&str> = BTreeSet::new();
    for e in edges {
        adjacency.entry(e.from.as_str()).or_default().push(e.to.as_str());
        nodes.insert(e.from.as_str());
        nodes.insert(e.to.as_str());
    }
    let mut index: BTreeMap<&str, usize> = BTreeMap::new();
    let mut low: BTreeMap<&str, usize> = BTreeMap::new();
    let mut on_stack: BTreeSet<&str> = BTreeSet::new();
    let mut stack: Vec<&str> = Vec::new();
    let mut counter = 0usize;
    let mut out: Vec<Vec<String>> = Vec::new();
    for start in nodes {
        if index.contains_key(start) {
            continue;
        }
        let mut work: Vec<(&str, usize)> = vec![(start, 0)];
        while let Some((node, child)) = work.pop() {
            if child == 0 {
                index.insert(node, counter);
                low.insert(node, counter);
                counter += 1;
                stack.push(node);
                on_stack.insert(node);
            }
            let children = adjacency.get(node).map(Vec::as_slice).unwrap_or(&[]);
            if let Some(next) = children.get(child) {
                work.push((node, child + 1));
                if !index.contains_key(next) {
                    work.push((next, 0));
                } else if on_stack.contains(next) {
                    let low_node = low[node].min(index[next]);
                    low.insert(node, low_node);
                }
            } else {
                if low[node] == index[node] {
                    let mut component = Vec::new();
                    while let Some(top) = stack.pop() {
                        on_stack.remove(top);
                        component.push(top.to_string());
                        if top == node {
                            break;
                        }
                    }
                    if component.len() > 1 {
                        let set: BTreeSet<String> = sort::set(component.iter().cloned());
                        if has_cycle_through_two_relations(edges, &set) {
                            sort::ord(&mut component);
                            out.push(component);
                        }
                    }
                }
                if let Some((parent, _)) = work.last() {
                    let low_parent = low[parent].min(low[node]);
                    low.insert(parent, low_parent);
                }
            }
        }
    }
    out
}

/// §1.6's closed cycle: a directed cycle inside the component that does not go out and back along
/// one relation. A single symmetric row (a Duality, a two-way switch) is a 2-cycle with one relation
/// and is not a cycle; a chain of two such rows is not either, even though both pairs form one
/// strongly connected component (the Sol-Luna-Lune chain of §12.2).
///
/// The check is polynomial and has no budget: for each edge `u → v` of relation R, is `u` reachable
/// from `v` without using R? If so, that edge plus a shortest such path is a simple cycle through
/// two relations. Scoping the search to one edge at a time is what keeps a dense symmetric group
/// (one relation, many edges) from starving a real cycle elsewhere in the same component, and the
/// answer is narrower than "any simple cycle": a cycle that alternates R, R', R, R' around four or
/// more nodes is missed, which only under-reports the Advanced note and never changes an answer.
fn has_cycle_through_two_relations(edges: &[Edge], component: &BTreeSet<String>) -> bool {
    let inside: Vec<&Edge> =
        edges.iter().filter(|e| component.contains(&e.from) && component.contains(&e.to)).collect();
    if inside.len() < 2 {
        return false;
    }
    let mut out: BTreeMap<&str, Vec<&Edge>> = BTreeMap::new();
    for e in &inside {
        out.entry(e.from.as_str()).or_default().push(e);
    }
    for start in &inside {
        if start.from == start.to {
            continue;
        }
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        seen.insert(start.to.as_str());
        let mut todo: Vec<&str> = vec![start.to.as_str()];
        while let Some(node) = todo.pop() {
            if node == start.from.as_str() {
                return true;
            }
            for e in out.get(node).map(Vec::as_slice).unwrap_or(&[]) {
                if e.relation == start.relation {
                    continue; // the cycle must turn through another relation
                }
                if seen.insert(e.to.as_str()) {
                    todo.push(e.to.as_str());
                }
            }
        }
    }
    false
}

// ─── §5.3 step 5: pools ──────────────────────────────────────────────────────

/// A pool of the member entries of `entries`, read through lineage (`Current` at `at`, §4.4), in
/// their order without repeats, each with the recorded-presence reason (and any lineage steps)
/// that put it there.
fn seeds(cfg: &Config, at: i64, entries: &[Presence], front: &str) -> Pool {
    let mut out: Pool = Vec::new();
    if cfg.lineage.remaps.is_empty() {
        let mut seen = BTreeSet::new();
        for e in entries {
            if e.subject_type == SubjectType::Member && seen.insert(e.subject_id.as_str()) {
                let layers = vec![e.layer_id.clone()];
                let why = Reason::Here { front: front.to_string(), layers: layers.clone() };
                out.push(Entry { member: e.subject_id.clone(), layers, primary: e.is_primary, why: vec![why] });
            }
        }
        return out;
    }
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for e in entries {
        if e.subject_type != SubjectType::Member {
            continue;
        }
        for (heir, steps) in lineage::paths(&cfg.lineage, &e.subject_id, 0, at, Reading::Current) {
            if let Some(&idx) = seen.get(&heir) {
                out[idx].primary |= e.is_primary;
                continue;
            }
            seen.insert(heir.clone(), out.len());
            let layers = vec![e.layer_id.clone()];
            let mut why = vec![Reason::Here { front: front.to_string(), layers: layers.clone() }];
            why.extend(steps);
            out.push(Entry { member: heir, layers, primary: e.is_primary, why });
        }
    }
    out
}

/// Which way a closure walks its edges (§5.3 step 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Walk {
    /// Add everyone who reaches a seed: `see`, `act`, `side`, `shown`, `present`.
    Against,
    /// Add everyone a seed reaches: `posts` ("a profile M lists posts by everyone M reaches").
    With,
}

/// §5.3 step 5, breadth-first from `seeds`: a member joins the pool when a path of `effect`'s
/// edges joins it to a seeded member, in [`Walk`]'s direction, using **at most one** edge whose
/// type is not transitive. Reasons carry the shortest chain, read from the member to the seed
/// (`Against`) or from the seed to the member (`With`). Step 4 leaves one edge per (effect, from,
/// to), so ties break by member id, the order edges are stored in.
pub fn reach(seeds: &Pool, effect: Effect, edges: &[Edge], walk: Walk) -> Pool {
    let mut out: Pool = seeds.to_vec();
    if out.is_empty() || edges.is_empty() {
        return out;
    }
    // The member we arrive from → the edges that reach it, in discovery order.
    let mut next: BTreeMap<&str, Vec<&Edge>> = BTreeMap::new();
    for e in edges {
        let key = match walk {
            Walk::Against => e.to.as_str(),
            Walk::With => e.from.as_str(),
        };
        next.entry(key).or_default().push(e);
    }
    let mut in_pool: BTreeSet<String> = sort::set(out.iter().map(|e| e.member.clone()));
    // A member can be reached without and with its one non-transitive edge; both states must be
    // walked, because only the second can go no further.
    let mut seen: BTreeSet<(String, bool)> = sort::set(seeds.iter().map(|e| (e.member.clone(), false)));
    let mut queue: std::collections::VecDeque<(String, bool, Vec<Reason>)> =
        seeds.iter().map(|e| (e.member.clone(), false, e.why.clone())).collect();
    while let Some((node, used, why)) = queue.pop_front() {
        for e in next.get(node.as_str()).map(Vec::as_slice).unwrap_or(&[]) {
            if used && !e.transitive {
                continue; // the one non-transitive edge is spent
            }
            let reached = used || !e.transitive;
            let member = match walk {
                Walk::Against => &e.from,
                Walk::With => &e.to,
            };
            if !seen.insert((member.clone(), reached)) {
                continue;
            }
            let reason = Reason::Edge {
                relation: e.relation.clone(),
                reltype: e.reltype.clone(),
                effect,
                from: e.from.clone(),
                to: e.to.clone(),
            };
            let mut chain = Vec::with_capacity(why.len() + 1);
            match walk {
                Walk::Against => {
                    chain.push(reason);
                    chain.extend(why.iter().cloned());
                }
                Walk::With => {
                    chain.extend(why.iter().cloned());
                    chain.push(reason);
                }
            }
            if in_pool.insert(member.clone()) {
                // §1.4: an inferred entry is never primary and has no layer of its own.
                out.push(Entry { member: member.clone(), layers: Vec::new(), primary: false, why: chain.clone() });
            }
            queue.push_back((member.clone(), reached, chain));
        }
    }
    out
}

// ─── §5.3 steps 1–4: rows to edges ───────────────────────────────────────────

/// One row, after the containment bridge, in the shape steps 2–4 need.
struct Row {
    id: String,
    type_id: String,
    ends: Vec<End>,
    effects: Effects,
    priority: i32,
    exclusive: Exclusive,
    symmetric: bool,
    directional: bool,
    transitive: bool,
    /// Exclusivity visit order (§5.3 step 2): (pending, seq, creation clock, row id).
    order: (bool, u64, Hlc, String),
}

/// §5.3 step 2's visit order: accepted rows by (first accepted creation seq, row id), pending rows
/// last by (creation HLC, row id). An accepted row's clock does not take part, and a pending one
/// has no seq.
impl Row {
    /// The unexpanded endpoint keys this row claims and is tested on (§5.3 step 2): the ends of
    /// the roles its type's `exclusive` names (every end for `true`, one role's for `"from"` or
    /// `"to"`, D-521), member ends read through lineage.
    fn keys(&self, cfg: &Config, at: i64) -> Vec<(EndKind, String)> {
        let mut out = Vec::new();
        for (end, (kind, ids)) in self.ends.iter().zip(end_keys(cfg, &self.ends, at)) {
            if !self.exclusive.claims(end.role) {
                continue;
            }
            for id in ids {
                out.push((kind, id));
            }
        }
        out
    }
}

fn row_order(r: &Relation) -> (bool, u64, Hlc, String) {
    match r.created_seq {
        Some(seq) => (false, seq, Hlc::default(), r.id.clone()),
        None => (true, 0, r.created_hlc.unwrap_or_default(), r.id.clone()),
    }
}

/// The resolved edge graphs of one account at one time.
struct Graph {
    /// One edge per (effect, from, to) after priority (§5.3 step 4).
    effects: BTreeMap<Effect, Vec<Edge>>,
    /// The same per `present` purpose (§5.3 step 4 resolves it per purpose).
    present: BTreeMap<String, Vec<Edge>>,

    /// Member → its `inseparable` class (§5.3 step 5).
    inseparable: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Default, serde::Serialize, Debug, PartialEq, Eq)]
pub struct DualGroup {
    pub rows: Vec<String>,
    pub members: Vec<String>,
}

#[derive(Default, serde::Serialize, Debug, PartialEq, Eq)]
pub struct Hidden {
    pub groups: Vec<DualGroup>,
    pub hidden_lists: BTreeSet<String>,
    pub hidden_fronts: BTreeMap<String, BTreeSet<String>>,
}

type Resolved<'a> = [(&'a str, &'a [Presence])];
pub(super) fn shown(cfg: &Config, fronts: &Resolved, at: i64) -> Hidden {
    display(cfg, fronts, at, &eligible::<false>(cfg, at).0)
}

/// One effective entry, retaining the id the front card actually displays.
struct Present<'a> {
    stored: &'a str,
    primary: bool,
    current: Vec<String>,
}

fn present<'a>(cfg: &Config, entries: &'a [Presence], at: i64) -> Vec<Present<'a>> {
    entries
        .iter()
        .filter(|e| e.subject_type == SubjectType::Member)
        .map(|e| {
            let mut current = lineage::resolve(&cfg.lineage, &e.subject_id, 0, at, Reading::Current).ids;
            current.retain(|id| cfg.members.get(id).is_some_and(|m| m.active()));
            Present { stored: &e.subject_id, primary: e.is_primary, current }
        })
        .collect()
}

struct DisplayRule<'a> {
    row: &'a Row,
    dual: bool,
    effect: &'a super::OneShown,
    group: DualGroup,
    siblings: Vec<Vec<String>>,
}

/// Φ₃. Fold each connected Dual component once. A second walk in priority
/// order keeps end order stable even when the connecting row comes last.
fn display(cfg: &Config, fronts: &Resolved, at: i64, rows: &[Row]) -> Hidden {
    use super::{OneShown, ShowScope};
    let dual = super::stable_id(&cfg.account_id, "reltype:dual");
    let mut rules = Vec::new();
    for row in rows {
        let Some(effect) = &row.effects.one_shown else { continue };
        let is_dual = row.type_id.as_str() == dual;
        let mut group = DualGroup { rows: vec![row.id.clone()], members: Vec::new() };
        let mut siblings = Vec::new();
        for (raw_end, (_, mut end)) in row.ends.iter().zip(expand_ends(cfg, row, at)) {
            end.retain(|id| cfg.members.get(id).is_some_and(|m| m.active()));
            for id in &end {
                if !group.members.contains(id) {
                    group.members.push(id.clone())
                }
            }
            // D-532 / D-538: co-heirs from one expanded member end never suppress each other, for
            // every one_shown type; distinct members from a group end still compete normally.
            if raw_end.kind == EndKind::Member && end.len() > 1 {
                siblings.push(end)
            }
        }
        if group.members.len() > 1 {
            rules.push(DisplayRule { row, dual: is_dual, effect, group, siblings })
        }
    }
    sort::by(&mut rules, |a, b| {
        let a = a.row;
        let b = b.row;
        b.priority.cmp(&a.priority).then_with(|| a.type_id.cmp(&b.type_id)).then_with(|| a.id.cmp(&b.id))
    });
    // Union by the first (highest-priority) row, with path compression.
    // A late bridge joins both earlier groups without scanning every row pair.
    fn root(parents: &mut [usize], mut index: usize) -> usize {
        while parents[index] != index {
            parents[index] = parents[parents[index]];
            index = parents[index];
        }
        index
    }
    let mut parents: Vec<_> = (0..rules.len()).collect();
    let mut seen = BTreeMap::new();
    for (index, rule) in rules.iter().enumerate().filter(|(_, r)| r.dual) {
        for id in &rule.group.members {
            if let Some(other) = seen.insert(id.as_str(), index) {
                let a = root(&mut parents, index);
                let b = root(&mut parents, other);
                parents[a.max(b)] = a.min(b);
            }
        }
    }
    for index in 0..rules.len() {
        let first = root(&mut parents, index);
        if first == index {
            continue;
        }
        let (before, rest) = rules.split_at_mut(index);
        let leader = &mut before[first];
        let r = &mut rest[0];
        leader.group.rows.append(&mut r.group.rows);
        leader.siblings.append(&mut r.siblings);
        for id in r.group.members.drain(..) {
            if !leader.group.members.contains(&id) {
                leader.group.members.push(id)
            }
        }
    }
    rules.retain(|r| !r.group.members.is_empty());
    let suppress = |scope: ShowScope, entries: &[Present]| {
        let mut hidden = BTreeSet::new();
        let mut claimed = BTreeSet::new();
        let rank = |id: &String| {
            entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.current.contains(id))
                .map(|(i, e)| (!e.primary, i))
                .min()
                .unwrap_or((true, usize::MAX))
        };
        for r in &rules {
            let on = matches!(r.effect,OneShown::In(scopes) if scopes.contains(&scope));
            let mut candidates: Vec<_> =
                r.group.members.iter().filter(|id| scope == ShowScope::Lists || rank(id).1 != usize::MAX).collect();
            sort::by_key(&mut candidates, |id| rank(id));
            for (i, &a) in candidates.iter().enumerate() {
                for &b in &candidates[i + 1..] {
                    // D-532. Only pairs across different ends compete.
                    if r.siblings.iter().any(|end| end.contains(a) && end.contains(b)) {
                        continue;
                    }
                    if claimed.insert((a.min(b), a.max(b))) && on && !hidden.contains(a) {
                        hidden.insert(b.clone());
                    }
                }
            }
        }
        hidden
    };
    let mut out = Hidden::default();
    let mut body = Vec::new();
    for &(id, entries) in fronts {
        let here = present(cfg, entries, at);
        let hidden = suppress(ShowScope::Fronts, &here);
        let stored: BTreeSet<String> = sort::set(
            here.iter()
                .filter(|e| !e.current.is_empty() && e.current.iter().all(|m| hidden.contains(m)))
                .map(|e| e.stored.to_owned()),
        );
        if !stored.is_empty() {
            out.hidden_fronts.insert(id.into(), stored);
        }
        if id == cfg.account_id {
            body = here
        }
    }
    out.hidden_lists = suppress(ShowScope::Lists, &body);
    out.groups = rules.into_iter().filter(|r| r.dual).map(|r| r.group).collect();
    out
}

/// §5.3 steps 1–2 for every live row at `at`: reciprocal units on unexpanded keys are formed
/// and validated before greedy exclusivity runs.
fn eligible<const FULL_GRAPH: bool>(cfg: &Config, at: i64) -> (Vec<Row>, Vec<String>) {
    let rows = live_rows::<FULL_GRAPH>(cfg, at);
    exclusivity(cfg, at, rows)
}
fn edges(cfg: &Config, at: i64, rows: &[Row]) -> Graph {
    let mut claims: Vec<Claim> = Vec::new();
    let mut present_claims: BTreeMap<String, Vec<Claim>> = BTreeMap::new();
    let mut inseparable_claims: Vec<Claim> = Vec::new();
    for row in rows {
        // Avoid expanding a display-only row again for a graph it cannot affect.
        if row.effects.inseparable.is_none()
            && row.effects.present.is_none()
            && DIRECT_EFFECTS.iter().all(|e| row.effects.of(*e).is_none())
        {
            continue;
        }
        let expanded = expand_ends(cfg, row, at);
        // §5.3: "Empty expanded ends make the row inactive but do not restart exclusivity
        // selection." The row grants nothing — no direct effect, no `present` — while the claim it
        // already made in `exclusivity` above stands, so its endpoints are not handed to the next
        // row.
        if expanded.iter().any(|(_, ids)| ids.is_empty()) {
            continue;
        }
        let (froms, tos, peers) = roles(row, &expanded);
        // (x, y, direction) where Some(true) reads `forward`, Some(false) `back`, None a peer end.
        let mut pairs: Vec<(String, String, Option<bool>)> = Vec::new();
        if row.directional && !row.symmetric {
            for x in &froms {
                for y in &tos {
                    if x != y {
                        pairs.push((x.clone(), y.clone(), Some(true)));
                        pairs.push((y.clone(), x.clone(), Some(false)));
                    }
                }
            }
        } else {
            // §5.1: every effect applies both ways for a symmetric or non-directional type.
            for x in &peers {
                for y in &peers {
                    if x != y {
                        pairs.push((x.clone(), y.clone(), None));
                    }
                }
            }
        }
        // §5.3 step 5: `inseparable` resolves unordered pairs by step 4's priority before taking
        // connected components, so higher-priority `false` overrides lower-priority `true`.
        if let Some(val) = row.effects.inseparable {
            for (x, y, _) in &pairs {
                if x < y {
                    claim(&mut inseparable_claims, row, Effect::Inseparable, x, y, Some(val));
                }
            }
        }
        let read = |value: &Directed, forward: Option<bool>| match forward {
            Some(true) => value.forward,
            Some(false) => value.back,
            None => value.forward.or(value.back),
        };
        for effect in DIRECT_EFFECTS {
            let Some(value) = row.effects.of(effect) else { continue };
            for (x, y, forward) in &pairs {
                let value = read(value, *forward);
                claim(&mut claims, row, effect, x, y, value);
            }
        }
        match &row.effects.present {
            None => {}
            Some(PresentValue::Off) => {
                // `off` sets every purpose off, not only the ones named.
                for purpose in PURPOSES {
                    let list = present_claims.entry(purpose.to_string()).or_default();
                    for (x, y, _) in &pairs {
                        claim(list, row, Effect::Present, x, y, Some(false));
                    }
                }
            }
            Some(PresentValue::ByPurpose(by_purpose)) => {
                for (purpose, value) in by_purpose {
                    let list = present_claims.entry(purpose.clone()).or_default();
                    for (x, y, forward) in &pairs {
                        let value = read(value, *forward);
                        claim(list, row, Effect::Present, x, y, value);
                    }
                }
            }
        }
    }
    let effects = resolve_claims(&claims);
    let mut present = BTreeMap::new();
    for (purpose, claims) in present_claims {
        let resolved = resolve_claims(&claims);
        if let Some(list) = resolved.get(&Effect::Present).filter(|list| !list.is_empty()) {
            present.insert(purpose, list.clone());
        }
    }
    let inseparable_resolved = resolve_claims(&inseparable_claims);
    let inseparable_pairs: Vec<(String, String)> = inseparable_resolved
        .get(&Effect::Inseparable)
        .into_iter()
        .flatten()
        .map(|e| (e.from.clone(), e.to.clone()))
        .collect();
    Graph { effects, present, inseparable: inseparable_classes(&inseparable_pairs) }
}

type UnexpandedKey = (EndKind, String);

/// Sorted, deduplicated unexpanded endpoint key set for a row (§5.3 step 2): groups rows naming
/// the same endpoint set into one reciprocal unit without expanding group/state contents.
fn unexpanded_unit_key(cfg: &Config, row: &Row, at: i64) -> Vec<UnexpandedKey> {
    let mut out: Vec<UnexpandedKey> =
        end_keys(cfg, &row.ends, at).into_iter().flat_map(|(k, ids)| ids.into_iter().map(move |id| (k, id))).collect();
    sort::ord(&mut out);
    out.dedup();
    out
}

/// Unexpanded `(from, to, peers)` key buckets for reciprocity testing on unexpanded keys.
fn unexpanded_role_keys(
    cfg: &Config,
    row: &Row,
    at: i64,
) -> (Vec<UnexpandedKey>, Vec<UnexpandedKey>, Vec<UnexpandedKey>) {
    let mut froms = Vec::new();
    let mut tos = Vec::new();
    let mut peers = Vec::new();
    let all_peers = row.symmetric || !row.directional;
    for (end, (kind, ids)) in row.ends.iter().zip(end_keys(cfg, &row.ends, at)) {
        let bucket = if all_peers {
            &mut peers
        } else {
            match end.role {
                EndRole::From => &mut froms,
                EndRole::To => &mut tos,
                EndRole::Peer => &mut peers,
            }
        };
        for id in ids {
            bucket.push((kind, id));
        }
    }
    for bucket in [&mut froms, &mut tos, &mut peers] {
        sort::ord(bucket);
        bucket.dedup();
    }
    (froms, tos, peers)
}

struct UnitRow<'a> {
    row: &'a Row,
    from: Vec<UnexpandedKey>,
    to: Vec<UnexpandedKey>,
    peers: Vec<UnexpandedKey>,
}

/// §5.3 step 2: a reciprocal unit has a row in each direction iff every unexpanded pair any row
/// in the unit gives is given reversed by another row of the same unit (symmetric/peer rows give
/// both directions themselves). Tested on unexpanded keys before group expansion so group
/// contents never alter exclusivity claims.
fn unit_is_reciprocal(cfg: &Config, at: i64, unit: &[Row]) -> bool {
    let keyed: Vec<UnitRow<'_>> = unit
        .iter()
        .map(|row| {
            let (from, to, peers) = unexpanded_role_keys(cfg, row, at);
            UnitRow { row, from, to, peers }
        })
        .collect();
    for item in &keyed {
        if item.row.symmetric || !item.row.directional {
            continue;
        }
        let mut gave_pair = false;
        for x in &item.from {
            for y in &item.to {
                if x == y {
                    continue;
                }
                gave_pair = true;
                let reversed = keyed.iter().any(|other| {
                    if other.row.id == item.row.id {
                        return false;
                    }
                    if other.row.directional && !other.row.symmetric {
                        other.from.binary_search(y).is_ok() && other.to.binary_search(x).is_ok()
                    } else {
                        other.peers.binary_search(y).is_ok() && other.peers.binary_search(x).is_ok()
                    }
                });
                if !reversed {
                    return false;
                }
            }
        }
        if !gave_pair {
            return false;
        }
    }
    !unit.is_empty()
}

/// §5.3 step 5: `inseparable` is the undirected closure of the rows that set it, per connected
/// component. Each member maps to its whole class, itself included.
fn inseparable_classes(pairs: &[(String, String)]) -> BTreeMap<String, BTreeSet<String>> {
    let mut parent: BTreeMap<String, String> = BTreeMap::new();
    fn find(parent: &mut BTreeMap<String, String>, x: &str) -> String {
        let p = parent.get(x).cloned().unwrap_or_else(|| x.to_string());
        if p == x {
            return p;
        }
        let root = find(parent, &p);
        parent.insert(x.to_string(), root.clone());
        root
    }
    for (x, y) in pairs {
        parent.entry(x.clone()).or_insert_with(|| x.clone());
        parent.entry(y.clone()).or_insert_with(|| y.clone());
        let (rx, ry) = (find(&mut parent, x), find(&mut parent, y));
        if rx != ry {
            parent.insert(ry, rx);
        }
    }
    let mut classes: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for x in parent.keys().cloned().collect::<Vec<_>>() {
        let root = find(&mut parent, &x);
        classes.entry(root).or_default().insert(x);
    }
    let mut out = BTreeMap::new();
    for class in classes.into_values() {
        for member in &class {
            out.insert(member.clone(), class.clone());
        }
    }
    out
}

/// Step 4: for each ordered pair and effect the highest priority whose value is not null
/// decides; ties by (type id, row id) ascending. A winning `false` removes what a lower row would
/// give, and leaves no edge.
fn resolve_claims(claims: &[Claim]) -> BTreeMap<Effect, Vec<Edge>> {
    let mut best: BTreeMap<(&str, &str, Effect), &Claim> = BTreeMap::new();
    for c in claims {
        let key = (c.x.as_str(), c.y.as_str(), c.effect);
        match best.get(&key) {
            Some(old) if !outranks(c, old) => {}
            _ => {
                best.insert(key, c);
            }
        }
    }
    let mut edges: BTreeMap<Effect, Vec<Edge>> = BTreeMap::new();
    for ((from, to, effect), c) in best {
        if !c.value {
            continue;
        }
        edges.entry(effect).or_default().push(Edge {
            from: from.to_string(),
            to: to.to_string(),
            relation: c.relation.clone(),
            reltype: c.type_id.clone(),
            kind: EdgeKind::Direct,
            transitive: c.transitive,
        });
    }
    for list in edges.values_mut() {
        sort::by(list, |a, b| (&a.to, &a.from, &a.relation).cmp(&(&b.to, &b.from, &b.relation)));
    }
    edges
}

/// §5.3 step 4's tie-break: priority descending, then (type id, row id) ascending.
fn outranks(a: &Claim, b: &Claim) -> bool {
    if a.priority != b.priority {
        return a.priority > b.priority;
    }
    if a.type_id != b.type_id {
        return a.type_id < b.type_id;
    }
    a.relation < b.relation
}

const DIRECT_EFFECTS: [Effect; 7] =
    [Effect::See, Effect::SeeMessages, Effect::Act, Effect::Side, Effect::Shown, Effect::Listed, Effect::Posts];

struct Claim {
    x: String,
    y: String,
    effect: Effect,
    value: bool,
    relation: String,
    type_id: String,
    priority: i32,
    transitive: bool,
}

fn claim(out: &mut Vec<Claim>, row: &Row, effect: Effect, x: &str, y: &str, value: Option<bool>) {
    if let Some(value) = value {
        out.push(Claim {
            x: x.to_string(),
            y: y.to_string(),
            effect,
            value,
            relation: row.id.clone(),
            type_id: row.type_id.clone(),
            priority: row.priority,
            transitive: row.transitive,
        });
    }
}

/// §5.3 step 1: live rows, with the `member_subsystem:` pref folded in as the fallback of the
/// stable legacy link (§5.6, §3.6). Rows of unknown or deleted types are inactive.
fn live_rows<const FULL_GRAPH: bool>(cfg: &Config, at: i64) -> Vec<Row> {
    let links = containment_links(cfg);
    let by_member: BTreeMap<&str, &Link> = sort::map(links.iter().map(|l| (l.member.as_str(), l)));
    let mut out: Vec<Row> = Vec::new();
    let mut acting_by_type = BTreeMap::new();
    let mut relations: Vec<&Relation> = cfg.relations.iter().collect();
    sort::by(&mut relations, |a, b| a.id.cmp(&b.id));
    for r in relations {
        let Some(ty) = cfg.types.get(&r.type_id).filter(|t| !t.deleted) else { continue };
        let mut r = std::borrow::Cow::Borrowed(r);
        // Where the pref is newer than this row's own link controls it replaces this row's `to`
        // group: the row is the materialized fallback of that pref (§3.6). The pref's write is also
        // newer than an older tombstone, so it restores the link the tombstone took away.
        if let Some(link) = member_of(&r).and_then(|m| by_member.get(m))
            && link.replaces.as_deref() == Some(r.id.as_str())
        {
            match &link.group {
                Some(group) => {
                    let r = r.to_mut();
                    replace_group(r, group);
                    r.deleted = false;
                }
                None => continue, // an unlink: no link while the pref says so
            }
        }
        if r.deleted || !in_force(&r, at) {
            continue;
        }
        // §5.3 step 1: a row is live only when its condition is true. I1 cannot evaluate §9.2's
        // grammar, and an unevaluated condition is not true: the row is inactive until I4 (§9.4).
        // certain is not read: D-261 makes an uncertain row act exactly like a certain one.
        if r.condition.is_some() {
            continue;
        }
        // §5.3 step 1: a member end reading as nobody makes the row inactive, and a row whose
        // ends, after lineage, name fewer than two distinct keys is degenerate — inactive, and
        // it claims nothing in step 2.
        let distinct = if cfg.lineage.remaps.is_empty() {
            r.ends.first().is_some_and(|a| r.ends[1..].iter().any(|b| a.kind != b.kind || a.id != b.id))
        } else {
            let end_key_list = end_keys(cfg, &r.ends, at);
            if end_key_list.iter().any(|(kind, ids)| *kind == EndKind::Member && ids.is_empty()) {
                false
            } else {
                let mut keys =
                    end_key_list.iter().flat_map(|(kind, ids)| ids.iter().map(move |id| (*kind, id.as_str())));
                keys.next().is_some_and(|first| keys.any(|key| key != first))
            }
        };
        if !distinct {
            continue;
        }
        let acting = *acting_by_type.entry(ty.id.as_str()).or_insert_with(|| super::acting(ty, &cfg.account_id));
        let effects = if !(cfg!(test) && FULL_GRAPH) && acting == super::Acting::Display {
            Effects { one_shown: r.effects.merged_one_shown(&ty.effects), ..Effects::default() }
        } else {
            r.effects.merged_over(&ty.effects)
        };
        out.push(Row {
            id: r.id.clone(),
            type_id: r.type_id.clone(),
            ends: r.ends.clone(),
            effects,
            priority: r.priority.unwrap_or(ty.priority),
            exclusive: ty.exclusive,
            symmetric: ty.is_symmetric,
            directional: ty.directional,
            transitive: ty.transitive,
            order: row_order(&r),
        });
    }
    // A pref with no row of its own is the legacy link of the shipped Contains type: its id is the
    // one §3.6's migration writes, and the account's own type row supplies the values when it has
    // one (a template is an ordinary editable type, §5.1). §3.6 writes that type only "if absent",
    // so a type row the account deleted is not replaced: deleting the Contains type takes
    // containment away from its rows and its pref alike, which is the narrow answer.
    let contains_type = super::contains_type_id(&cfg.account_id);
    let contains = match cfg.types.get(&contains_type) {
        Some(ty) if ty.deleted => None,
        Some(ty) => Some(ty.clone()),
        None => Some(RelType::contains()),
    };
    if let Some(mut contains) = contains {
        contains.id = contains_type;
        for link in links.iter().filter(|l| l.from_pref_only) {
            let Some(group) = &link.group else { continue };
            if !cfg.lineage.remaps.is_empty()
                && lineage::resolve(&cfg.lineage, &link.member, 0, at, Reading::Current).ids.is_empty()
            {
                continue;
            }
            out.push(Row {
                id: link.relation.clone(),
                type_id: contains.id.clone(),
                ends: vec![
                    End { role: EndRole::From, kind: EndKind::Member, id: link.member.clone() },
                    End { role: EndRole::To, kind: EndKind::Group, id: group.clone() },
                ],
                effects: contains.effects.clone(),
                priority: contains.priority,
                exclusive: contains.exclusive,
                symmetric: contains.is_symmetric,
                directional: contains.directional,
                transitive: contains.transitive,
                order: (true, 0, link.clock, link.relation.clone()),
            });
        }
    }
    out
}

/// One row stage 3 keeps at `at` (§5.3 steps 1–2: pref links folded in, conditions, lineage and
/// exclusivity applied), with its ends expanded (step 3). What the remap preview compares before
/// and after a remap (§4.6); it reads the same rows the resolver does, never its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowView {
    pub id: String,
    pub type_id: String,
    pub ends: Vec<End>,
    pub expanded: Vec<(EndRole, Vec<String>)>,
}

/// §5.3 steps 1–3 as rows: the rows kept, sorted by id, and the ids exclusivity set aside.
pub fn row_views(cfg: &Config, at: i64) -> (Vec<RowView>, Vec<String>) {
    let (rows, aside) = eligible::<false>(cfg, at);
    let views = rows
        .iter()
        .map(|row| RowView {
            id: row.id.clone(),
            type_id: row.type_id.clone(),
            ends: row.ends.clone(),
            expanded: expand_ends(cfg, row, at),
        })
        .collect();
    (views, aside)
}

/// The member a row's `from` end names, when it has one.
fn member_of(r: &Relation) -> Option<&str> {
    r.ends.iter().find(|e| e.role == EndRole::From && e.kind == EndKind::Member).map(|e| e.id.as_str())
}

fn replace_group(r: &mut Relation, group: &str) {
    for e in &mut r.ends {
        if e.role == EndRole::To && e.kind == EndKind::Group {
            e.id = group.to_string();
        }
    }
}

fn in_force(r: &Relation, at: i64) -> bool {
    r.since_at.is_none_or(|s| s <= at) && r.until_at.is_none_or(|u| at < u)
}

/// §3.6's link order: the greatest clock wins, and an equal clock is decided by the **smaller** op
/// id, a control without one losing to a control that has one.
fn link_after(a: (Hlc, Option<&str>), b: (Hlc, Option<&str>)) -> bool {
    match a.0.cmp(&b.0) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (a.1.filter(|op| !op.is_empty()), b.1.filter(|op| !op.is_empty())) {
            (Some(x), Some(y)) => x < y,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => false,
        },
    }
}

/// One member's containment link after the pref bridge.
struct Link {
    member: String,
    group: Option<String>,
    /// The pref's winning clock: a pref-sourced row has no creation of its own, so this is its
    /// exclusivity visit clock (§5.3 step 2).
    clock: Hlc,
    /// The relation id a pref-sourced link reports (§1.5): there is no row yet.
    relation: String,
    /// The pref won and no row exists, so the shipped template supplies the effects.
    from_pref_only: bool,
    /// The row the pref replaced, by id: a pref write applies to that row only.
    replaces: Option<String>,
}

/// §3.6: among the legacy row's own link controls (`ends`, delete, restore) and a pref write, the
/// greatest clock wins; a pref-sourced row carries no link clock of its own, so the pref decides
/// it. An equal clock is decided by the smaller op id ([`link_after`]).
///
/// The row at the stable legacy id competes with the pref **whatever its ends are**: a row that lost
/// its `to` group (or its ends entirely) is still the account's link control, so a winning row
/// without a usable group end means no link, and the older pref does not come back.
///
/// Today's `with_parts` only expands a group whose kind is `subsystem` and that is not deleted, so
/// a pref naming any other group is no link at all; an explicit row expands whatever live group
/// its `to` end names (§5.3 step 3).
fn containment_links(cfg: &Config) -> Vec<Link> {
    if cfg.prefs.member_subsystem.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    // Only the stable legacy link competes with the pref (§3.6): an additional row of any type is
    // an ordinary row, even a member to group row of the Contains type at another id.
    let by_id: BTreeMap<&str, &Relation> = sort::map(cfg.relations.iter().map(|r| (r.id.as_str(), r)));
    let legacy = |member: &str| -> Option<&Relation> {
        by_id.get(super::legacy_contains_id(&cfg.account_id, member).as_str()).copied()
    };
    let pref_group = |value: &Option<String>| -> Option<String> {
        value
            .as_ref()
            .filter(|g| cfg.groups.get(*g).is_some_and(|group| group.kind == GroupKind::Subsystem && !group.deleted))
            .cloned()
    };
    // Every member the bridge could speak for: those with a pref write, and those whose stable
    // legacy row exists (even one whose ends no longer name it — it is inactive as a row, but it is
    // still the later link control).
    let mut members: BTreeSet<String> = sort::set(cfg.prefs.member_subsystem.keys().cloned());
    for r in &cfg.relations {
        if let Some(m) = member_of(r)
            && r.id == super::legacy_contains_id(&cfg.account_id, m)
        {
            members.insert(m.to_string());
        }
    }
    for member in &members {
        let row = legacy(member);
        let relation = super::legacy_contains_id(&cfg.account_id, member);
        let Some((value, clock, op)) = cfg.prefs.member_subsystem.get(member) else { continue };
        let wins = match row {
            Some(row) => {
                link_after((*clock, Some(op.as_str())), (row.link_clock.unwrap_or_default(), row.link_op.as_deref()))
            }
            None => true,
        };
        if !wins {
            continue;
        }
        let group = pref_group(value);
        if row.is_none() && group.is_none() {
            continue;
        }
        out.push(Link {
            member: member.clone(),
            group,
            relation,
            clock: *clock,
            from_pref_only: row.is_none(),
            replaces: row.map(|r| r.id.clone()),
        });
    }
    sort::by(&mut out, |a, b| a.member.cmp(&b.member));
    out
}

/// §5.3 step 2: reciprocal units (on unexpanded keys) are formed and validated before greedy
/// exclusivity claims endpoints. An exclusive type's unexpanded endpoints in a claimed role are
/// claimed by at most one live row (or one complete reciprocal unit, visited at its first row's
/// position). Contains claims its `from` only (D-521): one group per subsystem member, while any
/// number of members may contain one group. Groups claim their own keys, never their parts, so
/// adding or removing a group member never changes which row holds an endpoint.
fn exclusivity(cfg: &Config, at: i64, rows: Vec<Row>) -> (Vec<Row>, Vec<String>) {
    let mut by_type: BTreeMap<String, Vec<Row>> = BTreeMap::new();
    for row in rows {
        by_type.entry(row.type_id.clone()).or_default().push(row);
    }
    let mut keep = Vec::new();
    let mut aside = Vec::new();
    for (type_id, mut type_rows) in by_type {
        let is_reciprocal = cfg.types.get(&type_id).is_some_and(|t| t.reciprocal);
        let is_exclusive = type_rows.first().is_some_and(|r| r.exclusive.is_on());
        if is_reciprocal {
            // Group into units sharing the same unexpanded endpoint key set.
            let mut grouped: BTreeMap<Vec<UnexpandedKey>, Vec<Row>> = BTreeMap::new();
            for row in type_rows {
                grouped.entry(unexpanded_unit_key(cfg, &row, at)).or_default().push(row);
            }
            let mut complete: Vec<Vec<Row>> = Vec::new();
            for (_, mut unit) in grouped {
                if !unit_is_reciprocal(cfg, at, &unit) {
                    // Incomplete unit claims nothing and is not carried to step 3 (§5.3 step 2).
                    continue;
                }
                sort::by(&mut unit, |a, b| a.order.cmp(&b.order));
                complete.push(unit);
            }
            if is_exclusive {
                // Visit each complete reciprocal unit at its first row's position.
                sort::by(&mut complete, |a, b| a[0].order.cmp(&b[0].order));
                let mut claimed: BTreeSet<UnexpandedKey> = BTreeSet::new();
                for unit in complete {
                    let keys: Vec<UnexpandedKey> = unit.iter().flat_map(|r| r.keys(cfg, at)).collect();
                    if keys.iter().any(|k| claimed.contains(k)) {
                        aside.extend(unit.into_iter().map(|r| r.id));
                        continue;
                    }
                    claimed.extend(keys);
                    keep.extend(unit);
                }
            } else {
                for unit in complete {
                    keep.extend(unit);
                }
            }
        } else if is_exclusive {
            sort::by(&mut type_rows, |a, b| a.order.cmp(&b.order));
            let mut claimed: BTreeSet<UnexpandedKey> = BTreeSet::new();
            for row in type_rows {
                let keys = row.keys(cfg, at);
                if keys.iter().any(|k| claimed.contains(k)) {
                    aside.push(row.id);
                    continue;
                }
                claimed.extend(keys);
                keep.push(row);
            }
        } else {
            keep.extend(type_rows);
        }
    }
    sort::by(&mut keep, |a, b| a.id.cmp(&b.id));
    (keep, aside)
}

/// §5.3 step 3: expand surviving ends in stored end order, members sorted by id within each
/// group, retaining first occurrences.
///
/// A group end expands a live group's members as they read now (§4.4: a group's members are read
/// through lineage, `Current`, for every effect), active ones only (D-110). With no remap that is
/// today's `with_parts`. The stored membership is not changed: adding an heir to the group is a
/// real op the remap sheet offers, for display and handle paths. A `state` end never expands,
/// because blend-state presence is I6, so a row that only has one is inactive.
fn expand_ends(cfg: &Config, row: &Row, at: i64) -> Vec<(EndRole, Vec<String>)> {
    let mut out: Vec<(EndRole, Vec<String>)> = Vec::new();
    for end in &row.ends {
        let mut ids: Vec<String> = Vec::new();
        match end.kind {
            EndKind::Member => ids.extend(lineage::resolve(&cfg.lineage, &end.id, 0, at, Reading::Current).ids),
            EndKind::Group => {
                if let Some(group) = cfg.groups.get(&end.id).filter(|g| !g.deleted) {
                    for m in &group.members {
                        ids.extend(lineage::resolve(&cfg.lineage, m, 0, at, Reading::Current).ids);
                    }
                    ids.retain(|m| cfg.members.get(m).is_some_and(|mb| mb.active()));
                    sort::ord(&mut ids);
                }
            }
            EndKind::State => {}
        }
        // Only repeats inside one end are dropped: a member named by two ends of the row keeps
        // both roles, so the answer never depends on the order the ends are stored in.
        if ids.len() > 1 {
            let mut seen: BTreeSet<String> = BTreeSet::new();
            ids.retain(|id| seen.insert(id.clone()));
        }
        out.push((end.role, ids));
    }
    out
}

/// A row's ends as (kind, ids after lineage): the keys §5.3 steps 1–2 claim and compare.
fn end_keys(cfg: &Config, ends: &[End], at: i64) -> Vec<(EndKind, Vec<String>)> {
    ends.iter()
        .map(|e| match e.kind {
            EndKind::Member => (e.kind, lineage::resolve(&cfg.lineage, &e.id, 0, at, Reading::Current).ids),
            _ => (e.kind, vec![e.id.clone()]),
        })
        .collect()
}

/// The role groups step 3's pairs come from, in stored order without repeats.
fn roles(row: &Row, expanded: &[(EndRole, Vec<String>)]) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut froms = Vec::new();
    let mut tos = Vec::new();
    let mut peers = Vec::new();
    let all_peers = row.symmetric || !row.directional;
    for (role, ids) in expanded {
        let bucket = if all_peers {
            &mut peers
        } else {
            match role {
                EndRole::From => &mut froms,
                EndRole::To => &mut tos,
                EndRole::Peer => &mut peers,
            }
        };
        for id in ids {
            if !bucket.contains(id) {
                bucket.push(id.clone());
            }
        }
    }
    (froms, tos, peers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(from: &str, to: &str, relation: &str) -> Edge {
        Edge {
            from: from.into(),
            to: to.into(),
            relation: relation.into(),
            reltype: "t".into(),
            kind: EdgeKind::Direct,
            transitive: true,
        }
    }

    fn graph(edges: &[Edge]) -> BTreeMap<Effect, Vec<Edge>> {
        BTreeMap::from([(Effect::See, edges.to_vec())])
    }

    fn reaches(edges: &[Edge], from: &str, to: &str) -> bool {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut todo = vec![from];
        while let Some(node) = todo.pop() {
            if node == to {
                return true;
            }
            for e in edges.iter().filter(|e| e.from == node) {
                if seen.insert(e.to.as_str()) {
                    todo.push(e.to.as_str());
                }
            }
        }
        false
    }

    /// One Tarjan pass must find exactly the mutual-reachability classes. Every edge carries its
    /// own relation id here, so a class of two or more is also a cycle through two relations and
    /// survives the §1.6 filter.
    #[test]
    fn the_sccs_are_the_mutual_reachability_classes() {
        let nodes = ["a", "b", "c", "d", "e"];
        let mut seed = 7u64;
        let mut rand = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for _ in 0..300 {
            let count = 2 + rand(4) as usize;
            let edges: Vec<Edge> = (0..rand(9))
                .map(|i| edge(nodes[rand(count as u64) as usize], nodes[rand(count as u64) as usize], &format!("r{i}")))
                .collect();
            let mut expected: Vec<Vec<String>> = Vec::new();
            for node in &nodes[..count] {
                if expected.iter().any(|c| c.iter().any(|m| m == node)) {
                    continue;
                }
                let mut component: Vec<String> = nodes[..count]
                    .iter()
                    .filter(|other| reaches(&edges, node, other) && reaches(&edges, other, node))
                    .map(|o| (*o).to_string())
                    .collect();
                component.sort();
                component.dedup();
                if component.len() > 1 {
                    expected.push(component);
                }
            }
            expected.sort();
            let mut got = strongly_connected(&edges);
            got.sort();
            assert_eq!(got, expected, "edges {edges:?}");
        }
    }

    /// A dense symmetric group must not starve the search: 15 members joined both ways by one
    /// relation (210 edges) is not a cycle itself, and a three-relation cycle hanging off it in the
    /// same component is still reported.
    #[test]
    fn a_dense_symmetric_group_does_not_hide_a_real_cycle() {
        let mut dense: Vec<Edge> = Vec::new();
        for i in 0..15 {
            for j in 0..15 {
                if i != j {
                    dense.push(edge(&format!("m{i:02}"), &format!("m{j:02}"), "dense"));
                }
            }
        }
        assert!(closed_cycles(&graph(&dense), &BTreeMap::new()).is_empty(), "one relation, no cycle");
        let mut with_cycle = dense.clone();
        // m00 <-> a, and the triangle a -> b -> c -> a through three relations
        with_cycle.push(edge("m00", "a", "dense"));
        with_cycle.push(edge("a", "m00", "dense"));
        with_cycle.push(edge("a", "b", "r1"));
        with_cycle.push(edge("b", "c", "r2"));
        with_cycle.push(edge("c", "a", "r3"));
        let reported = closed_cycles(&graph(&with_cycle), &BTreeMap::new());
        assert_eq!(reported.len(), 1, "the component is one closed cycle: {reported:?}");
        for member in ["a", "b", "c", "m00", "m14"] {
            assert!(reported[0].iter().any(|m| m == member), "{member} is in the component: {reported:?}");
        }
    }

    /// §1.6: a cycle is reported only when a simple directed cycle turns through more than one
    /// relation. Going out and back along one relation is not a cycle (§12.2's Sol-Luna-Lune).
    #[test]
    fn a_closed_cycle_turns_through_more_than_one_relation() {
        let chain = vec![
            edge("sol", "luna", "r1"),
            edge("luna", "sol", "r1"),
            edge("luna", "lune", "r2"),
            edge("lune", "luna", "r2"),
        ];
        assert!(closed_cycles(&graph(&chain), &BTreeMap::new()).is_empty(), "two adjacent symmetric rows");
        let triangle = vec![edge("a", "b", "r1"), edge("b", "c", "r2"), edge("c", "a", "r3")];
        assert_eq!(
            closed_cycles(&graph(&triangle), &BTreeMap::new()),
            vec![vec!["a".to_string(), "b".to_string(), "c".to_string()]]
        );
        let pair = vec![edge("a", "b", "r1"), edge("b", "a", "r2")];
        assert_eq!(closed_cycles(&graph(&pair), &BTreeMap::new()), vec![vec!["a".to_string(), "b".to_string()]]);
        let repeated = vec![edge("a", "b", "r1"), edge("b", "a", "r2"), edge("a", "b", "r3"), edge("b", "a", "r4")];
        assert_eq!(closed_cycles(&graph(&repeated), &BTreeMap::new()).len(), 1, "reported once");
    }
}
