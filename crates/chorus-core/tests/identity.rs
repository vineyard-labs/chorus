//! Step 1 exercises the shipping acting set. The full graph fixtures live in identity::conformance.
use chorus_core::identity::{self, RelType, access, device_config};
use serde_json::{Value, json};

#[test]
fn dual_groups() {
    let data: Value =
        serde_json::from_str(include_str!("../../../fixtures/identity/relations/dual_groups.json")).unwrap();
    for case in data["cases"].as_array().unwrap() {
        let p = &case["projection"];
        let got = identity::identity_shown(p, "acct", 10);
        assert_eq!(serde_json::to_value(got).unwrap(), case["expect"], "{}", case["name"]);
        let cfg = device_config(p, "acct");
        let dual = RelType::dual("acct");
        assert_eq!(cfg.types[&dual.id], dual);
        let mut plain = cfg.clone();
        plain.relations.clear();
        let entries: Vec<chorus_core::front::Entry> =
            serde_json::from_value(p["fronts"]["acct"]["current"].clone()).unwrap();
        let system = chorus_core::front_system::System::legacy(
            "acct",
            entries
                .into_iter()
                .map(|e| chorus_core::front_system::Presence {
                    subject_type: e.subject_type,
                    subject_id: e.subject_id,
                    layer_id: e.level.as_str().into(),
                    is_primary: e.is_primary,
                })
                .collect(),
        );
        let presence = chorus_core::front_projection::Current { resolved: system.resolve(), system };
        let moment = identity::Moment { at: 10, presence: &presence, reader: Some("a") };
        let chats: access::Chats = serde_json::from_value(json!({"room":{"id":"room","listed":["b"]}})).unwrap();
        let answer = |c: &identity::Config| {
            let r = identity::resolve(c, &moment);
            let count = r.counted.value();
            (access::chat(c, count, &chats, "room", Some("a")), access::may_speak(c, count, &chats, "room", "a"))
        };
        assert_eq!(answer(&cfg), answer(&plain), "{}", case["name"]);
    }
}

#[test]
fn acting_is_decided_only_at_live_rows() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/identity");
    let mut calls = 0;
    for entry in std::fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let src = std::fs::read_to_string(&path).unwrap();
        for line in src.lines().filter(|l| !l.trim().starts_with("//")) {
            if line.contains("acting(") && !line.contains("fn acting(") {
                assert!(path.ends_with("expand.rs"));
                calls += 1;
            }
            // Catch re-deriving the policy without calling acting, including a
            // filter on an id or an explicit Contains-only branch.
            let compact: String = line.split_whitespace().collect();
            if !path.ends_with("tests.rs") && !path.ends_with("relations.rs") {
                if compact.contains(".type_id==") || compact.contains(".type_id!=") {
                    assert_eq!(compact, "ifa.type_id!=b.type_id{", "policy outside acting: {line}");
                }
                if compact.contains("contains_type_id(") || compact.contains("CONTAINS_RELTYPE") {
                    assert!(
                        path.ends_with("mod.rs")
                            || compact == "letcontains_type=super::contains_type_id(&cfg.account_id);",
                        "policy outside acting: {line}"
                    );
                }
            }
            if line.contains("Acting::") {
                assert!(path.ends_with("expand.rs") || path.ends_with("relations.rs"));
            }
        }
        if path.ends_with("expand.rs") {
            let live = src.split("fn live_rows").nth(1).unwrap().split("fn member_of").next().unwrap();
            assert_eq!(live.matches("acting(").count(), 1);
            assert_eq!(src.matches("merged_over(").count(), 1);
        }
    }
    assert_eq!(calls, 1);
}
