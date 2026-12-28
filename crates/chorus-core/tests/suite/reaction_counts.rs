//! `fixtures/reaction_counts.json` (D-564, IDENTITY §4.9), from an account's ops to the members
//! behind each count. The web and Android run the same cases with their labels and taps.

use chorus_core::identity::{counting, lineage};
use chorus_core::model::{self, Projection};
use chorus_core::op::Op;
use chorus_core::projector::Projector;
use serde_json::{Map, Value, json};

/// `{target: {emoji: [[member, …], …]}}` from a projection, votes in member order.
fn counts(p: &Projection, account: &str, at: i64) -> Value {
    let l = lineage::from_projection(p, account);
    let mut chips: Map<String, Value> = Map::new();
    for (key, present) in p.sets.get("reaction").into_iter().flatten() {
        if !present {
            continue;
        }
        let payload: Value = serde_json::from_str(key.split_once('|').unwrap().1).unwrap();
        let written = p.rows["reaction_at"][key].fields["at"].as_i64().unwrap();
        let text = |k: &str| payload[k].as_str().unwrap().to_string();
        let target = chips.entry(text("target_id")).or_insert_with(|| json!({}));
        let votes = target.as_object_mut().unwrap().entry(text("emoji")).or_insert_with(|| json!([]));
        votes.as_array_mut().unwrap().push(json!([text("member_id"), written]));
    }
    for emojis in chips.values_mut() {
        for votes in emojis.as_object_mut().unwrap().values_mut() {
            let of: Vec<(String, i64)> = serde_json::from_value(votes.clone()).unwrap();
            let groups = counting::groups(&l, &of, at);
            *votes = groups.iter().map(|g| g.votes.iter().map(|i| of[*i].0.as_str()).collect::<Vec<_>>()).collect();
        }
    }
    Value::Object(chips)
}

#[test]
fn an_accounts_ops_count_as_the_fixture_says_in_any_order() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/reaction_counts.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(root).unwrap()).unwrap();
    let account = fixture["account"].as_str().unwrap();
    let ours = fixture["names"].as_object().unwrap();
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() >= 10);
    for c in cases {
        let name = c["name"].as_str().unwrap();
        let ops: Vec<Op> = serde_json::from_value(c["ops"].clone()).unwrap();
        // the replica holds this account's reactions; the server lists the others'
        let mut expect = c["expect"].clone();
        for emojis in expect.as_object_mut().unwrap().values_mut() {
            for groups in emojis.as_object_mut().unwrap().values_mut() {
                *groups = groups
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|g| g["members"].clone())
                    .filter(|m| m[0].as_str().is_some_and(|id| ours.contains_key(id)))
                    .collect();
            }
        }
        let at = c["at"].as_i64().unwrap();
        let whole = model::project(&ops);
        assert_eq!(counts(&whole, account, at), expect, "{name}");
        // one op at a time, each rotation of the order: the time comes from the winning add
        for first in 0..ops.len() {
            let mut projector = Projector::new();
            let mut seen: Vec<Op> = Vec::new();
            for o in ops[first..].iter().chain(&ops[..first]).rev() {
                seen.push(o.clone());
                projector.sync(&seen);
            }
            assert_eq!(projector.projection().rows, whole.rows, "{name}, from {first}");
        }
    }
}
