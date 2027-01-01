//! Held changes (`docs/IDENTITY.md` §8; I2, slice I2a1): the account-prefix ingest ledger.
//!
//! One pure function, [`fold`], answers which of an account's ops are held, why, how each held item
//! was resolved, and so which ops the front fold leaves out and which replacements it takes in
//! ([`Ledger::mask`]). Every replica that holds the account's acked ops computes the same answer:
//! ops are judged once, in `seq` order, against the frozen prefix before them (§8.2: "Complete-prefix
//! replay, not replica delivery order, is authoritative"), and a later op never changes an earlier
//! verdict; resolutions only move each item's own LWW register (§8.1).
//!
//! The held item id grammar (`held:<op id>[#part]`, §8.1) lives here and nowhere else (D-443):
//! `op::validate_new` and `front::review_resolution` ask [`parse_item`].

use std::borrow::Cow;

use crate::map::{Map as BTreeMap, Set as BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::lineage::{self, Lineage, Reading, Remap};
use crate::front::SubjectType;
use crate::front_history::{self, Action, Change, Event, Mask};
use crate::front_system::Presence;
use crate::hlc::Hlc;
use crate::op::Op;

/// Every held item id starts with this (§8.1).
pub const ITEM_PREFIX: &str = "held:";
/// At most this many ids in a replacement's `replaces` and a resolution's `by` (§3.2, §8.5).
pub const MAX_IDS: usize = 100;
/// `front.review_resolve` v2 resolutions (§3.2, §8.5).
pub const RESOLUTIONS: &[&str] = &["apply", "discard", "hold", "replaced", "erase"];
/// The account-scoped pref whose first `true` sets `T_held` (§3.2, §8.2).
pub const HOLDS_ON: &str = "identity.holds_on";
/// Held-ledger rules version stored on `identity_ledger_checkpoint.rules` (set once at creation,
/// never raised by later appends so `verify_rebuild` knows when replay parity applies).
pub const HELD_RULES_VERSION: i64 = 1;

/// Which part of an op a held item is (§8.1's item ids).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    /// `held:<op>`: a `late` op (a late or concurrent remap; I6's late switches).
    Whole,
    /// `held:<op>#lineage`: a front op naming a member with no single heir.
    Lineage,
    /// `held:<op>#unsettled` (I5/I6; never produced before them).
    Unsettled,
    /// `held:<op>#<subject_type>:<subject_id>:<layer_id>` (I6 locks; never produced before them).
    Locked { subject_type: SubjectType, subject_id: String, layer_id: String },
    /// `held:<op>#restored`: an unproven restored/imported item awaiting review (D-544).
    Restored,
}

/// A parsed held item id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemRef<'a> {
    pub op_id: &'a str,
    pub part: Part,
}

/// Whether a review id names a held item at all (the event-version dispatch, D-536): its shape is
/// [`parse_item`]'s question.
pub fn is_item(review_id: &str) -> bool {
    review_id.starts_with(ITEM_PREFIX)
}

/// §8.1's item id grammar. `None` for anything else, including an op id that is not an id.
pub fn parse_item(id: &str) -> Option<ItemRef<'_>> {
    let rest = id.strip_prefix(ITEM_PREFIX)?;
    let (op_id, part) = match rest.split_once('#') {
        None => (rest, Part::Whole),
        Some((op_id, "lineage")) => (op_id, Part::Lineage),
        Some((op_id, "unsettled")) => (op_id, Part::Unsettled),
        Some((op_id, "restored")) => (op_id, Part::Restored),
        Some((op_id, key)) => {
            let mut it = key.splitn(3, ':');
            let (Some(t), Some(subject_id), Some(layer_id)) = (it.next(), it.next(), it.next()) else { return None };
            let subject_type = match t {
                "member" => SubjectType::Member,
                "group" => SubjectType::Group,
                "state" => SubjectType::State,
                _ => return None,
            };
            if subject_id.is_empty() || layer_id.is_empty() {
                return None;
            }
            (op_id, Part::Locked { subject_type, subject_id: subject_id.into(), layer_id: layer_id.into() })
        }
    };
    crate::id::is_valid_id(op_id).then_some(ItemRef { op_id, part })
}

/// The item id of `part` of `op_id`.
pub fn item_id(op_id: &str, part: &Part) -> String {
    match part {
        Part::Whole => format!("{ITEM_PREFIX}{op_id}"),
        Part::Lineage => format!("{ITEM_PREFIX}{op_id}#lineage"),
        Part::Unsettled => format!("{ITEM_PREFIX}{op_id}#unsettled"),
        Part::Restored => format!("{ITEM_PREFIX}{op_id}#restored"),
        Part::Locked { subject_type, subject_id, layer_id } => {
            let t = match subject_type {
                SubjectType::Member => "member",
                SubjectType::Group => "group",
                SubjectType::State => "state",
            };
            format!("{ITEM_PREFIX}{op_id}#{t}:{subject_id}:{layer_id}")
        }
    }
}

/// `front.review_resolve` v2's payload rules (§3.2, §8.5), for `op::validate_new`: the first
/// problem, or `None`.
pub fn resolution_problem(payload: &serde_json::Value) -> Option<String> {
    let Some(p) = payload.as_object() else { return Some("a held resolution is a JSON object".into()) };
    if let Some(k) = p.keys().find(|k| !matches!(k.as_str(), "review_id" | "resolution" | "by" | "companion_action")) {
        return Some(format!("{k} is not a held resolution field"));
    }
    let Some(item) = p.get("review_id").and_then(|v| v.as_str()).and_then(parse_item) else {
        return Some("review_id must be a held item id".into());
    };
    let resolution = p.get("resolution").and_then(|v| v.as_str()).unwrap_or_default();
    if !RESOLUTIONS.contains(&resolution) {
        return Some(format!("resolution must be one of {}", RESOLUTIONS.join(", ")));
    }
    if item.part == Part::Lineage && resolution == "apply" {
        return Some("a lineage item is placed (replaced), never applied under its old id".into());
    }
    if item.part == Part::Restored && !matches!(resolution, "apply" | "discard" | "hold") {
        return Some("a restored item only accepts apply, discard, or hold".into());
    }
    if matches!(item.part, Part::Locked { .. }) && resolution == "erase" {
        return Some("a locked item's op was applied, so it cannot be erased".into());
    }
    match p.get("by") {
        None if resolution == "replaced" => return Some("replaced names its replacements in by".into()),
        None => {}
        Some(_) if resolution != "replaced" => return Some("by goes only with replaced".into()),
        Some(by) => {
            let Some(ids) = by.as_array() else { return Some("by must be a list of op ids".into()) };
            // §8.5: `by` "may be empty only for explicitly dropping an ended entry"
            if ids.is_empty() && item.part != Part::Lineage {
                return Some("an empty by only drops an ended lineage entry".into());
            }
            if ids.len() > MAX_IDS {
                return Some(format!("by names at most {MAX_IDS} ops"));
            }
            let mut seen = BTreeSet::new();
            for id in ids {
                if !id.as_str().is_some_and(|s| crate::id::is_valid_id(s) && seen.insert(s)) {
                    return Some("by must be a list of different op ids".into());
                }
            }
        }
    }
    match p.get("companion_action") {
        None => None,
        Some(v) if v.as_str() == Some("release") && resolution == "discard" && item.part == Part::Whole => None,
        Some(_) => Some("companion_action is \"release\", only when discarding a held remap".into()),
    }
}

/// An `erase` refused because its op was applied, once at least: it is part of the history (§8.7).
pub const ALREADY_APPLIED: &str = "already_applied";
/// A replacement refused because the change it is for was deleted for good meanwhile (§8.7).
pub const ALREADY_ERASED: &str = "already_erased";
/// Why an erase of an op this account doesn't have is refused, whoever has it.
pub const NO_SUCH_CHANGE: &str = "no such held change";
/// Why a restore copy of an erase is refused where its op was not erased (D-544).
pub const NOT_DELETED_HERE: &str = "that change is not deleted on this server";
/// Why a placement for an erased op is refused.
pub const REPLACES_ERASED: &str = "the change this was placed for is deleted for good";
/// Why a pushed held-erase marker (`op::is_held_erased`) is refused: only the server's own erase writes it.
pub const MARKER_IS_THE_SERVERS: &str = "a change is deleted for good by the server only";

/// Whether `o` is a "Delete forever": a `front.review_resolve` v2 with `resolution: "erase"` (§8.7).
/// The held op it is about is its [`parse_item`]'s.
pub fn is_erase(o: &Op) -> bool {
    o.kind == "front.review_resolve" && o.v == 2 && o.payload["resolution"] == "erase"
}

/// Whether the person decided about the held change `change` again after they made `erase` (§8.7), so that
/// the erase is no longer their last word: `o` is another decision about any of its items, whatever it says,
/// and stands over the erase in the order an item's decisions have ([`wins`]: its clock, not when it
/// arrived). A purged decision no longer says what it was about, so one from after the erase counts too.
pub fn answers_after(o: &Op, erase: &Op, change: &str) -> bool {
    o.kind == "front.review_resolve"
        && o.v != 1
        && !is_erase(o)
        && wins((o.hlc, &o.id), Some((erase.hlc, &erase.id)))
        && (crate::op::is_purged(&o.payload)
            || o.payload["review_id"].as_str().and_then(parse_item).is_some_and(|i| i.op_id == change))
}

/// The held ops whose items `o` was placed for: `front.change` v2's `replaces`, else none.
pub fn replaced_ops(o: &Op) -> impl Iterator<Item = &str> {
    let items = if o.kind == "front.change" { o.payload["replaces"].as_array() } else { None };
    items.into_iter().flatten().filter_map(|i| parse_item(i.as_str()?).map(|r| r.op_id))
}

/// `front.change` v2's `replaces` (§3.2): a non-empty list of at most [`MAX_IDS`] different held
/// item ids. The first problem, or `None`.
pub fn replaces_problem(replaces: &serde_json::Value) -> Option<String> {
    let Some(ids) = replaces.as_array() else { return Some("replaces must be a list of held item ids".into()) };
    if ids.is_empty() || ids.len() > MAX_IDS {
        return Some(format!("replaces names 1 to {MAX_IDS} held items"));
    }
    let mut seen = BTreeSet::new();
    for id in ids {
        if !id.as_str().is_some_and(|s| parse_item(s).is_some_and(|i| i.part != Part::Restored) && seen.insert(s)) {
            return Some("replaces must be a list of different held item ids".into());
        }
    }
    None
}

// ─── the ledger ──────────────────────────────────────────────────────────────

/// Why an item is held (§8.1). Step 2 produces `late` (late and concurrent remaps) and `lineage`;
/// `locked` and `unsettled` come with I6 and I5.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Late,
    Locked,
    Unsettled,
    Lineage,
    Restored,
}

/// One item's winning resolution (§8.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    Apply,
    Discard,
    Hold,
    Replaced,
    Erase,
}

impl Resolution {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "apply" => Self::Apply,
            "discard" => Self::Discard,
            "hold" => Self::Hold,
            "replaced" => Self::Replaced,
            "erase" => Self::Erase,
            _ => return None,
        })
    }
}

/// What an op's items combine to (§8.1's precedence).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Outcome {
    /// An accepted `erase` (D-262): the op is purged.
    Erased,
    /// Some item discarded: out of every fold, in Trash.
    Trash,
    /// Some item waits or is on hold (or a lineage item was "applied", which it cannot be): out,
    /// in "Waiting for you".
    Waiting,
    /// The replacements in `by` fold in the op's place (the winning `replaced` item's list).
    Replaced { by: Vec<String> },
    /// Every item applied: the op folds as itself.
    Applied,
}

/// One held item (§8.1), as the server keeps it in `front_held`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldItem {
    pub item_id: String,
    pub op_id: String,
    /// The held op's kind (`remap.create`, `front.change`, `front.switch`, …).
    pub kind: String,
    /// The front a held front op is on (Body for legacy ops); none for a remap.
    #[serde(default)]
    pub front_id: Option<String>,
    pub reason: Reason,
    /// `late`: the ops it clashed with (sorted ids). `lineage`: the member ids it names that have
    /// no single heir at its time (sorted).
    pub detail: Vec<String>,
    /// The op whose judgment decided this item: the held op itself (at its ingest), or the
    /// resolution that applied a held remap (a `lineage` item found then, §4.10).
    pub decided_by: String,
    /// Decided at the op's own ingest (D-262's condition 1, §8.7).
    pub at_ingest: bool,
    /// The winning resolution, if any (LWW by canonical (HLC, id) per item).
    #[serde(default)]
    pub resolution: Option<Resolution>,
    /// The op that wrote the winning resolution.
    #[serde(default)]
    pub resolution_op: Option<String>,
    /// The winning resolution's `by` (with `replaced`).
    pub by: Vec<String>,
}

/// What a rebuild must be handed back so that no verdict depends on the `seq` values or the arrival
/// order a restore gives the log (SYNC §7.3 renumbers every seq; Astra's r3 carry-over to I2a2a).
/// Every verdict is keyed by op ids, and a pinned op is never judged again:
///
/// - `t_held_op`, `t_held`: the op whose `identity.holds_on = true` set `T_held` (§8.2), and the
///   seq it had then. That epoch stays: a rebuild never moves `T_held` to the op's new seq, and
///   every acked op it does not find in `judged` arrived after the turn-on.
/// - `judged`: every acked op the ledger read (front presence and control ops, remaps, reversals,
///   resolutions), with the `seq` it had then. [`fold`] decides nothing about one of these again.
/// - `before`: those of them at or before `T_held` (§8.2: never held, frozen evidence).
/// - `items`: every item, with its reason, detail and `decided_by` (one of `judged`). A rebuild
///   starts from all of them, before it reads any op, so no pinned item depends on which op a
///   reordered restore happens to make the trigger.
/// - `applied`: every held op whose §8.1 combination ever folded it or something in its place
///   (D-262's condition 2, §8.7): once applied, always applied, whatever order a rebuild sees.
/// - `ever_won`: every acked resolution that ever won its item's register in `seq` order (D-262's
///   condition 3); a rebuild's transient winners never count.
///
/// I2a2a persists exactly this outside the disposable projection (`front_held` rows are `items`;
/// the preserved original seq per op is `judged`, with `before`; `identity_ledger_checkpoint` holds
/// `t_held_op`, `t_held`, `applied` and `ever_won`), and keeps an op a restore brought back without
/// evidence (absent from `judged`, so judged afresh as a new arrival after the turn-on) out of
/// D-262 erase and publication until reconciled.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    #[serde(default)]
    pub t_held_op: Option<String>,
    #[serde(default)]
    pub t_held: Option<i64>,
    #[serde(default)]
    pub t_held_unproven: bool,
    #[serde(default)]
    pub through_seq: Option<i64>,
    #[serde(default)]
    pub erase_fence_seq: i64,
    #[serde(default)]
    pub quarantined: bool,
    #[serde(default)]
    pub unproven_ranges: Vec<(i64, i64)>,
    #[serde(default)]
    pub judged: BTreeMap<String, i64>,
    #[serde(default)]
    pub before: BTreeSet<String>,
    #[serde(default)]
    pub items: BTreeMap<String, Pinned>,
    #[serde(default)]
    pub applied: BTreeSet<String>,
    #[serde(default)]
    pub ever_won: BTreeSet<String>,
}

/// Coalesce a sequence of `seq`s into sorted, disjoint inclusive `(lo, hi)` ranges.
pub fn merge_ranges(seqs: impl IntoIterator<Item = i64>) -> Vec<(i64, i64)> {
    let mut vals: Vec<i64> = seqs.into_iter().collect();
    vals.sort_unstable();
    vals.dedup();
    let mut out: Vec<(i64, i64)> = Vec::new();
    for s in vals {
        if let Some(last) = out.last_mut()
            && s <= last.1.saturating_add(1)
        {
            if s > last.1 {
                last.1 = s;
            }
        } else {
            out.push((s, s));
        }
    }
    out
}

/// Whether `seq` falls within any inclusive `(lo, hi)` range in `ranges`.
pub fn in_ranges(ranges: &[(i64, i64)], seq: i64) -> bool {
    ranges.iter().any(|&(lo, hi)| lo <= seq && seq <= hi)
}

/// One item as [`Evidence`] pins it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pinned {
    pub op_id: String,
    pub kind: String,
    #[serde(default)]
    pub front_id: Option<String>,
    pub reason: Reason,
    #[serde(default)]
    pub detail: Vec<String>,
    pub decided_by: String,
}

/// The ledger's answer for one account.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ledger {
    /// `T_held` (§8.2): the seq of the account's first accepted account-scoped
    /// `identity.holds_on = true`, in the epoch it was first decided (a rebuild keeps the evidence's).
    /// Nothing at or before it is ever held.
    #[serde(default)]
    pub t_held: Option<i64>,
    /// Every item, sorted by item id.
    pub items: Vec<HeldItem>,
    /// Each held op's combination.
    pub outcomes: BTreeMap<String, Outcome>,
    /// What the front fold leaves out and takes in ([`crate::front_history::fold_masked`]).
    pub mask: Mask,
    /// Held ops proven never applied (D-262, §8.7): the only ops `erase` may purge.
    pub never_applied: BTreeSet<String>,
    /// The highest acked seq this ledger judged (the append guard's ledger watermark).
    #[serde(default)]
    pub through: Option<i64>,
    pub evidence: Evidence,
    /// The remap entities this ledger keeps out of every lineage (held, discarded or erased).
    #[serde(default)]
    pub remap_out: BTreeSet<String>,
    /// `remap.reverse` op ids excluded from lineage (quarantined, discarded, erased, or uncertain).
    #[serde(default)]
    pub excluded_reversals: BTreeSet<String>,
    /// Effective `reversed` boolean for remap entities touched by an excluded `remap.reverse`.
    #[serde(default)]
    pub reversed_overrides: BTreeMap<String, bool>,
    /// Whether this account's held evidence failed integrity validation (fail closed).
    #[serde(default)]
    pub quarantined: bool,
    /// Dual publication-safe fold mask (a): without unconfirmed unproven contributions.
    #[serde(default)]
    pub pub_without_unproven: Mask,
    /// Dual publication-safe fold mask (b): with all unproven front changes, corrections, and
    /// restricting resolutions applied (whatever item they name).
    #[serde(default)]
    pub pub_with_unproven: Mask,
}

impl Ledger {
    /// Whether any op or remap **other than `op`** is treated differently by the readers of `self`
    /// than of `before`, the ledger without `op`: held, let in, placed, or reversed otherwise. Then
    /// nothing derived from the earlier ops may be appended to; it is derived again.
    pub fn shifts(&self, before: &Ledger, op: &Op) -> bool {
        // two differences: the clients' compact set (map.rs) has no `symmetric_difference`
        let others = |m: &'_ BTreeSet<String>, n: &'_ BTreeSet<String>| {
            m.difference(n).chain(n.difference(m)).any(|id| *id != op.id)
        };
        let mask = |a: &Mask, b: &Mask| others(&a.out, &b.out) || others(&a.selected, &b.selected);
        self.quarantined != before.quarantined
            || mask(&self.mask, &before.mask)
            || mask(&self.pub_without_unproven, &before.pub_without_unproven)
            || mask(&self.pub_with_unproven, &before.pub_with_unproven)
            || self.remap_out != before.remap_out
            || others(&self.excluded_reversals, &before.excluded_reversals)
            || self.reversed_overrides != before.reversed_overrides
    }

    /// Whether `o`, a stored op of this account, is or was part of the history: let in or placed, or folded
    /// at its own ingest and held only later, if at all (§8.7's condition 2). A quarantined ledger can't say.
    /// A copy that a device sent back after a restore, and that is held since, is not: here nobody saw it applied.
    /// (It can't be deleted for good for that very reason, but not because it is history.)
    pub fn was_applied(&self, o: &Op) -> bool {
        if crate::op::is_purged(&o.payload)
            || !is_relevant(o)
            || is_holds_on_pref(o)
            || o.kind == "front.review_resolve"
        {
            return false;
        }
        let mut items = self.items.iter().filter(|i| i.op_id == o.id).peekable();
        if items.peek().is_none() && o.payload.get("replaces").is_some() {
            return self.mask.selected.contains(&o.id);
        }
        self.evidence.applied.contains(&o.id) || items.all(|i| i.decided_by != i.op_id && i.reason != Reason::Restored)
    }

    /// [`Lineage`] with every remap this ledger keeps out (held, discarded, erased) removed and
    /// every excluded `remap.reverse` overridden to the proven winner: the remaps the account's
    /// readers may apply.
    pub fn filter_lineage(&self, mut l: Lineage) -> Lineage {
        l.remaps.retain(|r| !self.remap_out.contains(&r.id));
        for r in &mut l.remaps {
            if let Some(&rev) = self.reversed_overrides.get(&r.id) {
                r.reversed = rev;
            }
        }
        l
    }
}

/// Safe publishable presence for one front, computed by [`publication_fold`] (D-443, D-544).
/// `name` is `None` when the two publication folds disagree on a front's name (Opus L1, Astra H2).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicationFront {
    #[serde(default)]
    pub name: Option<String>,
    pub effective: Vec<Presence>,
    pub notifications: Vec<Presence>,
    /// The layers this front notifies about in both folds; `None`: all of them.
    #[serde(default)]
    pub notification_layers: Option<BTreeSet<String>>,
}

/// Everything about an account's fronts that may leave the account ([`publication_fold`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Publication {
    pub fronts: BTreeMap<String, PublicationFront>,
    /// Layer id to name, only where both folds give the same name.
    pub layers: BTreeMap<String, String>,
}

impl Publication {
    /// The publication of one fold: what [`publication_fold`] gives when both its folds are this one.
    pub fn of(current: crate::front_projection::Current) -> Publication {
        let crate::front_projection::Current { mut system, resolved } = current;
        let fronts = resolved
            .into_iter()
            .filter(|(_, f)| !f.deleted)
            .map(|(id, f)| {
                let notification_layers = system.fronts.get_mut(&id).and_then(|f| f.notification_layers.take());
                let (effective, notifications) = (f.effective, f.notifications);
                (id, PublicationFront { name: Some(f.name), effective, notifications, notification_layers })
            })
            .collect();
        Publication { fronts, layers: system.layers.into_iter().map(|(id, l)| (id, l.name)).collect() }
    }

    /// The publication of the two folds [`publication_fold`] makes: `with` is the fold under
    /// `pub_with_unproven`, `None` when that mask equals `pub_without_unproven`.
    pub fn of_folds(
        without: crate::front_projection::Current,
        with: Option<crate::front_projection::Current>,
    ) -> Publication {
        let without = Publication::of(without);
        match with {
            Some(with) => without.both(Publication::of(with)),
            None => without,
        }
    }

    /// What both publications say.
    fn both(self, mut other: Publication) -> Publication {
        let mut fronts = BTreeMap::new();
        for (id, a) in self.fronts {
            let Some(b) = other.fronts.remove(&id) else { continue };
            let front = PublicationFront {
                name: if a.name == b.name { a.name } else { None },
                effective: intersect_presence(&a.effective, &b.effective),
                notifications: intersect_presence(&a.notifications, &b.notifications),
                notification_layers: match (a.notification_layers, b.notification_layers) {
                    (Some(a), Some(b)) => Some(a.intersection(&b).cloned().collect()),
                    (a, b) => a.or(b),
                },
            };
            fronts.insert(id, front);
        }
        let mut layers = self.layers;
        layers.retain(|id, name| other.layers.get(id) == Some(name));
        Publication { fronts, layers }
    }
}

fn intersect_presence(a: &[Presence], b: &[Presence]) -> Vec<Presence> {
    a.iter().filter(|entry| b.contains(entry)).cloned().collect()
}

/// Dual publication-safe fold (D-443 choke point, D-544):
/// Publishes an entry only if it is current in both folds and both agree on its published fields:
/// (a) without unconfirmed unproven contributions, and (b) with every unproven `front.*` change,
/// correction (`retract`/`amend`/`unretract`), and restricting resolution (`discard`, `hold`,
/// `replaced`, `erase`) applied, whatever item they name. Fails closed (empty) when `quarantined`.
pub fn publication_fold<'a>(account: &str, ops: impl IntoIterator<Item = &'a Op>, ledger: &Ledger) -> Publication {
    if ledger.quarantined {
        return Publication::default();
    }
    let ops: Vec<&Op> = ops.into_iter().collect();
    let fold = |mask: &Mask| {
        let f = front_history::fold_masked(account, ops.iter().copied(), mask);
        crate::front_projection::Current { system: f.system, resolved: f.resolved }
    };
    let with = (ledger.pub_without_unproven != ledger.pub_with_unproven).then(|| fold(&ledger.pub_with_unproven));
    Publication::of_folds(fold(&ledger.pub_without_unproven), with)
}

/// A front presence write the ledger knows (§8.2's M, §4.10's old-id op).
struct Front {
    id: String,
    kind: String,
    seq: Option<i64>,
    device: String,
    front: String,
    /// The write as recorded; [`State::read`] applies its winning amendment.
    change: Change,
    at: i64,
    /// A replacement's `replaces` (§8.5); empty for every ordinary op.
    replaces: Vec<String>,
}

/// The correction of a write that counts (an amendment, or retract/unretract), on the write's own
/// front, chosen as the history fold chooses it ([`front_history::supersedes`]).
struct Correction<T> {
    hlc: Hlc,
    op_id: String,
    value: T,
}

/// The corrections of the account's switches that count, by the front and the write they correct.
#[derive(Default)]
struct Corrections {
    retracted: BTreeMap<(String, String), Correction<bool>>,
    amended: BTreeMap<(String, String), Correction<Change>>,
}

impl Corrections {
    fn take(&mut self, e: &Event) {
        fn put<T>(all: &mut BTreeMap<(String, String), Correction<T>>, e: &Event, target: &str, value: T) {
            let key = (e.front_id.clone(), target.to_string());
            if all.get(&key).is_none_or(|r| front_history::supersedes((e.hlc, &e.id), (r.hlc, &r.op_id))) {
                all.insert(key, Correction { hlc: e.hlc, op_id: e.id.clone(), value });
            }
        }
        match &e.action {
            Action::Change(Change::Retract { target_op_id }) => put(&mut self.retracted, e, target_op_id, true),
            Action::Change(Change::Unretract { target_op_id }) => put(&mut self.retracted, e, target_op_id, false),
            Action::Change(c @ Change::Amend { target_op_id, .. }) => {
                put(&mut self.amended, e, target_op_id, c.clone())
            }
            _ => {}
        }
    }

    fn is_retracted(&self, front: &str, id: &str) -> bool {
        self.retracted.get(&(front.to_string(), id.to_string())).is_some_and(|r| r.value)
    }

    /// The write `id` as the history fold reads it: after its winning amendment (Astra r2 H3), and the time it
    /// counts at.
    fn read<'a>(&self, front: &str, id: &str, change: &'a Change, at: i64) -> (Cow<'a, Change>, i64) {
        let amend = self.amended.get(&(front.to_string(), id.to_string())).map(|a| &a.value);
        front_history::amended(change, at, amend)
    }
}

/// A switch as it counts (§4.10, §8.5): what a card for it says and what placing it starts from, never the op's
/// own payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Counted {
    pub at: i64,
    pub change: Change,
    /// It is in Trash.
    pub retracted: bool,
}

/// Those of `ids` that are switches among `ops`, the account's ops as its ledger folds them, read as the ledger
/// reads them ([`Corrections`]).
pub fn counted(account: &str, ops: &[&Op], ids: &BTreeSet<String>) -> BTreeMap<String, Counted> {
    let mut corrections = Corrections::default();
    let mut writes = Vec::new();
    for o in ops {
        let named = ids.contains(&o.id);
        let corrects = || o.payload["target_op_id"].as_str().is_some_and(|t| ids.contains(t));
        if crate::op::is_purged(&o.payload) || !(o.kind.starts_with("front.") && (named || corrects())) {
            continue;
        }
        let Ok(Some(e)) = Event::from_op(account, o) else { continue };
        corrections.take(&e);
        if named {
            writes.push(e);
        }
    }
    let mut out = BTreeMap::new();
    for e in writes {
        let Action::Change(change) = &e.action else { continue };
        if change.is_presence() {
            let (change, at) = corrections.read(&e.front_id, &e.id, change, e.occurred_at);
            let retracted = corrections.is_retracted(&e.front_id, &e.id);
            out.insert(e.id.clone(), Counted { at, change: change.into_owned(), retracted });
        }
    }
    out
}

struct RemapOp {
    op_id: String,
    seq: Option<i64>,
    seen: i64,
    device: String,
    remap: Remap,
    companions: bool,
}

/// An LWW register by canonical (HLC, id): the greater HLC wins, the smaller id an equal clock
/// (as `front::review_resolutions`).
fn wins(new: (Hlc, &str), old: Option<(Hlc, &str)>) -> bool {
    old.is_none_or(|(h, id)| new.0 > h || (new.0 == h && new.1 < id))
}

struct Reg {
    hlc: Hlc,
    op_id: String,
    resolution: Resolution,
    by: Vec<String>,
}

struct ReverseOp {
    op_id: String,
    entity: String,
    hlc: Hlc,
    reversed: bool,
}

#[derive(Default)]
struct State<'a> {
    account: String,
    fronts: Vec<Front>,
    remaps: Vec<RemapOp>,
    remap_at: BTreeMap<String, usize>,
    reverse_ops: Vec<ReverseOp>,
    reverse_at: BTreeMap<String, usize>,
    reversed: BTreeMap<String, (Hlc, String, bool)>,
    corrections: Corrections,
    regs: BTreeMap<String, Reg>,
    items: BTreeMap<String, HeldItem>,
    by_op: BTreeMap<String, Vec<String>>,
    /// Remaps that participated in the lineage after their last judgment (for §4.10's
    /// "when a held remap is applied").
    participating: BTreeSet<String>,
    applied: BTreeSet<String>,
    ever_won: BTreeSet<String>,
    /// Ops applied, and resolutions that won, only through ops not yet acked: shown on the writing
    /// device, never evidence (a rejected op never happened; Astra r2 M3).
    provisional: BTreeSet<String>,
    t_held: Option<i64>,
    t_held_unproven: bool,
    erase_fence_seq: i64,
    quarantined: bool,
    /// The evidence pins the turn-on (in-memory renumbered `judged` mode): every acked op not in
    /// `judged` arrived after the turn-on.
    epoch_on: bool,
    judged: BTreeMap<String, i64>,
    before: BTreeSet<String>,
    /// Unproven op ids in this fold (not already pinned in `evidence.judged`).
    unproven_ids: BTreeSet<String>,
    /// Current `seq` of every acked op in this fold.
    op_seq: BTreeMap<String, i64>,
    /// Quarantined-unproven `front.*` ops (for dual publication fold mask (a)).
    unproven_front_ops: BTreeSet<String>,
    /// First quarantined-unproven restricting resolution per target op id (Rule 2 order-independent).
    unproven_restricting_by_op: BTreeMap<String, String>,
    /// All quarantined-unproven restricting resolutions (for dual publication fold mask (b)).
    unproven_restricting_regs: Vec<(String, Hlc, String, Resolution, Vec<String>)>,
    /// Op ids that already had a persisted item in `evidence.items` before this fold.
    pinned_item_ops: BTreeSet<String>,
    /// Op ids in this fold carrying the D-262 held-erase marker (`op::is_held_erased`, E1).
    /// An `erase` register counts only when its target is in this set.
    held_erased: BTreeSet<String>,
    evidence: Option<&'a Evidence>,
    /// The ops are the account's frontier ([`fold_frontier`]), not its whole log.
    frontier: bool,
    /// A frontier fold reached a step that reads every switch: its answer is not this fold's.
    needs_whole: bool,
}

impl State<'_> {
    /// The guard of the frontier fold: a step about to read **every** front op of the account (not
    /// one it looks up by id) asks this first. In a frontier fold the answer is "stop": the old
    /// switches left out could change what the step finds, so the caller folds the whole log.
    fn reads_every_switch(&mut self) -> bool {
        self.needs_whole |= self.frontier;
        self.frontier
    }

    fn outcome(&self, op: &str) -> Outcome {
        let Some(ids) = self.by_op.get(op) else { return Outcome::Applied };
        let regs: Vec<(&String, Option<&Reg>)> = ids.iter().map(|i| (i, self.regs.get(i))).collect();
        let has = |r: Resolution| regs.iter().any(|(_, g)| g.is_some_and(|g| g.resolution == r));
        if has(Resolution::Erase) {
            return Outcome::Erased;
        }
        if has(Resolution::Discard) {
            return Outcome::Trash;
        }
        // a lineage item offers no apply (§8.1): it waits until placed
        let waits = regs.iter().any(|(id, g)| match g {
            None => true,
            Some(g) => {
                g.resolution == Resolution::Hold
                    || (g.resolution == Resolution::Apply && self.items[*id].reason == Reason::Lineage)
            }
        });
        if waits {
            return Outcome::Waiting;
        }
        match self.replacement(op) {
            Some((_, g)) => Outcome::Replaced { by: g.by.clone() },
            None => Outcome::Applied,
        }
    }

    /// `op`'s winning `replaced` item and its register: the greatest (HLC, item id) (§8.1).
    fn replacement(&self, op: &str) -> Option<(&str, &Reg)> {
        self.by_op
            .get(op)?
            .iter()
            .filter_map(|id| {
                self.regs.get(id).filter(|g| g.resolution == Resolution::Replaced).map(|g| (id.as_str(), g))
            })
            .max_by(|a, b| (a.1.hlc, a.0).cmp(&(b.1.hlc, b.0)))
    }

    /// §8.5: the replacement set `by` of `item` is all here, each op a replacement naming `item`
    /// (none enters the history before the last one arrives, Astra r2 M2).
    fn complete(&self, item: &str, by: &[String]) -> bool {
        by.iter().all(|b| self.fronts.iter().any(|g| g.id == *b && g.replaces.iter().any(|r| r == item)))
    }

    /// `op` is replaced and a non-empty, complete replacement set folds in its place (§8.7's
    /// "anything in its place").
    fn replaced_in_place(&self, op: &str) -> bool {
        matches!(self.outcome(op), Outcome::Replaced { .. })
            && self.replacement(op).is_some_and(|(item, g)| !g.by.is_empty() && self.complete(item, &g.by))
    }

    fn front_participates(&self, f: &Front) -> bool {
        if self.corrections.is_retracted(&f.front, &f.id) {
            return false;
        }
        if !f.replaces.is_empty() {
            return self.selected(f);
        }
        self.outcome(&f.id) == Outcome::Applied
    }

    /// Whether the winning `replaced` resolution of an item this replacement names lists it, and
    /// its whole set is here.
    fn selected(&self, f: &Front) -> bool {
        f.replaces.iter().filter_map(|i| parse_item(i)).any(|item| {
            matches!(self.outcome(item.op_id), Outcome::Replaced { .. })
                && self.replacement(item.op_id).is_some_and(|(won, g)| {
                    f.replaces.iter().any(|r| r == won) && g.by.contains(&f.id) && self.complete(won, &g.by)
                })
        })
    }

    fn remap_participates(&self, r: &RemapOp) -> bool {
        !self.reversed.get(&r.remap.id).is_some_and(|v| v.2) && self.outcome(&r.op_id) == Outcome::Applied
    }

    fn lineage(&self, without: Option<&str>) -> Lineage {
        Lineage {
            remaps: self
                .remaps
                .iter()
                .filter(|r| Some(r.op_id.as_str()) != without && self.remap_participates(r))
                .map(|r| r.remap.clone())
                .collect(),
        }
    }

    /// The member ids `f` names as it counts, and the time it counts at ([`Corrections::read`]).
    fn read(&self, f: &Front) -> (Vec<String>, i64) {
        let (change, at) = self.corrections.read(&f.front, &f.id, &f.change, f.at);
        (members(&change), at)
    }

    /// The members `f` names that have no single heir under `prefix` at its time (§4.10).
    fn ambiguous(&self, f: &Front, prefix: &Lineage) -> Vec<String> {
        if prefix.remaps.is_empty() {
            return Vec::new();
        }
        let (members, at) = self.read(f);
        sorted_unique(members.iter().filter(|x| lineage::resolve(prefix, x, at, at, Reading::Current).ids.len() != 1))
    }

    /// Whether `op_id` is unproven in this fold.
    fn is_unproven_id(&self, op_id: &str) -> bool {
        self.unproven_ids.contains(op_id)
    }

    /// Whether an unproven op is subject to D-544 narrow quarantine rules 2–5:
    /// requires active `t_held`, unproven provenance, and either `t_held_unproven` or `seq > t_held`.
    fn is_quarantined_unproven(&self, op_id: &str, seq: Option<i64>) -> bool {
        let Some(t) = self.t_held else { return false };
        self.unproven_ids.contains(op_id) && (self.t_held_unproven || seq.is_some_and(|s| s > t))
    }

    /// Before the turn-on, or at or before `T_held`, nothing is judged (§8.2, §4.11); an op without
    /// a `seq` never is. Under pinned `judged` evidence every acked op not in `judged` is new.
    fn judges(&self, seq: Option<i64>) -> bool {
        seq.is_some_and(|s| self.epoch_on || self.t_held.is_some_and(|t| s > t))
    }

    /// Whether an op is at or before the turn-on (§8.2): as the evidence pinned it, whatever seq a
    /// restore gave it.
    fn before_turn_on(&self, op: &str, seq: Option<i64>) -> bool {
        if self.is_quarantined_unproven(op, seq) {
            return false;
        }
        match self.evidence {
            Some(ev) if ev.judged.contains_key(op) => ev.before.contains(op),
            Some(ev) if !self.is_unproven_id(op) && ev.through_seq.is_some_and(|th| seq.is_some_and(|s| s <= th)) => {
                self.t_held.is_none_or(|t| seq.is_none_or(|s| s <= t))
            }
            _ => !self.judges(seq),
        }
    }

    /// The ledger read `op`: what a rebuild is handed back. A pinned op keeps what it had.
    /// Unproven ops are never added to live `judged`.
    fn consider(&mut self, op: &str, seq: Option<i64>) {
        if self.is_unproven_id(op) {
            return;
        }
        if let Some(ev) = self.evidence
            && let Some(&original) = ev.judged.get(op)
        {
            self.judged.insert(op.into(), original);
            if ev.before.contains(op) {
                self.before.insert(op.into());
            }
            return;
        }
        if let Some(s) = seq {
            self.judged.insert(op.into(), s);
            if !self.judges(seq) {
                self.before.insert(op.into());
            }
        }
    }

    fn add_item(&mut self, op_id: &str, kind: &str, front: Option<String>, part: Part, detail: Vec<String>, by: &str) {
        let reason = match part {
            Part::Whole => Reason::Late,
            Part::Lineage => Reason::Lineage,
            Part::Unsettled => Reason::Unsettled,
            Part::Locked { .. } => Reason::Locked,
            Part::Restored => Reason::Restored,
        };
        let item_id = item_id(op_id, &part);
        if self.items.contains_key(&item_id) {
            return;
        }
        let at_ingest = op_id == by && reason != Reason::Restored && !self.is_unproven_id(op_id);
        self.items.insert(
            item_id.clone(),
            HeldItem {
                item_id: item_id.clone(),
                op_id: op_id.into(),
                kind: kind.into(),
                front_id: front,
                reason,
                detail,
                decided_by: by.into(),
                at_ingest,
                resolution: None,
                resolution_op: None,
                by: Vec::new(),
            },
        );
        self.by_op.entry(op_id.into()).or_default().push(item_id);
    }

    /// Every item the evidence pins for an op in this log, before any op is read (Astra r2 H1).
    fn hydrate(&mut self, ops: &[&Op]) {
        let Some(ev) = self.evidence else { return };
        let present: BTreeSet<&str> =
            ops.iter().filter(|o| !crate::op::is_purged(&o.payload)).map(|o| o.id.as_str()).collect();
        for (item_id, p) in &ev.items {
            self.pinned_item_ops.insert(p.op_id.clone());
            let Some(item) = parse_item(item_id) else { continue };
            if present.contains(p.op_id.as_str()) {
                self.add_item(&p.op_id, &p.kind, p.front_id.clone(), item.part, p.detail.clone(), &p.decided_by);
            }
        }
    }

    /// The evidence decided `op` already (live-judged): nothing about it is judged again.
    fn pinned(&self, op: &str, seq: Option<i64>) -> bool {
        if self.is_unproven_id(op) {
            return false;
        }
        let Some(ev) = self.evidence else { return false };
        if ev.judged.contains_key(op) {
            return true;
        }
        ev.through_seq.is_some_and(|th| seq.is_some_and(|s| s <= th))
    }

    /// Recompute the winning `remap.reverse` for `entity` over all participating reversal ops
    /// (excluding quarantined/discarded/erased ones) on both entering and leaving `apply`.
    fn recompute_reversed(&mut self, entity: &str) {
        let excluded: BTreeSet<String> = self
            .reverse_ops
            .iter()
            .filter(|r| r.entity == entity && self.outcome(&r.op_id) != Outcome::Applied)
            .map(|r| r.op_id.clone())
            .collect();
        let best = lineage::winning_reversal(
            self.reverse_ops.iter().filter(|r| r.entity == entity).map(|r| (r.hlc, r.op_id.as_str(), r.reversed)),
            &excluded,
        );
        match best {
            Some(win) => {
                self.reversed.insert(entity.into(), win);
            }
            None => {
                self.reversed.remove(entity);
            }
        }
    }

    /// After `op`'s items or registers changed: §8.7's "ever applied", and §4.10's lineage holds
    /// when a held remap starts to apply. A pinned `decider` changes neither: what it did is in the
    /// evidence, and a reordered restore may show it a transient state it never saw.
    fn settle(&mut self, op: &str, decider: &str, seq: Option<i64>) {
        let fresh = !self.pinned(decider, seq);
        // Opus H1: a pinned op that had NO persisted held item at `through_seq` folded cleanly at
        // its own ingest, so record it in `applied` just as full replay does — if a later remap or
        // correction creates a retroactive item for it, live and replay agree on `applied`.
        let folded_without_item =
            self.evidence.is_some() && self.pinned(op, seq) && op == decider && !self.pinned_item_ops.contains(op);
        if fresh || folded_without_item {
            let folds = match self.outcome(op) {
                Outcome::Applied => true,
                Outcome::Replaced { .. } => self.replaced_in_place(op),
                _ => false,
            };
            if folds {
                let into = if seq.is_some() { &mut self.applied } else { &mut self.provisional };
                into.insert(op.into());
            }
        }
        if let Some(&ri) = self.reverse_at.get(op) {
            let entity = self.reverse_ops[ri].entity.clone();
            self.recompute_reversed(&entity);
            if let Some(remap_op) = self.remaps.iter().find(|r| r.remap.id == entity).map(|r| r.op_id.clone()) {
                self.settle(&remap_op, decider, seq);
            }
            return;
        }
        let Some(&i) = self.remap_at.get(op) else { return };
        let now = self.remap_participates(&self.remaps[i]);
        let was = self.participating.contains(op);
        if now && !was {
            self.participating.insert(op.into());
            if fresh && self.by_op.contains_key(op) {
                self.reconcile(i, decider, seq);
            }
        } else if !now && was {
            self.participating.remove(op);
        }
    }

    /// §4.10 "apply": a held remap now applies, so every front op after `T_held` and before this
    /// point whose reading it changes, and which then has no single heir, is held `lineage`. An op at
    /// or before `T_held` keeps its recorded reading (§8.2: never retroactively held).
    fn reconcile(&mut self, remap: usize, decider: &str, seq: Option<i64>) {
        let Some(seq) = seq else { return };
        if !self.judges(Some(seq)) || self.reads_every_switch() {
            return;
        }
        let op_id = self.remaps[remap].op_id.clone();
        let with = self.lineage(None);
        let without = self.lineage(Some(&op_id));
        let mut found = Vec::new();
        for f in &self.fronts {
            let Some(s) = f.seq else { continue };
            if s >= seq || self.before_turn_on(&f.id, f.seq) || !f.replaces.is_empty() || !self.front_participates(f) {
                continue;
            }
            let (members, at) = self.read(f);
            let detail: Vec<String> = sorted_unique(members.iter().filter(|x| {
                let now = lineage::resolve(&with, x, at, at, Reading::Current).ids;
                now.len() != 1 && now != lineage::resolve(&without, x, at, at, Reading::Current).ids
            }));
            if !detail.is_empty() {
                found.push((f.id.clone(), f.kind.clone(), f.front.clone(), detail));
            }
        }
        self.consider(decider, Some(seq));
        for (id, kind, front, detail) in found {
            self.add_item(&id, &kind, Some(front), Part::Lineage, detail, decider);
        }
    }

    /// §4.10 on a correction (Astra r2 H2, H3): an unretract puts a switch back, an amendment
    /// changes whom it names or when. Either re-judges it under the lineage it now reads through, so
    /// an ambiguous switch is held for placement, never silently restored under its old id. A
    /// switch at or before `T_held` keeps its recorded reading (§8.2); a pinned correction's items
    /// are in the evidence.
    fn recheck(&mut self, target: &str, front: &str, decider: &str, seq: Option<i64>) {
        let fresh = !self.pinned(decider, seq);
        self.consider(decider, seq);
        if !fresh || !(self.judges(seq) || self.is_quarantined_unproven(decider, seq)) {
            return;
        }
        let Some(f) = self.fronts.iter().find(|f| f.id == target && f.front == front) else { return };
        if !f.replaces.is_empty() || self.before_turn_on(&f.id, f.seq) || !self.front_participates(f) {
            return;
        }
        let detail = self.ambiguous(f, &self.lineage(None));
        if detail.is_empty() {
            return;
        }
        let (id, kind, front) = (f.id.clone(), f.kind.clone(), f.front.clone());
        self.add_item(&id, &kind, Some(front), Part::Lineage, detail, decider);
        self.settle(&id, decider, seq);
    }
}

fn sorted_unique<'a>(ids: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    ids.into_iter().cloned().collect::<BTreeSet<_>>().into_iter().collect()
}

/// The member ids a presence change names.
pub(crate) fn members(change: &Change) -> Vec<String> {
    let member = |t: &SubjectType, id: &str| (*t == SubjectType::Member).then(|| id.to_string());
    match change {
        Change::Switch { entries, .. } => {
            entries.iter().filter_map(|e| member(&e.subject_type, &e.subject_id)).collect()
        }
        Change::Add { entry, .. } => member(&entry.subject_type, &entry.subject_id).into_iter().collect(),
        Change::Remove { subject_type, subject_id, .. } | Change::Update { subject_type, subject_id, .. } => {
            member(subject_type, subject_id).into_iter().collect()
        }
        _ => Vec::new(),
    }
}

/// Whom two remaps clash over (§4.3): those one of them changes and the other names, as its maintainer too (§4.5).
/// Nobody: they don't clash.
pub(crate) fn touching(a: &Remap, b: &Remap) -> Vec<String> {
    let mut out = Vec::new();
    for (one, other) in [(a, b), (b, a)] {
        let named = |id: &String| {
            other.maintainer.as_ref() == Some(id)
                || other.entries.iter().any(|e| e.from.contains(id) || e.to.contains(id))
        };
        for id in one.entries.iter().flat_map(|e| e.from.iter()) {
            if named(id) && !out.contains(id) {
                out.push(id.clone());
            }
        }
    }
    out
}

/// Whom of those `r` changes a switch at `at` naming `members` is about (§4.10): by name, or as who `lineage` reads them
/// as then. Nobody: the two don't clash.
pub(crate) fn naming(r: &Remap, members: &[String], at: i64, lineage: &Lineage) -> Vec<String> {
    let mut out = Vec::new();
    if at < r.effective_at || r.until_at.is_some_and(|u| at >= u) {
        return out;
    }
    for x in members {
        let mut read = lineage::resolve(lineage, x, at, at, Reading::Current).ids;
        read.push(x.clone());
        for id in read {
            if r.entries.iter().any(|e| e.from.contains(&id)) && !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out
}

/// §8.1–§8.7 over one account's ops: judge every acked op after `T_held` once, in `seq` order,
/// against its frozen prefix, fold every item's resolutions, and combine them. `evidence` is what an
/// earlier fold pinned ([`Ledger::evidence`]); pass `Evidence::default()` for a first fold. Ops
/// without a `seq` are never judged (they show provisionally where they were written); their
/// resolutions count after every acked op, as the writing device sees them.
pub fn fold<'a>(account: &str, ops: impl IntoIterator<Item = &'a Op>, evidence: &Evidence) -> Ledger {
    fold_ops_with_unproven(account, ops.into_iter().collect(), evidence, &BTreeSet::new())
}

/// Like [`fold`], additionally treating any op id in `unproven` (not already pinned in
/// `evidence.judged`) as unproven provenance alongside `evidence.unproven_ranges` (D-544).
pub fn fold_with_unproven<'a>(
    account: &str,
    ops: impl IntoIterator<Item = &'a Op>,
    evidence: &Evidence,
    unproven: &BTreeSet<String>,
) -> Ledger {
    fold_ops_with_unproven(account, ops.into_iter().collect(), evidence, unproven)
}

// ─── the frontier (I2a2a S1) ─────────────────────────────────────────────────

/// A frontier fold reached a step that reads every switch of the account (a fresh `remap.create`'s
/// clash test, or a held remap that starts to apply): fold the whole log instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NeedsWhole;

/// [`fold_with_unproven`] over the account's **frontier**: the ops that can still change an answer,
/// given evidence the server stored (`through_seq` set, no `judged`). The frontier is the union of
/// 1. every op the evidence names: the turn-on, each item's op and `decided_by`, the ever-applied
///    ops and the ever-winning resolutions;
/// 2. every `remap.create` and `remap.reverse`, every `front.*` op at a version other than 1, every
///    unproven or restored `front.*` op, and every `identity.holds_on` pref with its tombstones;
/// 3. every op past `through_seq`, the one being written among them;
/// 4. every op an op of the frontier names ([`frontier_names`]);
/// 5. every correction (a `front.*` op with that `target_op_id`) of a `front.*` op of the frontier;
///
/// closed under 4 and 5. What is left out is proven, v1, at or before `through_seq`, holds no item
/// and is named by nothing in the frontier. The fold never judges such an op again, and finds it
/// otherwise only by looking it up by an id the frontier names (rules 4, 5) or by reading every
/// switch: there it stops with [`NeedsWhole`]. Its answer is then the whole fold's, but for
/// `evidence.judged` and `before` (fewer entries) and `never_applied` (empty: erasing asks the whole
/// fold).
pub fn fold_frontier<'a>(
    account: &str,
    frontier: impl IntoIterator<Item = &'a Op>,
    evidence: &Evidence,
    unproven: &BTreeSet<String>,
) -> Result<Ledger, NeedsWhole> {
    fold_inner(account, frontier.into_iter().collect(), evidence, unproven, true)
}

/// The op ids `o` names that a frontier holding `o` holds too (rule 4 of [`fold_frontier`]): a
/// correction's target, a resolution's item and `by`, a replacement's items. Ids only, unchecked.
pub fn frontier_names(o: &Op) -> Vec<String> {
    let p = &o.payload;
    let text = |v: &Value| v.as_str().map(String::from);
    let items = |v: &Value| v.as_str().and_then(parse_item).map(|i| i.op_id.to_string());
    let mut out: Vec<String> = Vec::new();
    out.extend(p.get("target_op_id").and_then(text));
    out.extend(p.get("review_id").and_then(items));
    out.extend(p.get("replaces").and_then(Value::as_array).into_iter().flatten().filter_map(items));
    out.extend(p.get("by").and_then(Value::as_array).into_iter().flatten().filter_map(text));
    out.sort();
    out.dedup();
    out
}

fn is_deciding_kind(kind: &str) -> bool {
    kind.starts_with("front.") || kind.starts_with("remap.")
}

/// Whether an op can move its account's held ledger: an account-scope front or remap op, or an
/// account-wide `identity.holds_on = true` (§8.2). The one answer (D-443): the server's ledger hook
/// and evidence frames, and a device's staging (I2a2a step 4) ask it.
pub fn is_relevant(o: &Op) -> bool {
    o.scope.starts_with("account:")
        && (is_deciding_kind(&o.kind)
            || (o.kind == "pref.set"
                && o.v == 1
                && o.payload.get("key").and_then(Value::as_str) == Some(HOLDS_ON)
                && o.payload.get("value") == Some(&Value::Bool(true))
                && o.payload.get("device").and_then(Value::as_str) == Some("")))
}

/// Whether `o` turns held review on for its account (§8.2), as a device writes it: the one front or remap op
/// of the account that waits for nothing ([`waits_for_turn_on`]).
pub fn is_turn_on(o: &Op) -> bool {
    o.kind == "pref.set" && is_relevant(o)
}

/// Whether `o` is judged by the held ledger of an account that has it on: while the turn-on is on its way, a
/// device sends none of these (§8.2's barrier, D-551).
pub fn waits_for_turn_on(o: &Op) -> bool {
    is_deciding_kind(&o.kind) && o.scope.starts_with("account:")
}

/// Whether "Delete forever" (§8.7) can have reached `o` on a device of `account`: a ledger op in that
/// account's own scope. The one answer (D-443, D-553) to where the marked tombstone
/// ([`crate::op::is_held_erased`]) is final: anywhere else, a space's messages above all, it is a tombstone
/// like any other. `None`: the account is not known yet (no Welcome); a device is only ever given the
/// account scope of its own account.
pub fn erase_reaches(o: &Op, account: Option<&str>) -> bool {
    waits_for_turn_on(o) && account.is_none_or(|a| o.scope.strip_prefix("account:") == Some(a))
}

fn is_holds_on_pref(o: &Op) -> bool {
    !crate::op::is_purged(&o.payload)
        && o.kind == "pref.set"
        && o.v == 1
        && o.seq.is_some()
        && matches!(crate::op::validate(o), Ok(crate::op::Known::Yes(_)))
        && o.payload["key"] == HOLDS_ON
        && o.payload["value"] == Value::Bool(true)
        && o.payload["device"] == ""
}

/// D-546: a purged `pref.set` tombstone counts as a possible lost activation ONLY when it carries
/// `key == "identity.holds_on"`. Pre-0049 bare tombstones and unrelated purged prefs do not.
pub fn is_purged_holds_on_pref(o: &Op) -> bool {
    o.kind == "pref.set"
        && crate::op::is_purged(&o.payload)
        && o.payload.get(crate::op::PREF_TOMBSTONE_KEY).and_then(Value::as_str) == Some(HOLDS_ON)
}

/// Validate account-bound evidence and rebuild the held ledger under D-544 narrow quarantine.
///
/// Accepts a purged `t_held_op` tombstone (keeping `t_held` pinned) and a purged `decided_by`
/// tombstone only when same-account and of a valid deciding `op.kind` (`front.*`, `remap.*`,
/// `front.review_resolve`), dropping purged `pin.op_id`s cleanly.
pub fn restore_evidence(
    account: &str,
    ops: &[Op],
    evidence: &Evidence,
    restored: &BTreeSet<String>,
) -> Result<Ledger, &'static str> {
    let refs: Vec<&Op> = ops.iter().collect();
    restore_evidence_refs(account, &refs, evidence, restored)
}

/// [`restore_evidence`] over borrowed ops (a device folds its store's ops without copying them).
pub fn restore_evidence_refs(
    account: &str,
    ops: &[&Op],
    evidence: &Evidence,
    restored: &BTreeSet<String>,
) -> Result<Ledger, &'static str> {
    let pins = checked_pins(account, ops, evidence)?;
    Ok(fold_ops_with_unproven(account, ops.to_vec(), &pins, restored))
}

/// [`restore_evidence`] over the account's **frontier** instead of its whole log (I2a2a S1): the
/// same checks, then [`fold_frontier`]. Every op the evidence names is in a frontier, so the checks
/// see the rows they would see in the whole log.
pub fn restore_frontier(
    account: &str,
    frontier: &[Op],
    evidence: &Evidence,
    restored: &BTreeSet<String>,
) -> Result<Result<Ledger, NeedsWhole>, &'static str> {
    let refs: Vec<&Op> = frontier.iter().collect();
    restore_frontier_refs(account, &refs, evidence, restored)
}

/// [`restore_frontier`] over borrowed ops: what a device folds for an ordinary change (I2a2a step 4
/// review M4), its frontier chosen by [`frontier_of`].
pub fn restore_frontier_refs(
    account: &str,
    frontier: &[&Op],
    evidence: &Evidence,
    restored: &BTreeSet<String>,
) -> Result<Result<Ledger, NeedsWhole>, &'static str> {
    let pins = checked_pins(account, frontier, evidence)?;
    Ok(fold_inner(account, frontier.to_vec(), &pins, restored, true))
}

/// The ops `evidence` names (rule 1 of [`fold_frontier`]): a log without one of them cannot fold it
/// ([`restore_evidence`] refuses).
pub fn evidence_names(evidence: &Evidence) -> BTreeSet<&str> {
    let mut named: BTreeSet<&str> = BTreeSet::new();
    named.extend(evidence.t_held_op.iter().map(String::as_str));
    for p in evidence.items.values() {
        named.insert(p.op_id.as_str());
        named.insert(p.decided_by.as_str());
    }
    named.extend(evidence.applied.iter().map(String::as_str));
    named.extend(evidence.ever_won.iter().map(String::as_str));
    named
}

/// The frontier of [`fold_frontier`] chosen from an account's whole log, as the server's
/// `held::load_frontier` chooses it from its indexes (its rules 1 to 5, closed under 4 and 5): what
/// a device folds instead of its whole log. `log` is the account scope's ops, in any order; the
/// frontier keeps it. One pass over the log, then lookups only for the ids the frontier names.
pub fn frontier_of<'a>(log: &[&'a Op], evidence: &Evidence, unproven: &BTreeSet<String>) -> Vec<&'a Op> {
    let through = evidence.through_seq.unwrap_or(i64::MIN);
    let is_unproven =
        |o: &Op| unproven.contains(&o.id) || o.seq.is_some_and(|s| in_ranges(&evidence.unproven_ranges, s));
    let named = evidence_names(evidence);
    let mut set: BTreeSet<&str> = BTreeSet::new();
    let mut work: Vec<&'a Op> = Vec::new();
    // corrections by the op they correct (rule 5), and every op by id once a name needs it (rule 4)
    let mut corrections: BTreeMap<&str, Vec<&'a Op>> = BTreeMap::new();
    for &o in log {
        if o.kind.starts_with("front.")
            && let Some(t) = o.payload.get("target_op_id").and_then(Value::as_str)
        {
            corrections.entry(t).or_default().push(o);
        }
        let rule2 = matches!(o.kind.as_str(), "remap.create" | "remap.reverse")
            || o.kind == "pref.set"
            || (o.kind.starts_with("front.") && (o.v != 1 || is_unproven(o)));
        if named.contains(o.id.as_str()) || rule2 || o.seq.is_none_or(|s| s > through) {
            set.insert(o.id.as_str());
            work.push(o);
        }
    }
    let mut by_id: Option<BTreeMap<&str, &'a Op>> = None;
    while let Some(o) = work.pop() {
        let names = frontier_names(o);
        if !names.is_empty() {
            let index = by_id.get_or_insert_with(|| log.iter().map(|x| (x.id.as_str(), *x)).collect());
            for n in &names {
                if let Some(&x) = index.get(n.as_str())
                    && set.insert(x.id.as_str())
                {
                    work.push(x);
                }
            }
        }
        if o.kind.starts_with("front.") {
            for &c in corrections.get(o.id.as_str()).into_iter().flatten() {
                if set.insert(c.id.as_str()) {
                    work.push(c);
                }
            }
        }
    }
    log.iter().filter(|o| set.contains(o.id.as_str())).copied().collect()
}

/// The evidence as [`restore_evidence`] folds it: bound to rows of this account's log, with what a
/// purge took out of it dropped.
fn checked_pins(account: &str, ops: &[&Op], evidence: &Evidence) -> Result<Evidence, &'static str> {
    let scope = format!("account:{account}");
    let rows: BTreeMap<&str, &Op> = ops.iter().filter(|o| o.scope == scope).map(|o| (o.id.as_str(), *o)).collect();
    let bound = |id: &str| rows.get(id).copied().ok_or("held evidence outside account log");
    let mut pins = evidence.clone();
    let mut removed = BTreeSet::new();
    let has_judged = !pins.judged.is_empty();

    for (id, seq) in &pins.judged {
        let o = bound(id)?;
        if *seq <= 0 || o.seq.is_none() || !is_deciding_kind(&o.kind) {
            return Err("invalid held sequence binding");
        }
        if crate::op::is_purged(&o.payload) {
            removed.insert(id.clone());
        }
    }
    match (&pins.t_held_op, pins.t_held) {
        (None, None) => {
            if pins.t_held_unproven {
                return Err("incomplete held watermark");
            }
        }
        (Some(id), Some(seq)) if seq > 0 => {
            let o = bound(id)?;
            if o.kind != "pref.set" {
                return Err("invalid held watermark");
            }
            if !crate::op::is_purged(&o.payload)
                && (o.payload["key"] != HOLDS_ON || o.payload["value"] != true || o.payload["device"] != "")
            {
                return Err("invalid held watermark");
            }
        }
        _ => return Err("incomplete held watermark"),
    }
    if has_judged {
        for id in pins.before.iter().chain(&pins.applied).chain(&pins.ever_won) {
            if !pins.judged.contains_key(id) {
                return Err("missing held judgment");
            }
        }
    } else {
        for id in &pins.applied {
            let o = bound(id)?;
            if !is_deciding_kind(&o.kind) {
                return Err("invalid held applied binding");
            }
            if crate::op::is_purged(&o.payload) {
                removed.insert(id.clone());
            }
        }
        for id in &pins.ever_won {
            let o = bound(id)?;
            if o.kind != "front.review_resolve" {
                return Err("invalid held win binding");
            }
            if crate::op::is_purged(&o.payload) {
                removed.insert(id.clone());
            }
        }
    }
    for (key, pin) in &pins.items {
        let item = parse_item(key).ok_or("invalid held item")?;
        let o = bound(&pin.op_id)?;
        let decider = bound(&pin.decided_by)?;
        let valid_pair = matches!(
            (item.part, pin.reason),
            (Part::Whole, Reason::Late)
                | (Part::Lineage, Reason::Lineage)
                | (Part::Unsettled, Reason::Unsettled)
                | (Part::Locked { .. }, Reason::Locked)
                | (Part::Restored, Reason::Restored)
        );
        if item.op_id != pin.op_id
            || pin.kind != o.kind
            || !is_deciding_kind(&o.kind)
            || !is_deciding_kind(&decider.kind)
            || !valid_pair
        {
            return Err("invalid held item binding");
        }
        if has_judged
            && pin.reason != Reason::Restored
            && (!pins.judged.contains_key(&pin.op_id)
                || pins.before.contains(&pin.op_id)
                || (!crate::op::is_purged(&decider.payload) && !pins.judged.contains_key(&pin.decided_by)))
        {
            return Err("invalid held item binding");
        }
        if crate::op::is_purged(&o.payload) {
            removed.insert(pin.op_id.clone());
        }
    }
    pins.items.retain(|_, p| !removed.contains(&p.op_id));
    for id in removed {
        pins.judged.remove(&id);
        pins.before.remove(&id);
        pins.applied.remove(&id);
        pins.ever_won.remove(&id);
    }
    Ok(pins)
}

fn fold_ops_with_unproven(account: &str, ops: Vec<&Op>, evidence: &Evidence, unproven: &BTreeSet<String>) -> Ledger {
    let folded = fold_inner(account, ops, evidence, unproven, false);
    folded.unwrap_or_else(|_| unreachable!("only a frontier stops"))
}

// not generic, so the web core carries one copy (NOTES.md, R25)
fn fold_inner(
    account: &str,
    ops: Vec<&Op>,
    evidence: &Evidence,
    unproven: &BTreeSet<String>,
    frontier: bool,
) -> Result<Ledger, NeedsWhole> {
    // A frontier leaves out only proven ops at or before `through_seq`; without that watermark, or
    // with seq-free pins (`judged`) or a quarantine that trusts nothing, it stands for nothing.
    if frontier && (evidence.through_seq.is_none() || !evidence.judged.is_empty() || evidence.quarantined) {
        return Err(NeedsWhole);
    }
    let scope = format!("account:{account}");
    let mut ops: Vec<&Op> = crate::model::dedupe(ops.into_iter().filter(|o| o.scope == scope));
    crate::sort::by(&mut ops, |a, b| {
        (a.seq.is_none(), a.seq, a.hlc, &a.id).cmp(&(b.seq.is_none(), b.seq, b.hlc, &b.id))
    });
    let pinned = !evidence.judged.is_empty()
        || evidence.t_held_op.is_some()
        || evidence.through_seq.is_some()
        || evidence.quarantined;
    let mut st = State {
        account: account.into(),
        erase_fence_seq: evidence.erase_fence_seq,
        quarantined: evidence.quarantined,
        evidence: pinned.then_some(evidence),
        frontier,
        ..State::default()
    };
    st.applied = evidence.applied.clone();
    st.ever_won = evidence.ever_won.clone();

    for o in &ops {
        if crate::op::is_held_erased(&o.payload) {
            st.held_erased.insert(o.id.clone());
        }
        if let Some(s) = o.seq {
            st.op_seq.insert(o.id.clone(), s);
        }
        if !evidence.judged.contains_key(&o.id)
            && (unproven.contains(&o.id) || o.seq.is_some_and(|s| in_ranges(&evidence.unproven_ranges, s)))
        {
            st.unproven_ids.insert(o.id.clone());
        }
    }

    // the turn-on keeps its epoch (§8.2): a restore's seqs never move it
    let mut t_held_op = evidence.t_held_op.clone();
    if t_held_op.is_some() {
        st.t_held = evidence.t_held;
        st.t_held_unproven = evidence.t_held_unproven;
        st.epoch_on = !evidence.judged.is_empty();
    } else if let Some(first_on) = ops.iter().find(|o| is_holds_on_pref(o)) {
        st.t_held = first_on.seq;
        st.t_held_unproven = st.unproven_ids.contains(&first_on.id);
        t_held_op = Some(first_on.id.clone());
    }

    st.hydrate(&ops);
    let mut through = None;
    for o in &ops {
        if o.seq.is_some() {
            through = o.seq;
        }
        step(&mut st, o, &mut t_held_op);
        if st.needs_whole {
            return Err(NeedsWhole);
        }
    }
    if frontier {
        // the last op judged may be one the frontier left out: the watermark keeps it
        through = through.max(evidence.through_seq);
    }
    Ok(finish(st, &ops, t_held_op, through, evidence.through_seq.is_some()))
}

fn step(st: &mut State, o: &Op, t_held_op: &mut Option<String>) {
    if crate::op::is_purged(&o.payload) {
        return;
    }
    // an op at a version this core does not know is stored and forwarded, never read (DATA_MODEL
    // §2): front events ask `Event::from_op`, resolutions their v2 shape, the rest `op::validate`
    let known = || matches!(crate::op::validate(o), Ok(crate::op::Known::Yes(_)));
    match o.kind.as_str() {
        "pref.set" | "remap.create" | "remap.reverse" if !known() => {}
        "pref.set" => {
            if st.t_held.is_none() && !st.epoch_on && is_holds_on_pref(o) {
                st.t_held = o.seq;
                st.t_held_unproven = st.unproven_ids.contains(&o.id);
                *t_held_op = Some(o.id.clone());
            }
        }
        "remap.create" => remap_create(st, o),
        "remap.reverse" => {
            let Some(entity) = o.entity() else { return };
            if lineage::reverse_problem(&o.payload).is_some() {
                return;
            }
            if st.is_quarantined_unproven(&o.id, o.seq) {
                st.add_item(&o.id, &o.kind, None, Part::Restored, Vec::new(), &o.id);
            } else {
                st.consider(&o.id, o.seq);
            }
            let value = o.payload["reversed"] == Value::Bool(true);
            let idx = st.reverse_ops.len();
            st.reverse_ops.push(ReverseOp { op_id: o.id.clone(), entity: entity.into(), hlc: o.hlc, reversed: value });
            st.reverse_at.insert(o.id.clone(), idx);
            // its own outcome first (a decision may have let it in before it came), then its remap's
            st.settle(&o.id, &o.id, o.seq);
        }
        "front.review_resolve" if o.v == 2 => resolve(st, o),
        k if k.starts_with("front.") => front_op(st, o),
        _ => {}
    }
}

fn remap_create(st: &mut State, o: &Op) {
    let Some(entity) = o.entity() else { return };
    if lineage::create_problem(&o.payload).is_some() || st.remaps.iter().any(|r| r.remap.id == entity) {
        return;
    }
    let Ok(mut remap) = crate::json::from_value::<Remap>(o.payload.clone()) else { return };
    remap.id = entity.into();
    remap.hlc = o.hlc;
    remap.reversed = false;
    let r = RemapOp {
        op_id: o.id.clone(),
        seq: o.seq,
        seen: o.seen_seq,
        device: device(o),
        companions: !remap.companion_ids.is_empty(),
        remap,
    };
    if st.is_quarantined_unproven(&o.id, o.seq) {
        st.add_item(&o.id, &o.kind, None, Part::Restored, Vec::new(), &o.id);
    } else {
        // §4.3 and §4.10: the later of two concurrent remaps whose members touch, and a remap that
        // arrives after other devices' switches recorded meanwhile name its members, are held `late`
        if !st.pinned(&o.id, o.seq) && st.judges(o.seq) {
            if st.reads_every_switch() {
                return;
            }
            let s = o.seq.unwrap_or_default();
            let unseen = |seq: Option<i64>, dev: &str| seq.is_some_and(|m| r.seen < m && m < s) && dev != r.device;
            let mut clash: Vec<String> = st
                .remaps
                .iter()
                .filter(|q| {
                    unseen(q.seq, &q.device) && st.remap_participates(q) && !touching(&r.remap, &q.remap).is_empty()
                })
                .map(|q| q.op_id.clone())
                .collect();
            let prefix = st.lineage(None);
            for f in &st.fronts {
                if !unseen(f.seq, &f.device) || !st.front_participates(f) {
                    continue;
                }
                let (members, at) = st.read(f);
                if !naming(&r.remap, &members, at, &prefix).is_empty() {
                    clash.push(f.id.clone());
                }
            }
            if !clash.is_empty() {
                let detail = sorted_unique(clash.iter());
                st.add_item(&o.id, &o.kind, None, Part::Whole, detail, &o.id);
            }
        }
        st.consider(&o.id, o.seq);
    }
    st.remap_at.insert(o.id.clone(), st.remaps.len());
    st.remaps.push(r);
    let id = o.id.clone();
    st.settle(&id, &id, o.seq);
}

fn device(o: &Op) -> String {
    o.device_id.clone().unwrap_or_else(|| format!("{:08x}", o.hlc.node))
}

fn front_op(st: &mut State, o: &Op) {
    let Ok(Some(e)) = Event::from_op(&st.account, o) else { return };
    if st.is_quarantined_unproven(&o.id, o.seq) {
        st.unproven_front_ops.insert(o.id.clone());
    }
    st.corrections.take(&e);
    let Action::Change(change) = &e.action else { return };
    match change {
        Change::Retract { .. } => st.consider(&e.id, o.seq),
        Change::Unretract { target_op_id } | Change::Amend { target_op_id, .. } => {
            st.recheck(target_op_id, &e.front_id, &e.id, o.seq);
        }
        c if c.is_presence() => presence(st, o, &e, c),
        _ => {}
    }
}

fn presence(st: &mut State, o: &Op, e: &Event, change: &Change) {
    let f = Front {
        id: e.id.clone(),
        kind: o.kind.clone(),
        seq: o.seq,
        device: e.device_id.clone(),
        front: e.front_id.clone(),
        change: change.clone(),
        at: e.occurred_at,
        replaces: e.replaces.clone(),
    };
    let quarantined_unproven = st.is_quarantined_unproven(&f.id, f.seq);
    // §4.10: a front op naming a member with no single heir at its time is held `lineage`.
    // A replacement has no item of its own (§8.7): it is placed by its resolution.
    if f.replaces.is_empty() && !st.pinned(&f.id, f.seq) && (st.judges(f.seq) || quarantined_unproven) {
        let detail = st.ambiguous(&f, &st.lineage(None));
        if !detail.is_empty() {
            st.add_item(&f.id, &f.kind, Some(f.front.clone()), Part::Lineage, detail, &f.id);
        }
    }
    // D-544 Rule 2 (arrival-order independent): if an unproven restricting resolution already
    // arrived naming an item of this unproven front op, move it back to waiting as #restored.
    if f.replaces.is_empty()
        && quarantined_unproven
        && let Some(res_id) = st.unproven_restricting_by_op.get(&f.id).cloned()
    {
        st.add_item(&f.id, &f.kind, Some(f.front.clone()), Part::Restored, Vec::new(), &res_id);
    }
    st.consider(&f.id, f.seq);
    let id = f.id.clone();
    // a replacement may complete the set that folds in a held op's place (§8.5, §8.7)
    let targets: Vec<String> = f.replaces.iter().filter_map(|i| parse_item(i)).map(|i| i.op_id.to_string()).collect();
    st.fronts.push(f);
    st.settle(&id, &id, o.seq);
    for target in sorted_unique(targets.iter()) {
        st.settle(&target, &id, o.seq);
    }
}

fn resolve(st: &mut State, o: &Op) {
    if resolution_problem(&o.payload).is_some() {
        return;
    }
    let Some(item) = o.payload["review_id"].as_str() else { return };
    let Some(parsed) = parse_item(item) else { return };
    let target = parsed.op_id.to_string();
    let Some(resolution) = o.payload["resolution"].as_str().and_then(Resolution::parse) else { return };
    // E1: an `erase` register counts only on an op carrying the held-erase marker
    // (`op::is_held_erased`); on any unmarked op (live, CLI-purged, or absent) it has no effect.
    if resolution == Resolution::Erase && !st.held_erased.contains(&target) {
        return;
    }

    // D-544 Rule 5: unproven `front.review_resolve` v2 is excluded from the own LWW register,
    // except restricting unproven `front.*` ops (Rule 2, regardless of arrival order) and hiding
    // in the dual publication-safe fold. Unproven `apply` does nothing.
    if st.is_quarantined_unproven(&o.id, o.seq) {
        if matches!(resolution, Resolution::Discard | Resolution::Hold | Resolution::Replaced | Resolution::Erase) {
            let by: Vec<String> =
                o.payload["by"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
            st.unproven_restricting_regs.push((item.into(), o.hlc, o.id.clone(), resolution, by));
            st.unproven_restricting_by_op.entry(target.clone()).or_insert_with(|| o.id.clone());
            if let Some(f) = st.fronts.iter().find(|f| f.id == target)
                && f.replaces.is_empty()
                && st.is_quarantined_unproven(&f.id, f.seq)
            {
                let (kind, front) = (f.kind.clone(), f.front.clone());
                st.add_item(&target, &kind, Some(front), Part::Restored, Vec::new(), &o.id);
                st.settle(&target, &o.id, o.seq);
            }
        }
        return;
    }

    // A decision may arrive before the op it names, and it counts from its own place in the log on.
    // So nothing here may depend on whether the target is there *now*: a live ledger judges the
    // decision before the target arrives, a replay has the whole log in hand. What the prefix alone
    // decides (a release needs its remap) is read back from the evidence, not asked again.
    if o.payload.get("companion_action").is_some() {
        let counts =
            if st.pinned(&o.id, o.seq) { st.ever_won.contains(&o.id) } else { st.remap_at.contains_key(&target) };
        if !counts {
            return;
        }
    }

    st.consider(&o.id, o.seq);
    // the register is order-independent; "ever won" is a fact of the original seq order, pinned
    if !wins((o.hlc, &o.id), st.regs.get(item).map(|r| (r.hlc, r.op_id.as_str()))) {
        return;
    }
    let by: Vec<String> =
        o.payload["by"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
    if resolution == Resolution::Replaced && by.is_empty() {
        // A restored register keeps its original decision even if its target now arrives later.
        if st.pinned(&o.id, o.seq) {
            if !st.ever_won.contains(&o.id) {
                return;
            }
        } else {
            let Some(held) = st.items.get(item) else { return };
            let Some(f) = st.fronts.iter().find(|f| f.id == target) else { return };
            let (members, at) = st.read(f);
            let prefix = st.lineage(None);
            if held.detail.is_empty()
                || !held
                    .detail
                    .iter()
                    .all(|id| members.contains(id) && lineage::resolve(&prefix, id, at, at, Reading::Current).ended)
            {
                return;
            }
        }
    }
    st.regs.insert(item.into(), Reg { hlc: o.hlc, op_id: o.id.clone(), resolution, by });
    if o.seq.is_none() {
        st.provisional.insert(o.id.clone());
    } else if !st.pinned(&o.id, o.seq) {
        st.ever_won.insert(o.id.clone());
    }
    if st.items.contains_key(item) {
        st.settle(&target, &o.id, o.seq);
    }
}

/// The candidates that no op of the log is built on (§8.7, 3). An op names a candidate by its id or an item of
/// it, anywhere in what it says, or by being about the remap it makes (`candidates`: id, remap). A decision
/// about its own items doesn't count, nor does the `by` of one that never `won`; but any op that is unproven
/// does, whatever it is (D-544).
///
/// One pass over the log, whatever the number of candidates: each id an op says is looked up.
fn unnamed(
    ops: &[&Op],
    mut candidates: BTreeMap<&str, Option<&str>>,
    unproven: &dyn Fn(&str) -> bool,
    won: &dyn Fn(&str) -> bool,
) -> BTreeSet<String> {
    let mut makers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (op, entity) in &candidates {
        if let Some(entity) = entity {
            makers.entry(entity).or_default().push(op);
        }
    }
    for p in ops {
        if candidates.is_empty() {
            break;
        }
        if p.kind == "front.review_resolve" && p.v == 2 && !unproven(&p.id) {
            if won(&p.id) {
                let mut own: Vec<&str> = Vec::new();
                if let Some(review) = p.payload["review_id"].as_str() {
                    item_ops(review, &mut |id| own.push(id));
                }
                each_named(&p.payload["by"], &mut |id| {
                    if id != p.id && !own.contains(&id) {
                        candidates.remove(id);
                    }
                });
            }
            continue;
        }
        for maker in p.entity().and_then(|e| makers.get(e)).into_iter().flatten() {
            if *maker != p.id {
                candidates.remove(maker);
            }
        }
        each_named(&p.payload, &mut |id| {
            if id != p.id {
                candidates.remove(id);
            }
        });
    }
    candidates.into_keys().map(String::from).collect()
}

/// Every op id a text in `v` can stand for: the text itself, and the op of the item it is ([`item_ops`]).
fn each_named<'a>(v: &'a Value, f: &mut dyn FnMut(&'a str)) {
    match v {
        Value::String(s) => {
            f(s);
            item_ops(s, f);
        }
        Value::Array(a) => a.iter().for_each(|x| each_named(x, f)),
        Value::Object(m) => m.values().for_each(|x| each_named(x, f)),
        _ => {}
    }
}

/// The op of the item id `s`, `held:<op>` or `held:<op>#…`: what stands before each `#`, whatever an op id is.
fn item_ops<'a>(s: &'a str, f: &mut dyn FnMut(&'a str)) {
    if let Some(rest) = s.strip_prefix(ITEM_PREFIX) {
        f(rest);
        rest.match_indices('#').for_each(|(at, _)| f(&rest[..at]));
    }
}

fn finish(
    mut st: State,
    ops: &[&Op],
    t_held_op: Option<String>,
    through: Option<i64>,
    compact_through: bool,
) -> Ledger {
    let mut outcomes = BTreeMap::new();
    let mut mask = Mask::default();
    let ops_with_items: Vec<String> = st.by_op.keys().cloned().collect();
    for op in &ops_with_items {
        let outcome = st.outcome(op);
        if outcome != Outcome::Applied {
            mask.out.insert(op.clone());
        }
        outcomes.insert(op.clone(), outcome);
    }
    for f in &st.fronts {
        if !f.replaces.is_empty() && st.selected(f) {
            mask.selected.insert(f.id.clone());
        }
    }

    let mut excluded_reversals: BTreeSet<String> =
        st.reverse_ops.iter().filter(|r| st.outcome(&r.op_id) != Outcome::Applied).map(|r| r.op_id.clone()).collect();

    // Dual publication-safe masks (D-544)
    let mut pub_without_unproven = mask.clone();
    for op_id in &st.unproven_front_ops {
        let restored_id = item_id(op_id, &Part::Restored);
        let confirmed = st.regs.get(&restored_id).is_some_and(|g| g.resolution == Resolution::Apply);
        if !confirmed {
            pub_without_unproven.out.insert(op_id.clone());
        }
    }
    let mut pub_with_unproven = mask.clone();
    if !st.unproven_restricting_regs.is_empty() {
        let mut regs_b: BTreeMap<String, (Hlc, String, Resolution, Vec<String>)> =
            st.regs.iter().map(|(k, g)| (k.clone(), (g.hlc, g.op_id.clone(), g.resolution, g.by.clone()))).collect();
        for (item, hlc, res_op, res, by) in &st.unproven_restricting_regs {
            if wins((*hlc, res_op), regs_b.get(item).map(|g| (g.0, g.1.as_str()))) {
                regs_b.insert(item.clone(), (*hlc, res_op.clone(), *res, by.clone()));
            }
        }
        for (item, (_, _, res, _)) in &regs_b {
            if matches!(res, Resolution::Discard | Resolution::Hold | Resolution::Replaced | Resolution::Erase)
                && let Some(parsed) = parse_item(item)
            {
                let restored_id = item_id(parsed.op_id, &Part::Restored);
                let confirmed = st.regs.get(&restored_id).is_some_and(|g| g.resolution == Resolution::Apply);
                if !confirmed {
                    pub_with_unproven.out.insert(parsed.op_id.to_string());
                }
            }
        }
        // Opus M1: recompute `selected` from `regs_b` so an unproven discard/hold/erase beating a
        // prior `replaced` resolution removes its replacement from fold (b) and withholds it.
        pub_with_unproven.selected.clear();
        let present_fronts: BTreeSet<&str> = st.fronts.iter().map(|f| f.id.as_str()).collect();
        for f in &st.fronts {
            if f.replaces.is_empty() || pub_with_unproven.out.contains(&f.id) {
                continue;
            }
            let selected_b = f.replaces.iter().all(|item| {
                regs_b.get(item).is_some_and(|(_, _, res, by)| {
                    *res == Resolution::Replaced
                        && by.contains(&f.id)
                        && by.iter().all(|id| present_fronts.contains(id.as_str()))
                })
            });
            if selected_b {
                pub_with_unproven.selected.insert(f.id.clone());
            }
        }
    }

    // D-546 + Astra H5 quarantined fail-closed masking:
    // - Owner keeps seeing own front history and recording new switches privately (front.* ops are
    //   NOT added to `mask.out`).
    // - Followers and spaces see nothing uncertain until repair (`publication_fold` returns empty
    //   and `pub_without_unproven`/`pub_with_unproven` mask all uncertain front ops).
    // - Uncertain remaps and reversals are masked from lineage/access.
    // - Only a trustworthy original activation boundary counts as `safe_cutoff`: any unproven or
    //   purged `identity.holds_on` activation (or pre-cutoff v2 resolution/replacement) invalidates
    //   a later repeated activation as a cutoff so the entire uncertain prefix stays masked.
    if st.quarantined {
        let untrusted_activation = st.t_held_unproven
            || ops.iter().any(|o| (st.is_unproven_id(&o.id) && is_holds_on_pref(o)) || is_purged_holds_on_pref(o));
        let first_proven_on = (!untrusted_activation)
            .then(|| ops.iter().find(|o| !st.is_unproven_id(&o.id) && is_holds_on_pref(o)).and_then(|o| o.seq))
            .flatten();
        let safe_cutoff = first_proven_on.filter(|&c| {
            !ops.iter().any(|o| {
                o.seq.is_some_and(|s| s <= c)
                    && ((o.kind == "front.review_resolve" && o.v == 2) || (o.kind == "front.change" && o.v == 2))
            })
        });
        for o in ops {
            if crate::op::is_purged(&o.payload) || o.seq.is_none() {
                continue;
            }
            if safe_cutoff.is_some_and(|c| o.seq.unwrap() <= c) {
                continue;
            }
            if o.kind == "remap.create" {
                mask.out.insert(o.id.clone());
            } else if o.kind == "remap.reverse" {
                excluded_reversals.insert(o.id.clone());
            } else if o.kind.starts_with("front.") && o.kind != "front.review_resolve" {
                pub_without_unproven.out.insert(o.id.clone());
                pub_with_unproven.out.insert(o.id.clone());
            }
        }
        pub_without_unproven.selected.clear();
        pub_with_unproven.selected.clear();
        for (op_id, out) in outcomes.iter_mut() {
            if (st.remap_at.contains_key(op_id) || st.reverse_at.contains_key(op_id))
                && (*out == Outcome::Applied || matches!(*out, Outcome::Replaced { .. }))
            {
                *out = Outcome::Waiting;
            }
        }
    }

    let mut reversed_overrides = BTreeMap::new();
    let touched_entities: BTreeSet<String> =
        st.reverse_ops.iter().filter(|r| excluded_reversals.contains(&r.op_id)).map(|r| r.entity.clone()).collect();
    for entity in touched_entities {
        let best = lineage::winning_reversal(
            st.reverse_ops.iter().filter(|r| r.entity == entity).map(|r| (r.hlc, r.op_id.as_str(), r.reversed)),
            &excluded_reversals,
        );
        reversed_overrides.insert(entity, best.is_some_and(|(_, _, rev)| rev));
    }

    // §8.7 D-262 + D-544 per-item erase blocking (all 6 conditions):
    // (1) held at own ingest, never applied, no companions, not named by proven ops (keeping
    //     proven own-resolution & never-winning-`by` exemptions);
    // (2) O is proven (!unproven);
    // (3) O.seq > erase_fence_seq;
    // (4) if t_held_unproven, O.seq > t_held;
    // (5) targeted uncertainty veto: no unproven op names O or any of O's items;
    // (6) account is not quarantined.
    let mut never_applied = BTreeSet::new();
    // whether any op names a held op is a question about every op: a frontier fold never answers it,
    // so it lets nothing be erased (I2a2c asks the whole fold)
    if !st.quarantined && !st.frontier {
        // each with the entity it makes, if it is a remap
        let mut candidates: BTreeMap<&str, Option<&str>> = BTreeMap::new();
        for op in &ops_with_items {
            if st.is_unproven_id(op) {
                continue;
            }
            let op_seq = st.op_seq.get(op).copied();
            if st.erase_fence_seq > 0 && op_seq.is_none_or(|s| s <= st.erase_fence_seq) {
                continue;
            }
            if st.t_held_unproven && op_seq.is_none_or(|s| st.t_held.is_none_or(|t| s <= t)) {
                continue;
            }
            let held_at_ingest = st.by_op[op].iter().any(|i| {
                st.items[i].at_ingest
                    && matches!(st.items[i].reason, Reason::Late | Reason::Unsettled | Reason::Lineage)
            });
            let companions = st.remap_at.get(op).is_some_and(|&i| st.remaps[i].companions);
            // a provisional apply shows the op applied on this device: not erasable while it stands
            if !held_at_ingest || companions || st.applied.contains(op) || st.provisional.contains(op) {
                continue;
            }
            candidates.insert(op, st.remap_at.get(op).map(|&i| st.remaps[i].remap.id.as_str()));
        }
        let won = |id: &str| st.ever_won.contains(id) || st.provisional.contains(id);
        never_applied = unnamed(ops, candidates, &|id| st.is_unproven_id(id), &won);
    }

    let remap_out: BTreeSet<String> =
        st.remaps.iter().filter(|r| mask.out.contains(&r.op_id)).map(|r| r.remap.id.clone()).collect();
    // the registers onto their items
    for (id, item) in st.items.iter_mut() {
        if let Some(g) = st.regs.get(id) {
            item.resolution = Some(g.resolution);
            item.resolution_op = Some(g.op_id.clone());
            item.by = g.by.clone();
        }
    }
    let unproven_ranges = merge_ranges(ops.iter().filter(|o| st.is_unproven_id(&o.id)).filter_map(|o| o.seq));
    let evidence = Evidence {
        t_held: t_held_op.as_ref().and(st.t_held),
        t_held_unproven: t_held_op.is_some() && st.t_held_unproven,
        t_held_op,
        through_seq: if compact_through { through } else { None },
        erase_fence_seq: st.erase_fence_seq,
        quarantined: st.quarantined,
        unproven_ranges,
        judged: st.judged.clone(),
        before: st.before.clone(),
        items: st
            .items
            .values()
            .map(|i| {
                (
                    i.item_id.clone(),
                    Pinned {
                        op_id: i.op_id.clone(),
                        kind: i.kind.clone(),
                        front_id: i.front_id.clone(),
                        reason: i.reason,
                        detail: i.detail.clone(),
                        decided_by: i.decided_by.clone(),
                    },
                )
            })
            .collect(),
        applied: st.applied.iter().filter(|o| st.by_op.contains_key(*o)).cloned().collect(),
        ever_won: st.ever_won.clone(),
    };
    Ledger {
        t_held: st.t_held,
        items: st.items.into_values().collect(),
        outcomes,
        mask,
        never_applied,
        through,
        evidence,
        remap_out,
        excluded_reversals,
        reversed_overrides,
        quarantined: st.quarantined,
        pub_without_unproven,
        pub_with_unproven,
    }
}

#[cfg(test)]
mod tests;
