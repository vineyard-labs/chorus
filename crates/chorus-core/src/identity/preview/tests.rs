//! The preview over its own stage 3 and over the slow [`reference`] gives the same bytes.
use super::*;
use crate::front_system::FollowLink;
use serde_json::{Value, json};

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }
    /// True `n` times in ten.
    fn often(&mut self, n: usize) -> bool {
        self.below(10) < n
    }
    fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len())]
    }
}

const DAY: i64 = 86_400_000;
const MEMBERS: [&str; 8] = ["a", "b", "c", "d", "e", "g", "h", "i"];
const PARTS: [&str; 6] = ["a", "b", "c", "d", "e", "g"];
const ATOMS: [&str; 4] = ["g", "h", "i", "a"];

fn condition(r: &mut Rng, depth: usize) -> Value {
    match r.below(if depth == 0 { 1 } else { 5 }) {
        1 => json!({"not": condition(r, depth - 1)}),
        2 => json!({"all": [condition(r, depth - 1), condition(r, depth - 1)]}),
        3 => json!({"any": [condition(r, depth - 1), condition(r, depth - 1)]}),
        _ => {
            let who = r.pick(&ATOMS);
            if r.often(1) {
                json!({"present":{"who":{"member":who},"front":"us"}})
            } else {
                json!({"present":{"who":{"member":who}}})
            }
        }
    }
}

fn effects(r: &mut Rng) -> Value {
    let mut e = json!({});
    for name in ["see", "act", "see_messages", "side", "shown", "listed", "posts"] {
        let often = if matches!(name, "see" | "act") { 5 } else { 1 };
        if r.often(often) {
            e[name] = json!(r.pick(&["forward", "back", "both", "off"]));
        }
    }
    if r.often(3) {
        e["inseparable"] = json!(r.often(8));
    }
    if r.often(2) {
        e["one_shown"] = json!({"scopes": r.pick(&[&["fronts"][..], &["lists", "others"], &["fronts", "lists"], &[]])});
    }
    if r.often(2) {
        e["present"] = json!({"mentions": r.pick(&["forward", "both"]), "access": r.pick(&["forward", "off"])});
    }
    e
}

fn rel_type(r: &mut Rng, id: &str, directional: bool, transitive: bool) -> Value {
    let mut e = effects(r);
    if !directional {
        for (_, v) in e.as_object_mut().unwrap() {
            if matches!(v.as_str(), Some("forward" | "back")) {
                *v = json!("both");
            }
        }
    }
    json!({
        "id": id, "directional": directional, "is_symmetric": !directional, "transitive": transitive,
        "exclusive": r.pick(&[json!(false), json!(false), json!(true), json!("from")]),
        "reciprocal": directional && r.often(1), "priority": r.below(3), "effects": e,
    })
}

fn relation(r: &mut Rng, id: String, type_id: &str, directional: bool, conditions: &[Value]) -> Value {
    let from = *r.pick(&PARTS);
    let to = *r.pick(&PARTS.iter().copied().filter(|m| *m != from).collect::<Vec<_>>());
    let roles = if directional { ["from", "to"] } else { ["peer", "peer"] };
    let end = |role: &str, id: &str, group: bool| {
        if group {
            json!({"role":role,"kind":"group","id":"grp"})
        } else {
            json!({"role":role,"kind":"member","id":id})
        }
    };
    let grouped = r.often(1);
    let mut row = json!({"id":id,"type_id":type_id,"ends":[end(roles[0], from, grouped),end(roles[1], to, false)]});
    if r.often(6) {
        row["condition"] = r.pick(conditions).clone();
    }
    if r.often(1) {
        row["since_at"] = json!(DAY * (r.below(4) as i64 - 1));
    }
    if r.often(1) {
        row["until_at"] = json!(DAY * (r.below(4) as i64 - 1) + r.below(2) as i64);
    }
    if r.often(1) {
        // Ended: only an edited row's own condition is still read, and that may be about anything.
        row["until_at"] = json!(-1);
        if r.often(7) {
            let mut present = json!({"who":{"member":r.pick(&ATOMS)},"front":r.pick(&["f2", "us"])});
            if r.often(3) {
                present["layers"] = json!([r.pick(&["front", "cocon"])]);
            }
            row["condition"] = json!({ "present": present });
        }
    }
    if r.often(2) {
        row["effects"] =
            if directional { effects(r) } else { json!({"see": r.pick(&["both", "off"]), "inseparable": r.often(5)}) };
    }
    if r.often(1) {
        row["priority"] = json!(r.below(4));
    }
    row
}

fn chats(r: &mut Rng) -> Value {
    let mut out = json!({});
    let ids: Vec<String> = (0..r.below(7)).map(|i| format!("c{i}")).collect();
    for (i, id) in ids.iter().enumerate() {
        let mut listed: Vec<&str> = (0..r.below(4)).map(|_| *r.pick(&MEMBERS)).collect();
        if r.often(1) {
            listed.push("stranger");
        }
        let mut chat = json!({
            "id": id, "kind": r.pick(&["member_dm", "member_dm", "text"]),
            "space": r.pick(&["dm", "dm", "internal", "shared"]), "listed": listed,
            "archived": r.often(1) && r.often(5),
        });
        if i > 0 && r.often(3) {
            chat["kind"] = json!("thread");
            chat["thread_parent_channel"] = json!(ids[r.below(ids.len())]);
        }
        if r.often(1) {
            chat["listed"] = Value::Null;
        }
        out[id] = chat;
    }
    out
}

/// A model, its chats, the edit and whether it edits one row.
fn case(r: &mut Rng) -> (Value, Value, Value, bool) {
    let (directional, transitive, u_transitive) = (r.often(7), r.often(4), r.often(5));
    let types: Vec<(&str, bool, Value)> = vec![
        ("t", directional, rel_type(r, "t", directional, transitive)),
        ("u", true, rel_type(r, "u", true, u_transitive)),
        ("v", false, rel_type(r, "v", false, false)),
    ];
    let conditions: Vec<Value> = (0..3).map(|_| condition(r, 3)).collect();
    let rows = 1 + r.below(6);
    let mut relations: Vec<Value> = Vec::new();
    for i in 0..rows {
        let (id, dir, _) = if i == 0 || r.often(5) { &types[0] } else { r.pick(&types) };
        relations.push(relation(r, format!("r{i}"), id, *dir, &conditions));
    }
    let mut prefs = json!({"hide_private": r.often(5), "chat_exclude": {}});
    for i in 0..r.below(4) {
        prefs["chat_exclude"][format!("c{i}")] = json!([r.pick(&PARTS), r.pick(&PARTS)]);
    }
    if r.often(3) {
        prefs["member_subsystem"] = json!({"d": ["grp", "000000000002-0000-00000001"]});
    }
    // Finished remaps, chained: old ids stay in rows, chats, exclusions, conditions and the front.
    let mut remaps = vec![];
    if r.often(4) {
        for (i, (from, to)) in [("a", "b"), ("h", "i"), ("e", "a")].into_iter().enumerate() {
            if r.often(5) {
                // Some end instead, and a maintainer may keep their chats (§4.5).
                let mode = *r.pick(&["replaced", "dormant", "shared", "ended"]);
                let to = if mode == "ended" { json!([]) } else { json!([to]) };
                let maintainer = r.often(5).then(|| *r.pick(&PARTS));
                remaps.push(json!({"id":format!("m{i}"),"effective_at":-100 + i as i64,"reversed":r.often(1),
                    "maintainer": maintainer, "entries":[{"id":format!("me{i}"),"from":[from],"to":to,"mode":mode}]}));
            }
        }
    }
    let members: serde_json::Map<String, Value> = MEMBERS.iter().map(|m| (m.to_string(), json!({"id":m}))).collect();
    let config = json!({
        "account_id": "us", "members": members, "relations": relations, "prefs": prefs, "lineage": {"remaps": remaps},
        "groups": {"grp":{"id":"grp","kind":"subsystem","members":["c", "e"]}},
        "types": types.iter().map(|(id, _, t)| (id.to_string(), t.clone())).collect::<serde_json::Map<_, _>>(),
        "time_rules": {"version":1,"tz":"Etc/UTC","transitions":[[-10 * DAY,0]],"covered_until":30 * DAY},
    });
    let by_row = r.often(4);
    let edit = if by_row {
        // A new row, or another version of the first.
        let id = if r.often(3) { "new" } else { "r0" };
        relation(r, id.into(), "t", directional, &conditions)
    } else {
        let mut after = rel_type(r, "t", directional, transitive);
        if r.often(5) {
            after["exclusive"] = types[0].2["exclusive"].clone();
        }
        after
    };
    (config, chats(r), edit, by_row)
}

#[test]
fn shared_answers_equal_resolving_every_assignment() {
    let mut r = Rng(0xD545_5EED_0000_CAFE);
    let (mut complete, mut conditional, mut named, mut warned, mut remapped) = (0, 0, 0, 0, 0);
    for case_idx in 0..1200 {
        let (config, chats, edit, by_row) = case(&mut r);
        let cfg: Config = serde_json::from_value(config.clone()).unwrap();
        let chat_map: Chats = serde_json::from_value(chats.clone()).unwrap();
        let entries = |r: &mut Rng| -> Vec<Presence> {
            (0..r.below(3))
                .map(|i| Presence {
                    subject_type: SubjectType::Member,
                    subject_id: r.pick(&MEMBERS).to_string(),
                    layer_id: r.pick(&["front", "cocon", "present"]).to_string(),
                    is_primary: i == 0,
                })
                .collect()
        };
        let mut system = if r.often(1) { System::default() } else { System::legacy("us", entries(&mut r)) };
        if r.often(4) {
            let mut second = Front::new("f2".into(), "Second".into());
            second.own = entries(&mut r);
            system.fronts.insert("f2".into(), second);
            if let Some(body) = system.fronts.get_mut("us").filter(|_| r.often(2)) {
                body.follow = Some(FollowLink { source: "f2".into(), clock: Hlc::default() });
            }
        }
        let presence = crate::front_projection::Current { resolved: system.resolve(), system };
        let moment = Moment { at: 0, presence: &presence, reader: None };
        let change = || {
            if by_row {
                Change::Relation(serde_json::from_value(edit.clone()).unwrap())
            } else {
                Change::Type(serde_json::from_value(edit.clone()).unwrap())
            }
        };
        let words = Words::default();
        let fast = impact(&cfg, &moment, &chat_map, change(), &words, &words);
        let slow = impact_by(&cfg, &moment, &chat_map, change(), &words, &words, None, reference::enumerate);
        let (fast_json, slow_json) = (serde_json::to_string(&fast).unwrap(), serde_json::to_string(&slow).unwrap());
        assert_eq!(fast_json, slow_json, "case {case_idx}: config {config}\nchats {chats}\nedit {edit}");
        let lines = fast.gains.len() + fast.losses.len() + fast.conditional.len();
        complete += usize::from(lines > 0 && fast.incomplete.is_empty());
        conditional += usize::from(!fast.conditional.is_empty());
        named += usize::from(fast_json.contains(" chat: ") || fast_json.contains(" chats: "));
        warned += usize::from(!fast.incomplete.is_empty() && lines > 0);
        remapped += usize::from(lines > 0 && !cfg.lineage.remaps.is_empty());
    }
    // The comparison means nothing over previews that say nothing.
    eprintln!(
        "{complete} complete, {conditional} conditional, {named} naming chats, {warned} partly warned, {remapped} remapped"
    );
    assert!(complete > 300 && conditional > 300 && named > 200 && warned > 20 && remapped > 100);
}

/// Past the row cap the early proof ([`over_row_cap`]) and the full component walk say the same.
#[test]
fn the_early_row_cap_equals_the_component_walk() {
    let mut r = Rng(0xD545_0CA9_0000_BEEF);
    let (mut all_edited, mut conditional) = (0, 0);
    for case_idx in 0..30 {
        // The last cases hold one row that the proof has to leave to the walk.
        let bails = case_idx >= 24;
        // A few hubs that every row touches, and a type nobody edits in half the cases.
        let (unedited, with_conditions) = (case_idx % 2 == 0, case_idx % 3 != 0);
        let members: Vec<String> = (0..60).map(|i| format!("m{i}")).collect();
        let mut relations = Vec::new();
        for i in 0..MAX_ROW_EVALS + 20 + r.below(300) {
            let edited = i < 10 || !unedited || r.often(3);
            let (from, hub) = (&members[3 + r.below(55)], &members[r.below(3)]);
            let mut row = json!({"id": format!("r{i}"), "type_id": if edited { "t" } else { "u" }, "created_seq": r.below(999),
                "ends": [{"role":"from","kind":"member","id":from},{"role":"to","kind":"member","id":hub}]});
            if with_conditions && r.often(3) {
                let present = json!({"present":{"who":{"member":r.pick(&members)}}});
                row["condition"] = match r.below(8) {
                    0..3 => json!({"not": present}),
                    3 => json!({"any": [present, {"present":{"who":{"member":r.pick(&members)}}}]}),
                    4 => json!({"present":{"who":{"member":r.pick(&members)},"front":"f2"}}),
                    5 => json!({"present":{"who":{"member":r.pick(&members)},"layers":["front"]}}),
                    6 => json!({"time":{"from":"00:00","to":"12:00","zone":"system"}}),
                    _ => present,
                };
            }
            if i % 700 == 9 {
                row["until_at"] = json!(r.below(3) as i64 - 1);
            }
            if i % 700 == 8 {
                row["since_at"] = json!(DAY);
            }
            if r.often(1) {
                row["effects"] = json!({"see": "off"});
            }
            relations.push(row);
        }
        match case_idx % 3 {
            _ if !bails => {}
            // An unedited row that touches no hub, an edited group end, a condition about anybody.
            0 => relations.push(json!({"id":"off","type_id":"u",
                "ends":[{"role":"from","kind":"member","id":"m58"},{"role":"to","kind":"member","id":"m59"}]})),
            1 => relations[0]["ends"][0] = json!({"role":"from","kind":"group","id":"grp"}),
            _ => relations[0]["condition"] = json!({"present":{"who":"any"}}),
        }
        let exclusive = r.pick(&[json!(false), json!(true), json!("from")]).clone();
        let ty = |effects: Value| json!({"id":"t","directional":true,"exclusive":exclusive,"effects":effects});
        let cfg: Config = serde_json::from_value(json!({
            "account_id": "us", "relations": relations,
            "members": members.iter().map(|m| (m.clone(), json!({"id":m}))).collect::<serde_json::Map<_, _>>(),
            "types": {"t": ty(json!({"see": "back"})), "u": {"id":"u","directional":true,"effects":{"act":"forward"}}},
            "groups": {"grp":{"id":"grp","kind":"subsystem","members":["m5", "m6"]}},
            "time_rules": {"version":1,"tz":"Etc/UTC","transitions":[[-10 * DAY,0]],"covered_until":30 * DAY},
        }))
        .unwrap();
        let entries = |r: &mut Rng| -> Vec<Presence> {
            (0..r.below(4))
                .map(|_| Presence {
                    subject_type: SubjectType::Member,
                    subject_id: r.pick(&members).clone(),
                    layer_id: "front".into(),
                    is_primary: false,
                })
                .collect()
        };
        let mut system = System::legacy("us", entries(&mut r));
        let mut second = Front::new("f2".into(), "Second".into());
        second.own = entries(&mut r);
        system.fronts.insert("f2".into(), second);
        let presence = crate::front_projection::Current { resolved: system.resolve(), system };
        let moment = Moment { at: 0, presence: &presence, reader: None };
        let change = || Change::Type(serde_json::from_value(ty(json!({"see": "both", "act": "forward"}))).unwrap());
        let early = over_row_cap(&cfg, &change(), 0).is_some();
        assert_eq!(early, !bails, "whether case {case_idx} takes the early proof");
        let (words, chats) = (Words::default(), serde_json::from_value(chats(&mut r)).unwrap());
        let early = impact(&cfg, &moment, &chats, change(), &words, &words);
        let walked = impact_by(&cfg, &moment, &chats, change(), &words, &words, None, enumerate);
        assert_eq!(serde_json::to_string(&early).unwrap(), serde_json::to_string(&walked).unwrap(), "case {case_idx}");
        all_edited += usize::from(early.total_rows == cfg.relations.len());
        conditional += usize::from(!early.false_condition.is_empty() && early.active_now > 0);
    }
    assert!(all_edited > 5 && conditional > 5, "{all_edited} {conditional}");
}
