//! Stage 1: lineage — what a recorded member id reads as at `at` (§4).
//!
//! **I1 has no remap record** (`remap.create` is I3), so this stage is the identity: every id
//! reads as itself, nothing ended, no badge. The input types are the full shape §4.1/§3.2 writes,
//! so `Config` does not change when I3 lands; `resolve` folds them once it does.

use serde::{Deserialize, Serialize};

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

/// §4.1/§3.2 `remap.create`. I1 carries the record and never applies it.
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
    /// The identity: what I1 answers for every id.
    pub fn identity(id: &str) -> Heirs {
        Heirs { ids: vec![id.to_string()], recorded_as: None, ended: false, why: Vec::new() }
    }
}

/// §4.2. I1 is the identity; I3 folds `l.remaps` in their total order.
pub fn resolve(l: &Lineage, id: &str, _written_at: i64, _at: i64, _reading: Reading) -> Heirs {
    // I1: no remap record exists, so the fold is empty for every account.
    let _ = l;
    Heirs::identity(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i1_lineage_is_the_identity() {
        let l = Lineage::default();
        let h = resolve(&l, "moss", 10, 20, Reading::Current);
        assert_eq!(h.ids, ["moss"]);
        assert_eq!(h.recorded_as, None);
        assert!(!h.ended);
        assert!(h.why.is_empty());
        assert_eq!(resolve(&l, "moss", 10, 20, Reading::Record), h);
    }
}
