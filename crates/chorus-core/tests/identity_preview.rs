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
    // Sixteen unique witness groups exhaust the cap; r0 and r1 share all sixteen
    // witnesses so both are checked together, leaving r2..r99 (98 rows) incomplete.
    assert_eq!(p["scenarios"].as_array().unwrap().len(), 16);
    let lines = p["conditional"].as_array().unwrap();
    assert_eq!(lines.len(), 32, "{p}");
    assert!(lines.contains(&json!("When m15 is here: a will see b's private chats (20 chats: d0, d1, +18 more).")));
    assert!(lines.contains(&json!("When m0 is here: b will see a's private chats.")));
    assert_eq!(p["incomplete"].as_array().unwrap().len(), 98);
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

#[test]
fn preview_cover_invariant_property() {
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

    // Deterministic xorshift64 over small randomised relation graphs (2-4 rows, conditions on/off).
    let mut state: u64 = 0x5EED_60BD_851A_CAFE;
    let mut next = || -> usize {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state as usize
    };
    let members_pool = ["a", "b", "c"];
    let cond_choices = [
        None,
        Some(json!({"present":{"who":{"member":"g"}}})),
        Some(json!({"present":{"who":{"member":"h"}}})),
        Some(json!({"not":{"present":{"who":{"member":"g"}}}})),
        Some(json!({"not":{"present":{"who":{"member":"h"}}}})),
        Some(json!({"any":[{"present":{"who":{"member":"g"}}},{"present":{"who":{"member":"h"}}}]})),
        Some(json!({"all":[{"present":{"who":{"member":"g"}}},{"present":{"who":{"member":"h"}}}]})),
    ];
    let present_choices: [&[&str]; 5] = [&[], &["c"], &["g"], &["a"], &["g", "h"]];
    let effects_choices = [
        json!({}),
        json!({"see":"forward"}),
        json!({"see":"both","act":"forward"}),
        json!({"inseparable":true}),
        json!({"present":{"mentions":"forward","reading":"forward"}}),
        json!({"one_shown":{"scopes":["fronts","lists"]}}),
    ];
    for case_idx in 0..200 {
        let directional = next().is_multiple_of(2);
        let transitive = next().is_multiple_of(2);
        let reciprocal = directional && next().is_multiple_of(4);
        let exclusive = if next().is_multiple_of(4) { json!(true) } else { json!(false) };
        let before_eff = effects_choices[next() % effects_choices.len()].clone();
        let after_eff = effects_choices[next() % effects_choices.len()].clone();
        let mut t_before = json!({
            "id": "t",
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
            // Symmetric types require symmetric effect values; clamp directional strings to "both".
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
        let n_rows = 2 + (next() % 3); // 2..=4 rows of type t
        let mut relations = Vec::new();
        let mut all_conditional_or_future = true;
        for i in 0..n_rows {
            let u = members_pool[next() % members_pool.len()];
            let mut v = members_pool[next() % members_pool.len()];
            if v == u {
                v = members_pool[(next() % 2 + 1) % members_pool.len()];
                if v == u {
                    v = if u == "a" { "b" } else { "a" };
                }
            }
            let roles = if directional { ("from", "to") } else { ("peer", "peer") };
            let mut r = json!({
                "id": format!("r{i}"),
                "type_id": "t",
                "ends": [
                    {"role": roles.0, "kind": "member", "id": u},
                    {"role": roles.1, "kind": "member", "id": v},
                ],
            });
            let cond = &cond_choices[next() % cond_choices.len()];
            let future = next().is_multiple_of(7);
            if let Some(c) = cond {
                r["condition"] = c.clone();
            }
            if future {
                r["since_at"] = json!(86400000);
            }
            if cond.is_none() && !future {
                all_conditional_or_future = false;
            }
            // Occasional per-row override.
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
        // Occasionally add a conditional row of another type u.
        if next().is_multiple_of(3) {
            relations.push(json!({
                "id": "other_u",
                "type_id": "u",
                "ends": [{"role":"peer","kind":"member","id":"c"},{"role":"peer","kind":"member","id":"a"}],
                "condition": cond_choices[1 + (next() % 4)].clone().unwrap(),
            }));
        }
        let here = present_choices[next() % present_choices.len()];
        let own: Vec<Value> =
            here.iter().map(|id| json!({"subject_type":"member","subject_id":id,"layer_id":"front"})).collect();
        let cfg_val = json!({
            "config": {
                "account_id": "us",
                "members": {"a":{"id":"a"},"b":{"id":"b"},"c":{"id":"c"},"g":{"id":"g"},"h":{"id":"h"}},
                "types": {
                    "t": t_before,
                    "u": {"id":"u","is_symmetric":true,"effects":{"inseparable":true}}
                },
                "relations": relations,
                "prefs": {"chat_exclude": {"X": ["c"]}},
            }
        });
        let moment_val = json!({
            "at": 0,
            "names": {"a":"Ember","b":"Kai","c":"Sol","g":"Gil","h":"Hal","d_b":"B","X":"X"},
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

        let gains = p["gains"].as_array().unwrap();
        let losses = p["losses"].as_array().unwrap();
        let display = p["display"].as_array().unwrap();
        let conditional = p["conditional"].as_array().unwrap();
        let incomplete = p["incomplete"].as_array().unwrap();
        let scenarios = p["scenarios"].as_array().unwrap();

        // Invariant C: warning iff incomplete is non-empty.
        assert_eq!(incomplete.is_empty(), p["incomplete_warning"].is_null(), "case {case_idx}: {p}");

        // Invariant D: if every row of t is conditional/future, no unconditional line can appear.
        if all_conditional_or_future {
            assert!(
                gains.is_empty() && losses.is_empty() && display.is_empty(),
                "case {case_idx} leaked unconditional line: {p}"
            );
        }

        // Invariant B (via recorded scenarios): any chat delta in any scenario forbids reassurance.
        if !scenarios.is_empty() {
            assert_eq!(p["no_access_change"], Value::Null, "case {case_idx} false reassurance: {p}");
            assert!(
                !gains.is_empty() || !losses.is_empty() || !conditional.is_empty() || !incomplete.is_empty(),
                "case {case_idx} silent on chat delta: {p}"
            );
        }

        // Independently resolve before vs after at `now` and single-end probes to verify
        // no real access/display diff at those moments is ever silently dropped.
        let cfg_before: Config = serde_json::from_value(cfg_val["config"].clone()).unwrap();
        let mut cfg_after = cfg_before.clone();
        cfg_after.types.insert("t".into(), serde_json::from_value(t_after.clone()).unwrap());
        let mut probes: Vec<Vec<&str>> = vec![here.to_vec()];
        for m_id in ["a", "b", "c"] {
            probes.push(vec![m_id]);
        }
        for probe_here in probes {
            let sys = chorus_core::front_system::System::legacy(
                "us",
                probe_here
                    .iter()
                    .map(|id| chorus_core::front_system::Presence {
                        subject_type: chorus_core::front::SubjectType::Member,
                        subject_id: (*id).into(),
                        layer_id: "front".into(),
                        is_primary: true,
                    })
                    .collect(),
            );
            let cur = chorus_core::front_projection::Current { resolved: sys.resolve(), system: sys };
            let mom = Moment { at: 0, presence: &cur, reader: None };
            let rb = resolve(&cfg_before, &mom);
            let ra = resolve(&cfg_after, &mom);
            let cb = rb.counted.value();
            let ca = ra.counted.value();
            let access_diff = cb.edges.get(&Effect::See) != ca.edges.get(&Effect::See)
                || cb.edges.get(&Effect::Act) != ca.edges.get(&Effect::Act)
                || cb.edges.get(&Effect::SeeMessages) != ca.edges.get(&Effect::SeeMessages)
                || cb.present_edges != ca.present_edges
                || cb.inseparable != ca.inseparable;
            let any_diff = access_diff
                || cb.edges != ca.edges
                || cb.hidden_fronts != ca.hidden_fronts
                || cb.hidden_lists != ca.hidden_lists;
            if any_diff {
                assert!(
                    !gains.is_empty()
                        || !losses.is_empty()
                        || !display.is_empty()
                        || !conditional.is_empty()
                        || !incomplete.is_empty(),
                    "case {case_idx} silent drop at probe {probe_here:?}: {p}"
                );
            }
            if access_diff {
                assert_eq!(
                    p["no_access_change"],
                    Value::Null,
                    "case {case_idx} false reassurance on access diff at probe {probe_here:?}: {p}"
                );
            }
        }
    }

    // 50 randomized Change::Relation edits (condition changes, overrides, deletions).
    for case_idx in 0..50 {
        let base_eff = effects_choices[1 + (next() % (effects_choices.len() - 1))].clone();
        let make_row = |id: &str, cond: Option<Value>, future: bool, deleted: bool, eff: Option<Value>| {
            let mut r = json!({
                "id": id,
                "type_id": "t",
                "deleted": deleted,
                "ends": [{"role":"from","kind":"member","id":"a"},{"role":"to","kind":"member","id":"b"}],
            });
            if let Some(c) = cond {
                r["condition"] = c;
            }
            if future {
                r["since_at"] = json!(86400000);
            }
            if let Some(e) = eff {
                r["effects"] = e;
            }
            r
        };
        let old_cond = cond_choices[next() % cond_choices.len()].clone();
        let new_cond = cond_choices[next() % cond_choices.len()].clone();
        let old_future = next().is_multiple_of(5);
        let new_future = next().is_multiple_of(5);
        let new_deleted = next().is_multiple_of(5);
        let new_eff = match next() % 4 {
            0 => Some(json!({"see": "off"})),
            1 => Some(json!({"see": null})),
            _ => None,
        };
        let r_old = make_row("r0", old_cond, old_future, false, None);
        let r_new = make_row("r0", new_cond, new_future, new_deleted, new_eff);
        let mut relations = vec![r_old];
        if next().is_multiple_of(2) {
            relations.push(json!({
                "id": "r1",
                "type_id": "t",
                "ends": [{"role":"from","kind":"member","id":"b"},{"role":"to","kind":"member","id":"c"}],
                "condition": cond_choices[1 + (next() % 4)].clone().unwrap(),
            }));
        }
        let here = present_choices[next() % present_choices.len()];
        let own: Vec<Value> =
            here.iter().map(|id| json!({"subject_type":"member","subject_id":id,"layer_id":"front"})).collect();
        let cfg_val = json!({
            "config": {
                "account_id": "us",
                "members": {"a":{"id":"a"},"b":{"id":"b"},"c":{"id":"c"},"g":{"id":"g"},"h":{"id":"h"}},
                "types": {"t": {"id":"t","directional":true,"transitive":true,"effects":base_eff}},
                "relations": relations,
                "prefs": {"chat_exclude": {"X": ["c"]}},
            }
        });
        let moment_val = json!({
            "at": 0,
            "names": {"a":"Ember","b":"Kai","c":"Sol","g":"Gil","h":"Hal","d_b":"B","X":"X"},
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
        let gains = p["gains"].as_array().unwrap();
        let losses = p["losses"].as_array().unwrap();
        let display = p["display"].as_array().unwrap();
        let conditional = p["conditional"].as_array().unwrap();
        let incomplete = p["incomplete"].as_array().unwrap();
        assert_eq!(incomplete.is_empty(), p["incomplete_warning"].is_null(), "rel case {case_idx}: {p}");
        if !p["scenarios"].as_array().unwrap().is_empty() {
            assert_eq!(p["no_access_change"], Value::Null, "rel case {case_idx}: {p}");
        }
        let cfg_before: Config = serde_json::from_value(cfg_val["config"].clone()).unwrap();
        let mut cfg_after = cfg_before.clone();
        cfg_after.relations.retain(|r| r.id != "r0");
        cfg_after.relations.push(serde_json::from_value(r_new).unwrap());
        let sys = chorus_core::front_system::System::legacy(
            "us",
            here.iter()
                .map(|id| chorus_core::front_system::Presence {
                    subject_type: chorus_core::front::SubjectType::Member,
                    subject_id: (*id).into(),
                    layer_id: "front".into(),
                    is_primary: true,
                })
                .collect(),
        );
        let cur = chorus_core::front_projection::Current { resolved: sys.resolve(), system: sys };
        let mom = Moment { at: 0, presence: &cur, reader: None };
        let rb = resolve(&cfg_before, &mom);
        let ra = resolve(&cfg_after, &mom);
        let (cb, ca) = (rb.counted.value(), ra.counted.value());
        let access_diff = cb.edges.get(&Effect::See) != ca.edges.get(&Effect::See)
            || cb.edges.get(&Effect::Act) != ca.edges.get(&Effect::Act)
            || cb.present_edges != ca.present_edges
            || cb.inseparable != ca.inseparable;
        if access_diff || cb.edges != ca.edges {
            assert!(
                !gains.is_empty()
                    || !losses.is_empty()
                    || !display.is_empty()
                    || !conditional.is_empty()
                    || !incomplete.is_empty(),
                "rel case {case_idx} silent drop: {p}"
            );
        }
        if access_diff {
            assert_eq!(p["no_access_change"], Value::Null, "rel case {case_idx} false reassurance: {p}");
        }
    }
}
