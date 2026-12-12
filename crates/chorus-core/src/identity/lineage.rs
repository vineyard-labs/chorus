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

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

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

/// §4.1/§3.2 `remap.create`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remap {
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
    /// §4.5: the member who agreed to the remap.
    #[serde(default)]
    pub maintainer: Option<String>,
    /// `remap.reverse` (§4.7).
    #[serde(default)]
    pub reversed: bool,
    /// The remap's own HLC: the second key of §4.2's total order.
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

type Paths = Vec<(String, Vec<Reason>)>;

/// The one fold behind [`resolve`] and [`paths`]: the heirs, each with its steps, and every step.
fn fold(l: &Lineage, id: &str, written_at: i64, at: i64, reading: Reading) -> (Paths, Vec<Reason>) {
    let mut remaps: Vec<&Remap> = l.remaps.iter().filter(|r| applicable(r, written_at, at, reading)).collect();
    remaps.sort_by(|a, b| {
        a.effective_at.cmp(&b.effective_at).then_with(|| a.hlc.cmp(&b.hlc)).then_with(|| a.id.cmp(&b.id))
    });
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
            // record (and every Current question) reads the heirs.
            if reading == Reading::Record && written_at < r.effective_at {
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
