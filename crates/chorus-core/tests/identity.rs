//! The shipping release exercises the step-1 acting set (Contains acts, every other type is display
//! only); a test release with `ident4` exercises `Acting::All` (IDENTITY_STEP2 §3). The full graph
//! fixtures live in `identity::conformance`.
use chorus_core::identity::{self, RelType, access, device_config};
use serde_json::{Value, json};

/// Release set with `ident4`: what R2a2 ships, when every type acts (IDENTITY_STEP2 §3).
const IDENT4_RELEASE: &[&str] =
    &[chorus_core::sync::CAP_SEAL1, chorus_core::sync::CAP_IDENT2, chorus_core::sync::CAP_IDENT4];

#[test]
fn dual_groups() {
    let data: Value =
        serde_json::from_str(include_str!("../../../fixtures/identity/relations/dual_groups.json")).unwrap();
    let mut saw_acting_dual = false;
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
        let chats: access::Chats =
            serde_json::from_value(json!({"room":{"id":"room","kind":"member_dm","space":"dm","listed":["b"]}}))
                .unwrap();
        let answer = |c: &identity::Config| {
            let r = identity::resolve(c, &moment);
            let count = r.counted.value();
            (access::chat(c, count, &chats, "room", Some("a")), access::may_speak(c, count, &chats, "room", "a"))
        };
        // Deploy-5 release (no ident4): a Dual acts on display only, so access is exactly as if the
        // row were absent, as on 0be5e579 (R2a1 r2, Astra H1, Fox H1).
        assert_eq!(answer(&cfg), answer(&plain), "{}", case["name"]);
        // With ident4 every type acts (R2a2).
        let ident4 = |c: &identity::Config| identity::Config { release_caps: Some(IDENT4_RELEASE), ..c.clone() };
        let (with_dual, speak_dual) = answer(&ident4(&cfg));
        let (_, speak_plain) = answer(&ident4(&plain));
        if case["name"] == "ab primary" {
            assert!(with_dual.kept.contains(&"a".to_string()), "ident4: Dual see acts for a");
            assert!(speak_dual && !speak_plain, "ident4: Dual act lets a speak in b's DM");
            saw_acting_dual = true;
        }
    }
    assert!(saw_acting_dual, "expected ab primary case to exercise Dual effects");
}

/// 0be5e579 (deploy 5 + I3f) on `web_remap_preview_over_a_dual_is_step_one_until_ident4`'s sheet.
const STEP_ONE_PREVIEW: &str = concat!(
    r#"{"settled":true,"rounds":[{"stage":2,"rounds":0,"settled":true,"closed":[]},{"stage":3,"rounds":0,"#,
    r#""settled":true,"closed":[]}],"members":[{"entry":"e1","from":["b"],"to":["c"],"mode":"replaced","#,
    r#""past":"heirs","past_default":"heirs","archive":[{"member":"b","ticked":true,"beyond_us":false}],"#,
    r#""create":[]}],"swapped":[],"gains":[{"heir":"c","what":"relation","id":"r","via":"b"}],"#,
    r#""losses":[{"member":"b","what":"relation","id":"r"}],"dangling":[],"converging":[{"heir":"c","#,
    r#""from":["b","c"],"polls":0,"reactions":0,"counts":"merged"}],"handles":[],"conflicts":[],"#,
    r#""bounded":null,"fronting":[],"past_switches":[],"export_first":true}"#
);

/// R2a1 r2 (Astra H1, Fox H1): the web remap sheet sends the device projection, with deploy 5's
/// Dual rows and their full effects. Until the release enables ident4 the preview over an existing
/// Dual says exactly what it said on 0be5e579, where a Dual acts on display only: nothing about who
/// reads a chat through the Dual. With ident4, the Dual's `see` reaches the chat and the remap moves it.
#[test]
fn web_remap_preview_over_a_dual_is_step_one_until_ident4() {
    let data: Value =
        serde_json::from_str(include_str!("../../../fixtures/identity/relations/dual_groups.json")).unwrap();
    let case = data["cases"].as_array().unwrap().iter().find(|c| c["name"] == "ab primary").unwrap();
    let mut projection = case["projection"].clone();
    projection["rows"]["member"]["c"] = json!({"exists": true, "fields": {}});
    let mut without = projection.clone();
    without["rows"]["relationship"] = json!({});
    let chats = json!({"room": {"id": "room", "kind": "member_dm", "space": "internal", "listed": ["a"]}});
    let remap = json!({"id": "rm", "effective_at": 20, "scope": "partial", "entries": [
        {"id": "e1", "from": ["b"], "to": ["c"], "mode": "replaced", "past": "heirs", "counts": "merged", "handles": "keep"}
    ]});
    let preview = |projection: &Value| {
        chorus_core::api::remap_preview(
            &json!({"config": {"account_id": "acct"}, "projection": projection, "at": 20, "chats": chats, "remap": remap})
                .to_string(),
        )
        .unwrap()
    };
    // The deploy-5 release: byte-identical to 0be5e579's answer for the same sheet (captured by
    // running this test there). The Dual row's own end moves; no chat line comes through it.
    assert_eq!(preview(&projection), STEP_ONE_PREVIEW);
    assert!(!preview(&without).contains("\"room\""));

    // ident4 (R2a2): the same Dual acts, so b's reach into a's chat moves to c.
    let chats: access::Chats = serde_json::from_value(chats.clone()).unwrap();
    let remap: identity::lineage::Remap = serde_json::from_value(remap.clone()).unwrap();
    let system = chorus_core::front_system::System::default();
    let presence = chorus_core::front_projection::Current { resolved: system.resolve(), system };
    let moment = identity::Moment { at: 20, presence: &presence, reader: None };
    let run = |p: &Value| {
        let cfg = identity::Config { release_caps: Some(IDENT4_RELEASE), ..device_config(p, "acct") };
        serde_json::to_string(&identity::remap::preview(&cfg, &moment, &chats, &Default::default(), &remap)).unwrap()
    };
    let acting = run(&projection);
    assert_ne!(acting, run(&without), "ident4: the Dual changes the preview");
    assert!(acting.contains("\"room\""), "ident4: the chat line is there: {acting}");
}

/// I3f r2 merge (Fox, clash 2): the server's no-remap fast paths read D-098's listing alone, so they
/// hold only while no relation row other than Contains reaches stage 3. Core says which rows those
/// are; a Dual row turns them off even though it acts on display only today, so step 2 cannot widen
/// `see`/`act` past a fast path that ignores the graph.
#[test]
fn rows_beyond_containment_turn_the_listing_fast_paths_off() {
    let row = |id: &str, type_id: String| identity::Relation {
        id: id.into(),
        type_id,
        ends: Vec::new(),
        since_at: None,
        until_at: None,
        ..serde_json::from_value(json!({"id": id, "type_id": "x"})).unwrap()
    };
    let contains = row("c", identity::contains_type_id("acct"));
    let legacy = row("l", identity::CONTAINS_RELTYPE.into());
    let dual = row("d", RelType::dual("acct").id);
    assert!(!identity::beyond_containment(&[], "acct"));
    assert!(!identity::beyond_containment(&[contains.clone(), legacy.clone()], "acct"));
    assert!(identity::beyond_containment(&[contains, legacy, dual], "acct"));
    // another account's Contains id is no Contains here
    assert!(identity::beyond_containment(&[row("o", identity::contains_type_id("other"))], "acct"));
}

/// I3f r3 (Astra r2 4, IDENTITY §4.4): the reply-as choice wants a unique active, non-author,
/// allowed member per mention; another account's member, an archived one or an author is none.
#[test]
fn reply_as_mentioned_wants_one_active_non_author_speaker() {
    let cfg: identity::Config = serde_json::from_value(json!({
        "account_id": "acct",
        "members": {"a": {"id": "a"}, "b": {"id": "b"}, "old": {"id": "old", "archived": true}},
    }))
    .unwrap();
    let open = access::Speakers::Open;
    let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let pick = |m: &[&str], authors: &[&str], s: &access::Speakers| {
        access::reply_as_mentioned(&cfg, s, &ids(m), &ids(authors), 0)
    };
    assert_eq!(pick(&["a"], &[], &open).as_deref(), Some("a"));
    assert_eq!(pick(&["a"], &["a"], &open), None, "an author is not suggested");
    assert_eq!(pick(&["a", "b"], &["a"], &open).as_deref(), Some("b"), "the next mention then");
    assert_eq!(pick(&["old"], &[], &open), None, "an archived member is not suggested");
    assert_eq!(pick(&["elsewhere"], &[], &open), None, "not one of ours");
    assert_eq!(pick(&["a"], &[], &access::Speakers::Closed), None, "nobody the chat lets speak");
}

fn scan_acting_source(file_name: &str, src: &str) -> Result<usize, String> {
    let mut calls = 0;
    for line in src.lines().filter(|l| !l.trim().starts_with("//")) {
        if line.contains("acting(") && !line.contains("fn acting(") {
            if file_name != "expand.rs" {
                return Err(format!("acting() called outside expand.rs in {file_name}: {line}"));
            }
            calls += 1;
        }
        // Catch re-deriving the policy without calling acting, including a filter on an id,
        // an explicit Contains-only branch, or reltype:dual/reltype:contains checks for effects
        // outside relations.rs / expand.rs (D-443, IDENTITY_STEP2 §4).
        let compact: String = line.split_whitespace().collect();
        if file_name != "tests.rs" && file_name != "relations.rs" {
            if (compact.contains(".type_id==") || compact.contains(".type_id!="))
                && compact != "ifa.type_id!=b.type_id{"
            {
                return Err(format!("type_id policy outside acting in {file_name}: {line}"));
            }
            if (compact.contains("contains_type_id(") || compact.contains("CONTAINS_RELTYPE"))
                && file_name != "mod.rs"
                && compact != "letcontains_type=super::contains_type_id(&cfg.account_id);"
            {
                return Err(format!("contains policy outside acting in {file_name}: {line}"));
            }
            if file_name != "expand.rs"
                && file_name != "mod.rs"
                && (line.contains("\"reltype:dual\"") || line.contains("\"reltype:contains\""))
            {
                return Err(format!("template-id check outside relations.rs/expand.rs in {file_name}: {line}"));
            }
        }
        if line.contains("Acting::") && file_name != "expand.rs" && file_name != "relations.rs" {
            return Err(format!("Acting:: outside expand.rs/relations.rs in {file_name}: {line}"));
        }
    }
    if file_name == "expand.rs" {
        let live = src.split("fn live_rows").nth(1).unwrap().split("fn member_of").next().unwrap();
        if live.matches("acting(").count() != 1 {
            return Err("expand.rs live_rows must call acting() once".into());
        }
        if src.matches("merged_over(").count() != 1 {
            return Err("expand.rs must call merged_over() once".into());
        }
    }
    Ok(calls)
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
        let name = path.file_name().unwrap().to_str().unwrap();
        let src = std::fs::read_to_string(&path).unwrap();
        calls += scan_acting_source(name, &src).unwrap_or_else(|e| panic!("{e}"));
    }
    assert_eq!(calls, 1);

    // Planted-bypass negative tests (D-443): prove the scanner catches direct type-id checks.
    assert!(
        scan_acting_source("access.rs", r#"let d = stable_id(a, "reltype:dual");"#).is_err(),
        "scanner must catch reltype:dual outside relations.rs/expand.rs"
    );
    assert!(
        scan_acting_source("access.rs", r#"if row.type_id == "reltype:contains" {}"#).is_err(),
        "scanner must catch reltype:contains / .type_id == outside relations.rs"
    );
    assert!(
        scan_acting_source("access.rs", "let _ = acting(ty, acct);").is_err(),
        "scanner must catch acting() outside expand.rs"
    );
}

/// D-521, §3.2/§5.1: `exclusive` is `false`, `true` (every end) or one role. The wire accepts the
/// bool and the role string (and `"all"`/null, the I1 column's spellings); a role belongs on a
/// directional type only.
#[test]
fn exclusive_reads_a_bool_or_a_role_d521() {
    use identity::{EndRole, Exclusive, RelType};
    let read = |v: Value| serde_json::from_value::<Exclusive>(v);
    assert_eq!(read(json!(false)).unwrap(), Exclusive::Off);
    assert_eq!(read(json!(null)).unwrap(), Exclusive::Off);
    assert_eq!(read(json!(true)).unwrap(), Exclusive::All);
    assert_eq!(read(json!("all")).unwrap(), Exclusive::All);
    assert_eq!(read(json!("from")).unwrap(), Exclusive::Role(EndRole::From));
    assert_eq!(read(json!("to")).unwrap(), Exclusive::Role(EndRole::To));
    for bad in [json!("peer"), json!("both"), json!(1), json!(["from"])] {
        assert!(read(bad.clone()).is_err(), "{bad} is not an exclusive value");
    }
    for value in [Exclusive::Off, Exclusive::All, Exclusive::Role(EndRole::From), Exclusive::Role(EndRole::To)] {
        assert_eq!(read(serde_json::to_value(value).unwrap()).unwrap(), value, "round trip");
    }
    assert_eq!(serde_json::to_value(Exclusive::All).unwrap(), json!(true), "today's types still write a bool");
    // A type with no `exclusive` field is not exclusive.
    let ty: RelType = serde_json::from_value(json!({"id": "t"})).unwrap();
    assert_eq!(ty.exclusive, Exclusive::Off);

    // The shipped Contains template claims its `from` only: one group per subsystem member, any
    // number of members per group.
    let contains = RelType::contains();
    assert_eq!(contains.exclusive, Exclusive::Role(EndRole::From));
    assert!(contains.exclusive.claims(EndRole::From) && !contains.exclusive.claims(EndRole::To));
    assert!(contains.exclusive_valid());
    let peer = RelType { directional: false, is_symmetric: true, ..contains.clone() };
    assert!(!peer.exclusive_valid(), "a role on a symmetric type names no end");
    assert!(RelType { exclusive: Exclusive::All, ..peer }.exclusive_valid());
}
