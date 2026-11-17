//! Sealing an op never fails a projection (ENCRYPTION §11.1's E1 row, first form): for every kind
//! and many generated payloads, `open(finish(op, seal every slot of plan(op)))` is the op again
//! and `check` passes on the sealed form.
//!
//! This file needs the `seal` feature (the ciphers); without it it is an empty test binary.
#![cfg(feature = "seal")]
//!
//! The payloads are generated from the class tables, not by hand: a random subset of the sealed
//! and plain paths a kind lists, with a random JSON value at each (the fuzz generators' value
//! strategy, copied below because `tests/payload_fuzz.rs`'s own strategies are private to that
//! test). Two kinds need their shapes built: `pref.set` (the key decides the class) and
//! `feed.set` (a tree of `feed::Expr` nodes). The element ids that name an array element are the
//! ones the tables expect (`poll.options.<id>.text` uses `<id>`).

use std::collections::BTreeSet;

use chorus_core::op::{self, CATALOGUE};
use chorus_core::seal::classes::{KeyRule, OpParts, SERVER_READ_PREF_KEYS, SERVER_READ_PREF_PREFIXES};
use chorus_core::seal::op::{check, finish, open, plan};
use chorus_core::seal::{cipher, pad};
use proptest::prelude::*;
use serde_json::{Map, Value, json};

// ---- the fuzz generators (copied from tests/payload_fuzz.rs) ----

const KEYS: &[&str] = &[
    "account_id",
    "allow",
    "attachments",
    "authors",
    "channel_id",
    "deny",
    "entities",
    "field_id",
    "front",
    "key",
    "length",
    "member_id",
    "message_id",
    "offset",
    "parent_id",
    "parent_message_id",
    "post_id",
    "reply_to",
    "repost_of",
    "role",
    "roles",
    "segments",
    "switch_id",
    "target_id",
    "target_type",
    "text",
    "value",
    "visibility",
    "kind",
    "name",
    "members",
    "member_ids",
    "fronters",
    "started_at",
    "ended_at",
    "occurred_at",
    "cw",
    "quote",
    "forward_of_id",
    "forward_snapshot",
    "blob_hash",
    "emoji",
    "mode",
    "group_id",
    "tags",
    "title",
    "items",
    "member_names",
    "fronts",
    "fronts_delay_min",
    "handover",
    "item_id",
    "done",
    "special",
];

fn pool() -> Vec<String> {
    (0..8u8).map(|i| format!("m{i}")).collect()
}

fn value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        prop_oneof![Just(0i64), Just(-1), Just(i64::MAX), any::<i64>()].prop_map(|n| json!(n)),
        prop_oneof![Just(1.5f64), Just(1e300)].prop_map(|f| json!(f)),
        prop::sample::select(pool()).prop_map(Value::String),
        prop_oneof![Just(String::new()), Just("🌌 a\u{0}b".to_string()), "[a-z_]{0,8}"].prop_map(Value::String),
    ];
    leaf.prop_recursive(3, 24, 6, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..5).prop_map(Value::Array),
            prop::collection::vec((prop::sample::select(KEYS), inner), 0..5)
                .prop_map(|kv| Value::Object(kv.into_iter().map(|(k, v)| (k.to_string(), v)).collect())),
        ]
    })
}

/// A value pulled inside §3.4's JSON domain: a number that is not an integer in ±(2^53 − 1)
/// becomes 0, recursively. `plan` refuses such a number in a sealed leaf — a fraction has no text
/// every platform reproduces — so the generator must not put one there; the refusal is pinned by
/// `plan_refuses_a_plaintext_outside_the_json_domain` instead.
fn canonical(v: &Value) -> Value {
    match v {
        Value::Number(n) if !chorus_core::seal::envelope::is_canonical_number(n) => json!(0),
        Value::Array(xs) => Value::Array(xs.iter().map(canonical).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), canonical(v))).collect()),
        other => other.clone(),
    }
}

// ---- a payload built from the class tables ----

/// One segment of a concrete path: an object key, or the one array element (named by its id, else
/// by its index in the table pattern).
#[derive(Clone, Debug)]
enum Seg {
    Key(String),
    Elem(Option<String>),
}

/// The dotted patterns a kind lists, sealed and plain, without the duplicates a conditional path
/// has (feed's `query_ast.value` is in both tables).
fn patterns(kind: &str) -> Vec<String> {
    let mut out: Vec<String> = op::SEALED
        .iter()
        .filter(|(k, _, _)| *k == kind)
        .map(|(_, path, _)| path.to_string())
        .chain(op::PLAIN_PATHS.iter().filter(|(k, _)| *k == kind).map(|(_, path)| path.to_string()))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The array parents whose elements the schema names by `id`: those with a `…*.id` sibling.
fn id_arrays(patterns: &[String]) -> BTreeSet<String> {
    let all: BTreeSet<&str> = patterns.iter().map(String::as_str).collect();
    let mut out = BTreeSet::new();
    for pattern in patterns {
        let segments: Vec<&str> = pattern.split('.').collect();
        for (i, segment) in segments.iter().enumerate() {
            if *segment != "*" {
                continue;
            }
            let parent = segments[..i].join(".");
            if all.contains(format!("{parent}.*.id").as_str()) {
                out.insert(parent);
            }
        }
    }
    out
}

/// A pattern's concrete segments: an id-named element becomes `e0` (and the element gets that id),
/// any other array element index 0.
fn concrete(pattern: &str, ids: &BTreeSet<String>) -> Vec<Seg> {
    let segments: Vec<&str> = pattern.split('.').collect();
    let mut out = Vec::new();
    for (i, segment) in segments.iter().enumerate() {
        if *segment != "*" {
            out.push(Seg::Key((*segment).to_string()));
            continue;
        }
        let parent = segments[..i].join(".");
        out.push(Seg::Elem(ids.contains(&parent).then(|| "e0".to_string())));
    }
    out
}

fn insert(root: &mut Value, segments: &[Seg], value: Value) {
    let Some((head, rest)) = segments.split_first() else {
        *root = value;
        return;
    };
    match head {
        Seg::Key(key) => {
            if !root.is_object() {
                *root = Value::Object(Map::new());
            }
            let map = root.as_object_mut().expect("an object");
            let child = map.entry(key.clone()).or_insert_with(|| match rest.first() {
                Some(Seg::Elem(_)) => Value::Array(Vec::new()),
                _ => Value::Object(Map::new()),
            });
            insert(child, rest, value);
        }
        Seg::Elem(id) => {
            if !root.is_array() {
                *root = Value::Array(Vec::new());
            }
            let items = root.as_array_mut().expect("a list");
            if items.is_empty() {
                items.push(Value::Object(Map::new()));
            }
            if let Some(id) = id {
                items[0]["id"] = json!(id);
            }
            insert(&mut items[0], rest, value);
        }
    }
}

/// Paths whose value the coordinates need as an id (a string): a random object there has no row.
fn must_be_id(kind: &str, pattern: &str) -> bool {
    matches!(
        (kind, pattern),
        ("field.set_value", "member_id")
            | ("field.set_value", "field_id")
            | ("front.layer", "layer_id")
            | ("front.amend", "target_op_id")
    )
}

/// The keys a sealed path's coordinates cannot do without, so the generator always carries them.
fn always_present(kind: &str) -> &'static [(&'static str, &'static str)] {
    match kind {
        "field.set_value" => &[("member_id", "e0"), ("field_id", "e0")],
        "front.layer" => &[("layer_id", "e0")],
        "front.amend" => &[("target_op_id", "e0")],
        _ => &[],
    }
}

/// The generic payload: a random subset of the kind's listed paths, each with a random value.
fn generic(kind: &str, picks: &[bool], vals: &[Value]) -> Value {
    let patterns = patterns(kind);
    let ids = id_arrays(&patterns);
    let mut payload = Value::Object(Map::new());
    for (path, value) in always_present(kind) {
        insert(&mut payload, &concrete(path, &ids), json!(value));
    }
    for (i, pattern) in patterns.iter().enumerate() {
        if pattern.starts_with("query_ast") || !picks[i % picks.len()] {
            continue;
        }
        let value = if must_be_id(kind, pattern) || pattern.ends_with(".*.id") {
            json!("e0")
        } else {
            canonical(&vals[i % vals.len()])
        };
        insert(&mut payload, &concrete(pattern, &ids), value);
    }
    payload
}

/// A `pref.set` payload: the key family decides what `value` is (§2.2) — a server-read key's value
/// is plain, an ordinary key's is sealed, and a member's state either splits or clears.
fn pref(picks: &[bool], vals: &[Value]) -> Value {
    let pick = |i: usize| picks[i % picks.len()];
    let val = |i: usize| canonical(&vals[i % vals.len()]);
    let (key, value) = match (pick(0), pick(1)) {
        (true, true) => {
            // a member's state, sometimes cleared
            if pick(2) {
                ("member_status:m0".to_string(), Value::Null)
            } else {
                let mut state = Map::new();
                for (i, part) in
                    ["at", "clear_on_leave", "audience", "sealed", "tags", "note", "text"].iter().enumerate()
                {
                    if pick(i + 3) {
                        state.insert((*part).to_string(), val(i));
                    }
                }
                ("member_status:m0".to_string(), Value::Object(state))
            }
        }
        (true, false) => {
            // a key the server reads
            let key = if pick(2) {
                SERVER_READ_PREF_KEYS[pick(3) as usize % SERVER_READ_PREF_KEYS.len()].to_string()
            } else {
                format!("{}{}", SERVER_READ_PREF_PREFIXES[pick(3) as usize % SERVER_READ_PREF_PREFIXES.len()], "m0")
            };
            (key, val(4))
        }
        _ => ("theme".to_string(), val(4)),
    };
    json!({"device": "", "key": key, "value": value})
}

/// A feed's query tree, one node of every operator kind (§6.7). Word operands are what sealing
/// cares about; the words come from the fuzz values, coerced to text.
fn feed_node(i: usize, words: &[String]) -> Value {
    let word = |j: usize| Value::String(words[j % words.len()].clone());
    match i % 15 {
        0 => json!({"op":"and","args":[]}),
        1 => json!({"op":"or","args":[feed_node(7, words)]}),
        2 => json!({"op":"not","arg":feed_node(8, words)}),
        3 => json!({"op":"from","from":{"type":"name","name":word(1)}}),
        4 => json!({"op":"from","from":{"type":"list","name":word(2)}}),
        5 => json!({"op":"kind","value":"entry"}),
        6 => json!({"op":"has","value":"image"}),
        7 => json!({"op":"tag","value":word(3)}),
        8 => json!({"op":"mood","value":word(4)}),
        9 => json!({"op":"text","value":word(5)}),
        10 => json!({"op":"in","value":word(6)}),
        11 => json!({"op":"reply","value":true}),
        12 => json!({"op":"since","at":{"type":"ago","ms":86_400_000}}),
        13 => json!({"op":"until","at":{"type":"date","date":"2026-11-01"}}),
        _ => json!({"op":"fronting","value":false}),
    }
}

fn feed(picks: &[bool], vals: &[Value]) -> Value {
    let pick = |i: usize| picks[i % picks.len()];
    let words: Vec<String> = (0..7)
        .map(|i| match &vals[i % vals.len()] {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .collect();
    let mut payload = Map::new();
    for (i, field) in ["name", "description", "query"].iter().enumerate() {
        if pick(i) {
            payload.insert((*field).to_string(), Value::String(words[i % words.len()].clone()));
        }
    }
    payload.insert("visibility".into(), json!({"mode": "private"}));
    let node = (picks[3] as usize) + words[0].len();
    payload.insert("query_ast".into(), feed_node(node, &words));
    Value::Object(payload)
}

fn payload_for(kind: &str, picks: &[bool], vals: &[Value]) -> Value {
    match kind {
        "pref.set" => pref(picks, vals),
        "feed.set" => feed(picks, vals),
        _ => generic(kind, picks, vals),
    }
}

// ---- the property ----

fn key(rule: KeyRule) -> [u8; 32] {
    match rule {
        KeyRule::Private => [0x11; 32],
        KeyRule::Space => [0x22; 32],
        KeyRule::Attached => [0x33; 32],
        KeyRule::Item => [0x44; 32],
        KeyRule::Card => [0x55; 32],
        KeyRule::Audience(_) => [0x66; 32],
    }
}

fn seal_all(slots: &[chorus_core::seal::op::Slot]) -> Vec<(String, Value)> {
    slots
        .iter()
        .enumerate()
        .map(|(i, slot)| {
            let nonce = [i as u8 + 1; 12];
            // the slot carries the canonical text unpadded; `cipher::seal_k` pads it once
            let env = cipher::seal_k(&key(slot.rule), &nonce, &slot.ad, &slot.canonical).expect("a test key seals");
            (slot.path.clone(), env.to_value())
        })
        .collect()
}

fn round_trip(kind: &str, payload: &Value) {
    let parts = OpParts { kind, scope: Some("space:s1"), entity_id: Some("ent1"), account_id: Some("acc"), payload };
    let slots = plan(parts, None).unwrap_or_else(|e| panic!("{kind}: plan: {e}\n{payload}"));
    let sealed = finish(kind, payload, &seal_all(&slots)).unwrap_or_else(|e| panic!("{kind}: finish: {e}"));
    let failures = check(kind, &sealed);
    assert!(failures.is_empty(), "{kind}: check: {failures:?}\n{sealed}");
    // the sealed op classifies to the same paths (nothing dropped, nothing new)
    let again = plan(
        OpParts { kind, scope: Some("space:s1"), entity_id: Some("ent1"), account_id: Some("acc"), payload: &sealed },
        None,
    )
    .unwrap_or_else(|e| panic!("{kind}: plan of the sealed op: {e}"));
    let paths: Vec<&str> = slots.iter().map(|s| s.path.as_str()).collect();
    let sealed_paths: Vec<&str> = again.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(paths, sealed_paths, "{kind}: the sealed op's paths");
    // every value opens with the key its rule names
    let resolve = |rule: KeyRule, _field: Option<&'static str>, _kids: &[[u8; 16]]| vec![key(rule)];
    let opened = open(
        OpParts { kind, scope: Some("space:s1"), entity_id: Some("ent1"), account_id: Some("acc"), payload: &sealed },
        None,
        resolve,
    )
    .unwrap_or_else(|failures| panic!("{kind}: open: {failures:?}\n{sealed}"));
    assert_eq!(&opened, payload, "{kind}: open gave the op back");
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, failure_persistence: None, ..ProptestConfig::default() })]

    /// Every kind, many payloads: the op comes back unchanged and the server's check passes.
    #[test]
    fn sealing_and_opening_never_changes_an_op(
        picks in prop::collection::vec(any::<bool>(), 40..41),
        vals in prop::collection::vec(value(), 40..41),
    ) {
        for spec in CATALOGUE {
            let payload = payload_for(spec.kind, &picks, &vals);
            round_trip(spec.kind, &payload);
        }
    }
}

/// A sanity check that the generator is not trivial: a message really gets its words sealed.
#[test]
fn the_generator_produces_sealed_paths() {
    let picks = vec![true; 40];
    let vals: Vec<Value> = (0..40).map(|i| json!(format!("v{i}"))).collect();
    let payload = payload_for("message.send", &picks, &vals);
    let parts = OpParts {
        kind: "message.send",
        scope: Some("space:s1"),
        entity_id: Some("m1"),
        account_id: Some("a"),
        payload: &payload,
    };
    let slots = plan(parts, None).unwrap();
    let paths: Vec<&str> = slots.iter().map(|s| s.path.as_str()).collect();
    assert!(paths.contains(&"text"), "{paths:?}");
    assert!(paths.contains(&"poll.options.e0.text"), "{paths:?}");
    assert!(!slots.is_empty());
    // and the plan's AD and canonical plaintext are usable as they stand
    assert!(slots[0].ad.starts_with(b"chorus-seal/1\0"));
    assert!(!pad::is_padded_len(slots[0].canonical.len() as u64), "the slot must not be padded");
}
