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

use chorus_core::api;
use chorus_core::op::{self, CATALOGUE};
use chorus_core::seal::classes::{
    Created, KeyRule, OpParts, SERVER_READ_PREF_KEYS, SERVER_READ_PREF_PREFIXES, Segment,
};
use chorus_core::seal::op::{check, finish, open, open_finish, open_plan, plan, plan_input, reseal};
use chorus_core::seal::{ad, cipher, enc, envelope, pad};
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

/// One segment of a concrete path: an object key, or an array element — its index, and whether the
/// array names elements by `id` (then the element carries `e<index>`).
#[derive(Clone, Debug)]
enum Seg {
    Key(String),
    Elem { index: usize, size: usize, by_id: bool },
}

/// The dotted patterns a kind lists, sealed and plain, without the duplicates a conditional path
/// has (feed's `query_ast.value` is in both tables) — plus every field the catalogue's allowlist
/// accepts, so a field added to `KindSpec::fields` but to neither table is generated here and makes
/// the property fail on `classify`, instead of never appearing in a payload at all.
fn patterns(kind: &str) -> Vec<String> {
    let mut out: Vec<String> = op::SEALED
        .iter()
        .filter(|(k, _, _)| *k == kind)
        .map(|(_, path, _)| path.to_string())
        .chain(op::PLAIN_PATHS.iter().filter(|(k, _)| *k == kind).map(|(_, path)| path.to_string()))
        .collect();
    if let Some(spec) = op::spec(kind) {
        // the catalogue's allowlist, minus a field only a create may carry when this kind is a set
        // (the classes test's `accepted_fields` applies the same rule). Append, Revise and Special
        // kinds have no allowlist here, so their accepted fields come from `FIELD_RULES` and
        // `payload_shape`, which `classes.rs::every_accepted_field_is_classified` and
        // `every_field_a_kind_accepts_is_in_its_samples` cover at the classification level.
        for field in spec.fields {
            let create_only_on_a_set = matches!(spec.action, op::Action::Set) && spec.create_only.contains(field);
            if !create_only_on_a_set {
                out.push((*field).to_string());
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Ordinary array parents with a `…*.id` sibling use ids. Copied attachments use positions.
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
            if !parent.ends_with(".attachments") && all.contains(format!("{parent}.*.id").as_str()) {
                out.insert(parent);
            }
        }
    }
    out
}

/// How many elements an array of this parent carries: 2 or 3, decided by the parent and the picks so
/// that every pattern of the same array agrees (a quote's `items` must have one length).
fn array_size(parent: &str, picks: &[bool]) -> usize {
    let mix = parent.bytes().fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b as usize));
    let seeded = mix.wrapping_add(picks.iter().filter(|p| **p).count());
    2 + seeded % 2
}

/// A pattern's concrete paths: one for each element of each array it names, so every element of a
/// 2- or 3-element array carries every field the tables give it (an id-addressed element carries
/// its own id, `e0`, `e1`, …).
fn concretes(pattern: &str, ids: &BTreeSet<String>, picks: &[bool]) -> Vec<Vec<Seg>> {
    let segments: Vec<&str> = pattern.split('.').collect();
    let mut out: Vec<Vec<Seg>> = vec![Vec::new()];
    for (i, segment) in segments.iter().enumerate() {
        if *segment != "*" {
            for path in &mut out {
                path.push(Seg::Key((*segment).to_string()));
            }
            continue;
        }
        let parent = segments[..i].join(".");
        let size = array_size(&parent, picks);
        let by_id = ids.contains(&parent);
        let mut next = Vec::with_capacity(out.len() * size);
        for path in out {
            for index in 0..size {
                let mut path = path.clone();
                path.push(Seg::Elem { index, size, by_id });
                next.push(path);
            }
        }
        out = next;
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
                Some(Seg::Elem { .. }) => Value::Array(Vec::new()),
                _ => Value::Object(Map::new()),
            });
            insert(child, rest, value);
        }
        Seg::Elem { index, size, by_id } => {
            if !root.is_array() {
                *root = Value::Array(Vec::new());
            }
            let items = root.as_array_mut().expect("a list");
            while items.len() < *size {
                let mut element = Map::new();
                if *by_id {
                    element.insert("id".into(), json!(format!("e{}", items.len())));
                }
                items.push(Value::Object(element));
            }
            if *by_id {
                // every element of an id-addressed array carries its own id (2.1): the array's
                // elements must not answer to one name
                for (k, item) in items.iter_mut().enumerate() {
                    if item.get("id").and_then(Value::as_str).is_none_or(str::is_empty) {
                        item["id"] = json!(format!("e{k}"));
                    }
                }
            }
            insert(&mut items[*index], rest, value);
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

/// Paths §3.3 binds into a sealed value's AD in some table (`classes::bound_values_opt`). §3.4 lets
/// a writer bind only `null`, a string, an integer in ±(2⁵³ − 1) or a list of strings there, and
/// plan refuses anything else (laneB F6), so the round-trip property, which says every op a writer
/// may seal comes back unchanged, draws those values from that domain. `every_accepted_plan_checks
/// _and_opens` still puts arbitrary values there.
fn is_bound_path(pattern: &str) -> bool {
    const TOP: [&str; 8] =
        ["channel_id", "authors", "attachments", "blob_hash", "thumb_blob_hash", "size", "avatar_blob", "banner_blob"];
    if TOP.contains(&pattern) || pattern == "quote.message_id" {
        return true;
    }
    if let Some((_, field)) = pattern.split_once(".attachments.*.") {
        return ["id", "account_id", "blob_hash", "thumb_blob_hash", "size"].contains(&field);
    }
    ["quote.items.*.", "forward_snapshot.*."]
        .iter()
        .filter_map(|prefix| pattern.strip_prefix(prefix))
        .any(|rest| ["message_id", "authors", "occurred_at"].contains(&rest))
}

/// A generated value as a bound value: kept when `ad::bound_text` (the judge plan uses) takes it,
/// otherwise a string.
fn bound_safe(value: Value) -> Value {
    if ad::bound_text(&value).is_ok() { value } else { json!("b0") }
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
        for concrete in concretes(path, &ids, picks) {
            insert(&mut payload, &concrete, json!(value));
        }
    }
    for (i, pattern) in patterns.iter().enumerate() {
        // `…*.id` needs no value of its own: `insert` gives every element of an id-addressed array
        // its own id, which is what the path then classifies
        let generated_id = pattern.strip_suffix(".*.id").is_some_and(|parent| ids.contains(parent));
        if pattern.starts_with("query_ast") || generated_id || !picks[i % picks.len()] {
            continue;
        }
        let value = if must_be_id(kind, pattern) {
            json!("e0")
        } else if is_bound_path(pattern) {
            bound_safe(canonical(&vals[i % vals.len()]))
        } else {
            canonical(&vals[i % vals.len()])
        };
        for concrete in concretes(pattern, &ids, picks) {
            insert(&mut payload, &concrete, value.clone());
        }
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

/// A feed's query tree (§6.7): every operator kind, and `and`/`or`/`not` genuinely nested — a
/// sealed `text`, `tag`, `mood`, `in` or `from` word two or three levels down, which is the shape
/// that `check`/`open` used to reject (the tree's leaves are envelopes once sealed). `depth` caps
/// the nesting; the words come from the fuzz values, coerced to text.
fn feed_node(i: usize, words: &[String], depth: usize) -> Value {
    let word = |j: usize| Value::String(words[j % words.len()].clone());
    let child = |k: usize| feed_node(i.wrapping_mul(7).wrapping_add(k), words, depth + 1);
    let nested = depth < 3;
    match i % 15 {
        0 if nested => json!({"op":"and","args":[child(1)]}),
        1 if nested => json!({"op":"and","args":[child(2), child(3)]}),
        2 if nested => json!({"op":"or","args":[child(4)]}),
        3 if nested => json!({"op":"or","args":[child(5), child(6), child(7)]}),
        4 if nested => json!({"op":"not","arg":child(8)}),
        5 => json!({"op":"from","from":{"type":"name","name":word(1)}}),
        6 => json!({"op":"from","from":{"type":"list","name":word(2)}}),
        7 => json!({"op":"kind","value":"entry"}),
        8 => json!({"op":"has","value":"image"}),
        9 => json!({"op":"tag","value":word(3)}),
        10 => json!({"op":"mood","value":word(4)}),
        11 => json!({"op":"text","value":word(5)}),
        12 => json!({"op":"in","value":word(6)}),
        13 => json!({"op":"reply","value":true}),
        _ => match i % 3 {
            0 => json!({"op":"since","at":{"type":"ago","ms":86_400_000}}),
            1 => json!({"op":"until","at":{"type":"date","date":"2026-11-01"}}),
            _ => json!({"op":"fronting","value":false}),
        },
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
    payload.insert("query_ast".into(), feed_node(node, &words, 0));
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

/// The op that created the item an edit changes (§3.3), for the kinds that revise one.
fn created_for(kind: &str) -> Option<Value> {
    match kind {
        "message.edit" => Some(json!({"channel_id":"ch1","authors":["m1"],"attachments":["a1"],
            "text":"the words before the edit","entities":[{"type":"bold","offset":0,"length":1}]})),
        "post.edit" => Some(json!({"authors":["m1"],"attachments":[],"title":"t","text":"before",
            "entities":[],"visibility":"public"})),
        "attachment.set" => Some(json!({"blob_hash":"h1","thumb_blob_hash":null,"size":12,
            "alt_text":"before","is_spoiler":false})),
        _ => None,
    }
}

/// Replace a generated file key (the record's, or a card's own) with `b64(F)` for 32 bytes, so the
/// round trip exercises sealing rather than the writer's §3.6 refusal of an unusable key.
fn normalize_file_keys(kind: &str, payload: &Value) -> Value {
    let good = json!(enc::b64(&[0x77; 32]));
    let mut out = payload.clone();
    if let Ok(classified) = chorus_core::seal::classes::classify(kind, payload) {
        for (path, _) in &classified.sealed {
            if matches!(path.rsplit('.').next(), Some("file_key" | "avatar_key" | "banner_key")) {
                let segments = classified.segments(path).unwrap();
                if get(payload, segments).is_some_and(|value| !value.is_null()) {
                    put(&mut out, segments, good.clone());
                }
            }
        }
    }
    if kind == "card.set"
        && let Some(card) = out.get_mut("card").and_then(Value::as_object_mut)
        && card.get("avatar_key").is_some_and(|v| !v.is_null())
    {
        card.insert("avatar_key".to_string(), good);
    }
    out
}

fn round_trip(kind: &str, payload: &Value) {
    // a file key is b64(F) for 32 bytes (§3.6), which the writer now refuses otherwise; the
    // generator puts arbitrary JSON at every sealed path, so the file-key paths it chose get a
    // genuine key and the round trip is about sealing, not about that refusal (Astra A3)
    let normalized = normalize_file_keys(kind, payload);
    let payload = &normalized;
    let parts = OpParts {
        kind,
        scope: Some("space:s1"),
        entity_id: Some("ent1"),
        account_id: Some("acc"),
        event_id: Some("op_1"),
        payload,
    };
    // an edit binds the creating op's values and account, not its own (§3.3)
    let created = created_for(kind);
    let creator = created.as_ref().map(|c| Created { account_id: "acc_creator", payload: c });
    let slots = plan(parts, creator).unwrap_or_else(|e| panic!("{kind}: plan: {e}\n{payload}"));
    let sealed =
        finish(parts, creator, &slots.input, &seal_all(&slots)).unwrap_or_else(|e| panic!("{kind}: finish: {e}"));
    let failures = check(kind, &sealed);
    assert!(failures.is_empty(), "{kind}: check: {failures:?}\n{sealed}");
    // the sealed op has nothing left to seal: a retry plans as the empty list, and finishing it with
    // that list gives the op back unchanged rather than sealing an envelope inside an envelope
    // (laneB E1 fix-r4 F1)
    let again = plan(
        OpParts {
            kind,
            scope: Some("space:s1"),
            entity_id: Some("ent1"),
            account_id: Some("acc"),
            event_id: Some("op_1"),
            payload: &sealed,
        },
        creator,
    )
    .unwrap_or_else(|e| panic!("{kind}: plan of the sealed op: {e}"));
    assert!(
        again.is_empty(),
        "{kind}: the sealed op plans slots: {:?}",
        again.iter().map(|s| &s.path).collect::<Vec<_>>()
    );
    let unchanged = finish(OpParts { payload: &sealed, ..parts }, creator, &again.input, &[])
        .unwrap_or_else(|e| panic!("{kind}: finish of the sealed op: {e}"));
    assert_eq!(unchanged, sealed, "{kind}: finishing the sealed op with no slots changed it");
    let paths: Vec<&str> = slots.iter().map(|s| s.path.as_str()).collect();
    // the keyless opener names the same paths with the same ADs, so the cipher loop it feeds opens
    // exactly what the plan sealed (E1d, D-443)
    let opener = open_plan(
        OpParts {
            kind,
            scope: Some("space:s1"),
            entity_id: Some("ent1"),
            account_id: Some("acc"),
            event_id: Some("op_1"),
            payload: &sealed,
        },
        creator,
    );
    assert!(opener.failures.is_empty(), "{kind}: open_plan: {:?}", opener.failures);
    let open_paths: Vec<&str> = opener.slots.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(paths, open_paths, "{kind}: the opener's slots");
    for slot in &opener.slots {
        let planned = slots.iter().find(|s| s.path == slot.path).unwrap_or_else(|| panic!("{kind}: {}", slot.path));
        assert_eq!(slot.ad, planned.ad, "{kind}: {} AD", slot.path);
        assert_eq!(slot.bound, planned.bound, "{kind}: {} bound values", slot.path);
        assert_eq!(slot.rule, planned.rule, "{kind}: {} rule", slot.path);
    }
    // every value opens with the key its rule names
    let resolve = |rule: KeyRule, _field: Option<&'static str>, _kids: &[[u8; 16]]| vec![key(rule)];
    let opened = open(
        OpParts {
            kind,
            scope: Some("space:s1"),
            entity_id: Some("ent1"),
            account_id: Some("acc"),
            event_id: Some("op_1"),
            payload: &sealed,
        },
        creator,
        resolve,
    )
    .unwrap_or_else(|failures| panic!("{kind}: open: {failures:?}\n{sealed}"));
    assert_eq!(&opened.op, payload, "{kind}: open gave the op back");
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, failure_persistence: None, ..ProptestConfig::default() })]

    /// Every kind, many payloads: the op comes back unchanged and the server's check passes. The
    /// payloads carry several elements per array, recursive feed trees, unicode, and the creating
    /// op for an edit.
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

/// §2.1's structural rules at the op entry points: a key that would alias a path, the wildcard,
/// an empty key, a unicode look-alike of a real field and a key with no class are refused at
/// every structural position (top level, inside a container, inside an id-addressed array's
/// element, inside a quote item and inside a quoted attachment), while a `$s`-shaped object on a
/// plain path is `bad_envelope` from `check` and from `open`.
#[test]
fn an_adversarial_key_at_any_structural_position_is_refused() {
    /// One step of a descent into the base payload: an object key, or the first element of an
    /// array. A key on an array itself is not a thing, so every parent ends on an object.
    #[derive(Clone, Copy, Debug)]
    enum Step {
        Key(&'static str),
        First,
    }
    let base = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "poll":{"question":"q","multiple":false,"options":[{"id":"a","text":"Yes"}]},
        "quote":{"message_id":"m0","offset":0,"length":1,"text":"o","entities":[],
            "items":[{"message_id":"m1","authors":["m1"],"occurred_at":1,"text":"q","entities":[],
                "attachments":[{"id":"a1","blob_hash":"h","filename":"f","mime":"m","size":1,
                    "alt_text":"","is_spoiler":false}]}]}});
    // a key that aliases a real sealed path, the wildcard, an empty key, a look-alike (Cyrillic
    // е), a case variant, a path-looking key and a key that is simply unknown
    let keys = ["text.x", "*", "", "t\u{0435}xt", "TEXT", "quote.text", "id.0", "nope"];
    let parents: [&[Step]; 6] = [
        &[],
        &[Step::Key("poll")],
        &[Step::Key("poll"), Step::Key("options"), Step::First],
        &[Step::Key("quote")],
        &[Step::Key("quote"), Step::Key("items"), Step::First],
        &[Step::Key("quote"), Step::Key("items"), Step::First, Step::Key("attachments"), Step::First],
    ];
    for parent in parents {
        for key in keys {
            let mut payload = base.clone();
            let mut target = &mut payload;
            for step in parent {
                target = match (target, step) {
                    (Value::Object(map), Step::Key(key)) => map.get_mut(*key).expect("the base carries it"),
                    (Value::Array(items), Step::First) => &mut items[0],
                    _ => panic!("the base does not carry {parent:?}"),
                };
            }
            let Value::Object(map) = target else { panic!("{parent:?} does not end on an object") };
            map.insert(key.to_string(), json!("x"));
            // the key really is at that position: a test that silently inserted somewhere else
            // would prove nothing, which is what a wrong descent did before this assertion
            let mut probe = &payload;
            for step in parent {
                probe = match (probe, step) {
                    (Value::Object(map), Step::Key(key)) => &map[*key],
                    (Value::Array(items), Step::First) => &items[0],
                    _ => unreachable!("the same descent as above"),
                };
            }
            assert_eq!(probe.get(key), Some(&json!("x")), "{parent:?} + {key:?} is not where it should be");
            let refused = plan(parts_of("message.send", &payload), None).is_err();
            assert!(refused, "{parent:?} + {key:?} was accepted: {payload}");
            assert_eq!(check("message.send", &payload), vec![(String::new(), "bad_input")]);
        }
    }
    // an envelope where a plain value belongs: refused at ingest, and opening names the path
    let mut spoofed = base;
    spoofed["channel_id"] = json!({"$s":1,"c":"AA","k":"AA","n":"AA"});
    let failures = check("message.send", &spoofed);
    assert!(failures.contains(&("channel_id".into(), "bad_envelope")), "{failures:?}");
    let opened = open(parts_of("message.send", &spoofed), None, |r, _, _| vec![key(r)]).unwrap_err();
    assert!(opened.contains(&("channel_id".into(), "bad_envelope")), "{opened:?}");
}

/// A sealed feed's tree is a tree of envelopes, and `check` and `open` read it back (§6.7):
/// `text`, `in` and `from` leaves under `and`/`or`/`not`, three levels down. Before `af28d035`'s
/// follow-up the walk refused an envelope where a word belongs, so every sealed feed failed both.
#[test]
fn a_sealed_feed_tree_opens_at_any_depth() {
    let payload = json!({"name":"Therapy","description":null,"query":"in:\"therapy notes\" from:@kai",
    "visibility":{"mode":"private"},
    "query_ast":{"op":"and","args":[
        {"op":"in","value":"therapy notes"},
        {"op":"or","args":[
            {"op":"not","arg":{"op":"tag","value":"vent"}},
            {"op":"and","args":[{"op":"text","value":"coping"},{"op":"from","from":{"type":"name","name":"kai"}}]}
        ]}
    ]}});
    let slots = plan(parts_of("feed.set", &payload), None).unwrap();
    assert!(slots.iter().any(|s| s.path == "query_ast.args.1.args.1.args.0.value"), "{slots:?}");
    let sealed = finish(parts_of("feed.set", &payload), None, &slots.input, &seal_all(&slots)).unwrap();
    assert!(check("feed.set", &sealed).is_empty(), "{:?}", check("feed.set", &sealed));
    let opened = open(parts_of("feed.set", &sealed), None, |rule, _, _| vec![key(rule)]).unwrap().op;
    assert_eq!(opened, payload);
}

/// The op that plans or opens an op needs only the identity parts; the property test uses the same
/// helper for one-off payloads.
fn parts_of<'a>(kind: &'a str, payload: &'a Value) -> OpParts<'a> {
    OpParts {
        kind,
        scope: Some("space:s1"),
        entity_id: Some("ent1"),
        account_id: Some("acc"),
        event_id: Some("op_1"),
        payload,
    }
}

/// Astra b3-1 through the JSON entry point: a local op has no account until ingest stamps one, so
/// planning it must be given the account the device knows; a missing, null or non-string one is
/// `bad_input`, never `"account": null`.
#[test]
fn the_json_plan_requires_the_creating_account() {
    let op = |account: Value| {
        json!({"account_id": account, "entity_id":"m1", "kind":"message.send",
            "payload":{"authors":["m1"],"channel_id":"ch1","entities":[],"text":"hi"},
            "scope":"space:s1"})
        .to_string()
    };
    let plan: Value = serde_json::from_str(&chorus_core::api::seal_op_plan(&op(json!("acc")), "").unwrap()).unwrap();
    assert_eq!(plan["slots"][0]["bound"][0], json!(["account", "acc"]), "{plan}");
    for account in [Value::Null, json!(""), json!({"a":1})] {
        assert!(chorus_core::api::seal_op_plan(&op(account.clone()), "").is_err(), "{account}");
    }
    // a missing account_id is the same refusal
    let mut missing: Value = serde_json::from_str(&op(json!("acc"))).unwrap();
    missing.as_object_mut().unwrap().remove("account_id");
    assert!(chorus_core::api::seal_op_plan(&missing.to_string(), "").is_err());
}

#[test]
fn local_ops_without_an_account_binding_survive_ingest_stamping() {
    let key = [0x11; 32];
    let keys = json!({"private": [enc::b64(&key)], "audience": [enc::b64(&key)]}).to_string();
    for (kind, payload) in
        [("stage.save", json!({"definition": {"sections": []}})), ("member.set", json!({"display_name": "Kai"}))]
    {
        let mut op = json!({"kind": kind, "entity_id": "row", "scope": "account:acc", "payload": payload});
        let mut sealed: Value = serde_json::from_str(&seal_json_op(&op, "", &key)).unwrap();
        sealed["account_id"] = json!("acc");
        op["account_id"] = json!("acc");
        assert_eq!(
            api::seal_op_open(&sealed.to_string(), "", &keys).unwrap(),
            json!({"ok": true, "op": op}).to_string(),
            "{kind}",
        );
    }
    // Preference coordinates encode the account id.
    let pref = json!({"kind": "pref.set", "scope": "account:acc", "payload": {"key": "layout", "value": "level"}});
    assert_eq!(api::seal_op_plan(&pref.to_string(), ""), Err("bad_input".into()));
}

fn nested_value(depth: usize) -> Value {
    (0..depth).fold(json!("x[\"]"), |inner, _| json!([inner]))
}

fn seal_json_op(op: &Value, created: &str, key: &[u8; 32]) -> String {
    let text = op.to_string();
    let plan: Value = serde_json::from_str(&api::seal_op_plan(&text, created).unwrap()).unwrap();
    let slots = plan["slots"].as_array().unwrap();
    assert!(!slots.is_empty());
    let sealed: Vec<_> = slots
        .iter()
        .enumerate()
        .map(|(i, slot)| {
            let ad = enc::unb64(slot["ad"].as_str().unwrap(), "ad").unwrap();
            let canonical = enc::unb64(slot["canonical"].as_str().unwrap(), "canonical").unwrap();
            let wrap_nonce = [i as u8 + 1; 12];
            let audiences = [cipher::Audience { key, wrap_nonce: &wrap_nonce }];
            let envelope = cipher::seal_w(&[0x99; 32], &[i as u8; 12], &audiences, &ad, &canonical).unwrap().to_value();
            json!({"path": slot["path"], "envelope": envelope})
        })
        .collect();
    api::seal_op_finish(&text, created, &json!({"input": plan["input"], "slots": sealed}).to_string()).unwrap()
}

#[test]
fn whole_ops_open_leaves_at_the_nesting_limit() {
    let limit = envelope::MAX_DEPTH;
    let key = [0x11; 32];
    let keys = json!({"private": [enc::b64(&key)], "audience:audience": [enc::b64(&key)]}).to_string();
    for (kind, path) in [("stage.save", "/payload/definition"), ("pref.set", "/payload/value/sealed")] {
        let payload = match kind {
            "stage.save" => json!({"name": "s", "definition": nested_value(limit)}),
            _ => json!({"key": "member_status:m0", "value": {
                "audience": {"mode": "private"}, "sealed": nested_value(limit),
            }}),
        };
        let mut op = json!({
            "account_id": "acc", "entity_id": "row", "kind": kind, "payload": payload, "scope": "account:acc",
        });
        let sealed = seal_json_op(&op, "", &key);
        let opened = api::seal_op_open(&sealed, "", &keys).unwrap();
        assert_eq!(opened, json!({"ok": true, "op": op}).to_string(), "{kind}");
        *op.pointer_mut(path).unwrap() = nested_value(limit + 1);
        assert_eq!(api::seal_op_plan(&op.to_string(), ""), Err("bad_input".into()), "{kind}");
    }
}

/// b3-r3 A2: a plan the JSON entry points accept must be one they can finish, check and open in
/// either envelope form. A feed's word operand can sit as deep in `query_ast` as the op parser
/// allows; sealing replaces it with an envelope, which is up to three containers (`w`: the object,
/// its wrap list and a `[kid, wrap]` pair), so a plan that left no room for it produced an op that
/// `seal_op_check` and `seal_op_open` then refused as too deep.
#[test]
fn every_accepted_feed_plan_finishes_checks_and_opens_in_both_forms() {
    let key = [0x11; 32];
    let keys = json!({"private": [enc::b64(&key)], "audience": [enc::b64(&key)],
        "audience:visibility": [enc::b64(&key)]})
    .to_string();
    let mut accepted = 0;
    for levels in 120..=136 {
        // `not` nodes add one container each: op > payload > query_ast > levels × not > the tag node
        let mut node = json!({"op": "tag", "value": "deep"});
        for _ in 0..levels {
            node = json!({"op": "not", "arg": node});
        }
        let op = json!({"account_id": "acc", "entity_id": "f1", "kind": "feed.set", "scope": "account:acc",
            "payload": {"name": "n", "visibility": {"mode": "private"}, "query_ast": node}});
        let text = op.to_string();
        let Ok(plan) = api::seal_op_plan(&text, "") else { continue };
        accepted += 1;
        let plan: Value = serde_json::from_str(&plan).unwrap();
        for form in ["k", "w"] {
            let sealed: Vec<_> = plan["slots"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(i, slot)| {
                    let ad = enc::unb64(slot["ad"].as_str().unwrap(), "ad").unwrap();
                    let canonical = enc::unb64(slot["canonical"].as_str().unwrap(), "canonical").unwrap();
                    let envelope = if form == "k" {
                        cipher::seal_k(&key, &[i as u8; 12], &ad, &canonical).unwrap().to_value()
                    } else {
                        let wrap_nonce = [i as u8 + 1; 12];
                        let audiences = [cipher::Audience { key: &key, wrap_nonce: &wrap_nonce }];
                        cipher::seal_w(&[0x99; 32], &[i as u8; 12], &audiences, &ad, &canonical).unwrap().to_value()
                    };
                    json!({"path": slot["path"], "envelope": envelope})
                })
                .collect();
            let finished =
                api::seal_op_finish(&text, "", &json!({"input": plan["input"], "slots": sealed}).to_string())
                    .unwrap_or_else(|e| panic!("{levels} levels, {form}: finish {e}"));
            let checked =
                api::seal_op_check(&finished).unwrap_or_else(|e| panic!("{levels} levels, {form}: check {e}"));
            assert_eq!(checked, json!({"ok": true, "failures": []}).to_string(), "{levels} levels, {form}");
            let opened =
                api::seal_op_open(&finished, "", &keys).unwrap_or_else(|e| panic!("{levels} levels, {form}: open {e}"));
            assert_eq!(opened, json!({"ok": true, "op": op}).to_string(), "{levels} levels, {form}");
        }
    }
    assert!(accepted > 0, "no depth in the range planned at all");
}

#[test]
fn single_values_round_trip_at_the_nesting_limit() {
    let limit = envelope::MAX_DEPTH;
    let key = [0x55; 32];
    let ad = b"ad";
    let mut args = json!({
        "key": enc::b64(&key), "nonce": enc::b64(&[0; 12]), "ad": enc::b64(ad), "value": nested_value(limit),
    });
    let mut multi = json!({
        "content_key": enc::b64(&[0x66; 32]), "nonce": args["nonce"], "ad": args["ad"], "value": args["value"],
        "audiences": [{"key": args["key"], "wrap_nonce": enc::b64(&[1; 12])}],
    });
    for sealed in [api::seal_seal(&args.to_string()).unwrap(), api::seal_seal_multi(&multi.to_string()).unwrap()] {
        let open_args = json!({"envelope": serde_json::from_str::<Value>(&sealed).unwrap(),
            "keys": [args["key"]], "ad": args["ad"]});
        assert_eq!(api::seal_open(&open_args.to_string()).unwrap(), args["value"].to_string());
    }
    let too_deep = nested_value(limit + 1);
    args["value"] = too_deep.clone();
    multi["value"] = too_deep.clone();
    assert_eq!(api::seal_seal(&args.to_string()), Err("bad_input".into()));
    assert_eq!(api::seal_seal_multi(&multi.to_string()), Err("bad_input".into()));
    // A sender with a valid key can still make a ciphertext deeper than the writer allows.
    let over_depth =
        cipher::seal_k(&key, &[2; 12], ad, too_deep.to_string().as_bytes()).expect("a test key seals").to_value();
    let open_args = json!({"envelope": over_depth, "keys": [args["key"]], "ad": args["ad"]});
    assert_eq!(api::seal_open(&open_args.to_string()), Err("bad_input".into()));
}

#[test]
fn edits_round_trip_with_a_deep_creating_payload() {
    let created = json!({"account_id": "creator", "payload": {
        "channel_id": "ch1", "authors": ["m1"], "text": "hi", "entities": nested_value(envelope::MAX_DEPTH),
    }})
    .to_string();
    let op = json!({"kind": "message.edit", "scope": "space:s1", "entity_id": "msg1",
        "payload": {"message_id": "msg1", "text": "hello"}});
    let key = [0x55; 32];
    let keys = json!({"space": [enc::b64(&key)]}).to_string();
    let sealed = seal_json_op(&op, &created, &key);
    assert_eq!(api::seal_op_open(&sealed, &created, &keys).unwrap(), json!({"ok": true, "op": op}).to_string());
}

/// An op the operator modified: an envelope moved to another field, to another element of an array,
/// or from another op; a plain value where a sealed one belongs; an envelope on a plain path. `open`
/// must refuse every one, and `check` the ones it can see without keys — the AD binds the path, the
/// element and the row, so a moved envelope opens nowhere (§3.3, §8.2).
#[test]
fn an_attacker_modified_op_is_refused() {
    let original = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "poll":{"question":"q","multiple":false,"options":[{"id":"a","text":"Yes"},{"id":"b","text":"No"}]}});
    let slots = plan(parts_of("message.send", &original), None).unwrap();
    let sealed = finish(parts_of("message.send", &original), None, &slots.input, &seal_all(&slots)).unwrap();
    assert!(check("message.send", &sealed).is_empty());
    assert!(open(parts_of("message.send", &sealed), None, |r, _, _| vec![key(r)]).is_ok());

    // between fields: both are envelopes under the same rule, so check (which has no keys) passes,
    // and open refuses both (each AD names its own path and plaintext)
    let mut swapped = sealed.clone();
    swapped["text"] = sealed["entities"].clone();
    swapped["entities"] = sealed["text"].clone();
    assert!(check("message.send", &swapped).is_empty(), "{:?}", check("message.send", &swapped));
    let failures = open(parts_of("message.send", &swapped), None, |r, _, _| vec![key(r)]).unwrap_err();
    assert_eq!(failures, vec![("entities".into(), "open_failed"), ("text".into(), "open_failed")]);

    // between elements of an id-addressed array: the AD binds the element's id
    let mut swapped = sealed.clone();
    swapped["poll"]["options"][0]["text"] = sealed["poll"]["options"][1]["text"].clone();
    swapped["poll"]["options"][1]["text"] = sealed["poll"]["options"][0]["text"].clone();
    let failures = open(parts_of("message.send", &swapped), None, |r, _, _| vec![key(r)]).unwrap_err();
    assert_eq!(
        failures,
        vec![("poll.options.a.text".into(), "open_failed"), ("poll.options.b.text".into(), "open_failed")]
    );

    // from another op: the same kind, another row and another channel
    let other = json!({"channel_id":"ch2","authors":["m1"],"text":"hi","entities":[]});
    let other_slots = plan(parts_of("message.send", &other), None).unwrap();
    let other_sealed =
        finish(parts_of("message.send", &other), None, &other_slots.input, &seal_all(&other_slots)).unwrap();
    let mut borrowed = sealed.clone();
    borrowed["text"] = other_sealed["text"].clone();
    let failures = open(parts_of("message.send", &borrowed), None, |r, _, _| vec![key(r)]).unwrap_err();
    assert_eq!(failures, vec![("text".into(), "open_failed")]);

    // a plain value where a sealed one belongs, and an envelope on a plain path: both layers see
    // them, and `open` names the path it refused
    let mut plain_at_sealed = sealed.clone();
    plain_at_sealed["text"] = json!("forged");
    assert_eq!(check("message.send", &plain_at_sealed), vec![("text".into(), "must_seal")]);
    assert_eq!(
        open(parts_of("message.send", &plain_at_sealed), None, |r, _, _| vec![key(r)]).unwrap_err(),
        vec![("text".into(), "must_seal")]
    );
    let mut envelope_at_plain = sealed.clone();
    envelope_at_plain["channel_id"] = sealed["text"].clone();
    assert_eq!(check("message.send", &envelope_at_plain), vec![("channel_id".into(), "bad_envelope")]);
    let failures = open(parts_of("message.send", &envelope_at_plain), None, |r, _, _| vec![key(r)]).unwrap_err();
    assert!(failures.contains(&("channel_id".into(), "bad_envelope")), "{failures:?}");
    // (a sealed field left out of the payload altogether is not the seal layer's to catch: the op
    // simply has no value at that path, and `op::validate` owns which fields an op must carry)
}

/// A sanity check that the generator is not trivial: a message really gets its words sealed.
#[test]
fn the_generator_produces_sealed_paths() {
    let picks = vec![true; 40];
    let vals: Vec<Value> = (0..40).map(|i| json!(format!("v{i}"))).collect();
    let payload = normalize_file_keys("message.send", &payload_for("message.send", &picks, &vals));
    let parts = OpParts {
        kind: "message.send",
        scope: Some("space:s1"),
        entity_id: Some("m1"),
        account_id: Some("a"),
        event_id: Some("op_1"),
        payload: &payload,
    };
    let slots = plan(parts, None).unwrap();
    let paths: Vec<&str> = slots.iter().map(|s| s.path.as_str()).collect();
    assert!(paths.contains(&"text"), "{paths:?}");
    assert!(paths.iter().any(|p| p.starts_with("poll.options.") && p.ends_with(".text")), "{paths:?}");
    assert!(!slots.is_empty());
    // several elements per array, each with its own id and its own sealed text: the generator is
    // not the one-element-shadows-nothing case the reviews found
    let options = payload["poll"]["options"].as_array().expect("a poll");
    assert!(options.len() >= 2, "{options:?}");
    let sealed = finish(parts, None, &slots.input, &seal_all(&slots)).unwrap();
    for (i, option) in sealed["poll"]["options"].as_array().unwrap().iter().enumerate() {
        let id = option["id"].as_str().unwrap_or_else(|| panic!("option {i} has no id: {option}"));
        assert!(option["text"].get("$s").is_some(), "option {id} is not sealed: {option}");
        assert!(paths.contains(&format!("poll.options.{id}.text").as_str()), "no slot for option {id}");
    }
    // and the plan's AD and canonical plaintext are usable as they stand
    assert!(slots[0].ad.starts_with(b"chorus-seal/1\0"));
    assert!(!pad::is_padded_len(slots[0].canonical.len() as u64), "the slot must not be padded");
}

// ---- a plan never produces an op its checker or reader refuses (laneB F5, Astra 8) ----

/// Values that often look like envelopes: objects whose keys come from an envelope's (`$s`, `c`,
/// `k`, `n`, `w`) beside a few ordinary ones, at any depth. At a plain path, an object with `$s` is
/// what `check` and `open` call `bad_envelope` (§3.1); at a sealed path it is just a value.
fn envelope_like() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        prop_oneof![Just(0i64), Just(1), Just(2)].prop_map(|n| json!(n)),
        prop::sample::select(pool()).prop_map(Value::String),
    ];
    leaf.prop_recursive(3, 16, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..3).prop_map(Value::Array),
            prop::collection::vec(
                (prop::sample::select(&["$s", "c", "k", "n", "w", "text", "value"][..]), inner),
                0..4
            )
            .prop_map(|kv| Value::Object(kv.into_iter().map(|(k, v)| (k.to_string(), v)).collect())),
        ]
    })
}

/// [`round_trip`] for a payload a plan may refuse: a refusal is an answer, but a plan that is
/// accepted must finish, pass `check` and open back to the op, in both envelope forms' worth of
/// keys — never an op that a device encrypts and every reader then rejects.
fn accepted_plan_round_trips(kind: &str, payload: &Value) {
    let parts = OpParts {
        kind,
        scope: Some("space:s1"),
        entity_id: Some("ent1"),
        account_id: Some("acc"),
        event_id: Some("op_1"),
        payload,
    };
    let created = created_for(kind);
    let creator = created.as_ref().map(|c| Created { account_id: "acc_creator", payload: c });
    let Ok(slots) = plan(parts, creator) else { return };
    let sealed = finish(parts, creator, &slots.input, &seal_all(&slots))
        .unwrap_or_else(|e| panic!("{kind}: finish: {e}\n{payload}"));
    let failures = check(kind, &sealed);
    assert!(failures.is_empty(), "{kind}: plan accepted an op check refuses: {failures:?}\n{payload}");
    let resolve = |rule: KeyRule, _field: Option<&'static str>, _kids: &[[u8; 16]]| vec![key(rule)];
    let opened = open(
        OpParts {
            kind,
            scope: Some("space:s1"),
            entity_id: Some("ent1"),
            account_id: Some("acc"),
            event_id: Some("op_1"),
            payload: &sealed,
        },
        creator,
        resolve,
    )
    .unwrap_or_else(|failures| panic!("{kind}: plan accepted an op open refuses: {failures:?}\n{payload}"));
    assert_eq!(&opened.op, payload, "{kind}: open gave the op back");
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 32, failure_persistence: None, ..ProptestConfig::default() })]

    /// plan → finish → check → open over the class-table generator, with values that often look
    /// like envelopes at sealed and plain paths alike: whatever plan accepts, check passes and open
    /// returns (Astra 8 found a `$s` object at a plain path that plan sealed around).
    #[test]
    fn every_accepted_plan_checks_and_opens(
        picks in prop::collection::vec(any::<bool>(), 40..41),
        vals in prop::collection::vec(envelope_like(), 40..41),
    ) {
        for spec in CATALOGUE {
            let payload = payload_for(spec.kind, &picks, &vals);
            accepted_plan_round_trips(spec.kind, &payload);
        }
    }
}

/// Astra 8's case: a member update with a description (sealed) and an object with `$s` at the plain
/// `color`. `check` and `open` report `color: bad_envelope`, so plan refuses it before anything is
/// encrypted, through the JSON entry point too (`bad_input`, as every plan refusal is there).
#[test]
fn a_plan_refuses_an_envelope_shape_at_a_plain_path() {
    let payload = json!({"display_name": "Kai", "description": "Quiet mornings.", "color": {"$s": 1},
        "visibility": {"mode": "friends"}});
    let parts = OpParts {
        kind: "member.set",
        scope: Some("account:acc"),
        entity_id: Some("mem_kai"),
        account_id: Some("acc"),
        event_id: Some("op_1"),
        payload: &payload,
    };
    let refused = plan(parts, None).expect_err("an envelope shape at a plain path");
    assert!(refused.contains("color") && refused.contains("bad_envelope"), "{refused}");
    // check names the same path and code (beside the sealed paths it finds unsealed here)
    assert!(check("member.set", &payload).contains(&("color".to_string(), "bad_envelope")));
    let op = json!({"account_id": "acc", "entity_id": "mem_kai", "kind": "member.set", "scope": "account:acc",
        "payload": payload});
    assert_eq!(api::seal_op_plan(&op.to_string(), ""), Err("bad_input".to_string()));
    // the same payload without the shape plans as before
    let mut plain = payload.clone();
    plain["color"] = json!("#88aacc");
    assert!(plan(OpParts { payload: &plain, ..parts }, None).is_ok());
}

// ---- the keyless opener at the op entry points (E1d): one plan, one finish (D-443) ----

/// A structural refusal (`must_seal`) and a cipher one (`no_key`) arrive together, sorted by path,
/// and `open_plan` names the slot the cipher loop would open beside the refusal it already knows.
#[test]
fn a_structural_and_a_cipher_failure_arrive_together() {
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
    let slots = plan(parts_of("message.send", &payload), None).unwrap();
    let mut sealed = finish(parts_of("message.send", &payload), None, &slots.input, &seal_all(&slots)).unwrap();
    sealed["text"] = json!("plain");
    let op = parts_of("message.send", &sealed);
    let opener = open_plan(op, None);
    assert_eq!(opener.failures, vec![("text".to_string(), "must_seal")]);
    let paths: Vec<&str> = opener.slots.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(paths, vec!["entities"]);
    let wrong = |_: KeyRule, _: Option<&'static str>, _: &[[u8; 16]]| vec![[0x99; 32]];
    // `entities` is locked (no longer a record failure); `text`'s plain value is corruption, which
    // still fails the record as a whole (A10)
    assert_eq!(open(op, None, wrong).unwrap_err(), vec![("text".to_string(), "must_seal")]);
}

#[test]
fn open_plan_refuses_an_envelope_at_a_plain_path_beside_the_slots() {
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
    let slots = plan(parts_of("message.send", &payload), None).unwrap();
    let mut sealed = finish(parts_of("message.send", &payload), None, &slots.input, &seal_all(&slots)).unwrap();
    // `reply_to` is plain and bound by nothing, so the ADs of the sealed paths do not change
    sealed["reply_to"] = sealed["text"].clone();
    let opener = open_plan(parts_of("message.send", &sealed), None);
    assert_eq!(opener.failures, vec![("reply_to".to_string(), "bad_envelope")]);
    // `text` and `entities` are still slots: the refusal is one path, not the whole op
    let paths: Vec<&str> = opener.slots.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(paths, vec!["entities", "text"]);
    // the entry point says the same, and the JSON finish takes exactly its slots
    let op = json!({"account_id": "acc", "entity_id": "m1", "kind": "message.send", "scope": "space:s1",
        "payload": sealed});
    let planned: Value = serde_json::from_str(&api::seal_op_open_plan(&op.to_string(), "").unwrap()).unwrap();
    assert_eq!(planned["failures"], json!([["reply_to", "bad_envelope"]]));
    assert_eq!(planned["slots"].as_array().unwrap().len(), 2);
}

/// The JSON finish is the one refill: a list that is not exactly the opener's paths is `bad_input`,
/// and a list that matches puts every value back where the plan said it lived.
#[test]
fn the_json_finish_refills_the_opener_s_paths_and_nothing_else() {
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
    let slots = plan(parts_of("message.send", &payload), None).unwrap();
    let sealed = finish(parts_of("message.send", &payload), None, &slots.input, &seal_all(&slots)).unwrap();
    let op = json!({"account_id": "acc", "entity_id": "m1", "kind": "message.send", "scope": "space:s1",
        "payload": sealed});
    let opened = json!([{"path": "entities", "value": []}, {"path": "text", "value": "opened"}]);
    let finished: Value =
        serde_json::from_str(&api::seal_op_open_finish(&op.to_string(), "", &opened.to_string()).unwrap()).unwrap();
    assert_eq!(finished["payload"]["text"], json!("opened"));
    assert_eq!(finished["payload"]["entities"], json!([]));
    assert_eq!(finished["payload"]["channel_id"], json!("ch1"));
    for bad in [
        json!([{"path": "text", "value": "opened"}]),
        json!([{"path":"entities","value":[]},{"path":"text","value":"opened"},{"path":"channel_id","value":"ch1"}]),
        json!([{"path":"entities","value":[]},{"path":"text","value":"a"},{"path":"text","value":"b"}]),
    ] {
        assert_eq!(
            api::seal_op_open_finish(&op.to_string(), "", &bad.to_string()),
            Err("bad_input".to_string()),
            "{bad}"
        );
    }
    // a value one container past §3.4's limit is `bad_input`, at the limit it is read
    let limit = envelope::MAX_DEPTH;
    let deep =
        |depth: usize| json!([{"path": "entities", "value": nested_value(depth)}, {"path": "text", "value": "x"}]);
    assert!(api::seal_op_open_finish(&op.to_string(), "", &deep(limit).to_string()).is_ok());
    let wire = parts_of("message.send", &sealed);
    let typed = |depth| [("entities".into(), nested_value(depth)), ("text".into(), json!("x"))];
    assert_eq!(open_finish(wire, None, &typed(limit)).unwrap()["entities"], nested_value(limit));
    let error = open_finish(wire, None, &typed(limit + 1)).unwrap_err();
    assert!(error.contains("entities: bad_input"), "{error}");
    assert_eq!(
        api::seal_op_open_finish(&op.to_string(), "", &deep(limit + 1).to_string()),
        Err("bad_input".to_string())
    );
}

#[test]
fn a_retry_retains_a_deep_single_key_field_and_seals_its_sibling() {
    fn read_json(text: &str) -> Value {
        use serde::Deserialize;
        let mut json = serde_json::Deserializer::from_str(text);
        json.disable_recursion_limit();
        Value::deserialize(&mut json).unwrap()
    }

    let fixture = read_json(include_str!("../../../fixtures/crypto/ops_open_deep_single_retry.json"));
    let mut input = read_json(fixture["args"][0].as_str().unwrap());
    let keys = fixture["args"][2].as_str().unwrap();
    let mut payload = input["payload"].clone();
    fn value_at_depth(payload: &mut Value) -> &mut Value {
        let mut node = &mut payload["query_ast"];
        for _ in 0..131 {
            node = &mut node["arg"];
        }
        &mut node["value"]
    }
    payload["name"] = json!("Deep");
    fn record(payload: &Value) -> OpParts<'_> {
        OpParts {
            kind: "feed.set",
            scope: Some("account:acc"),
            entity_id: Some("feed_1"),
            account_id: Some("acc"),
            event_id: None,
            payload,
        }
    }
    let mut new = payload.clone();
    *value_at_depth(&mut new) = json!("boundary");
    assert!(plan(record(&new), None).is_err(), "new slots reserve wrap headroom");
    let planned = plan(record(&payload), None).unwrap();
    assert_eq!(planned.slots.len(), 1);
    assert_eq!(planned.slots[0].path, "name");
    let peer = [0x22; 32];
    let sibling = cipher::seal_k(&peer, &[0x52; 12], &planned.slots[0].ad, &planned.slots[0].canonical).unwrap();
    let mut result = finish(record(&payload), None, &planned.input, &[("name".into(), sibling.to_value())]).unwrap();
    assert_eq!(value_at_depth(&mut result), value_at_depth(&mut payload));
    assert!(check("feed.set", &result).is_empty());
    input["payload"] = result;
    let opened = read_json(&api::seal_op_open(&input.to_string(), "", keys).unwrap());
    assert_eq!(opened, fixture["expect"]);
    let locked_fixture = read_json(include_str!("../../../fixtures/crypto/ops_open_deep_single_retry_locked.json"));
    let opened =
        read_json(&api::seal_op_open(&input.to_string(), "", locked_fixture["args"][2].as_str().unwrap()).unwrap());
    assert_eq!(opened, locked_fixture["expect"]);
}

// ---- the writer cannot produce a record its own reader refuses (laneB E1 fix-r5) ----

/// A deterministic splitmix64: the brief asks for a fixed seed, so a failing case reproduces from
/// the seed alone rather than from proptest's shrinking.
struct Seed(u64);

impl Seed {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// One value of §3.4's JSON domain: no fraction, exponent or negative zero, so the refusal it
    /// meets is never the writer's number rule.
    fn value(&mut self) -> Value {
        match self.below(10) {
            0 => Value::Null,
            1 => Value::Bool(self.below(2) == 0),
            2 => json!(self.below(10) as i64),
            3 => json!(""),
            4 => json!("x"),
            5 => json!("a 🌌 b"),
            6 => json!([]),
            7 => Value::Array((0..self.below(3)).map(|i| json!(format!("e{i}"))).collect()),
            8 => json!({"text": self.below(3), "value": []}),
            _ => Value::Array((0..self.below(3)).map(|_| json!(self.below(5))).collect()),
        }
    }
}

/// Put `value` at the typed segments `classify` recorded for a path, as `op::set` does: a key finds
/// a member, an id the array element carrying it, an index a position. The payload was built from
/// the same paths, so a step that does not resolve is the test's error.
fn put(root: &mut Value, segments: &[Segment], value: Value) {
    let Some((last, rest)) = segments.split_last() else { return };
    let mut cur = root;
    for segment in rest {
        cur = match (cur, segment) {
            (Value::Object(map), Segment::Key(key)) => map.get_mut(key).expect("a member the payload holds"),
            (Value::Array(items), Segment::Index(index)) => items.get_mut(*index).expect("an element"),
            (Value::Array(items), Segment::Id(id)) => items
                .iter_mut()
                .find(|item| item.get("id").and_then(Value::as_str) == Some(id.as_str()))
                .expect("an id"),
            _ => panic!("a path segment does not resolve"),
        };
    }
    let slot = match (cur, last) {
        (Value::Object(map), Segment::Key(key)) => map.get_mut(key).expect("a member the payload holds"),
        (Value::Array(items), Segment::Index(index)) => items.get_mut(*index).expect("an element"),
        (Value::Array(items), Segment::Id(id)) => {
            items.iter_mut().find(|item| item.get("id").and_then(Value::as_str) == Some(id.as_str())).expect("an id")
        }
        _ => panic!("a path segment does not resolve"),
    };
    *slot = value;
}

/// How a test seals one value: a `k` envelope, a `w` envelope for `n` audiences (a card's is
/// refused, §3.5), or a `k` envelope whose ciphertext is one byte past any padded size (§3.4).
#[derive(Clone, Copy, Debug)]
enum Form {
    K,
    W(usize),
    Unpadded,
}

/// The audience keys a `w` envelope is sealed for: `n` distinct 32-byte keys.
fn audience_keys(n: usize) -> Vec<[u8; 32]> {
    (0..n)
        .map(|i| {
            let mut k = [0x80u8; 32];
            k[0] = i as u8;
            k[1] = (i >> 8) as u8;
            k
        })
        .collect()
}

/// The widest `w` envelope the property seals: enough wraps that a record whose `k` form just fits
/// the payload cap does not fit once every field carries them.
const MANY: usize = 80;

/// Every key a reader of these records holds: each rule's and every audience key.
fn all_keys() -> Vec<[u8; 32]> {
    let mut keys: Vec<[u8; 32]> = [0x11u8, 0x22, 0x33, 0x44, 0x55, 0x66].iter().map(|b| [*b; 32]).collect();
    keys.extend(audience_keys(MANY));
    keys
}

fn seal_value(rule: KeyRule, form: Form, ad: &[u8], canonical: &[u8], salt: u8) -> Value {
    let nonce = [salt; 12];
    match form {
        Form::K => cipher::seal_k(&key(rule), &nonce, ad, canonical).expect("a test key seals").to_value(),
        Form::W(n) => {
            let keys = audience_keys(n);
            let nonces: Vec<[u8; 12]> = (0..n)
                .map(|i| {
                    let mut x = [salt; 12];
                    x[10] = (i >> 8) as u8;
                    x[11] = i as u8;
                    x
                })
                .collect();
            let audiences: Vec<cipher::Audience<'_>> =
                keys.iter().zip(&nonces).map(|(key, wrap_nonce)| cipher::Audience { key, wrap_nonce }).collect();
            // §3.5: each wrap binds the AD as one lp value, so past 65 535 bytes no honest `w`
            // envelope exists; the one a hostile record carries is sealed over no AD instead
            let ad = if ad.len() > usize::from(u16::MAX) { &[][..] } else { ad };
            cipher::seal_w(&[0x99; 32], &nonce, &audiences, ad, canonical).expect("a test key seals").to_value()
        }
        Form::Unpadded => {
            let mut env = cipher::seal_k(&key(rule), &nonce, ad, canonical).expect("a test key seals");
            let mut len = env.ct.len() - envelope::TAG_LEN + 1;
            while pad::is_padded_len(len as u64) {
                len += 1;
            }
            env.ct.resize(len + envelope::TAG_LEN, 0);
            env.to_value()
        }
    }
}

/// What the property saw: per kind, the records whose writer success sealed something and was
/// opened, and the records skipped because a fresh plan refused them or had nothing to seal; per
/// case class, the writer successes (each opened by every reader) and refusals.
#[derive(Default)]
struct Report {
    kinds: std::collections::BTreeMap<&'static str, (usize, usize)>,
    classes: std::collections::BTreeMap<&'static str, (usize, usize)>,
    /// Why a kind's record was skipped, the last time it was: the plan's refusal, or nothing to seal.
    skipped: std::collections::BTreeMap<&'static str, String>,
}

impl Report {
    fn class(&mut self, class: &'static str, success: bool) {
        let entry = self.classes.entry(class).or_default();
        if success {
            entry.0 += 1;
        } else {
            entry.1 += 1;
        }
    }
}

/// One writer attempt on `record`: plan it, seal every slot in `form`, finish. A refusal at either
/// step is no record (`false`). A success must be what every reader accepts: the server's check
/// passes, the opener names every sealed path with no failure and nothing newer, opening with the
/// keys gives back `expected` with nothing locked, and the sealed record re-planned is the empty
/// list, finishes unchanged and is refused by a reseal (laneB E1 fix-r6 items 2-4). `plan` measures
/// the smallest envelope each slot becomes, which is exact for `k`, so a plan success must finish
/// in that form.
fn writer_case(kind: &str, record: &Value, creator: Option<Created<'_>>, form: Form, expected: &Value) -> bool {
    let op = parts_of(kind, record);
    let Ok(planned) = plan(op, creator) else { return false };
    let slots: Vec<(String, Value)> = planned
        .iter()
        .enumerate()
        .map(|(i, s)| (s.path.clone(), seal_value(s.rule, form, &s.ad, &s.canonical, i as u8 + 1)))
        .collect();
    let out = match finish(op, creator, &planned.input, &slots) {
        Ok(out) => out,
        Err(e) => {
            assert!(!matches!(form, Form::K), "{kind}: plan accepted a record its k finish refuses: {e}");
            return false;
        }
    };
    readers_accept(kind, &out, creator, form, expected);
    true
}

/// What every writer success must be: the server's check passes, the opener names every sealed path
/// with no failure and nothing newer, opening with the keys gives back `expected` with nothing
/// locked, and the sealed record re-planned is the empty list, finishes unchanged and is refused by
/// a reseal.
fn readers_accept(kind: &str, out: &Value, creator: Option<Created<'_>>, form: Form, expected: &Value) {
    let failures = check(kind, out);
    assert!(failures.is_empty(), "{kind} ({form:?}): a writer success the server refuses: {failures:?}");
    let opener = open_plan(parts_of(kind, out), creator);
    assert!(
        opener.failures.is_empty() && opener.newer.is_empty(),
        "{kind} ({form:?}): a writer success the opener refuses: {:?} newer {:?}",
        opener.failures,
        opener.newer
    );
    let keys = all_keys();
    let opened = open(parts_of(kind, out), creator, |_, _, _| keys.clone())
        .unwrap_or_else(|f| panic!("{kind} ({form:?}): a writer success did not open: {f:?}"));
    assert!(opened.locked.is_empty(), "{kind}: locked {:?}", opened.locked);
    assert_eq!(&opened.op, expected, "{kind} ({form:?}): a writer success opened to another record");
    let again = plan(parts_of(kind, out), creator).unwrap_or_else(|e| panic!("{kind}: the sealed record: {e}"));
    assert!(
        again.is_empty(),
        "{kind}: the sealed record planned {:?}",
        again.iter().map(|s| &s.path).collect::<Vec<_>>()
    );
    let unchanged = finish(parts_of(kind, out), creator, &again.input, &[])
        .unwrap_or_else(|e| panic!("{kind}: finishing the sealed record again: {e}"));
    assert_eq!(&unchanged, out, "{kind}: finishing the sealed record changed it");
    if out != expected {
        assert!(reseal(parts_of(kind, out), creator).is_err(), "{kind}: a reseal planned around envelopes");
    }
}

/// The value at the typed segments `classify` recorded for a path, as `op::at` reads it.
fn get<'a>(root: &'a Value, segments: &[Segment]) -> Option<&'a Value> {
    segments.iter().try_fold(root, |cur, segment| match (cur, segment) {
        (Value::Object(map), Segment::Key(key)) => map.get(key),
        (Value::Array(items), Segment::Index(index)) => items.get(*index),
        (Value::Array(items), Segment::Id(id)) => {
            items.iter().find(|item| item.get("id").and_then(Value::as_str) == Some(id.as_str()))
        }
        _ => None,
    })
}

/// A record whose file key (or a card's own avatar key) is what the generator drew rather than
/// `b64(F)` for 32 bytes (§3.6), beside `good`, the same record with a genuine key. The plan refuses
/// it; so must a `finish` called directly by a caller that sealed the drawn key itself, with the AD
/// the good record's plan names (§3.3's AD does not depend on the sealed value). A success at
/// either is held to every reader (laneB E1 r6 review finding 1, fix-r7 item 1).
fn bad_file_key(kind: &str, raw: &Value, good: &Value, report: &mut Report) {
    let created = created_for(kind);
    let creator = created.as_ref().map(|c| Created { account_id: "acc_creator", payload: c });
    let Ok(slots) = plan(parts_of(kind, good), creator) else { return };
    report.class("bad file key planned", writer_case(kind, raw, creator, Form::K, raw));
    let classified = chorus_core::seal::classes::classify(kind, raw).expect("a classified record");
    let envelopes: Vec<(String, Value)> = slots
        .iter()
        .enumerate()
        .map(|(i, slot)| {
            let segments = classified.segments(&slot.path).expect("a concrete path");
            let value = get(raw, segments).expect("the good record's paths are the drawn one's");
            let canonical = envelope::canonical_value(value).expect("a JSON-domain value").into_bytes();
            (slot.path.clone(), seal_value(slot.rule, Form::K, &slot.ad, &canonical, i as u8 + 1))
        })
        .collect();
    let op = parts_of(kind, raw);
    let finished = finish(op, creator, &plan_input(op, creator).unwrap(), &envelopes);
    if let Ok(out) = &finished {
        readers_accept(kind, out, creator, Form::K, raw);
    }
    report.class("bad file key finished directly", finished.is_ok());
}

/// The refill called directly at its public boundary (laneB E1 r6 review finding 2, fix-r7 item 2),
/// not through `open` after `open_plan` has measured the record: `sealed` refilled at every sealed
/// path it holds with `plain`'s value there (`null` for a later version, as §3.1 asks). A refill
/// success is the plaintext record a device plans again, so the writer must accept it. A record with
/// a later-version field is the exception: its refill holds `null` where the newer value is, which
/// no device plans again (the writer refuses a later version outright, §3.1), so there the null is
/// what is checked.
fn refill_case(
    kind: &str,
    sealed: &Value,
    plain: &Value,
    creator: Option<Created<'_>>,
    class: &'static str,
    report: &mut Report,
) -> bool {
    let classified = chorus_core::seal::classes::classify(kind, sealed).expect("a classified record");
    let mut later: Vec<&[Segment]> = Vec::new();
    let opened: Vec<(String, Value)> = classified
        .sealed
        .iter()
        .filter_map(|(path, _)| {
            let segments = classified.segments(path)?;
            let held = get(sealed, segments).filter(|v| !v.is_null())?;
            let newer = held.get("$s").and_then(Value::as_u64).is_some_and(|version| version > 1);
            let value = if newer {
                later.push(segments);
                Value::Null
            } else {
                get(plain, segments)?.clone()
            };
            Some((path.clone(), value))
        })
        .collect();
    let refilled = open_finish(parts_of(kind, sealed), creator, &opened);
    if let Ok(record) = &refilled {
        if later.is_empty()
            && let Err(e) = plan(parts_of(kind, record), creator)
        {
            panic!("{kind} ({class}): the refill returned a record the writer refuses: {e}");
        }
        for segments in &later {
            assert_eq!(get(record, segments), Some(&Value::Null), "{kind} ({class}): a later field was refilled");
        }
    }
    report.class(class, refilled.is_ok());
    refilled.is_ok()
}

/// `plain` with some planned paths already holding an envelope, sealed with that slot's AD (or
/// none, `with_ad: false`, for a record whose AD cannot be built) in the form `choose` picks.
fn preseal(
    kind: &str,
    plain: &Value,
    slots: &[chorus_core::seal::op::Slot],
    with_ad: bool,
    mut choose: impl FnMut(&chorus_core::seal::op::Slot) -> Option<Form>,
) -> Value {
    let classified = chorus_core::seal::classes::classify(kind, plain).expect("a classified record");
    let mut out = plain.clone();
    for (i, slot) in slots.iter().enumerate() {
        let Some(form) = choose(slot) else { continue };
        let ad: &[u8] = if with_ad { &slot.ad } else { &[] };
        let value = seal_value(slot.rule, form, ad, &slot.canonical, 0x40 + i as u8);
        put(&mut out, classified.segments(&slot.path).expect("a concrete path"), value);
    }
    out
}

/// The form a retry's already-sealed field takes: `k`, or (but for a card) a `w` for a few audiences.
fn retry_form(slot: &chorus_core::seal::op::Slot, seed: &mut Seed) -> Form {
    if slot.rule != KeyRule::Card && seed.below(2) == 0 { Form::W(1 + seed.below(3)) } else { Form::K }
}

/// `count` ids whose list is `12 × count + 1` bytes of canonical JSON: 5 461 is the longest under
/// one `lp` value (65 535 bytes, §3.3), 5 462 the shortest past it.
fn long_list(count: usize) -> Value {
    Value::Array((0..count).map(|i| json!(format!("att_{i:05}"))).collect())
}

/// One generated record through every writer path a device takes (laneB E1 fix-r5, fix-r6 item 4):
/// a fresh seal in `k` and `w` form, a retry over a partly and a fully sealed record (already-sealed
/// fields in `k` and `w` form), a card already sealed for several audiences, an envelope of no
/// padded size (already in the record, and handed to finish), a field of a later version, a bound
/// list just under and just past one `lp` value (fresh and fully sealed), and — once per kind — a
/// payload grown to the largest the plan accepts, finished in `k` and in a wide `w`. Every writer
/// success is opened by every reader ([`writer_case`]); the report counts each class.
fn retry_opens(kind: &'static str, plain: &Value, seed: &mut Seed, near_cap: bool, report: &mut Report) {
    let created = created_for(kind);
    let creator = created.as_ref().map(|c| Created { account_id: "acc_creator", payload: c });
    let slots = match plan(parts_of(kind, plain), creator) {
        Ok(slots) => slots,
        Err(e) => {
            report.kinds.entry(kind).or_default().1 += 1;
            report.skipped.insert(kind, format!("plan: {e}"));
            return;
        }
    };
    let fresh = writer_case(kind, plain, creator, Form::K, plain);
    assert!(fresh, "{kind}: a fresh plan did not finish");
    report.class("fresh k", fresh);
    if slots.is_empty() {
        report.kinds.entry(kind).or_default().1 += 1;
        report.skipped.insert(kind, format!("nothing to seal in {plain}"));
        return;
    }
    report.kinds.entry(kind).or_default().0 += 1;
    let audiences = 1 + seed.below(3);
    report.class("fresh w", writer_case(kind, plain, creator, Form::W(audiences), plain));
    report.class("finish unpadded", writer_case(kind, plain, creator, Form::Unpadded, plain));

    // a partly sealed retry: the fields still in plaintext are exactly what plan names, and they
    // keep the plan's AD and plaintext
    let mut picked: Vec<String> = Vec::new();
    let partly = preseal(kind, plain, &slots, true, |slot| {
        if seed.below(2) == 1 {
            return None;
        }
        picked.push(slot.path.clone());
        Some(retry_form(slot, seed))
    });
    let retry = plan(parts_of(kind, &partly), creator).unwrap_or_else(|e| panic!("{kind}: retry plan: {e}\n{partly}"));
    let want: Vec<&str> = slots.iter().map(|s| s.path.as_str()).filter(|p| !picked.iter().any(|q| q == p)).collect();
    assert_eq!(retry.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(), want, "{kind}: the retry's slots");
    for slot in retry.iter() {
        let planned = slots.iter().find(|s| s.path == slot.path).expect("a planned path");
        assert_eq!((&slot.ad, &slot.canonical), (&planned.ad, &planned.canonical), "{kind}: {}", slot.path);
    }
    let ok = writer_case(kind, &partly, creator, Form::K, plain);
    assert!(ok, "{kind}: a partly sealed retry did not finish");
    report.class("partly sealed retry", ok);

    // a fully sealed retry plans nothing and finishes as it stands
    let fully = preseal(kind, plain, &slots, true, |slot| Some(retry_form(slot, seed)));
    let ok = writer_case(kind, &fully, creator, Form::K, plain);
    assert!(ok, "{kind}: a fully sealed retry did not finish");
    report.class("fully sealed retry", ok);
    let ok = refill_case(kind, &fully, plain, creator, "refill a sealed record", report);
    assert!(ok, "{kind}: a fully sealed record did not refill");

    // a card already sealed for several audiences (§3.5), and an already-sealed field of no padded
    // size (§3.4): no writer path accepts either
    if slots.iter().any(|s| s.rule == KeyRule::Card) {
        let wrapped = preseal(kind, plain, &slots, true, |slot| (slot.rule == KeyRule::Card).then_some(Form::W(2)));
        report.class("card sealed as w", writer_case(kind, &wrapped, creator, Form::K, plain));
    }
    let victim = slots[seed.below(slots.len())].path.clone();
    let unpadded = preseal(kind, plain, &slots, true, |slot| (slot.path == victim).then_some(Form::Unpadded));
    report.class("already sealed unpadded", writer_case(kind, &unpadded, creator, Form::K, plain));
    let all_unpadded = preseal(kind, plain, &slots, true, |slot| {
        Some(if slot.path == victim { Form::Unpadded } else { retry_form(slot, seed) })
    });
    refill_case(kind, &all_unpadded, plain, creator, "refill an unpadded envelope", report);

    // a field of a later version: the writer refuses the whole record instead of writing over the
    // marker, and the reader still reports it as newer (§3.1)
    let classified = chorus_core::seal::classes::classify(kind, plain).expect("a classified record");
    let later = |payload: &Value| {
        let mut out = payload.clone();
        put(&mut out, classified.segments(&slots[0].path).expect("a concrete path"), json!({"$s": 2}));
        out
    };
    let one = later(plain);
    assert!(plan(parts_of(kind, &one), creator).is_err(), "{kind}: a later version at {} was planned", slots[0].path);
    assert_eq!(open_plan(parts_of(kind, &one), creator).newer, vec![(slots[0].path.clone(), 2)], "{kind}: newer");
    let mixed = later(&fully);
    let mixed_op = parts_of(kind, &mixed);
    assert!(plan(mixed_op, creator).is_err(), "{kind}: a later version planned in a sealed record");
    assert!(
        finish(mixed_op, creator, &plan_input(mixed_op, creator).unwrap(), &[]).is_err(),
        "{kind}: a later version finished in a sealed record"
    );
    report.class("later version", false);
    // the refill of that record: the later field is null beside the values that opened
    let ok = refill_case(kind, &mixed, plain, creator, "refill a later version", report);
    assert!(ok, "{kind}: a sealed record with a later field did not refill");

    // a bound list at the `lp` limit, fresh and fully sealed: past it only the reader's binding of
    // each sealed field breaks, and the writer must refuse what the reader cannot bind
    let lists: [(&[&str], Vec<Segment>); 2] = [
        (&["attachments"], vec![Segment::Key("attachments".into())]),
        (
            &["quote", "items", "0", "authors"],
            vec![
                Segment::Key("quote".into()),
                Segment::Key("items".into()),
                Segment::Index(0),
                Segment::Key("authors".into()),
            ],
        ),
    ];
    for (steps, segments) in lists {
        let present = steps.iter().try_fold(plain, |v, step| match step.parse::<usize>() {
            Ok(i) => v.get(i),
            Err(_) => v.get(*step),
        });
        if !present.is_some_and(Value::is_array) {
            continue;
        }
        for count in [5_461, 5_462] {
            let under = count == 5_461;
            let mut long = plain.clone();
            put(&mut long, &segments, long_list(count));
            let fresh_class = if under { "bound list under lp" } else { "bound list past lp" };
            report.class(fresh_class, writer_case(kind, &long, creator, Form::K, &long));
            // already sealed with the record's own AD where it can be built, else with none: the
            // writer cannot open them, so only the limits can refuse a binding the reader cannot build
            let long_slots = plan(parts_of(kind, &long), creator).ok();
            let (sealed, ad_ok) = match &long_slots {
                Some(long_slots) => (preseal(kind, &long, long_slots, true, |_| Some(Form::K)), true),
                None => (preseal(kind, &long, &slots, false, |_| Some(Form::K)), false),
            };
            let ok = writer_case(kind, &sealed, creator, Form::K, &long);
            assert!(ok || !ad_ok, "{kind}: a fully sealed retry of a long list did not finish");
            report.class(if under { "sealed list under lp" } else { "sealed list past lp" }, ok);
            let refill_class = if under { "refill a sealed list under lp" } else { "refill a sealed list past lp" };
            refill_case(kind, &sealed, &long, creator, refill_class, report);
            // the same fields already sealed for several audiences: each wrap binds the field's
            // whole AD as one lp value (§3.5), which a list this long passes
            if let Some(long_slots) = &long_slots
                && long_slots.iter().any(|s| s.rule != KeyRule::Card && s.ad.len() > usize::from(u16::MAX))
            {
                let wrapped = preseal(kind, &long, long_slots, true, |slot| {
                    Some(if slot.rule == KeyRule::Card { Form::K } else { Form::W(2) })
                });
                report.class("wrapped list past one lp of AD", writer_case(kind, &wrapped, creator, Form::K, &long));
                refill_case(kind, &wrapped, &long, creator, "refill a wrapped list past one lp of AD", report);
            }
        }
    }

    // the payload grown to the largest the plan accepts at one sealed path: its `k` finish fits and
    // opens, the same envelopes with many wraps do not fit and are refused by finish
    if near_cap && let Some(slot) = slots.iter().find(|s| !s.path.ends_with("_key") && s.path != "card") {
        let segments = classified.segments(&slot.path).expect("a concrete path").to_vec();
        let grown = |len: usize| {
            let mut out = plain.clone();
            put(&mut out, &segments, json!("x".repeat(len)));
            out
        };
        let plans = |len: usize| plan(parts_of(kind, &grown(len)), creator).is_ok();
        let (mut lo, mut hi) = (1_000usize, op::MAX_PAYLOAD_BYTES);
        if plans(lo) && !plans(hi) {
            while hi - lo > 1 {
                let mid = lo + (hi - lo) / 2;
                if plans(mid) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            let fits = grown(lo);
            let ok = writer_case(kind, &fits, creator, Form::K, &fits);
            assert!(ok, "{kind}: the largest plan did not finish");
            report.class("near cap k", ok);
            report.class("near cap wide w", writer_case(kind, &fits, creator, Form::W(MANY), &fits));
            let past = grown(hi);
            report.class("past the plan's cap", writer_case(kind, &past, creator, Form::K, &past));
        }
    }
}

/// Every writer success opens with every reader, over the class-table generator and the hostile
/// classes `retry_opens` adds (laneB E1 fix-r5, fix-r6 item 4). Nothing is skipped silently: every
/// kind with a sealed path must have been sealed and opened at least once, and every class must
/// have reached the side it exists for (a success, or a refusal for the classes no writer accepts).
#[test]
fn every_writer_success_opens_with_the_reader() {
    let mut seed = Seed(0x5EED_0000_0000_0001);
    let mut report = Report::default();
    for round in 0..4 {
        // the last round carries every path a kind lists, so a kind whose sealed fields the random
        // picks never drew is still sealed once (the report fails a kind that never is)
        let picks: Vec<bool> = (0..40).map(|_| round == 3 || seed.below(3) == 0).collect();
        // the last round draws no null either: a null at a kind's only sealed path is nothing to
        // seal, and which kinds that hits would depend on how many draws the classes before it took
        let vals: Vec<Value> =
            (0..40).map(|_| Some(seed.value()).filter(|v| round < 3 || !v.is_null()).unwrap_or(json!("x"))).collect();
        for spec in CATALOGUE {
            let drawn = payload_for(spec.kind, &picks, &vals);
            let plain = normalize_file_keys(spec.kind, &drawn);
            // the file keys as drawn, too: a value that is not b64(F) for 32 bytes (§3.6)
            if drawn != plain {
                bad_file_key(spec.kind, &drawn, &plain, &mut report);
            }
            retry_opens(spec.kind, &plain, &mut seed, round == 0, &mut report);
        }
        // the kinds sealed ahead of the catalogue (`card.set`, §4.5): a card value, with or without
        // its own avatar key, so a card's envelope form (§3.5) is generated too
        for (kind, _, _) in chorus_core::seal::classes::SEALED_AHEAD {
            let mut card =
                json!({"name": vals[round % vals.len()].clone(), "pronouns": vals[(round + 1) % vals.len()].clone()});
            if picks[round % picks.len()] {
                card["avatar_key"] = json!(enc::b64(&[0x77; 32]));
            }
            let plain = json!({"card": card, "of_id": "mem_kai", "of_type": "member"});
            // the card's own avatar key as drawn, never a genuine one (a drawn null is a card
            // without an avatar, so the bad key falls back to a short string)
            let mut drawn = plain.clone();
            drawn["card"]["avatar_key"] =
                Some(vals[(round + 2) % vals.len()].clone()).filter(|v| !v.is_null()).unwrap_or(json!("Fh3k"));
            let mut good = plain.clone();
            good["card"]["avatar_key"] = json!(enc::b64(&[0x77; 32]));
            bad_file_key(kind, &drawn, &good, &mut report);
            retry_opens(kind, &plain, &mut seed, round == 0, &mut report);
        }
    }
    // Reserve both list shapes explicitly. The randomized catalogue draws need not choose a
    // usable attachment list or quote with authors now that copied rows have their own bindings.
    let bound_lists = json!({
        "channel_id":"ch1",
        "text":"a message",
        "attachments":["att_one"],
        "quote":{"items":[{"message_id":"m1","authors":["mem1"],"occurred_at":1,"text":"a quote"}]}
    });
    retry_opens("message.send", &bound_lists, &mut seed, false, &mut report);
    // The all-paths draw for preferences clears member_status. Other draws can
    // all choose server-read keys, so always exercise an ordinary sealed value.
    let theme = json!({"device": "", "key": "theme", "value": "dark"});
    retry_opens("pref.set", &theme, &mut seed, false, &mut report);
    println!("kind: exercised / skipped");
    for (kind, (done, skipped)) in &report.kinds {
        println!("  {kind}: {done} / {skipped}");
    }
    println!("class: writer successes (each opened by every reader) / refusals");
    for (class, (ok, refused)) in &report.classes {
        println!("  {class}: {ok} / {refused}");
    }
    let sealed_kinds: BTreeSet<&str> =
        op::SEALED.iter().chain(chorus_core::seal::classes::SEALED_AHEAD).map(|(kind, _, _)| *kind).collect();
    let never: Vec<String> = sealed_kinds
        .iter()
        .filter(|kind| report.kinds.get(**kind).is_none_or(|(done, _)| *done == 0))
        .map(|kind| format!("{kind} ({})", report.skipped.get(kind).map_or("never generated", String::as_str)))
        .collect();
    assert!(never.is_empty(), "kinds with a sealed path never sealed and opened: {never:?}");
    let reached = |class: &str, success: bool| {
        report.classes.get(class).is_some_and(|(ok, refused)| if success { *ok > 0 } else { *refused > 0 })
    };
    for class in [
        "fresh k",
        "fresh w",
        "partly sealed retry",
        "fully sealed retry",
        "bound list under lp",
        "sealed list under lp",
        "near cap k",
    ] {
        assert!(reached(class, true), "the class `{class}` never produced a writer success");
    }
    for class in [
        "finish unpadded",
        "card sealed as w",
        "already sealed unpadded",
        "bound list past lp",
        "sealed list past lp",
        "wrapped list past one lp of AD",
        "near cap wide w",
        "past the plan's cap",
        "bad file key planned",
        "bad file key finished directly",
        "refill an unpadded envelope",
        "refill a sealed list past lp",
        "refill a wrapped list past one lp of AD",
    ] {
        assert!(reached(class, false), "the class `{class}` never met a writer refusal");
    }
    for class in ["refill a sealed record", "refill a later version", "refill a sealed list under lp"] {
        assert!(reached(class, true), "the class `{class}` never refilled a record");
    }
    for class in [
        "finish unpadded",
        "card sealed as w",
        "already sealed unpadded",
        "wrapped list past one lp of AD",
        "bad file key planned",
        "bad file key finished directly",
        "refill an unpadded envelope",
        "refill a wrapped list past one lp of AD",
    ] {
        assert!(!reached(class, true), "the class `{class}` produced a writer success");
    }
}
