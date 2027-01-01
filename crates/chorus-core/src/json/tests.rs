//! The reader against `serde_json`'s own, over samples of the types that take most paths through it and every
//! way one place of a sample can be wrong; and against what core answered before it had this reader.

use super::{from_value, is_option};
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
    use crate::{front, front_history, front_system, hlc, identity, notify, op, projector, stage, sync, text};
    let hlc = "01a0b1c2d3e4-0000-00000001".parse::<hlc::Hlc>().unwrap();
    let op = json!({"id": "o", "kind": "member.create", "v": 1, "scope": "account:a", "entity_id": null, "hlc": hlc,
        "device_at": 5, "tz_offset_min": 60, "mono": null, "boot_id": "b", "time_source": "auto", "seen_seq": 0,
        "payload": {"a": [1, {"b": null}]}, "member_id": "m", "seq": 3, "account_id": "a", "device_id": "d"});
    same::<op::Op>(op);
    same::<front_history::Definition>(
        json!({"name": "n", "follow_source": null, "authorship_layers": ["a"], "purpose_layers": {"p": null, "q": ["l"]}}),
    );
    // its namesake, which takes members it does not know (a stage carries its channel)
    same::<stage::Definition>(json!({"channel_id": "", "only_members": null, "reply_depth": 2, "post_id": null,
        "fake_names": {"m": {"label": "B", "color": null}}, "time": {"mode": "shift", "offset_ms": 5}}));
    same::<front_system::Front>(
        json!({"id": "f", "name": "n", "authorship_layers": null, "notification_layers": ["l"]}),
    );
    same::<notify::Displayed>(json!({"at": 5, "precision": "exact", "part": "night"}));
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

/// One reader's answer for a value read as the named type: what it became, or what was said.
macro_rules! answer {
    ($read:ident, $ty:expr, $v:expr; $($name:literal => $t:ty),* $(,)?) => {
        match $ty {
            $($name => match $read::<$t>($v) {
                Ok(t) => json!({"ok": serde_json::to_value(t).unwrap()}),
                Err(e) => json!({"error": e.to_string()}),
            },)*
            ty => panic!("no such type: {ty}"),
        }
    };
}

fn answer(ty: &str, v: Value) -> Value {
    answer!(from_value, ty, v;
        "front_history::Definition" => crate::front_history::Definition,
        "stage::Definition" => crate::stage::Definition,
        "stage::TimeOverride" => crate::stage::TimeOverride,
        "stage::Row" => crate::stage::Row,
        "front_history::LayerPatch" => crate::front_history::LayerPatch,
        "front_history::Interval" => crate::front_history::Interval,
        "front_system::Front" => crate::front_system::Front,
        "notify::Displayed" => crate::notify::Displayed,
        "notify::TimeRule" => crate::notify::TimeRule,
        "notify::Seen" => crate::notify::Seen,
        "notify::Prefs" => crate::notify::Prefs,
        "search::Query" => crate::search::Query,
        "sync::ClockReading" => crate::sync::ClockReading,
        "sync::Frame" => crate::sync::Frame,
        "time::OpTime" => crate::time::OpTime,
        "projector::ProjectionDigest" => crate::projector::ProjectionDigest,
    )
}

/// `recorded.json` is `[type, value, answer]`, one a line. The answers are `serde_json::from_value`'s with core as it
/// was at cdb8aadb, before this reader and the derives changed for it: they are never written by the code under test.
#[test]
fn answers_as_core_did_before_this_reader() {
    let rows: Vec<(String, Value, Value)> = serde_json::from_str(include_str!("recorded.json")).unwrap();
    assert!(rows.len() > 400);
    let wrong: Vec<String> = rows
        .into_iter()
        .filter_map(|(ty, v, was)| {
            let now = answer(&ty, v.clone());
            (now != was).then(|| format!("{ty} from {v}\n  was {was}\n  now {now}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{} answers changed:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn an_option_is_known_by_its_type() {
    assert!(is_option::<Option<String>>() && is_option::<Option<Option<Value>>>());
    assert!(
        !is_option::<Value>()
            && !is_option::<Vec<Option<u8>>>()
            && !is_option::<std::marker::PhantomData<Option<u8>>>()
    );
}
