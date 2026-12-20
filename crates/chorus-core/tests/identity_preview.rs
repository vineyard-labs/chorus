use chorus_core::{api, identity::*};
use serde_json::{Value, json};

#[test]
fn preview_removed_suppression() {
    let cfg = json!({"config":{"account_id":"us","members":{"a":{"id":"a"},"b":{"id":"b"}},"types":{"t":{"id":"t","directional":true,"effects":{"one_shown":{"scopes":["fronts","lists"]}}}},"relations":[row("r")]}});
    let p: Value = serde_json::from_str(
        &api::identity_preview_type(
            &cfg.to_string(),
            r#"{"at":0,"names":{"a":"Ember","b":"Kai"}}"#,
            &change().to_string(),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        p["display"],
        json!(["Ember and Kai will be able to show together on your front card and in your member lists."])
    );
}

#[test]
fn preview_conditional_budget() {
    // 1. Over-cap workload: 100 conditional rows (800 distinct atoms) + 20 DMs.
    // D-545 does not sample above ATOM_CAP; it marks all 100 relevant rows incomplete immediately.
    let mut members = json!({"a":{"id":"a"},"b":{"id":"b"}});
    let mut rows = vec![];
    for i in 0..100 {
        let mut r = row(&format!("r{i}"));
        let mut any = vec![];
        for j in 0..16 {
            let id = format!("m{}", (i / 2) * 16 + j);
            members[&id] = json!({"id":id});
            any.push(json!({"present":{"who":{"member":id}}}));
        }
        r["condition"] = json!({"any":any});
        rows.push(r);
    }
    let mut moment = json!({"at":0,"chats":{}});
    for i in 0..20 {
        let id = format!("d{i}");
        moment["chats"][&id] = json!({"id":id,"kind":"member_dm","space":"dm","listed":["b"]});
    }
    let cfg = json!({"config":{"account_id":"us","members":members,"types":{"t":{"id":"t","directional":true}},"relations":rows}}).to_string();
    let start = std::time::Instant::now();
    let output = api::identity_preview_type(&cfg, &moment.to_string(), &change().to_string()).unwrap();
    eprintln!("100 conditional rows (over cap), 20 chats: {:?}", start.elapsed());
    let p: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(p["gains"], json!([]));
    assert_eq!(p["losses"], json!([]));
    assert_eq!(p["conditional"], json!([]));
    assert_eq!(p["incomplete"].as_array().unwrap().len(), 100);
    assert!(p["incomplete_warning"].as_str().is_some());
    assert_eq!(p["no_access_change"], Value::Null);

    // 2. Worst-case at-cap workload: 8 independent conditional rows (2^8 = 256 distinct
    // eligibility combinations, 2048 work units) + 20 loaded DMs.
    let mut cap_members = json!({"a":{"id":"a"},"b":{"id":"b"}});
    let mut cap_rows = vec![];
    for i in 0..8 {
        let trig = format!("g{i}");
        let end = format!("e{i}");
        cap_members[&trig] = json!({"id":trig});
        cap_members[&end] = json!({"id":end});
        cap_rows.push(json!({
            "id": format!("c{i}"),
            "type_id": "t",
            "ends": [{"role":"from","kind":"member","id":end},{"role":"to","kind":"member","id":"b"}],
            "condition": {"present":{"who":{"member":trig}}}
        }));
    }
    let cap_cfg = json!({"config":{"account_id":"us","members":cap_members,"types":{"t":{"id":"t","directional":true}},"relations":cap_rows}}).to_string();
    let start = std::time::Instant::now();
    let cap_out = api::identity_preview_type(&cap_cfg, &moment.to_string(), &change().to_string()).unwrap();
    eprintln!("8 independent conditional rows (at cap = 256 assignments), 20 chats: {:?}", start.elapsed());
    let cp: Value = serde_json::from_str(&cap_out).unwrap();
    assert_eq!(cp["incomplete"], json!([]), "{cp}");
    assert_eq!(cp["incomplete_warning"], Value::Null);
    assert_eq!(cp["conditional"].as_array().unwrap().len(), 16, "{cp}");
    assert!(
        cp["conditional"]
            .as_array()
            .unwrap()
            .contains(&json!("When g7 is here: e7 will see b's private chats (20 chats: d0, d1, +18 more)."))
    );

    // 3. Opus H4 work-cap shapes: 8 atoms + 50, 100, and 200 extra unconditional see+inseparable
    // rows chained onto b (20 DMs). Must hit work cap and warn quickly instead of taking seconds.
    for extra in [50usize, 100, 200] {
        let mut m = cap_members.clone();
        let mut rs = cap_rows.clone();
        for i in 0..extra {
            let id = format!("x{i}");
            m[&id] = json!({"id":id});
            rs.push(json!({
                "id": format!("ex{i}"),
                "type_id": "u",
                "ends": [{"role":"from","kind":"member","id":id},{"role":"to","kind":"member","id":"b"}]
            }));
        }
        let wcfg = json!({
            "config": {
                "account_id": "us",
                "members": m,
                "types": {
                    "t": {"id":"t","directional":true},
                    "u": {"id":"u","directional":true,"effects":{"see":"both","inseparable":true}}
                },
                "relations": rs
            }
        })
        .to_string();
        let start = std::time::Instant::now();
        let out = api::identity_preview_type(&wcfg, &moment.to_string(), &change().to_string()).unwrap();
        eprintln!("8 atoms + {extra} chained rows (over work cap), 20 chats: {:?}", start.elapsed());
        let wp: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(wp["gains"], json!([]));
        assert_eq!(wp["losses"], json!([]));
        assert_eq!(wp["conditional"], json!([]));
        assert_eq!(wp["incomplete"].as_array().unwrap().len(), 8 + extra);
        assert!(wp["incomplete_warning"].as_str().is_some());
        assert_eq!(wp["no_access_change"], Value::Null);
    }

    // 4. Astra M4 repeated-trigger work-cap shapes: 64 and 128 rows sharing 8 triggers (20 DMs).
    for total in [64usize, 128] {
        let mut m = json!({"b":{"id":"b"}});
        let mut rs = vec![];
        for i in 0..8 {
            let trig = format!("g{i}");
            m[&trig] = json!({"id":trig});
        }
        for i in 0..total {
            let end = format!("e{i}");
            m[&end] = json!({"id":end});
            rs.push(json!({
                "id": format!("r{i}"),
                "type_id": "t",
                "ends": [{"role":"from","kind":"member","id":end},{"role":"to","kind":"member","id":"b"}],
                "condition": {"present":{"who":{"member":format!("g{}", i % 8)}}}
            }));
        }
        let wcfg = json!({"config":{"account_id":"us","members":m,"types":{"t":{"id":"t","directional":true}},"relations":rs}}).to_string();
        let start = std::time::Instant::now();
        let out = api::identity_preview_type(&wcfg, &moment.to_string(), &change().to_string()).unwrap();
        eprintln!("{total} rows on 8 triggers (over work cap), 20 chats: {:?}", start.elapsed());
        let wp: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(wp["conditional"], json!([]));
        assert_eq!(wp["incomplete"].as_array().unwrap().len(), total);
        assert!(wp["incomplete_warning"].as_str().is_some());
        assert_eq!(wp["no_access_change"], Value::Null);
    }

    // 5. Opus H4 + Astra M3 time-boundary cap: 255 future-dated rows (0 presence atoms).
    {
        let mut m = json!({"b":{"id":"b"}});
        let mut rs = vec![];
        for i in 1..=255 {
            let end = format!("f{i}");
            m[&end] = json!({"id":end});
            rs.push(json!({
                "id": format!("fut{i}"),
                "type_id": "t",
                "ends": [{"role":"from","kind":"member","id":end},{"role":"to","kind":"member","id":"b"}],
                "since_at": i as i64 * 86_400_000
            }));
        }
        let fcfg = json!({
            "config": {
                "account_id": "us",
                "members": m,
                "types": {"t":{"id":"t","directional":true}},
                "relations": rs,
                "time_rules": {"version":1,"tz":"Etc/UTC","transitions":[[0,0]],"covered_until":30_000_000_000_i64}
            }
        })
        .to_string();
        let start = std::time::Instant::now();
        let out = api::identity_preview_type(&fcfg, &moment.to_string(), &change().to_string()).unwrap();
        eprintln!("255 future-dated rows (over atom cap), 20 chats: {:?}", start.elapsed());
        let fp: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(fp["conditional"], json!([]));
        assert_eq!(fp["incomplete"].as_array().unwrap().len(), 255);
        assert!(fp["incomplete_warning"].as_str().is_some());
        assert_eq!(fp["no_access_change"], Value::Null);
    }
}

#[test]
fn preview_500_rows() {
    let mut members = serde_json::Map::new();
    let mut rows = Vec::new();
    for i in 0..501 {
        let id = i.to_string();
        members.insert(id.clone(), json!({"id":id}));
        if i > 0 {
            let mut r = row(&id);
            r["ends"][0]["id"] = json!(id);
            r["ends"][1]["id"] = json!("0");
            rows.push(r);
        }
    }
    let cfg = json!({"config":{"account_id":"us","members":members,"types":{"t":{"id":"t","directional":true}},"relations":rows}}).to_string();
    let start = std::time::Instant::now();
    let result = api::identity_preview_type(&cfg, "{}", &change().to_string()).unwrap();
    eprintln!("500 rows, 501 ends: {:?}", start.elapsed());
    let p: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(p["active_now"], 500);
    assert_eq!(p["gains"].as_array().unwrap().len(), 1000);
}

#[test]
fn preview_future_and_actual_chat_deltas() {
    let mut r = row("r");
    r["since_at"] = json!(86400000);
    // Without timezone coverage, a future date warns rather than guessing UTC.
    let p_notz = run(json!([r]), change());
    assert_eq!(p_notz["future"], json!(["r"]));
    assert_eq!(p_notz["incomplete"], json!(["r"]));
    assert!(p_notz["incomplete_warning"].as_str().is_some());
    assert_eq!(p_notz["no_access_change"], Value::Null);
    // With explicit UTC timezone coverage and exact local midnight, dated copy renders.
    let p = run_with_tz(json!([r]), change());
    assert_eq!(p["future"], json!(["r"]));
    assert_eq!(p["incomplete"], json!([]));
    assert!(p["conditional"].to_string().contains("Starting 1970-01-02: Ember will see Kai's private chats"), "{p}");
    let p = run(json!([row("r")]), change());
    assert_eq!(p["scenarios"][0]["chats"]["d"]["kept_added"], json!(["a"]));
    assert!(
        p["scenarios"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["here"] == json!(["a"]) && s["chats"]["d"]["visible_after"] == true)
    );
}

#[test]
fn preview_choke_point() {
    fn bypass(s: &str) -> bool {
        let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        [
            "fnimpact(",
            "fnvalidate_shape_compatibility(",
            ".merged_over(",
            ".preview_scopes(",
            "preview::impact(",
            ".partially_overridden",
        ]
        .iter()
        .any(|k| compact.contains(k))
    }
    for planted in ["fn impact (", "return preview::impact(cfg,", "row.effects.merged_over(&t)"] {
        assert!(bypass(planted));
    }
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    for name in ["chorus-ffi", "chorus-wasm"] {
        let src = std::fs::read_to_string(crates.join(name).join("src/lib.rs")).unwrap();
        assert!(!bypass(&src));
        if name == "chorus-ffi" || src.contains("identityPreviewType") {
            for kind in ["type", "relation"] {
                assert_eq!(src.matches(&format!("api::identity_preview_{kind}(")).count(), 1);
            }
        }
    }
    let api = include_str!("../src/api.rs");
    assert_eq!(api.matches("preview::impact(").count(), 1);
    for path in std::fs::read_dir(crates.join("chorus-core/src/identity")).unwrap() {
        let path = path.unwrap().path();
        if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("preview.rs") {
            let source = std::fs::read_to_string(&path).unwrap();
            let s = source.split("#[cfg(test)]").next().unwrap();
            assert!(
                !s.contains("fn impact(")
                    && !s.contains("fn validate_shape_compatibility(")
                    && !s.contains(".partially_overridden"),
                "{}",
                path.display()
            );
        }
    }
}
fn run(rows: Value, change: Value) -> Value {
    let cfg = json!({"config":{"account_id":"us","members":{"a":{"id":"a"},"b":{"id":"b"},"c":{"id":"c"}},"types":{"t":{"id":"t","directional":true}},"relations":rows}});
    let m = json!({"at":0,"names":{"a":"Ember","b":"Kai","c":"Sol","d":"#quiet"},"chats":{"d":{"id":"d","kind":"member_dm","listed":["b"]}}});
    serde_json::from_str(&api::identity_preview_type(&cfg.to_string(), &m.to_string(), &change.to_string()).unwrap())
        .unwrap()
}
fn run_with_tz(rows: Value, change: Value) -> Value {
    let cfg = json!({
        "config": {
            "account_id": "us",
            "members": {"a":{"id":"a"},"b":{"id":"b"},"c":{"id":"c"}},
            "types": {"t":{"id":"t","directional":true}},
            "relations": rows,
            "time_rules": {"version":1,"tz":"Etc/UTC","transitions":[[0,0]],"covered_until":864000000}
        }
    });
    let m = json!({"at":0,"names":{"a":"Ember","b":"Kai","c":"Sol","d":"#quiet"},"chats":{"d":{"id":"d","kind":"member_dm","listed":["b"]}}});
    serde_json::from_str(&api::identity_preview_type(&cfg.to_string(), &m.to_string(), &change.to_string()).unwrap())
        .unwrap()
}
fn row(id: &str) -> Value {
    json!({"id":id,"type_id":"t","ends":[{"role":"from","kind":"member","id":"a"},{"role":"to","kind":"member","id":"b"}]})
}
fn change() -> Value {
    json!({"id":"t","directional":true,"effects":{"see":"both"}})
}
#[test]
fn preview_joint_presence_and_absence_scenarios() {
    let mut r = row("r");
    let a = json!({"present":{"who":{"member":"a"}}});
    let c = json!({"present":{"who":{"member":"c"}}});
    for (condition, phrase) in
        [(json!({"all":[a,c]}), "Ember and Sol are both here"), (json!({"not":c}), "Sol is away")]
    {
        r["condition"] = condition;
        let p = run(json!([r]), change());
        // With nobody recorded, the absence clause already holds.
        assert_eq!(p["conditional_or_future"], usize::from(phrase != "Sol is away"), "{p}");
        let lines = p["conditional"].to_string();
        assert!(
            lines.contains(phrase) && lines.contains(": Ember will see Kai's private chats (1 chat: #quiet)."),
            "{p}"
        );
    }
    // Recurring time-of-day windows sit outside D-545's supported-input gate and warn cleanly
    // rather than inventing illustrative schedules (Astra r8 H3).
    r["condition"] = json!({"time":{"from":"10:00","to":"11:00","zone":"system"}});
    let p = run(json!([r]), change());
    assert_eq!(p["conditional_or_future"], 1, "{p}");
    assert_eq!(p["incomplete"], json!(["r"]), "{p}");
    assert!(p["incomplete_warning"].as_str().is_some(), "{p}");
    assert_eq!(p["no_access_change"], Value::Null, "{p}");
}
#[test]
fn preview_conditions_do_not_relabel_unrelated_grants() {
    let mut later = row("later");
    later["ends"][0]["id"] = json!("c");
    later["condition"] = json!({"present":{"who":{"member":"c"}}});
    let p = run(json!([row("always"), later]), change());
    assert!(!p["conditional"].to_string().contains("Ember"), "{p}");
    assert!(!p["gains"].to_string().contains("Sol"), "{p}");
    assert!(p["conditional"].to_string().contains("Sol will see Kai"), "{p}");
}

#[test]
fn preview_impossible_condition_flagged() {
    let mut r = row("r");
    let a = json!({"present":{"who":{"member":"a"}}});
    r["condition"] = json!({"all":[a,{"not":a}]});
    let p = run(json!([r]), change());
    assert_eq!(p["impossible_conditions"], json!(["r"]));
    assert_eq!(p["conditional"], json!([]));
}
#[test]
fn preview_virtual_pref_contains_counted_once() {
    let ty = RelType::contains_for("us");
    let mut cfg: Config = serde_json::from_value(json!({"account_id":"us","members":{"a":{"id":"a"},"b":{"id":"b"}},"groups":{"g":{"id":"g","kind":"subsystem","members":["b"]}}})).unwrap();
    cfg.prefs.member_subsystem.insert("a".into(), (Some("g".into()), Default::default(), "op".into()));
    for _ in 0..2 {
        let p: Value = serde_json::from_str(
            &api::identity_preview_type(&json!({"config":cfg}).to_string(), r#"{"at":0}"#, &json!(ty).to_string())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(p["total_rows"], 1, "{p}");
        cfg.types.insert(ty.id.clone(), ty.clone());
        cfg.relations.push(serde_json::from_value(json!({"id":legacy_contains_id("us","a"),"type_id":ty.id,"ends":[{"role":"from","kind":"member","id":"a"},{"role":"to","kind":"group","id":"g"}]})).unwrap());
    }
}
#[test]
fn preview_shape_edit_incompatibility_and_overridden_effects() {
    let mut r = row("full");
    r["effects"] = json!({"see":null});
    let mut s = row("partial");
    s["effects"] = json!({"see":{"forward":"inherit","back":false}});
    let rows = json!([r, s, row("plain")]);
    let p = run(rows.clone(), json!({"id":"t","is_symmetric":true}));
    assert_eq!(p["blocking_rows"], json!(["full", "partial", "plain"]));
    let p = run(rows, change());
    for (k, n) in [("active_now", 3), ("total_rows", 3), ("fully_overridden", 1), ("partially_overridden", 1)] {
        assert_eq!(p[k], n, "{p}");
    }
    assert!(
        p["gains"].to_string().contains("While Ember is here, Ember will see Kai's private chats (1 chat: #quiet)."),
        "{p}"
    );
}
#[test]
fn preview_bridge_matrix() {
    for v in serde_json::from_str::<Vec<Value>>(include_str!("../../../fixtures/identity_preview/cases.json")).unwrap()
    {
        let call = if v["kind"] == "type" { api::identity_preview_type } else { api::identity_preview_relation };
        let p: Value = serde_json::from_str(
            &call(&v["cfg"].to_string(), &v["moment"].to_string(), &v["change"].to_string()).unwrap(),
        )
        .unwrap();
        for (k, x) in v["expect"].as_object().unwrap() {
            assert_eq!(&p[k], x, "{p}");
        }
    }
}

#[test]
fn preview_cover_invariant_property() {
    use std::collections::{BTreeMap, BTreeSet, VecDeque};

    #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
    enum OracleFact {
        See { from: String, to: String },
        Act { from: String, to: String },
        SeeMessages { from: String, to: String },
        Inseparable { a: String, b: String },
        Present { from: String, to: String, purpose: String },
        OneShown { a: String, b: String, scope: &'static str },
    }

    impl OracleFact {
        fn is_access(&self) -> bool {
            !matches!(self, OracleFact::OneShown { .. })
        }
    }

    fn member_name(id: &str) -> &str {
        match id {
            "a" => "Ember",
            "b" => "Kai",
            "c" => "Sol",
            "d" => "Dee",
            "g" => "Gil",
            "h" => "Hal",
            other => other,
        }
    }

    fn name_to_id(name: &str) -> &str {
        match name {
            "Ember" => "a",
            "Kai" => "b",
            "Sol" => "c",
            "Dee" => "d",
            "Gil" => "g",
            "Hal" => "h",
            other => other,
        }
    }

    fn purpose_label(p: &str) -> &str {
        match p {
            "mentions" => "@front",
            "reading" => "reads",
            "chat_alerts" => "chat alerts",
            "access" => "access",
            "authorship" => "authorship",
            other => other,
        }
    }

    fn make_current_layered(here: &[(String, String)]) -> chorus_core::front_projection::Current {
        let sys = chorus_core::front_system::System::legacy(
            "us",
            here.iter()
                .map(|(id, layer)| chorus_core::front_system::Presence {
                    subject_type: chorus_core::front::SubjectType::Member,
                    subject_id: id.clone(),
                    layer_id: layer.clone(),
                    is_primary: layer == "front",
                })
                .collect(),
        );
        chorus_core::front_projection::Current { resolved: sys.resolve(), system: sys }
    }

    type OracleWorld = (i64, Vec<(String, String)>);

    // Independent atom + boundary collector: reads raw rows, groups, layers, time windows,
    // time_rules, and remaps directly without calling preview::*.
    fn independent_assignments(
        cfg_before: &Config,
        cfg_after: &Config,
        now: i64,
        here_now: &[(&str, &str)],
    ) -> (Vec<OracleWorld>, bool) {
        fn walk(
            v: &Value,
            cfg: &Config,
            members: &mut BTreeSet<String>,
            has_layers: &mut bool,
            has_time: &mut bool,
            unsupported: &mut bool,
        ) {
            if let Some(p) = v.get("present") {
                if let Some(m) = p["who"]["member"].as_str() {
                    members.insert(m.to_owned());
                } else if let Some(gid) = p["who"]["group"].as_str() {
                    *unsupported = true;
                    if let Some(grp) = cfg.groups.get(gid) {
                        members.extend(grp.members.iter().cloned());
                    }
                } else {
                    *unsupported = true;
                }
                if p.get("layers").and_then(Value::as_array).is_some_and(|a| !a.is_empty()) {
                    *has_layers = true;
                    *unsupported = true;
                }
            }
            if v.get("time").is_some() {
                *has_time = true;
                *unsupported = true;
            }
            for k in ["all", "any"] {
                for x in v.get(k).and_then(Value::as_array).into_iter().flatten() {
                    walk(x, cfg, members, has_layers, has_time, unsupported);
                }
            }
            if let Some(x) = v.get("not") {
                walk(x, cfg, members, has_layers, has_time, unsupported);
            }
        }
        let mut atom_members = BTreeSet::new();
        let mut times = BTreeSet::from([now]);
        let mut has_layers = false;
        let mut has_time = false;
        let mut unsupported = false;
        for cfg in [cfg_before, cfg_after] {
            for r in &cfg.relations {
                if let Some(e) = &r.condition {
                    walk(e, cfg, &mut atom_members, &mut has_layers, &mut has_time, &mut unsupported);
                }
                if let Some(s) = r.since_at.filter(|&s| s > now) {
                    times.insert(s);
                }
                if let Some(u) = r.until_at.filter(|&u| u > now) {
                    times.insert(u);
                }
            }
            for remap in &cfg.lineage.remaps {
                if !remap.reversed {
                    if remap.effective_at > now {
                        times.insert(remap.effective_at);
                        unsupported = true;
                    }
                    if let Some(u) = remap.until_at.filter(|&u| u > now) {
                        times.insert(u);
                        unsupported = true;
                    }
                    for e in &remap.entries {
                        if e.from.iter().any(|m| atom_members.contains(m)) {
                            for t in &e.to {
                                atom_members.insert(t.clone());
                            }
                        }
                    }
                }
            }
            if has_time {
                times.insert(now + 10 * 3_600_000);
                if cfg.time_rules.version == 1 && cfg.time_rules.covered_until > now {
                    times.insert(cfg.time_rules.covered_until);
                }
            }
        }
        let atom_list: Vec<String> = atom_members.into_iter().take(4).collect();
        let base_other: Vec<(String, String)> = here_now
            .iter()
            .filter(|(id, _)| !atom_list.contains(&(*id).to_owned()))
            .map(|(id, l)| ((*id).to_owned(), (*l).to_owned()))
            .collect();
        let mut out = Vec::new();
        let layers: &[&str] = if has_layers { &["front", "cocon"] } else { &["front"] };
        for at in times {
            for &layer in layers {
                for mask in 0..(1usize << atom_list.len()) {
                    let mut here = base_other.clone();
                    for (i, id) in atom_list.iter().enumerate() {
                        if (mask >> i) & 1 != 0 {
                            here.push((id.clone(), layer.to_owned()));
                        }
                    }
                    here.sort();
                    here.dedup();
                    out.push((at, here));
                }
            }
        }
        (out, unsupported)
    }

    // Independent oracle: computes signed facts directly from resolve() + access::chat()
    // + access::audience() + BFS over present_edges + inseparable + hidden_fronts/lists.
    // Never calls preview::* or reads preview output as ground truth.
    fn independent_facts(
        cfg: &Config,
        at: i64,
        here: &[(String, String)],
        check_one_shown: bool,
    ) -> BTreeSet<OracleFact> {
        let cur = make_current_layered(here);
        let mom = Moment { at, presence: &cur, reader: None };
        let res = resolve(cfg, &mom);
        let c = res.counted.value();
        let mut out = BTreeSet::new();

        let members: Vec<String> = cfg.members.keys().cloned().collect();
        let mut dm_chats: access::Chats = BTreeMap::new();
        for m in &members {
            dm_chats.insert(
                format!("dm_{m}"),
                access::Chat {
                    id: format!("dm_{m}"),
                    kind: access::ChannelKind::MemberDm,
                    space: access::SpaceKind::Dm,
                    listed: Ok(vec![m.clone()]),
                    ..Default::default()
                },
            );
        }
        for m in &members {
            let ans = access::chat(cfg, c, &dm_chats, &format!("dm_{m}"), None);
            for k in ans.kept {
                if k != *m {
                    out.insert(OracleFact::See { from: k, to: m.clone() });
                }
            }
            for s in ans.speakers {
                if s != *m {
                    out.insert(OracleFact::Act { from: s, to: m.clone() });
                }
            }
            if let access::Readers::Only(ids) = access::audience(cfg, c, Some(std::slice::from_ref(m))) {
                for r in ids {
                    if r != *m {
                        out.insert(OracleFact::SeeMessages { from: r, to: m.clone() });
                    }
                }
            }
        }
        for (a, group) in &c.inseparable {
            for b in group {
                if a < b {
                    out.insert(OracleFact::Inseparable { a: a.clone(), b: b.clone() });
                }
            }
        }
        for (purpose, edges) in &c.present_edges {
            for target in &members {
                let mut reached = BTreeSet::new();
                let mut seen = BTreeSet::from([(target.clone(), false)]);
                let mut q = VecDeque::from([(target.clone(), false)]);
                while let Some((cur_id, used)) = q.pop_front() {
                    for e in edges {
                        if e.to.as_str() == cur_id && !(used && !e.transitive) {
                            let next_used = used || !e.transitive;
                            if seen.insert((e.from.to_string(), next_used)) {
                                reached.insert(e.from.to_string());
                                q.push_back((e.from.to_string(), next_used));
                            }
                        }
                    }
                }
                for from in reached {
                    if from != *target {
                        out.insert(OracleFact::Present { from, to: target.clone(), purpose: purpose.clone() });
                    }
                }
            }
        }
        if check_one_shown {
            let triggers: Vec<(String, String)> =
                here.iter().filter(|(id, _)| id == "g" || id == "h").cloned().collect();
            let core_members = ["a", "b", "c", "d"];
            for i in 0..core_members.len() {
                for j in (i + 1)..core_members.len() {
                    let (u, v) = (core_members[i], core_members[j]);
                    if !cfg.members.contains_key(u) || !cfg.members.contains_key(v) {
                        continue;
                    }
                    let mut pair_here = vec![(u.to_owned(), "front".into()), (v.to_owned(), "front".into())];
                    pair_here.extend(triggers.iter().cloned());
                    pair_here.sort();
                    pair_here.dedup();
                    let pcur = make_current_layered(&pair_here);
                    let pmom = Moment { at, presence: &pcur, reader: None };
                    let pres = resolve(cfg, &pmom);
                    let pc = pres.counted.value();
                    if pc.hidden_fronts.contains_key(u) || pc.hidden_fronts.contains_key(v) {
                        out.insert(OracleFact::OneShown { a: u.into(), b: v.into(), scope: "fronts" });
                    }
                    if pc.hidden_lists.contains(u) || pc.hidden_lists.contains(v) {
                        out.insert(OracleFact::OneShown { a: u.into(), b: v.into(), scope: "lists" });
                    }
                }
            }
        }
        out
    }

    // Counterfactual causing-row oracle (Astra r8 M5): a row `r` is a true causing row for
    // `(gain, fact)` at `(at, here)` iff removing `r` (and its pref bridge if stable Contains)
    // from BOTH before and after changes whether `(gain, fact)` is in `diff(at, here)`.
    // Never accepts unrelated or never-active rows merely sharing a static component.
    fn counterfactual_causing_rows(
        cfg_before: &Config,
        cfg_after: &Config,
        at: i64,
        here: &[(String, String)],
        gain: bool,
        fact: &OracleFact,
        check_one_shown: bool,
    ) -> BTreeSet<String> {
        let mut all_ids: BTreeSet<String> =
            cfg_before.relations.iter().chain(cfg_after.relations.iter()).map(|r| r.id.clone()).collect();
        for m in cfg_before.prefs.member_subsystem.keys().chain(cfg_after.prefs.member_subsystem.keys()) {
            all_ids.insert(legacy_contains_id(&cfg_before.account_id, m));
        }
        let drop_row = |cfg: &Config, id: &str| -> Config {
            let mut out = cfg.clone();
            out.relations.retain(|r| r.id != id);
            out.prefs.member_subsystem.retain(|m, _| legacy_contains_id(&cfg.account_id, m) != id);
            out
        };
        let mut causing = BTreeSet::new();
        for id in all_ids {
            let b2 = drop_row(cfg_before, &id);
            let a2 = drop_row(cfg_after, &id);
            let fb2 = independent_facts(&b2, at, here, check_one_shown);
            let fa2 = independent_facts(&a2, at, here, check_one_shown);
            let still_diff = if gain {
                fa2.contains(fact) && !fb2.contains(fact)
            } else {
                fb2.contains(fact) && !fa2.contains(fact)
            };
            if !still_diff {
                causing.insert(id);
            }
        }
        causing
    }

    #[derive(Clone, Debug)]
    struct LineCond {
        min_at: i64,
        present: Vec<String>,
        absent: Vec<String>,
    }

    impl LineCond {
        fn unconditional() -> Self {
            Self { min_at: i64::MIN, present: vec![], absent: vec![] }
        }
        fn holds(&self, at: i64, here: &[(String, String)]) -> bool {
            at >= self.min_at
                && self.present.iter().all(|id| here.iter().any(|(m, _)| m == id))
                && self.absent.iter().all(|id| !here.iter().any(|(m, _)| m == id))
        }
    }

    fn parse_date_ms(date: &str) -> i64 {
        match date {
            "1970-01-01" => 0,
            "1970-01-02" => 86_400_000,
            "1970-01-03" => 172_800_000,
            other => panic!("unexpected date in oracle: {other}"),
        }
    }

    fn parse_cond_prefix(prefix: &str) -> LineCond {
        let mut cond = LineCond::unconditional();
        let rest = if let Some(after) = prefix.strip_prefix("Starting ") {
            if let Some((date, when)) = after.split_once(", when ") {
                cond.min_at = parse_date_ms(date);
                when
            } else {
                cond.min_at = parse_date_ms(after);
                return cond;
            }
        } else if let Some(when) = prefix.strip_prefix("When ") {
            when
        } else {
            panic!("unexpected conditional prefix: {prefix}");
        };
        let mut cursor = rest;
        if let Some((names_part, tail)) =
            cursor.split_once(" are both here and ").or_else(|| cursor.split_once(" are here and "))
        {
            for n in names_part.split(" and ") {
                cond.present.push(name_to_id(n.trim()).to_owned());
            }
            cursor = tail;
        } else if let Some(names_part) =
            cursor.strip_suffix(" are both here").or_else(|| cursor.strip_suffix(" are here"))
        {
            for n in names_part.split(" and ") {
                cond.present.push(name_to_id(n.trim()).to_owned());
            }
            return cond;
        }
        for clause in cursor.split(" and ") {
            let clause = clause.trim();
            if let Some(n) = clause.strip_suffix(" is here") {
                cond.present.push(name_to_id(n.trim()).to_owned());
            } else if let Some(n) = clause.strip_suffix(" is away") {
                cond.absent.push(name_to_id(n.trim()).to_owned());
            } else {
                panic!("unparsed condition clause '{clause}' in '{prefix}'");
            }
        }
        cond
    }

    fn body_matches_fact(bucket: &str, body: &str, gain: bool, fact: &OracleFact) -> bool {
        let expected_bucket = match fact {
            OracleFact::OneShown { .. } => "display",
            OracleFact::Inseparable { .. } => {
                if gain {
                    "losses"
                } else {
                    "gains"
                }
            }
            _ => {
                if gain {
                    "gains"
                } else {
                    "losses"
                }
            }
        };
        if bucket != "conditional" && bucket != expected_bucket {
            return false;
        }
        match fact {
            OracleFact::See { from, to } => {
                let (a, b) = (member_name(from), member_name(to));
                let will = if gain { "will" } else { "will no longer" };
                body.contains(&format!("{a} {will} see {b}'s private chats"))
            }
            OracleFact::Act { from, to } => {
                let (a, b) = (member_name(from), member_name(to));
                let generic =
                    format!("{a} {} speak in private chats kept to {b}.", if gain { "can" } else { "can no longer" });
                let named_prefix = format!("{a} {} be able to speak in ", if gain { "will" } else { "will no longer" });
                body == generic || (body.starts_with(&named_prefix) && to == "b" && body.contains("(B)"))
            }
            OracleFact::SeeMessages { from, to } => {
                let (a, b) = (member_name(from), member_name(to));
                body.contains(&format!(
                    "{a} {} read messages kept to {b}.",
                    if gain { "will" } else { "will no longer" }
                ))
            }
            OracleFact::Inseparable { a, b } => {
                let (na, nb) = (member_name(a), member_name(b));
                let will = if gain { "will" } else { "will no longer" };
                body.starts_with(&format!("{na} and {nb} {will} both be excluded"))
                    || body.starts_with(&format!("{nb} and {na} {will} both be excluded"))
            }
            OracleFact::Present { from, to, purpose } => {
                let (a, b) = (member_name(from), member_name(to));
                let will = if gain { "will" } else { "will no longer" };
                let start = format!("When {b} counts for ");
                let end = format!(", {a} {will} count too.");
                body.starts_with(&start) && body.contains(purpose_label(purpose)) && body.ends_with(&end)
            }
            OracleFact::OneShown { a, b, scope } => {
                let (na, nb) = (member_name(a), member_name(b));
                let scope_phrase = match *scope {
                    "fronts" => "on your front card",
                    "lists" => "in your member lists",
                    _ => "to friends",
                };
                let (p1, p2) = if gain {
                    (format!("Only one of {na} and {nb} will show"), format!("Only one of {nb} and {na} will show"))
                } else {
                    (
                        format!("{na} and {nb} will be able to show together"),
                        format!("{nb} and {na} will be able to show together"),
                    )
                };
                (body.starts_with(&p1) || body.starts_with(&p2)) && body.contains(scope_phrase)
            }
        }
    }

    fn parsed_lines(p: &Value) -> Vec<(&'static str, LineCond, String)> {
        let mut out = Vec::new();
        for bucket in ["gains", "losses", "display"] {
            for l in p[bucket].as_array().into_iter().flatten().filter_map(Value::as_str) {
                out.push((bucket, LineCond::unconditional(), l.to_owned()));
            }
        }
        for l in p["conditional"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let (prefix, body) = l.split_once(": ").unwrap_or_else(|| panic!("missing ': ' in conditional line: {l}"));
            out.push(("conditional", parse_cond_prefix(prefix), body.to_owned()));
        }
        out
    }

    fn verify_preview_against_oracle(
        cfg_before: &Config,
        cfg_after: &Config,
        p: &Value,
        assignments: &[(i64, Vec<(String, String)>)],
        gate_or_cap_expected: bool,
        check_one_shown: bool,
    ) -> Result<(bool, bool), String> {
        let incomplete: BTreeSet<&str> = p["incomplete"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        if incomplete.is_empty() != p["incomplete_warning"].is_null() {
            return Err(format!("incomplete/warning mismatch: {p}"));
        }
        let lines = parsed_lines(p);
        let mut diffs_per_assignment: Vec<BTreeSet<(bool, OracleFact)>> = Vec::with_capacity(assignments.len());
        let mut any_change = false;

        for (at, here) in assignments {
            let fb = independent_facts(cfg_before, *at, here, check_one_shown);
            let fa = independent_facts(cfg_after, *at, here, check_one_shown);
            let diff: BTreeSet<(bool, OracleFact)> = fb
                .difference(&fa)
                .map(|f| (false, f.clone()))
                .chain(fa.difference(&fb).map(|f| (true, f.clone())))
                .collect();
            if !diff.is_empty() {
                any_change = true;
            }
            for (gain, fact) in &diff {
                if fact.is_access() && !p["no_access_change"].is_null() {
                    return Err(format!("false no_access_change on ({gain}, {fact:?}) at t={at} here={here:?}: {p}"));
                }
                let covered_here = lines
                    .iter()
                    .any(|(bucket, cond, body)| cond.holds(*at, here) && body_matches_fact(bucket, body, *gain, fact));
                if !covered_here {
                    if incomplete.is_empty() {
                        return Err(format!(
                            "missing rendered line true at t={at} here={here:?} and no warning for ({gain}, {fact:?}): {p}"
                        ));
                    }
                    if !gate_or_cap_expected {
                        let causing =
                            counterfactual_causing_rows(cfg_before, cfg_after, *at, here, *gain, fact, check_one_shown);
                        if !causing.is_empty() && !causing.iter().any(|id| incomplete.contains(id.as_str())) {
                            return Err(format!(
                                "warning incomplete={incomplete:?} does not name any true causing row ({causing:?}) for uncovered ({gain}, {fact:?}) at t={at} here={here:?}: {p}"
                            ));
                        }
                    }
                }
            }
            diffs_per_assignment.push(diff);
        }

        // Soundness check: every rendered line's stated condition must only hold in assignments
        // where a matching fact actually changes (catches dropped/weakened conditions).
        for (bucket, cond, body) in &lines {
            for ((at, here), diff) in assignments.iter().zip(&diffs_per_assignment) {
                if cond.holds(*at, here) {
                    let backed = diff.iter().any(|(gain, fact)| body_matches_fact(bucket, body, *gain, fact));
                    if !backed {
                        return Err(format!(
                            "unsound line in {bucket} ('{body}', cond={cond:?}) claims change at t={at} here={here:?} where no matching fact changed (diff={diff:?}): {p}"
                        ));
                    }
                }
            }
        }

        Ok((any_change, !incomplete.is_empty()))
    }

    // Negative control 1: drop ONE transitive line (a->c) while keeping neighbors (a->b, b->c).
    {
        let cfg_val = json!({
            "config": {
                "account_id": "us",
                "members": {"a":{"id":"a"},"b":{"id":"b"},"c":{"id":"c"}},
                "types": {"t": {"id":"t","directional":true,"transitive":true}},
                "relations": [
                    {"id":"ab","type_id":"t","ends":[{"role":"from","kind":"member","id":"a"},{"role":"to","kind":"member","id":"b"}]},
                    {"id":"bc","type_id":"t","ends":[{"role":"from","kind":"member","id":"b"},{"role":"to","kind":"member","id":"c"}]}
                ]
            }
        });
        let after_ty = json!({"id":"t","directional":true,"transitive":true,"effects":{"see":"forward"}});
        let moment_val = json!({"at":0,"names":{"a":"Ember","b":"Kai","c":"Sol"}});
        let mut p: Value = serde_json::from_str(
            &api::identity_preview_type(&cfg_val.to_string(), &moment_val.to_string(), &after_ty.to_string()).unwrap(),
        )
        .unwrap();
        let cfg_before: Config = serde_json::from_value(cfg_val["config"].clone()).unwrap();
        let mut cfg_after = cfg_before.clone();
        cfg_after.types.insert("t".into(), serde_json::from_value(after_ty).unwrap());
        let (assignments, gate) = independent_assignments(&cfg_before, &cfg_after, 0, &[]);
        verify_preview_against_oracle(&cfg_before, &cfg_after, &p, &assignments, gate, false)
            .expect("unmodified transitive preview should pass oracle");
        let gains = p["gains"].as_array_mut().unwrap();
        let before_len = gains.len();
        gains.retain(|line| !line.as_str().unwrap().contains("Ember will see Sol's private chats"));
        assert_eq!(gains.len() + 1, before_len, "expected transitive Ember->Sol line");
        let err = verify_preview_against_oracle(&cfg_before, &cfg_after, &p, &assignments, gate, false)
            .expect_err("negative control 1 MUST catch dropped transitive line while neighbors remain");
        assert!(err.contains("See { from: \"a\", to: \"c\" }"), "unexpected error: {err}");
    }

    // Negative control 2: drop a conditional line's condition (unconditional or true only now).
    {
        let cfg_val = json!({
            "config": {
                "account_id": "us",
                "members": {"a":{"id":"a"},"b":{"id":"b"},"g":{"id":"g"}},
                "types": {"t": {"id":"t","directional":true}},
                "relations": [{
                    "id":"ab","type_id":"t",
                    "ends":[{"role":"from","kind":"member","id":"a"},{"role":"to","kind":"member","id":"b"}],
                    "condition":{"present":{"who":{"member":"g"}}}
                }]
            }
        });
        let after_ty = json!({"id":"t","directional":true,"effects":{"see":"forward"}});
        let moment_val = json!({"at":0,"names":{"a":"Ember","b":"Kai","g":"Gil"}});
        let p_orig: Value = serde_json::from_str(
            &api::identity_preview_type(&cfg_val.to_string(), &moment_val.to_string(), &after_ty.to_string()).unwrap(),
        )
        .unwrap();
        let cfg_before: Config = serde_json::from_value(cfg_val["config"].clone()).unwrap();
        let mut cfg_after = cfg_before.clone();
        cfg_after.types.insert("t".into(), serde_json::from_value(after_ty).unwrap());
        let (assignments, gate) = independent_assignments(&cfg_before, &cfg_after, 0, &[]);
        verify_preview_against_oracle(&cfg_before, &cfg_after, &p_orig, &assignments, gate, false)
            .expect("unmodified conditional preview should pass oracle");

        let mut p_uncond = p_orig.clone();
        p_uncond["conditional"] = json!([]);
        p_uncond["gains"] = json!(["While Ember is here, Ember will see Kai's private chats."]);
        let err = verify_preview_against_oracle(&cfg_before, &cfg_after, &p_uncond, &assignments, gate, false)
            .expect_err("negative control 2a MUST catch conditional line rendered as unconditional");
        assert!(err.contains("unsound line"), "unexpected error: {err}");

        let mut p_wrong_cond = p_orig.clone();
        p_wrong_cond["conditional"] = json!(["When Gil is away: Ember will see Kai's private chats."]);
        let err = verify_preview_against_oracle(&cfg_before, &cfg_after, &p_wrong_cond, &assignments, gate, false)
            .expect_err("negative control 2b MUST catch condition true only now");
        assert!(err.contains("missing rendered line true at"), "unexpected error: {err}");
    }

    // Negative control 3 (Astra r8 M5): warn ONLY on an unrelated never-active leaf while
    // dropping a timed a-b grant. The counterfactual causing-row oracle MUST reject this.
    {
        let cfg_val = json!({
            "config": {
                "account_id": "us",
                "members": {"a":{"id":"a"},"b":{"id":"b"},"h":{"id":"h"},"g":{"id":"g"}},
                "types": {
                    "t": {"id":"t","directional":true},
                    "u": {"id":"u","directional":true,"effects":{"see":"forward"}}
                },
                "relations": [
                    {"id":"r_ab","type_id":"t","ends":[{"role":"from","kind":"member","id":"a"},{"role":"to","kind":"member","id":"b"}],"until_at":86400000},
                    {"id":"leaf_ah","type_id":"u","ends":[{"role":"from","kind":"member","id":"a"},{"role":"to","kind":"member","id":"h"}],"condition":{"all":[{"present":{"who":{"member":"g"}}},{"not":{"present":{"who":{"member":"g"}}}}]}}
                ]
            }
        });
        let after_ty = json!({"id":"t","directional":true,"effects":{"see":"forward"}});
        let moment_val = json!({"at":0,"names":{"a":"Ember","b":"Kai","h":"Hal","g":"Gil"}});
        let mut p: Value = serde_json::from_str(
            &api::identity_preview_type(&cfg_val.to_string(), &moment_val.to_string(), &after_ty.to_string()).unwrap(),
        )
        .unwrap();
        let cfg_before: Config = serde_json::from_value(cfg_val["config"].clone()).unwrap();
        let mut cfg_after = cfg_before.clone();
        cfg_after.types.insert("t".into(), serde_json::from_value(after_ty).unwrap());
        let (assignments, gate) = independent_assignments(&cfg_before, &cfg_after, 0, &[]);
        verify_preview_against_oracle(&cfg_before, &cfg_after, &p, &assignments, gate, false)
            .expect("real preview (warning on r_ab) should pass oracle");
        // Substitute the never-active leaf_ah in place of r_ab.
        p["incomplete"] = json!(["leaf_ah"]);
        let err = verify_preview_against_oracle(&cfg_before, &cfg_after, &p, &assignments, gate, false)
            .expect_err("negative control 3 MUST reject warning naming only unrelated never-active leaf");
        assert!(err.contains("does not name any true causing row"), "unexpected error: {err}");
    }

    // Negative control 4 (Round 9 Item 5): missing atom in enumeration (drop atom `g` from a
    // 2-atom config so `mask` is pinned either always-on or always-off). Oracle MUST catch both.
    {
        let cfg_val = json!({
            "config": {
                "account_id": "us",
                "members": {"a":{"id":"a"},"b":{"id":"b"},"c":{"id":"c"},"g":{"id":"g"},"h":{"id":"h"}},
                "types": {
                    "t": {"id":"t","is_symmetric":true},
                    "u": {"id":"u","is_symmetric":true,"effects":{"inseparable":true}}
                },
                "relations": [
                    {"id":"ab","type_id":"t","ends":[{"role":"peer","kind":"member","id":"a"},{"role":"peer","kind":"member","id":"b"}]},
                    {"id":"bc","type_id":"u","ends":[{"role":"peer","kind":"member","id":"b"},{"role":"peer","kind":"member","id":"c"}],"condition":{"present":{"who":{"member":"h"}}}},
                    {"id":"mask","type_id":"u","ends":[{"role":"peer","kind":"member","id":"a"},{"role":"peer","kind":"member","id":"b"}],"condition":{"present":{"who":{"member":"g"}}}}
                ]
            }
        });
        let after_ty = json!({"id":"t","is_symmetric":true,"effects":{"inseparable":true}});
        let moment_val = json!({"at":0,"names":{"a":"Ember","b":"Kai","c":"Sol","g":"Gil","h":"Hal"}});
        let p_real: Value = serde_json::from_str(
            &api::identity_preview_type(&cfg_val.to_string(), &moment_val.to_string(), &after_ty.to_string()).unwrap(),
        )
        .unwrap();
        let cfg_before: Config = serde_json::from_value(cfg_val["config"].clone()).unwrap();
        let mut cfg_after = cfg_before.clone();
        cfg_after.types.insert("t".into(), serde_json::from_value(after_ty).unwrap());
        let (assignments, gate) = independent_assignments(&cfg_before, &cfg_after, 0, &[]);
        verify_preview_against_oracle(&cfg_before, &cfg_after, &p_real, &assignments, gate, false)
            .expect("full 2-atom preview should pass oracle");

        // 4a: atom `g` dropped while pinned on -> silent loss when g is away.
        let mut p_dropped_on = p_real.clone();
        p_dropped_on["conditional"] = json!([]);
        let err = verify_preview_against_oracle(&cfg_before, &cfg_after, &p_dropped_on, &assignments, gate, false)
            .expect_err("negative control 4a MUST catch missing atom pinned on (silent loss)");
        assert!(err.contains("missing rendered line true at"), "unexpected error: {err}");

        // 4b: atom `g` dropped while pinned off -> claims unconditional Ember+Kai / When Hal is here Ember+Sol
        // even when Gil IS here (where mask hides the change).
        let mut p_dropped_off = p_real.clone();
        p_dropped_off["losses"] = json!(["Ember and Kai will both be excluded from chats where either is excluded."]);
        p_dropped_off["conditional"] =
            json!(["When Hal is here: Ember and Sol will both be excluded from chats where either is excluded."]);
        let err = verify_preview_against_oracle(&cfg_before, &cfg_after, &p_dropped_off, &assignments, gate, false)
            .expect_err("negative control 4b MUST catch missing atom pinned off (unsound line when g present)");
        assert!(err.contains("unsound line"), "unexpected error: {err}");
    }

    // Regression: mixed unconditional + conditional Present purposes must not drop the conditional one.
    let mut r_uncond = row("u");
    r_uncond["effects"] = json!({"present":{"mentions":"inherit","reading":"off"}});
    let mut r_cond = row("k");
    r_cond["condition"] = json!({"present":{"who":{"member":"c"}}});
    let p = run(
        json!([r_uncond, r_cond]),
        json!({"id":"t","directional":true,"effects":{"present":{"mentions":"forward","reading":"forward"}}}),
    );
    assert!(p["gains"].to_string().contains("When Kai counts for @front, Ember will count too."), "{p}");
    assert!(
        p["conditional"].to_string().contains("When Sol is here: When Kai counts for reads, Ember will count too."),
        "{p}"
    );

    // Deterministic xorshift64 over small & medium randomised graphs covering:
    // - supported shapes (2-5 rows, 3-5 members, exclusive t & u, since_at/until_at, duplicates, pref bridges)
    // - gated unsupported shapes (layers, groups, time windows, future/expiring remaps, mid-day since_at, larger row counts)
    let mut state: u64 = 0x5EED_D545_9999_CAFE;
    let mut next = || -> usize {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as usize
    };
    let members_pool = ["a", "b", "c", "d"];
    let cond_choices = [
        None,
        Some(json!({"present":{"who":{"member":"g"}}})),
        Some(json!({"present":{"who":{"member":"h"}}})),
        Some(json!({"not":{"present":{"who":{"member":"g"}}}})),
        Some(json!({"not":{"present":{"who":{"member":"h"}}}})),
        Some(json!({"any":[{"present":{"who":{"member":"g"}}},{"present":{"who":{"member":"h"}}}]})),
        Some(json!({"all":[{"present":{"who":{"member":"g"}}},{"present":{"who":{"member":"h"}}}]})),
    ];
    let present_choices: [&[(&str, &str)]; 6] = [
        &[],
        &[("c", "front")],
        &[("g", "front")],
        &[("a", "front")],
        &[("g", "front"), ("h", "front")],
        &[("a", "front"), ("h", "aux")],
    ];
    let effects_choices = [
        json!({}),
        json!({"see":"forward"}),
        json!({"see":"both","act":"forward"}),
        json!({"inseparable":true}),
        json!({"present":{"mentions":"forward","reading":"forward"}}),
        json!({"one_shown":{"scopes":["fronts","lists"]}}),
    ];
    let utc_rules = json!({"version":1,"tz":"Etc/UTC","transitions":[[0,0]],"covered_until":864000000});
    let contains_ty_id = contains_type_id("us");
    let stable_a = legacy_contains_id("us", "a");
    let stable_c = legacy_contains_id("us", "c");

    let mut exact_verified = 0usize;
    let mut gated_verified = 0usize;
    let mut warned_count = 0usize;
    let mut pure_supported_warned = 0usize;

    for case_idx in 0..160 {
        let use_contains_pref = case_idx % 6 == 0;
        let inject_unsupported = !use_contains_pref && case_idx % 5 == 4; // 32 unsupported/gate cases
        let directional = use_contains_pref || next().is_multiple_of(2);
        let transitive = use_contains_pref || next().is_multiple_of(2);
        let reciprocal = !use_contains_pref && directional && next().is_multiple_of(5);
        let exclusive = if !use_contains_pref && next().is_multiple_of(3) { json!(true) } else { json!(false) };
        let u_exclusive = next().is_multiple_of(2);
        let before_eff = effects_choices[next() % effects_choices.len()].clone();
        let after_eff = effects_choices[next() % effects_choices.len()].clone();
        let target_ty = if use_contains_pref { contains_ty_id.as_str() } else { "t" };
        let mut t_before = json!({
            "id": target_ty,
            "directional": directional,
            "is_symmetric": !directional,
            "transitive": transitive,
            "reciprocal": reciprocal,
            "exclusive": exclusive,
            "effects": before_eff,
        });
        let mut t_after = t_before.clone();
        t_after["effects"] = after_eff;
        if !directional {
            for ty in [&mut t_before, &mut t_after] {
                if let Some(obj) = ty["effects"].as_object_mut() {
                    for k in ["see", "act"] {
                        if obj.get(k) == Some(&json!("forward")) {
                            obj.insert(k.into(), json!("both"));
                        }
                    }
                    if let Some(p) = obj.get_mut("present").and_then(Value::as_object_mut) {
                        for v in p.values_mut() {
                            if *v == json!("forward") {
                                *v = json!("both");
                            }
                        }
                    }
                }
            }
        }
        let mut relations = Vec::new();
        let mut prefs = json!({"chat_exclude": {"X": ["c"]}});
        let mut groups = json!({"grp": {"id": "grp", "kind": "subsystem", "members": ["g", "h"]}});
        let mut lineage = json!({"remaps": []});
        let include_tz = next() % 4 != 0;
        let mut has_time_boundary = false;

        if use_contains_pref {
            groups["sub"] = json!({"id": "sub", "kind": "subsystem", "members": ["b"]});
            prefs["member_subsystem"] = json!({"a": ["sub", "000000000002-0000-00000001"]});
            let cond = &cond_choices[next() % cond_choices.len()];
            let future = next().is_multiple_of(5);
            let until = !future && next().is_multiple_of(5);
            let tombstoned = next().is_multiple_of(2);
            let mut bridge = json!({
                "id": stable_a,
                "type_id": contains_ty_id,
                "deleted": tombstoned,
                "ends": [{"role":"from","kind":"member","id":"a"},{"role":"to","kind":"group","id":"sub"}],
            });
            if let Some(c) = cond {
                bridge["condition"] = c.clone();
            }
            if future {
                bridge["since_at"] = json!(86_400_000);
                has_time_boundary = true;
            }
            if until {
                bridge["until_at"] = json!(86_400_000);
                has_time_boundary = true;
            }
            relations.push(bridge);
            if next().is_multiple_of(2) {
                prefs["member_subsystem"]["c"] = json!(["sub", "000000000002-0000-00000001"]);
            } else {
                let mut rc = json!({
                    "id": stable_c,
                    "type_id": contains_ty_id,
                    "ends": [{"role":"from","kind":"member","id":"c"},{"role":"to","kind":"group","id":"sub"}],
                });
                if let Some(c) = &cond_choices[1 + (next() % 4)] {
                    rc["condition"] = c.clone();
                }
                relations.push(rc);
            }
        } else {
            let n_rows = if inject_unsupported && (case_idx / 5) % 5 == 4 { 10 } else { 2 + (next() % 2) };
            for i in 0..n_rows {
                let u = members_pool[next() % members_pool.len()];
                let mut v = members_pool[next() % members_pool.len()];
                if v == u {
                    v = members_pool[(next() % 3 + 1) % members_pool.len()];
                    if v == u {
                        v = if u == "a" { "b" } else { "a" };
                    }
                }
                let roles = if directional { ("from", "to") } else { ("peer", "peer") };
                let mut r = json!({
                    "id": format!("r{i}"),
                    "type_id": target_ty,
                    "ends": [{"role": roles.0, "kind": "member", "id": u}, {"role": roles.1, "kind": "member", "id": v}],
                });
                let cond = &cond_choices[next() % cond_choices.len()];
                if let Some(c) = cond {
                    r["condition"] = c.clone();
                }
                match next() % 12 {
                    0 => {
                        r["since_at"] = json!(86_400_000);
                        has_time_boundary = true;
                    }
                    1 => {
                        r["until_at"] = json!(86_400_000);
                        has_time_boundary = true;
                    }
                    2 if !include_tz => {
                        r["since_at"] = json!(129_600_000);
                        has_time_boundary = true;
                    }
                    _ => {}
                }
                match next() % 6 {
                    0 => {
                        r["effects"] = json!({"see": null});
                    }
                    1 => {
                        r["effects"] = json!({"see": "off"});
                    }
                    _ => {}
                }
                relations.push(r);
            }
        }

        // Inject unsupported constructs (layers, groups, time windows, remaps) on designated cases.
        if inject_unsupported {
            match (case_idx / 5) % 5 {
                0 => {
                    // Explicit layer condition (Opus H1 shape).
                    relations[0]["condition"] = json!({"present":{"who":{"member":"h"},"layers":["cocon"]}});
                }
                1 => {
                    // Group condition.
                    relations[0]["condition"] = json!({"present":{"who":{"group":"grp"}}});
                }
                2 => {
                    // Recurring time window / negated all-day time window (Astra H3 shape).
                    relations[0]["condition"] = if next().is_multiple_of(2) {
                        json!({"not":{"time":{"from":"00:00","to":"00:00","zone":"system"}}})
                    } else {
                        json!({"time":{"from":"10:00","to":"11:00","zone":"system"}})
                    };
                }
                3 => {
                    // Future or expiring remap (Opus H2/H3, Astra H1/H2 shapes).
                    lineage["remaps"] = match next() % 3 {
                        0 => {
                            json!([{"id":"m1","effective_at":86_400_000,"scope":"partial","entries":[{"id":"e1","from":["h"],"to":["g"],"mode":"replaced"}]}])
                        }
                        1 => {
                            json!([{"id":"m1","effective_at":0,"until_at":86_400_000,"scope":"partial","entries":[{"id":"e1","from":["a"],"to":["b"],"mode":"replaced"}]}])
                        }
                        _ => {
                            json!([{"id":"m1","effective_at":86_400_000,"until_at":172_800_000,"scope":"partial","entries":[{"id":"e1","from":["c"],"to":["d"],"mode":"replaced"}]}])
                        }
                    };
                }
                _ => {} // Larger row count (10 rows, already added above).
            }
        }

        let n_other = next() % 3;
        for oi in 0..n_other {
            let (ou, ov) = match (oi, next() % 3) {
                (0, 0) => ("a", "b"),
                (0, 1) => ("b", "d"),
                (_, 2) => ("b", "c"),
                _ => ("c", "a"),
            };
            let mut other_row = json!({
                "id": format!("other_u{oi}"),
                "type_id": "u",
                "ends": [{"role":"peer","kind":"member","id":ou},{"role":"peer","kind":"member","id":ov}],
                "condition": cond_choices[1 + (next() % 4)].clone().unwrap(),
            });
            if next().is_multiple_of(8) {
                other_row["until_at"] = json!(86_400_000);
                has_time_boundary = true;
            }
            relations.push(other_row);
        }
        let here = present_choices[next() % present_choices.len()];
        let own: Vec<Value> =
            here.iter().map(|(id, l)| json!({"subject_type":"member","subject_id":id,"layer_id":l})).collect();
        let mut types = serde_json::Map::new();
        types.insert(target_ty.into(), t_before);
        types.insert(
            "u".into(),
            json!({"id":"u","is_symmetric":true,"exclusive":u_exclusive,"effects":{"inseparable":true,"see":"both"}}),
        );
        let mut cfg_inner = json!({
            "account_id": "us",
            "members": {"a":{"id":"a"},"b":{"id":"b"},"c":{"id":"c"},"d":{"id":"d"},"g":{"id":"g"},"h":{"id":"h"}},
            "groups": groups,
            "types": types,
            "relations": relations,
            "lineage": lineage,
            "prefs": prefs,
        });
        if include_tz {
            cfg_inner["time_rules"] = utc_rules.clone();
        }
        let cfg_val = json!({"config": cfg_inner});
        let moment_val = json!({
            "at": 0,
            "names": {"a":"Ember","b":"Kai","c":"Sol","d":"Dee","g":"Gil","h":"Hal","d_b":"B","X":"X"},
            "presence": {
                "layers": {},
                "fronts": {
                    "us": {"id":"us","name":"Body","own":own,"authorship_layers":null,"notification_layers":null}
                }
            },
            "chats": {
                "d_b": {"id":"d_b","kind":"member_dm","space":"dm","listed":["b"]},
                "X": {"id":"X","space":"shared"}
            }
        });
        let p: Value = serde_json::from_str(
            &api::identity_preview_type(&cfg_val.to_string(), &moment_val.to_string(), &t_after.to_string()).unwrap(),
        )
        .unwrap();
        assert_eq!(p["blocking_rows"], json!([]), "case {case_idx}: {p}");

        let cfg_before: Config = serde_json::from_value(cfg_val["config"].clone()).unwrap();
        let mut cfg_after = cfg_before.clone();
        cfg_after.types.insert(target_ty.into(), serde_json::from_value(t_after.clone()).unwrap());
        let check_one_shown =
            t_after["effects"].get("one_shown").is_some() || cfg_before.types[target_ty].effects.one_shown.is_some();
        let (assignments, unsupported) = independent_assignments(&cfg_before, &cfg_after, 0, here);
        match verify_preview_against_oracle(&cfg_before, &cfg_after, &p, &assignments, unsupported, check_one_shown) {
            Ok((changed, warned)) => {
                if unsupported {
                    assert!(warned, "unsupported case {case_idx} did not warn: {p}");
                    gated_verified += 1;
                } else {
                    if changed && !warned {
                        exact_verified += 1;
                    }
                    if warned {
                        warned_count += 1;
                        if !has_time_boundary {
                            pure_supported_warned += 1;
                        }
                    }
                }
            }
            Err(err) => {
                panic!(
                    "type case {case_idx} (pref={use_contains_pref}, unsup={unsupported}): {err}\ncfg={cfg_val}\nchange={t_after}"
                );
            }
        }
    }

    // 60 randomized Change::Relation edits.
    for case_idx in 0..60 {
        let use_contains_pref = case_idx % 4 == 0;
        let base_eff = if use_contains_pref {
            json!({"see": "forward"})
        } else {
            effects_choices[1 + (next() % (effects_choices.len() - 1))].clone()
        };
        let target_ty = if use_contains_pref { contains_ty_id.as_str() } else { "t" };
        let row_id_str = if use_contains_pref { stable_a.as_str() } else { "r0" };
        let make_row =
            |cond: Option<Value>, since: Option<i64>, until: Option<i64>, deleted: bool, eff: Option<Value>| {
                let ends = if use_contains_pref {
                    json!([{"role":"from","kind":"member","id":"a"},{"role":"to","kind":"group","id":"sub"}])
                } else {
                    json!([{"role":"from","kind":"member","id":"a"},{"role":"to","kind":"member","id":"b"}])
                };
                let mut r = json!({"id": row_id_str, "type_id": target_ty, "deleted": deleted, "ends": ends});
                if let Some(c) = cond {
                    r["condition"] = c;
                }
                if let Some(s) = since {
                    r["since_at"] = json!(s);
                }
                if let Some(u) = until {
                    r["until_at"] = json!(u);
                }
                if let Some(e) = eff {
                    r["effects"] = e;
                }
                r
            };
        let old_cond = cond_choices[next() % cond_choices.len()].clone();
        let new_cond = cond_choices[next() % cond_choices.len()].clone();
        let old_since = next().is_multiple_of(5).then_some(86_400_000);
        let new_since = next().is_multiple_of(5).then_some(86_400_000);
        let old_until = (old_since.is_none() && next().is_multiple_of(6)).then_some(86_400_000);
        let new_until = (new_since.is_none() && next().is_multiple_of(6)).then_some(86_400_000);
        let mut has_time_boundary =
            old_since.is_some() || new_since.is_some() || old_until.is_some() || new_until.is_some();
        let old_deleted = use_contains_pref && next().is_multiple_of(2);
        let new_deleted = if use_contains_pref { old_deleted } else { next().is_multiple_of(5) };
        let new_eff = match next() % 4 {
            0 => Some(json!({"see": "off"})),
            1 => Some(json!({"see": null})),
            _ => None,
        };
        let r_old = make_row(old_cond, old_since, old_until, old_deleted, None);
        let r_new = make_row(new_cond, new_since, new_until, new_deleted, new_eff);
        let mut relations = vec![r_old];
        let u_exclusive = next().is_multiple_of(2);
        let n_other = 1 + (next() % 2);
        for oi in 0..n_other {
            let (ou, ov) = if oi == 0 { ("a", "b") } else { ("b", "c") };
            let mut ro = json!({
                "id": format!("other{oi}"),
                "type_id": "u",
                "ends": [{"role":"peer","kind":"member","id":ou},{"role":"peer","kind":"member","id":ov}],
                "condition": cond_choices[1 + (next() % 4)].clone().unwrap(),
            });
            if next().is_multiple_of(7) {
                ro["until_at"] = json!(86_400_000);
                has_time_boundary = true;
            }
            relations.push(ro);
        }
        let here = present_choices[next() % present_choices.len()];
        let own: Vec<Value> =
            here.iter().map(|(id, l)| json!({"subject_type":"member","subject_id":id,"layer_id":l})).collect();
        let mut prefs = json!({"chat_exclude": {"X": ["c"]}});
        let mut groups = json!({});
        if use_contains_pref {
            groups = json!({"sub": {"id": "sub", "kind": "subsystem", "members": ["b"]}});
            prefs["member_subsystem"] = json!({"a": ["sub", "000000000002-0000-00000001"]});
        }
        let mut types = serde_json::Map::new();
        types.insert(target_ty.into(), json!({"id":target_ty,"directional":true,"transitive":true,"effects":base_eff}));
        types.insert(
            "u".into(),
            json!({"id":"u","is_symmetric":true,"exclusive":u_exclusive,"priority":30,"effects":{"see":"both","inseparable":true}}),
        );
        let cfg_val = json!({
            "config": {
                "account_id": "us",
                "members": {"a":{"id":"a"},"b":{"id":"b"},"c":{"id":"c"},"d":{"id":"d"},"g":{"id":"g"},"h":{"id":"h"}},
                "groups": groups,
                "types": types,
                "relations": relations,
                "time_rules": utc_rules,
                "prefs": prefs,
            }
        });
        let moment_val = json!({
            "at": 0,
            "names": {"a":"Ember","b":"Kai","c":"Sol","d":"Dee","g":"Gil","h":"Hal","d_b":"B","X":"X"},
            "presence": {
                "layers": {},
                "fronts": {
                    "us": {"id":"us","name":"Body","own":own,"authorship_layers":null,"notification_layers":null}
                }
            },
            "chats": {
                "d_b": {"id":"d_b","kind":"member_dm","space":"dm","listed":["b"]},
                "X": {"id":"X","space":"shared"}
            }
        });
        let p: Value = serde_json::from_str(
            &api::identity_preview_relation(&cfg_val.to_string(), &moment_val.to_string(), &r_new.to_string()).unwrap(),
        )
        .unwrap();
        assert_eq!(p["blocking_rows"], json!([]), "rel case {case_idx}: {p}");

        let cfg_before: Config = serde_json::from_value(cfg_val["config"].clone()).unwrap();
        let mut cfg_after = cfg_before.clone();
        cfg_after.relations.retain(|r| r.id != row_id_str);
        cfg_after.relations.push(serde_json::from_value(r_new.clone()).unwrap());
        let check_one_shown = base_eff.get("one_shown").is_some();
        let (assignments, unsupported) = independent_assignments(&cfg_before, &cfg_after, 0, here);
        match verify_preview_against_oracle(&cfg_before, &cfg_after, &p, &assignments, unsupported, check_one_shown) {
            Ok((changed, warned)) => {
                if changed && !warned {
                    exact_verified += 1;
                }
                if warned {
                    warned_count += 1;
                    if !has_time_boundary {
                        pure_supported_warned += 1;
                    }
                }
            }
            Err(err) => {
                panic!("rel case {case_idx} (pref={use_contains_pref}): {err}\ncfg={cfg_val}\nchange={r_new}");
            }
        }
    }

    eprintln!(
        "property oracle: exact_verified={exact_verified}, gated_verified={gated_verified}, warned={warned_count}, pure_supported_warned={pure_supported_warned}"
    );
    assert!(exact_verified >= 100, "too few exact fact-by-fact verified cases: {exact_verified}");
    assert!(gated_verified >= 20, "too few gated unsupported cases verified: {gated_verified}");
    assert_eq!(
        pure_supported_warned, 0,
        "unexpected warning on {pure_supported_warned} supported cases without time boundaries"
    );
}
