//! The shipping release (R2a2 on) enables `ident4`, so every relation type acts (`Acting::All`,
//! IDENTITY_STEP2 §3); deploy 5's release, where Contains acts and every other type is display only,
//! is pinned as `DEPLOY5_RELEASE` where a test compares the two. The full graph fixtures live in
//! `identity::conformance`.
use chorus_core::identity::{self, RelType, access, device_config};
use serde_json::{Value, json};

/// Release set with `ident4`: what R2a2 ships, when every type acts (IDENTITY_STEP2 §3).
const IDENT4_RELEASE: &[&str] =
    &[chorus_core::sync::CAP_SEAL1, chorus_core::sync::CAP_IDENT2, chorus_core::sync::CAP_IDENT4];

/// Deploy 5's release (R2a1): no `ident4`, so only Contains acts.
const DEPLOY5_RELEASE: &[&str] = &[chorus_core::sync::CAP_SEAL1, chorus_core::sync::CAP_IDENT2];

#[test]
fn dual_groups() {
    let data: Value =
        serde_json::from_str(include_str!("../../../../fixtures/identity/relations/dual_groups.json")).unwrap();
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
        let deploy5 = |c: &identity::Config| identity::Config { release_caps: Some(DEPLOY5_RELEASE), ..c.clone() };
        assert_eq!(answer(&deploy5(&cfg)), answer(&deploy5(&plain)), "{}", case["name"]);
        // With ident4 every type acts (R2a2), and this release enables it.
        let ident4 = |c: &identity::Config| identity::Config { release_caps: Some(IDENT4_RELEASE), ..c.clone() };
        assert_eq!(answer(&cfg), answer(&ident4(&cfg)), "{}: the default release is ident4's", case["name"]);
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
        serde_json::from_str(include_str!("../../../../fixtures/identity/relations/dual_groups.json")).unwrap();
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
    assert!(!preview(&without).contains("\"room\""));

    let chats: access::Chats = serde_json::from_value(chats.clone()).unwrap();
    let remap: identity::lineage::Remap = serde_json::from_value(remap.clone()).unwrap();
    let system = chorus_core::front_system::System::default();
    let presence = chorus_core::front_projection::Current { resolved: system.resolve(), system };
    let moment = identity::Moment { at: 20, presence: &presence, reader: None };
    let run = |p: &Value, release: &'static [&'static str]| {
        let cfg = identity::Config { release_caps: Some(release), ..device_config(p, "acct") };
        serde_json::to_string(&identity::remap::preview(&cfg, &moment, &chats, &Default::default(), &remap)).unwrap()
    };
    // The deploy-5 release: byte-identical to 0be5e579's answer for the same sheet (captured by
    // running this test there). The Dual row's own end moves; no chat line comes through it.
    assert_eq!(run(&projection, DEPLOY5_RELEASE), STEP_ONE_PREVIEW);

    // ident4 (R2a2): the same Dual acts, so b's reach into a's chat moves to c. This release
    // enables ident4, so the web sheet's preview (the API's default release) is that one now.
    let acting = run(&projection, IDENT4_RELEASE);
    assert_ne!(acting, run(&without, IDENT4_RELEASE), "ident4: the Dual changes the preview");
    assert!(acting.contains("\"room\""), "ident4: the chat line is there: {acting}");
    assert_eq!(preview(&projection), acting, "the web sheet previews under this release");
}

/// IDENTITY_STEP2 §3 (R2a2): the positive legacy fast path, condition by condition, on `Config`s no
/// device can write today as well (a conditional row is refused at the door until I4). It replaces
/// I3f's `beyond_containment`, which only asked whether a non-Contains row existed.
#[test]
fn the_legacy_fast_path_holds_only_for_the_plain_legacy_account() {
    use identity::{End, EndKind, EndRole};
    let acct = "acct";
    let bridge = || identity::Relation {
        id: identity::legacy_contains_id(acct, "g_member"),
        type_id: identity::contains_type_id(acct),
        ends: vec![
            End { role: EndRole::From, kind: EndKind::Member, id: "g_member".into() },
            End { role: EndRole::To, kind: EndKind::Group, id: "g".into() },
        ],
        ..serde_json::from_value(json!({"id": "x", "type_id": "x"})).unwrap()
    };
    let base = identity::Config { account_id: acct.into(), relations: vec![bridge()], ..Default::default() };
    let system = chorus_core::front_system::System::legacy(acct, Vec::new());
    let fronts = identity::presence::resolve(
        &system,
        &Default::default(),
        &Default::default(),
        8,
        &["front".to_string(), "cocon".to_string()],
    );
    let fronts = fronts.value();
    assert!(identity::legacy_fast_path(&base, fronts, 8), "a plain bridge is what the pref says");
    let with_template = {
        let mut c = base.clone();
        let t = RelType::contains_for(acct);
        c.types.insert(t.id.clone(), t);
        c
    };
    assert!(identity::legacy_fast_path(&with_template, fronts, 8), "the shipped template, unchanged");
    let changed = |f: &dyn Fn(&mut identity::Config)| {
        let mut c = with_template.clone();
        f(&mut c);
        identity::legacy_fast_path(&c, fronts, 8)
    };
    fn row(c: &mut identity::Config) -> &mut identity::Relation {
        &mut c.relations[0]
    }
    assert!(!changed(&|c| c.types.get_mut(&identity::contains_type_id(acct)).unwrap().priority = 5), "edited template");
    assert!(
        !changed(&|c| c.types.get_mut(&identity::contains_type_id(acct)).unwrap().deleted = true),
        "deleted template"
    );
    assert!(!changed(&|c| row(c).until_at = Some(10)), "timed");
    assert!(!changed(&|c| row(c).since_at = Some(10)), "timed");
    assert!(!changed(&|c| row(c).condition = Some(json!({"all": []}))), "conditional");
    assert!(!changed(&|c| row(c).priority = Some(1)), "its own priority");
    assert!(!changed(&|c| row(c).effects.inseparable = identity::Override::Set(true)), "overridden");
    assert!(!changed(&|c| row(c).effects.see = identity::Override::Defer), "a deferred effect is no inherit");
    assert!(!changed(&|c| row(c).id = "extra".into()), "an extra Contains row");
    assert!(!changed(&|c| c.prefs.fronting_layers = vec!["front".into()]), "fronting layers");
    assert!(!changed(&|c| drop(c.prefs.chat_exclude.insert("ch".into(), Default::default()))), "chat_exclude");
    assert!(changed(&|c| row(c).deleted = true), "a deleted plain bridge says nothing the pref does not");
    assert!(
        !changed(&|c| {
            row(c).until_at = Some(10);
            row(c).deleted = true
        }),
        "a deleted timed bridge can come back when an older pref replaces it (R2a2 review L1)"
    );
    assert!(
        !changed(&|c| {
            row(c).effects.inseparable = identity::Override::Set(true);
            row(c).deleted = true
        }),
        "a deleted overridden bridge can come back too"
    );
    let dual = |c: &mut identity::Config| {
        let t = RelType::dual(acct);
        let mut r = bridge();
        r.id = "d".into();
        r.type_id = t.id.clone();
        r.ends = ["kai", "june"].map(|id| End { role: EndRole::Peer, kind: EndKind::Member, id: id.into() }).to_vec();
        c.types.insert(t.id.clone(), t);
        c.relations.push(r);
    };
    assert!(!changed(&dual), "a non-Contains row acts under this release");
    let misshapen = |c: &mut identity::Config| {
        dual(c);
        c.relations[1].ends = bridge().ends;
    };
    assert!(changed(&misshapen), "a row its type does not fit is not live");
    let ended = |c: &mut identity::Config| {
        dual(c);
        c.relations[1].until_at = Some(5);
    };
    assert!(changed(&ended), "a row that ended before `at` is not live");
    assert!(
        identity::legacy_fast_path(
            &identity::Config {
                release_caps: Some(DEPLOY5_RELEASE),
                ..{
                    let mut c = with_template.clone();
                    dual(&mut c);
                    c
                }
            },
            fronts,
            8
        ),
        "the same row on display only (deploy 5) is no reason"
    );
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
            let preview_type_select = file_name == "preview.rs"
                && matches!(
                    compact.as_str(),
                    ".filter(|row|row.type_id==ty.id&&(ty.deleted||!ends_fit_type(ty,&row.ends)))"
                        | ".filter(|r|r.type_id==ty.id&&row_id.as_ref().is_none_or(|id|*id==r.id))"
                        | ".any(|v|v.id==r.id&&v.type_id==r.type_id&&!expand::inactive_after_expansion(&v.expanded))"
                        | "letis_edited=|r:&Relation|row_id.as_ref().map_or(r.type_id==ty.id,|id|r.id==*id);"
                );
            if (compact.contains(".type_id==") || compact.contains(".type_id!="))
                && !preview_type_select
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
    assert!(
        scan_acting_source("preview.rs", r#"if row.type_id == "reltype:contains" {}"#).is_err(),
        "scanner must catch template type_id checks in preview.rs"
    );
    assert!(
        scan_acting_source("preview.rs", "if row.type_id == other_id {}").is_err(),
        "scanner must catch arbitrary .type_id == outside preview.rs allow-listed lines"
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

/// One account's ops for the stable-bridge tests: `op(n, ms, node, kind, v, entity, payload)`.
fn bridge_op(
    n: u8,
    ms: u64,
    node: u32,
    kind: &str,
    v: u32,
    entity: Option<&str>,
    payload: Value,
) -> chorus_core::op::Op {
    let op: chorus_core::op::Op = serde_json::from_value(json!({
        "id": chorus_core::id::new_id(ms, [n; 10]),
        "kind": kind,
        "v": v,
        "scope": format!("account:{}", bridge_acct()),
        "entity_id": entity,
        "hlc": chorus_core::hlc::Hlc::new(ms, 0, node),
        "device_at": ms,
        "account_id": bridge_acct(),
        "device_id": format!("dev{node}"),
        "payload": payload,
    }))
    .unwrap();
    assert!(
        matches!(chorus_core::op::validate_new(&op), Ok(chorus_core::op::Known::Yes(_))),
        "invalid op {op:?}: {:?}",
        chorus_core::op::validate_new(&op)
    );
    op
}

fn bridge_acct() -> String {
    chorus_core::id::new_id(1_790_000_000_000, [1; 10])
}

/// Whether `inner` reaches `member` on See through a Contains row (the group holds `member`).
fn contained_by(ops: &[&chorus_core::op::Op], member: &str, inner: &str) -> bool {
    let acct = bridge_acct();
    let cfg = device_config(&chorus_core::model::project(ops.iter().copied()).canonical(), &acct);
    let body = chorus_core::front_system::Front::new(acct.clone(), "Body".into());
    let system = chorus_core::front_system::System {
        layers: chorus_core::map::Map::new(),
        fronts: chorus_core::sort::map([(acct.clone(), body)]),
    };
    let presence = chorus_core::front_projection::Current { resolved: system.resolve(), system };
    let out = identity::resolve(&cfg, &identity::Moment { at: 1_790_000_200_000, presence: &presence, reader: None });
    let see = out.counted.value().edges.get(&identity::Effect::See).cloned().unwrap_or_default();
    see.iter().any(|e| e.from == inner && e.to == member)
}

/// R2a1 r2 (Astra H2, IDENTITY §3.6): the stable legacy Contains row is unlinked, then relinked by
/// a newer pref (dual-written with its migration row) and a still newer ordinary explicit write.
/// The explicit write is the winning link control, so the row is live again with its explicit
/// target, whatever order the relink batch arrives in, with or without a delayed stale migration
/// write, incrementally or rebuilt from scratch. An ordinary (non-bridge) row's tombstone stays.
#[test]
fn winning_explicit_relink_revives_the_stable_contains_row() {
    let acct = bridge_acct();
    let id = |n: u8| chorus_core::id::new_id(1_790_000_000_000, [n; 10]);
    let (m, p1, p2, g1, g2) = (id(10), id(11), id(12), id(20), id(21));
    let contains = identity::contains_type_id(&acct);
    let legacy = identity::legacy_contains_id(&acct, &m);
    let ends = |g: &str| json!([{"role": "from", "kind": "member", "id": m}, {"role": "to", "kind": "group", "id": g}]);
    let base = 1_790_000_100_000u64;
    let (tv1, tv2) = {
        let (_, [v1, v2]) = identity::template_patches(&acct, "contains").unwrap();
        (v1, v2)
    };
    let setup = vec![
        bridge_op(40, base, 1, "member.create", 1, Some(&m), json!({"name": "m"})),
        bridge_op(41, base + 1, 1, "member.create", 1, Some(&p1), json!({"name": "p1"})),
        bridge_op(42, base + 2, 1, "member.create", 1, Some(&p2), json!({"name": "p2"})),
        bridge_op(43, base + 3, 1, "group.create", 1, Some(&g1), json!({"name": "G1", "kind": "subsystem"})),
        bridge_op(44, base + 4, 1, "group.create", 1, Some(&g2), json!({"name": "G2", "kind": "subsystem"})),
        bridge_op(45, base + 5, 1, "group.add_member", 1, Some(&g1), json!({"member_id": p1})),
        bridge_op(46, base + 6, 1, "group.add_member", 1, Some(&g2), json!({"member_id": p2})),
        bridge_op(47, base + 7, 1, "reltype.set", 1, Some(&contains), tv1),
        bridge_op(48, base + 8, 1, "reltype.set", 2, Some(&contains), tv2),
        // linked to G1 by an explicit write
        bridge_op(
            50,
            base + 1000,
            1,
            "relationship.set",
            2,
            Some(&legacy),
            json!({"form": "v2", "type_id": contains, "ends": ends(&g1)}),
        ),
    ];
    let pref = |n: u8, ms: u64, g: &str| {
        bridge_op(
            n,
            ms,
            2,
            "pref.set",
            1,
            None,
            json!({"device": "", "key": format!("member_subsystem:{m}"), "value": g}),
        )
    };
    let unlink = bridge_op(60, base + 2000, 1, "relationship.delete", 1, Some(&legacy), json!({}));
    let pref_g2 = pref(61, base + 3000, &g2);
    let dual_write = bridge_op(
        62,
        base + 3000,
        2,
        "relationship.set",
        2,
        Some(&legacy),
        json!({"form": "v2", "type_id": contains, "ends": ends(&g2), "migration_source": pref_g2.id}),
    );
    let explicit = bridge_op(
        63,
        base + 4000,
        3,
        "relationship.set",
        2,
        Some(&legacy),
        json!({"form": "v2", "type_id": contains, "ends": ends(&g2)}),
    );
    // An older device materializes the first pref late, at a higher clock.
    let stale_pref = pref(64, base + 900, &g1);
    let delayed_migration = bridge_op(
        65,
        base + 9000,
        4,
        "relationship.set",
        2,
        Some(&legacy),
        json!({"form": "v2", "type_id": contains, "ends": ends(&g1), "migration_source": stale_pref.id}),
    );

    // Every arrival order of the unlink and the relink batch, with and without the delayed write.
    let batch = [&unlink, &pref_g2, &dual_write, &explicit];
    let orders: [[usize; 4]; 8] = [
        [0, 1, 2, 3],
        [0, 3, 1, 2],
        [0, 3, 2, 1],
        [0, 2, 3, 1],
        [3, 2, 1, 0],
        [1, 2, 0, 3],
        [3, 0, 1, 2],
        [2, 3, 0, 1],
    ];
    for delayed in [false, true] {
        for order in orders {
            let mut ops: Vec<&chorus_core::op::Op> = setup.iter().collect();
            ops.push(&stale_pref);
            ops.extend(order.iter().map(|&i| batch[i]));
            if delayed {
                ops.insert(setup.len(), &delayed_migration);
            }
            assert!(contained_by(&ops, &m, &p2), "explicit relink to G2 is live (order {order:?}, delayed {delayed})");
            assert!(!contained_by(&ops, &m, &p1), "no G1 (order {order:?}, delayed {delayed})");

            // The incremental projector, one op at a time in this arrival order, agrees.
            let mut projector = chorus_core::projector::Projector::new();
            for k in 1..=ops.len() {
                projector.sync(ops[..k].iter().copied());
            }
            projector.materialize();
            let incremental = device_config(&projector.projection().canonical(), &acct);
            let rebuilt = device_config(&chorus_core::model::project(ops.iter().copied()).canonical(), &acct);
            assert_eq!(incremental, rebuilt, "incremental equals rebuild (order {order:?}, delayed {delayed})");
        }
    }

    // With no relink after it, the unlink holds.
    let mut ops: Vec<&chorus_core::op::Op> = setup.iter().collect();
    ops.push(&unlink);
    assert!(!contained_by(&ops, &m, &p1) && !contained_by(&ops, &m, &p2), "the unlink holds");

    // An ordinary Contains row at another id keeps its tombstone even when a newer explicit write
    // follows: only the stable bridge is relinked by link control.
    let other = id(30);
    let mut ops: Vec<chorus_core::op::Op> = setup.clone();
    ops.push(bridge_op(
        70,
        base + 1500,
        1,
        "relationship.set",
        2,
        Some(&other),
        json!({"form": "v2", "type_id": contains, "ends": ends(&g2)}),
    ));
    ops.push(bridge_op(71, base + 2000, 1, "relationship.delete", 1, Some(&other), json!({})));
    ops.push(bridge_op(
        72,
        base + 4000,
        1,
        "relationship.set",
        2,
        Some(&other),
        json!({"form": "v2", "type_id": contains, "ends": ends(&g2)}),
    ));
    ops.retain(|o| o.entity_id.as_deref() != Some(legacy.as_str()));
    let refs: Vec<&chorus_core::op::Op> = ops.iter().collect();
    assert!(!contained_by(&refs, &m, &p2), "an ordinary row's tombstone stays");
}

/// R2a1 r4 (Astra Medium, IDENTITY §3.6): the bridge is the Contains type's row at the stable id
/// with the exact pair. An Overseer row someone wrote at that id, from the member to a group, is an
/// ordinary row: its tombstone stays through later ordinary edits (with or without a `type_id`),
/// and a sourced write on it, full or sparse, is a link control that keeps its clock.
#[test]
fn a_non_contains_row_at_the_stable_id_is_no_bridge() {
    let acct = bridge_acct();
    let id = |n: u8| chorus_core::id::new_id(1_790_000_000_000, [n; 10]);
    let (m, p2, g2, pref_op) = (id(10), id(12), id(21), id(13));
    let overseer = identity::RelType::overseer(&acct).id;
    let legacy = identity::legacy_contains_id(&acct, &m);
    let ends = json!([{"role": "from", "kind": "member", "id": m}, {"role": "to", "kind": "group", "id": g2}]);
    let base = 1_790_000_100_000u64;
    let (tv1, tv2) = {
        let (_, [v1, v2]) = identity::template_patches(&acct, "overseer").unwrap();
        (v1, v2)
    };
    let setup = [
        bridge_op(40, base, 1, "member.create", 1, Some(&m), json!({"name": "m"})),
        bridge_op(42, base + 2, 1, "member.create", 1, Some(&p2), json!({"name": "p2"})),
        bridge_op(44, base + 4, 1, "group.create", 1, Some(&g2), json!({"name": "G2", "kind": "subsystem"})),
        bridge_op(46, base + 6, 1, "group.add_member", 1, Some(&g2), json!({"member_id": p2})),
        bridge_op(47, base + 7, 1, "reltype.set", 1, Some(&overseer), tv1),
        bridge_op(48, base + 8, 1, "reltype.set", 2, Some(&overseer), tv2),
        bridge_op(
            50,
            base + 1000,
            1,
            "relationship.set",
            2,
            Some(&legacy),
            json!({"form": "v2", "type_id": overseer, "ends": ends}),
        ),
    ];
    // Under ident4 the Overseer row acts: m sees the group's members.
    let sees = |ops: &[&chorus_core::op::Op]| {
        let mut cfg = device_config(&chorus_core::model::project(ops.iter().copied()).canonical(), &acct);
        cfg.release_caps = Some(IDENT4_RELEASE);
        let body = chorus_core::front_system::Front::new(acct.clone(), "Body".into());
        let system = chorus_core::front_system::System {
            layers: chorus_core::map::Map::new(),
            fronts: chorus_core::sort::map([(acct.clone(), body)]),
        };
        let presence = chorus_core::front_projection::Current { resolved: system.resolve(), system };
        let out =
            identity::resolve(&cfg, &identity::Moment { at: 1_790_000_200_000, presence: &presence, reader: None });
        let see = out.counted.value().edges.get(&identity::Effect::See).cloned().unwrap_or_default();
        see.iter().any(|e| e.from == m && e.to == p2)
    };
    let refs: Vec<&chorus_core::op::Op> = setup.iter().collect();
    assert!(sees(&refs), "the Overseer row acts under ident4");

    let delete = bridge_op(60, base + 2000, 1, "relationship.delete", 1, Some(&legacy), json!({}));
    let typed_edit = bridge_op(
        61,
        base + 4000,
        1,
        "relationship.set",
        2,
        Some(&legacy),
        json!({"form": "v2", "type_id": overseer, "ends": ends}),
    );
    let sparse_edit =
        bridge_op(62, base + 4000, 1, "relationship.set", 2, Some(&legacy), json!({"form": "v2", "ends": ends}));
    for edit in [&typed_edit, &sparse_edit] {
        let mut ops = refs.clone();
        ops.extend([&delete, edit]);
        assert!(!sees(&ops), "an ordinary row's tombstone stays through a later edit");
    }

    // A sourced write on it is an ordinary link control, full or sparse.
    let full = bridge_op(
        63,
        base + 5000,
        2,
        "relationship.set",
        2,
        Some(&legacy),
        json!({"form": "v2", "type_id": overseer, "ends": ends, "migration_source": pref_op}),
    );
    let sparse = bridge_op(
        64,
        base + 5000,
        2,
        "relationship.set",
        2,
        Some(&legacy),
        json!({"form": "v2", "ends": ends, "migration_source": pref_op}),
    );
    for sourced in [&full, &sparse] {
        let prov = identity::fold_legacy_contains_link([&setup[6], sourced]);
        assert_eq!(prov.link_op_id.as_deref(), Some(sourced.id.as_str()), "keeps its link clock");
        let projected = chorus_core::model::project(refs.iter().copied().chain([sourced]));
        let link = projected.row("relationship", &legacy).and_then(|r| r.fields.get("link_op_id")).cloned();
        assert_eq!(link, Some(json!(sourced.id)), "and so does the projected row");
    }

    // R2a1 r5 (Astra High): with a `member_subsystem:` pref, the resolver's pref competition takes
    // only the bridge. The Overseer row never consumes the pref, never inherits its target and is
    // never restored by it; the pref adds its own Contains link (at the same §3.6 id), whichever
    // clock is newer, and an unlink takes nothing from the Overseer row.
    let (p1, g1, g3) = (id(11), id(20), id(22));
    let with_g1 = [
        bridge_op(41, base + 1, 1, "member.create", 1, Some(&p1), json!({"name": "p1"})),
        bridge_op(43, base + 3, 1, "group.create", 1, Some(&g1), json!({"name": "G1", "kind": "subsystem"})),
        bridge_op(45, base + 5, 1, "group.add_member", 1, Some(&g1), json!({"member_id": p1})),
        bridge_op(49, base + 9, 1, "group.create", 1, Some(&g3), json!({"name": "G3", "kind": "subsystem"})),
    ];
    let pref = |n: u8, ms: u64, value: Value| {
        bridge_op(
            n,
            ms,
            3,
            "pref.set",
            1,
            None,
            json!({"device": "", "key": format!("member_subsystem:{m}"), "value": value}),
        )
    };
    let resolved = |ops: &[&chorus_core::op::Op]| {
        let mut cfg = device_config(&chorus_core::model::project(ops.iter().copied()).canonical(), &acct);
        cfg.release_caps = Some(IDENT4_RELEASE);
        let body = chorus_core::front_system::Front::new(acct.clone(), "Body".into());
        let system = chorus_core::front_system::System {
            layers: chorus_core::map::Map::new(),
            fronts: chorus_core::sort::map([(acct.clone(), body)]),
        };
        let presence = chorus_core::front_projection::Current { resolved: system.resolve(), system };
        let at = 1_790_000_200_000;
        let out = identity::resolve(&cfg, &identity::Moment { at, presence: &presence, reader: None });
        let see = out.counted.value().edges.get(&identity::Effect::See).cloned().unwrap_or_default();
        let pairs: Vec<(String, String)> = see.iter().map(|e| (e.from.to_string(), e.to.to_string())).collect();
        (pairs, identity::expand::row_views(&cfg, at).0)
    };
    let has = |pairs: &[(String, String)], from: &str, to: &str| pairs.iter().any(|(f, t)| f == from && t == to);
    let older = pref(70, base + 500, json!(g1));
    let newer = pref(71, base + 3000, json!(g1));
    for deleted in [false, true] {
        for (clock, pref_op) in [("older", &older), ("newer", &newer)] {
            let mut ops = refs.clone();
            ops.extend(with_g1.iter());
            if deleted {
                ops.push(&delete);
            }
            ops.push(pref_op);
            let (see, _) = resolved(&ops);
            let case = format!("deleted {deleted}, {clock} pref");
            assert_eq!(has(&see, &m, &p2), !deleted, "{case}: the Overseer row acts on its own target, or not at all");
            assert!(!has(&see, &m, &p1), "{case}: the Overseer row never takes the pref's target");
            assert!(has(&see, &p1, &m), "{case}: the pref adds its own Contains link");
        }
    }
    // A newer unlink takes nothing from the Overseer row.
    let unlink = pref(72, base + 3000, Value::Null);
    let mut ops = refs.clone();
    ops.extend(with_g1.iter());
    ops.push(&unlink);
    let (see, _) = resolved(&ops);
    assert!(has(&see, &m, &p2), "an unlink pref does not suppress the Overseer row");
    assert!(!has(&see, &p1, &m));

    // A Contains row at the stable id with an extra `to` end is no bridge either: a newer pref
    // neither retargets it nor revives it once deleted.
    let (cv1, cv2) = {
        let (_, [v1, v2]) = identity::template_patches(&acct, "contains").unwrap();
        (v1, v2)
    };
    let contains = identity::contains_type_id(&acct);
    let types = [
        bridge_op(73, base + 10, 1, "reltype.set", 1, Some(&contains), cv1),
        bridge_op(74, base + 11, 1, "reltype.set", 2, Some(&contains), cv2),
    ];
    let extra = json!([
        {"role": "from", "kind": "member", "id": m},
        {"role": "to", "kind": "group", "id": g2},
        {"role": "to", "kind": "group", "id": g3},
    ]);
    let three = bridge_op(
        75,
        base + 1000,
        1,
        "relationship.set",
        2,
        Some(&legacy),
        json!({"form": "v2", "type_id": contains, "ends": extra}),
    );
    for deleted in [false, true] {
        let mut ops: Vec<&chorus_core::op::Op> = setup[..6].iter().collect();
        ops.extend(with_g1.iter().chain(&types));
        ops.push(&three);
        if deleted {
            ops.push(&delete);
        }
        ops.push(&newer);
        let (see, views) = resolved(&ops);
        assert!(has(&see, &p1, &m) || views.iter().any(|v| v.ends.len() == 3), "the pref or the row holds m");
        for v in views.iter().filter(|v| v.id == legacy) {
            let inherited = v.ends.len() != 2 && v.ends.iter().any(|e| e.id == g1);
            assert!(!inherited, "deleted {deleted}: the three-end row never takes the pref's target: {v:?}");
            assert!(!(deleted && v.ends.len() == 3), "deleted {deleted}: the pref never revives it: {v:?}");
        }
    }
}

/// R2a1 r5 (Astra, last paragraph): a sparse sourced edit on a real stable pair targets G2 while an
/// older pref says G1. It is no §3.6 materialization (that is the whole row), so projection keeps
/// it as an explicit link control, the resolver follows it to G2 over the older pref, and the gate
/// asks ident1, because a device that reads only the pref would still see G1.
#[test]
fn a_sparse_sourced_edit_on_the_stable_pair_is_a_link_control_everywhere() {
    let acct = bridge_acct();
    let id = |n: u8| chorus_core::id::new_id(1_790_000_000_000, [n; 10]);
    let (m, p1, p2, g1, g2) = (id(10), id(11), id(12), id(20), id(21));
    let contains = identity::contains_type_id(&acct);
    let legacy = identity::legacy_contains_id(&acct, &m);
    let ends = |g: &str| json!([{"role": "from", "kind": "member", "id": m}, {"role": "to", "kind": "group", "id": g}]);
    let base = 1_790_000_100_000u64;
    let (tv1, tv2) = {
        let (_, [v1, v2]) = identity::template_patches(&acct, "contains").unwrap();
        (v1, v2)
    };
    let pref_g1 = bridge_op(
        60,
        base + 500,
        2,
        "pref.set",
        1,
        None,
        json!({"device": "", "key": format!("member_subsystem:{m}"), "value": g1}),
    );
    let ops = [
        bridge_op(40, base, 1, "member.create", 1, Some(&m), json!({"name": "m"})),
        bridge_op(41, base + 1, 1, "member.create", 1, Some(&p1), json!({"name": "p1"})),
        bridge_op(42, base + 2, 1, "member.create", 1, Some(&p2), json!({"name": "p2"})),
        bridge_op(43, base + 3, 1, "group.create", 1, Some(&g1), json!({"name": "G1", "kind": "subsystem"})),
        bridge_op(44, base + 4, 1, "group.create", 1, Some(&g2), json!({"name": "G2", "kind": "subsystem"})),
        bridge_op(45, base + 5, 1, "group.add_member", 1, Some(&g1), json!({"member_id": p1})),
        bridge_op(46, base + 6, 1, "group.add_member", 1, Some(&g2), json!({"member_id": p2})),
        bridge_op(47, base + 7, 1, "reltype.set", 1, Some(&contains), tv1),
        bridge_op(48, base + 8, 1, "reltype.set", 2, Some(&contains), tv2),
        pref_g1.clone(),
        // §3.6's materialization of that pref: the whole row, a pref copy.
        bridge_op(
            61,
            base + 600,
            2,
            "relationship.set",
            2,
            Some(&legacy),
            json!({"form": "v2", "type_id": contains, "ends": ends(&g1), "migration_source": pref_g1.id}),
        ),
    ];
    let sparse = bridge_op(
        62,
        base + 700,
        4,
        "relationship.set",
        2,
        Some(&legacy),
        json!({"form": "v2", "ends": ends(&g2), "migration_source": pref_g1.id}),
    );
    let all: Vec<&chorus_core::op::Op> = ops.iter().chain([&sparse]).collect();

    // The materialization alone is a pref copy everywhere: no link clock, no capability.
    let copy_only: Vec<&chorus_core::op::Op> = ops.iter().collect();
    let release: &[&str] =
        &[chorus_core::sync::CAP_SEAL1, chorus_core::sync::CAP_IDENT1, chorus_core::sync::CAP_IDENT2];
    assert!(!chorus_core::sync::needs_for(copy_only.iter().copied(), release).contains(&"ident1".to_string()));
    assert_eq!(identity::fold_legacy_contains_link([&ops[10]]).link_hlc, None);

    // Projection: the sparse sourced edit is the winning explicit link control, to G2.
    let prov = identity::fold_legacy_contains_link([&ops[10], &sparse]);
    assert_eq!(prov.link_op_id.as_deref(), Some(sparse.id.as_str()));
    assert_eq!(prov.explicit_ends, Some(ends(&g2)));
    // Resolver: the row's link clock is newer than the pref's, so the row holds m in G2.
    let cfg = device_config(&chorus_core::model::project(all.iter().copied()).canonical(), &acct);
    let body = chorus_core::front_system::Front::new(acct.clone(), "Body".into());
    let system = chorus_core::front_system::System {
        layers: chorus_core::map::Map::new(),
        fronts: chorus_core::sort::map([(acct.clone(), body)]),
    };
    let presence = chorus_core::front_projection::Current { resolved: system.resolve(), system };
    let out = identity::resolve(&cfg, &identity::Moment { at: 1_790_000_200_000, presence: &presence, reader: None });
    let see = out.counted.value().edges.get(&identity::Effect::See).cloned().unwrap_or_default();
    assert!(see.iter().any(|e| e.from == p2 && e.to == m), "the resolver follows the explicit G2");
    assert!(!see.iter().any(|e| e.from == p1 && e.to == m), "not the older pref's G1");
    // Gate: a pref-only reader would see G1, so the account needs ident1.
    assert!(
        chorus_core::sync::needs_for(all.iter().copied(), release).contains(&"ident1".to_string()),
        "a sourced write that is no pref copy needs ident1"
    );
}

/// R2a1 r2 (Fox L1): a v1 `relationship.set` that wins link control states the row's ends in its
/// own fields; the older v2 `ends` it outranks no longer speak for the row.
#[test]
fn a_winning_v1_relink_is_not_overruled_by_older_v2_ends() {
    let acct = bridge_acct();
    let id = |n: u8| chorus_core::id::new_id(1_790_000_000_000, [n; 10]);
    let (a, b, c, ty, row) = (id(10), id(11), id(12), id(30), id(31));
    let base = 1_790_000_100_000u64;
    let peers = |x: &str, y: &str| json!([{"role": "peer", "kind": "member", "id": x}, {"role": "peer", "kind": "member", "id": y}]);
    let ops = [
        bridge_op(40, base, 1, "member.create", 1, Some(&a), json!({"name": "a"})),
        bridge_op(41, base + 1, 1, "member.create", 1, Some(&b), json!({"name": "b"})),
        bridge_op(42, base + 2, 1, "member.create", 1, Some(&c), json!({"name": "c"})),
        bridge_op(43, base + 3, 1, "reltype.set", 1, Some(&ty), json!({"name": "Friend", "is_symmetric": true})),
        bridge_op(
            50,
            base + 1000,
            1,
            "relationship.set",
            2,
            Some(&row),
            json!({"form": "v2", "type_id": ty, "ends": peers(&a, &b)}),
        ),
        bridge_op(
            51,
            base + 2000,
            2,
            "relationship.set",
            1,
            Some(&row),
            json!({"type_id": ty, "from_member_id": a, "to_kind": "member", "to_id": c}),
        ),
    ];
    let ends_of = |ops: &[chorus_core::op::Op]| {
        let cfg = device_config(&chorus_core::model::project(ops.iter()).canonical(), &acct);
        let r = cfg.relations.iter().find(|r| r.id == row).expect("row");
        let mut ids: Vec<String> = r.ends.iter().map(|e| e.id.clone()).collect();
        ids.sort();
        ids
    };
    let mut want = vec![a.clone(), c.clone()];
    want.sort();
    assert_eq!(ends_of(&ops), want, "the winning v1 write names a and c");
    // The v2 write still wins when it is the newer control.
    let mut newer_v2 = ops.to_vec();
    newer_v2.push(bridge_op(
        52,
        base + 3000,
        1,
        "relationship.set",
        2,
        Some(&row),
        json!({"form": "v2", "ends": peers(&a, &b)}),
    ));
    let mut want = vec![a.clone(), b.clone()];
    want.sort();
    assert_eq!(ends_of(&newer_v2), want);
}

/// R2a2 (Astra's R2a1 r4 Medium): pair arity does not depend on arrival order. A Contains row with
/// one `from` member and two `to` groups is admitted when it arrives before the Contains type
/// (nothing to check it against yet). Once the pair type is there it must give nothing, exactly as
/// when the type came first and admission refused it, on every device: the resolver asks the same
/// shape rule as admission (`identity::ends_fit_type`). A group-arity type (Overseer) takes the same
/// three ends and acts for every target. Fed in both orders, incrementally and as a rebuild.
#[test]
fn pair_arity_is_checked_against_the_type_whatever_arrived_first() {
    let acct = bridge_acct();
    let id = |n: u8| chorus_core::id::new_id(1_790_000_000_000, [n; 10]);
    let (m, p1, p2, g1, g2, row) = (id(10), id(11), id(12), id(21), id(22), id(30));
    let base = 1_790_000_100_000u64;
    let three = |a: &str, b: &str, c: &str| {
        json!([
            {"role": "from", "kind": "member", "id": a},
            {"role": "to", "kind": "group", "id": b},
            {"role": "to", "kind": "group", "id": c},
        ])
    };
    let world = [
        bridge_op(40, base, 1, "member.create", 1, Some(&m), json!({"name": "m"})),
        bridge_op(41, base + 1, 1, "member.create", 1, Some(&p1), json!({"name": "p1"})),
        bridge_op(42, base + 2, 1, "member.create", 1, Some(&p2), json!({"name": "p2"})),
        bridge_op(43, base + 3, 1, "group.create", 1, Some(&g1), json!({"name": "G1", "kind": "subsystem"})),
        bridge_op(44, base + 4, 1, "group.create", 1, Some(&g2), json!({"name": "G2", "kind": "subsystem"})),
        bridge_op(45, base + 5, 1, "group.add_member", 1, Some(&g1), json!({"member_id": p1})),
        bridge_op(46, base + 6, 1, "group.add_member", 1, Some(&g2), json!({"member_id": p2})),
    ];
    // Group-only pairs expand on both sides, with no member mirror. The group ids alone
    // do not require ident4. The type's see effect does.
    for directional in [true, false] {
        let ty = id(31);
        let draft = json!({"type":{"directional":directional,"is_symmetric":!directional},
            "kind":"group","id":g1,"targets":[{"kind":"group","id":g2}],
            "type_id":ty,"visibility":{"mode":"private"}});
        let plan: Value = serde_json::from_str(&chorus_core::api::relationship_picker(&draft.to_string())).unwrap();
        let link = bridge_op(52, base + 9, 1, "relationship.set", 2, Some(&row), plan["patches"][0].clone());
        let release = &["ident4"];
        assert!(chorus_core::sync::needs_for([&link], release).is_empty());
        let ops = [
            bridge_op(
                50,
                base + 7,
                1,
                "reltype.set",
                1,
                Some(&ty),
                json!({"name":"Neighbors","is_symmetric":!directional}),
            ),
            bridge_op(
                51,
                base + 8,
                1,
                "reltype.set",
                2,
                Some(&ty),
                json!({"directional":directional,
                "see":if directional {"forward"} else {"both"}}),
            ),
            link,
        ];
        let refs: Vec<_> = world.iter().chain(&ops).collect();
        assert_eq!(chorus_core::sync::needs_for(refs.iter().copied(), release), ["ident4"]);
        assert!(contained_by(&refs, &p2, &p1));
        assert_eq!(contained_by(&refs, &p1, &p2), !directional);
    }
    // the control: the same Contains type with a two-end row at another id acts
    {
        let (ty, [v1, v2]) = identity::template_patches(&acct, "contains").unwrap();
        let two = json!([{"role": "from", "kind": "member", "id": m}, {"role": "to", "kind": "group", "id": g1}]);
        let ops: Vec<chorus_core::op::Op> = world
            .iter()
            .cloned()
            .chain([
                bridge_op(50, base + 100, 1, "reltype.set", 1, Some(&ty), v1),
                bridge_op(51, base + 101, 1, "reltype.set", 2, Some(&ty), v2),
                bridge_op(
                    60,
                    base + 50,
                    1,
                    "relationship.set",
                    2,
                    Some(&row),
                    json!({"form": "v2", "type_id": ty, "ends": two}),
                ),
            ])
            .collect();
        let refs: Vec<&chorus_core::op::Op> = ops.iter().collect();
        assert!(contained_by(&refs, &m, &p1), "a two-end Contains row acts: p1 sees m");
    }
    for template in ["contains", "overseer"] {
        let (ty, [v1, v2]) = identity::template_patches(&acct, template).unwrap();
        let type_ops = [
            bridge_op(50, base + 100, 1, "reltype.set", 1, Some(&ty), v1),
            bridge_op(51, base + 101, 1, "reltype.set", 2, Some(&ty), v2),
        ];
        let row_op = bridge_op(
            60,
            base + 50,
            1,
            "relationship.set",
            2,
            Some(&row),
            json!({"form": "v2", "type_id": ty, "ends": three(&m, &g1, &g2)}),
        );
        let row_first: Vec<&chorus_core::op::Op> = world.iter().chain([&row_op]).chain(&type_ops).collect();
        let type_first: Vec<&chorus_core::op::Op> = world.iter().chain(&type_ops).chain([&row_op]).collect();
        for (order, ops) in [("row first", &row_first), ("type first", &type_first)] {
            // the device's log in this arrival order, and the same log rebuilt in the other order
            let reversed: Vec<&chorus_core::op::Op> = ops.iter().rev().copied().collect();
            for (how, prefix) in [("as it arrived", ops.as_slice()), ("rebuilt in reverse", reversed.as_slice())] {
                let cfg = device_config(&chorus_core::model::project(prefix.iter().copied()).canonical(), &acct);
                let found = cfg.relations.iter().find(|r| r.id == row).expect("the row is projected");
                let t = cfg.types.get(&ty).expect("the type is projected");
                let fits = identity::ends_fit_type(t, &found.ends);
                let (rows, _) = identity::expand::row_views(&cfg, 1_790_000_200_000);
                let live = rows.iter().any(|r| r.id == row);
                match template {
                    "contains" => {
                        assert!(!fits, "{order}, {how}: three ends never fit a pair type");
                        assert!(!live, "{order}, {how}: a three-end row of the pair type gives nothing");
                        assert!(
                            !contained_by(prefix, &m, &p1) && !contained_by(prefix, &m, &p2),
                            "{order}, {how}: no Contains effect for either target"
                        );
                    }
                    _ => {
                        assert!(fits && live, "{order}, {how}: a group-arity type takes all three ends");
                    }
                }
            }
        }
    }
}

/// The shape rule itself, case by case: pair arity, roles against symmetry and direction, allowed
/// kinds per role, and an untyped (v1) type that limits nothing.
#[test]
fn ends_fit_type_is_the_one_shape_rule() {
    use identity::{End, EndKind, EndRole};
    for directional in [true, false] {
        let ty = RelType {
            id: "neighbors".into(),
            arity: Some("pair".into()),
            is_symmetric: !directional,
            directional,
            ends: if directional { json!({"from":["group"],"to":["group"]}) } else { json!({"peer":["group"]}) },
            ..RelType::default()
        };
        let input = json!({"type":ty,"type_id":ty.id,"id":"garden","kind":"group",
            "targets":[{"kind":"group","id":"hill"}]});
        let output: Value = serde_json::from_str(&chorus_core::api::relationship_picker(&input.to_string())).unwrap();
        let patch = &output["patches"][0];
        assert_eq!(patch["form"], "v2");
        assert!(patch.get("from_member_id").is_none());
        let ends: Vec<End> = serde_json::from_value(patch["ends"].clone()).unwrap();
        assert!(identity::ends_fit_type(&ty, &ends));
        assert_eq!(ends[0].role, if directional { EndRole::From } else { EndRole::Peer });
        assert_eq!(ends[1].role, if directional { EndRole::To } else { EndRole::Peer });
    }
    let end = |role, kind, id: &str| End { role, kind, id: id.into() };
    let contains = RelType::contains();
    let pair = [end(EndRole::From, EndKind::Member, "m"), end(EndRole::To, EndKind::Group, "g")];
    assert!(identity::ends_fit_type(&contains, &pair));
    let three = [
        end(EndRole::From, EndKind::Member, "m"),
        end(EndRole::To, EndKind::Group, "g"),
        end(EndRole::To, EndKind::Group, "h"),
    ];
    assert!(!identity::ends_fit_type(&contains, &three), "pair arity");
    let to_member = [end(EndRole::From, EndKind::Member, "m"), end(EndRole::To, EndKind::Member, "n")];
    assert!(!identity::ends_fit_type(&contains, &to_member), "a kind the role does not allow");
    let peers = [end(EndRole::Peer, EndKind::Member, "a"), end(EndRole::Peer, EndKind::Member, "b")];
    assert!(!identity::ends_fit_type(&contains, &peers), "peer ends on a directional type");
    let dual = RelType::dual("acct");
    assert!(identity::ends_fit_type(&dual, &peers));
    assert!(!identity::ends_fit_type(&dual, &to_member), "from/to ends on a symmetric type");
    let three_peers = [
        end(EndRole::Peer, EndKind::Member, "a"),
        end(EndRole::Peer, EndKind::Member, "b"),
        end(EndRole::Peer, EndKind::Member, "c"),
    ];
    assert!(identity::ends_fit_type(&dual, &three_peers), "a group-arity type takes three");
    // a v1 type: no arity and no allowed kinds; not symmetric, so read from → to
    let v1 = RelType {
        id: "t".into(),
        is_symmetric: false,
        directional: identity::directional_or_default(None, false),
        ..RelType::default()
    };
    assert!(identity::ends_fit_type(&v1, &to_member) && identity::ends_fit_type(&v1, &three));
    assert!(!identity::ends_fit_type(&v1, &peers), "an unset direction on an asymmetric type is from → to");
}

/// R2a2 (IDENTITY §3.2's table, ENCRYPTION §2.2): the prefs the server's identity loader reads stay
/// plain once accounts seal, so the server enforces what devices resolve: `chat_exclude:<channel>`,
/// `identity.fronting_layers`, `identity.limit`. The match is exact: a longer key is content.
#[test]
fn the_identity_loaders_prefs_stay_plain() {
    use chorus_core::seal::classes::server_reads_pref;
    for key in ["chat_exclude:ch1", "identity.fronting_layers", "identity.limit", "member_subsystem:m"] {
        assert!(server_reads_pref(key), "{key} is read by the server");
    }
    for key in ["identity.limits", "identity.fronting_layers_x", "chat_excluded:ch1", "view.active"] {
        assert!(!server_reads_pref(key), "{key} is content");
    }
}
