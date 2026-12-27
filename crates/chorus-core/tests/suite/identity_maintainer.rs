//! I3m (IDENTITY §4.5): a member who ended, and the maintainer their remap names. The maintainer counts as the
//! listed member of a private chat that would otherwise close, and nowhere else.
use chorus_core::front_projection::Current;
use chorus_core::front_system::System;
use chorus_core::identity::access::{self, ChatAccess, Chats, Kept, Readers, Speakers};
use chorus_core::identity::lineage::{self, Remap};
use chorus_core::identity::{self, Config, Moment};
use chorus_core::speaker::{self, Autoproxy, FrontPool, Fronter, SpeakerContext};
use proptest::prelude::*;
use serde_json::{Value, json};

const MEMBERS: [&str; 6] = ["kai", "june", "mox", "ned", "ivy", "rin"];

fn s(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|x| (*x).to_string()).collect()
}

/// `kind` is `id>heir,heir` (replaced) or `id` alone (ended).
fn remap(id: &str, at: i64, entries: &[&str], maintainer: Option<&str>) -> Value {
    let entries: Vec<Value> = entries
        .iter()
        .enumerate()
        .map(|(i, e)| match e.split_once('>') {
            Some((from, to)) => json!({"id": format!("e{i}"), "from": [from],
                "to": to.split(',').collect::<Vec<_>>(), "mode": "replaced"}),
            None => json!({"id": format!("e{i}"), "from": [e], "to": [], "mode": "ended"}),
        })
        .collect();
    json!({"id": id, "effective_at": at, "scope": "partial", "entries": entries, "maintainer": maintainer})
}

fn config(remaps: Vec<Value>) -> Config {
    let members: serde_json::Map<String, Value> = MEMBERS.iter().map(|m| (m.to_string(), json!({"id": m}))).collect();
    serde_json::from_value(json!({"account_id": "acct", "members": members, "lineage": {"remaps": remaps}})).unwrap()
}

fn dm(listed: &[&str]) -> Chats {
    chats("dm", listed)
}

fn chats(space: &str, listed: &[&str]) -> Chats {
    serde_json::from_value(chats_json(space, listed)).unwrap()
}

fn chats_json(space: &str, listed: &[&str]) -> Value {
    json!({"c": {"id": "c", "kind": "member_dm", "space": space, "listed": listed}})
}

fn front(ids: &[&str]) -> Current {
    let own: Vec<Value> = ids
        .iter()
        .map(|m| json!({"subject_type": "member", "subject_id": m, "layer_id": "front", "is_primary": false}))
        .collect();
    let system: System = serde_json::from_value(json!({"layers": {}, "fronts": {"acct": {"id": "acct", "name": "Body",
        "own": own, "authorship_layers": null, "notification_layers": null}}}))
    .unwrap();
    Current { resolved: system.resolve(), system }
}

fn ask<T>(cfg: &Config, here: &[&str], at: i64, f: impl FnOnce(&identity::expand::Counted) -> T) -> T {
    let presence = front(here);
    f(identity::resolve(cfg, &Moment { at, presence: &presence, reader: None }).counted.value())
}

fn chat(cfg: &Config, chats: &Chats, here: &[&str], at: i64) -> ChatAccess {
    ask(cfg, here, at, |c| access::chat(cfg, c, chats, "c", None))
}

fn kept(cfg: &Config, listed: &[&str], at: i64) -> Vec<String> {
    let a = chat(cfg, &dm(listed), &[], at);
    assert_eq!(a.closed_for_us, a.kept.is_empty(), "closed exactly when nobody keeps it");
    a.kept
}

fn relation(from: &str, to: &str, effects: Value) -> (Value, Value) {
    (
        json!({"id": "bond", "directional": true, "effects": effects}),
        json!({"id": "row", "type_id": "bond", "created_seq": 1, "ends": [
            {"role": "from", "kind": "member", "id": from}, {"role": "to", "kind": "member", "id": to}]}),
    )
}

fn with_relation(mut cfg: Config, (ty, row): (Value, Value)) -> Config {
    cfg.types.insert("bond".into(), serde_json::from_value(ty).unwrap());
    cfg.relations.push(serde_json::from_value(row).unwrap());
    cfg.release_caps = Some(&[chorus_core::sync::CAP_IDENT4]);
    cfg
}

#[test]
fn maintainer_access_and_non_relation_inheritance() {
    let ended = |m| config(vec![remap("r", 100, &["kai"], m)]);
    for space in ["dm", "internal"] {
        let room = chats(space, &["kai"]);
        let closed = chat(&ended(None), &room, &["mox"], 200);
        assert!(closed.closed_for_us && closed.kept.is_empty() && !closed.visible);
        let open = chat(&ended(Some("mox")), &room, &["mox"], 200);
        assert!(open.visible && !open.closed_for_us, "{space}");
        assert_eq!(open.kept, s(&["mox"]));
        assert_eq!(
            serde_json::to_value(&open.why).unwrap(),
            json!([{"listed": {"chat": "c", "member": "kai"}},
                {"lineage": {"remap": "r", "entry": "e0", "from": "kai"}}, {"maintainer": {"remap": "r"}}])
        );
        assert!(!chat(&ended(Some("mox")), &room, &["ivy"], 200).visible, "open only while the maintainer is here");
        assert_eq!(chat(&ended(Some("mox")), &room, &["kai"], 50).kept, s(&["kai"]), "before the remap");
    }
    let cfg = ended(Some("mox"));
    ask(&cfg, &["mox"], 200, |c| {
        assert!(access::may_speak(&cfg, c, &dm(&["kai"]), "c", "mox"));
        assert!(!access::may_speak(&cfg, c, &dm(&["kai"]), "c", "ivy"));
        let policy = access::server_chat_policy(&cfg, c, &dm(&["kai"]), "c");
        assert!(matches!(policy.kept, Kept::Members(_)) && matches!(policy.speakers, Speakers::Members(_)));
        let listed = s(&["kai"]);
        use access::{ChannelKind::MemberDm, SpaceKind::Dm};
        assert!(access::kept_open(&cfg, c, "c", Dm, MemberDm, &listed, |m| m == "mox"));
        assert!(!access::kept_open(&cfg, c, "c", Dm, MemberDm, &listed, |m| m == "ivy"));
        // Messages kept to the ended member, and everything else read through lineage, stay with nobody.
        assert_eq!(access::audience(&cfg, c, Some(&listed)), Readers::Only(Vec::new()));
        assert!(lineage::resolve_current(&cfg.lineage, &listed, 200).is_empty());
        assert!(lineage::ancestors(&cfg.lineage, "mox", 200).is_empty(), "no notification rule is inherited");
    });
    // The ended member's own relation gives the maintainer nothing; the maintainer's own still act.
    let through_kai = with_relation(cfg.clone(), relation("ivy", "kai", json!({"see": "forward", "act": "forward"})));
    assert_eq!(kept(&through_kai, &["kai"], 200), s(&["mox"]));
    let through_mox = with_relation(cfg, relation("ivy", "mox", json!({"see": "forward", "act": "forward"})));
    assert_eq!(chat(&through_mox, &dm(&["kai"]), &["ivy"], 200).speakers, s(&["mox", "ivy"]));
}

#[test]
fn another_listed_member_leaves_no_room_for_the_maintainer() {
    let cfg = config(vec![remap("r", 100, &["kai"], Some("mox")), remap("r2", 200, &["june"], Some("ned"))]);
    assert_eq!(kept(&cfg, &["kai", "june"], 150), s(&["june"]));
    assert_eq!(kept(&cfg, &["kai", "june"], 250), s(&["mox", "ned"]), "each ended member's own maintainer");
    // One heir of a split still there is somebody too.
    let split = config(vec![remap("r", 100, &["kai>ivy,rin"], None), remap("r2", 200, &["ivy"], Some("mox"))]);
    assert_eq!(kept(&split, &["kai"], 250), s(&["rin"]));
}

#[test]
fn the_maintainer_follows_remaps_and_never_returns_to_an_ended_member() {
    let end = || remap("r", 100, &["kai"], Some("mox"));
    // Replaced later or earlier, the maintainer reads as who they are now.
    for at in [50, 200] {
        let cfg = config(vec![end(), remap("r2", at, &["mox>ned"], None)]);
        assert_eq!(kept(&cfg, &["kai"], 300), s(&["ned"]), "remapped at {at}");
    }
    // Ended themselves: whoever maintains for them, with every step in the reasons.
    let cfg = config(vec![end(), remap("r2", 200, &["mox"], Some("ned"))]);
    assert_eq!(kept(&cfg, &["kai"], 300), s(&["ned"]));
    let why = serde_json::to_value(chat(&cfg, &dm(&["kai"]), &[], 300).why).unwrap();
    assert_eq!(why[2], json!({"maintainer": {"remap": "r"}}));
    assert_eq!(why[3], json!({"lineage": {"remap": "r2", "entry": "e0", "from": "mox"}}));
    assert_eq!(why[4], json!({"maintainer": {"remap": "r2"}}));
    assert!(kept(&config(vec![end(), remap("r2", 200, &["mox"], None)]), &["kai"], 300).is_empty());
    // A and M each maintain the other: closed, not a loop.
    assert!(kept(&config(vec![end(), remap("r2", 200, &["mox"], Some("kai"))]), &["kai"], 300).is_empty());
    // A maintainer who is ended in the same remap, or who later reads as the ended member.
    assert!(kept(&config(vec![remap("r", 100, &["kai", "mox"], Some("mox"))]), &["kai"], 300).is_empty());
    assert!(kept(&config(vec![end(), remap("r2", 200, &["mox>kai"], None)]), &["kai"], 300).is_empty());
    assert_eq!(kept(&config(vec![end(), remap("r2", 200, &["mox>kai,ned"], None)]), &["kai"], 300), s(&["ned"]));
    // Reversal and `until_at` give the chat back to the member.
    let mut reversed = end();
    reversed["reversed"] = json!(true);
    assert_eq!(kept(&config(vec![reversed]), &["kai"], 300), s(&["kai"]));
    let mut bounded = end();
    bounded["until_at"] = json!(250);
    assert_eq!(kept(&config(vec![bounded.clone()]), &["kai"], 249), s(&["mox"]));
    assert_eq!(kept(&config(vec![bounded]), &["kai"], 250), s(&["kai"]));
}

/// Only a member of ours who exists and is not deleted can stand in; whoever cannot leaves it to the next one.
#[test]
fn an_unavailable_maintainer_keeps_nothing_open() {
    let without = |mut cfg: Config, gone: &str, how: &str| {
        match how {
            "unknown" => drop(cfg.members.remove(gone)),
            "deleted" => cfg.members.get_mut(gone).unwrap().deleted = true,
            _ => cfg.members.get_mut(gone).unwrap().archived = true,
        }
        cfg
    };
    let end = || remap("r", 100, &["kai"], Some("mox"));
    for how in ["unknown", "deleted"] {
        // the only candidate: closed for us in both kinds of chat, whoever is here
        let cfg = without(config(vec![end()]), "mox", how);
        assert!(kept(&cfg, &["kai"], 200).is_empty(), "{how}");
        for space in ["dm", "internal"] {
            let a = chat(&cfg, &chats(space, &["kai"]), &["mox"], 200);
            assert!(a.closed_for_us && !a.visible && a.speakers.is_empty(), "{how}, {space}");
        }
        // beside another ended member whose chain goes one deeper: that one decides, whichever is asked first
        let deeper = [remap("r2", 100, &["june"], Some("ned")), remap("r3", 150, &["ned"], Some("ivy"))];
        let cfg = without(config(vec![end(), deeper[0].clone(), deeper[1].clone()]), "mox", how);
        assert_eq!(kept(&cfg, &["kai", "june"], 200), s(&["ivy"]), "{how}");
        assert_eq!(kept(&cfg, &["june", "kai"], 200), s(&["ivy"]), "{how}");
        // on the way to somebody they may be gone: who they read as now is asked
        let cfg = without(config(vec![end(), remap("r2", 200, &["mox>ned"], None)]), "mox", how);
        assert_eq!(kept(&cfg, &["kai"], 300), s(&["ned"]), "{how}");
        let cfg = without(config(vec![end(), remap("r2", 200, &["mox"], Some("ned"))]), "mox", how);
        assert_eq!(kept(&cfg, &["kai"], 300), s(&["ned"]), "{how}");
        // one of two heirs
        let cfg = without(config(vec![end(), remap("r2", 200, &["mox>ivy,ned"], None)]), "ivy", how);
        assert_eq!(kept(&cfg, &["kai"], 300), s(&["ned"]), "{how}");
        // the preview says what the chat will do, not what the remap hoped for
        let (presence, inputs) = (front(&[]), Default::default());
        let m = Moment { at: 300, presence: &presence, reader: None };
        let r: Remap = serde_json::from_value(end()).unwrap();
        let p = identity::remap::preview(&without(config(vec![]), "mox", how), &m, &dm(&["kai"]), &inputs, &r);
        let p = serde_json::to_value(p).unwrap();
        assert_eq!((&p["dangling"][0]["fate"], &p["gains"]), (&json!("no_longer_present"), &json!([])), "{how}");
        // and nobody is replaced there by whoever they are to read as from now on: the chat was closed
        let r: Remap = serde_json::from_value(remap("r2", 200, &["mox>ned"], None)).unwrap();
        let p = identity::remap::preview(&without(config(vec![end()]), "mox", how), &m, &dm(&["kai"]), &inputs, &r);
        let p = serde_json::to_value(p).unwrap();
        assert_eq!((&p["dangling"], p["gains"].as_array().unwrap().len()), (&json!([]), 1), "{how}: {p}");
    }
    // archived is no reason, as for a member the chat lists
    let cfg = without(config(vec![end()]), "mox", "archived");
    assert_eq!(kept(&cfg, &["kai"], 200), s(&["mox"]));
    assert_eq!(kept(&cfg, &["mox"], 200), s(&["mox"]));
}

#[test]
fn a_maintainer_takes_no_exclusion_rule_or_latch() {
    let mut cfg = config(vec![remap("r", 100, &["kai"], Some("mox"))]);
    cfg.prefs.chat_exclude = serde_json::from_value(json!({"c": ["kai"]})).unwrap();
    assert!(chat(&cfg, &dm(&["kai"]), &["mox"], 200).visible, "kai's exclusion does not become mox's");
    cfg.prefs.chat_exclude = serde_json::from_value(json!({"c": ["mox"]})).unwrap();
    let own = chat(&cfg, &dm(&["kai"]), &["mox"], 200);
    assert!(!own.visible && own.speakers.is_empty(), "mox's own exclusion holds");
    for ctx in [
        SpeakerContext { mode: Autoproxy::Member, member: Some("kai".into()), ..Default::default() },
        SpeakerContext { mode: Autoproxy::Latch, last_authors: s(&["kai"]), ..Default::default() },
    ] {
        let ctx = SpeakerContext { members: s(&MEMBERS), ..ctx };
        assert!(speaker::default_speaker_over(&ctx, &cfg.lineage, 200, FrontPool::Current).is_empty());
    }
}

#[test]
fn a_kept_chat_defaults_to_the_maintainer() {
    let cfg = config(vec![remap("r", 100, &["kai"], Some("mox"))]);
    let who = |here: &[&str]| {
        let fronting =
            here.iter().map(|m| Fronter { member_id: (*m).into(), is_primary: false, level: "front".into() }).collect();
        let ctx = SpeakerContext {
            mode: Autoproxy::Member,
            member: Some("kai".into()),
            members: chat(&cfg, &dm(&["kai"]), here, 200).speakers,
            fronting,
            ..Default::default()
        };
        speaker::default_speaker_over(&ctx, &cfg.lineage, 200, FrontPool::Current)
    };
    assert_eq!(who(&["ivy", "mox"]), s(&["mox"]));
    assert!(who(&["ivy"]).is_empty());
}

#[test]
fn preview_names_the_maintainer() {
    let preview = |cfg: &Config, r: Value| -> Value {
        let mut chats = dm(&["kai"]);
        chats.insert(
            "both".into(),
            serde_json::from_value(json!({"id": "both", "kind": "member_dm", "space": "internal",
            "listed": ["kai", "june"]}))
            .unwrap(),
        );
        let r: Remap = serde_json::from_value(r).unwrap();
        let (presence, inputs) = (front(&[]), Default::default());
        let m = Moment { at: 300, presence: &presence, reader: None };
        serde_json::to_value(identity::remap::preview(cfg, &m, &chats, &inputs, &r)).unwrap()
    };
    let p = preview(&config(vec![]), remap("r", 100, &["kai"], Some("mox")));
    assert_eq!(p["dangling"], json!([{"what": "private_chat", "id": "c", "members": ["kai"], "fate": "maintainer"}]));
    assert_eq!(p["gains"], json!([{"heir": "mox", "what": "private_chat", "id": "c", "via": "kai"}]));
    let p = preview(&config(vec![]), remap("r", 100, &["kai"], None));
    assert_eq!(p["dangling"][0]["fate"], "no_longer_present");
    // Ending the maintainer hands the chat on; a remap that leaves them alone says nothing about it.
    let kept = config(vec![remap("r", 100, &["kai"], Some("mox"))]);
    let p = preview(&kept, remap("r2", 200, &["mox"], Some("ned")));
    assert_eq!(p["dangling"], json!([{"what": "private_chat", "id": "c", "members": ["mox"], "fate": "maintainer"}]));
    assert_eq!(p["conflicts"], json!([{"kind": "overlap", "remap": "r", "members": ["mox"]}]));
    let p = preview(&kept, remap("r2", 200, &["ivy"], Some("mox")));
    assert_eq!(
        (&p["dangling"], &p["conflicts"]),
        (&json!([]), &json!([])),
        "one maintainer for two remaps is no clash"
    );
    let p = preview(&kept, remap("r2", 200, &["ivy"], Some("kai")));
    assert_eq!(p["conflicts"], json!([{"kind": "overlap", "remap": "r", "members": ["kai"]}]));
}

/// D-545: the effect preview looks only at what hangs together with the edited row; a chat kept by the maintainer
/// hangs together with them, though it lists only the ended member.
#[test]
fn the_effect_preview_finds_a_chat_through_its_maintainer() {
    let preview = |maintainer: Option<&str>| -> Value {
        let cfg = config(vec![remap("r", 100, &["kai"], maintainer)]);
        let (ty, row) = relation("ivy", "mox", json!({"see": "forward"}));
        let mut cfg = json!({"config": cfg});
        cfg["config"]["types"] = json!({"bond": ty});
        let moment = json!({"at": 200, "names": {"c": "Kept room"}, "chats": chats_json("dm", &["kai"])});
        let out = chorus_core::api::identity_preview_relation(&cfg.to_string(), &moment.to_string(), &row.to_string());
        serde_json::from_str(&out.unwrap()).unwrap()
    };
    let open = preview(Some("mox"));
    assert!(open["gains"].to_string().contains("Kept room"), "{open}");
    assert!(!preview(None).to_string().contains("Kept room"));
}

/// Remaps of the six members at random, each perhaps with a maintainer.
fn lineages() -> impl Strategy<Value = Vec<Value>> {
    let one = (0usize..6, proptest::collection::vec(0usize..6, 0..3), proptest::option::of(0usize..6), any::<bool>());
    proptest::collection::vec(one, 1..6).prop_map(|all| {
        let named = |i: &usize| MEMBERS[*i];
        all.iter()
            .enumerate()
            .map(|(n, (from, to, maintainer, second))| {
                let to: Vec<&str> = to.iter().map(named).collect();
                let first =
                    if to.is_empty() { named(from).into() } else { format!("{}>{}", named(from), to.join(",")) };
                let mut entries = vec![first.as_str()];
                if *second {
                    entries.push(MEMBERS[(from + 1) % 6]);
                }
                remap(&format!("r{n}"), 100 + n as i64, &entries, maintainer.as_ref().map(named))
            })
            .collect()
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Without a maintainer an answer is what it always was; with one, only a chat that would have
    /// closed changes, and never to somebody who has ended.
    #[test]
    fn a_maintainer_changes_only_a_chat_that_would_close(
        remaps in lineages(), listed in proptest::collection::vec(0usize..6, 1..4), here in 0usize..6,
    ) {
        let bare: Vec<Value> = remaps.iter().cloned().map(|mut r| { r["maintainer"] = Value::Null; r }).collect();
        let (with, without) = (config(remaps), config(bare));
        let listed: Vec<&str> = listed.iter().map(|i| MEMBERS[*i]).collect();
        let heirs = lineage::resolve_current(&with.lineage, &s(&listed), 500);
        for space in ["dm", "internal", "shared"] {
            let room = chats(space, &listed);
            let ask = |cfg: &Config| chat(cfg, &room, &[MEMBERS[here]], 500);
            let (new, old) = (ask(&with), ask(&without));
            if !old.closed_for_us {
                prop_assert_eq!(&new, &old);
                continue;
            }
            prop_assert!(heirs.is_empty());
            prop_assert_eq!(new.closed_for_us, new.kept.is_empty());
            for id in &new.kept {
                prop_assert!(!lineage::resolve(&with.lineage, id, 0, 500, lineage::Reading::Current).ended);
            }
        }
    }
}
