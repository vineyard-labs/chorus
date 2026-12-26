//! "Place this change" (IDENTITY §8.5, §8.7) as the apps write it: the replacements, the `replaced` that selects
//! them and whatever they need are one unit (D-547), so a refusal of any of it leaves the change waiting. With the
//! servers and devices of [`crate::held_e2e`].
use chorus_core::id::new_id;
use chorus_core::identity::held::Outcome;
use chorus_server::{auth, held};
use serde_json::{Value, json};

use crate::common;
use crate::held_e2e::{Dev, Setup, Srv, agree, config, enrol, held_account, member, none_lost, serve, switch};

fn id() -> String {
    new_id(chorus_server::now_ms() as u64, rand::random())
}

/// The ops of a placement, in the order the apps write them: Body where the account has no front system yet, one
/// replacement for each of `changes`, the answer that selects them.
fn placement(d: &Dev, held_op: &str, changes: &[Value], body: bool) -> Value {
    let (account, scope, item) = (d.account(), d.own_scope(), format!("held:{held_op}#lineage"));
    let op = |kind: &str, entity: Option<&str>, payload: Value| json!({"id": id(), "kind": kind, "scope": scope, "entity_id": entity, "payload": payload});
    let mut ops = Vec::new();
    if body {
        ops.push(op("front.define", Some(&account), json!({"name": "Body"})));
    }
    let mut by = Vec::new();
    for change in changes {
        let mut payload = change.clone();
        payload["history_only"] = json!(true);
        payload["effective_at"] = json!(chorus_server::now_ms() - 1000);
        payload["replaces"] = json!([item]);
        ops.push(op("front.change", Some(&account), payload));
        by.push(ops.last().unwrap()["id"].clone());
    }
    ops.push(op("front.review_resolve", None, json!({"review_id": item, "resolution": "replaced", "by": by})));
    json!(ops)
}

fn entry(who: &str) -> Value {
    json!({"subject_type": "member", "subject_id": who, "layer_id": "front", "is_primary": false})
}

/// What became of the change, on the server and as the device shows it: they must agree.
fn outcome(s: &Srv, d: &mut Dev, held_op: &str) -> Outcome {
    agree(s, d, "placed");
    let _g = held::enable_ident3_for_test();
    let ledger = held::load_whole_ledger(&s.conn(), &d.account()).unwrap().unwrap();
    let here = d.replica.held_view().and_then(|v| v.ledger.as_ref()).unwrap().outcomes.get(held_op).cloned();
    assert_eq!(here.as_ref(), ledger.outcomes.get(held_op));
    here.unwrap()
}

/// Kit became Kb and Kc, Fern is in front, and a switch to Kit waits.
async fn waiting(s: &Srv, seed: u8) -> (Dev, Setup, String) {
    let sys = enrol(s, auth::InviteKind::System, seed, &format!("stars{seed}")).await;
    let mut phone = Dev::new("phone", &sys, 1);
    phone.connect(s).await;
    phone.drain().await;
    let who = held_account(&mut phone, ["Kit", "Kb", "Kc", "Fern"]).await;
    let kit = who.id("Kit").to_string();
    let change = switch(&mut phone, &kit).await;
    phone.drain().await;
    assert_eq!(outcome(s, &mut phone, &change), Outcome::Waiting);
    (phone, who, change)
}

#[tokio::test(flavor = "multi_thread")]
async fn e2e_a_placement_is_taken_whole() {
    let dir = common::TestDir::new("placement-e2e");
    let s = serve(config(dir.join("data"), &dir.join("backups")), true).await;
    let (mut phone, who, change) = waiting(&s, 91).await;
    // an addition for each of them, and Body with them: everything a placement can have
    let changes = [who.id("Kb"), who.id("Kc")].map(|m| json!({"action": "add", "entry": entry(m)}));
    let ops = placement(&phone, &change, &changes, true);
    phone.write_unit(&ops).await;
    phone.drain().await;
    let by = [1, 2].map(|i| ops[i]["id"].as_str().unwrap().to_string()).to_vec();
    assert_eq!(outcome(&s, &mut phone, &change), Outcome::Replaced { by });
    assert!(phone.replica.sync_issues().is_empty() && phone.replica.pending_count() == 0);
    none_lost(&s, &[&phone], "placed");
}

#[tokio::test(flavor = "multi_thread")]
async fn e2e_a_placement_refused_in_part_is_refused_whole() {
    let dir = common::TestDir::new("placement-refused-e2e");
    let s = serve(config(dir.join("data"), &dir.join("backups")), true).await;
    let (mut phone, who, change) = waiting(&s, 92).await;
    // somebody of another account, which only the server can tell
    let other = enrol(&s, auth::InviteKind::System, 93, "moons").await;
    let mut theirs = Dev::new("theirs", &other, 2);
    theirs.connect(&s).await;
    theirs.drain().await;
    let zed = member(&mut theirs, "Zed").await;
    theirs.drain().await;

    let changes = [who.id("Kb"), &zed].map(|m| json!({"action": "add", "entry": entry(m)}));
    let ops = placement(&phone, &change, &changes, false);
    phone.write_unit(&ops).await;
    phone.drain().await;
    let refused = phone.replica.refusals();
    let codes: Vec<&str> =
        ops.as_array().unwrap().iter().map(|o| refused[o["id"].as_str().unwrap()].code.as_str()).collect();
    assert_eq!(codes[0], "unit_refused");
    assert_ne!(codes[1], "unit_refused", "the one that was wrong says why");
    assert_eq!(codes[2], "unit_refused", "the answer goes with them");
    // it is where the person can look at it again, and can still be placed
    assert_eq!(outcome(&s, &mut phone, &change), Outcome::Waiting);
    let again = placement(&phone, &change, &[json!({"action": "switch", "entries": [entry(who.id("Kb"))]})], false);
    phone.write_unit(&again).await;
    phone.drain().await;
    assert!(matches!(outcome(&s, &mut phone, &change), Outcome::Replaced { .. }));
}
