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

use crate::map::{Map as BTreeMap, Set as BTreeSet};

use serde::Serialize;

use crate::front_system::{FollowState, Front, Presence, ResolvedFront, System};

use super::{LayerFollow, Locks, Settle};

/// §1.3: the resolved fronts plus what stage 3 needs beside them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Fronts {
    pub fronts: BTreeMap<String, ResolvedFront>,
    /// The `access` purpose pool per front (§1.4), in the front's entry order.
    pub access: BTreeMap<String, Vec<Presence>>,
    /// The account's fronting layers after D-260's check: the pref's ids that name a layer the
    /// account has (or one of the three built-in levels). An unknown id selects nobody (§1.4), so
    /// stage 3's `Counted.fronting` reads this filtered list, not the raw pref.
    pub fronting_layers: Vec<String>,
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
/// including D-080's whole-front following and its cycle cut. `fronting` is the account's
/// `identity.fronting_layers` (D-260), the default of `chat_alerts` and `access`.
pub fn resolve(
    system: &System,
    _follow: &LayerFollow,
    _locks: &Locks,
    _limit: u8,
    fronting: &[String],
) -> Settle<Fronts> {
    // §1.4/D-260: an unknown layer id is stored for offline use and selects nobody; the three
    // built-in levels are always defined, a custom one only through the account's layer registry
    // (and only while it is not deleted).
    let mut known: BTreeSet<String> = crate::sort::set(["front", "cocon", "present"].map(String::from));
    known.extend(system.layers.iter().filter(|(_, l)| !l.deleted).map(|(id, _)| id.clone()));
    let fronting: Vec<String> = fronting.iter().filter(|l| known.contains(*l)).cloned().collect();
    let mut fronts = system.resolve();
    let mut access = BTreeMap::new();
    let mut authorship_layers_unset = BTreeSet::new();
    for (id, resolved) in fronts.iter_mut() {
        let front = system.fronts.get(id);
        // D-260: a front with no explicit `purpose_layers.chat_alerts` selects the fronting layers
        // instead of the hard-coded Fronting and Co-conscious, so "only while fronting" alerts
        // follow the same setting as the fronting list.
        if matches!(front.and_then(|f| f.purpose_layers.get("chat_alerts")), None | Some(None)) {
            let entries = selected_entries(resolved, &fronting);
            resolved.purpose_candidates.insert("chat_alerts".into(), entries);
        }
        access.insert(id.clone(), access_entries(front, resolved, &fronting));
        if front.is_none_or(|front| front.authorship_layers.is_none()) {
            authorship_layers_unset.insert(id.clone());
        }
    }
    Settle::settled(Fronts { fronts, access, fronting_layers: fronting, authorship_layers_unset })
}

/// Whether every front's `access` pool is what the legacy readers hard-code: its effective
/// Fronting and Co-conscious entries (§0.14), so no front's `purpose_layers.access` changes who it
/// lets in. Half of the legacy fast path (`identity::legacy_fast_path`, R2a2).
pub fn access_pool_is_legacy(fronts: &Fronts) -> bool {
    let legacy = ["front".to_string(), "cocon".to_string()];
    fronts.fronts.iter().all(|(id, resolved)| {
        fronts.access.get(id).map(Vec::as_slice).unwrap_or(&[]) == selected_entries(resolved, &legacy).as_slice()
    })
}

/// An unavailable or deleted front supplies no candidates, as it supplies none today; otherwise the
/// effective entries in `layers`, in the front's own order.
fn selected_entries(resolved: &ResolvedFront, layers: &[String]) -> Vec<Presence> {
    if resolved.deleted || resolved.state == FollowState::Unavailable {
        return Vec::new();
    }
    resolved.effective.iter().filter(|e| layers.iter().any(|l| l == &e.layer_id)).cloned().collect()
}

/// §1.4: `purpose_layers.access`, missing or null meaning the account's fronting layers (D-260),
/// `[]` nobody.
fn access_entries(front: Option<&Front>, resolved: &ResolvedFront, fronting: &[String]) -> Vec<Presence> {
    match front.and_then(|f| f.purpose_layers.get("access")) {
        Some(Some(ids)) => selected_entries(resolved, &ids.iter().cloned().collect::<Vec<_>>()),
        _ => selected_entries(resolved, fronting),
    }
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
        let fronts = resolve(
            &system,
            &LayerFollow::default(),
            &Locks::default(),
            8,
            &["front".to_string(), "cocon".to_string()],
        );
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
        let fronts = resolve(
            &system,
            &LayerFollow::default(),
            &Locks::default(),
            8,
            &["front".to_string(), "cocon".to_string()],
        );
        assert_eq!(ids(&fronts.value().access["body"]), ["june"]);
        let body = system.fronts.get_mut("body").unwrap();
        body.purpose_layers.insert("access".into(), None);
        let fronts = resolve(
            &system,
            &LayerFollow::default(),
            &Locks::default(),
            8,
            &["front".to_string(), "cocon".to_string()],
        );
        assert_eq!(ids(&fronts.value().access["body"]), ["kai", "rin"], "null keeps the default");
        let body = system.fronts.get_mut("body").unwrap();
        body.purpose_layers.insert("access".into(), Some(crate::map::Set::new()));
        let fronts = resolve(
            &system,
            &LayerFollow::default(),
            &Locks::default(),
            8,
            &["front".to_string(), "cocon".to_string()],
        );
        assert!(fronts.value().access["body"].is_empty(), "an explicit empty selection selects nobody");
    }

    #[test]
    fn the_chat_alerts_default_follows_the_fronting_layers() {
        // D-260: the account's fronting layers are the default of `chat_alerts`, not the
        // hard-coded Fronting and Co-conscious.
        let system = System::legacy("body", vec![p("kai", "front"), p("rin", "cocon"), p("june", "present")]);
        let fronting = ["front".to_string(), "present".to_string()];
        let fronts = resolve(&system, &LayerFollow::default(), &Locks::default(), 8, &fronting);
        assert_eq!(ids(&fronts.value().fronts["body"].purpose_candidates["chat_alerts"]), ["kai", "june"]);
        assert_eq!(ids(&fronts.value().access["body"]), ["kai", "june"], "the same layers decide `access`");
        // `mentions` is not touched: it keeps today's Fronting and Co-conscious default.
        assert_eq!(ids(&fronts.value().fronts["body"].purpose_candidates["mentions"]), ["kai", "rin"]);
        // An explicit purpose selection still wins; null keeps the default.
        let mut system = system;
        let body = system.fronts.get_mut("body").unwrap();
        body.purpose_layers.insert("chat_alerts".into(), Some(crate::sort::set(["cocon".to_string()])));
        let fronts = resolve(&system, &LayerFollow::default(), &Locks::default(), 8, &fronting);
        assert_eq!(ids(&fronts.value().fronts["body"].purpose_candidates["chat_alerts"]), ["rin"]);
        let body = system.fronts.get_mut("body").unwrap();
        body.purpose_layers.insert("chat_alerts".into(), None);
        let fronts = resolve(&system, &LayerFollow::default(), &Locks::default(), 8, &fronting);
        assert_eq!(ids(&fronts.value().fronts["body"].purpose_candidates["chat_alerts"]), ["kai", "june"]);
    }

    #[test]
    fn a_deleted_or_unavailable_front_reaches_nobody() {
        let mut system = System::legacy("body", vec![p("kai", "front")]);
        system.fronts.get_mut("body").unwrap().deleted = true;
        let fronts = resolve(
            &system,
            &LayerFollow::default(),
            &Locks::default(),
            8,
            &["front".to_string(), "cocon".to_string()],
        );
        assert!(fronts.value().access["body"].is_empty());
        let mut system = System::legacy("body", vec![p("kai", "front")]);
        system.fronts.get_mut("body").unwrap().set_follow(Some("missing".into()), crate::hlc::Hlc::new(1, 0, 1));
        let fronts = resolve(
            &system,
            &LayerFollow::default(),
            &Locks::default(),
            8,
            &["front".to_string(), "cocon".to_string()],
        );
        assert_eq!(fronts.value().fronts["body"].state, FollowState::Unavailable);
        assert!(fronts.value().access["body"].is_empty());
    }
}
