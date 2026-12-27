//! Stage 3: expansion — rows to edges, then the pools every surface reads (§5.3, §1.6).
//!
//! I1 applies **containment**: the `Contains` type's rows (`from`: the subsystem member, `to`: its
//! group) and, where a link has not been migrated, the `member_subsystem:` pref (§5.6, §3.6). The
//! steps below are §5.3's steps 1–5 written over rows of any type, because that is what the
//! document specifies. General effects, reciprocal units and `one_shown` share this engine;
//! R2b supplies row eligibility through `identity::condition`. State ends wait for I6.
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

/// An id in an [`Edge`]: one shared allocation per member, row or type per resolve, cloned by
/// count instead of copied, because a 500-member account's stage 3 holds thousands of edges
/// (IDENTITY_STEP2 §3 performance gates, R2a1 r2). It reads, compares, orders and serializes
/// exactly like the string it holds.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EdgeId(std::sync::Arc<str>);

impl EdgeId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::ops::Deref for EdgeId {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for EdgeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&*self.0, f)
    }
}

impl std::fmt::Display for EdgeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for EdgeId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl From<&str> for EdgeId {
    fn from(s: &str) -> Self {
        EdgeId(s.into())
    }
}

impl From<String> for EdgeId {
    fn from(s: String) -> Self {
        EdgeId(s.into())
    }
}

impl PartialEq<str> for EdgeId {
    fn eq(&self, other: &str) -> bool {
        *self.0 == *other
    }
}

impl PartialEq<&str> for EdgeId {
    fn eq(&self, other: &&str) -> bool {
        *self.0 == **other
    }
}

impl PartialEq<String> for EdgeId {
    fn eq(&self, other: &String) -> bool {
        *self.0 == **other
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Edge {
    pub from: EdgeId,
    pub to: EdgeId,
    pub relation: EdgeId,
    /// The type id of the row that decided this pair, for [`Reason::Edge`] (§1.5). Stage 4 sees
    /// only `Counted`, so the type travels with the edge.
    pub reltype: EdgeId,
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
    /// Dual display groups from the same `display_rules` pass as `hidden_lists`/`hidden_fronts`
    /// (R2r `identityResolve`). Presentation only and skipped from serialization so `Counted`'s
    /// fixture/JSON shape stays byte-identical.
    #[serde(skip)]
    pub dual_groups: Vec<DualGroup>,
}

/// Stage 3 (§1.3). I1 never iterates, so the result is always `Settled` with 0 rounds; a
/// containment cycle is monotone and reported as a closed cycle, never as an error (§1.6, §5.6).
pub fn counted(cfg: &Config, fronts: &Fronts, at: i64) -> Settle<Counted> {
    counted_for::<false>(cfg, fronts, at)
}

// The pre-D-521 conformance suite exercises the full graph engine, including
// effects that are dormant in step 1. Only its unit-test runner instantiates true.
pub(super) fn counted_for<const FULL_GRAPH: bool>(cfg: &Config, fronts: &Fronts, at: i64) -> Settle<Counted> {
    let conditions = condition_key(cfg, fronts, at);
    counted_from(cfg, fronts, at, derive::<FULL_GRAPH>(cfg, at, &conditions))
}

/// Stage 3 reusing `cache`'s config-derived half when it is still good for `cfg` at `at`
/// ([`GraphCache`]); the answer is the one [`counted`] gives.
pub fn counted_reusing(
    cfg: &Config,
    fronts: &Fronts,
    at: i64,
    revision: &str,
    cache: &mut GraphCache,
) -> Settle<Counted> {
    counted_from(cfg, fronts, at, cache.derived(cfg, fronts, at, revision))
}

/// The graph derived from config, release, time and row-condition truth: the
/// eligible rows' `one_shown` rules, resolved edges and closed cycles. A presence
/// switch can reuse it when it leaves that truth vector unchanged.
#[derive(Clone)]
struct Derived {
    exclusive_set_aside: Vec<String>,
    rules: Vec<DisplayRule>,
    graph: Graph,
}

fn derive<const FULL_GRAPH: bool>(cfg: &Config, at: i64, conditions: &[bool]) -> Derived {
    let (rows, exclusive_set_aside) = eligible::<FULL_GRAPH>(cfg, at, conditions);
    let rules = display_rules(cfg, at, &rows);
    let graph = edges(cfg, at, &rows);
    Derived { exclusive_set_aside, rules, graph }
}

/// Stage 3's config-derived half (the eligible rows' display rules, the edge graphs and their
/// closed cycles), kept by the caller between resolves of one account so a presence-only resolve
/// does not rebuild it (R2a1 r3, IDENTITY_STEP2 §3 performance gates).
///
/// It is reused only while everything it was built from is unchanged: the caller's config
/// `revision` (which must change whenever any `Config` field does, as `identity_cache`'s
/// `config_seq`/`config_op_id` do on the server), the release's enabled capabilities
/// ([`Config::enabled_caps`]: `acting()` reads them), and the time window [`super::timed_bounds`]
/// gives (no timed row, condition, remap or composition boundary inside it), and the current
/// condition truth vector. A value the caller owns:
/// no global state, so `chorus-core` stays pure.
#[derive(Clone, Default)]
pub struct GraphCache {
    entry: Option<std::sync::Arc<GraphEntry>>,
    reused: bool,
}

struct GraphEntry {
    revision: String,
    caps: Vec<&'static str>,
    valid_from: i64,
    valid_until: i64,
    conditions: Vec<bool>,
    derived: Derived,
}

impl GraphCache {
    /// [`preview_scopes`] of the graph this cache holds, for the preview's slow reference.
    #[cfg(test)]
    pub(super) fn preview_scopes(&self) -> PairScopes {
        self.entry.as_ref().map(|e| preview_scopes(&e.derived.rules)).unwrap_or_default()
    }

    /// Whether the last resolve through this cache reused its graph.
    pub fn reused(&self) -> bool {
        self.reused
    }

    fn derived(&mut self, cfg: &Config, fronts: &Fronts, at: i64, revision: &str) -> Derived {
        let caps = cfg.enabled_caps();
        let conditions = condition_key(cfg, fronts, at);
        if let Some(e) = &self.entry
            && e.revision == revision
            && e.caps == caps
            && e.valid_from <= at
            && at < e.valid_until
            && conditions == e.conditions
        {
            self.reused = true;
            return e.derived.clone();
        }
        let derived = derive::<false>(cfg, at, &conditions);
        let (valid_from, valid_until) = super::timed_bounds(cfg, at);
        self.entry = Some(std::sync::Arc::new(GraphEntry {
            revision: revision.to_string(),
            caps: caps.to_vec(),
            valid_from,
            valid_until,
            conditions,
            derived: derived.clone(),
        }));
        self.reused = false;
        derived
    }
}

pub(super) type PairScopes = BTreeMap<(String, String), Vec<super::ShowScope>>;

/// Priority-ordered display pairs for a hypothetical joint presence.
/// Do not assume a friend can see either end.
fn preview_scopes(rules: &[DisplayRule]) -> PairScopes {
    let mut pairs = BTreeMap::new();
    for r in rules {
        for (i, a) in r.group.members.iter().enumerate() {
            for b in &r.group.members[i + 1..] {
                if r.compete(a, b) {
                    pairs.entry((a.min(b).clone(), a.max(b).clone())).or_insert_with(|| match &r.effect {
                        super::OneShown::In(s) => s.clone(),
                        super::OneShown::Off => vec![],
                    });
                }
            }
        }
    }
    pairs
}

/// The rows that act at one moment (§5.3 steps 1–2), before anything is built from them. Together
/// with the config they are all the graph depends on, so a caller that tries many moments (the
/// effect-change preview, D-545) builds one graph per distinct [`ActingRows::key`].
pub(super) struct ActingRows<'a>(Vec<Row<'a>>);

impl<'a> ActingRows<'a> {
    /// `conditions` is [`super::condition::eligibility`]'s answer for `cfg`.
    pub(super) fn of(cfg: &'a Config, at: i64, conditions: &[bool]) -> Self {
        ActingRows(eligible::<false>(cfg, at, conditions).0)
    }

    pub(super) fn none() -> Self {
        ActingRows(Vec::new())
    }

    /// Equal for two moments of one config exactly when the same rows act. The graph is then the
    /// same too, as long as no lineage remap starts or ends between the two.
    pub(super) fn key(&self) -> Vec<usize> {
        self.0.iter().map(|row| row.source).collect()
    }

    /// The rows' `(id, type id)`.
    pub(super) fn ids(&self) -> impl Iterator<Item = (String, String)> + '_ {
        self.0.iter().map(|r| (r.id.to_string(), r.type_id.to_string()))
    }

    /// Stage 3 of these rows with nobody recorded anywhere: every edge, class and display pair,
    /// and empty pools. Only what reads the graph alone may ask it.
    pub(super) fn graph(&self, cfg: &Config, at: i64) -> (Counted, PairScopes) {
        let rules = display_rules(cfg, at, &self.0);
        let scopes = preview_scopes(&rules);
        let derived = Derived { exclusive_set_aside: Vec::new(), rules, graph: edges(cfg, at, &self.0) };
        let nobody = Fronts {
            fronts: BTreeMap::new(),
            access: BTreeMap::new(),
            fronting_layers: Vec::new(),
            authorship_layers_unset: BTreeSet::new(),
        };
        let (Settle::Settled { value, .. } | Settle::Unsettled { value, .. }) = counted_from(cfg, &nobody, at, derived);
        (value, scopes)
    }
}

fn condition_key(cfg: &Config, fronts: &Fronts, at: i64) -> Vec<bool> {
    if cfg.relations.is_empty() {
        return Vec::new();
    }
    let recorded = super::condition::recorded(&fronts.fronts);
    super::condition::eligibility(cfg, &recorded, at)
}

fn counted_from(cfg: &Config, fronts: &Fronts, at: i64, derived: Derived) -> Settle<Counted> {
    let Derived { exclusive_set_aside, rules, graph } = derived;
    let active: Vec<_> =
        fronts.fronts.iter().filter(|(_, f)| !f.deleted).map(|(id, f)| (id.as_str(), f.effective.as_slice())).collect();
    let hidden = display_apply(cfg, &active, at, &rules);
    let dual_groups = dual_groups_of(rules);
    let Graph { effects: edges, present: present_edges, inseparable, closed } = graph;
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
            let seeded = seeds(cfg, at, entries, front_id);
            let pool = match present_edges.get(purpose).map(Vec::as_slice) {
                Some(list) if !list.is_empty() && !seeded.is_empty() => {
                    reach_against_sorted(&seeded, Effect::Present, list)
                }
                _ => seeded,
            };
            pools.insert(purpose.to_string(), pool);
        }
        present.insert(front_id.clone(), pools);
    }
    // Body is the account's own front: a caller reading its pools always finds the five, even on
    // an account whose front system has no Body entry at all.
    present.entry(body.to_string()).or_insert_with(|| sort::map(PURPOSES.iter().map(|p| (p.to_string(), Vec::new()))));
    let shown = match edges.get(&Effect::Shown).map(Vec::as_slice) {
        Some(list) if !list.is_empty() && !here.is_empty() => reach_against_sorted(&here, Effect::Shown, list),
        _ => here.clone(),
    };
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
            dual_groups,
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
    let all = || edges.values().chain(present.values()).flat_map(|l| l.iter());
    // Intern member and relation ids once in sorted `Vec`s.
    let mut names: Vec<&str> = all().flat_map(|e| [e.from.as_str(), e.to.as_str()]).collect();
    names.sort_unstable();
    names.dedup();
    let mut relations: Vec<&str> = all().map(|e| e.relation.as_str()).collect();
    relations.sort_unstable();
    relations.dedup();
    let at = |list: &[&str], id: &str| list.binary_search(&id).unwrap() as u32;
    let lists: Vec<Vec<(u32, u32, u32)>> = edges
        .values()
        .chain(present.values())
        .map(|l| l.iter().map(|e| (at(&names, &e.from), at(&names, &e.to), at(&relations, &e.relation))).collect())
        .collect();
    cycles_of(names.len(), &lists, |i| names[i].to_string())
}

/// Tarjan over each graph of `(from, to, relation)` indices below `n`; each strongly connected
/// component with a cycle through two relations, as its sorted ids, once, in a stable order.
///
/// Only graphs with at least two distinct relations can hold one (a single-relation graph cannot
/// have a cycle through two relations), and each topology runs once, so effects that share one
/// edge set (e.g. Dual's 7 direct + 5 present effects) run Tarjan once.
fn cycles_of(n: usize, lists: &[Vec<(u32, u32, u32)>], name: impl Fn(usize) -> String) -> Vec<Vec<String>> {
    let mut graphs: Vec<&[(u32, u32, u32)]> = Vec::new();
    for list in lists.iter().map(Vec::as_slice) {
        if list.len() < 2 || list.iter().all(|e| e.2 == list[0].2) || graphs.contains(&list) {
            continue;
        }
        graphs.push(list);
    }
    if graphs.is_empty() {
        return Vec::new();
    }
    let mut adjacency: Vec<Vec<(usize, u32)>> = vec![Vec::new(); n];
    let mut touched: Vec<usize> = Vec::new();
    let mut index: Vec<usize> = vec![usize::MAX; n];
    let mut low: Vec<usize> = vec![0; n];
    let mut on_stack: Vec<bool> = vec![false; n];
    let mut in_comp: Vec<u32> = vec![0; n];
    let mut seen: Vec<u32> = vec![0; n];
    let mut comp_gen: u32 = 0;
    let mut seen_gen: u32 = 0;
    let mut stack: Vec<usize> = Vec::new();
    let mut work: Vec<(usize, usize)> = Vec::new();
    let mut component: Vec<usize> = Vec::new();
    let mut todo: Vec<usize> = Vec::new();
    let mut cycles: BTreeSet<Vec<String>> = BTreeSet::new();

    for list in graphs {
        touched.clear();
        for &(u, v, rel) in list {
            let (u, v) = (u as usize, v as usize);
            if adjacency[u].is_empty() {
                touched.push(u);
            }
            adjacency[u].push((v, rel));
        }
        let mut counter = 0usize;
        for &start in &touched {
            if index[start] != usize::MAX {
                continue;
            }
            work.push((start, 0));
            while let Some((node, child)) = work.pop() {
                if child == 0 {
                    index[node] = counter;
                    low[node] = counter;
                    counter += 1;
                    stack.push(node);
                    on_stack[node] = true;
                }
                if let Some(&(next, _)) = adjacency[node].get(child) {
                    work.push((node, child + 1));
                    if index[next] == usize::MAX {
                        work.push((next, 0));
                    } else if on_stack[next] {
                        low[node] = low[node].min(index[next]);
                    }
                } else {
                    if low[node] == index[node] {
                        component.clear();
                        while let Some(top) = stack.pop() {
                            on_stack[top] = false;
                            component.push(top);
                            if top == node {
                                break;
                            }
                        }
                        if component.len() > 1 {
                            comp_gen = comp_gen.wrapping_add(1);
                            if has_cycle_through_two_relations(
                                &adjacency,
                                &component,
                                &mut in_comp,
                                comp_gen,
                                &mut seen,
                                &mut seen_gen,
                                &mut todo,
                            ) {
                                let mut owned: Vec<String> = component.iter().map(|&i| name(i)).collect();
                                sort::ord(&mut owned);
                                cycles.insert(owned);
                            }
                        }
                    }
                    if let Some(&(parent, _)) = work.last() {
                        low[parent] = low[parent].min(low[node]);
                    }
                }
            }
        }
        for &u in &touched {
            adjacency[u].clear();
        }
        index.fill(usize::MAX);
    }
    cycles.into_iter().collect()
}

/// The strongly connected components of `edges` with more than one member, each sorted.
#[cfg(test)]
fn strongly_connected(edges: &[Edge]) -> Vec<Vec<String>> {
    closed_cycles(&BTreeMap::from([(Effect::See, edges.to_vec())]), &BTreeMap::new())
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
fn has_cycle_through_two_relations(
    adjacency: &[Vec<(usize, u32)>],
    component: &[usize],
    in_comp: &mut [u32],
    stamp: u32,
    seen: &mut [u32],
    seen_stamp: &mut u32,
    todo: &mut Vec<usize>,
) -> bool {
    for &u in component {
        in_comp[u] = stamp;
    }
    let mut first_rel: Option<u32> = None;
    let mut multi_rel = false;
    let mut inside_count = 0usize;
    for &u in component {
        for &(v, rel) in &adjacency[u] {
            if in_comp[v] == stamp {
                inside_count += 1;
                match first_rel {
                    None => first_rel = Some(rel),
                    Some(r) if r != rel => multi_rel = true,
                    _ => {}
                }
            }
        }
    }
    if !multi_rel || inside_count < 2 {
        return false;
    }
    for &u in component {
        for &(v, start_rel) in &adjacency[u] {
            if in_comp[v] != stamp || u == v {
                continue;
            }
            *seen_stamp = seen_stamp.wrapping_add(1);
            let s = *seen_stamp;
            seen[v] = s;
            todo.clear();
            todo.push(v);
            while let Some(node) = todo.pop() {
                if node == u {
                    return true;
                }
                for &(next, rel) in &adjacency[node] {
                    if in_comp[next] != stamp || rel == start_rel {
                        continue; // the cycle must turn through another relation
                    }
                    if seen[next] != s {
                        seen[next] = s;
                        todo.push(next);
                    }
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
fn index_edges<'a>(edges: &'a [Edge], walk: Walk) -> BTreeMap<&'a str, Vec<&'a Edge>> {
    let mut next: BTreeMap<&'a str, Vec<&'a Edge>> = BTreeMap::new();
    for e in edges {
        let key = match walk {
            Walk::Against => e.to.as_str(),
            Walk::With => e.from.as_str(),
        };
        next.entry(key).or_default().push(e);
    }
    next
}

/// Zero-allocation slice lookup on `edges` sorted by `to` (`Counted.edges` / `present_edges`).
fn edges_to<'a>(edges: &'a [Edge], node: &str) -> &'a [Edge] {
    let start = edges.partition_point(|e| e.to.as_str() < node);
    let rest = &edges[start..];
    let len = rest.partition_point(|e| e.to.as_str() == node);
    &rest[..len]
}

fn reach_against_sorted(seeds: &Pool, effect: Effect, edges: &[Edge]) -> Pool {
    let mut out: Pool = seeds.to_vec();
    let mut in_pool: BTreeSet<&str> = seeds.iter().map(|e| e.member.as_str()).collect();
    let mut seen: BTreeSet<(&str, bool)> = seeds.iter().map(|e| (e.member.as_str(), false)).collect();
    let mut queue: std::collections::VecDeque<(&str, bool, Vec<Reason>)> =
        seeds.iter().map(|e| (e.member.as_str(), false, e.why.clone())).collect();
    while let Some((node, used, why)) = queue.pop_front() {
        for e in edges_to(edges, node) {
            if used && !e.transitive {
                continue;
            }
            let reached = used || !e.transitive;
            let member = e.from.as_str();
            if !seen.insert((member, reached)) {
                continue;
            }
            let reason = Reason::Edge {
                relation: e.relation.to_string(),
                reltype: e.reltype.to_string(),
                effect,
                from: e.from.to_string(),
                to: e.to.to_string(),
            };
            let mut chain = Vec::with_capacity(why.len() + 1);
            chain.push(reason);
            chain.extend(why.iter().cloned());
            if in_pool.insert(member) {
                out.push(Entry { member: member.to_string(), layers: Vec::new(), primary: false, why: chain.clone() });
            }
            queue.push_back((member, reached, chain));
        }
    }
    out
}

pub fn reach(seeds: &Pool, effect: Effect, edges: &[Edge], walk: Walk) -> Pool {
    if seeds.is_empty() || edges.is_empty() {
        return seeds.to_vec();
    }
    if matches!(walk, Walk::Against) && edges.windows(2).all(|w| w[0].to <= w[1].to) {
        return reach_against_sorted(seeds, effect, edges);
    }
    let next = index_edges(edges, walk);
    reach_indexed(seeds, effect, &next, walk)
}

fn reach_indexed(seeds: &Pool, effect: Effect, next: &BTreeMap<&str, Vec<&Edge>>, walk: Walk) -> Pool {
    let mut out: Pool = seeds.to_vec();
    let mut in_pool: BTreeSet<&str> = seeds.iter().map(|e| e.member.as_str()).collect();
    // A member can be reached without and with its one non-transitive edge; both states must be
    // walked, because only the second can go no further.
    let mut seen: BTreeSet<(&str, bool)> = seeds.iter().map(|e| (e.member.as_str(), false)).collect();
    let mut queue: std::collections::VecDeque<(&str, bool, Vec<Reason>)> =
        seeds.iter().map(|e| (e.member.as_str(), false, e.why.clone())).collect();
    while let Some((node, used, why)) = queue.pop_front() {
        for e in next.get(node).map(Vec::as_slice).unwrap_or(&[]) {
            if used && !e.transitive {
                continue; // the one non-transitive edge is spent
            }
            let reached = used || !e.transitive;
            let member = match walk {
                Walk::Against => e.from.as_str(),
                Walk::With => e.to.as_str(),
            };
            if !seen.insert((member, reached)) {
                continue;
            }
            let reason = Reason::Edge {
                relation: e.relation.to_string(),
                reltype: e.reltype.to_string(),
                effect,
                from: e.from.to_string(),
                to: e.to.to_string(),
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
            if in_pool.insert(member) {
                // §1.4: an inferred entry is never primary and has no layer of its own.
                out.push(Entry { member: member.to_string(), layers: Vec::new(), primary: false, why: chain.clone() });
            }
            queue.push_back((member, reached, chain));
        }
    }
    out
}

// ─── §5.3 steps 1–4: rows to edges ───────────────────────────────────────────

/// One row, after the containment bridge, in the shape steps 2–4 need.
struct Row<'a> {
    id: std::borrow::Cow<'a, str>,
    type_id: std::borrow::Cow<'a, str>,
    ends: std::borrow::Cow<'a, [End]>,
    effects: std::borrow::Cow<'a, Effects>,
    priority: i32,
    exclusive: Exclusive,
    symmetric: bool,
    directional: bool,
    transitive: bool,
    /// Exclusivity visit order prefix (§5.3 step 2): (pending, seq, creation clock); ties by `id`.
    order: (bool, u64, Hlc),
    /// Which row of the config this is: its index in `Config.relations`, or past the end for a
    /// link only the pref holds.
    source: usize,
}

/// §5.3 step 2's visit order: accepted rows by (first accepted creation seq, row id), pending rows
/// last by (creation HLC, row id). An accepted row's clock does not take part, and a pending one
/// has no seq.
impl Row<'_> {
    fn cmp_order(&self, other: &Self) -> std::cmp::Ordering {
        self.order.cmp(&other.order).then_with(|| self.id.as_ref().cmp(other.id.as_ref()))
    }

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

fn row_order(r: &Relation) -> (bool, u64, Hlc) {
    match r.created_seq {
        Some(seq) => (false, seq, Hlc::default()),
        None => (true, 0, r.created_hlc.unwrap_or_default()),
    }
}

/// The resolved edge graphs of one account at one time.
#[derive(Clone)]
struct Graph {
    /// One edge per (effect, from, to) after priority (§5.3 step 4).
    effects: BTreeMap<Effect, Vec<Edge>>,
    /// The same per `present` purpose (§5.3 step 4 resolves it per purpose).
    present: BTreeMap<String, Vec<Edge>>,

    /// Member → its `inseparable` class (§5.3 step 5).
    inseparable: BTreeMap<String, BTreeSet<String>>,
    /// [`closed_cycles`] of `effects` and `present`.
    closed: Vec<Vec<String>>,
}

#[derive(Clone, Default, serde::Serialize, Debug, PartialEq, Eq)]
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
pub(super) fn shown(cfg: &Config, fronts: &Resolved, at: i64, conditions: &[bool]) -> Hidden {
    let rules = display_rules(cfg, at, &eligible::<false>(cfg, at, conditions).0);
    let mut hidden = display_apply(cfg, fronts, at, &rules);
    hidden.groups = dual_groups_of(rules);
    hidden
}

/// The Dual groups of `display_rules` in priority order, the one reading shared by
/// `counted_from` (R2r `dualGroups`) and [`shown`] (`Hidden.groups`).
fn dual_groups_of(rules: Vec<DisplayRule>) -> Vec<DualGroup> {
    rules.into_iter().filter(|r| r.dual).map(|r| r.group).collect()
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
            let mut current = if cfg.lineage.remaps.is_empty() {
                vec![e.subject_id.clone()]
            } else {
                lineage::resolve(&cfg.lineage, &e.subject_id, 0, at, Reading::Current).ids
            };
            current.retain(|id| cfg.members.get(id).is_some_and(|m| m.active()));
            Present { stored: &e.subject_id, primary: e.is_primary, current }
        })
        .collect()
}

/// One `one_shown` row's (or merged Dual component's) rule: config-derived, so [`GraphCache`]
/// keeps it, and applied to the fronts by [`display_apply`].
#[derive(Clone)]
struct DisplayRule {
    dual: bool,
    effect: super::OneShown,
    group: DualGroup,
    siblings: Vec<Vec<String>>,
}
impl DisplayRule {
    fn compete(&self, a: &String, b: &String) -> bool {
        !self.siblings.iter().any(|end| end.contains(a) && end.contains(b))
    }
}

/// Φ₃'s rules. Fold each connected Dual component once. A second walk in priority
/// order keeps end order stable even when the connecting row comes last.
fn display_rules(cfg: &Config, at: i64, rows: &[Row<'_>]) -> Vec<DisplayRule> {
    let dual = super::stable_id(&cfg.account_id, "reltype:dual");
    let no_remaps = cfg.lineage.remaps.is_empty();
    let mut rules = Vec::new();
    for row in rows {
        let Some(effect) = &row.effects.one_shown else { continue };
        let is_dual = row.type_id.as_ref() == dual;
        let mut group = DualGroup { rows: vec![row.id.to_string()], members: Vec::new() };
        let mut siblings = Vec::new();
        if no_remaps && row.ends.iter().all(|e| e.kind == EndKind::Member) {
            for raw_end in row.ends.iter() {
                if cfg.members.get(&raw_end.id).is_some_and(|m| m.active()) && !group.members.contains(&raw_end.id) {
                    group.members.push(raw_end.id.clone());
                }
            }
        } else {
            let expanded = expand_ends(cfg, row, at);
            // The same §5.3 rule as `edges`: the row is inactive for display too, so it hides,
            // groups and vetoes nothing; its exclusivity claims stay (R2a1 r2, Astra M1).
            if inactive_after_expansion(&expanded) {
                continue;
            }
            for (raw_end, (_, mut end)) in row.ends.iter().zip(expanded) {
                end.retain(|id| cfg.members.get(id).is_some_and(|m| m.active()));
                for id in &end {
                    if !group.members.contains(id) {
                        group.members.push(id.clone())
                    }
                }
                // D-532 / D-538: co-heirs from one expanded member end never suppress each other,
                // for every one_shown type; distinct members from a group end still compete normally.
                if raw_end.kind == EndKind::Member && end.len() > 1 {
                    siblings.push(end)
                }
            }
        }
        if group.members.len() > 1 {
            rules.push((row, DisplayRule { dual: is_dual, effect: effect.clone(), group, siblings }))
        }
    }
    sort::by(&mut rules, |(a, _), (b, _)| {
        b.priority.cmp(&a.priority).then_with(|| a.type_id.cmp(&b.type_id)).then_with(|| a.id.cmp(&b.id))
    });
    let mut rules: Vec<DisplayRule> = rules.into_iter().map(|(_, rule)| rule).collect();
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
    rules
}

/// Φ₃ over the fronts: what `rules` hide in each front and in Body's lists. `groups` is left
/// empty ([`shown`] fills it from the rules).
fn display_apply(cfg: &Config, fronts: &Resolved, at: i64, rules: &[DisplayRule]) -> Hidden {
    use super::{OneShown, ShowScope};
    let suppress = |scope: ShowScope, entries: &[Present]| {
        if scope == ShowScope::Fronts && entries.len() < 2 {
            return BTreeSet::new();
        }
        let mut hidden = BTreeSet::new();
        let mut claimed = BTreeSet::new();
        let mut ranks: BTreeMap<&str, (bool, usize)> = BTreeMap::new();
        for (i, e) in entries.iter().enumerate() {
            let r = (!e.primary, i);
            for id in &e.current {
                ranks.entry(id.as_str()).and_modify(|cur| *cur = (*cur).min(r)).or_insert(r);
            }
        }
        if scope == ShowScope::Fronts && ranks.len() < 2 {
            return BTreeSet::new();
        }
        let rank = |id: &String| ranks.get(id.as_str()).copied().unwrap_or((true, usize::MAX));
        let mut candidates: Vec<&String> = Vec::new();
        for r in rules {
            let on = matches!(&r.effect, OneShown::In(scopes) if scopes.contains(&scope));
            if scope == ShowScope::Lists && r.group.members.len() == 2 && r.siblings.is_empty() {
                let (m0, m1) = (&r.group.members[0], &r.group.members[1]);
                let (a, b) = if rank(m0) <= rank(m1) { (m0, m1) } else { (m1, m0) };
                if claimed.insert((a.min(b), a.max(b))) && on && !hidden.contains(a) {
                    hidden.insert(b.clone());
                }
                continue;
            }
            candidates.clear();
            for id in &r.group.members {
                if scope == ShowScope::Lists || rank(id).1 != usize::MAX {
                    candidates.push(id);
                }
            }
            if candidates.len() < 2 {
                continue;
            }
            sort::by_key(&mut candidates, |id| rank(id));
            for (i, &a) in candidates.iter().enumerate() {
                for &b in &candidates[i + 1..] {
                    // D-532. Only pairs across different ends compete.
                    if !r.compete(a, b) {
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
    out
}

/// §5.3 steps 1–2 for every live row at `at`: reciprocal units on unexpanded keys are formed
/// and validated before greedy exclusivity runs.
fn eligible<'a, const FULL_GRAPH: bool>(cfg: &'a Config, at: i64, conditions: &[bool]) -> (Vec<Row<'a>>, Vec<String>) {
    let rows = live_rows::<FULL_GRAPH>(cfg, at, conditions);
    exclusivity(cfg, at, rows)
}
struct ExpandedRow {
    froms: Vec<String>,
    tos: Vec<String>,
    peers: Vec<String>,
}

fn edges(cfg: &Config, at: i64, rows: &[Row<'_>]) -> Graph {
    // A `false`/`off` claim can only cancel a lower-priority `true` claim for the same effect.
    // Pre-scanning which effects have at least one `true` row lets us skip dead `false` claims
    // (such as templates' explicit `"off"` defaults) with zero semantic change.
    let mut has_true_inseparable = false;
    let mut has_true_direct = [false; 7];
    let mut has_true_present = [false; 5];
    let dir_any_true = |d: &Directed| d.forward == Some(true) || d.back == Some(true);
    for row in rows {
        if row.effects.inseparable == Some(true) {
            has_true_inseparable = true;
        }
        for (i, &effect) in DIRECT_EFFECTS.iter().enumerate() {
            if !has_true_direct[i] && row.effects.of(effect).is_some_and(dir_any_true) {
                has_true_direct[i] = true;
            }
        }
        if let Some(PresentValue::ByPurpose(by_purpose)) = &row.effects.present {
            for (i, &purpose) in PURPOSES.iter().enumerate() {
                if !has_true_present[i] && by_purpose.get(purpose).is_some_and(dir_any_true) {
                    has_true_present[i] = true;
                }
            }
        }
    }

    let no_remaps = cfg.lineage.remaps.is_empty();
    // Expand rows that need group/lineage expansion once so all pairs and claims borrow `&str`.
    let expanded_rows: Vec<Option<ExpandedRow>> = rows
        .iter()
        .map(|row| {
            if (row.effects.inseparable.is_none() || !has_true_inseparable)
                && row.effects.present.is_none()
                && DIRECT_EFFECTS.iter().enumerate().all(|(i, &e)| !has_true_direct[i] || row.effects.of(e).is_none())
            {
                return None;
            }
            if no_remaps && row.ends.iter().all(|e| e.kind == EndKind::Member) {
                return None; // Handled directly from `row.ends` with zero allocations.
            }
            let expanded = expand_ends(cfg, row, at);
            if inactive_after_expansion(&expanded) {
                return None;
            }
            let (froms, tos, peers) = roles(row, &expanded);
            Some(ExpandedRow { froms, tos, peers })
        })
        .collect();

    // Members by index in string order, so claims sort on integers (R2a1 r2 perf).
    let names = Names::of(cfg);
    let rank = winner_rank(rows);
    let mut direct_claims: [Vec<Claim>; 7] = Default::default();
    let mut present_claims: [Vec<Claim>; 5] = Default::default();
    let mut inseparable_claims: Vec<Claim> = Vec::new();
    // Every pair every row gives, in one arena that claims point into.
    let mut pairs: Vec<Pair<'_>> = Vec::new();
    let mut direct_froms: Vec<&str> = Vec::new();
    let mut direct_tos: Vec<&str> = Vec::new();
    let mut direct_peers: Vec<&str> = Vec::new();
    let mut ix: Vec<u32> = Vec::new();
    let mut iy: Vec<u32> = Vec::new();

    for (ri, (row, expanded)) in rows.iter().zip(&expanded_rows).enumerate() {
        let ri = ri as u32;
        let first = pairs.len();
        if let Some(ExpandedRow { froms, tos, peers }) = expanded {
            if row.directional && !row.symmetric {
                names.indices(froms.iter().map(String::as_str), &mut ix);
                names.indices(tos.iter().map(String::as_str), &mut iy);
                for (x, &xi) in froms.iter().zip(&ix) {
                    for (y, &yi) in tos.iter().zip(&iy) {
                        if x != y {
                            pairs.push(Pair { x, y, xi, yi, forward: Some(true) });
                            pairs.push(Pair { x: y, y: x, xi: yi, yi: xi, forward: Some(false) });
                        }
                    }
                }
            } else {
                names.indices(peers.iter().map(String::as_str), &mut ix);
                for (x, &xi) in peers.iter().zip(&ix) {
                    for (y, &yi) in peers.iter().zip(&ix) {
                        if x != y {
                            pairs.push(Pair { x, y, xi, yi, forward: None });
                        }
                    }
                }
            }
        } else if no_remaps && row.ends.iter().all(|e| e.kind == EndKind::Member) {
            if (row.effects.inseparable.is_none() || !has_true_inseparable)
                && row.effects.present.is_none()
                && DIRECT_EFFECTS.iter().enumerate().all(|(i, &e)| !has_true_direct[i] || row.effects.of(e).is_none())
            {
                continue;
            }
            let all_peers = row.symmetric || !row.directional;
            direct_froms.clear();
            direct_tos.clear();
            direct_peers.clear();
            for end in row.ends.iter() {
                let bucket = if all_peers {
                    &mut direct_peers
                } else {
                    match end.role {
                        EndRole::From => &mut direct_froms,
                        EndRole::To => &mut direct_tos,
                        EndRole::Peer => &mut direct_peers,
                    }
                };
                if !bucket.contains(&end.id.as_str()) {
                    bucket.push(end.id.as_str());
                }
            }
            if row.directional && !row.symmetric {
                names.indices(direct_froms.iter().copied(), &mut ix);
                names.indices(direct_tos.iter().copied(), &mut iy);
                for (&x, &xi) in direct_froms.iter().zip(&ix) {
                    for (&y, &yi) in direct_tos.iter().zip(&iy) {
                        if x != y {
                            pairs.push(Pair { x, y, xi, yi, forward: Some(true) });
                            pairs.push(Pair { x: y, y: x, xi: yi, yi: xi, forward: Some(false) });
                        }
                    }
                }
            } else {
                names.indices(direct_peers.iter().copied(), &mut ix);
                for (&x, &xi) in direct_peers.iter().zip(&ix) {
                    for (&y, &yi) in direct_peers.iter().zip(&ix) {
                        if x != y {
                            pairs.push(Pair { x, y, xi, yi, forward: None });
                        }
                    }
                }
            }
        } else {
            continue;
        }
        // §5.3 step 5: `inseparable` resolves unordered pairs by step 4's priority before taking
        // connected components, so higher-priority `false` overrides lower-priority `true`.
        let (mine, rr) = (first..pairs.len(), rank[ri as usize]);
        let at = |pi: usize| (pi as u32, &pairs[pi]);
        if has_true_inseparable && let Some(val) = row.effects.inseparable {
            for (pi, p) in mine.clone().map(at) {
                if p.x < p.y {
                    claim(&mut inseparable_claims, ri, rr, pi, p, Some(val));
                }
            }
        }
        let read = |value: &Directed, forward: Option<bool>| match forward {
            Some(true) => value.forward,
            Some(false) => value.back,
            None => value.forward.or(value.back),
        };
        for (i, &effect) in DIRECT_EFFECTS.iter().enumerate() {
            if !has_true_direct[i] {
                continue;
            }
            let Some(value) = row.effects.of(effect) else { continue };
            let list = &mut direct_claims[i];
            for (pi, p) in mine.clone().map(at) {
                claim(list, ri, rr, pi, p, read(value, p.forward));
            }
        }
        match &row.effects.present {
            None => {}
            Some(PresentValue::Off) => {
                // `off` sets every purpose off, not only the ones named.
                for (i, _) in PURPOSES.iter().enumerate() {
                    if !has_true_present[i] {
                        continue;
                    }
                    let list = &mut present_claims[i];
                    for (pi, p) in mine.clone().map(at) {
                        claim(list, ri, rr, pi, p, Some(false));
                    }
                }
            }
            Some(PresentValue::ByPurpose(by_purpose)) => {
                for (i, &purpose) in PURPOSES.iter().enumerate() {
                    if !has_true_present[i] {
                        continue;
                    }
                    let Some(value) = by_purpose.get(purpose) else { continue };
                    let list = &mut present_claims[i];
                    for (pi, p) in mine.clone().map(at) {
                        claim(list, ri, rr, pi, p, read(value, p.forward));
                    }
                }
            }
        }
    }
    let by_index = !names.missed.get();
    let mut ids = EdgeIds::new(names.sorted.len(), rows.len());
    // With every endpoint a member, each resolved graph is also kept as `(from, to, relation)`
    // indices for the closed-cycle check, a relation as the first row with its id.
    let relation = same_id_rows(rows);
    let mut triples: Vec<Vec<(u32, u32, u32)>> = Vec::new();
    let mut resolve = |claims: Vec<Claim>| {
        let list = resolve_effect_claims(claims, &pairs, rows, by_index, &mut ids);
        if by_index && !list.is_empty() {
            triples.push(list.iter().map(|&(xi, yi, ri, _)| (xi, yi, relation[ri as usize])).collect());
        }
        list.into_iter().map(|(_, _, _, edge)| edge).collect::<Vec<Edge>>()
    };
    let mut effects = BTreeMap::new();
    for (i, claims) in direct_claims.into_iter().enumerate() {
        let list = resolve(claims);
        if !list.is_empty() {
            effects.insert(DIRECT_EFFECTS[i], list);
        }
    }
    let mut present = BTreeMap::new();
    for (i, claims) in present_claims.into_iter().enumerate() {
        let list = resolve(claims);
        if !list.is_empty() {
            present.insert(PURPOSES[i].to_string(), list);
        }
    }
    let closed = if by_index {
        cycles_of(names.sorted.len(), &triples, |i| names.sorted[i].to_string())
    } else {
        closed_cycles(&effects, &present)
    };
    let inseparable = resolve_inseparable_classes(inseparable_claims, &pairs);
    Graph { effects, present, inseparable, closed }
}

type UnexpandedKey = (EndKind, String);

/// Sorted, deduplicated unexpanded endpoint key set for a row (§5.3 step 2): groups rows naming
/// the same endpoint set into one reciprocal unit without expanding group/state contents.
fn unexpanded_unit_key(cfg: &Config, row: &Row<'_>, at: i64) -> Vec<UnexpandedKey> {
    let mut out: Vec<UnexpandedKey> =
        end_keys(cfg, &row.ends, at).into_iter().flat_map(|(k, ids)| ids.into_iter().map(move |id| (k, id))).collect();
    sort::ord(&mut out);
    out.dedup();
    out
}

/// Unexpanded `(from, to, peers)` key buckets for reciprocity testing on unexpanded keys.
fn unexpanded_role_keys(
    cfg: &Config,
    row: &Row<'_>,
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
    row: &'a Row<'a>,
    from: Vec<UnexpandedKey>,
    to: Vec<UnexpandedKey>,
    peers: Vec<UnexpandedKey>,
}

/// §5.3 step 2: a reciprocal unit has a row in each direction iff every unexpanded pair any row
/// in the unit gives is given reversed by another row of the same unit (symmetric/peer rows give
/// both directions themselves). Tested on unexpanded keys before group expansion so group
/// contents never alter exclusivity claims.
fn unit_is_reciprocal(cfg: &Config, at: i64, unit: &[Row<'_>]) -> bool {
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

/// §5.3 step 5: resolve `inseparable` unordered pairs by step 4's priority, then compute
/// undirected connected components via dense integer union-find. Each member maps to its whole
/// class, itself included.
fn resolve_inseparable_classes<'a>(mut claims: Vec<Claim>, arena: &[Pair<'a>]) -> BTreeMap<String, BTreeSet<String>> {
    if claims.is_empty() {
        return BTreeMap::new();
    }
    let xy = |c: &Claim| (arena[c.pi as usize].x, arena[c.pi as usize].y);
    claims.sort_unstable_by(|a, b| {
        let ((ax, ay), (bx, by)) = (xy(a), xy(b));
        (ay, ax).cmp(&(by, bx)).then_with(|| a.rank.cmp(&b.rank))
    });
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    let mut prev_key: Option<(&str, &str)> = None;
    for c in &claims {
        let (x, y) = xy(c);
        let key = (y, x);
        if prev_key == Some(key) {
            continue;
        }
        prev_key = Some(key);
        if c.value {
            pairs.push((x, y));
        }
    }
    if pairs.is_empty() {
        return BTreeMap::new();
    }
    let mut names: Vec<&str> = Vec::with_capacity(pairs.len() * 2);
    for &(x, y) in &pairs {
        names.push(x);
        names.push(y);
    }
    names.sort_unstable();
    names.dedup();
    let mut parent: Vec<usize> = (0..names.len()).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    for &(x, y) in &pairs {
        let ix = names.binary_search(&x).unwrap();
        let iy = names.binary_search(&y).unwrap();
        let (rx, ry) = (find(&mut parent, ix), find(&mut parent, iy));
        if rx != ry {
            parent[ry] = rx;
        }
    }
    let mut classes: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
    for (i, &name) in names.iter().enumerate() {
        let root = find(&mut parent, i);
        classes.entry(root).or_default().insert(name.to_string());
    }
    let mut out = BTreeMap::new();
    for class in classes.into_values() {
        for member in &class {
            out.insert(member.clone(), class.clone());
        }
    }
    out
}

/// Step 4: for each ordered pair of one effect the highest priority whose value is not null
/// decides; ties by (type id, row id) ascending. A winning `false` removes what a lower row would
/// give, and leaves no edge.
///
/// Claims sort by `(to, from)`, then winner first ([`winner_rank`]), which is directly the final
/// edge order. `by_index`: every endpoint is a member of `Config`, so its [`Names`] index orders
/// exactly as its id does and the sort runs on integers; otherwise it compares the ids.
fn resolve_effect_claims<'a>(
    mut claims: Vec<Claim>,
    arena: &[Pair<'a>],
    rows: &'a [Row<'a>],
    by_index: bool,
    ids: &mut EdgeIds<'a>,
) -> Vec<(u32, u32, u32, Edge)> {
    if claims.is_empty() {
        return Vec::new();
    }
    if by_index {
        claims.sort_unstable_by_key(|c| (c.key, c.rank));
    } else {
        claims.sort_unstable_by(|a, b| {
            let (pa, pb) = (&arena[a.pi as usize], &arena[b.pi as usize]);
            (pa.y, pa.x).cmp(&(pb.y, pb.x)).then_with(|| a.rank.cmp(&b.rank))
        });
    }
    let mut edges = Vec::with_capacity(claims.len());
    let mut prev: Option<&Pair<'a>> = None;
    for c in &claims {
        let p = &arena[c.pi as usize];
        let same = prev.is_some_and(|q| if by_index { (q.yi, q.xi) == (p.yi, p.xi) } else { (q.y, q.x) == (p.y, p.x) });
        prev = Some(p);
        if same || !c.value {
            continue;
        }
        let row = &rows[c.ri as usize];
        let (relation, reltype) = ids.row(c.ri, row);
        let edge = Edge {
            from: ids.member(p.xi, p.x),
            to: ids.member(p.yi, p.y),
            relation,
            reltype,
            kind: EdgeKind::Direct,
            transitive: row.transitive,
        };
        edges.push((p.xi, p.yi, c.ri, edge));
    }
    edges
}

pub(super) const DIRECT_EFFECTS: [Effect; 7] =
    [Effect::See, Effect::SeeMessages, Effect::Act, Effect::Side, Effect::Shown, Effect::Listed, Effect::Posts];

/// One ordered pair a row gives, with both members' [`Names`] indices.
struct Pair<'a> {
    x: &'a str,
    y: &'a str,
    xi: u32,
    yi: u32,
    forward: Option<bool>,
}

/// One row's value for one pair of one effect: `key` orders by `(to, from)` index, `rank` is the
/// row's [`winner_rank`], `pi` the pair in the arena, `ri` the row's index in `rows`.
struct Claim {
    key: u64,
    rank: u32,
    pi: u32,
    ri: u32,
    value: bool,
}

fn claim(out: &mut Vec<Claim>, ri: u32, rank: u32, pi: u32, p: &Pair<'_>, value: Option<bool>) {
    if let Some(value) = value {
        out.push(Claim { key: u64::from(p.yi) << 32 | u64::from(p.xi), rank, pi, ri, value });
    }
}

/// For each row, the first row with the same id: the closed-cycle check's relation.
fn same_id_rows(rows: &[Row<'_>]) -> Vec<u32> {
    let mut order: Vec<u32> = (0..rows.len() as u32).collect();
    order.sort_unstable_by(|&a, &b| rows[a as usize].id.cmp(&rows[b as usize].id).then(a.cmp(&b)));
    let mut out = vec![0; rows.len()];
    let mut first = 0;
    for (k, &ri) in order.iter().enumerate() {
        if k == 0 || rows[ri as usize].id != rows[order[k - 1] as usize].id {
            first = ri;
        }
        out[ri as usize] = first;
    }
    out
}

/// Each row's place in step 4's winner order: priority descending, then type id, then row id.
fn winner_rank(rows: &[Row<'_>]) -> Vec<u32> {
    let mut order: Vec<u32> = (0..rows.len() as u32).collect();
    order.sort_unstable_by(|&a, &b| {
        let (a, b) = (&rows[a as usize], &rows[b as usize]);
        b.priority.cmp(&a.priority).then_with(|| a.type_id.cmp(&b.type_id)).then_with(|| a.id.cmp(&b.id))
    });
    let mut rank = vec![0; rows.len()];
    for (place, &ri) in order.iter().enumerate() {
        rank[ri as usize] = place as u32;
    }
    rank
}

/// The account's member ids in string order (`Config.members` is ordered): an endpoint's index
/// orders exactly as its id. An endpoint that is no member gets [`Names::MISS`] and sets `missed`,
/// and its claims then sort by id.
struct Names<'a> {
    sorted: Vec<&'a str>,
    missed: std::cell::Cell<bool>,
}

impl<'a> Names<'a> {
    const MISS: u32 = u32::MAX;

    fn of(cfg: &'a Config) -> Self {
        Names { sorted: cfg.members.keys().map(String::as_str).collect(), missed: std::cell::Cell::new(false) }
    }

    fn indices<'s>(&self, ids: impl Iterator<Item = &'s str>, out: &mut Vec<u32>) {
        out.clear();
        for id in ids {
            out.push(match self.sorted.binary_search(&id) {
                Ok(i) => i as u32,
                Err(_) => {
                    self.missed.set(true);
                    Self::MISS
                }
            });
        }
    }
}

/// One shared [`EdgeId`] per member, row and type of one `edges` call, so equal ids are one
/// allocation.
struct EdgeIds<'a> {
    members: Vec<Option<EdgeId>>,
    others: BTreeMap<&'a str, EdgeId>,
    rows: Vec<Option<(EdgeId, EdgeId)>>,
    row_ids: BTreeMap<&'a str, EdgeId>,
    types: BTreeMap<&'a str, EdgeId>,
}

impl<'a> EdgeIds<'a> {
    fn new(members: usize, rows: usize) -> Self {
        EdgeIds {
            members: vec![None; members],
            others: BTreeMap::new(),
            rows: vec![None; rows],
            row_ids: BTreeMap::new(),
            types: BTreeMap::new(),
        }
    }

    fn member(&mut self, index: u32, id: &'a str) -> EdgeId {
        if index == Names::MISS {
            return self.others.entry(id).or_insert_with(|| EdgeId::from(id)).clone();
        }
        self.members[index as usize].get_or_insert_with(|| EdgeId::from(id)).clone()
    }

    fn row(&mut self, ri: u32, row: &'a Row<'a>) -> (EdgeId, EdgeId) {
        if let Some(ids) = &self.rows[ri as usize] {
            return ids.clone();
        }
        let id = self.row_ids.entry(&row.id).or_insert_with(|| EdgeId::from(&*row.id)).clone();
        let ty = self.types.entry(&row.type_id).or_insert_with(|| EdgeId::from(&*row.type_id)).clone();
        self.rows[ri as usize] = Some((id.clone(), ty.clone()));
        (id, ty)
    }
}

/// IDENTITY_STEP2 §3 (R2a2): whether a live row of a type other than Contains carries any effect
/// beyond display at `at`, exactly as [`live_rows`] decides it (its one `acting` call, D-443): the
/// legacy fast path's "no acting non-Contains row". A row of a type that acts on display only
/// under the release keeps just `one_shown`, so it is no reason.
pub(super) fn rows_act_beyond_display(cfg: &Config, fronts: &Fronts, at: i64) -> bool {
    live_rows::<false>(cfg, at, &condition_key(cfg, fronts, at)).iter().any(|row| {
        !super::is_contains(&row.type_id, &cfg.account_id)
            && *row.effects != Effects { one_shown: row.effects.one_shown.clone(), ..Effects::default() }
    })
}

/// §5.3 step 1: live rows, with the `member_subsystem:` pref folded in as the fallback of the
/// stable legacy link (§5.6, §3.6). Rows of unknown or deleted types are inactive.
fn live_rows<'a, const FULL_GRAPH: bool>(cfg: &'a Config, at: i64, conditions: &[bool]) -> Vec<Row<'a>> {
    let links = containment_links(cfg);
    let by_member: BTreeMap<&str, &Link> = sort::map(links.iter().map(|l| (l.member.as_str(), l)));
    let mut out: Vec<Row> = Vec::new();
    let mut acting_by_type = BTreeMap::new();
    let mut relations: Vec<(usize, &Relation)> = cfg.relations.iter().enumerate().collect();
    sort::by(&mut relations, |a, b| a.1.id.cmp(&b.1.id));
    for (index, r) in relations {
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
                    link_group(r, Some(group));
                    r.deleted = false;
                }
                None => continue, // an unlink: no link while the pref says so
            }
        } else if r.effects_for.is_some() {
            link_group(r.to_mut(), None);
        }
        if r.deleted || !in_force(&r, at) {
            continue;
        }
        // §5.1–§5.3: a row whose ends its type does not allow gives nothing, however it was
        // admitted (before the type arrived, or before the type changed shape; R2a2).
        if !super::ends_fit_type(ty, &r.ends) {
            continue;
        }
        // D-261: certainty never changes eligibility. All condition reads live at the choke point.
        if !conditions[index] {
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
        let acting = *acting_by_type
            .entry(ty.id.as_str())
            .or_insert_with(|| super::acting(ty, &cfg.account_id, cfg.enabled_caps()));
        let effects = if !(cfg!(test) && FULL_GRAPH) && acting == super::Acting::Display {
            std::borrow::Cow::Owned(Effects {
                one_shown: r.effects.one_shown.clone().merge_over(ty.effects.one_shown.clone()),
                ..Effects::default()
            })
        } else if r.effects.is_all_inherit() {
            std::borrow::Cow::Borrowed(&ty.effects)
        } else {
            std::borrow::Cow::Owned(r.effects.merged_over(&ty.effects))
        };
        let priority_val = r.priority.unwrap_or(ty.priority);
        let order = row_order(&r);
        let (id, type_id, ends) = match r {
            std::borrow::Cow::Borrowed(rel) => (
                std::borrow::Cow::Borrowed(rel.id.as_str()),
                std::borrow::Cow::Borrowed(rel.type_id.as_str()),
                std::borrow::Cow::Borrowed(rel.ends.as_slice()),
            ),
            std::borrow::Cow::Owned(rel) => (
                std::borrow::Cow::Owned(rel.id),
                std::borrow::Cow::Owned(rel.type_id),
                std::borrow::Cow::Owned(rel.ends),
            ),
        };
        out.push(Row {
            id,
            type_id,
            ends,
            effects,
            priority: priority_val,
            exclusive: ty.exclusive,
            symmetric: ty.is_symmetric,
            directional: ty.directional,
            transitive: ty.transitive,
            order,
            source: index,
        });
    }
    // A pref with no row of its own is the legacy link of the shipped Contains type: its id is the
    // one §3.6's migration writes, and the account's own type row supplies the values when it has
    // one (a template is an ordinary editable type, §5.1). §3.6 writes that type only "if absent",
    // so a type row the account deleted is not replaced: deleting the Contains type takes
    // containment away from its rows and its pref alike, which is the narrow answer.
    if links.iter().any(|l| l.from_pref_only) {
        let contains_type = super::contains_type_id(&cfg.account_id);
        let contains = match cfg.types.get(&contains_type) {
            Some(ty) if ty.deleted => None,
            Some(ty) => Some(ty.clone()),
            None => Some(RelType::contains()),
        };
        if let Some(mut contains) = contains {
            contains.id = contains_type;
            for (i, link) in links.iter().enumerate().filter(|(_, l)| l.from_pref_only) {
                let Some(group) = &link.group else { continue };
                if !cfg.lineage.remaps.is_empty()
                    && lineage::resolve(&cfg.lineage, &link.member, 0, at, Reading::Current).ids.is_empty()
                {
                    continue;
                }
                out.push(Row {
                    id: std::borrow::Cow::Owned(link.relation.clone()),
                    type_id: std::borrow::Cow::Owned(contains.id.clone()),
                    ends: std::borrow::Cow::Owned(link.ends(group)),
                    effects: std::borrow::Cow::Owned(contains.effects.clone()),
                    priority: contains.priority,
                    exclusive: contains.exclusive,
                    symmetric: contains.is_symmetric,
                    directional: contains.directional,
                    transitive: contains.transitive,
                    order: (true, 0, link.clock),
                    source: cfg.relations.len() + i,
                });
            }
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
/// Without a recorded-front input, presence tests are false; previews of a Moment
/// use [`row_views_with_presence`] with [`super::condition::recorded`].
pub fn row_views(cfg: &Config, at: i64) -> (Vec<RowView>, Vec<String>) {
    row_views_with_presence(cfg, at, &[])
}

/// The same eligibility as resolution, with the preview caller's recorded presence.
pub fn row_views_with_presence(
    cfg: &Config,
    at: i64,
    fronts: &super::condition::Recorded<'_>,
) -> (Vec<RowView>, Vec<String>) {
    let conditions = super::condition::eligibility(cfg, fronts, at);
    let (rows, aside) = eligible::<false>(cfg, at, &conditions);
    let views = rows
        .iter()
        .map(|row| RowView {
            id: row.id.to_string(),
            type_id: row.type_id.to_string(),
            ends: row.ends.to_vec(),
            expanded: expand_ends(cfg, row, at),
        })
        .collect();
    (views, aside)
}

/// The member a row's `from` end names, when it has one.
fn member_of(r: &Relation) -> Option<&str> {
    r.ends.iter().find(|e| e.role == EndRole::From && e.kind == EndKind::Member).map(|e| e.id.as_str())
}

/// The group a Contains row links, `to` when the pref decides it (§3.6), and THE rule for whose switches count: those
/// written for that very group. For another the link is as its type ships it, whichever write won the link (S1a).
fn link_group(r: &mut Relation, to: Option<&str>) {
    let Some(e) = r.ends.iter_mut().find(|e| e.role == EndRole::To && e.kind == EndKind::Group) else { return };
    let written = r.effects_for.take().unwrap_or_else(|| e.id.clone());
    if let Some(to) = to {
        e.id = to.to_string();
    }
    if e.id != written {
        r.effects = Default::default();
    }
}

fn in_force(r: &Relation, at: i64) -> bool {
    r.since_at.is_none_or(|s| s <= at) && r.until_at.is_none_or(|u| at < u)
}

impl Link {
    fn ends(&self, group: &str) -> Vec<End> {
        vec![
            End { role: EndRole::From, kind: EndKind::Member, id: self.member.clone() },
            End { role: EndRole::To, kind: EndKind::Group, id: group.into() },
        ]
    }
}

/// All rows before temporal/condition/exclusivity filtering, including §3.6 winners.
pub(super) fn preview_rows(cfg: &Config) -> Vec<Relation> {
    let contains_type = super::contains_type_id(&cfg.account_id);
    let mut rows = cfg.relations.clone();
    for link in containment_links(cfg) {
        if link.from_pref_only {
            if let Some(g) = &link.group {
                rows.push(Relation {
                    id: link.relation.clone(),
                    type_id: contains_type.clone(),
                    ends: link.ends(g),
                    ..Default::default()
                });
            }
        } else if let Some(r) = rows.iter_mut().find(|r| Some(&r.id) == link.replaces.as_ref()) {
            r.deleted = link.group.is_none();
            if let Some(g) = link.group {
                link_group(r, Some(&g));
            }
        }
    }
    for r in rows.iter_mut().filter(|r| r.effects_for.is_some()) {
        link_group(r, None);
    }
    rows.retain(|r| !r.deleted);
    rows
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

/// §5.6: what the subsystem switches of `member` would act on at `at`, the one answer both apps ask before they
/// offer one ([`crate::api::subsystem_link`]). `None` while the pref names no group.
pub fn subsystem_link(cfg: &Config, member: &str, at: i64) -> Option<SubsystemLink> {
    let wanted = cfg.prefs.member_subsystem.get(member)?.0.as_ref()?;
    let over = |r: &Relation| r.until_at.is_some_and(|u| u <= at);
    let stable = super::legacy_contains_id(&cfg.account_id, member);
    // Any other Contains row of theirs wins over the link (D-521); the first by §5.3 step 2's visit order.
    let other = cfg
        .relations
        .iter()
        .filter(|r| r.id != stable && super::is_contains(&r.type_id, &cfg.account_id))
        .filter(|r| !r.deleted && !over(r) && member_of(r) == Some(member))
        .min_by(|a, b| row_order(a).cmp(&row_order(b)).then_with(|| a.id.cmp(&b.id)));
    if let Some(r) = other {
        return Some(SubsystemLink::Relationship(r.id.clone()));
    }
    let row = cfg.relations.iter().find(|r| r.id == stable);
    let bridge = |r: &Relation| {
        super::is_stable_bridge(&cfg.account_id, &r.id, Some(&r.type_id), super::RowEnds::Decoded(&r.ends))
    };
    if row.is_some_and(|r| !bridge(r)) {
        return Some(SubsystemLink::Relationship(stable)); // something else sits where a switch would be written
    }
    let group = match (containment_links(cfg).into_iter().find(|l| l.member == member), row) {
        (Some(link), _) => link.group,
        (None, Some(r)) if !r.deleted => r.ends.iter().find(|e| e.role == EndRole::To).map(|e| e.id.clone()),
        _ => None,
    };
    Some(match group {
        None => SubsystemLink::Unlinked(true),
        Some(g) if g == *wanted && !row.is_some_and(over) => SubsystemLink::Group(g),
        Some(_) => SubsystemLink::Relationship(stable),
    })
}

/// [`subsystem_link`]'s answer, on the wire `{"group": id}`, `{"unlinked": true}` or `{"relationship": id}`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SubsystemLink {
    /// The link in force is to the group the pref names: the switches act on it.
    Group(String),
    /// Nothing links them now: a newer unlink, or a group that is gone.
    Unlinked(bool),
    /// This relationship decides it instead.
    Relationship(String),
}

/// §3.6: among the legacy row's own link controls (`ends`, delete, restore) and a pref write, the
/// greatest clock wins; a pref-sourced row carries no link clock of its own, so the pref decides
/// it. An equal clock is decided by the smaller op id ([`link_after`]).
///
/// Only the bridge competes with the pref ([`super::is_stable_bridge`]: the Contains type with
/// exactly the `from` member → `to` group pair at the stable id). Any other row at that id (another
/// type, an extra end, a `to` that is no group) is an ordinary row: the pref never consumes it,
/// retargets it or restores it, and the pref adds its own Contains link beside it, under the same
/// §3.6 id, as though no row were there (R2a1 r5, Astra High). A winning bridge whose group is no
/// usable subsystem means no link, and the older pref does not come back.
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
    let bridge = |relation: &str| -> Option<&Relation> {
        by_id.get(relation).copied().filter(|r| {
            super::is_stable_bridge(&cfg.account_id, &r.id, Some(&r.type_id), super::RowEnds::Decoded(&r.ends))
        })
    };
    let pref_group = |value: &Option<String>| -> Option<String> {
        value
            .as_ref()
            .filter(|g| cfg.groups.get(*g).is_some_and(|group| group.kind == GroupKind::Subsystem && !group.deleted))
            .cloned()
    };
    for (member, (value, clock, op)) in &cfg.prefs.member_subsystem {
        let relation = super::legacy_contains_id(&cfg.account_id, member);
        let row = bridge(&relation);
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
fn exclusivity<'a>(cfg: &'a Config, at: i64, rows: Vec<Row<'a>>) -> (Vec<Row<'a>>, Vec<String>) {
    let mut by_type: BTreeMap<String, Vec<Row<'a>>> = BTreeMap::new();
    for row in rows {
        by_type.entry(row.type_id.to_string()).or_default().push(row);
    }
    let mut keep = Vec::new();
    let mut aside = Vec::new();
    for (type_id, mut type_rows) in by_type {
        let is_reciprocal = cfg.types.get(&type_id).is_some_and(|t| t.reciprocal);
        let is_exclusive = type_rows.first().is_some_and(|r| r.exclusive.is_on());
        if is_reciprocal {
            // Group into units sharing the same unexpanded endpoint key set.
            let mut grouped: BTreeMap<Vec<UnexpandedKey>, Vec<Row<'a>>> = BTreeMap::new();
            for row in type_rows {
                grouped.entry(unexpanded_unit_key(cfg, &row, at)).or_default().push(row);
            }
            let mut complete: Vec<Vec<Row<'a>>> = Vec::new();
            for (_, mut unit) in grouped {
                if !unit_is_reciprocal(cfg, at, &unit) {
                    // Incomplete unit claims nothing and is not carried to step 3 (§5.3 step 2).
                    continue;
                }
                sort::by(&mut unit, |a, b| a.cmp_order(b));
                complete.push(unit);
            }
            if is_exclusive {
                // Visit each complete reciprocal unit at its first row's position.
                sort::by(&mut complete, |a, b| a[0].cmp_order(&b[0]));
                let mut claimed: BTreeSet<UnexpandedKey> = BTreeSet::new();
                for unit in complete {
                    let keys: Vec<UnexpandedKey> = unit.iter().flat_map(|r| r.keys(cfg, at)).collect();
                    if keys.iter().any(|k| claimed.contains(k)) {
                        aside.extend(unit.into_iter().map(|r| r.id.into_owned()));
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
            sort::by(&mut type_rows, |a, b| a.cmp_order(b));
            if cfg.lineage.remaps.is_empty() {
                let mut claimed: BTreeSet<(EndKind, String)> = BTreeSet::new();
                for row in type_rows {
                    let conflict = row
                        .ends
                        .iter()
                        .any(|e| row.exclusive.claims(e.role) && claimed.contains(&(e.kind, e.id.clone())));
                    if conflict {
                        aside.push(row.id.into_owned());
                        continue;
                    }
                    for e in row.ends.iter() {
                        if row.exclusive.claims(e.role) {
                            claimed.insert((e.kind, e.id.clone()));
                        }
                    }
                    keep.push(row);
                }
            } else {
                let mut claimed: BTreeSet<UnexpandedKey> = BTreeSet::new();
                for row in type_rows {
                    let keys = row.keys(cfg, at);
                    if keys.iter().any(|k| claimed.contains(k)) {
                        aside.push(row.id.into_owned());
                        continue;
                    }
                    claimed.extend(keys);
                    keep.push(row);
                }
            }
        } else {
            keep.extend(type_rows);
        }
    }
    sort::by(&mut keep, |a, b| a.id.as_ref().cmp(b.id.as_ref()));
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
/// §5.3: "Empty expanded ends make the row inactive but do not restart exclusivity selection."
/// The one answer, after exclusivity, for both the effect graph (`edges`) and display (`display`).
pub(super) fn inactive_after_expansion(expanded: &[(EndRole, Vec<String>)]) -> bool {
    expanded.iter().any(|(_, ids)| ids.is_empty())
}

fn expand_ends(cfg: &Config, row: &Row<'_>, at: i64) -> Vec<(EndRole, Vec<String>)> {
    expanded_ends(cfg, &row.ends, at)
}

pub(super) fn expanded_ends(cfg: &Config, ends: &[End], at: i64) -> Vec<(EndRole, Vec<String>)> {
    let no_remaps = cfg.lineage.remaps.is_empty();
    let mut out: Vec<(EndRole, Vec<String>)> = Vec::with_capacity(ends.len());
    for end in ends {
        let mut ids: Vec<String> = Vec::new();
        match end.kind {
            EndKind::Member => {
                if no_remaps {
                    ids.push(end.id.clone());
                } else {
                    ids.extend(lineage::resolve(&cfg.lineage, &end.id, 0, at, Reading::Current).ids);
                }
            }
            EndKind::Group => {
                if let Some(group) = cfg.groups.get(&end.id).filter(|g| !g.deleted) {
                    if no_remaps {
                        ids.extend(
                            group.members.iter().filter(|m| cfg.members.get(*m).is_some_and(|mb| mb.active())).cloned(),
                        );
                    } else {
                        for m in &group.members {
                            ids.extend(lineage::resolve(&cfg.lineage, m, 0, at, Reading::Current).ids);
                        }
                        ids.retain(|m| cfg.members.get(m).is_some_and(|mb| mb.active()));
                    }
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
    let no_remaps = cfg.lineage.remaps.is_empty();
    ends.iter()
        .map(|e| match e.kind {
            EndKind::Member if !no_remaps => {
                (e.kind, lineage::resolve(&cfg.lineage, &e.id, 0, at, Reading::Current).ids)
            }
            _ => (e.kind, vec![e.id.clone()]),
        })
        .collect()
}

/// The role groups step 3's pairs come from, in stored order without repeats.
fn roles(row: &Row<'_>, expanded: &[(EndRole, Vec<String>)]) -> (Vec<String>, Vec<String>, Vec<String>) {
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

// ─── §1.6 §3 `others`: one viewer's released revision ────────────────────────

use crate::notify::Seen;

/// One viewer's last released identity revision (§10.2), as stage 3 reads it for `others`.
#[derive(Clone, Copy)]
pub struct Released<'a> {
    /// The released structural snapshot for this viewer, not live config. Audience values in
    /// this snapshot are viewer-scoped: the release builder normalizes an audience the viewer
    /// may see to a public mode (`{"mode":"server"}`; `all` is accepted too), and keeps hidden
    /// ends absent/private. Any other value fails closed here, so a raw unnormalized audience
    /// can never leak.
    pub cfg: &'a Config,
    /// Relation row ids eligible for this viewer (§1.6); the caller excludes private rows and
    /// private remaps before claims. This pass reads no other row of `cfg.relations`.
    pub rows: &'a BTreeSet<String>,
    /// Released view per front granted to this viewer, for row conditions (§1.6, lines 461-479).
    pub front: &'a BTreeMap<String, Vec<Seen>>,
    /// The revision's query time.
    pub at: i64,
}

/// What external `one_shown` is computed for (§1.6).
#[derive(Clone, Copy)]
pub enum Surface<'a> {
    /// The front being revealed and its planned view, after the ceiling.
    Reveal { front: &'a str, candidates: &'a [Seen] },
    /// A directory or profile: the members otherwise open to the viewer.
    Directory { open: &'a [String] },
}

/// Whether a viewer-scoped audience value in a released snapshot reaches other accounts. Only
/// public modes are visible; private, absent, malformed and raw follow/bucket modes fail closed.
pub(crate) fn external_visible(v: &serde_json::Value) -> bool {
    matches!(v.get("mode").and_then(serde_json::Value::as_str), Some("server") | Some("all"))
}

fn member_visible(cfg: &Config, id: &str) -> bool {
    // A composite's effective audience (§6.4) is I5's `blend::visible`; until `Dated` carries
    // parts, its own released audience is the only operand available and fails closed.
    cfg.members.get(id).is_some_and(|m| m.active() && external_visible(&m.visibility))
}

fn group_expand_visible(cfg: &Config, group_id: &str, at: i64) -> Option<Vec<String>> {
    let group = cfg.groups.get(group_id).filter(|g| !g.deleted)?;
    if !external_visible(&group.visibility) {
        return None;
    }
    let mut ids = Vec::new();
    if cfg.lineage.remaps.is_empty() {
        for member in &group.members {
            match cfg.members.get(member) {
                Some(m) if m.active() => {
                    if !member_visible(cfg, member) {
                        return None;
                    }
                    ids.push(member.to_string());
                }
                Some(_) => {}
                None => return None,
            }
        }
    } else {
        for member in &group.members {
            let resolved = lineage::resolve(&cfg.lineage, member, 0, at, Reading::Current).ids;
            for heir in resolved {
                match cfg.members.get(&heir) {
                    Some(m) if m.active() => {
                        if !member_visible(cfg, &heir) {
                            return None;
                        }
                        ids.push(heir);
                    }
                    Some(_) => {}
                    None => return None,
                }
            }
        }
    }
    sort::ord(&mut ids);
    ids.dedup();
    Some(ids)
}

/// Whether every member/group/state/front/layer a condition names is visible to this viewer.
/// A hidden name makes the row ineligible even under `not` (§1.6); an unknown name fails closed.
/// The condition walk itself is shared through `condition::visit_present`.
fn condition_names_visible(
    cfg: &Config,
    at: i64,
    expr: &serde_json::Value,
    fronts: &BTreeMap<String, ShownEntries>,
) -> bool {
    let mut visible = true;
    super::condition::visit_present(expr, &mut |r| {
        if !visible {
            return;
        }
        if r.unknown_who || r.bad_layers {
            visible = false;
            return;
        }
        if let Some(member) = r.who_member
            && !member_visible(cfg, member)
        {
            visible = false;
            return;
        }
        if let Some(group) = r.who_group
            && group_expand_visible(cfg, group, at).is_none()
        {
            visible = false;
            return;
        }
        let front = r.front.unwrap_or(cfg.account_id.as_str());
        let Some(entries) = fronts.get(front) else {
            visible = false;
            return;
        };
        visible = r.layers.into_iter().all(|layer| {
            entries.named.iter().any(|p| p.layer_id == layer) || entries.anonymous.iter().any(|id| id == layer)
        });
    });
    visible
}

struct ShownEntries {
    named: Vec<Presence>,
    anonymous: Vec<String>,
}

/// Named subjects in the shown view plus the layers where an anonymous `Someone` is present
/// (without inventing a fake member id; only `present(anyone)` reads the anonymous layers).
fn seen_presence(seen: &[Seen]) -> ShownEntries {
    let mut out = ShownEntries { named: Vec::new(), anonymous: Vec::new() };
    for s in seen {
        match s {
            Seen::Subject { subject_type, subject_id, level, is_primary } => out.named.push(Presence {
                subject_type: *subject_type,
                subject_id: subject_id.to_string(),
                layer_id: level.to_string(),
                is_primary: *is_primary,
            }),
            Seen::Someone { level } => {
                if !out.anonymous.contains(level) {
                    out.anonymous.push(level.clone());
                }
            }
        }
    }
    out
}

/// A row's ends as this viewer may see them (§1.6): a member end by its visibility (through the
/// viewer-scoped lineage), a group end only with the group and every expanded member visible, a
/// state end never. Hidden/unknown ends exclude the row before priority or exclusivity claims.
fn viewer_ends_visible(cfg: &Config, rel: &Relation, at: i64) -> bool {
    for end in &rel.ends {
        match end.kind {
            EndKind::Member => {
                let ids = if cfg.lineage.remaps.is_empty() {
                    vec![end.id.clone()]
                } else {
                    lineage::resolve(&cfg.lineage, &end.id, 0, at, Reading::Current).ids
                };
                if ids.is_empty() || !ids.iter().all(|id| member_visible(cfg, id)) {
                    return false;
                }
            }
            EndKind::Group => {
                if group_expand_visible(cfg, &end.id, at).is_none() {
                    return false;
                }
            }
            EndKind::State => return false,
        }
    }
    true
}

/// Build the viewer-scoped structural snapshot: only `r.rows` rows whose ends are all visible,
/// with private/reversed remaps removed and pref-only legacy links cleared so no row outside
/// `r.rows` can enter canonical eligibility. The canonical `live_rows`/`exclusivity` and
/// `display_rules` then do the rest, including reciprocal units, greedy exclusivity and Dual
/// component folding.
fn viewer_config(base: &Config, rows: &BTreeSet<String>, at: i64) -> Config {
    let remaps: Vec<lineage::Remap> = base
        .lineage
        .remaps
        .iter()
        .filter(|rm| !rm.reversed && rm.visibility.as_ref().is_some_and(external_visible))
        .cloned()
        .collect();
    let mut cfg = base.clone();
    cfg.lineage = lineage::Lineage { remaps };
    cfg.prefs.member_subsystem.clear();
    cfg.relations.clear();
    for id in rows.iter() {
        // `Config.relations` is sorted by id (§1.2); only ids in `r.rows` are looked up.
        let Ok(pos) = base.relations.binary_search_by(|rel| rel.id.as_str().cmp(id.as_str())) else {
            continue;
        };
        let rel = &base.relations[pos];
        if viewer_ends_visible(&cfg, rel, at) {
            cfg.relations.push(rel.clone());
        }
    }
    cfg
}

/// §1.6 `others`: one viewer's suppressed set for one surface, computed only from that viewer's
/// released structural snapshot and released views. Pure: no live config, live presence, clock,
/// randomness or database. Viewer filtering precedes claims; then the canonical resolver's
/// `live_rows` + `exclusivity` eligibility and `display_rules` (including connected Dual
/// components and D-538 co-heir siblings) answer all one_shown pairs.
pub fn one_shown_external(r: &Released<'_>, surface: Surface<'_>) -> BTreeSet<String> {
    use super::{OneShown, ShowScope};
    let cfg = viewer_config(r.cfg, r.rows, r.at);

    let mut candidate_set: BTreeSet<String> = BTreeSet::new();
    let mut reveal_rank: BTreeMap<String, (u8, usize)> = BTreeMap::new();
    match surface {
        Surface::Reveal { candidates, .. } => {
            for (entry_index, s) in candidates.iter().enumerate() {
                let Seen::Subject { subject_type, subject_id, is_primary, .. } = s else { continue };
                if *subject_type != SubjectType::Member {
                    continue;
                }
                // Canonical released-lineage reading of each recorded front entry (same as
                // `display_apply::present`): expand to active visible heirs, preserving the
                // recorded entry's order and primary rank across all of its heirs.
                let heirs = if cfg.lineage.remaps.is_empty() {
                    vec![subject_id.clone()]
                } else {
                    lineage::resolve(&cfg.lineage, subject_id, 0, r.at, Reading::Current).ids
                };
                let mut seen_heirs: BTreeSet<String> = BTreeSet::new();
                for heir in heirs {
                    if !seen_heirs.insert(heir.clone()) || !member_visible(&cfg, &heir) {
                        continue;
                    }
                    candidate_set.insert(heir.clone());
                    let rank = (if *is_primary { 0u8 } else { 1u8 }, entry_index);
                    reveal_rank
                        .entry(heir)
                        .and_modify(|current: &mut (u8, usize)| {
                            if rank < *current {
                                *current = rank;
                            }
                        })
                        .or_insert(rank);
                }
            }
        }
        Surface::Directory { open } => {
            for id in open {
                if member_visible(&cfg, id) {
                    candidate_set.insert(id.clone());
                }
            }
        }
    }
    if candidate_set.len() < 2 {
        return BTreeSet::new();
    }

    // Conditions read only the released views (and the Reveal's own front reads its planned
    // candidates), never recorded or live presence. Hidden condition names are ineligible too;
    // the condition reference walk and evaluation both live in `condition`, including anonymous
    // presence for `present(anyone)` without a fake member id.
    let mut front_entries: BTreeMap<String, ShownEntries> = BTreeMap::new();
    for (front, seen) in r.front.iter() {
        front_entries.insert(front.clone(), seen_presence(seen));
    }
    if let Surface::Reveal { front, candidates } = surface {
        front_entries.insert(front.to_string(), seen_presence(candidates));
    }
    let shown: Vec<(&str, super::condition::ShownFront)> = front_entries
        .iter()
        .map(|(id, entries)| {
            (
                id.as_str(),
                super::condition::ShownFront {
                    named: entries.named.as_slice(),
                    anonymous_layers: entries.anonymous.as_slice(),
                },
            )
        })
        .collect();
    let conditions = super::condition::external_eligibility_shown(&cfg, shown.as_slice(), r.at, |expr| {
        condition_names_visible(&cfg, r.at, expr, &front_entries)
    });

    // Canonical eligibility: live rows, reciprocal units and greedy exclusivity, after viewer
    // filtering and before display/claims. Then canonical display rules, including Dual folding.
    let (rows, _aside) = eligible::<false>(&cfg, r.at, &conditions);
    let rules = display_rules(&cfg, r.at, &rows);

    // Step 4's order: priority descending, type id ascending, row id ascending. `display_rules`
    // already returns effective rules in that order (a Dual component carries its leader's
    // effect, merged members and siblings). Null rows were skipped by `display_rules`.
    let mut decided: BTreeMap<(String, String), (bool, usize)> = BTreeMap::new();
    for (ri, rule) in rules.iter().enumerate() {
        let on = matches!(&rule.effect, OneShown::In(scopes) if scopes.contains(&ShowScope::Others));
        let members: Vec<&String> =
            rule.group.members.iter().filter(|member| candidate_set.contains(*member)).collect();
        if members.len() < 2 {
            continue;
        }
        for (i, &x) in members.iter().enumerate() {
            for &y in &members[i + 1..] {
                // D-538: ids from one expanded member end (split/shared remap co-heirs) never
                // suppress each other, on every one_shown type; distinct members of a group end
                // compete normally.
                if rule.siblings.iter().any(|end| end.contains(x) && end.contains(y)) {
                    continue;
                }
                let key = if x < y { (x.to_string(), y.to_string()) } else { (y.to_string(), x.to_string()) };
                decided.entry(key).or_insert((on, ri));
            }
        }
    }

    struct Visit {
        rule_order: usize,
        keep_rank: (u8, usize),
        keep: String,
        loser: String,
        key: (String, String),
    }
    let mut visits: Vec<Visit> = Vec::new();
    for ((x, y), (on, ri)) in decided {
        if !on {
            continue;
        }
        let rule = &rules[ri];
        let (keep, loser, keep_rank) = match surface {
            Surface::Reveal { .. } => {
                let rx = reveal_rank.get(&x).copied().unwrap_or((2, usize::MAX));
                let ry = reveal_rank.get(&y).copied().unwrap_or((2, usize::MAX));
                if rx <= ry { (x.clone(), y.clone(), rx) } else { (y.clone(), x.clone(), ry) }
            }
            Surface::Directory { .. } => {
                // Pick is the component's expanded end order alone (the lead half).
                let pos = |m: &String| rule.group.members.iter().position(|g| g == m).unwrap_or(usize::MAX);
                let rx = pos(&x);
                let ry = pos(&y);
                if rx <= ry { (x.clone(), y.clone(), (0, rx)) } else { (y.clone(), x.clone(), (0, ry)) }
            }
        };
        visits.push(Visit { rule_order: ri, keep_rank, keep, loser, key: (x.clone(), y.clone()) });
    }

    // Winning on-pairs in rule order, then best-ranked pick, then canonical member-id pair.
    visits.sort_by(|a, b| {
        a.rule_order.cmp(&b.rule_order).then_with(|| a.keep_rank.cmp(&b.keep_rank)).then_with(|| a.key.cmp(&b.key))
    });
    let mut hidden: BTreeSet<String> = BTreeSet::new();
    for visit in visits {
        if candidate_set.contains(&visit.keep)
            && candidate_set.contains(&visit.loser)
            && !hidden.contains(&visit.keep)
            && !hidden.contains(&visit.loser)
        {
            hidden.insert(visit.loser);
        }
    }
    hidden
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
