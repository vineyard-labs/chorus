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
    let mut members = json!({"a":{"id":"a"},"b":{"id":"b"}});
    let mut rows = vec![];
    for i in 0..100 {
        let mut r = row(&format!("r{i}"));
        let mut any = vec![];
        // Each adjacent pair has identical witnesses. Distinct pairs use disjoint triggers.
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
    let cfg=json!({"config":{"account_id":"us","members":members,"types":{"t":{"id":"t","directional":true}},"relations":rows}}).to_string();
    let start = std::time::Instant::now();
    let output = api::identity_preview_type(&cfg, &moment.to_string(), &change().to_string()).unwrap();
    eprintln!("100 conditional rows, 20 chats: {:?}", start.elapsed());
    let p: Value = serde_json::from_str(&output).unwrap();
    // Sixteen witnesses plus their disabled counterparts exhaust the cap.
    // The identical sibling supplies the same grant even without the first row,
    // so no row claims it alone and each witness reports it under its own summary.
    assert_eq!(p["scenarios"].as_array().unwrap().len(), 16);
    let lines = p["conditional"].as_array().unwrap();
    assert_eq!(lines.len(), 32, "{p}");
    assert!(lines.contains(&json!("When m15 is here: a will see b's private chats (20 chats: d0, d1, +18 more).")));
    assert!(lines.contains(&json!("When m0 is here: b will see a's private chats.")));
    assert_eq!(p["incomplete"].as_array().unwrap().len(), 99);
    assert_eq!(p["impossible_conditions"], json!([]));
    assert_eq!(p["no_access_change"], Value::Null);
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
    let cfg=json!({"config":{"account_id":"us","members":members,"types":{"t":{"id":"t","directional":true}},"relations":rows}}).to_string();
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
    let p = run(json!([r]), change());
    assert_eq!(p["future"], json!(["r"]));
    assert!(p["conditional"].to_string().contains("Starting 1970-01-02: Ember will see Kai's private chats"));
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
    for (condition, phrase) in [
        (json!({"all":[a,c]}), "Ember and Sol are both here"),
        (json!({"not":c}), "Sol is away"),
        (json!({"time":{"from":"10:00","to":"11:00","zone":"system"}}), "10:00"),
    ] {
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
    let mut cfg:Config=serde_json::from_value(json!({"account_id":"us","members":{"a":{"id":"a"},"b":{"id":"b"}},"groups":{"g":{"id":"g","kind":"subsystem","members":["b"]}}})).unwrap();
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
