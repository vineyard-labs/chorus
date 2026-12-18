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

use crate::map::{Map as BTreeMap, Set as BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::lineage::{self, Lineage, Reading, Remap};
use crate::front::SubjectType;
use crate::front_history::{self, Action, Change, Event, Mask};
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

/// `front.change` v2's `replaces` (§3.2): a non-empty list of at most [`MAX_IDS`] different held
/// item ids. The first problem, or `None`.
pub fn replaces_problem(replaces: &serde_json::Value) -> Option<String> {
    let Some(ids) = replaces.as_array() else { return Some("replaces must be a list of held item ids".into()) };
    if ids.is_empty() || ids.len() > MAX_IDS {
        return Some(format!("replaces names 1 to {MAX_IDS} held items"));
    }
    let mut seen = BTreeSet::new();
    for id in ids {
        if !id.as_str().is_some_and(|s| parse_item(s).is_some() && seen.insert(s)) {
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
    pub resolution: Option<Resolution>,
    /// The op that wrote the winning resolution.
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
    pub through: Option<i64>,
    pub evidence: Evidence,
    /// The remap entities this ledger keeps out of every lineage (held, discarded or erased).
    #[serde(default)]
    pub remap_out: BTreeSet<String>,
}

impl Ledger {
    /// [`Lineage`] with every remap this ledger keeps out (held, discarded, erased) removed: the
    /// remaps the account's readers may apply.
    pub fn filter_lineage(&self, mut l: Lineage) -> Lineage {
        l.remaps.retain(|r| !self.remap_out.contains(&r.id));
        l
    }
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

#[derive(Default)]
struct State<'a> {
    account: String,
    fronts: Vec<Front>,
    remaps: Vec<RemapOp>,
    remap_at: BTreeMap<String, usize>,
    reversed: BTreeMap<String, (Hlc, String, bool)>,
    retracted: BTreeMap<(String, String), Correction<bool>>,
    amended: BTreeMap<(String, String), Correction<Change>>,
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
    /// The evidence pins the turn-on: every acked op this fold judges arrived after it.
    epoch_on: bool,
    judged: BTreeMap<String, i64>,
    before: BTreeSet<String>,
    evidence: Option<&'a Evidence>,
}

impl State<'_> {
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
        if self.retracted.get(&(f.front.clone(), f.id.clone())).is_some_and(|r| r.value) {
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

    /// A write as the history fold reads it: the member ids it names after its winning amendment
    /// on its own front (Astra r2 H3), and the time it counts at.
    fn read(&self, f: &Front) -> (Vec<String>, i64) {
        let amend = self.amended.get(&(f.front.clone(), f.id.clone())).map(|a| &a.value);
        let (change, at) = front_history::amended(&f.change, f.at, amend);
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

    /// Before the turn-on, or at or before `T_held`, nothing is judged (§8.2, §4.11); an op without
    /// a `seq` never is. Under pinned evidence every acked op this fold judges is a new arrival.
    fn judges(&self, seq: Option<i64>) -> bool {
        seq.is_some_and(|s| self.epoch_on || self.t_held.is_some_and(|t| s > t))
    }

    /// Whether an op is at or before the turn-on (§8.2): as the evidence pinned it, whatever seq a
    /// restore gave it.
    fn before_turn_on(&self, op: &str, seq: Option<i64>) -> bool {
        match self.evidence {
            Some(ev) if ev.judged.contains_key(op) => ev.before.contains(op),
            _ => !self.judges(seq),
        }
    }

    /// The ledger read `op`: what a rebuild is handed back. A pinned op keeps what it had.
    fn consider(&mut self, op: &str, seq: Option<i64>) {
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
        };
        let item_id = item_id(op_id, &part);
        if self.items.contains_key(&item_id) {
            return;
        }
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
                at_ingest: op_id == by,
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
        let present: BTreeSet<&str> = ops.iter().map(|o| o.id.as_str()).collect();
        for (item_id, p) in &ev.items {
            let Some(item) = parse_item(item_id) else { continue };
            if present.contains(p.op_id.as_str()) {
                self.add_item(&p.op_id, &p.kind, p.front_id.clone(), item.part, p.detail.clone(), &p.decided_by);
            }
        }
    }

    /// The evidence decided `op` already: nothing about it is judged again.
    fn pinned(&self, op: &str) -> bool {
        self.evidence.is_some_and(|e| e.judged.contains_key(op))
    }

    /// After `op`'s items or registers changed: §8.7's "ever applied", and §4.10's lineage holds
    /// when a held remap starts to apply. A pinned `decider` changes neither: what it did is in the
    /// evidence, and a reordered restore may show it a transient state it never saw.
    fn settle(&mut self, op: &str, decider: &str, seq: Option<i64>) {
        let fresh = !self.pinned(decider);
        if fresh {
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
        if !self.judges(Some(seq)) {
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
        let fresh = !self.pinned(decider);
        self.consider(decider, seq);
        if !fresh || !self.judges(seq) {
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
fn members(change: &Change) -> Vec<String> {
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

fn touches(a: &Remap, b: &Remap) -> bool {
    let from = |r: &Remap| r.entries.iter().flat_map(|e| e.from.iter()).cloned().collect::<BTreeSet<_>>();
    let all =
        |r: &Remap| r.entries.iter().flat_map(|e| e.from.iter().chain(e.to.iter())).cloned().collect::<BTreeSet<_>>();
    !from(a).is_disjoint(&all(b)) || !from(b).is_disjoint(&all(a))
}

/// §8.1–§8.7 over one account's ops: judge every acked op after `T_held` once, in `seq` order,
/// against its frozen prefix, fold every item's resolutions, and combine them. `evidence` is what an
/// earlier fold pinned ([`Ledger::evidence`]); pass `Evidence::default()` for a first fold. Ops
/// without a `seq` are never judged (they show provisionally where they were written); their
/// resolutions count after every acked op, as the writing device sees them.
pub fn fold<'a>(account: &str, ops: impl IntoIterator<Item = &'a Op>, evidence: &Evidence) -> Ledger {
    fold_ops(account, ops.into_iter().collect(), evidence)
}

/// Rebuild from account-bound evidence. A restore push has a new local sequence number,
/// which cannot establish a verdict. Keep these writes out of the judgment prefix and
/// both public folds until a trusted pin is available. Tombstones retain their op ids.
pub fn restore_evidence(
    account: &str,
    ops: &[Op],
    evidence: &Evidence,
    restored: &BTreeSet<String>,
) -> Result<Ledger, &'static str> {
    let scope = format!("account:{account}");
    let rows: BTreeMap<_, _> = ops.iter().filter(|o| o.scope == scope).map(|o| (o.id.as_str(), o)).collect();
    let bound = |id: &str| rows.get(id).copied().ok_or("held evidence outside account log");
    let mut pins = evidence.clone();
    let mut removed = BTreeSet::new();
    for (id, seq) in &pins.judged {
        let o = bound(id)?;
        if *seq <= 0 || o.seq.is_none() || !(o.kind.starts_with("front.") || o.kind.starts_with("remap.")) {
            return Err("invalid held sequence binding");
        }
        if crate::op::is_purged(&o.payload) {
            removed.insert(id.clone());
        }
    }
    match (&pins.t_held_op, pins.t_held) {
        (None, None) => {}
        (Some(id), Some(seq)) if seq > 0 => {
            let o = bound(id)?;
            if o.kind != "pref.set"
                || o.payload["key"] != HOLDS_ON
                || o.payload["value"] != true
                || o.payload["device"] != ""
            {
                return Err("invalid held watermark");
            }
        }
        _ => return Err("incomplete held watermark"),
    }
    for id in pins.before.iter().chain(&pins.applied).chain(&pins.ever_won) {
        if !pins.judged.contains_key(id) {
            return Err("missing held judgment");
        }
    }
    for (key, pin) in &pins.items {
        let item = parse_item(key).ok_or("invalid held item")?;
        let o = bound(&pin.op_id)?;
        if item.op_id != pin.op_id
            || pin.kind != o.kind
            || !pins.judged.contains_key(&pin.op_id)
            || !pins.judged.contains_key(&pin.decided_by)
            || pins.before.contains(&pin.op_id)
            || !matches!((item.part, pin.reason), (Part::Whole, Reason::Late) | (Part::Lineage, Reason::Lineage))
        {
            return Err("invalid held item binding");
        }
    }
    pins.items.retain(|_, p| !removed.contains(&p.op_id));
    for id in removed {
        pins.judged.remove(&id);
        pins.before.remove(&id);
        pins.applied.remove(&id);
        pins.ever_won.remove(&id);
    }
    let unknown = |o: &Op| {
        restored.contains(&o.id)
            && !pins.judged.contains_key(&o.id)
            && pins.t_held_op.as_ref() != Some(&o.id)
            && !crate::op::is_purged(&o.payload)
    };
    let mut ledger = fold(account, ops.iter().filter(|o| !unknown(o)), &pins);
    for o in rows.values().filter(|o| unknown(o)) {
        if o.kind.starts_with("front.") || o.kind.starts_with("remap.") {
            ledger.mask.out.insert(o.id.clone());
            if o.kind.starts_with("remap.")
                && let Some(entity) = o.entity()
            {
                ledger.remap_out.insert(entity.into());
            }
            // An unproven resolution could have applied a different held item.
            ledger.never_applied.clear();
        }
    }
    Ok(ledger)
}

// not generic, so the web core carries one copy (NOTES.md, R25)
fn fold_ops(account: &str, ops: Vec<&Op>, evidence: &Evidence) -> Ledger {
    let scope = format!("account:{account}");
    let mut ops: Vec<&Op> = crate::model::dedupe(ops.into_iter().filter(|o| o.scope == scope));
    crate::sort::by(&mut ops, |a, b| {
        (a.seq.is_none(), a.seq, a.hlc, &a.id).cmp(&(b.seq.is_none(), b.seq, b.hlc, &b.id))
    });
    let pinned = !evidence.judged.is_empty() || evidence.t_held_op.is_some();
    let mut st = State { account: account.into(), evidence: pinned.then_some(evidence), ..State::default() };
    st.applied = evidence.applied.clone();
    st.ever_won = evidence.ever_won.clone();
    // the turn-on keeps its epoch (§8.2): a restore's seqs never move it
    let mut t_held_op = evidence.t_held_op.clone();
    if t_held_op.is_some() {
        st.t_held = evidence.t_held;
        st.epoch_on = true;
    }
    st.hydrate(&ops);
    let mut through = None;
    for o in &ops {
        if o.seq.is_some() {
            through = o.seq;
        }
        step(&mut st, o, &mut t_held_op);
    }
    finish(st, &ops, t_held_op, through)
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
            let p = &o.payload;
            if st.t_held.is_none()
                && !st.epoch_on
                && o.seq.is_some()
                && p["key"] == HOLDS_ON
                && p["value"] == Value::Bool(true)
                && p["device"] == ""
            {
                st.t_held = o.seq;
                *t_held_op = Some(o.id.clone());
            }
        }
        "remap.create" => remap_create(st, o),
        "remap.reverse" => {
            let Some(entity) = o.entity() else { return };
            if lineage::reverse_problem(&o.payload).is_some() {
                return;
            }
            st.consider(&o.id, o.seq);
            let value = o.payload["reversed"] == Value::Bool(true);
            if wins((o.hlc, &o.id), st.reversed.get(entity).map(|r| (r.0, r.1.as_str()))) {
                st.reversed.insert(entity.into(), (o.hlc, o.id.clone(), value));
            }
            if let Some(i) = st.remaps.iter().position(|r| r.remap.id == entity) {
                let op = st.remaps[i].op_id.clone();
                st.settle(&op, &o.id, o.seq);
            }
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
    let Ok(mut remap) = serde_json::from_value::<Remap>(o.payload.clone()) else { return };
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
    // §4.3 and §4.10: the later of two concurrent remaps whose members touch, and a remap that
    // arrives after other devices' switches recorded meanwhile name its members, are held `late`
    if !st.pinned(&o.id) && st.judges(o.seq) {
        let s = o.seq.unwrap_or_default();
        let unseen = |seq: Option<i64>, dev: &str| seq.is_some_and(|m| r.seen < m && m < s) && dev != r.device;
        let mut clash: Vec<String> = st
            .remaps
            .iter()
            .filter(|q| unseen(q.seq, &q.device) && st.remap_participates(q) && touches(&r.remap, &q.remap))
            .map(|q| q.op_id.clone())
            .collect();
        let from: BTreeSet<&String> = r.remap.entries.iter().flat_map(|e| e.from.iter()).collect();
        let prefix = st.lineage(None);
        for f in &st.fronts {
            if !unseen(f.seq, &f.device) || !st.front_participates(f) {
                continue;
            }
            let (members, at) = st.read(f);
            if at < r.remap.effective_at || r.remap.until_at.is_some_and(|u| at >= u) {
                continue;
            }
            let named = members.iter().any(|x| {
                from.contains(x)
                    || lineage::resolve(&prefix, x, at, at, Reading::Current).ids.iter().any(|h| from.contains(h))
            });
            if named {
                clash.push(f.id.clone());
            }
        }
        if !clash.is_empty() {
            let detail = sorted_unique(clash.iter());
            st.add_item(&o.id, &o.kind, None, Part::Whole, detail, &o.id);
        }
    }
    st.consider(&o.id, o.seq);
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
    let Action::Change(change) = &e.action else { return };
    match change {
        Change::Retract { target_op_id } | Change::Unretract { target_op_id } => {
            let value = matches!(change, Change::Retract { .. });
            let key = (e.front_id.clone(), target_op_id.clone());
            let old = st.retracted.get(&key);
            if old.is_none_or(|r| front_history::supersedes((e.hlc, &e.id), (r.hlc, &r.op_id))) {
                let c = Correction { hlc: e.hlc, op_id: e.id.clone(), value };
                st.retracted.insert(key, c);
            }
            if value {
                st.consider(&e.id, o.seq);
            } else {
                st.recheck(target_op_id, &e.front_id, &e.id, o.seq);
            }
        }
        Change::Amend { target_op_id, .. } => {
            let key = (e.front_id.clone(), target_op_id.clone());
            let old = st.amended.get(&key);
            if old.is_none_or(|r| front_history::supersedes((e.hlc, &e.id), (r.hlc, &r.op_id))) {
                let c = Correction { hlc: e.hlc, op_id: e.id.clone(), value: change.clone() };
                st.amended.insert(key, c);
            }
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
    // §4.10: a front op naming a member with no single heir at its time is held `lineage`.
    // A replacement has no item of its own (§8.7): it is placed by its resolution.
    if f.replaces.is_empty() && !st.pinned(&f.id) && st.judges(f.seq) {
        let detail = st.ambiguous(&f, &st.lineage(None));
        if !detail.is_empty() {
            st.add_item(&f.id, &f.kind, Some(f.front.clone()), Part::Lineage, detail, &f.id);
        }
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
    let Some(target) = parse_item(item).map(|i| i.op_id.to_string()) else { return };
    let Some(resolution) = o.payload["resolution"].as_str().and_then(Resolution::parse) else { return };
    st.consider(&o.id, o.seq);
    // the register is order-independent; "ever won" is a fact of the original seq order, pinned
    if !wins((o.hlc, &o.id), st.regs.get(item).map(|r| (r.hlc, r.op_id.as_str()))) {
        return;
    }
    let by: Vec<String> =
        o.payload["by"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
    if resolution == Resolution::Replaced && by.is_empty() {
        // A restored register keeps its original decision even if its target now arrives later.
        if st.pinned(&o.id) {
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
    } else if !st.pinned(&o.id) {
        st.ever_won.insert(o.id.clone());
    }
    if st.items.contains_key(item) {
        st.settle(&target, &o.id, o.seq);
    }
}

fn names(v: &Value, op: &str, item: &str) -> bool {
    match v {
        Value::String(s) => s == op || s.starts_with(item),
        Value::Array(a) => a.iter().any(|x| names(x, op, item)),
        Value::Object(m) => m.values().any(|x| names(x, op, item)),
        _ => false,
    }
}

fn finish(mut st: State, ops: &[&Op], t_held_op: Option<String>, through: Option<i64>) -> Ledger {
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
    // §8.7 D-262: held at its own ingest, never applied, not a remap with companions, and named by
    // nothing but its own items' resolutions and `by` lists of resolutions that never won
    let mut never_applied = BTreeSet::new();
    for op in &ops_with_items {
        let held_at_ingest = st.by_op[op].iter().any(|i| {
            st.items[i].at_ingest && matches!(st.items[i].reason, Reason::Late | Reason::Unsettled | Reason::Lineage)
        });
        let companions = st.remap_at.get(op).is_some_and(|&i| st.remaps[i].companions);
        // a provisional apply shows the op applied on this device: not erasable while it stands
        if !held_at_ingest || companions || st.applied.contains(op) || st.provisional.contains(op) {
            continue;
        }
        let item_prefix = format!("{ITEM_PREFIX}{op}");
        let entity = st.remap_at.get(op).map(|&i| st.remaps[i].remap.id.clone());
        let named = ops.iter().any(|p| {
            if p.id == *op {
                return false;
            }
            // a resolution names O only through a winning `by` that lists it: its own review id is
            // one of O's items (allowed) or another op's (not about O at all)
            if p.kind == "front.review_resolve" && p.v == 2 {
                let own = p.payload["review_id"].as_str().is_some_and(|r| r.starts_with(&item_prefix));
                let won = st.ever_won.contains(&p.id) || st.provisional.contains(&p.id);
                return !own && names(&p.payload["by"], op, &item_prefix) && won;
            }
            (entity.is_some() && p.entity() == entity.as_deref()) || names(&p.payload, op, &item_prefix)
        });
        if !named {
            never_applied.insert(op.clone());
        }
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
    let evidence = Evidence {
        t_held: t_held_op.as_ref().and(st.t_held),
        t_held_op,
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
    }
}
