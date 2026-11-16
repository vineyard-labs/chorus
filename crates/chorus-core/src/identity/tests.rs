//! Resolver tests that need no fixture: the short forms of §1.4 and the wiring from stage 2's
//! fronts to stage 3's pools.

use super::*;
use crate::front::SubjectType;
use crate::front_system::{Front, Presence, System};

fn entry(id: &str, layer: &str) -> Presence {
    Presence { subject_type: SubjectType::Member, subject_id: id.into(), layer_id: layer.into(), is_primary: false }
}

fn quiet_body(entries: Vec<Presence>) -> crate::front_projection::Current {
    let mut body = Front::new("acct".into(), "Body".into());
    body.authorship_layers = None;
    body.notification_layers = None;
    body.set_presence(entries);
    let system = System { layers: BTreeMap::new(), fronts: crate::sort::map([("acct".to_string(), body)]) };
    let resolved = system.resolve();
    crate::front_projection::Current { system, resolved }
}

#[test]
fn directed_effects_accept_the_short_forms_and_round_trip() {
    let parse = |s: &str| serde_json::from_str::<Directed>(s).unwrap();
    assert_eq!(parse("\"forward\""), Directed::FORWARD);
    assert_eq!(parse("\"back\""), Directed::BACK);
    assert_eq!(parse("\"both\""), Directed::BOTH);
    assert_eq!(parse("\"off\""), Directed::OFF);
    assert_eq!(parse("null"), Directed::default());
    assert_eq!(parse("{\"forward\":true}"), Directed::FORWARD);
    assert_eq!(parse("{\"back\":false}"), Directed { forward: None, back: Some(false) });
    for value in [Directed::FORWARD, Directed::BACK, Directed::BOTH, Directed::OFF, Directed::default()] {
        let json = serde_json::to_string(&value).unwrap();
        assert_eq!(serde_json::from_str::<Directed>(&json).unwrap(), value, "{json}");
    }
    assert_eq!(Directed::BACK.reversed(), Directed::FORWARD);
    assert_eq!(Directed::BOTH.in_direction(false), Some(true));
    assert_eq!(Directed::FORWARD.in_direction(false), None, "null defers to the next relation");
}

#[test]
fn a_fronting_member_seeds_here_and_the_purpose_pools() {
    let cfg = Config { account_id: "acct".into(), ..Default::default() };
    let presence = quiet_body(vec![entry("moss", "front"), entry("wren", "present")]);
    let moment = Moment { at: 10, presence: &presence, reader: None };
    let resolved = resolve(&cfg, &moment);
    let counted = resolved.counted.value();
    let ids = |pool: &expand::Pool| pool.iter().map(|(id, _)| id.clone()).collect::<Vec<String>>();
    assert_eq!(ids(&counted.here), ["moss"], "present is not in the access pool");
    assert_eq!(ids(&counted.present["access"]), ["moss"]);
    assert_eq!(ids(&counted.present["authorship"]), ["moss", "wren"], "Body's legacy authorship");
    assert_eq!(ids(&counted.present["reading"]), ["moss"], "legacy channel purposes are front/cocon");
    assert_eq!(ids(&counted.shown), ["moss"]);
}

#[test]
fn an_empty_account_resolves_to_empty_pools() {
    let cfg = Config { account_id: "acct".into(), ..Default::default() };
    let presence = quiet_body(vec![]);
    let moment = Moment { at: 10, presence: &presence, reader: None };
    let resolved = resolve(&cfg, &moment);
    assert!(resolved.presence.is_settled());
    assert!(resolved.counted.is_settled());
    let counted = resolved.counted.value();
    assert!(counted.here.is_empty());
    assert!(counted.edges.is_empty());
    assert!(counted.shown.is_empty());
    assert_eq!(counted.present.len(), expand::PURPOSES.len());
    assert!(counted.present.values().all(Vec::is_empty));
    assert!(counted.hidden_fronts.is_empty());
    assert!(counted.hidden_lists.is_empty());
    assert!(counted.exclusive_set_aside.is_empty());
}
