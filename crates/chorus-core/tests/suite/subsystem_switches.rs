//! S1a: what turning a subsystem's switch writes (IDENTITY §5.6, `fixtures/subsystem_switches/`). The table is the
//! apps'; here core says that every write in the fixtures is one it takes, and does what the switch says.
use chorus_core::api::{self, JsonReplica};
use chorus_core::front_projection::Current;
use chorus_core::front_system::System;
use chorus_core::identity::access;
use chorus_core::identity::expand::Counted;
use chorus_core::identity::{self, Config, Moment};
use chorus_core::op::Op;
use serde_json::{Map, Value, json};

const SHOWN: [&str; 4] = ["relationship_type", "relationship", "pref", "member_group"];

fn fixture() -> Value {
    serde_json::from_str(include_str!("../../../../fixtures/subsystem_switches/switches.json")).unwrap()
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

/// The tables a switch reads, as the apps' projection has them.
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

/// `f` over the resolver's answer with nobody at front.
fn resolved<T>(cfg: &Config, at: i64, f: impl FnOnce(&Counted) -> T) -> T {
    let system: System = serde_json::from_value(json!({"layers": {}, "fronts": {}})).unwrap();
    let presence = Current { resolved: system.resolve(), system };
    f(identity::resolve(cfg, &Moment { at, presence: &presence, reader: None }).counted.value())
}

/// Who keeps a private chat that lists `listed`, and who of ours speaks there.
fn keeps(f: &Value, projection: &Value, listed: &str, at: i64) -> (Vec<String>, Vec<String>) {
    let cfg = identity::device_config(projection, f["account_id"].as_str().unwrap());
    let chats = json!({"c": {"id": "c", "kind": "member_dm", "space": "dm", "listed": [listed]}});
    let a = resolved(&cfg, at, |c| access::chat(&cfg, c, &serde_json::from_value(chats).unwrap(), "c", None));
    let sorted = |mut v: Vec<String>| {
        v.sort();
        v
    };
    (sorted(a.kept), sorted(a.speakers))
}

/// Every switch as the resolver has it for `member`, by what the row `link` gives the members of `group`, and all
/// the rows that give them something. A switch for two effects is on when both are.
fn acts(
    f: &Value,
    projection: &Value,
    member: &str,
    group: &str,
    link: &str,
    at: i64,
) -> (Map<String, Value>, Vec<String>) {
    let account = f["account_id"].as_str().unwrap();
    let cfg = identity::device_config(projection, account);
    let counted = resolved(&cfg, at, |c| serde_json::to_value(c).unwrap());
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
            edge.is_some_and(|e| e["relation"] == link)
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
        let mut other = JsonReplica::new("here", 1);
        let (base, own) = history.split_at(list(&f["base"]).len());
        for ops in std::iter::once(base).chain(own.iter().rev().map(std::slice::from_ref)) {
            other.absorb(&json!(ops).to_string(), "[]").unwrap();
        }
        assert_eq!(shown(&projection(&mut other)), input["projection"], "{name}: the other delivery order");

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
        let link = api::subsystem_link(&input["projection"].to_string(), account, member, now).unwrap();
        let link: Value = serde_json::from_str(&link).unwrap();
        if let Some(blocked) = expect.get("blocked") {
            assert_eq!(&link, blocked, "{name}");
            let row = &before["rows"]["relationship"][blocked["relationship"].as_str().unwrap_or(&bridge)]["fields"];
            if row["type_id"] != contains && !row.is_null() {
                continue; // no link of theirs at all: it only sits where the row would be
            }
            // what a switch wrote on the link's own row would do nothing: another row answers, or none, or that row as
            // its type ships it
            let in_force = row["until_at"].is_null() && row["since_at"].is_null();
            let Some(id) = blocked["relationship"].as_str().filter(|_| in_force) else {
                // (another row that is yet to begin leaves the link as it is until then)
                let later = blocked["relationship"].as_str().is_some_and(|id| id != bridge);
                assert_eq!(acts(&f, &before, member, group, &bridge, now).1.contains(&bridge), later, "{name}");
                continue;
            };
            let ends = if row["explicit_ends"].is_null() { &row["ends"] } else { &row["explicit_ends"] };
            let end = |role: &str| list(ends).iter().find(|e| e["role"] == role).unwrap()["id"].as_str().unwrap();
            let (state, rows) = acts(&f, &before, end("from"), end("to"), id, now);
            assert_eq!(rows, [id], "{name}: the row that wins");
            if id == bridge {
                assert!(
                    list(&f["switches"]).iter().all(|s| state[s["switch"].as_str().unwrap()] == s["default"]),
                    "{name}: {state:?}"
                );
            }
            continue;
        }
        assert_eq!(link, json!({"group": group}), "{name}");
        assert_eq!(Value::Object(acts(&f, &before, member, group, &bridge, now).0), expect["before"], "{name}: before");

        let ops = list(&expect["ops"]);
        let (types, row) = ops.split_at(ops.len() - 1);
        let made = r.create_unit(&expect["ops"].to_string(), &json!({"now": now}).to_string());
        made.unwrap_or_else(|e| panic!("{name}: {e}"));
        let after = projection(&mut r);
        assert_eq!(Value::Object(acts(&f, &after, member, group, &bridge, now).0), expect["after"], "{name}: after");

        // the flip, and nothing else, is what changed
        let key = input["flip"]["switch"].as_str().unwrap();
        let mut want = expect["before"].clone();
        want[key] = input["flip"]["to"].clone();
        assert_eq!(expect["after"], want, "{name}: one switch turned");
        assert_ne!(expect["before"][key], want[key], "{name}: it was the other way");
        turned.insert((key.to_owned(), want[key].as_bool().unwrap_or(want[key] != json!([]))));

        // who keeps a chat and who speaks there, whatever else grants or refuses it, changes only by the switch for it
        if key != "chat" {
            assert_eq!(keeps(&f, &before, member, now), keeps(&f, &after, member, now), "{name}: chats with {member}");
        }
        let cfg = identity::device_config(&before, account);
        for m in cfg.groups[group].members.iter().filter(|m| *m != member) {
            let (was, is) = (keeps(&f, &before, m, now), keeps(&f, &after, m, now));
            assert!(key == "see" || was.0 == is.0, "{name}: who keeps a chat with {m}: {was:?} {is:?}");
            assert!(key == "act" || was.1 == is.1, "{name}: who speaks in a chat with {m}: {was:?} {is:?}");
        }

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
        assert_eq!(p["migration_source"], pref["fields"]["op_id"], "{name}: the pref it stands for, so no link choice");

        // what is turned: "inherit" when the type reads that way, otherwise on is true and off is null
        let ty = if had.is_null() { patches[1].clone() } else { had["fields"].clone() };
        let mut parts = Vec::new();
        for path in list(&list(&f["switches"]).iter().find(|s| s["switch"] == key).unwrap()["effects"]) {
            let on = want[key].as_bool().unwrap_or_else(|| list(&want[key]).contains(&path[1]));
            if key == "present" && on == list(&expect["before"][key]).contains(&path[1]) {
                continue;
            }
            let path = list(path);
            let by_type = at_path(&ty, path) == Some(json!(true));
            let rule = if on == by_type { None } else { Some(if on { json!(true) } else { Value::Null }) };
            assert_eq!(at_path(p, path), rule, "{name}: {path:?}");
            parts.push(path.to_vec());
        }
        // everything else stays exactly as it was, while the row was written for this group; else it follows the type
        let counts = list(&old["ends"]).iter().any(|e| e["role"] == "to" && e["id"] == group);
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

/// Astra H1: switches turned for one group say nothing about another, whichever write wins the link, in every order
/// the ops can arrive in; and they count again once the link is back.
#[test]
fn switches_turned_for_one_group_never_act_for_another() {
    let f = fixture();
    let (account, member) = (f["account_id"].as_str().unwrap(), f["cases"][0]["input"]["member"].as_str().unwrap());
    let bridge = identity::legacy_contains_id(account, member);
    let base = list(&f["base"]);
    let groups: Vec<&str> =
        base.iter().filter(|o| o["kind"] == "group.create").map(|o| o["entity_id"].as_str().unwrap()).collect();
    let (garden, hill) = (groups[0], groups[1]);
    let op = |n: u64, kind: &str, entity: Option<&str>, v: i64, payload: Value| {
        let id = format!("0190a000-0000-7000-8000-00000000f{n:03x}");
        json!({"id": id, "kind": kind, "v": v, "scope": format!("account:{account}"), "entity_id": entity.unwrap_or(&id),
            "hlc": format!("{:012x}-0000-{n:08x}", 5000 + n), "device_at": 5000 + n, "account_id": account,
            "device_id": "phone", "seq": 500 + n, "payload": payload})
    };
    let pref = |n, group: &str| {
        op(n, "pref.set", None, 1, json!({"key": format!("member_subsystem:{member}"), "device": "", "value": group}))
    };
    let row = |n, group: &str, more: Value| {
        let mut p = json!({"form": "v2", "type_id": identity::contains_type_id(account), "visibility": {"mode": "private"},
            "ends": [{"role": "from", "kind": "member", "id": member}, {"role": "to", "kind": "group", "id": group}]});
        p.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        op(n, "relationship.set", Some(&bridge), 2, p)
    };
    // as `expect.ops` of the flips write it: a pref copy with its effects
    let flip = |n| {
        row(
            n,
            garden,
            json!({"migration_source": "0190a000-0000-7000-8000-00000000f001", "see": "both", "act": "both",
            "shown": "back"}),
        )
    };
    // the type is there, as the first flip of any switch writes it
    let (ty, patches) = identity::template_patches(account, "contains").unwrap();
    let types = [1, 2].map(|v| op(10 + v, "reltype.set", Some(&ty), v as i64, patches[v as usize - 1].clone()));
    let base = [base, &types].concat();
    let ask = |ops: &[Value], group: &str| {
        let mut r = JsonReplica::new("here", 1);
        for ops in std::iter::once(base.as_slice()).chain(ops.iter().map(std::slice::from_ref)) {
            r.absorb(&json!(ops).to_string(), "[]").unwrap();
        }
        acts(&f, &projection(&mut r), member, group, &bridge, 2_000_000).0
    };
    let orders = |ops: &[Value]| -> Vec<Vec<Value>> {
        let mut all = vec![vec![]];
        for op in ops {
            all = all
                .iter()
                .flat_map(|o: &Vec<Value>| {
                    (0..=o.len()).map(|i| {
                        let mut o = o.clone();
                        o.insert(i, op.clone());
                        o
                    })
                })
                .collect();
        }
        all
    };
    let shipped = ask(&[pref(1, hill)], hill);
    assert_eq!((&shipped["see"], &shipped["chat"]), (&json!(false), &json!(true)));
    let turned = ask(&[pref(1, garden), flip(3)], garden);
    assert_eq!((&turned["see"], &turned["act"], &turned["shown"]), (&json!(true), &json!(true), &json!(true)));
    let moved = [pref(1, garden), row(2, hill, json!({})), flip(3)];
    for ops in orders(&moved) {
        assert_eq!(ask(&ops, hill), shipped, "the move wins the link");
        assert!(ask(&ops, garden).values().all(|v| *v == false || *v == json!([])), "and nothing is left of the other");
    }
    // the older move, with switches of its own: the flip's effects win its row, and the pref wins the link
    let own = row(1, hill, json!({"see": "forward"}));
    for ops in orders(&[own, pref(2, garden), flip(3)]) {
        assert_eq!(ask(&ops, garden), turned);
    }
    for ops in orders(&[moved.to_vec(), vec![pref(4, garden)]].concat()) {
        assert_eq!(ask(&ops, garden), turned, "the pref is back at the group they were turned for");
    }
    for ops in orders(&[moved.to_vec(), vec![pref(4, hill)]].concat()) {
        assert_eq!(ask(&ops, hill), shipped, "a pref for the other group changes nothing about it");
    }
    // Switches act only on a link the pref decides. A newer move that says something of its own, sparse, takes nothing
    // of the switches along; neither does one to the same group, and the pref brings that one's back.
    let grants = row(2, garden, json!({"migration_source": "0190a000-0000-7000-8000-00000000f001", "see": "forward"}));
    for ops in orders(&[pref(1, garden), grants.clone(), row(3, hill, json!({"act": "forward"}))]) {
        assert_eq!(ask(&ops, hill), shipped, "a sparse move is as its type ships it");
    }
    let same = [pref(1, garden), flip(2), row(3, garden, json!({}))];
    for ops in orders(&same) {
        assert_eq!(ask(&ops, garden), shipped, "the row's own write decides the link");
    }
    for ops in orders(&[same.to_vec(), vec![pref(4, garden)]].concat()) {
        assert_eq!(ask(&ops, garden), turned, "chosen again");
    }
    // another member's link at the row's id, older and newer than the flip: it never gets what the flip grants, and
    // the pref's own link beside it is as shipped
    let kai = base.iter().find(|o| o["payload"]["name"] == "Kai").unwrap()["entity_id"].as_str().unwrap();
    let foreign = |n| {
        let mut op = row(n, hill, json!({}));
        op["payload"]["ends"][0]["id"] = json!(kai);
        op
    };
    let of = |ops: &[Value], member: &str, group: &str| {
        let mut r = JsonReplica::new("here", 1);
        r.absorb(&json!([base.as_slice(), ops].concat()).to_string(), "[]").unwrap();
        acts(&f, &projection(&mut r), member, group, &bridge, 2_000_000).0
    };
    for n in [2, 4] {
        for ops in orders(&[pref(1, garden), foreign(n), flip(3)]) {
            assert_eq!(of(&ops, kai, hill), shipped, "the foreign pair, written at {n}");
            assert_eq!(ask(&ops, garden), shipped, "the pref's link beside it");
        }
    }
    // the first Contains row of theirs is the one named, before their own link: the later ones give nothing
    let mut r = JsonReplica::new("here", 1);
    let mut more = [row(5, hill, json!({})), row(6, garden, json!({}))];
    for (op, id) in
        more.iter_mut().zip(["0190a000-0000-7000-8000-00000000fbbb", "0190a000-0000-7000-8000-00000000faaa"])
    {
        op["entity_id"] = json!(id);
    }
    r.absorb(&json!([base.as_slice(), &[pref(1, garden), flip(3)], &more].concat()).to_string(), "[]").unwrap();
    let link = api::subsystem_link(&projection(&mut r).to_string(), account, member, 2_000_000).unwrap();
    assert_eq!(link, r#"{"relationship":"0190a000-0000-7000-8000-00000000fbbb"}"#);
    // a group that is gone links nobody; the row's own write is named until it is removed
    let gone = op(5, "group.delete", Some(garden), 1, json!({}));
    let removed = op(6, "relationship.delete", Some(&bridge), 1, json!({}));
    let blocks = json!({"relationship": bridge});
    let decided = [pref(1, garden), row(2, garden, json!({})), gone.clone(), removed];
    for (ops, says) in [
        (&[pref(1, garden), flip(2), gone][..], json!({"unlinked": true})),
        (&decided[..3], blocks),
        (&decided[..], json!({"unlinked": true})),
    ] {
        let mut r = JsonReplica::new("here", 1);
        r.absorb(&json!([base.as_slice(), ops].concat()).to_string(), "[]").unwrap();
        let link = api::subsystem_link(&projection(&mut r).to_string(), account, member, 2_000_000).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&link).unwrap(), says);
    }
    // a stored row that doesn't say what its effects were written for: as shipped
    let mut r = JsonReplica::new("here", 1);
    r.absorb(&json!([base.as_slice(), &moved].concat()).to_string(), "[]").unwrap();
    let mut p = projection(&mut r);
    p["rows"]["relationship"][&bridge]["fields"].as_object_mut().unwrap().remove("ends");
    assert_eq!(acts(&f, &p, member, hill, &bridge, 2_000_000).0, shipped);
}
