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

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hlc::Hlc;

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
    /// §4.5: a member (often a temporary one the remap creates) who stands in for references
    /// that would otherwise dangle: chat lists, member lists, sticky speakers, notification rules.
    /// Never a relation end or a composition part.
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
fn applicable(r: &Remap, written_at: i64, at: i64, reading: Reading) -> bool {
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
/// so they return `x`, never the whole `from` group.
fn heirs(e: &RemapEntry, x: &str) -> Vec<String> {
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
    let mut remaps: Vec<&Remap> = l.remaps.iter().filter(|r| applicable(r, written_at, at, reading)).collect();
    remaps.sort_by(|a, b| {
        a.effective_at.cmp(&b.effective_at).then_with(|| a.hlc.cmp(&b.hlc)).then_with(|| a.id.cmp(&b.id))
    });
    let mut ids = vec![id.to_string()];
    let mut why = Vec::new();
    for r in remaps {
        let mut next: Vec<String> = Vec::new();
        for x in &ids {
            let Some(e) = r.entries.iter().find(|e| e.from.iter().any(|f| f == x)) else {
                next.push(x.clone());
                continue;
            };
            why.push(Reason::Lineage { remap: r.id.clone(), entry: e.id.clone(), from: x.clone() });
            // §4.2: `past` decides what a record written before this remap reads as; every other
            // record (and every Current question) reads the heirs.
            if reading == Reading::Record && written_at < r.effective_at {
                match e.past {
                    Past::Keep => next.push(x.clone()),
                    Past::Heirs => next.extend(heirs(e, x)),
                    Past::Both => {
                        next.push(x.clone());
                        next.extend(heirs(e, x));
                    }
                }
            } else {
                next.extend(heirs(e, x));
            }
        }
        // One remap's entries replace all at once; repeats keep their first position.
        let mut seen = BTreeSet::new();
        ids = next.into_iter().filter(|x| seen.insert(x.clone())).collect();
    }
    let ended = ids.is_empty();
    let recorded_as = (ids != [id.to_string()]).then(|| id.to_string());
    Heirs { ids, recorded_as, ended, why }
}

// ─── The records: `remap.create`, `remap.reverse` (§3.2, slice I3a) ───────────────────────────

/// The keys a `remap.create` payload may carry (§3.2). `note` is listed so a device that writes one
/// gets a plain refusal rather than "not a field": step 1 refuses it (§4.11, E3 seals it).
pub const CREATE_FIELDS: &[&str] =
    &["effective_at", "until_at", "scope", "root", "entries", "maintainer", "visibility", "note", "companion_ids"];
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
        Some(v) => serde_json::from_value(v.clone()).map(Some).map_err(|_| format!("{key} must be one of {allowed}")),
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
}
