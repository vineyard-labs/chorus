//! Stage 2: presence — today's front system plus the D-085 `access` pool (§1.4, D-080).
//!
//! `front_system::System::resolve` already answers "each front's effective entries, follow state
//! and purpose pools"; §2 keeps that answer byte-identical for accounts with no new record. This
//! stage adds the one purpose `front_system` does not know yet, `access`: the layers whose
//! members' private chats show. Its missing value means Fronting and Co-conscious, exactly what
//! the three hard-coded readers do today (§0.14), which `front_system`'s unknown-purpose rule
//! (nobody) would not.
//!
//! I1 does not iterate: Φ₂ (layer following) is I6, so `layer_follow`, `locks` and `limit` are
//! carried and ignored, and the result is always settled.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::front_system::{FollowState, Front, Presence, ResolvedFront, System};

use super::{LayerFollow, Locks, Settle};

/// §1.3: the resolved fronts plus what stage 3 needs beside them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Fronts {
    pub fronts: BTreeMap<String, ResolvedFront>,
    /// The `access` purpose pool per front (§1.4), in the front's entry order.
    pub access: BTreeMap<String, Vec<Presence>>,
    /// The fronts whose authorship layers are unconfigured (`authorship_layers: None`). Today's
    /// default speaker prefers the `front` layer for such a front and the listed order for a
    /// configured one (D-080, `speaker::default_speaker`), and only the front system knows which it
    /// is, so the flag travels with the pools (stage 3 carries it on).
    pub authorship_layers_unset: BTreeSet<String>,
}

impl Fronts {
    pub fn front(&self, id: &str) -> Option<&ResolvedFront> {
        self.fronts.get(id)
    }
}

/// §1.3 stage 2. `follow`, `locks` and `limit` are I6's; I1 resolves the system as it stands,
/// including D-080's whole-front following and its cycle cut.
pub fn resolve(system: &System, _follow: &LayerFollow, _locks: &Locks, _limit: u8) -> Settle<Fronts> {
    let fronts = system.resolve();
    let mut access = BTreeMap::new();
    let mut authorship_layers_unset = BTreeSet::new();
    for (id, resolved) in &fronts {
        access.insert(id.clone(), access_entries(system.fronts.get(id), resolved));
        if system.fronts.get(id).is_none_or(|front| front.authorship_layers.is_none()) {
            authorship_layers_unset.insert(id.clone());
        }
    }
    Settle::settled(Fronts { fronts, access, authorship_layers_unset })
}

/// §1.4: `purpose_layers.access`, missing or null meaning Fronting and Co-conscious, `[]` nobody.
/// An unavailable or deleted front supplies no candidates, as it supplies none today.
fn access_entries(front: Option<&Front>, resolved: &ResolvedFront) -> Vec<Presence> {
    if resolved.deleted || resolved.state == FollowState::Unavailable {
        return Vec::new();
    }
    let selected = front.and_then(|f| f.purpose_layers.get("access"));
    resolved
        .effective
        .iter()
        .filter(|e| match selected {
            Some(Some(ids)) => ids.contains(&e.layer_id),
            _ => matches!(e.layer_id.as_str(), "front" | "cocon"),
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::front::SubjectType;

    fn p(id: &str, layer: &str) -> Presence {
        Presence { subject_type: SubjectType::Member, subject_id: id.into(), layer_id: layer.into(), is_primary: false }
    }

    fn ids(v: &[Presence]) -> Vec<&str> {
        v.iter().map(|e| e.subject_id.as_str()).collect()
    }

    #[test]
    fn the_access_pool_defaults_to_fronting_and_co_conscious() {
        let system = System::legacy("body", vec![p("kai", "front"), p("rin", "cocon"), p("june", "present")]);
        let fronts = resolve(&system, &LayerFollow::default(), &Locks::default(), 8);
        let Settle::Settled { value, rounds, closed } = &fronts else { panic!("I1 never iterates") };
        assert_eq!(*rounds, 0);
        assert!(closed.is_empty());
        assert_eq!(ids(&value.access["body"]), ["kai", "rin"]);
        // `purpose_members` still says nobody for the purpose `front_system` does not know.
        assert!(crate::front_system::purpose_members(&value.fronts, "body", "access").is_empty());
    }

    #[test]
    fn an_explicit_access_selection_replaces_the_default_and_null_keeps_it() {
        let mut system = System::legacy("body", vec![p("kai", "front"), p("rin", "cocon"), p("june", "present")]);
        let body = system.fronts.get_mut("body").unwrap();
        body.purpose_layers.insert("access".into(), Some(crate::sort::set(["present".to_string()])));
        let fronts = resolve(&system, &LayerFollow::default(), &Locks::default(), 8);
        assert_eq!(ids(&fronts.value().access["body"]), ["june"]);
        let body = system.fronts.get_mut("body").unwrap();
        body.purpose_layers.insert("access".into(), None);
        let fronts = resolve(&system, &LayerFollow::default(), &Locks::default(), 8);
        assert_eq!(ids(&fronts.value().access["body"]), ["kai", "rin"], "null keeps the default");
        let body = system.fronts.get_mut("body").unwrap();
        body.purpose_layers.insert("access".into(), Some(std::collections::BTreeSet::new()));
        let fronts = resolve(&system, &LayerFollow::default(), &Locks::default(), 8);
        assert!(fronts.value().access["body"].is_empty(), "an explicit empty selection selects nobody");
    }

    #[test]
    fn a_deleted_or_unavailable_front_reaches_nobody() {
        let mut system = System::legacy("body", vec![p("kai", "front")]);
        system.fronts.get_mut("body").unwrap().deleted = true;
        let fronts = resolve(&system, &LayerFollow::default(), &Locks::default(), 8);
        assert!(fronts.value().access["body"].is_empty());
        let mut system = System::legacy("body", vec![p("kai", "front")]);
        system.fronts.get_mut("body").unwrap().set_follow(Some("missing".into()), crate::hlc::Hlc::new(1, 0, 1));
        let fronts = resolve(&system, &LayerFollow::default(), &Locks::default(), 8);
        assert_eq!(fronts.value().fronts["body"].state, FollowState::Unavailable);
        assert!(fronts.value().access["body"].is_empty());
    }
}
