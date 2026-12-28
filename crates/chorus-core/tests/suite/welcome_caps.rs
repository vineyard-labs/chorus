//! D-536 / SYNC §6.2: welcome capability acknowledgement. `fixtures/welcome_caps/cases.json` is
//! shared with the web and Android writer-gate tests; core parses `enabled_caps` (absent on an
//! older server = empty), refuses malformed entries, serializes it only when non-empty, and derives
//! the server's sorted acknowledgement from the canonical release constants in
//! `sync::ENABLED_CAPS_FOR_RELEASE`.
use chorus_core::sync::{
    CAP_IDENT1, CAP_IDENT2, CAP_IDENT3, CAP_IDENT4, CAP_IDENT4M, ClientEngine, ENABLED_CAPS_FOR_RELEASE, Frame,
    MemStore, release_enabled_caps,
};
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("../../../../fixtures/welcome_caps/cases.json")).unwrap()
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect()
}

#[test]
fn welcome_enabled_caps_roundtrips_and_old_servers_default_empty() {
    let f = fixture();
    let cases = f["cases"].as_array().unwrap();
    assert!(cases.len() >= 5, "the fixture keeps the shared welcome cases");
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let welcome: Frame = serde_json::from_value(case["welcome"].clone()).unwrap();
        let Frame::Welcome { enabled_caps, .. } = &welcome else {
            panic!("{name}: fixture entry is not a welcome frame");
        };
        let expected = strings(&case["expect"]["welcome_caps"]);
        assert_eq!(enabled_caps, &expected, "{name}: parsed enabled_caps");
        let json = serde_json::to_value(&welcome).unwrap();
        if expected.is_empty() {
            assert!(json.get("enabled_caps").is_none(), "{name}: empty enabled_caps stays absent: {json}");
        } else {
            assert_eq!(json["enabled_caps"], json!(expected), "{name}: serialized enabled_caps");
        }
        let back: Frame = serde_json::from_value(json).unwrap();
        assert_eq!(back, welcome, "{name}: welcome roundtrip");
    }
}

#[test]
fn malformed_enabled_caps_is_refused_by_core() {
    let f = fixture();
    let base = f["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| !c["expect"]["welcome_caps"].as_array().unwrap().is_empty())
        .expect("a case with acknowledged names")["welcome"]
        .clone();
    for bad in [json!("ident4"), json!(7), json!({"ident4": true}), json!(["ident4", 4]), json!([null]), json!([7])] {
        let mut welcome = base.clone();
        welcome["enabled_caps"] = bad.clone();
        assert!(
            serde_json::from_value::<Frame>(welcome).is_err(),
            "malformed enabled_caps must be refused (never silently kept): {bad}"
        );
    }
}

#[test]
fn release_enabled_caps_is_sorted_from_the_canonical_release_constant() {
    let mut sorted: Vec<String> = ENABLED_CAPS_FOR_RELEASE.iter().map(|c| c.to_string()).collect();
    sorted.sort();
    sorted.dedup();
    assert_eq!(release_enabled_caps(), sorted, "the one canonical sorted release set");
    assert!(sorted.windows(2).all(|w| w[0] < w[1]), "sorted exact names, once each: {sorted:?}");
    assert!(sorted.contains(&CAP_IDENT4.to_string()), "R2c ships ident4 enabled on the server");
    assert!(sorted.contains(&CAP_IDENT2.to_string()), "ident2 remains enabled");
    assert!(sorted.contains(&CAP_IDENT3.to_string()), "I2a2c ships held review");
    assert!([CAP_IDENT1, CAP_IDENT4M].iter().all(|c| sorted.contains(&c.to_string())), "S1a and I3m ship together");
    assert!(
        release_enabled_caps().iter().all(|c| ENABLED_CAPS_FOR_RELEASE.contains(&c.as_str())),
        "never a name outside the release constant"
    );
}

#[test]
fn client_engine_accepts_old_and_modern_welcomes() {
    let f = fixture();
    for case in f["cases"].as_array().unwrap() {
        let mut store = MemStore::default();
        let mut engine = ClientEngine::new("d");
        let frame: Frame = serde_json::from_value(case["welcome"].clone()).unwrap();
        let out = engine.on_frame(&mut store, frame);
        assert!(
            out.iter().all(|f| !matches!(f, Frame::Error { .. })),
            "{}: welcome must not fail the engine",
            case["name"]
        );
    }
}
