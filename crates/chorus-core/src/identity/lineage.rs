//! Stage 1: lineage — what a recorded member id reads as at `at` (§4).
//!
//! §4.2's fold: applicable remaps in the total order (`effective_at`, `hlc`, `id`), each replacing
//! every id its entries name. `Current` answers "who is this now" (access, presence); `Record`
//! answers "whose is this record" (authorship, history, reactions, votes) and honours `past`.
//!
//! A remap is applicable at `at` when `effective_at ≤ at` and (`until_at` is null or `at <
//! until_at`) — or, for `Record` only (D-270, owner 2026-11-17), when `until_at ≤ at` and the record
//! was written inside the bounded epoch, `effective_at ≤ written_at < until_at`. So a time-bounded
//! mapping expires for access and presence at `until_at`, while a record written while it was in
//! force keeps reading through it; a record written before `effective_at` or from `until_at` on
//! reads as if the mapping had expired.

use crate::map::{Map as BTreeMap, Set as BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hlc::Hlc;
use crate::sort;

use super::Reason;

/// Which question is being asked (§4.2). `Current` is "who is this now" (access, presence);
/// `Record` is "whose is this record" (authorship, history, reactions, votes) and honours `past`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reading {
    Record,
    Current,
}

/// §4: the account's remaps, in the total order (`effective_at`, `hlc`, `id`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lineage {
    #[serde(default)]
    pub remaps: Vec<Remap>,
}

/// §4.1/§3.2 `remap.create`: the op's payload (the op's entity is `id`), and what
/// [`from_rows`] reads back from the projected rows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remap {
    /// The op's entity; never in the payload.
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub effective_at: i64,
    #[serde(default)]
    pub until_at: Option<i64>,
    #[serde(default)]
    pub scope: RemapScope,
    #[serde(default)]
    pub root: Option<String>,
    #[serde(default)]
    pub entries: Vec<RemapEntry>,
    /// §4.5: a member who keeps a private chat open that would otherwise close ([`stand_in`]), and nothing else.
    #[serde(default)]
    pub maintainer: Option<String>,
    /// Who sees the record (§4.8). Step 1 keeps every remap private (D-520, §4.11): absent, null
    /// or `{"mode":"private"}`, anything else refused by [`create_problem`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<Value>,
    /// §3.2's companion manifest: the ops confirmation writes beside the remap (member
    /// creations and archives, handles, group edits), at most [`MAX_COMPANIONS`], unique.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub companion_ids: Vec<String>,
    /// `remap.reverse` (§4.7). Never in a `remap.create` payload.
    #[serde(default)]
    pub reversed: bool,
    /// The remap's own HLC: the second key of §4.2's total order. Never in the payload.
    #[serde(default)]
    pub hlc: Hlc,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemapScope {
    #[default]
    Full,
    Partial,
    Local,
}

/// One `from` group mapped onto its `to` members in one mode (§4.1).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemapEntry {
    pub id: String,
    #[serde(default)]
    pub from: Vec<String>,
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub mode: RemapMode,
    #[serde(default)]
    pub past: Past,
    #[serde(default)]
    pub counts: Counts,
    #[serde(default)]
    pub handles: Handles,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemapMode {
    Dormant,
    Recreated,
    Replaced,
    Shared,
    #[default]
    Unknown,
    Ended,
}

/// What records written **before** the remap read as (§4.1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Past {
    #[default]
    Keep,
    Heirs,
    Both,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Counts {
    #[default]
    Merged,
    Split,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Handles {
    #[default]
    Keep,
    Pass,
}

/// §1.3, §4.2.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Heirs {
    pub ids: Vec<String>,
    pub recorded_as: Option<String>,
    pub ended: bool,
    pub why: Vec<Reason>,
}

impl Heirs {
    /// The identity: what an account with no remap answers for every id.
    pub fn identity(id: &str) -> Heirs {
        Heirs { ids: vec![id.to_string()], recorded_as: None, ended: false, why: Vec::new() }
    }
}

/// §4.2, with D-270's bounded-epoch clause for `Record`.
pub(super) fn applicable(r: &Remap, written_at: i64, at: i64, reading: Reading) -> bool {
    if r.reversed {
        return false;
    }
    let live = r.effective_at <= at && r.until_at.is_none_or(|u| at < u);
    // D-270: after a bounded remap ends, Current reads the mapping as expired, but a record written
    // while it was in force keeps reading through it at every later query time.
    let bounded = reading == Reading::Record
        && r.until_at.is_some_and(|u| u <= at && r.effective_at <= written_at && written_at < u);
    live || bounded
}

/// §4.1's table: what the matched id `x` reads as now, by mode. Dormant and unknown keep **each
/// member's own identity** — a grouped entry (two `from` ids, no `to`) must not make A read as B —
/// so they return `x`, never the whole `from` group. The one place a mode becomes heirs (D-443):
/// `remap::preview` asks this too, and `tests/choke_points.rs` fails if anything else in core does.
pub(crate) fn heirs(e: &RemapEntry, x: &str) -> Vec<String> {
    match e.mode {
        RemapMode::Dormant | RemapMode::Unknown => vec![x.to_string()],
        RemapMode::Recreated | RemapMode::Replaced => e.to.clone(),
        // Shared: the lineage is convergent, so both read as each other.
        RemapMode::Shared => e.from.iter().chain(e.to.iter()).cloned().collect(),
        RemapMode::Ended => Vec::new(),
    }
}

/// §4.2: fold the applicable remaps in their total order, one substitution step each.
pub fn resolve(l: &Lineage, id: &str, written_at: i64, at: i64, reading: Reading) -> Heirs {
    // No remap is every account today, and stage 3 asks this for each member of each group.
    if l.remaps.is_empty() {
        return Heirs::identity(id);
    }
    let (paths, why) = fold(l, id, written_at, at, reading);
    let ids: Vec<String> = paths.into_iter().map(|(x, _)| x).collect();
    let ended = ids.is_empty();
    let recorded_as = (ids != [id.to_string()]).then(|| id.to_string());
    Heirs { ids, recorded_as, ended, why }
}

/// Each heir of `resolve` (same ids, same order) with its own steps: two heirs of one split may have
/// come through different members of a later remap, which `Heirs.why` lists together.
pub(crate) fn paths(l: &Lineage, id: &str, written_at: i64, at: i64, reading: Reading) -> Vec<(String, Vec<Reason>)> {
    fold(l, id, written_at, at, reading).0
}

/// Both the per-heir paths and every lineage step visited (including an `ended` entry whose path
/// list is empty), for stage 4's `ChatAccess.why` (§1.5, §4.5).
pub(crate) fn paths_and_why(
    l: &Lineage,
    id: &str,
    written_at: i64,
    at: i64,
    reading: Reading,
) -> (Vec<(String, Vec<Reason>)>, Vec<Reason>) {
    if l.remaps.is_empty() {
        return (vec![(id.to_string(), Vec::new())], Vec::new());
    }
    fold(l, id, written_at, at, reading)
}

/// §4.2/§4.4: resolve a list of recorded member ids under `Reading::Current` at `at`, keeping
/// first-seen order without repeats. An `ended` member contributes nothing.
pub fn resolve_current(l: &Lineage, ids: &[String], at: i64) -> Vec<String> {
    let mut out = Vec::with_capacity(ids.len());
    if l.remaps.is_empty() {
        let mut seen = BTreeSet::new();
        for id in ids {
            if seen.insert(id.as_str()) {
                out.push(id.clone());
            }
        }
        return out;
    }
    let mut seen = BTreeSet::new();
    for id in ids {
        for heir in resolve(l, id, 0, at, Reading::Current).ids {
            if seen.insert(heir.clone()) {
                out.push(heir);
            }
        }
    }
    out
}

/// §4.5 (I3m), THE stand-in: who keeps a private chat open once all of our members it lists, `listed`, have ended,
/// each with their steps from the member who ended. Nobody while one of `listed` still reads as somebody, so a caller
/// adds this to the `Current` reading; leave out ids of other accounts, which always read as themselves.
///
/// Each ended member gives the maintainer of the remap that ended them (their last step), read as `Current` like any
/// reference. Whoever has ended there too gives their own maintainer in turn, never a member already asked: two who
/// maintain each other keep nothing open. Exclusions, audiences, rules, speakers and relation ends never ask this.
///
/// `there` says whether an id is a member of ours who exists and is not deleted ([`super::Config::has_member`]): only
/// such a one can stand in. Ids on the way through remaps may be anything.
pub fn stand_in(l: &Lineage, there: &dyn Fn(&str) -> bool, listed: &[&String], at: i64) -> Vec<(String, Vec<Reason>)> {
    let read = |id: &str| paths_and_why(l, id, 0, at, Reading::Current);
    let mut found: Paths = Vec::new();
    let mut ended: Paths = listed.iter().map(|id| ((*id).clone(), Vec::new())).collect();
    if listed.iter().any(|id| !read(id).0.is_empty()) {
        return found;
    }
    let mut asked: BTreeSet<String> = sort::set(listed.iter().map(|id| (*id).clone()));
    while found.is_empty() && !ended.is_empty() {
        for (id, mut path) in std::mem::take(&mut ended) {
            path.extend(read(&id).1);
            let Some(Reason::Lineage { remap, .. }) = path.last() else { continue };
            let remap = remap.clone();
            let Some(maintainer) = l.remaps.iter().find(|r| r.id == remap).and_then(|r| r.maintainer.as_ref()) else {
                continue;
            };
            if !asked.insert(maintainer.clone()) {
                continue;
            }
            path.push(Reason::Maintainer { remap });
            let heirs = read(maintainer).0;
            if heirs.is_empty() {
                ended.push((maintainer.clone(), path));
                continue;
            }
            for (heir, steps) in heirs {
                let path = path.iter().cloned().chain(steps).collect();
                if !read(&heir).0.is_empty() {
                    if there(&heir) && !found.iter().any(|(id, _)| *id == heir) {
                        found.push((heir, path));
                    }
                } else if asked.insert(heir.clone()) {
                    ended.push((heir, path));
                }
            }
        }
    }
    found
}

/// §4.4: recorded member ids that currently read as `member` at `at` (`Reading::Current`), ordered
/// most recent ancestor first, excluding `member` itself. Used for `notify_member:<id>` fallback:
/// an heir uses its own rule when set, else falls back to the member it took over from.
pub fn ancestors(l: &Lineage, member: &str, at: i64) -> Vec<String> {
    if l.remaps.is_empty() {
        return Vec::new();
    }
    let mut remaps: Vec<&Remap> = l.remaps.iter().filter(|r| applicable(r, 0, at, Reading::Current)).collect();
    if remaps.is_empty() {
        return Vec::new();
    }
    sort::by(&mut remaps, |a, b| in_order(a, b));
    let mut frontier: Vec<String> = vec![member.to_string()];
    let mut candidates: Vec<String> = Vec::new();
    let mut seen_candidates: BTreeSet<String> = BTreeSet::new();
    for r in remaps.iter().rev() {
        let mut prev: Vec<String> = Vec::new();
        let mut seen_prev: BTreeSet<String> = BTreeSet::new();
        for x in &frontier {
            for e in &r.entries {
                for f in &e.from {
                    if heirs(e, f).iter().any(|h| h == x) {
                        if seen_prev.insert(f.clone()) {
                            prev.push(f.clone());
                        }
                        if f != member && seen_candidates.insert(f.clone()) {
                            candidates.push(f.clone());
                        }
                    }
                }
            }
            // If `r` had no entry naming `x` in `from`, `x` passed through `r` unchanged.
            let remapped = r.entries.iter().any(|e| e.from.iter().any(|f| f == x));
            if !remapped && seen_prev.insert(x.clone()) {
                prev.push(x.clone());
            }
        }
        frontier = prev;
        if frontier.is_empty() {
            break;
        }
    }
    candidates
        .into_iter()
        .filter(|anc| resolve(l, anc, 0, at, Reading::Current).ids.iter().any(|h| h == member))
        .collect()
}

type Paths = Vec<(String, Vec<Reason>)>;

/// §4.2's total order.
pub(super) fn in_order(a: &Remap, b: &Remap) -> std::cmp::Ordering {
    a.effective_at.cmp(&b.effective_at).then_with(|| a.hlc.cmp(&b.hlc)).then_with(|| a.id.cmp(&b.id))
}

/// The one fold behind [`resolve`] and [`paths`]: the heirs, each with its steps, and every step.
fn fold(l: &Lineage, id: &str, written_at: i64, at: i64, reading: Reading) -> (Paths, Vec<Reason>) {
    let mut remaps: Vec<&Remap> = l.remaps.iter().filter(|r| applicable(r, written_at, at, reading)).collect();
    sort::by(&mut remaps, |a, b| in_order(a, b));
    let mut ids: Paths = vec![(id.to_string(), Vec::new())];
    let mut why = Vec::new();
    for r in remaps {
        let mut next: Paths = Vec::new();
        for (x, path) in &ids {
            let Some(e) = r.entries.iter().find(|e| e.from.iter().any(|f| f == x)) else {
                next.push((x.clone(), path.clone()));
                continue;
            };
            let step = Reason::Lineage { remap: r.id.clone(), entry: e.id.clone(), from: x.clone() };
            why.push(step.clone());
            let mut path = path.clone();
            path.push(step);
            let mut reads = |ids: Vec<String>| next.extend(ids.into_iter().map(|h| (h, path.clone())));
            // §4.2: `past` decides what a record written before this remap reads as; every other
            // record (and every Current question) reads the heirs. Except that both sides of a
            // shared lineage carry on, so a record written from the remap on is its writer's (D-530).
            if reading == Reading::Record && written_at >= r.effective_at && e.mode == RemapMode::Shared {
                reads(vec![x.clone()]);
            } else if reading == Reading::Record && written_at < r.effective_at {
                match e.past {
                    Past::Keep => reads(vec![x.clone()]),
                    Past::Heirs => reads(heirs(e, x)),
                    Past::Both => {
                        reads(vec![x.clone()]);
                        reads(heirs(e, x));
                    }
                }
            } else {
                reads(heirs(e, x));
            }
        }
        // One remap's entries replace all at once; repeats keep their first position.
        let mut seen = BTreeSet::new();
        ids = next.into_iter().filter(|(x, _)| seen.insert(x.clone())).collect();
    }
    (ids, why)
}

// ─── The records: `remap.create`, `remap.reverse` (§3.2, slice I3a) ───────────────────────────

/// The keys a `remap.create` payload may carry (§3.2). `note` is listed so a device that writes one
/// gets a plain refusal rather than "not a field": step 1 refuses it (§4.11, E3 seals it). `plan`
/// makes the op v2 (`op::event_version`, D-548) and is checked by [`super::plan::plan_problem`].
pub const CREATE_FIELDS: &[&str] = &[
    "effective_at",
    "until_at",
    "scope",
    "root",
    "entries",
    "maintainer",
    "visibility",
    "note",
    "companion_ids",
    "plan",
];
const ENTRY_FIELDS: &[&str] = &["id", "from", "to", "mode", "past", "counts", "handles"];
/// §3.2: at most this many entries in one remap.
pub const MAX_ENTRIES: usize = 500;
/// §3.2: at most this many companion op ids in one remap's manifest.
pub const MAX_COMPANIONS: usize = 5000;

/// Step 1 shares no remap with other accounts (D-520, §4.11): the refusal a non-private
/// `visibility` gets, on every device and at ingest.
pub const SHARING_LATER: &str = "Sharing a remap with friends comes in a later update.";
/// The server's refusal of a `scope: full` remap that leaves out a live member it knows (§4.1).
pub const FULL_NAMES_EVERY_MEMBER: &str = "A full remap must name every member.";
/// The server's refusal of a remap naming another account's member (D-119, §3.2).
pub const FOREIGN_MEMBER: &str = "This remap names a member of another account.";

/// `visibility` as step 1 allows it: absent, null or exactly `{"mode":"private"}` (§4.11).
fn private_only(v: &Value) -> bool {
    v.is_null()
        || v.as_object().is_some_and(|m| m.len() == 1 && m.get("mode").and_then(Value::as_str) == Some("private"))
}

/// A non-empty list of different non-empty ids, or `None` with what is wrong.
fn id_list<'a>(v: Option<&'a Value>, key: &str, allow_empty: bool) -> Result<Vec<&'a str>, String> {
    let bad = || format!("{key} must be a list of different member ids");
    let list = match v {
        None | Some(Value::Null) if allow_empty => return Ok(Vec::new()),
        Some(Value::Array(a)) => a,
        _ => return Err(bad()),
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(list.len());
    for x in list {
        match x.as_str() {
            Some(s) if !s.is_empty() && seen.insert(s) => out.push(s),
            _ => return Err(bad()),
        }
    }
    if out.is_empty() && !allow_empty {
        return Err(bad());
    }
    Ok(out)
}

fn named<T: serde::de::DeserializeOwned>(v: Option<&Value>, key: &str, allowed: &str) -> Result<Option<T>, String> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(v) => crate::json::from_value(v.clone()).map(Some).map_err(|_| format!("{key} must be one of {allowed}")),
    }
}

/// §3.2's `remap.create` rules, on every device and at ingest (`op::validate_new`): the first
/// problem, or `None`. The server adds what needs its tables (`chorus-server` `remap::refusal`:
/// own members, a full scope naming every live member, companions, a second create).
pub fn create_problem(payload: &Value) -> Option<String> {
    create_rules(payload).err()
}

fn create_rules(payload: &Value) -> Result<(), String> {
    let Some(obj) = payload.as_object() else { return Err("a remap must be a JSON object".into()) };
    if let Some(k) = obj.keys().find(|k| !CREATE_FIELDS.contains(&k.as_str())) {
        return Err(format!("{k} is not a remap field"));
    }
    // Step 1 (D-520, §4.11): only us, and no note.
    if obj.get("visibility").is_some_and(|v| !private_only(v)) {
        return Err(SHARING_LATER.into());
    }
    if obj.get("note").is_some_and(|v| !v.is_null()) {
        return Err("A remap's note comes in a later update.".into());
    }
    let Some(effective_at) = obj.get("effective_at").and_then(Value::as_i64) else {
        return Err("effective_at must be a time in ms".into());
    };
    match obj.get("until_at") {
        None | Some(Value::Null) => {}
        Some(v) if v.as_i64().is_some_and(|u| u > effective_at) => {}
        Some(_) => return Err("until_at must be a time after effective_at".into()),
    }
    let Some(scope) = named::<RemapScope>(obj.get("scope"), "scope", "full, partial, local")? else {
        return Err("scope must be one of full, partial, local".into());
    };
    let one_id = |key: &str| -> Result<Option<&str>, String> {
        match obj.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) if !s.is_empty() => Ok(Some(s.as_str())),
            Some(_) => Err(format!("{key} must be a member id")),
        }
    };
    let root = one_id("root")?;
    one_id("maintainer")?;
    if scope == RemapScope::Local && root.is_none() {
        return Err("a local remap names the member it is inside (root)".into());
    }
    let companions = match obj.get("companion_ids") {
        None | Some(Value::Null) => Vec::new(),
        v => id_list(v, "companion_ids", true)
            .map_err(|_| "companion_ids must be a list of different op ids".to_string())?,
    };
    if companions.len() > MAX_COMPANIONS {
        return Err(format!("a remap names at most {MAX_COMPANIONS} companion ops"));
    }
    // a null plan is refused, never read as none: the key alone makes the op v2 (`op::event_version`)
    if let Some(plan) = obj.get("plan")
        && let Some(why) = super::plan::plan_problem(plan, &companions)
    {
        return Err(why);
    }
    let Some(entries) = obj.get("entries").and_then(Value::as_array) else {
        return Err("entries must be a list".into());
    };
    if entries.is_empty() || entries.len() > MAX_ENTRIES {
        return Err(format!("a remap has 1 to {MAX_ENTRIES} entries"));
    }
    let mut entry_ids = BTreeSet::new();
    let mut in_from = BTreeSet::new();
    // §3.2: entries sharing an heir count it the same way (§4.9)
    let mut heir_counts: BTreeMap<&str, Counts> = BTreeMap::new();
    for e in entries {
        let Some(e) = e.as_object() else { return Err("each entry must be a JSON object".into()) };
        if let Some(k) = e.keys().find(|k| !ENTRY_FIELDS.contains(&k.as_str())) {
            return Err(format!("{k} is not an entry field"));
        }
        match e.get("id").and_then(Value::as_str) {
            Some(id) if !id.is_empty() && entry_ids.insert(id) => {}
            _ => return Err("each entry needs its own id".into()),
        }
        let from = id_list(e.get("from"), "from", false)?;
        for m in &from {
            if !in_from.insert(*m) {
                return Err("a member is in at most one entry's from".into());
            }
        }
        let to = id_list(e.get("to"), "to", true)?;
        let Some(mode) =
            named::<RemapMode>(e.get("mode"), "mode", "dormant, recreated, replaced, shared, unknown, ended")?
        else {
            return Err("mode must be one of dormant, recreated, replaced, shared, unknown, ended".into());
        };
        let Some(past) = named::<Past>(e.get("past"), "past", "keep, heirs, both")? else {
            return Err("past must be one of keep, heirs, both".into());
        };
        let counts = named::<Counts>(e.get("counts"), "counts", "merged, split")?.unwrap_or_default();
        named::<Handles>(e.get("handles"), "handles", "keep, pass")?;
        // §3.2: no separate heir exactly for these three, and an earlier record never reads as
        // nobody, so their `past` is `keep`
        let no_heir = matches!(mode, RemapMode::Dormant | RemapMode::Unknown | RemapMode::Ended);
        if no_heir != to.is_empty() {
            return Err("to is empty exactly for dormant, unknown and ended".into());
        }
        if no_heir && past != Past::Keep {
            return Err("past is keep for dormant, unknown and ended".into());
        }
        for heir in to {
            if heir_counts.insert(heir, counts).is_some_and(|c| c != counts) {
                return Err("entries that share an heir count it the same way".into());
            }
        }
    }
    Ok(())
}

/// `remap.reverse`: exactly `{reversed: bool}` (§3.2, §4.7).
pub fn reverse_problem(payload: &Value) -> Option<String> {
    let ok = payload.as_object().is_some_and(|m| m.len() == 1 && m.get("reversed").is_some_and(Value::is_boolean));
    (!ok).then(|| "a reversal is {reversed: true or false}".to_string())
}

/// Choose the winning `remap.reverse` for one remap entity by canonical `(HLC, op_id)` LWW
/// (greater HLC wins; smaller op_id breaks ties), skipping every op id in `excluded` (D-443,
/// D-544). Shared by core `held::fold`, server `remap.rs`, and `access/reference/world.rs`.
pub fn winning_reversal<'a, I>(reversals: I, excluded: &BTreeSet<String>) -> Option<(Hlc, String, bool)>
where
    I: IntoIterator<Item = (Hlc, &'a str, bool)>,
{
    let mut best: Option<(Hlc, String, bool)> = None;
    for (hlc, op_id, reversed) in reversals {
        if excluded.contains(op_id) {
            continue;
        }
        let wins = best.as_ref().is_none_or(|(bh, bid, _)| hlc > *bh || (hlc == *bh && op_id < bid.as_str()));
        if wins {
            best = Some((hlc, op_id.to_string(), reversed));
        }
    }
    best
}

// ─── Projected rows -> `Lineage` (§3.3, §4.2; D-443) ─────────────────────────────────────────

/// One `remap` row (§3.3) as a device's projection or the server's table holds it. A row a
/// reversal wrote before its create arrived has no create yet and is not passed in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemapRow {
    pub id: String,
    pub effective_at: i64,
    #[serde(default)]
    pub until_at: Option<i64>,
    /// `full`, `partial` or `local`.
    pub scope: String,
    #[serde(default)]
    pub root_id: Option<String>,
    #[serde(default)]
    pub maintainer_id: Option<String>,
    #[serde(default)]
    pub visibility: Option<Value>,
    pub companion_ids: Vec<String>,
    /// Set while the winning `remap.reverse` says `reversed: true` (§4.7).
    #[serde(default)]
    pub reversed_at: Option<i64>,
    /// The create's HLC: the second key of §4.2's total order.
    pub hlc: Hlc,
}

/// One `remap_entry` row: an entry's mode and choices, at its place in the payload.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryRow {
    pub remap_id: String,
    pub entry_id: String,
    pub position: i64,
    pub mode: String,
    pub past: String,
    pub counts: String,
    pub handles: String,
}

/// One `remap_member` row: a member id on one side (`from` or `to`) of an entry, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberRow {
    pub remap_id: String,
    pub entry_id: String,
    pub side: String,
    pub member_id: String,
    pub position: i64,
}

/// Read the stored enum with the same Value deserializer as the preview.
fn word<T: serde::de::DeserializeOwned>(s: &str) -> Option<T> {
    crate::json::from_value(Value::from(s)).ok()
}

/// The account's [`Lineage`] from its projected remap rows: the one reader of `remap_entry` and
/// `remap_member` on devices ([`from_projection`]) and on the server (its loader hands the SQL rows
/// here), so both read a remap the same way (D-443; a source scan guards it). Entries keep their
/// payload order, ids their side's order; the remaps come in §4.2's total order (`effective_at`,
/// `hlc`, `id`). A row a newer core wrote with a value this one does not know (a mode, a past) leaves
/// its whole remap out rather than read part of it.
pub fn from_rows(remaps: &[RemapRow], entries: &[EntryRow], members: &[MemberRow]) -> Lineage {
    // Index each input once in join order. Equal keys are contiguous, already
    // in payload order, with no per-entry allocation or repeated sorting.
    let mut by_remap: Vec<_> = entries.iter().collect();
    sort::by(&mut by_remap, |a, b| (&a.remap_id, a.position, &a.entry_id).cmp(&(&b.remap_id, b.position, &b.entry_id)));
    fn key(m: &MemberRow) -> (&str, &str, &str) {
        (&m.remap_id, &m.entry_id, &m.side)
    }
    let mut by_entry: Vec<_> = members.iter().collect();
    sort::by(&mut by_entry, |a, b| (key(a), a.position, &a.member_id).cmp(&(key(b), b.position, &b.member_id)));
    let ids = |remap: &str, entry: &str, side: &str| -> Vec<String> {
        let target = (remap, entry, side);
        let start = by_entry.partition_point(|m| key(m) < target);
        by_entry[start..].iter().take_while(|m| key(m) == target).map(|m| m.member_id.clone()).collect()
    };
    let mut out = Vec::with_capacity(remaps.len());
    'remaps: for r in remaps {
        let Some(scope) = word::<RemapScope>(&r.scope) else { continue };
        let start = by_remap.partition_point(|e| e.remap_id < r.id);
        let mut built = Vec::new();
        for e in by_remap[start..].iter().take_while(|e| e.remap_id == r.id) {
            let (Some(mode), Some(past), Some(counts), Some(handles)) =
                (word(&e.mode), word(&e.past), word(&e.counts), word(&e.handles))
            else {
                continue 'remaps;
            };
            built.push(RemapEntry {
                id: e.entry_id.clone(),
                from: ids(&r.id, &e.entry_id, "from"),
                to: ids(&r.id, &e.entry_id, "to"),
                mode,
                past,
                counts,
                handles,
            });
        }
        out.push(Remap {
            id: r.id.clone(),
            effective_at: r.effective_at,
            until_at: r.until_at,
            scope,
            root: r.root_id.clone(),
            entries: built,
            maintainer: r.maintainer_id.clone(),
            visibility: r.visibility.clone().filter(|v| !v.is_null()),
            companion_ids: r.companion_ids.clone(),
            reversed: r.reversed_at.is_some(),
            hlc: r.hlc,
        });
    }
    sort::by(&mut out, in_order);
    Lineage { remaps: out }
}

/// [`from_rows`] over a device's projection (`model::project`, the incremental `Projector`): the
/// account's remap rows whose create has arrived, as `model::remap_rows` wrote them.
pub fn from_projection(p: &crate::model::Projection, account: &str) -> Lineage {
    projected(account, &|table| {
        p.rows
            .get(table)
            .into_iter()
            .flatten()
            .filter(|(_, r)| r.exists)
            .map(|(id, r)| (id.as_str(), &r.fields))
            .collect()
    })
}

/// Same tables as from_projection, over the JSON projection a device hands back.
pub(super) fn from_device(p: &Value, account: &str) -> Lineage {
    projected(account, &|table| {
        p["rows"][table]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, r)| r["exists"] == true)
            .filter_map(|(id, r)| Some((id.as_str(), r["fields"].as_object()?)))
            .collect()
    })
}

type Columns = serde_json::Map<String, Value>;
type Fields<'a> = Vec<(&'a str, &'a Columns)>;

// The projection and lineageResolve both supply JSON objects. Read just the
// columns we need, borrowing the table instead of cloning whole rows (including
// columns added by future versions). Missing required fields fail the read.
fn text(f: &Columns, k: &str) -> Option<String> {
    Some(f.get(k)?.as_str()?.to_owned())
}
fn optional<T: serde::de::DeserializeOwned>(f: &Columns, k: &str) -> Option<Option<T>> {
    crate::json::from_value(f.get(k).cloned().unwrap_or_default()).ok()
}
fn header(id: &str, f: &Columns) -> Option<RemapRow> {
    Some(RemapRow {
        id: id.into(),
        effective_at: f.get("effective_at")?.as_i64()?,
        until_at: optional(f, "until_at")?,
        scope: text(f, "scope")?,
        root_id: optional(f, "root_id")?,
        maintainer_id: optional(f, "maintainer_id")?,
        visibility: f.get("visibility").filter(|v| !v.is_null()).cloned(),
        companion_ids: crate::json::from_value(f.get("companion_ids")?.clone()).ok()?,
        reversed_at: optional(f, "reversed_at")?,
        hlc: crate::json::from_value(f.get("hlc")?.clone()).ok()?,
    })
}
fn entry(f: &Columns) -> Option<EntryRow> {
    Some(EntryRow {
        remap_id: text(f, "remap_id")?,
        entry_id: text(f, "entry_id")?,
        position: f.get("position")?.as_i64()?,
        mode: text(f, "mode")?,
        past: text(f, "past")?,
        counts: text(f, "counts")?,
        handles: text(f, "handles")?,
    })
}
fn member(f: &Columns) -> Option<MemberRow> {
    Some(MemberRow {
        remap_id: text(f, "remap_id")?,
        entry_id: text(f, "entry_id")?,
        side: text(f, "side")?,
        member_id: text(f, "member_id")?,
        position: f.get("position")?.as_i64()?,
    })
}

/// All three tables are required at the API boundary, even when empty.
pub(crate) fn from_json_rows(rows: &Value) -> Option<Lineage> {
    let headers: Vec<_> =
        rows["remaps"].as_array()?.iter().map(|v| header(v["id"].as_str()?, v.as_object()?)).collect::<Option<_>>()?;
    let entries: Vec<_> = rows["entries"].as_array()?.iter().map(|v| entry(v.as_object()?)).collect::<Option<_>>()?;
    let members: Vec<_> = rows["members"].as_array()?.iter().map(|v| member(v.as_object()?)).collect::<Option<_>>()?;
    Some(from_rows(&headers, &entries, &members))
}

/// Reuse the exact row shapes of lineageResolve. Only headers need their key
/// added. Child rows already contain every field including both ids.
fn projected<'a>(account: &str, table: &dyn Fn(&str) -> Fields<'a>) -> Lineage {
    let mut remaps = Vec::new();
    for (id, fields) in table("remap") {
        if fields.get("account_id").and_then(Value::as_str) != Some(account) {
            continue;
        }
        if let Some(header) = header(id, fields) {
            remaps.push(header);
        }
    }
    if remaps.is_empty() {
        return Lineage::default();
    }
    let ours = sort::set(remaps.iter().map(|r| r.id.as_str()));
    let children = |name: &str| {
        table(name)
            .into_iter()
            .filter(|(_, f)| f.get("remap_id").and_then(Value::as_str).is_some_and(|id| ours.contains(id)))
            .map(|(_, f)| f)
    };
    let entries: Vec<_> = children("remap_entry").filter_map(entry).collect();
    let members: Vec<_> = children("remap_member").filter_map(member).collect();
    from_rows(&remaps, &entries, &members)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hlc::Hlc;

    fn remap(id: &str, effective_at: i64, until_at: Option<i64>, hlc: u32) -> Remap {
        Remap { id: id.into(), effective_at, until_at, hlc: Hlc::new(effective_at as u64, 0, hlc), ..Remap::default() }
    }

    fn entry(id: &str, from: &[&str], to: &[&str], mode: RemapMode, past: Past) -> RemapEntry {
        RemapEntry {
            id: id.into(),
            from: from.iter().map(|s| (*s).to_string()).collect(),
            to: to.iter().map(|s| (*s).to_string()).collect(),
            mode,
            past,
            ..RemapEntry::default()
        }
    }

    #[test]
    fn a_record_keeps_a_bounded_remap_for_its_own_period() {
        // §4.2's example: A→B on [100,200) with `past: heirs`, then B→C from 200.
        let l = Lineage {
            remaps: vec![
                Remap {
                    entries: vec![entry("e1", &["a"], &["b"], RemapMode::Replaced, Past::Heirs)],
                    ..remap("r1", 100, Some(200), 1)
                },
                Remap {
                    entries: vec![entry("e2", &["b"], &["c"], RemapMode::Replaced, Past::Heirs)],
                    ..remap("r2", 200, None, 1)
                },
            ],
        };
        // Before 200 both readings agree: A reads B.
        assert_eq!(resolve(&l, "a", 100, 150, Reading::Current).ids, ["b"]);
        assert_eq!(resolve(&l, "a", 100, 150, Reading::Record).ids, ["b"]);
        // At 250, Current: the bounded remap has expired, so A is A and B is C.
        assert_eq!(resolve(&l, "a", 0, 250, Reading::Current).ids, ["a"]);
        assert_eq!(resolve(&l, "b", 0, 250, Reading::Current).ids, ["c"]);
        // At 250, Record: a record written at 150 reads B (kept), then C.
        let kept = resolve(&l, "a", 150, 250, Reading::Record);
        assert_eq!(kept.ids, ["c"]);
        assert_eq!(kept.recorded_as.as_deref(), Some("a"));
        assert!(!kept.ended);
        // A record written before the epoch or from its end on reads as if it had expired.
        assert_eq!(resolve(&l, "a", 50, 250, Reading::Record).ids, ["a"]);
        assert_eq!(resolve(&l, "a", 220, 250, Reading::Record).ids, ["a"]);
        // The heir's own record stays the heir's (B→C applies: it was written after 200).
        assert_eq!(resolve(&l, "b", 220, 250, Reading::Record).ids, ["c"]);
    }

    #[test]
    fn modes_and_past_follow_the_table() {
        let cases = [
            (RemapMode::Dormant, Past::Keep, vec!["a"]),
            (RemapMode::Unknown, Past::Keep, vec!["a"]),
            (RemapMode::Ended, Past::Keep, vec![]),
            (RemapMode::Shared, Past::Both, vec!["a", "b"]),
        ];
        for (mode, past, expected) in cases {
            let l = Lineage {
                remaps: vec![Remap {
                    entries: vec![entry("e1", &["a"], &["b"], mode, past)],
                    ..remap("r1", 100, None, 1)
                }],
            };
            let h = resolve(&l, "a", 0, 150, Reading::Current);
            assert_eq!(h.ids, expected, "{mode:?}");
            assert_eq!(h.ended, expected.is_empty(), "{mode:?}");
        }
        // `past` only matters for a record written before the remap: keep, heirs, both.
        let l = Lineage {
            remaps: vec![Remap {
                entries: vec![entry("e1", &["a"], &["b"], RemapMode::Replaced, Past::Both)],
                ..remap("r1", 100, None, 1)
            }],
        };
        assert_eq!(resolve(&l, "a", 50, 150, Reading::Record).ids, ["a", "b"]);
        assert_eq!(resolve(&l, "a", 150, 150, Reading::Record).ids, ["b"], "a record from the epoch on reads heirs");
        assert_eq!(resolve(&l, "a", 50, 150, Reading::Current).ids, ["b"], "Current never honours `past`");
    }

    /// D-530 (owner, Q74): after "partly replaced (both carry on)" what a writes is a's alone; only
    /// older records follow `past`, and who they are now (chats, access) still reads as both.
    #[test]
    fn both_sides_of_a_shared_lineage_write_as_themselves_afterwards() {
        for past in [Past::Keep, Past::Heirs, Past::Both] {
            let shared = entry("e1", &["a"], &["b"], RemapMode::Shared, past);
            let l = Lineage { remaps: vec![Remap { entries: vec![shared], ..remap("r1", 100, None, 1) }] };
            for at in [100, 150] {
                let h = resolve(&l, "a", 100, at, Reading::Record);
                assert_eq!((h.ids, h.recorded_as), (vec!["a".to_string()], None), "{past:?}");
            }
            assert_eq!(resolve(&l, "b", 150, 150, Reading::Record).ids, ["b"]);
            let before: &[&str] = if past == Past::Keep { &["a"] } else { &["a", "b"] };
            assert_eq!(resolve(&l, "a", 99, 150, Reading::Record).ids, before);
            assert_eq!(resolve(&l, "a", 150, 150, Reading::Current).ids, ["a", "b"]);
        }
        // within its time-bounded epoch too, at every later query time (D-270)
        let shared = entry("e1", &["a"], &["b"], RemapMode::Shared, Past::Both);
        let l = Lineage { remaps: vec![Remap { entries: vec![shared], ..remap("r1", 100, Some(200), 1) }] };
        assert_eq!(resolve(&l, "a", 150, 250, Reading::Record).ids, ["a"]);
    }

    #[test]
    fn a_reversed_remap_applies_to_nothing() {
        let l = Lineage {
            remaps: vec![Remap {
                reversed: true,
                entries: vec![entry("e1", &["a"], &["b"], RemapMode::Replaced, Past::Heirs)],
                ..remap("r1", 100, None, 1)
            }],
        };
        assert_eq!(resolve(&l, "a", 150, 150, Reading::Record).ids, ["a"]);
        assert_eq!(resolve(&l, "a", 150, 150, Reading::Current).ids, ["a"]);
    }

    #[test]
    fn two_remaps_compose_in_the_total_order() {
        // A→B then B→C: a record from before both reads C and is badged with A.
        let l = Lineage {
            remaps: vec![
                Remap {
                    entries: vec![entry("e1", &["a"], &["b"], RemapMode::Replaced, Past::Heirs)],
                    ..remap("r2", 100, None, 1)
                },
                Remap {
                    entries: vec![entry("e2", &["b"], &["c"], RemapMode::Replaced, Past::Heirs)],
                    ..remap("r1", 100, None, 2)
                },
            ],
        };
        let h = resolve(&l, "a", 50, 150, Reading::Record);
        assert_eq!(h.ids, ["c"], "the HLC orders them, not the id");
        assert_eq!(h.recorded_as.as_deref(), Some("a"));
        assert_eq!(h.why.len(), 2);
    }

    #[test]
    fn an_account_with_no_remap_is_the_identity() {
        let l = Lineage::default();
        let h = resolve(&l, "moss", 10, 20, Reading::Current);
        assert_eq!(h.ids, ["moss"]);
        assert_eq!(h.recorded_as, None);
        assert!(!h.ended);
        assert!(h.why.is_empty());
        assert_eq!(resolve(&l, "moss", 10, 20, Reading::Record), h);
    }

    #[test]
    fn a_grouped_dormant_or_unknown_entry_keeps_each_members_own_identity() {
        // Astra 6: `from: [a, b], to: []` in a dormant or unknown entry keeps each member as
        // itself; it must not make a read as b (or both).
        for mode in [RemapMode::Dormant, RemapMode::Unknown] {
            let l = Lineage {
                remaps: vec![Remap {
                    entries: vec![entry("e1", &["a", "b"], &[], mode, Past::Heirs)],
                    ..remap("r1", 100, None, 1)
                }],
            };
            for at in [50, 150] {
                assert_eq!(resolve(&l, "a", 0, at, Reading::Current).ids, ["a"], "{mode:?} at {at}");
                assert_eq!(resolve(&l, "b", 0, at, Reading::Current).ids, ["b"], "{mode:?} at {at}");
            }
            // Record, in the period and before it (the default `past` applies to records written
            // before the remap; for these modes the heir is the member itself either way).
            assert_eq!(resolve(&l, "a", 50, 150, Reading::Record).ids, ["a"], "{mode:?}");
            assert_eq!(resolve(&l, "b", 50, 150, Reading::Record).ids, ["b"], "{mode:?}");
            assert_eq!(resolve(&l, "a", 150, 150, Reading::Record).ids, ["a"], "{mode:?}");
        }
    }

    // ─── records (I3a) ───────────────────────────────────────────────────────────────────────

    use crate::id::new_id;
    use crate::op::Op;
    use serde_json::json;

    fn account() -> String {
        new_id(1, [3; 10])
    }

    fn record(n: u8, kind: &str, remap: &str, pt: u64, payload: Value) -> Op {
        serde_json::from_value(json!({
            "id": new_id(1_790_000_000_000 + u64::from(n), [n; 10]),
            "kind": kind,
            "scope": format!("account:{}", account()),
            "entity_id": remap,
            "hlc": Hlc::new(pt, 0, 1),
            "device_at": pt,
            "payload": payload,
        }))
        .expect("an op")
    }

    fn remap_tables(p: &crate::model::Projection) -> Value {
        let pick = |t: &str| {
            json!(
                p.rows
                    .get(t)
                    .map(|rows| rows.iter().map(|(k, r)| (k.clone(), json!(r.fields))).collect::<BTreeMap<_, _>>())
            )
        };
        json!({"remap": pick("remap"), "remap_entry": pick("remap_entry"), "remap_member": pick("remap_member")})
    }

    fn permutations(n: usize) -> Vec<Vec<usize>> {
        if n == 0 {
            return vec![Vec::new()];
        }
        let mut out = Vec::new();
        for rest in permutations(n - 1) {
            for i in 0..=rest.len() {
                let mut p = rest.clone();
                p.insert(i, n - 1);
                out.push(p);
            }
        }
        out
    }

    #[test]
    fn a_remap_projects_its_rows_and_reads_back_as_its_payload() {
        let rm = new_id(1_790_000_000_000, [9; 10]);
        let payload = json!({
            "effective_at": 100, "until_at": 300, "scope": "local", "root": "sys",
            "entries": [
                {"id": "e2", "from": ["c", "d"], "to": [], "mode": "dormant", "past": "keep"},
                {"id": "e1", "from": ["a"], "to": ["b", "x"], "mode": "replaced", "past": "both", "counts": "split", "handles": "pass"},
            ],
            "maintainer": "m", "visibility": {"mode": "private"}, "companion_ids": ["op1", "op2"],
        });
        let create = record(1, "remap.create", &rm, 10, payload.clone());
        crate::op::validate_new(&create).expect("a valid remap");
        let p = crate::model::project([&create]);
        let entries = p.rows.get("remap_entry").expect("entry rows");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[&format!("{rm}|e1")].fields["position"], json!(1), "payload order is kept");
        assert_eq!(p.rows.get("remap_member").map(|m| m.len()), Some(5), "c, d; a; b, x");
        let l = from_projection(&p, &account());
        assert_eq!(from_device(&json!(p), &account()), l, "device and stored projection agree");
        let mut want: Remap = serde_json::from_value(payload).expect("the payload is a Remap");
        want.id = rm.clone();
        want.hlc = create.hlc;
        assert_eq!(l.remaps, [want], "the rows read back as the payload");
        assert!(from_projection(&p, "someone-else").remaps.is_empty(), "only the account's own");
    }

    /// §3.2/§4.7: create, reverse and re-apply, replayed in every order and as every growing prefix
    /// through the incremental projector, give one answer: the reversal with the greatest HLC wins.
    #[test]
    fn create_reverse_and_reapply_converge_in_any_order() {
        let rm = new_id(1_790_000_000_000, [9; 10]);
        let payload = json!({"effective_at": 100, "scope": "partial",
            "entries": [{"id": "e1", "from": ["a"], "to": ["b"], "mode": "replaced", "past": "heirs"}]});
        let ops = [
            record(1, "remap.create", &rm, 10, payload),
            record(2, "remap.reverse", &rm, 20, json!({"reversed": true})),
            record(3, "remap.reverse", &rm, 30, json!({"reversed": false})),
        ];
        let reference = crate::model::project(ops.iter());
        let tables = remap_tables(&reference);
        let l = from_projection(&reference, &account());
        assert_eq!(l.remaps.len(), 1);
        assert!(!l.remaps[0].reversed, "the later re-apply wins");
        assert_eq!(resolve(&l, "a", 150, 150, Reading::Current).ids, ["b"]);
        for order in permutations(ops.len()) {
            let shuffled: Vec<&Op> = order.iter().map(|&i| &ops[i]).collect();
            assert_eq!(remap_tables(&crate::model::project(shuffled.iter().copied())), tables, "{order:?}");
            let mut proj = crate::projector::Projector::new();
            for k in 1..=shuffled.len() {
                proj.sync(shuffled[..k].iter().copied());
                let prefix = crate::model::project(shuffled[..k].iter().copied());
                assert_eq!(remap_tables(proj.projection()), remap_tables(&prefix), "{order:?} prefix {k}");
            }
            assert_eq!(from_projection(proj.projection(), &account()), l, "{order:?}");
        }
        // Without the re-apply the remap is reversed, whatever arrived first; a reversal alone
        // (its create still on its way) is no remap yet.
        let reversed = crate::model::project([&ops[1], &ops[0]]);
        let l = from_projection(&reversed, &account());
        assert!(l.remaps[0].reversed);
        assert_eq!(resolve(&l, "a", 150, 150, Reading::Current).ids, ["a"]);
        assert!(from_projection(&crate::model::project([&ops[1]]), &account()).remaps.is_empty());
    }

    /// `from_rows` puts remaps in §4.2's total order and entries and ids in their stored order,
    /// whatever order the rows come in; a row with a value this core does not know leaves its
    /// remap out.
    #[test]
    fn from_rows_reads_in_the_total_order() {
        let row = |id: &str, effective_at: i64, pt: u64| RemapRow {
            id: id.into(),
            effective_at,
            scope: "partial".into(),
            hlc: Hlc::new(pt, 0, 1),
            ..RemapRow::default()
        };
        let entry = |remap: &str, id: &str, position: i64, mode: &str| EntryRow {
            remap_id: remap.into(),
            entry_id: id.into(),
            position,
            mode: mode.into(),
            past: "heirs".into(),
            counts: "merged".into(),
            handles: "keep".into(),
        };
        let member = |remap: &str, entry: &str, side: &str, id: &str, position: i64| MemberRow {
            remap_id: remap.into(),
            entry_id: entry.into(),
            side: side.into(),
            member_id: id.into(),
            position,
        };
        let remaps = [row("z", 200, 1), row("b", 100, 5), row("a", 100, 5), row("c", 100, 2), row("odd", 50, 1)];
        let entries = [
            entry("a", "e2", 1, "replaced"),
            entry("a", "e1", 0, "replaced"),
            entry("odd", "e1", 0, "merged-into-a-newer-mode"),
        ];
        let members = [
            member("a", "e1", "to", "y", 1),
            member("a", "e1", "to", "x", 0),
            member("a", "e1", "from", "m", 0),
            member("a", "e2", "from", "n", 0),
            member("a", "e2", "to", "k", 0),
            member("elsewhere", "e1", "from", "q", 0),
        ];
        let l = from_rows(&remaps, &entries, &members);
        let mut rows = json!({"remaps": remaps, "entries": entries, "members": members});
        assert_eq!(from_json_rows(&rows).unwrap(), l);
        rows["entries"][0]["position"] = Value::Null;
        assert!(from_json_rows(&rows).is_none(), "a missing position must not silently reorder an entry");
        let order: Vec<&str> = l.remaps.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(order, ["c", "a", "b", "z"], "effective_at, then hlc, then id; the unknown mode is left out");
        let a = &l.remaps[1];
        assert_eq!(a.entries.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["e1", "e2"]);
        assert_eq!(a.entries[0].from, ["m"]);
        assert_eq!(a.entries[0].to, ["x", "y"]);
        assert!(l.remaps[0].entries.is_empty(), "a remap whose entries have not arrived reads as none");
    }
}
