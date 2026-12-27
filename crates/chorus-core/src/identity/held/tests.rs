//! [`unnamed`], the question of §8.7 (3) that needs every op of the log, against the rule read one candidate at a
//! time.
use super::*;
use serde_json::json;

fn is_item_of(s: &str, op: &str) -> bool {
    s.strip_prefix("held:").and_then(|r| r.strip_prefix(op)).is_some_and(|r| r.is_empty() || r.starts_with('#'))
}

fn names(v: &Value, op: &str) -> bool {
    match v {
        Value::String(s) => s == op || is_item_of(s, op),
        Value::Array(a) => a.iter().any(|x| names(x, op)),
        Value::Object(m) => m.values().any(|x| names(x, op)),
        _ => false,
    }
}

/// Whether an op other than `op` names it.
fn named(ops: &[&Op], op: &str, entity: Option<&str>, unproven: &[usize], won: &[usize]) -> bool {
    let is = |set: &[usize], p: &Op| set.iter().any(|n| p.id == op_id(*n));
    ops.iter().filter(|p| p.id != op).any(|p| {
        let about = (entity.is_some() && p.entity() == entity) || names(&p.payload, op);
        if is(unproven, p) || p.kind != "front.review_resolve" || p.v != 2 {
            return about;
        }
        let own = p.payload["review_id"].as_str().is_some_and(|r| is_item_of(r, op));
        !own && names(&p.payload["by"], op) && is(won, p)
    })
}

/// Ids that begin alike, and one with the mark that ends an id in an item's.
fn op_id(n: usize) -> String {
    ["a", "ab", "a#b", "abc", "b", "c", "d", "e", "f", "g"][n % 10].to_string()
}

#[test]
fn one_pass_finds_what_every_look_at_the_log_finds() {
    let mut x = 88_172_645_463_325_252u64;
    let mut below = move |n: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % n as u64) as usize
    };
    let mut answers = [0; 2];
    for case in 0..20_000 {
        let mut ops = Vec::new();
        for n in 0..10 {
            let mut text = |own: bool| {
                let id = if own { op_id(n) } else { op_id(below(10)) };
                match below(6) {
                    0 => json!(id),
                    1 => json!(format!("held:{id}")),
                    2 => json!(format!("held:{id}#lineage")),
                    3 => json!(format!("held:{id}#member:x#y:z")),
                    4 => json!(format!("held:{id}x")),
                    _ => json!("nothing"),
                }
            };
            let (one, two, own) = (text(false), text(false), text(true));
            let (kind, v, payload) = match below(9) {
                0 => ("front.review_resolve", 2, json!({"review_id": one, "by": [two]})),
                1 => ("front.review_resolve", 2, json!({"review_id": one, "resolution": two})),
                2 => ("front.review_resolve", 1, json!({"review_id": one, "by": [two]})),
                3 => ("front.change", 2, json!({"replaces": [one], "note": {"a": [{"b": two}]}})),
                4 => ("front.change", 1, json!({ "target_op_id": one })),
                5 => ("remap.reverse", 1, json!({"reversed": true})),
                6 => ("front.change", 1, json!({ "said": own })),
                _ => ("front.change", 1, json!({"entries": [], "at": 5})),
            };
            let entity = ["r1", "r2", "r3"].get(below(9));
            let op = json!({"id": op_id(n), "kind": kind, "v": v, "scope": "account:a", "entity_id": entity,
                "hlc": crate::hlc::Hlc::new(1, 0, 1), "device_at": 1, "tz_offset_min": 0, "time_source": "auto",
                "seen_seq": 0, "payload": payload});
            ops.push(serde_json::from_value::<Op>(op).unwrap());
        }
        let refs: Vec<&Op> = ops.iter().collect();
        let some: Vec<Vec<usize>> = (0..2).map(|_| (0..10).filter(|_| below(4) == 0).collect()).collect();
        let (unproven, won) = (&some[0], &some[1]);
        let of = |set: &[usize], id: &str| set.iter().any(|n| op_id(*n) == id);
        let ids: Vec<String> = (0..10).map(op_id).collect();
        let mut candidates: BTreeMap<&str, Option<&str>> = BTreeMap::new();
        for id in &ids {
            if below(3) > 0 {
                candidates.insert(id, ["r1", "r2"].get(below(4)).copied());
            }
        }
        let want: BTreeSet<String> = candidates
            .iter()
            .filter(|(id, entity)| !named(&refs, id, **entity, unproven, won))
            .map(|(id, _)| id.to_string())
            .collect();
        answers[0] += want.len();
        answers[1] += candidates.len() - want.len();
        let got = unnamed(&refs, candidates, &|id| of(unproven, id), &|id| of(won, id));
        assert_eq!(got, want, "case {case}: unproven {unproven:?}, won {won:?}, {ops:#?}");
    }
    assert!(answers.iter().all(|n| *n > 10_000), "{answers:?}");
}

/// §4.3/§4.5 (I3m): who one remap changes and the other names as its maintainer is a clash, both ways round;
/// two remaps with the same maintainer are none.
#[test]
fn remaps_meeting_at_a_maintainer_touch() {
    let remap = |from: &str, maintainer: Option<&str>| Remap {
        entries: vec![lineage::RemapEntry { from: vec![from.into()], ..Default::default() }],
        maintainer: maintainer.map(Into::into),
        ..Default::default()
    };
    let (ends_kai, changes_mox) = (remap("kai", Some("mox")), remap("mox", None));
    assert_eq!(touching(&ends_kai, &changes_mox), ["mox"]);
    assert_eq!(touching(&changes_mox, &ends_kai), ["mox"]);
    assert!(touching(&ends_kai, &remap("ivy", Some("mox"))).is_empty());
    assert!(touching(&remap("kai", None), &changes_mox).is_empty());
}
