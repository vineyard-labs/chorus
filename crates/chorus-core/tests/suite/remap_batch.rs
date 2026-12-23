//! The remap sheet's write, through core (IDENTITY §4.11, slice I3b): every batch the two apps
//! write (`fixtures/remap_batch/`) passes core's checks, lands as one, and reads back as the
//! remap it says. The builders are the apps' (`web/src/lib/remap.ts`, Android's `Remap.kt`); this
//! is what their fixtures mean to core.

use std::fs;
use std::path::PathBuf;

use chorus_core::api::JsonReplica;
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
    let one =
        |v: &Value| v.as_str().map_or_else(|| v.clone(), |s| if s.is_empty() { json!("") } else { json!(uuid(s)) });
    match v {
        Value::Object(m) => m
            .iter()
            .map(|(k, v)| {
                let v = match (k.as_str(), v) {
                    ("id" | "entity_id" | "root" | "target_op_id" | "member_id", v) => one(v),
                    ("from" | "to" | "companion_ids", Value::Array(a)) => a.iter().map(one).collect(),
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
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/remap_batch");
    let mut files: Vec<PathBuf> = fs::read_dir(dir).unwrap().map(|f| f.unwrap().path()).collect();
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
