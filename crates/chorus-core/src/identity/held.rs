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

use crate::map::Set as BTreeSet;

use crate::front::SubjectType;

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
        None => {}
        Some(_) if resolution != "replaced" => return Some("by goes only with replaced".into()),
        Some(by) => {
            let Some(ids) = by.as_array() else { return Some("by must be a list of op ids".into()) };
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
