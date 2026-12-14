//! I2a1 (`docs/IDENTITY_STEP2.md` §3 row 2): explicit event-version dispatch (D-536, IDENTITY §3.1)
//! and the pure held-changes ledger (`identity::held`, IDENTITY §8).
use chorus_core::front_history;
use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::{self, Known, Op};
use serde_json::{Value, json};

fn acct() -> String {
    new_id(1, [0xac; 10])
}

fn uid(n: u64) -> String {
    new_id(1_790_000_000_000 + n, [n as u8; 10])
}

fn front_op(n: u64, kind: &str, v: u32, payload: Value) -> Op {
    serde_json::from_value(json!({
        "id": uid(n), "kind": kind, "v": v, "scope": format!("account:{}", acct()),
        "entity_id": acct(), "hlc": Hlc::new(n * 1000, 0, 1), "device_at": n * 1000, "payload": payload,
    }))
    .unwrap()
}

fn entry(member: &str) -> Value {
    json!({"subject_type": "member", "subject_id": member, "layer_id": "front"})
}

/// D-536: `front.change` and `front.review_resolve` take their version from what the payload is,
/// never from a generic field diff, so an ordinary switch and a D-037 resolution stay v1, a v1 op
/// cannot smuggle v2 content (or v2 claim v1 content), and I6's v3 is opaque to this core.
/// "Old core replay": a log an older core wrote (v1 only) folds byte-for-byte as it always did,
/// and the v2 events a newer device adds stay out of that history until a resolution selects them.
#[test]
fn event_version_explicit_dispatch_and_old_core_replay() {
    let kai = uid(900);
    let held_item = format!("held:{}", uid(1));
    let switch = json!({"action": "switch", "entries": [entry(&kai)]});
    let replacement = json!({"action": "switch", "entries": [entry(&kai)], "history_only": true,
        "effective_at": 500, "replaces": [held_item]});
    let v3 = json!({"action": "switch", "entries": [entry(&kai)], "break_locks": true});
    let v3_entry = json!({"action": "add", "entry": {"subject_type": "member", "subject_id": kai,
        "layer_id": "front", "layer_ids": ["front"]}});
    let d037 = json!({"review_id": "rev_1", "resolution": "keep_both"});
    let held = json!({"review_id": held_item, "resolution": "discard"});

    // the one dispatch, and `patch_version` (what replicas stamp on new ops) asks it for events
    for (kind, payload, v) in [
        ("front.change", &switch, 1),
        ("front.change", &replacement, 2),
        ("front.change", &v3, 3),
        ("front.change", &v3_entry, 3),
        ("front.review_resolve", &d037, 1),
        ("front.review_resolve", &held, 2),
    ] {
        assert_eq!(op::event_version(kind, payload), Some(v), "{kind} {payload}");
        assert_eq!(op::patch_version(kind, payload), v, "{kind} {payload}");
    }
    assert_eq!(op::event_version("member.set", &json!({"name": "x"})), None);

    // the right version is accepted, the wrong one refused for a new write
    let ok = |kind: &str, v: u32, p: &Value| op::validate_new(&front_op(10, kind, v, p.clone()));
    assert!(matches!(ok("front.change", 1, &switch), Ok(Known::Yes(_))));
    assert!(matches!(ok("front.change", 2, &replacement), Ok(Known::Yes(_))));
    assert!(matches!(ok("front.review_resolve", 1, &d037), Ok(Known::Yes(_))));
    assert!(matches!(ok("front.review_resolve", 2, &held), Ok(Known::Yes(_))));
    for (kind, v, p) in [
        ("front.change", 1, &replacement),  // v1 smuggling `replaces`
        ("front.change", 2, &switch),       // v2 claimed for an ordinary switch
        ("front.review_resolve", 1, &held), // v1 smuggling a held item
        ("front.review_resolve", 2, &d037), // v2 claimed for a D-037 card
    ] {
        assert!(ok(kind, v, p).is_err(), "{kind} v{v} {p}");
        // and replayed from history, a mislabelled event is kept but never projected
        assert_eq!(op::validate(&front_op(10, kind, v, p.clone())), Ok(Known::Opaque), "{kind} v{v} {p}");
    }
    // v2 is frozen: history_only, a non-empty `replaces` of held ids (≤ 100), single-layer v1 shapes
    let mut bad = Vec::new();
    let mut p = replacement.clone();
    p["history_only"] = json!(false);
    bad.push(p);
    let mut p = replacement.clone();
    p.as_object_mut().unwrap().remove("history_only");
    bad.push(p);
    let mut p = replacement.clone();
    p["replaces"] = json!([]);
    bad.push(p);
    let mut p = replacement.clone();
    p["replaces"] = json!(["rev_1"]);
    bad.push(p);
    let mut p = replacement.clone();
    p["replaces"] = json!((0..101).map(|i| format!("held:{}", uid(i))).collect::<Vec<_>>());
    bad.push(p);
    bad.push(json!({"action": "resume", "replaces": [format!("held:{}", uid(1))]}));
    for p in bad {
        assert!(ok("front.change", 2, &p).is_err(), "{p}");
    }
    // a held resolution: shape, `by` only with replaced, no apply on a lineage item
    let review = |p: Value| ok("front.review_resolve", 2, &p);
    let by = vec![uid(30)];
    assert!(review(json!({"review_id": held_item, "resolution": "replaced", "by": by})).is_ok());
    assert!(review(json!({"review_id": format!("{held_item}#lineage"), "resolution": "replaced", "by": []})).is_ok());
    assert!(review(json!({"review_id": held_item, "resolution": "discard", "companion_action": "release"})).is_ok());
    for p in [
        json!({"review_id": held_item, "resolution": "keep_both"}),
        json!({"review_id": held_item, "resolution": "apply", "by": by}),
        json!({"review_id": format!("{held_item}#lineage"), "resolution": "apply"}),
        json!({"review_id": "held:not-an-op", "resolution": "apply"}),
        json!({"review_id": format!("{held_item}#nonsense"), "resolution": "apply"}),
        json!({"review_id": held_item, "resolution": "apply", "companion_action": "release"}),
        json!({"review_id": held_item, "resolution": "apply", "extra": 1}),
    ] {
        assert!(review(p.clone()).is_err(), "{p}");
    }

    // I6's v3 is not this core's: stored, never projected
    assert_eq!(op::validate(&front_op(11, "front.change", 3, v3.clone())), Ok(Known::Opaque));

    // old-core replay: v1 history folds exactly as before; v2 events, however they arrive, stay out
    // (an unselected replacement, a held resolution, a mislabelled copy of either version)
    let old_log: Vec<Op> = vec![
        front_op(20, "front.change", 1, switch.clone()),
        front_op(21, "front.change", 1, json!({"action": "add", "entry": entry(&uid(901))})),
        front_op(22, "front.review_resolve", 1, d037.clone()),
    ];
    let mut new_log = old_log.clone();
    new_log.push(front_op(23, "front.change", 2, replacement.clone()));
    new_log.push(front_op(24, "front.review_resolve", 2, held.clone()));
    new_log.push(front_op(25, "front.change", 1, replacement.clone()));
    new_log.push(front_op(26, "front.change", 2, switch.clone()));
    new_log.push(front_op(27, "front.change", 3, v3.clone()));
    let old = front_history::fold(&acct(), &old_log);
    let new = front_history::fold(&acct(), &new_log);
    assert_eq!(serde_json::to_value(&new).unwrap(), serde_json::to_value(&old).unwrap());
    // and the D-037 card store never takes a held item
    let card = |p: &Value, v| {
        chorus_core::front::review_resolution(&front_op(30, "front.review_resolve", v, p.clone()))
            .map(|(id, r)| (id.to_string(), r.to_string()))
    };
    assert_eq!(card(&d037, 1), Some(("rev_1".into(), "keep_both".into())));
    assert_eq!(card(&held, 2), None);
    assert_eq!(card(&json!({"review_id": held_item, "resolution": "keep_both"}), 1), None);
}
