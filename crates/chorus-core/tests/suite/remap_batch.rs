//! The remap sheet's write, through core (IDENTITY §4.11, slice I3b): every batch the two apps
//! write (`fixtures/remap_batch/`, and with a plan `fixtures/remap_batch_v2/`) passes core's checks, lands as one, and reads back as the
//! remap it says. The builders are the apps' (`web/src/lib/remap.ts`, Android's `Remap.kt`); this
//! is what their fixtures mean to core.

use std::fs;
use std::path::PathBuf;

use chorus_core::api::JsonReplica;
use chorus_core::identity::held::{HeldItem, Outcome, Reason};
use serde_json::{Value, json};

const NOW: &str = r#"{"now": 1765000000000, "tz_offset_min": 60}"#;

/// The fixtures use readable ids; a real op's are UUIDs. Every id-shaped value becomes one.
fn uuid(name: &str) -> String {
    let mut b = [0u8; 10];
    for (i, c) in name.bytes().enumerate() {
        b[i % 10] = b[i % 10].wrapping_mul(31).wrapping_add(c);
    }
    chorus_core::id::new_id(name.len() as u64, b)
}

fn real_ids(v: &Value) -> Value {
    // a held item's id has its op's in it
    let item = |v: &Value| {
        let id = v.as_str().unwrap().strip_prefix("held:").unwrap();
        let (op, part) = id.split_at(id.find('#').unwrap_or(id.len()));
        json!(format!("held:{}{part}", uuid(op)))
    };
    let one =
        |v: &Value| v.as_str().map_or_else(|| v.clone(), |s| if s.is_empty() { json!("") } else { json!(uuid(s)) });
    match v {
        Value::Object(m) => m
            .iter()
            .map(|(k, v)| {
                let v = match (k.as_str(), v) {
                    ("id" | "entity_id" | "root" | "maintainer" | "target_op_id" | "member_id" | "subject_id", v) => {
                        one(v)
                    }
                    ("from" | "to", v @ Value::String(_)) => one(v), // a plan's handle move
                    ("from" | "to" | "companion_ids" | "trash" | "by", Value::Array(a)) => a.iter().map(one).collect(),
                    ("review_id", v) => item(v),
                    ("replaces", Value::Array(a)) => a.iter().map(item).collect(),
                    ("scope", Value::String(s)) if s.starts_with("account:") => {
                        json!(format!("account:{}", uuid(&s[8..])))
                    }
                    (_, v) => real_ids(v),
                };
                (k.clone(), v)
            })
            .collect(),
        Value::Array(a) => a.iter().map(real_ids).collect(),
        v => v.clone(),
    }
}

fn batches() -> Vec<(String, Vec<Value>)> {
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let mut files: Vec<PathBuf> = ["remap_batch", "remap_batch_v2"]
        .iter()
        .flat_map(|dir| fs::read_dir(fixtures.join(dir)).unwrap())
        .map(|f| f.unwrap().path())
        .collect();
    files.retain(|f| f.extension().is_some_and(|e| e == "json"));
    files.sort();
    let mut out = Vec::new();
    for file in files {
        let data: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        for c in data["cases"].as_array().unwrap() {
            let name = format!("{}: {}", file.file_name().unwrap().to_string_lossy(), c["name"].as_str().unwrap());
            if let Some(ops) = c["expect"]["ops"].as_array() {
                out.push((name, ops.iter().map(real_ids).collect()));
            }
        }
    }
    out
}

fn remaps(r: &mut JsonReplica) -> Vec<Value> {
    let v: Value = serde_json::from_str(&r.remaps(&uuid("acct"))).unwrap();
    v["remaps"].as_array().unwrap().clone()
}

#[test]
fn every_batch_is_accepted_whole_and_reads_back() {
    let batches = batches();
    assert!(batches.len() > 20, "the fixtures are found");
    for (name, ops) in batches {
        let mut r = JsonReplica::new("dev", 7);
        let out: Value = serde_json::from_str(
            &r.create_batch(&Value::Array(ops.clone()).to_string(), NOW).unwrap_or_else(|e| panic!("{name}: {e}")),
        )
        .unwrap();
        let ids: Vec<&Value> = ops.iter().map(|o| &o["id"]).collect();
        assert_eq!(out["ids"].as_array().unwrap().iter().collect::<Vec<_>>(), ids, "{name}: every op, in order");

        let Some(create) = ops.iter().find(|o| o["kind"] == "remap.create") else { continue };
        let read = remaps(&mut r);
        let [m] = read.as_slice() else { panic!("{name}: one remap, got {read:?}") };
        for key in ["effective_at", "scope", "entries"] {
            assert_eq!(m[key], create["payload"][key], "{name}: {key}");
        }
        assert_eq!(m["maintainer"], create["payload"]["maintainer"], "{name}: maintainer");
        assert!(create["payload"].get("maintainer").is_none_or(Value::is_string), "{name}: nobody is no key");
        // naming one is what needs `ident4m`; no key needs nothing
        let op: chorus_core::op::Op = serde_json::from_value(json!({"id": create["id"], "kind": "remap.create",
            "v": chorus_core::op::event_version("remap.create", &create["payload"]), "scope": create["scope"],
            "entity_id": create["entity_id"], "payload": create["payload"], "hlc": "000000000001-0000-00000001",
            "device_at": 1}))
        .unwrap();
        let needs = chorus_core::sync::needs_for([&op], &[chorus_core::sync::CAP_IDENT4M]);
        assert_eq!(!needs.is_empty(), create["payload"].get("maintainer").is_some(), "{name}: ident4m");
        assert_eq!(m["id"], create["entity_id"], "{name}");
        assert_eq!(m["reversed"], false, "{name}");
        // the manifest is everything written before the remap, and each is found again
        let before: Vec<Value> = ops
            .iter()
            .take_while(|o| o["kind"] != "remap.create")
            .map(|o| json!({"id": o["id"], "kind": o["kind"], "entity_id": o["entity_id"]}))
            .collect();
        assert_eq!(m["companions"], Value::Array(before), "{name}: companions");
    }
}

/// `fixtures/remap_batch_v2/`: only new members are ops beside the remap, and the plan is a v2 header core takes;
/// without a plan the header is v1, as core stamps it.
#[test]
fn a_plan_is_all_a_v2_remap_writes_beside_its_new_members() {
    let mut planned = 0;
    for (name, ops) in batches().into_iter().filter(|b| b.0.starts_with("plan_v2.json")) {
        let create = ops.iter().find(|o| o["kind"] == "remap.create").unwrap();
        let v = chorus_core::op::event_version("remap.create", &create["payload"]);
        assert_eq!(v, Some(if create["payload"].get("plan").is_some() { 2 } else { 1 }), "{name}");
        if v == Some(2) {
            planned += 1;
            let kinds: Vec<&Value> = ops.iter().map(|o| &o["kind"]).filter(|k| *k != "member.create").collect();
            assert_eq!(kinds, ["remap.create"], "{name}");
        }
    }
    assert_eq!(planned, 3);
}

/// The held-changes fixtures of both apps (`fixtures/identity/held/`): each view is shaped as core's answer is (that
/// it is that answer, `replica/held/tests/fixtures.rs` proves), and core takes every batch they write.
#[test]
fn held_screen_fixtures_are_what_core_gives_and_takes() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/identity/held");
    let read = |file: &str| -> Vec<Value> {
        let data: Value = serde_json::from_str(&fs::read_to_string(dir.join(file)).unwrap()).unwrap();
        data["cases"].as_array().unwrap().clone()
    };
    let keys = |v: &Value| -> Vec<String> {
        let mut keys: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    };
    let answer: Value =
        serde_json::from_str(&JsonReplica::new("dev", 7).held_answer(r#"{"view":true}"#).unwrap()).unwrap();
    let mut batches = 0;
    for file in ["ui_cards.json", "place_trash.json"] {
        for case in read(file) {
            let name = format!("{file}: {}", case["name"].as_str().unwrap());
            let view = &case["input"]["view"];
            assert_eq!(keys(view), keys(&answer), "{name}");
            for i in view["items"].as_array().unwrap() {
                let item: HeldItem = serde_json::from_value(i.clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
                let mut plain = i.clone();
                for key in ["at", "change", "heirs"] {
                    let there = plain.as_object_mut().unwrap().remove(key).is_some();
                    assert_eq!(there, item.reason == Reason::Lineage, "{name}: {key}");
                }
                let over = plain.as_object_mut().unwrap().remove("over");
                // whom a remap that waits or is in Trash clashes over, for all it clashed with that is still there
                let clash = item.reason == Reason::Late && view["ops"].get(&item.op_id).is_some();
                let mut with: Vec<String> = item.detail.clone();
                with.retain(|id| view["ops"].get(id).is_some());
                with.sort();
                assert_eq!(over.as_ref().map(keys), clash.then_some(with), "{name}: over");
                assert_eq!(json!(item), plain, "{name}");
                // the op is there to be read while it waits or is in Trash, and no longer
                let held = matches!(view["outcomes"][&item.op_id]["state"].as_str(), Some("waiting" | "trash"));
                assert_eq!(view["ops"].get(&item.op_id).is_some(), held, "{name}: {}", item.op_id);
            }
            for outcome in view["outcomes"].as_object().unwrap().values() {
                let read: Outcome = serde_json::from_value(outcome.clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
                assert_eq!(&json!(read), outcome, "{name}");
            }
            let place = [case["expect"].clone()];
            for press in case["expect"]["presses"].as_array().unwrap_or(&vec![]).iter().chain(&place) {
                let Some(ops) = press["ops"].as_array().filter(|ops| !ops.is_empty()) else { continue };
                // an answer names no entity, as both apps write it: what waits to be sent for one is no chat message
                assert!(
                    ops.iter().all(|o| o["entity_id"].is_null() == (o["kind"] == "front.review_resolve")),
                    "{name}: {ops:?}"
                );
                let ops = Value::Array(ops.iter().map(real_ids).collect()).to_string();
                let mut r = JsonReplica::new("dev", 7);
                let made = if press["unit"] == true { r.create_unit(&ops, NOW) } else { r.create_batch(&ops, NOW) };
                made.unwrap_or_else(|e| panic!("{name}: {e}"));
                batches += 1;
            }
        }
    }
    assert!(batches > 25, "{batches}");
    for case in read("sync_issues.json") {
        for i in case["input"]["issues"].as_array().unwrap() {
            let want = ["at", "code", "entity_id", "id", "kind", "member_id", "message", "payload", "scope"];
            // of a held change, or of what went with an answer to one: which (absent on every other)
            let mut plain = i.clone();
            let held = plain.as_object_mut().unwrap().remove("held");
            let front = i["kind"].as_str().unwrap().starts_with("front.");
            assert_eq!(held.is_some(), front, "{}", case["name"]);
            assert_eq!(keys(&plain), want, "{}", case["name"]);
        }
    }
}

/// "Nothing was changed" is true: one bad op, a repeated id or an id already held, and no op of the
/// batch is added, whichever place it has.
#[test]
fn a_refused_batch_adds_nothing() {
    let create = |id: &str, entity: &str| {
        json!({"id": id, "kind": "member.create", "scope": "account:acct", "entity_id": entity,
            "payload": {"name": "Ember", "visibility": {"mode": "private"}}})
    };
    let remap = |entries: Value| {
        json!({"id": "op-2", "kind": "remap.create", "scope": "account:acct", "entity_id": "rm",
            "payload": {"effective_at": 1, "scope": "partial", "entries": entries, "companion_ids": ["op-1"]}})
    };
    let good = json!([{"id": "e1", "from": ["wren"], "to": ["ember"], "mode": "recreated", "past": "heirs"}]);
    let nobody = json!([{"id": "e1", "from": ["wren"], "to": [], "mode": "recreated", "past": "heirs"}]);
    let mut r = JsonReplica::new("dev", 7);
    let cases = [
        (vec![create("op-1", "ember"), remap(nobody)], "to is empty exactly for dormant, unknown and ended"),
        (vec![create("op-1", "ember"), create("op-1", "ash")], "each change needs an id of its own"),
        (vec![create("op-1", "ember"), create("", "ash")], "each change needs an id of its own"),
    ];
    for (ops, why) in cases {
        let e = r.create_batch(&real_ids(&Value::Array(ops)).to_string(), NOW).unwrap_err();
        assert!(e.contains(why), "{e}");
        assert_eq!(r.pending_count(), 0, "{why}");
        assert!(remaps(&mut r).is_empty(), "{why}");
        let p: Value = serde_json::from_str(&r.projection()).unwrap();
        assert!(p["rows"]["member"].as_object().is_none_or(|m| m.is_empty()), "{why}: no member was created");
    }
    let ops = real_ids(&json!([create("op-1", "ember"), remap(good)])).to_string();
    r.create_batch(&ops, NOW).unwrap();
    assert_eq!(r.pending_count(), 2);
    let again = r.create_batch(&ops, NOW).unwrap_err();
    assert!(again.contains("each change needs an id of its own"), "a second press: {again}");
    assert_eq!(r.pending_count(), 2);
}

/// §4.7: Reverse and Apply again are read back as the remap's `reversed`, and other accounts' remaps
/// are not this account's.
#[test]
fn a_reversal_reads_back() {
    let mut r = JsonReplica::new("dev", 7);
    let batch = |ops: Value| real_ids(&ops).to_string();
    r.create_batch(
        &batch(json!([{"id": "op-1", "kind": "remap.create", "scope": "account:acct", "entity_id": "rm", "payload":
            {"effective_at": 5, "scope": "partial", "entries": [{"id": "e1", "from": ["wren"], "to": [], "mode": "unknown", "past": "keep"}]}}])),
        NOW,
    )
    .unwrap();
    for (id, reversed) in [("op-2", true), ("op-3", false)] {
        r.create_batch(
            &batch(json!([{"id": id, "kind": "remap.reverse", "scope": "account:acct", "entity_id": "rm",
                "payload": {"reversed": reversed}}])),
            NOW,
        )
        .unwrap();
        assert_eq!(remaps(&mut r)[0]["reversed"], reversed);
    }
    let theirs: Value = serde_json::from_str(&r.remaps(&uuid("other"))).unwrap();
    assert_eq!(theirs["remaps"], json!([]));
}

/// IDENTITY §11.2: the hello states what the host can show.
#[test]
fn the_hello_states_the_hosts_capabilities() {
    let mut r = JsonReplica::new("dev", 7);
    let clock = r#"{"wall": 1765000000000, "mono": null, "boot_id": null}"#;
    assert!(!r.connect(clock, "t").unwrap().contains("ident2"));
    r.set_caps(r#"["ident2"]"#).unwrap();
    assert!(r.connect(clock, "t").unwrap().contains("ident2"));
    assert!(r.set_caps("ident2").is_err());
}
