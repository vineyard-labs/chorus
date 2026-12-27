//! S1a: what turning a subsystem's switch writes (IDENTITY §5.6, `fixtures/subsystem_switches/`). The table is the
//! apps'; here core says that every write in the fixtures is one it takes, and does what the switch says.
use chorus_core::api::JsonReplica;
use chorus_core::front_projection::Current;
use chorus_core::front_system::System;
use chorus_core::identity::{self, Moment};
use chorus_core::op::Op;
use serde_json::{Map, Value, json};

const SHOWN: [&str; 3] = ["relationship_type", "relationship", "pref"];

fn fixture() -> Value {
    serde_json::from_str(include_str!("../../../../fixtures/subsystem_switches/switches.json")).unwrap()
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

/// The three tables a switch reads, as the apps' projection has them.
fn shown(projection: &Value) -> Value {
    let rows = SHOWN.iter().map(|t| {
        let rows = projection["rows"][*t].as_object().cloned().unwrap_or_default();
        (t.to_string(), Value::Object(rows))
    });
    json!({"rows": rows.collect::<Map<_, _>>()})
}

fn projection(r: &mut JsonReplica) -> Value {
    serde_json::from_str(&r.projection()).unwrap()
}

/// Every switch as the resolver has it for `member`, by the members of `group`, and the rows that give the answer.
/// A switch for two effects is on when both are.
fn acts(f: &Value, projection: &Value, member: &str, group: &str, at: i64) -> (Map<String, Value>, Vec<String>) {
    let account = f["account_id"].as_str().unwrap();
    let cfg = identity::device_config(projection, account);
    let system: System = serde_json::from_value(json!({"layers": {}, "fronts": {}})).unwrap();
    let presence = Current { resolved: system.resolve(), system };
    let counted = identity::resolve(&cfg, &Moment { at, presence: &presence, reader: None }).counted;
    let counted = serde_json::to_value(counted.value()).unwrap();
    let inside: Vec<&String> = cfg.groups[group].members.iter().filter(|m| *m != member).collect();
    assert!(!inside.is_empty());
    let mut rows = Vec::new();
    let mut on = |path: &Value| {
        let (edges, way) = match list(path) {
            [effect, way] => (&counted["edges"][effect.as_str().unwrap()], way),
            [_, purpose, way] => (&counted["present_edges"][purpose.as_str().unwrap()], way),
            _ => panic!("{path}"),
        };
        inside.iter().all(|m| {
            let (from, to) = if way == "forward" { (member, m.as_str()) } else { (m.as_str(), member) };
            let edge = list(edges).iter().find(|e| e["from"] == from && e["to"] == to);
            rows.extend(edge.map(|e| e["relation"].as_str().unwrap().to_owned()));
            edge.is_some()
        })
    };
    let state = list(&f["switches"])
        .iter()
        .map(|s| {
            let on: Vec<(&Value, bool)> = list(&s["effects"]).iter().map(|p| (p, on(p))).collect();
            let value = if s["switch"] == "present" {
                on.iter().filter(|x| x.1).map(|x| x.0[1].clone()).collect()
            } else {
                Value::Bool(on.iter().all(|x| x.1))
            };
            (s["switch"].as_str().unwrap().to_owned(), value)
        })
        .collect();
    rows.sort();
    rows.dedup();
    (state, rows)
}

/// One direction of an effect as a stored value has it; `None` when it says nothing about it.
fn side(v: &Value, way: &str) -> Option<Value> {
    match v {
        Value::Null => Some(Value::Null),
        Value::Object(m) => m.get(way).cloned(),
        Value::String(s) => match s.as_str() {
            "inherit" => None,
            "off" => Some(json!(false)),
            "both" => Some(json!(true)),
            one => Some(if one == way { json!(true) } else { Value::Null }),
        },
        _ => panic!("{v}"),
    }
}

fn at_path(fields: &Value, path: &[Value]) -> Option<Value> {
    let mut v = fields.get(path[0].as_str().unwrap())?;
    if let [_, purpose, _] = path
        && v.is_object()
    {
        v = v.get(purpose.as_str().unwrap())?;
    }
    side(v, path.last().unwrap().as_str().unwrap()).filter(|v| v != "inherit")
}

#[test]
fn every_flip_is_one_unit_core_takes_and_does_what_the_switch_says() {
    let f = fixture();
    let account = f["account_id"].as_str().unwrap();
    let contains = identity::contains_type_id(account);
    let mut turned = std::collections::BTreeSet::new();
    for case in list(&f["cases"]) {
        let name = case["name"].as_str().unwrap();
        let (input, expect) = (&case["input"], &case["expect"]);
        let history: Vec<Value> = list(&f["base"]).iter().chain(list(&input["history"])).cloned().collect();
        for op in &history {
            let op: Op = serde_json::from_value(op.clone()).unwrap();
            assert!(
                chorus_core::op::validate_new(&op).is_ok(),
                "{name}: {op:?} {:?}",
                chorus_core::op::validate_new(&op)
            );
        }
        let mut r = JsonReplica::new("here", 1);
        r.absorb(&json!(history).to_string(), "[]").unwrap();
        let before = projection(&mut r);
        assert_eq!(shown(&before), input["projection"], "{name}: what the history projects");

        let member = input["member"].as_str().unwrap();
        let now = input["now"].as_i64().unwrap();
        let pref = input["projection"]["rows"]["pref"]
            .as_object()
            .unwrap()
            .iter()
            .find(|(k, _)| k.ends_with(&format!("|member_subsystem:{member}")))
            .unwrap()
            .1;
        let group = pref["fields"]["value"].as_str().unwrap();
        let bridge = identity::legacy_contains_id(account, member);
        if let Some(blocked) = expect.get("blocked") {
            // what a switch wrote on the link's own row would do nothing: another row answers
            assert!(!acts(&f, &before, member, group, now).1.contains(&bridge), "{name}");
            let id = blocked["relationship"].as_str().unwrap();
            let ends = &before["rows"]["relationship"][id]["fields"]["ends"];
            let to = list(ends).iter().find(|e| e["role"] == "to").unwrap()["id"].as_str().unwrap();
            assert_eq!(acts(&f, &before, member, to, now).1, [id], "{name}: the row that wins");
            continue;
        }
        assert_eq!(Value::Object(acts(&f, &before, member, group, now).0), expect["before"], "{name}: before");

        let ops = list(&expect["ops"]);
        let (types, row) = ops.split_at(ops.len() - 1);
        let made = r.create_unit(&expect["ops"].to_string(), &json!({"now": now}).to_string());
        made.unwrap_or_else(|e| panic!("{name}: {e}"));
        let after = projection(&mut r);
        assert_eq!(Value::Object(acts(&f, &after, member, group, now).0), expect["after"], "{name}: after");

        // the flip, and nothing else, is what changed
        let key = input["flip"]["switch"].as_str().unwrap();
        let mut want = expect["before"].clone();
        want[key] = input["flip"]["to"].clone();
        assert_eq!(expect["after"], want, "{name}: one switch turned");
        assert_ne!(expect["before"][key], want[key], "{name}: it was the other way");
        turned.insert((key.to_owned(), want[key].as_bool().unwrap_or(want[key] != json!([]))));

        // the type first, only when the account has none, as core ships it
        let had = &before["rows"]["relationship_type"][&contains];
        let (id, patches) = identity::template_patches(account, "contains").unwrap();
        let shipped: Vec<Value> = if had.is_null() { patches.to_vec() } else { Vec::new() };
        assert_eq!(types.iter().map(|o| o["payload"].clone()).collect::<Vec<_>>(), shipped, "{name}: the type");
        assert!(types.iter().all(|o| o["kind"] == "reltype.set" && o["entity_id"] == id), "{name}");

        // the whole row, for the group the pref names now
        let p = &row[0]["payload"];
        assert_eq!((&row[0]["kind"], &row[0]["entity_id"]), (&json!("relationship.set"), &json!(bridge)), "{name}");
        assert!(identity::EFFECT_KEYS.iter().all(|k| p.get(*k).is_some()), "{name}: every effect is written");
        assert_eq!(p["visibility"], json!({"mode": "private"}), "{name}");
        assert_eq!(
            p["ends"],
            json!([{"role": "from", "kind": "member", "id": member}, {"role": "to", "kind": "group", "id": group}]),
            "{name}"
        );
        let old = &before["rows"]["relationship"][&bridge]["fields"];
        let source = if old["link_hlc"].is_null() { pref["fields"]["op_id"].clone() } else { Value::Null };
        assert_eq!(
            p["migration_source"], source,
            "{name}: the pref it stands for, unless the row has a link of its own"
        );
        assert!(p.get("migration_source").is_none_or(|v| !v.is_null()), "{name}: absent, not null");

        // as the type: "inherit"; otherwise on is true and off is null
        let ty = if had.is_null() { patches[1].clone() } else { had["fields"].clone() };
        let mut parts = Vec::new();
        for s in list(&f["switches"]) {
            for path in list(&s["effects"]) {
                let path = list(path);
                let by_type = at_path(&ty, path) == Some(json!(true));
                let written = at_path(p, path);
                let on = written.as_ref().map_or(by_type, |v| *v == true);
                let rule = if on == by_type { None } else { Some(if on { json!(true) } else { Value::Null }) };
                assert_eq!(written, rule, "{name}: {path:?}");
                parts.push(path.to_vec());
            }
        }
        // what no switch is for stays as it was, while the row was for this group; then it starts from the type
        let to = old["explicit_ends"].as_array().or(old["ends"].as_array());
        let counts = to.is_some_and(|ends| ends.iter().any(|e| e["role"] == "to" && e["id"] == group));
        let directed = ["see", "act", "side", "shown", "posts", "see_messages", "listed"];
        let each = directed.iter().map(|k| vec![json!(k)]);
        for path in each.chain(identity::expand::PURPOSES.iter().map(|x| vec![json!("present"), json!(x)])) {
            for way in ["forward", "back"] {
                let path: Vec<Value> = path.iter().cloned().chain([json!(way)]).collect();
                if !parts.contains(&path) {
                    let was = if counts { at_path(old, &path) } else { None };
                    assert_eq!(at_path(p, &path), was, "{name}: {path:?}");
                }
            }
        }
        for k in ["inseparable", "one_shown"] {
            let was = old.get(k).filter(|_| counts).cloned().unwrap_or(json!("inherit"));
            assert_eq!(p[k], was, "{name}: {k}");
        }

        // both capabilities, whichever switch it is and also on the way back
        let stamped: Vec<Op> = ops
            .iter()
            .map(|o| {
                let mut o = o.clone();
                o["v"] = json!(chorus_core::op::patch_version(o["kind"].as_str().unwrap(), &o["payload"]));
                o["hlc"] = json!("0000001e8480-0000-00000001");
                o["device_at"] = json!(now);
                serde_json::from_value(o).unwrap()
            })
            .collect();
        assert_eq!(stamped.last().unwrap().v, 3, "{name}");
        assert_eq!(chorus_core::sync::needs_for(&stamped, chorus_core::sync::ALL_CAPS), ["ident1", "ident4"], "{name}");
    }
    let both: Vec<(String, bool)> = list(&f["switches"])
        .iter()
        .flat_map(|s| [false, true].map(|on| (s["switch"].as_str().unwrap().to_owned(), on)))
        .collect();
    assert_eq!(both.len(), 14);
    assert!(both.iter().all(|x| turned.contains(x)), "every switch both ways: {turned:?}");
}

/// The table's defaults are what the shipped type does.
#[test]
fn the_switch_table_is_the_shipped_type() {
    let f = fixture();
    let (_, [_, ty]) = identity::template_patches(f["account_id"].as_str().unwrap(), "contains").unwrap();
    for s in list(&f["switches"]) {
        let on = |p: &Value| at_path(&ty, list(p)) == Some(json!(true));
        let effects = list(&s["effects"]);
        if s["switch"] == "present" {
            assert_eq!(s["default"], json!([]));
            assert!(!effects.iter().any(on));
            assert_eq!(effects.iter().map(|p| p[1].as_str().unwrap()).collect::<Vec<_>>(), identity::expand::PURPOSES);
        } else {
            assert!(effects.iter().all(|p| on(p) == (s["default"] == true)), "{s}");
        }
    }
}
