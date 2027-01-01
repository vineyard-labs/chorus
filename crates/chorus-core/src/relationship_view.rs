//! What the relationship screens show and write (D-443): the Advanced picker's choices, and a
//! stored row as read from one of its ends. Web and Android render these answers and derive none.

use serde_json::{Value, json};

use crate::identity::{End, EndKind, EndRole, RelType, directional_or_default, ends_fit_type};
use crate::map::{Map, Set};
use crate::op::{self, Op};
use crate::sync::{CAP_IDENT1, CAP_IDENT4, needs_for};

fn flag(v: &Value) -> Option<bool> {
    v.as_bool().or_else(|| v.as_i64().map(|n| n != 0))
}

fn shape(f: &Value) -> RelType {
    let symmetric = flag(&f["is_symmetric"]).unwrap_or(false);
    RelType {
        ends: f["ends"].clone(),
        arity: f["arity"].as_str().map(str::to_owned),
        is_symmetric: symmetric,
        directional: directional_or_default(flag(&f["directional"]), symmetric),
        ..Default::default()
    }
}

/// The capabilities that writing `payload` on row `row` of type `type_id` needs, whether or not the
/// server has them yet: `needs_for`'s own answer over the projected type. An effect the type once
/// had and lost is not here, but the account already needs `ident4` for it, so this write adds
/// nothing.
fn row_needs(account: &str, row: &str, type_id: &str, fields: &Value, payload: &Value) -> Vec<String> {
    let effects: serde_json::Map<String, Value> = crate::identity::EFFECT_KEYS
        .iter()
        .filter(|k| !fields[**k].is_null())
        .map(|k| ((*k).to_string(), fields[*k].clone()))
        .collect();
    let make = |n: u8, kind: &str, entity: &str, payload: Value| -> Option<Op> {
        crate::json::from_value(json!({
            "id": crate::id::new_id(1, [n; 10]), "kind": kind, "v": op::patch_version(kind, &payload),
            "scope": format!("account:{account}"), "entity_id": entity,
            "hlc": "000000000001-0000-00000000", "device_at": 1, "payload": payload,
        }))
        .ok()
    };
    let ops: Vec<Op> = (!effects.is_empty())
        .then(|| make(1, "reltype.set", type_id, Value::Object(effects)))
        .flatten()
        .into_iter()
        .chain(make(2, "relationship.set", row, payload.clone()))
        .collect();
    needs_for(&ops, &[CAP_IDENT1, CAP_IDENT4])
}

/// The Advanced picker. In: `{account, type (projected fields), type_id, kind, id, swap, targets:
/// [{kind, id}], note, visibility}`. Out:
/// - `kinds`: what may be picked now; `swappable`: whether the other direction works too;
/// - `role`: the screen's own end (`from`, `to`, `peer`), null when it does not fit the type;
/// - `many`: several may be picked, up to `left` more; `groups`: the type takes groups here;
/// - once the draft is whole, `patches` (each valid for `op::validate_new`) and `needs`, the
///   capabilities they need (`["ident4"]`).
///
/// The account's Contains type takes nobody here: a row of it at another id would win over the
/// subsystem link and leave the link's switches without effect (IDENTITY §5.6). A subsystem is
/// linked in its own sheet.
///
/// Two members keep the row's v1 form (IDENTITY §3.1), so older devices show it as any pair.
pub fn picker(d: &Value) -> Value {
    let ty = shape(&d["type"]);
    let many = ty.arity.as_deref() == Some("group");
    let limit = if many { 32 } else { 2 };
    let kind = if d["kind"] == "group" { EndKind::Group } else { EndKind::Member };
    let roles = |reverse| match (ty.directional, reverse) {
        (false, _) => (EndRole::Peer, EndRole::Peer),
        (true, false) => (EndRole::From, EndRole::To),
        (true, true) => (EndRole::To, EndRole::From),
    };
    let account = d["account"].as_str().unwrap_or_default();
    let type_id = d["type_id"].as_str().unwrap_or_default();
    let offered = !crate::identity::is_contains_type(account, type_id);
    let kinds = |reverse: bool| -> Vec<EndKind> {
        let (role, other) = roles(reverse);
        let end = |role, kind| End { role, kind, id: String::new() };
        [EndKind::Member, EndKind::Group]
            .into_iter()
            .filter(|k| {
                offered && (!reverse || ty.directional) && ends_fit_type(&ty, &[end(role, kind), end(other, *k)])
            })
            .collect()
    };
    let (forward, back) = (kinds(false), kinds(true));
    let swappable = !forward.is_empty() && !back.is_empty();
    let reverse = forward.is_empty() || (swappable && d["swap"] == true);
    let (role, other) = roles(reverse);
    let open = if reverse { back } else { forward };
    let mut out = json!({
        "kinds": open, "swappable": swappable, "many": many, "left": limit - 1, "needs": [],
        "role": (!open.is_empty()).then_some(role),
        "groups": !open.is_empty() && (kind == EndKind::Group || open.contains(&EndKind::Group)),
    });
    let mut ends = vec![End { role, kind, id: d["id"].as_str().unwrap_or_default().into() }];
    for t in d["targets"].as_array().into_iter().flatten() {
        let (Ok(kind), Some(id)) = (crate::json::from_value::<EndKind>(t["kind"].clone()), t["id"].as_str()) else {
            return out;
        };
        if !open.contains(&kind) || ends.iter().any(|e| e.kind == kind && e.id == id) {
            return out;
        }
        ends.push(End { role: other, kind, id: id.into() });
    }
    out["left"] = json!(limit - ends.len().min(limit));
    if !(2..=limit).contains(&ends.len()) || type_id.is_empty() || ends.iter().any(|e| e.id.is_empty()) {
        return out;
    }
    if reverse {
        ends.rotate_left(1);
    }
    let visibility = if d["visibility"].is_null() { json!({"mode": "private"}) } else { d["visibility"].clone() };
    let mut row = json!({"type_id": type_id, "note": d["note"], "visibility": visibility});
    let patches = if ends.len() == 2 && ends.iter().all(|e| e.kind == EndKind::Member) {
        row["from_member_id"] = json!(ends[0].id);
        row["to_kind"] = json!("member");
        row["to_id"] = json!(ends[1].id);
        // v1 columns read as from/to, or peers under a symmetric type; only a type that is
        // neither needs its peers spelled out
        if ty.is_symmetric || ty.directional { vec![row] } else { vec![row, json!({"ends": ends})] }
    } else {
        row["form"] = json!("v2");
        row["ends"] = json!(ends);
        vec![row]
    };
    let row = crate::id::new_id(1, [3; 10]);
    let needs: Set<String> = patches.iter().flat_map(|p| row_needs(account, &row, type_id, &d["type"], p)).collect();
    out["needs"] = json!(needs.iter().collect::<Vec<_>>());
    out["patches"] = json!(patches);
    out
}

/// "Wren", "Wren and Ember", "Ember, Ash and Kit".
fn and_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

/// Stored rows as read from `self`, one of their ends; without `self`, every row. In: `{account,
/// self?: {kind, id}, types: {id: fields}, rows: {id: fields}, current: {member id: [ids]}, names:
/// {id: name}}`. A member end reads as who they are now (IDENTITY §4.4, `Current`); one whose
/// lineage ended keeps its own name, as a Dual's does. Out, in the order of the row ids:
/// - `name`: the opposite ends, then `(with …)` for others on the same side (`Dawn (with Hill)`),
///   and `label`, the type as it reads from here;
/// - `others`: the opposite ends `[{kind, id}]`, and `other_id` when that is one member, alone,
///   whose lineage has not ended;
/// - `title`: `A and B` for two names, `A → B and C` for a directional row of more;
/// - `everyone`: all the names; `sides`: the two sides' names when the type is directional;
/// - `members`: member ids as stored, in end order; `groups`: a group is an end;
/// - `needs`: the capabilities a note or visibility edit needs. A row with a v1 form needs none.
pub fn rows(d: &Value) -> Value {
    let account = d["account"].as_str().unwrap_or_default();
    let here = &d["self"];
    let read = |kind: &str, id: &str| -> Vec<String> {
        let now: Vec<String> = match d["current"][id].as_array() {
            Some(a) if kind == "member" => a.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            _ => Vec::new(),
        };
        if now.is_empty() { vec![id.to_owned()] } else { now }
    };
    let rows: Map<&String, &Value> = d["rows"].as_object().into_iter().flatten().collect();
    let mut out = Vec::new();
    for (id, f) in rows {
        let type_id = f["type_id"].as_str().unwrap_or_default();
        let fields = &d["types"][type_id];
        let ty = shape(fields);
        // (role, kind, stored id, read ids)
        let mut ends: Vec<(&str, &str, &str, Vec<String>)> = Vec::new();
        if let Some(list) = f["ends"].as_array() {
            for e in list {
                if let (Some(role), Some(kind), Some(id)) = (e["role"].as_str(), e["kind"].as_str(), e["id"].as_str()) {
                    ends.push((role, kind, id, read(kind, id)));
                }
            }
        } else if let Some(from) = f["from_member_id"].as_str() {
            let kind = f["to_kind"].as_str().unwrap_or("external");
            let to = f["to_id"].as_str().unwrap_or_default();
            ends.push(("from", "member", from, read("member", from)));
            ends.push(("to", kind, to, read(kind, to)));
        }
        if ends.len() < 2 {
            continue;
        }
        let mine = ends.iter().position(|(_, kind, _, ids)| {
            here["kind"] == *kind && here["id"].as_str().is_some_and(|h| ids.iter().any(|i| i == h))
        });
        if !here.is_null() && mine.is_none() {
            continue;
        }
        let name = |kind: &str, id: &str| -> String {
            d["names"][id].as_str().map(str::to_owned).unwrap_or_else(|| match kind {
                "group" => "Group".into(),
                "member" => "Someone".into(),
                _ => f["to_label"].as_str().unwrap_or("Someone").into(),
            })
        };
        let named = |keep: &dyn Fn(usize) -> bool| -> Vec<String> {
            let mut seen = Set::new();
            let mut names = Vec::new();
            for (i, (_, kind, _, ids)) in ends.iter().enumerate() {
                for id in ids {
                    if keep(i) && seen.insert((*kind, id.as_str())) {
                        names.push(name(kind, id));
                    }
                }
            }
            names
        };
        let at = mine.unwrap_or(0);
        let role = ends[at].0;
        let opposite = |i: usize| i != at && (role == "peer" || ends[i].0 != role);
        // someone who is on both ends after a merge is not beside themself
        let beside = |i: usize| i != at && role != "peer" && ends[i].0 == role && ends[i].3 != ends[at].3;
        let with = named(&beside);
        let others: Vec<(&str, &String)> = ends
            .iter()
            .enumerate()
            .filter(|(i, _)| opposite(*i))
            .flat_map(|(_, e)| e.3.iter().map(|id| (e.1, id)))
            .collect();
        // nobody to write to once their lineage ended
        let gone = |id: &str| d["current"][id].as_array().is_some_and(Vec::is_empty);
        let type_name = fields["name"].as_str().unwrap_or("Relationship");
        let outgoing = role != "to";
        let label = if outgoing || ty.is_symmetric {
            type_name.to_owned()
        } else {
            fields["inverse_name"].as_str().map_or_else(|| format!("{type_name} (incoming)"), str::to_owned)
        };
        let all = named(&|_| true);
        let everyone = and_names(&all);
        let sides = ["from", "to"].map(|r| and_names(&named(&|i| ends[i].0 == r)));
        let directional = ty.directional && sides.iter().all(|s| !s.is_empty());
        let mut text = and_names(&named(&opposite));
        if text.is_empty() {
            text = and_names(&with); // a row its type refuses, with nobody opposite
        } else if !with.is_empty() {
            text = format!("{text} (with {})", and_names(&with));
        }
        let v2 = f["form"] == "v2";
        out.push(json!({
            "id": id, "role": role, "outgoing": outgoing, "label": label, "name": text,
            "others": others.iter().map(|(kind, id)| json!({"kind": kind, "id": id})).collect::<Vec<_>>(),
            "other_id": match others[..] { [("member", id)] if with.is_empty() && !gone(id) => Some(id), _ => None },
            "title": if directional && all.len() > 2 { format!("{} → {}", sides[0], sides[1]) } else { everyone.clone() },
            "everyone": everyone,
            "sides": directional.then_some(sides),
            "members": ends.iter().filter(|e| e.1 == "member").map(|e| e.2).collect::<Vec<_>>(),
            "groups": ends.iter().any(|e| e.1 == "group"),
            "needs": if v2 { row_needs(account, id, type_id, fields, &json!({"form": "v2", "type_id": type_id, "note": null, "ends": f["ends"]})) } else { Vec::new() },
        }));
    }
    json!(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relationship_view_cases() {
        let cases: Value = serde_json::from_str(include_str!("../../../fixtures/relationship_picker.json")).unwrap();
        for case in cases.as_array().unwrap() {
            let name = &case["name"];
            let out = if case["call"] == "rows" { rows(&case["input"]) } else { picker(&case["input"]) };
            assert_eq!(out, case["output"], "{name}");
            for (n, p) in out["patches"].as_array().into_iter().flatten().enumerate() {
                let account = case["input"]["account"].as_str().unwrap();
                let made: Op = serde_json::from_value(json!({
                    "id": crate::id::new_id(9, [n as u8; 10]), "kind": "relationship.set",
                    "v": op::patch_version("relationship.set", p), "scope": format!("account:{account}"),
                    "entity_id": crate::id::new_id(9, [8; 10]), "hlc": "000000000009-0000-00000000", "device_at": 9,
                    "payload": p,
                }))
                .unwrap();
                assert!(op::validate_new(&made).is_ok(), "{name}: {:?}", op::validate_new(&made));
            }
        }
    }

    /// D-521, IDENTITY §5.6: a Contains row at another id would win over the subsystem link, and its switches would
    /// say one thing and do another. So the picker answers nothing, however the type or the draft looks.
    #[test]
    fn the_picker_never_makes_a_contains_row() {
        let id = |n: u8| crate::id::new_id(2, [n; 10]);
        let account = id(200);
        for type_id in [crate::identity::contains_type_id(&account), "contains".into()] {
            for (kind, other) in [("member", "group"), ("group", "member"), ("member", "member"), ("group", "group")] {
                for swap in [false, true] {
                    for ty in [json!({}), json!({"is_symmetric": true}), json!({"arity": "group", "see": "both"})] {
                        let out = picker(&json!({"account": account, "type": ty, "type_id": type_id, "kind": kind,
                            "id": id(1), "swap": swap, "targets": [{"kind": other, "id": id(2)}]}));
                        assert_eq!(
                            (&out["kinds"], &out["patches"], &out["needs"], &out["role"]),
                            (&json!([]), &Value::Null, &json!([]), &Value::Null),
                            "{type_id} {kind} {other} {swap} {ty}"
                        );
                    }
                }
            }
        }
        // another account's Contains type is some type to this one
        let theirs = crate::identity::contains_type_id(&id(201));
        let out = picker(&json!({"account": account, "type": {}, "type_id": theirs, "kind": "member", "id": id(1),
            "targets": [{"kind": "group", "id": id(2)}]}));
        assert!(out["patches"].is_array());
    }

    /// The most a row may have, one more, and the same one twice.
    #[test]
    fn a_draft_stops_at_32_ends_and_takes_nobody_twice() {
        let id = |n: u8| crate::id::new_id(2, [n; 10]);
        let draft = |n: u8, twice: bool| {
            let mut targets: Vec<Value> = (1..=n).map(|i| json!({"kind": "group", "id": id(i)})).collect();
            if twice {
                targets.push(targets[0].clone());
            }
            picker(&json!({"account": id(200), "type": {"arity": "group", "is_symmetric": true}, "type_id": id(201),
                "kind": "group", "id": id(100), "targets": targets}))
        };
        assert_eq!(
            (draft(31, false)["patches"][0]["ends"].as_array().unwrap().len(), &draft(31, false)["left"]),
            (32, &json!(0))
        );
        assert!(draft(32, false)["patches"].is_null());
        assert!(draft(2, true)["patches"].is_null());
        assert!(
            picker(&json!({"type": {}, "type_id": id(1), "kind": "member", "id": id(2),
            "targets": [{"kind": "member", "id": id(2)}]}))["patches"]
                .is_null()
        );
    }
}
