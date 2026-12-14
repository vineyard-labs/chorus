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
