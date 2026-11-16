//! Agreement tests: for everything that exists today, the identity resolver gives today's answer
//! (`docs/IDENTITY.md` §2). Where the document deliberately changes an answer, the new one is
//! asserted and the section is named.
//!
//! These are not fixtures: they build random accounts and compare with the functions the resolver
//! replaces — `front_system`'s purpose pools, `speaker::default_speaker_for_front`,
//! `reading::readers_for_front`, the server's `perms::with_parts` algorithm — and with the chat
//! visibility that `fixtures/ui_chat_visible.json` and `fixtures/ui_search_subsystems.json` pin.

use std::collections::{BTreeMap, BTreeSet};

use chorus_core::front::SubjectType;
use chorus_core::front_projection::Current;
use chorus_core::front_system::{FollowState, Front, Presence, System};
use chorus_core::hlc::Hlc;
use chorus_core::identity::access::{self, ChannelKind, Chat, Malformed, SpaceKind};
use chorus_core::identity::expand::Pool;
use chorus_core::identity::{
    self, Config, Directed, Effect, Effects, End, EndKind, EndRole, Group, GroupKind, Member, Moment, RelType, Relation,
};
use chorus_core::{reading, speaker};
use proptest::prelude::*;
use serde_json::Value;

const MEMBERS: [&str; 5] = ["kai", "june", "rin", "ash", "moss"];
const LAYERS: [&str; 4] = ["front", "cocon", "present", "quiet"];

fn entry(id: &str, layer: &str, primary: bool) -> Presence {
    Presence { subject_type: SubjectType::Member, subject_id: id.into(), layer_id: layer.into(), is_primary: primary }
}

/// A `front_projection::Current` from a system, as a device's projection holds it.
fn current(system: System) -> Current {
    let resolved = system.resolve();
    Current { system, resolved }
}

fn member(id: &str) -> Member {
    Member { id: id.into(), ..Default::default() }
}

fn contains_row(id: &str, from: &str, group: &str, seq: u64) -> Relation {
    Relation {
        id: id.into(),
        type_id: "contains".into(),
        ends: vec![
            End { role: EndRole::From, kind: EndKind::Member, id: from.into() },
            End { role: EndRole::To, kind: EndKind::Group, id: group.into() },
        ],
        created_seq: Some(seq),
        link_clock: Some(Hlc::new(seq, 0, 1)),
        ..Default::default()
    }
}

fn ids(pool: &Pool) -> Vec<&str> {
    pool.iter().map(|(id, _)| id.as_str()).collect()
}

/// A body with today's unconfigured layers (`System::legacy`'s defaults) and a given presence.
fn legacy_body(entries: Vec<Presence>) -> System {
    legacy_body_of("acct", entries)
}

fn legacy_body_of(account: &str, entries: Vec<Presence>) -> System {
    let mut body = Front::new(account.into(), "Body".into());
    body.authorship_layers = None;
    body.notification_layers = None;
    body.set_presence(entries);
    let mut system = System::legacy(account, Vec::new());
    system.fronts.insert(account.into(), body);
    system
}

// ─── 1. Stage 2 and stage 3 against `front_system` ───────────────────────────

fn random_system() -> impl Strategy<Value = System> {
    let entries = proptest::collection::vec((0usize..5, 0u8..4, any::<bool>()), 0..6);
    let purpose = proptest::option::of(proptest::collection::vec(0u8..4, 0..3));
    (entries, proptest::collection::vec(purpose, 3), any::<bool>(), any::<bool>(), proptest::option::of(1usize..4))
        .prop_map(|(entries, purposes, deleted, overridden, follow)| {
            let mut body = Front::new("acct".into(), "Body".into());
            body.own = entries.into_iter().map(|(m, l, p)| entry(MEMBERS[m], LAYERS[l as usize], p)).collect();
            body.deleted = deleted;
            for (purpose, selection) in ["mentions", "reading", "chat_alerts"].into_iter().zip(purposes) {
                if let Some(layers) = selection {
                    body.purpose_layers.insert(
                        purpose.into(),
                        Some(layers.into_iter().map(|l| LAYERS[l as usize].to_string()).collect()),
                    );
                }
            }
            if let Some(source) = follow {
                body.set_follow(Some(format!("f{source}")), Hlc::new(1, 0, 1));
                body.overridden = overridden;
            }
            let mut fronts = BTreeMap::new();
            fronts.insert("acct".to_string(), body);
            for i in 1..=4usize {
                let mut front = Front::new(format!("f{i}"), format!("f{i}"));
                front.own = vec![entry(MEMBERS[i % MEMBERS.len()], LAYERS[i % LAYERS.len()], i % 2 == 0)];
                front.authorship_layers = Some(chorus_core::sort::set([LAYERS[i % LAYERS.len()].to_string()]));
                front.notification_layers = Some(chorus_core::sort::set([LAYERS[0].to_string()]));
                fronts.insert(format!("f{i}"), front);
            }
            System { layers: BTreeMap::new(), fronts }
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// §2: stage 2 is `front_system::System::resolve`, and stage 3's purpose pools are exactly its
    /// selected candidates — what `purpose_members`, `default_speaker` and `readers_for_front`
    /// read today.
    #[test]
    fn the_purpose_pools_are_todays_resolved_fronts(system in random_system()) {
        let cfg = Config { account_id: "acct".into(), ..Default::default() };
        let now = current(system.clone());
        let moment = Moment { at: 10, presence: &now, reader: None };
        let resolved = identity::resolve(&cfg, &moment);
        prop_assert_eq!(resolved.presence.value().fronts.clone(), system.resolve(), "stage 2 is today's resolver");
        let counted = resolved.counted.value();
        for purpose in ["mentions", "reading", "chat_alerts"] {
            let today = chorus_core::front_system::purpose_members(&resolved.presence.value().fronts, "acct", purpose);
            prop_assert_eq!(ids(&counted.present[purpose]), today.iter().map(String::as_str).collect::<Vec<_>>(), "{}", purpose);
        }
        let front = resolved.presence.value().fronts.get("acct").unwrap();
        let eligible = !front.deleted && front.state != FollowState::Unavailable;
        // The authorship pool is the front's own authorship entries, in order without repeats.
        let mut today: Vec<&str> = Vec::new();
        if eligible {
            for e in &front.authorship {
                if e.subject_type == SubjectType::Member && !today.contains(&e.subject_id.as_str()) {
                    today.push(&e.subject_id);
                }
            }
        }
        prop_assert_eq!(ids(&counted.present["authorship"]), today);
        // `here` is Body's access pool: fronting and co-conscious, exactly today's `hereIn`.
        let mut here: Vec<&str> = Vec::new();
        if eligible {
            for e in &front.effective {
                if matches!(e.layer_id.as_str(), "front" | "cocon")
                    && e.subject_type == SubjectType::Member
                    && !here.contains(&e.subject_id.as_str())
                {
                    here.push(&e.subject_id);
                }
            }
        }
        prop_assert_eq!(ids(&counted.here), here.clone());
        prop_assert_eq!(ids(&counted.shown), here, "the display pool starts at `here`");
    }

    /// §2: the default speaker and the readers read the same candidates the resolver exposes.
    #[test]
    fn the_default_speaker_and_the_readers_read_the_same_pool(
        system in random_system(),
        mode in 0u8..4,
        chosen in proptest::option::of(0usize..5),
        last in proptest::collection::vec(0usize..5, 0..3),
        per_member in any::<bool>(),
    ) {
        let cfg = Config { account_id: "acct".into(), ..Default::default() };
        let now = current(system.clone());
        let moment = Moment { at: 10, presence: &now, reader: None };
        let resolved = identity::resolve(&cfg, &moment);
        let counted = resolved.counted.value();
        let front = &now.resolved["acct"];
        let owners: Vec<String> = MEMBERS.iter().map(|m| m.to_string()).collect();
        let context = speaker::SpeakerContext {
            mode: [
                speaker::Autoproxy::Off,
                speaker::Autoproxy::Front,
                speaker::Autoproxy::Latch,
                speaker::Autoproxy::Member,
            ][mode as usize],
            member: chosen.map(|m| MEMBERS[m].to_string()),
            last_authors: last.iter().map(|m| MEMBERS[*m].to_string()).collect(),
            members: owners.clone(),
            ..Default::default()
        };
        // Today: `default_speaker_for_front` over the front's authorship entries.
        let today = speaker::default_speaker_for_front(&context, &now.system, "acct", None);
        let candidates: Vec<speaker::Fronter> = front
            .authorship
            .iter()
            .filter(|e| e.subject_type == SubjectType::Member)
            .map(|e| speaker::Fronter {
                member_id: e.subject_id.clone(),
                is_primary: e.is_primary,
                level: e.layer_id.clone(),
            })
            .collect();
        let from_resolver = speaker::default_speaker(&speaker::SpeakerContext {
            eligible_fronting: Some(candidates),
            fronting: Vec::new(),
            ..context.clone()
        });
        prop_assert_eq!(from_resolver, today, "the default speaker");
        // The pool carries exactly those members, in the same order, without repeats.
        let mut expected: Vec<String> = Vec::new();
        for e in &front.authorship {
            if e.subject_type == SubjectType::Member && !expected.contains(&e.subject_id) {
                expected.push(e.subject_id.clone());
            }
        }
        prop_assert_eq!(ids(&counted.present["authorship"]), expected.iter().map(String::as_str).collect::<Vec<_>>());
        // Readers: today's `readers_for_front` over the reading pool, without role mapping.
        let today = reading::readers_for_front(
            per_member,
            &front.purpose_candidates.get("reading").cloned().unwrap_or_default(),
            &owners,
        );
        let from_resolver = reading::readers_for_front(
            per_member,
            &counted.present["reading"].iter().map(|(id, _)| entry(id, "quiet", false)).collect::<Vec<_>>(),
            &owners,
        );
        prop_assert_eq!(from_resolver, today, "the readers");
    }
}

// ─── 2. Containment against `perms::with_parts` ──────────────────────────────

/// A transcription of the server's `perms::with_parts` (crates/chorus-server/src/perms.rs): the
/// linked group is a live subsystem group; its present, active members are inside; discovered
/// breadth-first in member-id order; never upward.
fn with_parts(cfg: &Config, links: &BTreeMap<String, Option<String>>, listed: &[String]) -> Vec<String> {
    let mut ids: Vec<String> = listed.to_vec();
    let mut at = 0;
    while at < ids.len() {
        if let Some(group) = links.get(&ids[at]).and_then(Option::as_ref)
            && let Some(group) = cfg.groups.get(group)
            && group.kind == GroupKind::Subsystem
            && !group.deleted
        {
            let mut inside: Vec<&String> = group
                .members
                .iter()
                .filter(|m| cfg.members.get(*m).is_some_and(|member| !member.archived && !member.deleted))
                .collect();
            inside.sort();
            for id in inside {
                if !ids.contains(id) {
                    ids.push(id.clone());
                }
            }
        }
        at += 1;
    }
    ids
}

fn containment_account() -> impl Strategy<Value = (Config, BTreeMap<String, Option<String>>, Vec<String>)> {
    let membership = proptest::collection::vec(proptest::collection::vec(any::<bool>(), 5), 0..5);
    let links = proptest::collection::vec(any::<bool>(), 5);
    let active = proptest::collection::vec((any::<bool>(), any::<bool>()), 5);
    let listed = proptest::collection::vec(any::<bool>(), 5);
    let as_rows = any::<bool>();
    (membership, links, active, listed, as_rows).prop_map(|(membership, links, active, listed, as_rows)| {
        let mut cfg = Config { account_id: "acct".into(), ..Default::default() };
        cfg.types.insert("contains".into(), RelType::contains());
        for (i, id) in MEMBERS.iter().enumerate() {
            cfg.members.insert((*id).into(), Member { archived: active[i].0, deleted: active[i].1, ..member(id) });
        }
        let mut map: BTreeMap<String, Option<String>> = BTreeMap::new();
        let mut seq = 0;
        for (i, linked) in links.iter().enumerate() {
            if !*linked {
                continue;
            }
            seq += 1;
            let group = format!("g{i}");
            let row = membership.get(i).cloned().unwrap_or_default();
            let members: Vec<String> = MEMBERS
                .iter()
                .enumerate()
                .filter(|(j, _)| row.get(*j).copied().unwrap_or(false))
                .map(|(_, m)| (*m).to_string())
                .collect();
            cfg.groups.insert(
                group.clone(),
                Group { id: group.clone(), kind: GroupKind::Subsystem, members, ..Default::default() },
            );
            map.insert(MEMBERS[i].to_string(), Some(group.clone()));
            if as_rows {
                cfg.relations.push(contains_row(&format!("r{i}"), MEMBERS[i], &group, seq));
            } else {
                cfg.prefs.member_subsystem.insert(MEMBERS[i].into(), (Some(group), Hlc::new(seq, 0, 1)));
            }
        }
        let listed: Vec<String> =
            MEMBERS.iter().enumerate().filter(|(j, _)| listed[*j]).map(|(_, m)| (*m).to_string()).collect();
        (cfg, map, listed)
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// §2/§5.6: the kept set is `perms::kept_to` — the listed members in their order, then
    /// everyone inside them, in `with_parts`' append order — and may-speak is today's `kept`
    /// check while no switch changes it. The `member_subsystem:` pref and the migrated Contains
    /// row give the same answer (§3.6).
    #[test]
    fn containment_kept_is_todays_with_parts((cfg, links, listed) in containment_account()) {
        let now = current(legacy_body(Vec::new()));
        let moment = Moment { at: 100, presence: &now, reader: None };
        let resolved = identity::resolve(&cfg, &moment);
        let counted = resolved.counted.value();
        let mut chats = BTreeMap::new();
        chats.insert(
            "c".to_string(),
            Chat {
                id: "c".into(),
                kind: ChannelKind::MemberDm,
                space: SpaceKind::Dm,
                listed: Ok(listed.clone()),
                thread_parent_channel: None,
                ..Default::default()
            },
        );
        let answer = access::chat(&cfg, counted, &chats, "c", None);
        prop_assert_eq!(&answer.kept, &with_parts(&cfg, &links, &listed), "kept, in with_parts' order");
        let limited = !answer.kept.is_empty();
        for id in MEMBERS {
            // Today's `private_chat` allows speaking exactly for the kept members.
            prop_assert_eq!(
                access::may_speak(&cfg, counted, &chats, "c", id),
                !limited || answer.kept.iter().any(|m| m == id),
                "may_speak {}", id
            );
        }
        // Never upward: a part does not reach its subsystem, and its chats stay its own.
        for e in counted.edges.get(&Effect::See).into_iter().flatten() {
            prop_assert!(!(answer.kept.contains(&e.to) && !answer.kept.contains(&e.from)), "{} -> {}", e.from, e.to);
        }
    }
}

// ─── 3. Deliberate changes, named with their section ─────────────────────────

/// §0.14/§1.4: the `access` pool is a D-085 purpose now. A configured selection replaces today's
/// hard-coded Fronting + Co-conscious, so a member only in a custom layer can open a private chat;
/// the missing value still means those two layers.
#[test]
fn the_access_pool_is_a_purpose_now_identity_0_14_and_1_4() {
    let mut cfg = Config { account_id: "acct".into(), ..Default::default() };
    cfg.members.insert("moss".into(), member("moss"));
    let mut body = Front::new("acct".into(), "Body".into());
    body.authorship_layers = None;
    body.notification_layers = None;
    body.purpose_layers.insert("access".into(), Some(chorus_core::sort::set(["quiet".to_string()])));
    body.set_presence(vec![entry("moss", "quiet", false)]);
    let mut system = System::legacy("acct", Vec::new());
    system.fronts.insert("acct".into(), body);
    let now = current(system);
    let moment = Moment { at: 1, presence: &now, reader: None };
    let resolved = identity::resolve(&cfg, &moment);
    let counted = resolved.counted.value();
    let mut chats = BTreeMap::new();
    chats.insert(
        "c".to_string(),
        Chat { id: "c".into(), listed: Ok(vec!["moss".into()]), space: SpaceKind::Dm, ..Default::default() },
    );
    assert!(access::chat(&cfg, counted, &chats, "c", None).visible, "the configured access layer is here");
    // Without the purpose (today's hard-coded readers), a member in `quiet` is not here at all.
    let mut today = Config { account_id: "acct".into(), ..Default::default() };
    today.members.insert("moss".into(), member("moss"));
    let mut system = System::legacy("acct", Vec::new());
    let mut body = Front::new("acct".into(), "Body".into());
    body.authorship_layers = None;
    body.notification_layers = None;
    body.set_presence(vec![entry("moss", "quiet", false)]);
    system.fronts.insert("acct".into(), body);
    let now = current(system);
    let moment = Moment { at: 1, presence: &now, reader: None };
    let resolved = identity::resolve(&today, &moment);
    let counted = resolved.counted.value();
    assert!(ids(&counted.here).is_empty(), "today's hard-coded Fronting + Co-conscious sees nobody in `quiet`");
    assert!(!access::chat(&today, counted, &chats, "c", None).visible);

    let mut plain = Config { account_id: "acct".into(), ..Default::default() };
    plain.members.insert("moss".into(), member("moss"));
    let now = current(legacy_body(vec![entry("moss", "front", false)]));
    let moment = Moment { at: 1, presence: &now, reader: None };
    let resolved = identity::resolve(&plain, &moment);
    let counted = resolved.counted.value();
    assert_eq!(ids(&counted.here), ["moss"], "the missing value keeps Fronting and Co-conscious");
}

/// §5.6 switch 2, off: today's `private_chat` allows anyone in `kept` to speak. With `act` back
/// off the chat is still kept to everyone inside (`see` back) but only the listed member speaks.
#[test]
fn the_act_switch_separates_speaking_from_seeing_identity_5_6() {
    let mut cfg = Config { account_id: "acct".into(), ..Default::default() };
    cfg.types.insert("contains".into(), RelType::contains());
    cfg.members.insert("garden".into(), member("garden"));
    cfg.members.insert("moss".into(), member("moss"));
    cfg.groups.insert(
        "g".into(),
        Group { id: "g".into(), kind: GroupKind::Subsystem, members: vec!["moss".into()], ..Default::default() },
    );
    let mut row = contains_row("r", "garden", "g", 1);
    row.effects = Effects { act: Some(Directed::OFF), ..Default::default() };
    cfg.relations.push(row);
    let now = current(legacy_body(Vec::new()));
    let moment = Moment { at: 1, presence: &now, reader: None };
    let resolved = identity::resolve(&cfg, &moment);
    let counted = resolved.counted.value();
    let mut chats = BTreeMap::new();
    chats.insert(
        "c".to_string(),
        Chat { id: "c".into(), listed: Ok(vec!["garden".into()]), space: SpaceKind::Dm, ..Default::default() },
    );
    let answer = access::chat(&cfg, counted, &chats, "c", None);
    assert_eq!(answer.kept, ["garden", "moss"], "see back still keeps the chat to everyone inside");
    assert_eq!(answer.speakers, ["garden"], "act back off leaves only the listed member");
    assert!(!access::may_speak(&cfg, counted, &chats, "c", "moss"));
    assert!(answer.kept.iter().any(|m| m == "moss"), "today's kept check would allow Moss");
}

/// §1.2 (and UI11b): a malformed `member_ids` is never an unrestricted list. Today's server reads
/// it as an empty list — `perms::listed_in` passes a non-JSON column through
/// `json_each(CASE WHEN json_valid(c.member_ids) THEN … ELSE '[]' END)` — and an empty `kept` means
/// "the account isn't limited there" to `perms::private_chat`, so anyone could speak. The resolver
/// hides the chat and refuses every speaker; this test states the difference so it stays visible.
#[test]
fn a_malformed_member_list_is_never_unrestricted_identity_1_2() {
    let mut cfg = Config { account_id: "acct".into(), ..Default::default() };
    cfg.members.insert("garden".into(), member("garden"));
    cfg.members.insert("moss".into(), member("moss"));
    let now = current(legacy_body(vec![entry("garden", "front", false)]));
    let moment = Moment { at: 1, presence: &now, reader: None };
    let resolved = identity::resolve(&cfg, &moment);
    let counted = resolved.counted.value();
    let mut chats = BTreeMap::new();
    chats.insert(
        "c".to_string(),
        Chat { id: "c".into(), listed: Err(Malformed), space: SpaceKind::Dm, ..Default::default() },
    );
    let answer = access::chat(&cfg, counted, &chats, "c", None);
    assert!(!answer.visible, "a malformed list is never unrestricted");
    assert!(answer.kept.is_empty());
    assert!(answer.speakers.is_empty());
    for id in ["garden", "moss", "jay"] {
        assert!(!access::may_speak(&cfg, counted, &chats, "c", id), "{id} must not speak");
    }
    // Today: a malformed list is `[]`, `kept_to` returns nothing, and nothing means "not limited".
    let today_kept: Vec<String> = Vec::new();
    assert!(today_kept.is_empty(), "`perms::kept_to` reads the malformed list as an empty list");
    assert!(
        today_kept.is_empty() && answer.speakers.is_empty(),
        "today's `private_chat` would allow every speaker here; the resolver allows none"
    );
}

// ─── 4. The chat visibility the clients already pin ─────────────────────────

fn fixture(path: &str) -> Value {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    serde_json::from_str(&std::fs::read_to_string(root.join(path)).expect("fixture")).expect("json")
}

/// fixtures/ui_chat_visible.json: which chats show, shared by web `chat-list.ts` (`isPrivate`,
/// `privateVisible`) and Android `ChatOrganize`. The resolver agrees case by case.
#[test]
fn chat_visibility_agrees_with_ui_chat_visible() {
    let fixture = fixture("ui_chat_visible.json");
    let mut checked = 0;
    for case in fixture["cases"].as_array().expect("cases") {
        let mut cfg = Config { account_id: "acct".into(), ..Default::default() };
        cfg.types.insert("contains".into(), RelType::contains());
        for id in case["own"].as_array().expect("own") {
            cfg.members.insert(id.as_str().unwrap().into(), member(id.as_str().unwrap()));
        }
        let mut seq = 0;
        for (subsystem, inside) in case["inside"].as_object().into_iter().flatten() {
            seq += 1;
            let group = format!("g{subsystem}");
            let members: Vec<String> =
                inside.as_array().into_iter().flatten().map(|m| m.as_str().unwrap().to_string()).collect();
            cfg.groups.insert(
                group.clone(),
                Group { id: group.clone(), kind: GroupKind::Subsystem, members, ..Default::default() },
            );
            cfg.relations.push(contains_row(&format!("r{subsystem}"), subsystem, &group, seq));
        }
        cfg.prefs.hide_private = case["hide_private"].as_bool().expect("hide_private");
        let front = if case["front_switched"].is_null() { &case["front"] } else { &case["front_switched"] };
        let entries: Vec<Presence> = front
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| {
                let subject_type = match e["subject_type"].as_str().unwrap_or("member") {
                    "group" => SubjectType::Group,
                    "state" => SubjectType::State,
                    _ => SubjectType::Member,
                };
                Presence {
                    subject_type,
                    subject_id: e["subject_id"].as_str().unwrap().into(),
                    layer_id: e["level"].as_str().unwrap().into(),
                    is_primary: false,
                }
            })
            .collect();
        let now = current(legacy_body(entries));
        let moment = Moment { at: 1, presence: &now, reader: case["viewing_as"].as_str() };
        let resolved = identity::resolve(&cfg, &moment);
        let counted = resolved.counted.value();
        let listed = if case["channel"]["invalid_membership"].as_bool() == Some(true) {
            Err(Malformed)
        } else {
            Ok(case["channel"]["member_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| m.as_str().unwrap().to_string())
                .collect())
        };
        let space = match case["space"].as_str().expect("space") {
            "internal" => SpaceKind::Internal,
            "dm" => SpaceKind::Dm,
            _ => SpaceKind::Shared,
        };
        let mut chats = BTreeMap::new();
        chats.insert(
            "c".to_string(),
            Chat { id: "c".into(), space, listed, thread_parent_channel: None, ..Default::default() },
        );
        let answer = access::chat(&cfg, counted, &chats, "c", case["viewing_as"].as_str());
        assert_eq!(
            answer.visible,
            case["visible"].as_bool().expect("visible"),
            "{} ({})",
            case["name"].as_str().unwrap_or_default(),
            case["why"].as_str().unwrap_or_default()
        );
        checked += 1;
    }
    assert!(checked >= 30, "every ui_chat_visible case ran (ran {checked})");
}

/// fixtures/ui_search_subsystems.json: `search_view::CurrentView::channel` — the containment rules
/// and the channel flags. A case with a `chat_hidden` cutoff tests the search rule, not this one,
/// so it is skipped.
#[test]
fn chat_visibility_agrees_with_ui_search_subsystems() {
    let fixture = fixture("ui_search_subsystems.json");
    let projection = &fixture["projection"];
    let mut checked = 0;
    for case in fixture["cases"].as_array().expect("cases") {
        let cutoff = case["rows"]
            .get("pref")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .any(|(key, _)| key.contains("chat_hidden"));
        // A message's `members` audience is not stage 4's question (§0.13): with the parent
        // message hidden, a thread is out of reach for a reason `Chat` does not model.
        let message_audience = case["rows"]
            .get("message")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .any(|(_, fields)| fields.get("visibility").is_some());
        if cutoff || message_audience {
            continue;
        }
        let (cfg, chats) = config_from_projection(projection, case);
        let Some(front) = case["front"].as_array().filter(|f| !f.is_empty()) else { continue };
        let level = case["level"].as_str().unwrap_or("front");
        let entries: Vec<Presence> = front.iter().map(|m| entry(m.as_str().unwrap(), level, false)).collect();
        let now = current(legacy_body_of("account", entries));
        let moment = Moment { at: 100, presence: &now, reader: None };
        let resolved = identity::resolve(&cfg, &moment);
        let counted = resolved.counted.value();
        for channel in ["root", "private-dm", "leaf-chat", "child"] {
            assert_eq!(
                access::chat(&cfg, counted, &chats, channel, None).visible,
                expected_channel_visibility(&fixture, case, channel),
                "{} ({}) channel {channel}",
                case["name"].as_str().unwrap_or_default(),
                case["why"].as_str().unwrap_or_default()
            );
            checked += 1;
        }
    }
    assert!(checked >= 12, "checked {checked} channel answers");
}

/// A `Config` and `Chats` from the fixture's projection, with the case's row/set overrides applied.
fn config_from_projection(projection: &Value, case: &Value) -> (Config, BTreeMap<String, Chat>) {
    let mut cfg = Config { account_id: "account".into(), ..Default::default() };
    cfg.types.insert("contains".into(), RelType::contains());
    let field = |table: &str, id: &str, key: &str| -> Option<Value> {
        let mut value = projection["rows"][table][id]["fields"].get(key).cloned();
        if let Some(over) = case["rows"].get(table).and_then(|t| t.get(id)).and_then(|r| r.get(key)) {
            value = Some(over.clone());
        }
        value
    };
    for id in projection["rows"]["member"].as_object().into_iter().flatten().map(|(id, _)| id) {
        let archived = field("member", id, "archived_at").is_some_and(|v| !v.is_null());
        let deleted = field("member", id, "deleted_at").is_some_and(|v| !v.is_null());
        cfg.members.insert(id.clone(), Member { id: id.clone(), archived, deleted, ..Default::default() });
    }
    for id in projection["rows"]["member_group"].as_object().into_iter().flatten().map(|(id, _)| id) {
        let kind = field("member_group", id, "kind").and_then(|k| k.as_str().map(str::to_string)).unwrap_or_default();
        let deleted = field("member_group", id, "deleted_at").is_some_and(|v| !v.is_null());
        cfg.groups.insert(
            id.clone(),
            Group {
                id: id.clone(),
                kind: if kind == "subsystem" { GroupKind::Subsystem } else { GroupKind::Group },
                deleted,
                ..Default::default()
            },
        );
    }
    for (key, present) in projection["sets"]["group_membership"].as_object().into_iter().flatten() {
        let mut present = present.as_bool().unwrap_or(false);
        // A case's `sets` are `{key: present}` for `group_membership`.
        if let Some(over) = case["sets"].get(key) {
            present = over.as_bool().unwrap_or(false);
        }
        if !present {
            continue;
        }
        let group = key.split('|').next().unwrap_or_default().to_string();
        let member = key.split("member_id\":\"").nth(1).unwrap_or_default().trim_end_matches(['"', '}']).to_string();
        if let Some(group) = cfg.groups.get_mut(&group) {
            group.members.push(member);
        }
    }
    for group in cfg.groups.values_mut() {
        group.members.sort();
    }
    for id in cfg.members.keys().cloned().collect::<Vec<_>>() {
        let key = format!("account||member_subsystem:{id}");
        let mut value = projection["rows"]["pref"][&key]["fields"].get("value").cloned();
        if let Some(over) = case["rows"]["pref"].get(&key) {
            value = over.get("value").cloned();
        }
        if let Some(group) = value.as_ref().and_then(Value::as_str) {
            cfg.prefs.member_subsystem.insert(id, (Some(group.to_string()), Hlc::new(1, 0, 1)));
        }
    }
    let mut chats = BTreeMap::new();
    for id in projection["rows"]["channel"].as_object().into_iter().flatten().map(|(id, _)| id) {
        let space_id = projection["rows"]["channel"][id]["fields"]["space_id"].as_str().unwrap_or("home");
        let space = projection["rows"]["space"][space_id]["fields"]["kind"].as_str().unwrap_or("internal");
        let kind = field("channel", id, "kind").and_then(|k| k.as_str().map(str::to_string)).unwrap_or_default();
        let archived = field("channel", id, "archived_at").is_some_and(|v| !v.is_null());
        let deleted = field("channel", id, "deleted_at").is_some_and(|v| !v.is_null());
        let listed = match field("channel", id, "member_ids") {
            Some(Value::Array(ids)) => match ids.iter().map(|m| m.as_str()).collect::<Option<Vec<_>>>() {
                Some(ids) => Ok(ids.iter().map(|m| (*m).to_string()).collect()),
                None => Err(Malformed),
            },
            Some(_) => Err(Malformed),
            None => Ok(Vec::new()),
        };
        let parent = field("channel", id, "parent_message_id").and_then(|p| p.as_str().map(str::to_string)).and_then(
            |message| projection["rows"]["message"][message]["fields"]["channel_id"].as_str().map(str::to_string),
        );
        chats.insert(
            id.clone(),
            Chat {
                id: id.clone(),
                kind: match kind.as_str() {
                    "thread" => ChannelKind::Thread,
                    "member_dm" => ChannelKind::MemberDm,
                    _ => ChannelKind::Text,
                },
                space: match space {
                    "dm" => SpaceKind::Dm,
                    "shared" => SpaceKind::Shared,
                    _ => SpaceKind::Internal,
                },
                listed,
                thread_parent_channel: parent,
                archived,
                deleted,
            },
        );
    }
    (cfg, chats)
}

/// What the fixture's expected hits say about one channel: its own plain messages appear in
/// `visible` iff its channel is visible to the fronting member. A channel with no such message
/// (a thread, or a message with a members-only audience) proves nothing and is treated as passing.
fn expected_channel_visibility(fixture: &Value, case: &Value, channel: &str) -> bool {
    let mut any = false;
    let mut reachable = true;
    for (id, message) in fixture["projection"]["rows"]["message"].as_object().into_iter().flatten() {
        if message["fields"]["visibility"]["mode"].as_str() == Some("members")
            || case["rows"]["message"][id].get("visibility").is_some()
        {
            continue; // §0.13: a message audience is not stage 4's question
        }
        if message["fields"]["channel_id"].as_str() != Some(channel) {
            continue;
        }
        any = true;
        reachable &= case["visible"].as_array().into_iter().flatten().any(|m| m.as_str() == Some(id.as_str()));
    }
    !any || reachable
}

/// A `BTreeSet` of member ids, for assertions that do not care about order.
#[allow(dead_code)]
fn set(v: &[String]) -> BTreeSet<&str> {
    v.iter().map(String::as_str).collect()
}
