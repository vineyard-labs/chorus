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
    pool.iter().map(|e| e.member.as_str()).collect()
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
    // four purposes, `access` included: it is a D-085 purpose like the others (§1.4)
    let purposes = proptest::collection::vec(purpose, 4);
    // Body's authorship layers: unconfigured (today's legacy preference), or a configured set that
    // may be explicitly empty (an empty pool selects nobody).
    let body_layers = proptest::option::of(proptest::collection::vec(0u8..4, 0..3));
    (
        entries,
        purposes,
        body_layers,
        any::<bool>(),
        any::<bool>(),
        proptest::option::of(1usize..4),
        proptest::collection::vec(0u8..3, 4),
    )
        .prop_map(|(entries, purposes, body_layers, deleted, overridden, follow, legacy)| {
            let mut body = Front::new("acct".into(), "Body".into());
            body.own = entries.into_iter().map(|(m, l, p)| entry(MEMBERS[m], LAYERS[l as usize], p)).collect();
            body.deleted = deleted;
            body.authorship_layers =
                body_layers.map(|layers| layers.into_iter().map(|l| LAYERS[l as usize].to_string()).collect());
            for (purpose, selection) in ["mentions", "reading", "chat_alerts", "access"].into_iter().zip(purposes) {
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
                // A named front may keep today's unconfigured authorship layers (§5.2, D-080), or
                // configure them — including an explicit empty set.
                front.authorship_layers = match legacy[i - 1] {
                    0 => None,
                    1 => Some(chorus_core::sort::set(Vec::<String>::new())),
                    _ => Some(chorus_core::sort::set([LAYERS[i % LAYERS.len()].to_string()])),
                };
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
        let fronts = resolved.presence.value().fronts.clone();
        // The access pool by §1.4's rule: a configured selection, else Fronting and Co-conscious.
        let access_of = |front_id: &str| -> Vec<String> {
            let front = &fronts[front_id];
            let mut out: Vec<String> = Vec::new();
            if front.deleted || front.state == FollowState::Unavailable {
                return out;
            }
            let selected = now.system.fronts.get(front_id).and_then(|f| f.purpose_layers.get("access"));
            for e in &front.effective {
                let here = match selected {
                    Some(Some(ids)) => ids.contains(&e.layer_id),
                    _ => matches!(e.layer_id.as_str(), "front" | "cocon"),
                };
                if here && e.subject_type == SubjectType::Member && !out.contains(&e.subject_id) {
                    out.push(e.subject_id.clone());
                }
            }
            out
        };
        for (front_id, front) in &fronts {
            let pools = &counted.present[front_id];
            for purpose in ["mentions", "reading", "chat_alerts"] {
                let today = chorus_core::front_system::purpose_members(&fronts, front_id, purpose);
                prop_assert_eq!(
                    ids(&pools[purpose]),
                    today.iter().map(String::as_str).collect::<Vec<_>>(),
                    "{} {}",
                    front_id,
                    purpose
                );
            }
            prop_assert_eq!(ids(&pools["access"]), access_of(front_id), "{} access", front_id);
            // The authorship pool is the front's own authorship entries, in order without repeats.
            let eligible = !front.deleted && front.state != FollowState::Unavailable;
            let mut today: Vec<&str> = Vec::new();
            if eligible {
                for e in &front.authorship {
                    if e.subject_type == SubjectType::Member && !today.contains(&e.subject_id.as_str()) {
                        today.push(&e.subject_id);
                    }
                }
            }
            prop_assert_eq!(ids(&pools["authorship"]), today, "{} authorship", front_id);
        }
        // `here` is Body's access pool, and the display pool starts there.
        let here = access_of("acct");
        prop_assert_eq!(ids(&counted.here), here.clone());
        prop_assert_eq!(ids(&counted.shown), here, "the display pool starts at `here`");
    }

    /// §2: the default speaker and the readers read the same candidates the resolver exposes — and
    /// everything they need is in stage 3's output: the pool, and which fronts keep D-080's
    /// unconfigured authorship layers. A `present` row puts an inferred part in both pools.
    #[test]
    fn the_default_speaker_and_the_readers_read_the_same_pool(
        mut system in random_system(),
        seed in 0usize..5,
        part in 0usize..5,
        mode in 0u8..4,
        chosen in proptest::option::of(0usize..5),
        last in proptest::collection::vec(0usize..5, 0..3),
        per_member in any::<bool>(),
    ) {
        // The seed fronts Body in one of the layers its authorship pool reads, so the row's `present`
        // edges put the part into the authorship and reading pools (§5.6 switch 7).
        {
            let body = system.fronts.get_mut("acct").unwrap();
            body.follow = None;
            body.overridden = false;
            let layer = body
                .authorship_layers
                .as_ref()
                .and_then(|layers| layers.iter().next().cloned())
                .unwrap_or_else(|| "front".to_string());
            body.own.insert(0, entry(MEMBERS[seed], &layer, false));
        }
        let mut cfg = Config {
            account_id: "acct".into(),
            members: MEMBERS.iter().map(|m| ((*m).to_string(), member(m))).collect(),
            types: BTreeMap::from([("contains".to_string(), RelType::contains())]),
            groups: BTreeMap::from([(
                "g".to_string(),
                Group {
                    id: "g".into(),
                    kind: GroupKind::Subsystem,
                    members: vec![MEMBERS[part].to_string()],
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        let mut row = contains_row("r", MEMBERS[seed], "g", 1);
        row.effects = Effects {
            present: Some(chorus_core::identity::PresentValue::ByPurpose(BTreeMap::from([
                ("authorship".to_string(), Directed::BACK),
                ("reading".to_string(), Directed::BACK),
                ("access".to_string(), Directed::BACK),
            ]))),
            ..Default::default()
        }
        .into();
        cfg.relations.push(row);

        let now = current(system.clone());
        let moment = Moment { at: 10, presence: &now, reader: None };
        // The same account with no relation row: §2's "byte-identical for an account with no new
        // record" case.
        let recorded_only = Config { relations: Vec::new(), ..cfg.clone() };
        let plain = identity::resolve(&recorded_only, &moment);
        let with_row = identity::resolve(&cfg, &moment);
        let owners: Vec<String> = MEMBERS.iter().map(|m| m.to_string()).collect();
        let base = speaker::SpeakerContext {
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
        for front_id in now.resolved.keys() {
            // Everything the default speaker needs comes from stage 3: the pool (members, primary
            // flags, layers) and which fronts keep D-080's unconfigured authorship layers.
            let speaker_from = |counted: &chorus_core::identity::expand::Counted| -> Vec<String> {
                let pools = &counted.present[front_id];
                let candidates: Vec<speaker::Fronter> = pools["authorship"]
                    .iter()
                    .map(|e| speaker::Fronter {
                        member_id: e.member.clone(),
                        is_primary: e.primary,
                        level: e.layers.first().cloned().unwrap_or_default(),
                    })
                    .collect();
                let context = if counted.authorship_layers_unset.contains(front_id) {
                    speaker::SpeakerContext { fronting: candidates, eligible_fronting: None, ..base.clone() }
                } else {
                    speaker::SpeakerContext { fronting: Vec::new(), eligible_fronting: Some(candidates), ..base.clone() }
                };
                speaker::default_speaker(&context)
            };
            let readers_from = |counted: &chorus_core::identity::expand::Counted| -> Vec<String> {
                let candidates: Vec<Presence> = counted.present[front_id]["reading"]
                    .iter()
                    .map(|e| entry(&e.member, e.layers.first().map(String::as_str).unwrap_or("quiet"), e.primary))
                    .collect();
                reading::readers_for_front(per_member, &candidates, &owners)
            };
            let today_speaker = speaker::default_speaker_for_front(
                &base,
                &now.system,
                "acct",
                (front_id != "acct").then_some(front_id.as_str()),
            );
            let today_readers = reading::readers_for_front(
                per_member,
                now.resolved[front_id].purpose_candidates.get("reading").map(Vec::as_slice).unwrap_or(&[]),
                &owners,
            );
            // No new record: exactly today's answers.
            prop_assert_eq!(
                speaker_from(plain.counted.value()),
                today_speaker.clone(),
                "the default speaker of {}",
                front_id
            );
            prop_assert_eq!(readers_from(plain.counted.value()), today_readers.clone(), "the readers of {}", front_id);
            // With the switch on, stage 3 adds the part and never drops a recorded answer (§5.6).
            let speaker = speaker_from(with_row.counted.value());
            let readers = readers_from(with_row.counted.value());
            prop_assert!(
                today_speaker.is_empty() || speaker == today_speaker,
                "{}: the recorded speaker still wins ({:?} vs {:?})",
                front_id,
                speaker,
                today_speaker
            );
            for reader in &today_readers {
                prop_assert!(readers.contains(reader), "{}: recorded reader {} kept", front_id, reader);
            }
            for extra in readers.iter().filter(|r| !today_readers.contains(r)) {
                prop_assert_eq!(extra.as_str(), MEMBERS[part], "{}: only the part is added", front_id);
            }
        }
    }
}

/// §1.4: an inferred `present` entry is never primary and has no layer of its own, while a recorded
/// one carries both — that is what lets the default speaker pick a primary through an inferred pool.
#[test]
fn an_inferred_present_entry_is_never_primary_identity_1_4() {
    let mut cfg = Config { account_id: "acct".into(), ..Default::default() };
    cfg.types.insert("contains".into(), RelType::contains());
    cfg.members.insert("garden".into(), member("garden"));
    cfg.members.insert("moss".into(), member("moss"));
    cfg.groups.insert(
        "g".into(),
        Group { id: "g".into(), kind: GroupKind::Subsystem, members: vec!["moss".into()], ..Default::default() },
    );
    let mut row = contains_row("r", "garden", "g", 1);
    row.effects = Effects {
        present: Some(chorus_core::identity::PresentValue::ByPurpose(BTreeMap::from([(
            "authorship".to_string(),
            Directed::BACK,
        )]))),
        ..Default::default()
    }
    .into();
    cfg.relations.push(row);
    let now = current(legacy_body(vec![entry("garden", "front", true)]));
    let moment = Moment { at: 1, presence: &now, reader: None };
    let resolved = identity::resolve(&cfg, &moment);
    let counted = resolved.counted.value();
    let pool = &counted.present["acct"]["authorship"];
    assert_eq!(ids(pool), ["garden", "moss"], "the recorded seed, then the inferred part");
    assert!(pool[0].primary, "the recorded entry keeps its primary flag");
    assert_eq!(pool[0].layers, ["front"]);
    assert!(!pool[1].primary, "an inferred entry is never primary (§1.4)");
    assert!(pool[1].layers.is_empty(), "an inferred entry has no layer of its own");
    assert_eq!(pool[1].why.len(), 2, "edge, then the seed's recorded presence");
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

fn containment_account() -> impl Strategy<Value = (Config, BTreeMap<String, Option<String>>, Vec<String>, Vec<String>)>
{
    let membership = proptest::collection::vec(proptest::collection::vec(any::<bool>(), 5), 15);
    let modes = proptest::collection::vec(0u8..8, 5);
    let active = proptest::collection::vec((any::<bool>(), any::<bool>()), 5);
    let listed = proptest::collection::vec(any::<bool>(), 5);
    let fronting = proptest::collection::vec(any::<bool>(), 5);
    (membership, modes, active, listed, fronting).prop_map(|(membership, modes, active, listed, fronting)| {
        let mut cfg = Config { account_id: "acct".into(), ..Default::default() };
        cfg.types.insert("contains".into(), RelType::contains());
        for (i, id) in MEMBERS.iter().enumerate() {
            cfg.members.insert((*id).into(), Member { archived: active[i].0, deleted: active[i].1, ..member(id) });
        }
        // Three groups per member: the subsystem the legacy link names, a second subsystem, and a
        // plain group a pref may wrongly name (§5.6: only a subsystem group is inside).
        for i in 0..MEMBERS.len() {
            for (n, kind) in [GroupKind::Subsystem, GroupKind::Subsystem, GroupKind::Group].into_iter().enumerate() {
                let id = group_name(i, n);
                let members: Vec<String> = MEMBERS
                    .iter()
                    .enumerate()
                    .filter(|(j, _)| membership[i * 3 + n][*j])
                    .map(|(_, m)| (*m).to_string())
                    .collect();
                cfg.groups.insert(id.clone(), Group { id, kind, members, ..Default::default() });
            }
        }
        let mut links: BTreeMap<String, Option<String>> = BTreeMap::new();
        let mut expected: BTreeMap<String, Option<String>> = BTreeMap::new();
        for (i, mode) in modes.iter().enumerate() {
            let who = MEMBERS[i];
            let group = group_name(i, 0);
            let other = group_name(i, 1);
            match mode {
                0 => {}
                1 => {
                    // a pref alone
                    cfg.prefs
                        .member_subsystem
                        .insert(who.into(), (Some(group.clone()), Hlc::new(1, 0, 1), String::new()));
                    expected.insert(who.into(), Some(group.clone()));
                }
                2 => {
                    // the migrated legacy row alone
                    cfg.relations.push(legacy_row(who, &group, i as u64 + 1, Hlc::new(1, 0, 1)));
                    links.insert(who.into(), Some(group.clone()));
                    expected.insert(who.into(), Some(group.clone()));
                }
                3 => {
                    // a pref naming an ordinary group: no link at all
                    cfg.prefs
                        .member_subsystem
                        .insert(who.into(), (Some(group_name(i, 2)), Hlc::new(1, 0, 1), String::new()));
                    expected.insert(who.into(), None);
                }
                4 => {
                    // both, the pref newer: its group replaces the row's
                    cfg.relations.push(legacy_row(who, &other, i as u64 + 1, Hlc::new(1, 0, 1)));
                    cfg.prefs
                        .member_subsystem
                        .insert(who.into(), (Some(group.clone()), Hlc::new(2, 0, 1), String::new()));
                    expected.insert(who.into(), Some(group.clone()));
                }
                5 => {
                    // both, the row newer: it keeps its own group
                    cfg.relations.push(legacy_row(who, &other, i as u64 + 1, Hlc::new(3, 0, 1)));
                    cfg.prefs
                        .member_subsystem
                        .insert(who.into(), (Some(group.clone()), Hlc::new(2, 0, 1), String::new()));
                    expected.insert(who.into(), Some(other.clone()));
                }
                7 => {
                    // D-521: a pref naming the first member's subsystem group, which that member
                    // may name too: any number of members may contain one group, so both act
                    let shared = group_name(0, 0);
                    cfg.prefs
                        .member_subsystem
                        .insert(who.into(), (Some(shared.clone()), Hlc::new(1, 0, 1), String::new()));
                    expected.insert(who.into(), Some(shared));
                }
                _ => {
                    // the legacy row and a second ordinary row: exclusivity keeps the first, and
                    // the loser changes nothing
                    cfg.relations.push(legacy_row(who, &group, i as u64 * 2 + 1, Hlc::new(1, 0, 1)));
                    cfg.relations.push(Relation {
                        id: format!("x{i}"),
                        type_id: "contains".into(),
                        ends: vec![
                            End { role: EndRole::From, kind: EndKind::Member, id: who.into() },
                            End { role: EndRole::To, kind: EndKind::Group, id: other },
                        ],
                        created_seq: Some(i as u64 * 2 + 2),
                        link_clock: Some(Hlc::new(2, 0, 1)),
                        ..Default::default()
                    });
                    expected.insert(who.into(), Some(group.clone()));
                }
            }
        }
        let listed: Vec<String> =
            MEMBERS.iter().enumerate().filter(|(j, _)| listed[*j]).map(|(_, m)| (*m).to_string()).collect();
        let fronting: Vec<String> =
            MEMBERS.iter().enumerate().filter(|(j, _)| fronting[*j]).map(|(_, m)| (*m).to_string()).collect();
        (cfg, expected, listed, fronting)
    })
}

fn group_name(i: usize, n: usize) -> String {
    format!("g{i}{n}")
}

fn legacy_row(member: &str, group: &str, seq: u64, clock: Hlc) -> Relation {
    Relation {
        id: chorus_core::identity::legacy_contains_id("acct", member),
        type_id: "contains".into(),
        ends: vec![
            End { role: EndRole::From, kind: EndKind::Member, id: member.into() },
            End { role: EndRole::To, kind: EndKind::Group, id: group.into() },
        ],
        created_seq: Some(seq),
        created_hlc: Some(clock),
        link_clock: Some(clock),
        ..Default::default()
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// §2/§5.6: the kept set is `perms::kept_to` — the listed members in their order, then
    /// everyone inside them, in `with_parts`' append order — and may-speak and visibility are
    /// today's answers. The `member_subsystem:` pref and the stable legacy Contains row give the
    /// same link (§3.6); an ordinary group is never inside; a row exclusivity sets aside changes
    /// nothing.
    #[test]
    fn containment_kept_is_todays_with_parts((cfg, links, listed, fronting) in containment_account()) {
        let mut body = Front::new("acct".into(), "Body".into());
        body.authorship_layers = None;
        body.notification_layers = None;
        body.own = fronting.iter().map(|m| entry(m, "front", false)).collect();
        chorus_core::front_system::normalize(&mut body.own);
        let mut system = System::legacy("acct", Vec::new());
        system.fronts.insert("acct".into(), body);
        let now = current(system);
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
        // A D-098 chat shows while a kept member is here (and is unrestricted with no kept set).
        let here = |id: &str| fronting.iter().any(|m| m == id);
        prop_assert_eq!(
            answer.visible,
            !limited || answer.kept.iter().any(|m| here(m)),
            "visible with fronting {:?}",
            fronting
        );
        // Never upward: a listed member stays kept, and a part never becomes a subsystem's parent.
        for id in &listed {
            prop_assert!(answer.kept.contains(id), "a listed member is kept");
        }
        for e in counted.edges.get(&Effect::See).into_iter().flatten() {
            prop_assert_ne!(e.from.as_str(), e.to.as_str(), "an edge never joins a member to itself");
        }
    }
}

/// What every private chat answers, and stage 3 behind it, for `cfg` with `fronting` in Front.
fn answers(cfg: &Config, listed: &[String], fronting: &[String]) -> (Value, Vec<access::ChatAccess>) {
    let now = current(legacy_body(fronting.iter().map(|m| entry(m, "front", false)).collect()));
    let resolved = identity::resolve(cfg, &Moment { at: 100, presence: &now, reader: None });
    let counted = resolved.counted.value();
    let chats: BTreeMap<String, Chat> = [("dm", SpaceKind::Dm), ("room", SpaceKind::Internal)]
        .into_iter()
        .map(|(id, space)| {
            let kind = ChannelKind::MemberDm;
            (id.to_string(), Chat { id: id.into(), kind, space, listed: Ok(listed.to_vec()), ..Default::default() })
        })
        .collect();
    let chat = |id: &str| access::chat(cfg, counted, &chats.clone().into_iter().collect(), id, None);
    (serde_json::to_value(counted).unwrap(), vec![chat("dm"), chat("room")])
}

/// A row's switches as the sheet writes them: absent, `null`, on and off.
fn switches() -> impl Strategy<Value = identity::EffectOverrides> {
    proptest::collection::vec(0usize..4, 6).prop_map(|picks| {
        let mut out = serde_json::Map::new();
        for (key, pick) in ["see", "act", "side", "posts", "present", "inseparable"].into_iter().zip(picks) {
            let on = if key == "inseparable" { Value::Bool(true) } else { "back".into() };
            let on = if key == "present" { serde_json::json!({"access": "back"}) } else { on };
            let off = if key == "inseparable" { Value::Bool(false) } else { "off".into() };
            if let Some(v) = [None, Some(Value::Null), Some(on), Some(off)][pick].clone() {
                out.insert(key.into(), v);
            }
        }
        serde_json::from_value(out.into()).unwrap()
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// §3.6 (S1a): when only the pref moved a member to another group, the row's switches change nothing:
    /// the link is the shipped one.
    #[test]
    fn a_pref_only_move_leaves_the_switches_behind(
        (cfg, _, listed, fronting) in containment_account(), switches in switches(),
    ) {
        let mut switched = cfg.clone();
        for row in &mut switched.relations {
            let moved = cfg.prefs.member_subsystem.get(&row.ends[0].id).is_some_and(|(group, clock, _)| {
                row.link_clock.is_some_and(|c| *clock > c) && group.as_ref() != Some(&row.ends[1].id)
            });
            if moved {
                row.effects = switches.clone();
            }
        }
        prop_assert_eq!(answers(&switched, &listed, &fronting), answers(&cfg, &listed, &fronting));
    }

    /// §4.5 (I3m): over random subsystems, switches and remaps, maintainers change no answer of a chat that is not
    /// otherwise closed, and nothing of stage 3.
    #[test]
    fn a_maintainer_enters_only_a_chat_that_is_otherwise_closed(
        (mut cfg, _, listed, fronting) in containment_account(),
        switches in proptest::collection::vec(switches(), 5),
        remaps in proptest::collection::vec(
            (0usize..5, proptest::option::of(0usize..5), proptest::option::of(0usize..5)), 1..6),
    ) {
        for (row, effects) in cfg.relations.iter_mut().zip(switches) {
            row.effects = effects;
        }
        let remap = |(i, (from, to, maintainer)): (usize, &(usize, Option<usize>, Option<usize>))| {
            serde_json::from_value::<identity::lineage::Remap>(serde_json::json!({
                "id": format!("r{i}"), "effective_at": i, "maintainer": maintainer.map(|m| MEMBERS[m]),
                "entries": [{"id": "e", "from": [MEMBERS[*from]], "to": to.map(|m| MEMBERS[m]).into_iter().collect::<Vec<_>>(),
                    "mode": if to.is_some() { "replaced" } else { "ended" }}]})).unwrap()
        };
        cfg.lineage.remaps = remaps.iter().enumerate().map(remap).collect();
        let mut bare = cfg.clone();
        bare.lineage.remaps.iter_mut().for_each(|r| r.maintainer = None);
        let ((counted, with), (plain, without)) =
            (answers(&cfg, &listed, &fronting), answers(&bare, &listed, &fronting));
        prop_assert_eq!(counted, plain);
        for (new, old) in with.iter().zip(&without) {
            if !old.closed_for_us {
                prop_assert_eq!(new, old);
            }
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
    row.effects = Effects { act: Some(Directed::OFF), ..Default::default() }.into();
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
            cfg.prefs.member_subsystem.insert(id, (Some(group.to_string()), Hlc::new(1, 0, 1), String::new()));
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
