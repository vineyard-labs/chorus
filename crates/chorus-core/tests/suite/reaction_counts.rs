//! `fixtures/reaction_counts.json` (D-564, IDENTITY §4.9), from an account's ops to the members
//! behind each count, and what a tap takes away. The web and Android run the same cases with their labels.

use chorus_core::identity::{counting, lineage};
use chorus_core::model::{self, Projection};
use chorus_core::op::Op;
use chorus_core::projector::Projector;
use serde_json::Value;
use std::collections::BTreeMap;

type Chips = BTreeMap<(String, String), Vec<(Vec<String>, Vec<String>)>>;

/// Each chip of our own members' reactions: who each count was recorded with, and whose tap takes it away.
/// Whose a reaction is, is decided before core is asked, by the reacting member's account.
fn counts(p: &Projection, account: &str, at: i64) -> Chips {
    let l = lineage::from_projection(p, account);
    let ours = |id: &str| {
        p.rows["member"].get(id).is_some_and(|m| m.fields["created_by_account_id"].as_str() == Some(account))
    };
    let mut chips: BTreeMap<(String, String), Vec<(String, i64)>> = BTreeMap::new();
    for (key, present) in p.sets.get("reaction").into_iter().flatten() {
        let payload: Value = serde_json::from_str(key.split_once('|').unwrap().1).unwrap();
        let text = |k: &str| payload[k].as_str().unwrap().to_string();
        if *present && ours(&text("member_id")) {
            let written = p.rows["reaction_at"][key].fields["at"].as_i64().unwrap();
            chips.entry((text("target_id"), text("emoji"))).or_default().push((text("member_id"), written));
        }
    }
    let (keys, votes): (Vec<_>, Vec<_>) = chips.into_iter().unzip();
    let who = |votes: &[(String, i64)], g: counting::Group| {
        (g.votes.iter().map(|i| votes[*i].0.clone()).collect::<Vec<_>>(), g.taps)
    };
    let groups = counting::groups(&l, &votes, at);
    keys.into_iter()
        .zip(groups.into_iter().zip(&votes).map(|(g, v)| g.into_iter().map(|g| who(v, g)).collect()))
        .collect()
}

#[test]
fn an_accounts_ops_count_as_the_fixture_says_in_any_order() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/reaction_counts.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(root).unwrap()).unwrap();
    let account = fixture["account"].as_str().unwrap();
    let ours = fixture["names"].as_object().unwrap();
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() >= 20);
    let ids = |v: &Value| -> Vec<String> { serde_json::from_value(v.clone()).unwrap() };
    for c in cases {
        let name = c["name"].as_str().unwrap();
        let ops: Vec<Op> = [&fixture["before"], &c["ops"]]
            .into_iter()
            .flat_map(|ops| serde_json::from_value::<Vec<Op>>(ops.clone()).unwrap())
            .collect();
        let at = c["at"].as_i64().unwrap();
        let whole = model::project(&ops);
        let got = counts(&whole, account, at);
        // what only the server lists, and other accounts', is the apps' own part
        for (target, emojis) in c["expect"].as_object().unwrap() {
            for (emoji, groups) in emojis.as_object().unwrap() {
                let expect: Vec<Vec<String>> = groups
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|g| &g["members"])
                    .filter(|m| m[0].as_str().is_some_and(|id| ours.contains_key(id)))
                    .map(ids)
                    .collect();
                let here = got.get(&(target.clone(), emoji.clone())).cloned().unwrap_or_default();
                let here: Vec<_> = here.into_iter().map(|(who, _)| who).collect();
                if !here.is_empty() || c.get("server").is_none() {
                    assert_eq!(here, expect, "{name}: {target} {emoji}");
                }
            }
        }
        for (target, emoji) in got.keys() {
            assert!(c["expect"][target].get(emoji).is_some(), "{name}: {target} {emoji} is in no expectation");
        }
        for tap in c["taps"].as_array().unwrap() {
            let text = |k: &str| tap[k].as_str().unwrap().to_string();
            let Some(groups) = got.get(&(text("target"), text("emoji"))) else { continue };
            let taken = groups.iter().find(|(_, taps)| taps.contains(&text("speaker")));
            assert_eq!(taken.map_or(Vec::new(), |(who, _)| who.clone()), ids(&tap["remove"]), "{name}: {tap}");
        }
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
