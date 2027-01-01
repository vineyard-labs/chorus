//! The reader against `serde_json`'s own, over samples of the types that take most paths through it and every
//! way one place of a sample can be wrong.

use super::from_value;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

/// Every value one step from [v]: each place removed, given another kind of value, or given one member too many.
fn one_wrong(v: &Value) -> Vec<Value> {
    let others = || vec![Value::Null, json!(true), json!(-3), json!(7), json!(1.5), json!("x"), json!([]), json!({})];
    let mut all = others();
    match v {
        Value::Object(m) => {
            let with = |change: &dyn Fn(&mut serde_json::Map<String, Value>)| {
                let mut m = m.clone();
                change(&mut m);
                Value::Object(m)
            };
            all.push(with(&|m| drop(m.insert("not_a_field".into(), json!(1)))));
            for (k, v) in m {
                all.push(with(&|m| drop(m.remove(k))));
                all.extend(one_wrong(v).into_iter().map(|v| with(&|m| drop(m.insert(k.clone(), v.clone())))));
            }
        }
        Value::Array(a) => {
            all.push(Value::Array(a.iter().cloned().chain([json!("one more")]).collect()));
            for (i, v) in a.iter().enumerate() {
                let with = |v: Option<Value>| {
                    let mut a = a.clone();
                    drop(a.splice(i..=i, v).collect::<Vec<_>>());
                    Value::Array(a)
                };
                all.push(with(None));
                all.extend(one_wrong(v).into_iter().map(|v| with(Some(v))));
            }
        }
        _ => {}
    }
    all
}

fn same<T: DeserializeOwned + Serialize>(good: Value) {
    let read = |r: Result<T, serde_json::Error>| r.map(|t| serde_json::to_value(t).unwrap()).map_err(|e| e.to_string());
    let all: Vec<Value> = one_wrong(&good).into_iter().chain([good.clone()]).collect();
    assert!(read(from_value(good.clone())).is_ok(), "{good}: {:?}", read(from_value(good.clone())));
    for v in all {
        let (ours, theirs) = (read(from_value(v.clone())), read(serde_json::from_value(v.clone())));
        assert_eq!(ours, theirs, "{} from {v}", std::any::type_name::<T>());
    }
}

#[test]
fn reads_and_refuses_what_serde_json_does() {
    use crate::{front, front_history, front_system, hlc, identity, op, projector, sync, text};
    let hlc = "01a0b1c2d3e4-0000-00000001".parse::<hlc::Hlc>().unwrap();
    let op = json!({"id": "o", "kind": "member.create", "v": 1, "scope": "account:a", "entity_id": null, "hlc": hlc,
        "device_at": 5, "tz_offset_min": 60, "mono": null, "boot_id": "b", "time_source": "auto", "seen_seq": 0,
        "payload": {"a": [1, {"b": null}]}, "member_id": "m", "seq": 3, "account_id": "a", "device_id": "d"});
    same::<op::Op>(op);
    same::<front_history::Definition>(
        json!({"name": "n", "follow_source": null, "authorship_layers": ["a"], "purpose_layers": {"p": null, "q": ["l"]}}),
    );
    same::<front_history::LayerPatch>(json!({"layer_id": "l", "name": "n", "level": -2, "deleted": false}));
    same::<front::SwitchPayload>(
        json!({"entries": [{"subject_type": "member", "subject_id": "s", "is_primary": true}]}),
    );
    same::<front::AmendPayload>(json!({"target_op_id": "t", "note": null}));
    same::<text::Entity>(
        json!({"type": "mention", "target_type": "member", "target_id": "m", "offset": 0, "length": 2}),
    );
    same::<sync::Digest>(json!({"count": 1, "xor": "00000000000000000000000000000001"}));
    same::<sync::Frame>(json!({"t": "pull", "scope": "s", "after": 3}));
    same::<sync::Frame>(json!({"t": "ping", "clock": {"wall": 1, "mono": 2, "boot_id": "b"}}));
    same::<sync::MemStore>(serde_json::to_value(sync::MemStore::default()).unwrap());
    same::<projector::ProjectionDigest>(
        serde_json::to_value(projector::ProjectionDigest::new(sync::Digest::default())).unwrap(),
    );
    same::<identity::Relation>(json!({"id": "r", "type_id": "t", "until_at": 9, "priority": 1, "condition": {"a": 1},
        "ends": [{"role": "from", "kind": "member", "id": "m"}], "effects": {"act": "forward"}}));
    same::<identity::Config>(json!({"account_id": "a", "limit": 4, "held": ["x"], "members": {"m": {"id": "m"}},
        "groups": {"g": {"id": "g"}}, "types": {"t": {"id": "t", "directional": true}}}));
    same::<front_system::System>(serde_json::to_value(front_system::System::default()).unwrap());
}
