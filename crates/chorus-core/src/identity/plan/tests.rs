//! D-548: the plan's shape and limits, the marker's codes, and what each one needs.

use serde_json::{Value, json};

use super::*;
use crate::hlc::Hlc;
use crate::id::new_id;
use crate::op::{Known, Op, OpError, validate, validate_new};
use crate::sync::{ALL_CAPS, CAP_IDENT2, CAP_IDENT3, needs_for};
use crate::time::TimeSource;

fn id(n: u8) -> String {
    new_id(1_790_000_000_000, [n; 10])
}

fn acct() -> String {
    format!("account:{}", id(200))
}

fn op(kind: &str, v: u32, payload: Value) -> Op {
    Op {
        id: id(201),
        kind: kind.into(),
        v,
        scope: acct(),
        entity_id: Some(id(202)),
        hlc: Hlc::new(1, 0, 1),
        device_at: 1_790_000_000_000,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    }
}

/// A v1 remap: one entry, one heir companion.
fn v1() -> Value {
    json!({
        "effective_at": 100, "scope": "partial",
        "entries": [{"id": "e1", "from": ["a"], "to": ["b"], "mode": "replaced", "past": "heirs"}],
        "companion_ids": [id(10)],
    })
}

fn archive(member: &str) -> Value {
    json!({"kind": "member.archive", "entity_id": member, "payload": {}})
}

fn handle_move(handle: &str, from: &str, to: &str) -> Value {
    json!({"kind": "handle.move", "payload": {"handle": handle, "from": from, "to": to}})
}

fn add_member(group: &str, member: &str) -> Value {
    json!({"kind": "group.add_member", "entity_id": group, "payload": {"member_id": member}})
}

/// A v2 remap: [`v1`] plus a plan of each edit kind and one move to Trash.
fn v2() -> Value {
    let mut p = v1();
    p["plan"] = json!({
        "edits": [archive(&id(20)), handle_move("wren", &id(21), &id(22)), add_member(&id(23), &id(22))],
        "trash": [id(30)],
    });
    p
}

fn with_plan(edits: Vec<Value>, trash: Vec<String>) -> Value {
    let mut p = v1();
    p["plan"] = json!({"edits": edits, "trash": trash});
    p
}

fn check(payload: Value) -> Result<Known, OpError> {
    validate_new(&op("remap.create", 2, payload))
}

fn refused(payload: Value, because: &str) {
    match check(payload.clone()) {
        Err(OpError::BadPayload(why)) => assert!(why.contains(because), "{why:?} for {payload}, wanted {because:?}"),
        other => panic!("{payload} should be refused ({because}), got {other:?}"),
    }
}

/// D-548: every rule of the plan's shape, one at a time, and its two limits at and past the edge.
#[test]
fn remap_plan_v2_shape_and_limits() {
    assert!(matches!(check(v2()), Ok(Known::Yes(_))), "{:?}", check(v2()));
    assert!(matches!(check(with_plan(vec![], vec![])), Ok(Known::Yes(_))), "an empty plan is a plan");

    // limits: 250 edits and 5,000 moves to Trash, exactly; one more is refused
    let edits = |n: usize| (0..n).map(|i| archive(&new_id(1_790_000_000_000 + i as u64, [7; 10]))).collect();
    let trash = |n: usize| (0..n).map(|i| new_id(1_790_000_000_000 + i as u64, [8; 10])).collect();
    assert!(matches!(check(with_plan(edits(MAX_EDITS), vec![])), Ok(Known::Yes(_))));
    refused(with_plan(edits(MAX_EDITS + 1), vec![]), "at most 250 edits");
    assert!(matches!(check(with_plan(vec![], trash(MAX_TRASH))), Ok(Known::Yes(_))), "5,000 ids fit in 256 KB");
    refused(with_plan(vec![], trash(MAX_TRASH + 1)), "at most 5000 switches");

    // shape
    let mut p = v1();
    p["plan"] = json!([]);
    refused(p, "plan must be a JSON object");
    let mut p = v1();
    p["plan"] = json!({"edits": [], "trash": [], "heirs": []});
    refused(p, "heirs is not a plan field");
    let mut p = v1();
    p["plan"] = json!({"edits": {}});
    refused(p, "edits must be a list");
    refused(with_plan(vec![json!("x")], vec![]), "must be a JSON object");
    refused(with_plan(vec![json!({"kind": "member.delete", "entity_id": id(20)})], vec![]), "kind is one of");
    refused(with_plan(vec![json!({"kind": "member.archive", "entity_id": id(20), "payload": []})], vec![]), "payload");
    // no ids in the plan: the server derives every entry's op id
    let mut with_id = archive(&id(20));
    with_id["id"] = json!(id(40));
    refused(with_plan(vec![with_id], vec![]), "id is not a plan edit field");
    // ids are ids
    refused(with_plan(vec![archive("wren")], vec![]), "entity_id must be an id");
    refused(with_plan(vec![json!({"kind": "member.archive", "payload": {}})], vec![]), "entity_id must be an id");
    refused(with_plan(vec![add_member(&id(23), "wren")], vec![]), "member_id must be an id");
    refused(with_plan(vec![handle_move("wren", "a", &id(22))], vec![]), "from must be an id");
    refused(with_plan(vec![handle_move("wren", &id(21), "b")], vec![]), "to must be an id");
    refused(with_plan(vec![], vec!["op_1".into()]), "trash is a list of op ids");
    // each kind's own payload
    let mut extra = archive(&id(20));
    extra["payload"] = json!({"reason": "x"});
    refused(with_plan(vec![extra], vec![]), "reason is not a member.archive field");
    refused(with_plan(vec![handle_move("Wren!", &id(21), &id(22))], vec![]), crate::handles::INVALID_CLAIM);
    refused(with_plan(vec![handle_move("wren", &id(21), &id(21))], vec![]), "from one member to another");
    let mut entity = handle_move("wren", &id(21), &id(22));
    entity["entity_id"] = json!(id(21));
    refused(with_plan(vec![entity], vec![]), "a handle move has no entity_id");
    // no duplicates
    refused(with_plan(vec![archive(&id(20)), archive(&id(20))], vec![]), "same edit twice");
    refused(with_plan(vec![add_member(&id(23), &id(22)), add_member(&id(23), &id(22))], vec![]), "same edit twice");
    refused(
        with_plan(vec![handle_move("wren", &id(21), &id(22)), handle_move("wren", &id(22), &id(24))], vec![]),
        "same edit twice",
    );
    refused(with_plan(vec![], vec![id(30), id(30)]), "same switch to Trash twice");
    // a companion is an op, and so is a switch moved to Trash: never both. An edit names members and
    // groups, so it is no overlap even where a client gave an heir and the op that made it one id
    refused(with_plan(vec![], vec![id(10)]), "listed in companion_ids");
    let heir = vec![add_member(&id(23), &id(10)), handle_move("wren", &id(21), &id(10))];
    assert!(matches!(check(with_plan(heir, vec![])), Ok(Known::Yes(_))), "an edit may name an heir");
    // the key alone makes a remap v2, so a null plan is no plan and no v1 either
    let mut p = v1();
    p["plan"] = Value::Null;
    refused(p.clone(), "plan must be a JSON object");
    assert!(validate_new(&op("remap.create", 1, p)).is_err(), "a null plan on a v1 op");

    // the version is what the payload is: a plan on a v1 label, or a v2 label without one
    assert!(validate_new(&op("remap.create", 1, v2())).is_err(), "a v1 op carrying a plan");
    assert!(validate_new(&op("remap.create", 2, v1())).is_err(), "a v2 label on a plain remap");
    assert_eq!(crate::op::patch_version("remap.create", &v2()), 2, "a device stamps a plan v2");
    // a replay of a mislabelled one is never projected
    assert!(matches!(validate(&op("remap.create", 1, v2())), Ok(Known::Opaque)));
}

/// D-548: the header that carries a plan needs `ident3` (and still `ident2`, as every remap).
#[test]
fn remap_plan_v2_sets_ident3() {
    let o = op("remap.create", 2, v2());
    assert_eq!(needs_for([&o], ALL_CAPS), vec![CAP_IDENT2, CAP_IDENT3]);
    let empty = op("remap.create", 2, with_plan(vec![], vec![]));
    assert_eq!(needs_for([&empty], ALL_CAPS), vec![CAP_IDENT2, CAP_IDENT3], "an empty plan still needs it");
    // a release that has not turned ident3 on adds nothing it does not know
    assert_eq!(needs_for([&o], &[CAP_IDENT2]), vec![CAP_IDENT2]);
}

fn marker() -> Value {
    json!({"remap_op_id": id(50), "part": "trash",
           "outcomes": [{"result": "refused", "why": "gone", "indexes": [0, 7]}, {"result": "superseded", "indexes": [3]}]})
}

/// The largest record there can be, all 5,000 moves to Trash refused for the longest reason (and
/// one with every reason in it), is an op like any other (step 1 review L3: one outcome per entry
/// came to 279 KB, over the limit, and would have failed every apply).
#[test]
fn remap_unpacked_fits_at_its_largest() {
    let longest = WHYS.iter().max_by_key(|w| w.len()).unwrap();
    let all: Vec<usize> = (0..MAX_TRASH).collect();
    let one = json!([{"result": "refused", "why": longest, "indexes": all}]);
    let mut every: Vec<Value> = (WHYS.iter().enumerate())
        .map(|(n, w)| json!({"result": "refused", "why": w, "indexes": all.iter().skip(n).step_by(6).collect::<Vec<_>>()}))
        .collect();
    every.push(json!({"result": "superseded", "indexes": all.iter().skip(5).step_by(6).collect::<Vec<_>>()}));
    for outcomes in [one, json!(every)] {
        let p = json!({"remap_op_id": id(50), "part": "trash", "outcomes": outcomes});
        let bytes = p.to_string().len();
        assert!(bytes < crate::op::MAX_PAYLOAD_BYTES / 8, "{bytes} bytes");
        assert!(matches!(validate_new(&op("remap.unpacked", 1, p)), Ok(Known::Yes(_))));
    }
}

/// A device knows the record and has nothing to project from it: no row, and no op counted as one
/// it does not understand.
#[test]
fn remap_unpacked_is_known_and_projects_nothing() {
    let p = crate::model::project([&op("remap.unpacked", 1, marker())]);
    assert_eq!((p.opaque, p.rows.is_empty()), (0, true));
}

/// D-548, plan review L7: the server's unpacking record needs `ident3`, as its header does; and its
/// shape is codes only.
#[test]
fn remap_unpacked_sets_ident3() {
    let o = op("remap.unpacked", 1, marker());
    assert!(matches!(validate_new(&o), Ok(Known::Yes(_))), "{:?}", validate_new(&o));
    assert_eq!(needs_for([&o], ALL_CAPS), vec![CAP_IDENT3]);

    let bad = |change: &dyn Fn(&mut Value), because: &str| {
        let mut p = marker();
        change(&mut p);
        match validate_new(&op("remap.unpacked", 1, p.clone())) {
            Err(OpError::BadPayload(why)) => assert!(why.contains(because), "{why:?} for {p}, wanted {because:?}"),
            other => panic!("{p} should be refused ({because}), got {other:?}"),
        }
    };
    bad(&|p| p["remap_op_id"] = json!("op_1"), "remap_op_id must be an id");
    bad(&|p| p["part"] = json!("heirs"), "part must be one of edits, trash");
    bad(&|p| p["outcomes"] = json!({}), "outcomes must be a list");
    bad(&|p| p["note"] = json!("x"), "note is not a remap.unpacked field");
    // codes only: no text rides in an outcome
    bad(&|p| p["outcomes"][0]["text"] = json!("@wren is taken"), "text is not a remap.unpacked outcome field");
    bad(&|p| p["outcomes"][0]["why"] = json!("@wren is taken"), "why must be one of");
    bad(&|p| p["outcomes"][0]["result"] = json!("made"), "result must be one of");
    bad(&|p| p["outcomes"][1]["why"] = json!("taken"), "a superseded entry has no why");
    // an entry is in one outcome, once, and in the part; a result and why has one outcome
    for indexes in [json!([0]), json!([3, 3]), json!([-1]), json!([MAX_TRASH]), json!(["3"])] {
        bad(&|p| p["outcomes"][1]["indexes"] = indexes.clone(), "each index names one entry");
    }
    let edits = json!([{"result": "superseded", "indexes": [MAX_EDITS]}]);
    bad(&|p| (p["part"], p["outcomes"]) = (json!("edits"), edits.clone()), "each index names one entry");
    bad(&|p| p["outcomes"][1]["indexes"] = json!([]), "lists the indexes");
    bad(&|p| p["outcomes"][1]["indexes"] = json!(3), "lists the indexes");
    bad(&|p| p["outcomes"][1] = json!({"result": "refused", "why": "gone", "indexes": [4]}), "listed once");
}

/// D-548 changes nothing for a remap without a plan: v1, valid as before, `ident2` only, and the
/// plan key is the only new one (every v1 refusal still answers).
#[test]
fn remap_v1_unchanged() {
    let o = op("remap.create", 1, v1());
    assert!(matches!(validate_new(&o), Ok(Known::Yes(_))));
    assert_eq!(crate::op::patch_version("remap.create", &v1()), 1, "a device still stamps a plain remap v1");
    assert_eq!(needs_for([&o], ALL_CAPS), vec![CAP_IDENT2]);
    let mut other = v1();
    other["edits"] = json!([]);
    assert!(
        matches!(validate_new(&op("remap.create", 1, other)), Err(OpError::BadPayload(w)) if w == "edits is not a remap field")
    );
    // a v1 remap with companions of any kind, as step 1 writes them, is still a v1 remap
    let mut companions = v1();
    companions["companion_ids"] = json!([id(10), id(11), id(12)]);
    assert!(matches!(validate_new(&op("remap.create", 1, companions)), Ok(Known::Yes(_))));
    // the projection of a v2 header is the v1 rows: the plan is not a row
    let v2_rows = crate::model::project([&op("remap.create", 2, v2())]);
    let v1_rows = crate::model::project([&op("remap.create", 1, v1())]);
    assert_eq!(v2_rows.rows, v1_rows.rows, "a plan adds no projected row");
}
