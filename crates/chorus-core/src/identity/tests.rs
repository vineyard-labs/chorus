//! Resolver tests that need no fixture: the short forms of §1.4, the contract of `Settle`, and the
//! bench the slice's budget names (§13).

use super::*;
use crate::front::SubjectType;
use crate::front_system::{Front, Presence, System};

fn entry(id: &str, layer: &str) -> Presence {
    Presence { subject_type: SubjectType::Member, subject_id: id.into(), layer_id: layer.into(), is_primary: false }
}

fn quiet_body(entries: Vec<Presence>) -> crate::front_projection::Current {
    let mut body = Front::new("acct".into(), "Body".into());
    body.authorship_layers = None;
    body.notification_layers = None;
    body.set_presence(entries);
    let system = System { layers: BTreeMap::new(), fronts: crate::sort::map([("acct".to_string(), body)]) };
    let resolved = system.resolve();
    crate::front_projection::Current { system, resolved }
}

#[test]
fn directed_effects_accept_the_short_forms_and_round_trip() {
    let parse = |s: &str| serde_json::from_str::<Directed>(s).unwrap();
    assert_eq!(parse("\"forward\""), Directed::FORWARD);
    assert_eq!(parse("\"back\""), Directed::BACK);
    assert_eq!(parse("\"both\""), Directed::BOTH);
    assert_eq!(parse("\"off\""), Directed::OFF);
    assert_eq!(parse("null"), Directed::default());
    assert_eq!(parse("{\"forward\":true}"), Directed::FORWARD);
    assert_eq!(parse("{\"back\":false}"), Directed { forward: None, back: Some(false) });
    for value in [Directed::FORWARD, Directed::BACK, Directed::BOTH, Directed::OFF, Directed::default()] {
        let json = serde_json::to_string(&value).unwrap();
        assert_eq!(serde_json::from_str::<Directed>(&json).unwrap(), value, "{json}");
    }
    assert_eq!(Directed::BACK.reversed(), Directed::FORWARD);
    assert_eq!(Directed::BOTH.in_direction(false), Some(true));
    assert_eq!(Directed::FORWARD.in_direction(false), None, "null defers to the next relation");
}

#[test]
fn a_fronting_member_seeds_here_and_the_purpose_pools() {
    let cfg = Config { account_id: "acct".into(), ..Default::default() };
    let presence = quiet_body(vec![entry("moss", "front"), entry("wren", "present")]);
    let moment = Moment { at: 10, presence: &presence, reader: None };
    let resolved = resolve(&cfg, &moment);
    let counted = resolved.counted.value();
    let ids = |pool: &expand::Pool| pool.iter().map(|e| e.member.clone()).collect::<Vec<String>>();
    let body = &counted.present["acct"];
    assert_eq!(ids(&counted.here), ["moss"], "present is not in the access pool");
    assert_eq!(ids(&body["access"]), ["moss"]);
    assert_eq!(ids(&body["authorship"]), ["moss", "wren"], "Body's legacy authorship");
    assert_eq!(ids(&body["reading"]), ["moss"], "legacy channel purposes are front/cocon");
    assert_eq!(ids(&counted.shown), ["moss"]);
    // §1.4: a recorded entry carries its layer and primary flag, an inferred one never does.
    assert_eq!(body["authorship"][0].layers, ["front"]);
    assert!(!body["authorship"][0].primary);
}

#[test]
fn stable_ids_are_uuid_v8_from_the_name() {
    let id = stable_id("acct", "contains:garden");
    assert_eq!(id, "26f0f512-9280-8ecd-9524-2b91f64204d0", "the fixture's legacy link id");
    assert_eq!(stable_id("acct", "reltype:contains"), "de2d26b3-17fe-88f8-9cd9-026ed22f8fb8");
    assert_eq!(contains_type_id("acct"), stable_id("acct", "reltype:contains"));
    assert_eq!(legacy_contains_id("acct", "garden"), id);
    // Version 8 and the RFC 4122 variant; same inputs, same id on every device.
    assert!(id.starts_with("26f0f512-9280-8"), "version 8");
    assert!(matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'), "variant");
    assert_eq!(stable_id("acct", "contains:garden"), id);
    assert_ne!(stable_id("acct", "contains:wren"), id);
    assert_ne!(stable_id("other", "contains:garden"), id);
}

#[test]
fn an_empty_account_resolves_to_empty_pools() {
    let cfg = Config { account_id: "acct".into(), ..Default::default() };
    let presence = quiet_body(vec![]);
    let moment = Moment { at: 10, presence: &presence, reader: None };
    let resolved = resolve(&cfg, &moment);
    assert!(resolved.presence.is_settled());
    assert!(resolved.counted.is_settled());
    let counted = resolved.counted.value();
    assert!(counted.here.is_empty());
    assert!(counted.edges.is_empty());
    assert!(counted.shown.is_empty());
    assert_eq!(counted.present.len(), 1, "the pool map is per resolved front");
    assert_eq!(counted.present["acct"].len(), expand::PURPOSES.len());
    assert!(counted.present.values().all(|purposes| purposes.values().all(Vec::is_empty)));
    assert!(counted.hidden_fronts.is_empty());
    assert!(counted.hidden_lists.is_empty());
    assert!(counted.exclusive_set_aside.is_empty());
}

/// The release R2a2 ships: with `ident4`, every relation type acts (IDENTITY_STEP2 §3).
const IDENT4_RELEASE: &[&str] = &[crate::sync::CAP_SEAL1, crate::sync::CAP_IDENT2, crate::sync::CAP_IDENT4];
/// Deploy 5's release, before R2a2 turned `ident4` on: pinned where a test compares the two.
const DEPLOY5_RELEASE: &[&str] = &[crate::sync::CAP_SEAL1, crate::sync::CAP_IDENT2];

// ─── the I1 release bench (§13) ──────────────────────────────────────────────

/// §13: 500 members, 140 Dual rows, 60 Contains rows nested six deep, three named fronts with eight configured
/// layers, 400 chats; plus IDENTITY_STEP2 §3's 300 general relation rows (`bench_general_rows`), measured
/// under the ident4 release. Measure 400 channel queries after a switch, not 400 account resolves.
///
/// Run it alone, in release, like the front benches:
/// `cargo test --release -p chorus-core identity::tests::resolve_500_members -- --ignored --nocapture`
#[test]
#[ignore = "release performance check"]
fn resolve_500_members() {
    use std::time::{Duration, Instant};

    let cfg = bench_config();
    assert_eq!(cfg.relations.len(), 500, "200 Dual and Contains rows plus 300 general rows");
    let moments = bench_presence();
    let moment = Moment { at: 1_000, presence: &moments, reader: None };

    // Cold fills the caller's graph cache, as the server's identity entry does (R2a1 r3).
    // Prime code and allocator separately. Take the fastest of three to limit scheduler noise.
    drop(resolve(&cfg, &moment));
    let (cold, resolved, mut cache) = (0..3)
        .map(|_| {
            let mut cache = GraphCache::default();
            let started = Instant::now();
            let resolved = resolve_reusing(&cfg, &moment, "bench", &mut cache);
            (started.elapsed(), resolved, cache)
        })
        .min_by_key(|sample| sample.0)
        .unwrap();
    assert!(resolved.counted.is_settled());
    let counted = resolved.counted.value();

    // A presence change: the same account and config revision, one switch later.
    let switched = bench_presence_after_switch();
    let moment = Moment { at: 1_001, presence: &switched, reader: None };
    let (presence_only, warm) = (0..3)
        .map(|_| {
            let started = Instant::now();
            let warm = resolve_reusing(&cfg, &moment, "bench", &mut cache);
            let elapsed = started.elapsed();
            assert!(cache.reused(), "a presence-only resolve reuses the config graph");
            (elapsed, warm)
        })
        .min_by_key(|sample| sample.0)
        .unwrap();
    assert!(warm.counted.is_settled());
    assert_eq!(warm.counted, resolve(&cfg, &moment).counted, "and answers what a fresh resolve does");

    let chats = bench_chats(&cfg);
    let started = Instant::now();
    let mut visible = 0;
    for channel in chats.keys() {
        visible += usize::from(access::chat(&cfg, counted, &chats, channel, None).visible);
    }
    let queries = started.elapsed();

    let started = Instant::now();
    for channel in chats.keys() {
        for member in ["m000", "m003", "m061"] {
            std::hint::black_box(access::may_speak(&cfg, counted, &chats, channel, member));
        }
    }
    let may_speak_total = started.elapsed();
    let may_speak = may_speak_total / (chats.len() as u32 * 3);

    // §1.6's closed-cycle check on the shape that starved the first search: 15 members joined both
    // ways by one relation (210 edges, not a cycle itself) plus a three-relation cycle hanging off
    // them in the same component.
    let mut dense: Vec<expand::Edge> = Vec::new();
    let mut add = |from: &str, to: &str, relation: &str| {
        dense.push(expand::Edge {
            from: from.into(),
            to: to.into(),
            relation: relation.into(),
            reltype: "contains".into(),
            kind: expand::EdgeKind::Direct,
            transitive: true,
        });
    };
    for i in 0..15 {
        for j in 0..15 {
            if i != j {
                add(&format!("g{i:02}"), &format!("g{j:02}"), "dense");
            }
        }
    }
    add("g00", "x", "dense");
    add("x", "g00", "dense");
    add("x", "y", "r1");
    add("y", "z", "r2");
    add("z", "x", "r3");
    let graphs = crate::map::Map::from([(Effect::See, dense)]);
    let started = Instant::now();
    let closed = expand::closed_cycles(&graphs, &crate::map::Map::new());
    let cycle_check = started.elapsed();
    assert_eq!(closed.len(), 1, "the dense group plus the triangle is one closed cycle");

    eprintln!(
        "identity resolve_500_members: cold {cold:?}; warm presence-only {presence_only:?}; \
         400 channel queries {queries:?} ({visible} visible); may_speak {may_speak:?} each; \
         closed-cycle check {cycle_check:?}"
    );
    assert_eq!(chats.len(), 400);
    assert!(cold <= Duration::from_millis(10), "full cold resolve {cold:?} over 10 ms");
    assert!(presence_only <= Duration::from_millis(2), "warm presence-only resolve {presence_only:?} over 2 ms");
    assert!(queries <= Duration::from_millis(400 * 2 / 10), "400 channel queries {queries:?} over 80 ms");
    assert!(may_speak <= Duration::from_micros(200), "warm may_speak {may_speak:?} over 0.2 ms");
    assert!(cycle_check <= Duration::from_millis(5), "closed-cycle check {cycle_check:?} over 5 ms");
}

/// §13 I3's budget: a full 500-member remap previewed in ≤ 300 ms, on the I1 bench account (500
/// members, 140 Dual rows, 60 Contains rows six deep, three named fronts, 400 chats) plus a list, a sticky speaker,
/// a notify rule, handles and ten recorded switches per member. Every member is in one entry: a third
/// recreated, a third replaced onto the next member, which stays (dormant), so pairs converge. Run it like
/// `resolve_500_members`:
/// `cargo test --release -p chorus-core identity::tests::remap_preview_500_members -- --ignored --nocapture`
#[test]
#[ignore = "release performance check"]
fn remap_preview_500_members() {
    use super::lineage::{Remap, RemapEntry, RemapMode, RemapScope};
    use super::remap::{Inputs, preview};
    use std::time::{Duration, Instant};

    let cfg = bench_config();
    let presence = bench_presence();
    let moment = Moment { at: 1_000, presence: &presence, reader: None };
    let chats = bench_chats(&cfg);
    let ids: Vec<String> = cfg.members.keys().cloned().collect();
    let mut inputs = Inputs::default();
    inputs.lists.insert("all".into(), ids.clone());
    inputs.sticky.insert("autoproxy:c000".into(), vec!["m000".into()]);
    for id in &ids {
        inputs.notify_rules.insert(id.clone(), 1);
        inputs.handles.insert(id.clone(), vec![id.clone()]);
        inputs.switches.insert(id.clone(), (0..10).map(|t| 400 + t * 100).collect());
        inputs.polls.insert(id.clone(), 1);
    }
    let entries = ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let (mode, to) = match i % 3 {
                0 => (RemapMode::Recreated, vec![format!("n{i:03}")]),
                1 if i + 1 < ids.len() => (RemapMode::Replaced, vec![ids[i + 1].clone()]),
                _ => (RemapMode::Dormant, Vec::new()),
            };
            RemapEntry { id: format!("e{i:03}"), from: vec![id.clone()], to, mode, ..RemapEntry::default() }
        })
        .collect();
    let remap = Remap { id: "rm".into(), effective_at: 500, scope: RemapScope::Full, entries, ..Remap::default() };

    let started = Instant::now();
    let p = preview(&cfg, &moment, &chats, &inputs, &remap);
    let took = started.elapsed();
    assert!(p.settled);
    assert_eq!(p.members.len(), 500);
    assert!(!p.gains.is_empty() && !p.converging.is_empty() && !p.past_switches.is_empty());
    eprintln!(
        "identity remap_preview_500_members: {took:?} ({} gains, {} losses, {} converging, {} past switch rows)",
        p.gains.len(),
        p.losses.len(),
        p.converging.len(),
        p.past_switches.len()
    );
    assert!(took <= Duration::from_millis(300), "full 500-member preview {took:?} over 300 ms");
}

fn bench_members() -> BTreeMap<String, Member> {
    (0..500).map(|i| (format!("m{i:03}"), Member { id: format!("m{i:03}"), ..Default::default() })).collect()
}

/// 140 Dual rows plus 60 Contains rows: ten chains of six levels, each subsystem holding the next part.
fn bench_config() -> Config {
    // Measured as R2a2 ships it: with ident4, every type acts (IDENTITY_STEP2 §3 performance gates).
    let mut cfg = Config {
        account_id: "acct".into(),
        members: bench_members(),
        release_caps: Some(IDENT4_RELEASE),
        ..Default::default()
    };
    cfg.types.insert("contains".into(), RelType::contains());
    let dual = RelType::dual("acct");
    for n in 0..140 {
        cfg.relations.push(super::Relation {
            id: format!("dual{n}"),
            type_id: dual.id.clone(),
            ends: [2 * n, 2 * n + 1]
                .map(|x| super::End {
                    role: super::EndRole::Peer,
                    kind: super::EndKind::Member,
                    id: format!("m{x:03}"),
                })
                .to_vec(),
            ..Default::default()
        });
    }
    cfg.types.insert(dual.id.clone(), dual);
    let mut seq = 0;
    for chain in 0..10 {
        for level in 0..6 {
            seq += 1;
            let from = format!("m{:03}", chain * 50 + level);
            let group = format!("g{chain}-{level}");
            let parts = vec![format!("m{:03}", chain * 50 + level + 1), format!("m{:03}", chain * 50 + level + 7)];
            cfg.groups.insert(
                group.clone(),
                Group { id: group.clone(), kind: GroupKind::Subsystem, members: parts, ..Default::default() },
            );
            cfg.relations.push(super::Relation {
                id: format!("r{chain}-{level}"),
                type_id: "contains".into(),
                ends: vec![
                    super::End { role: super::EndRole::From, kind: super::EndKind::Member, id: from },
                    super::End { role: super::EndRole::To, kind: super::EndKind::Group, id: group.clone() },
                ],
                created_seq: Some(seq),
                link_clock: Some(crate::hlc::Hlc::new(seq, 0, 1)),
                ..Default::default()
            });
        }
    }
    bench_general_rows(&mut cfg);
    cfg
}

/// IDENTITY_STEP2 §3 performance gates: 300 general relation rows on top of the I1 bench, of types
/// that mix transitive, exclusive, reciprocal and `present`, with member and group ends, crossing
/// the Dual and Contains rows. 60 of each: Equivalent (transitive, inseparable, every purpose),
/// Overseer (member → member or group), an exclusive type whose last ten rows contest a claimed
/// `from`, a reciprocal type (28 complete units and four lone rows), and a symmetric `present`
/// type with a group end on every third row.
fn bench_general_rows(cfg: &mut Config) {
    use super::{End, EndKind, EndRole, Relation};
    let m = |i: usize| format!("m{:03}", i % 500);
    let end = |role: EndRole, kind: EndKind, id: String| End { role, kind, id };
    let equivalent = RelType::equivalent("acct");
    let overseer = RelType::overseer("acct");
    let exclusive = RelType {
        id: "bench_exclusive".into(),
        ends: serde_json::json!({"from": ["member"], "to": ["member"]}),
        directional: true,
        exclusive: Exclusive::Role(EndRole::From),
        priority: 20,
        effects: Effects {
            see: Some(Directed::FORWARD),
            present: Some(PresentValue::ByPurpose(crate::sort::map([("mentions".to_string(), Directed::FORWARD)]))),
            ..Default::default()
        },
        ..Default::default()
    };
    let reciprocal = RelType {
        id: "bench_reciprocal".into(),
        ends: serde_json::json!({"from": ["member"], "to": ["member"]}),
        directional: true,
        reciprocal: true,
        priority: 15,
        effects: Effects { act: Some(Directed::FORWARD), side: Some(Directed::FORWARD), ..Default::default() },
        ..Default::default()
    };
    let present = RelType {
        id: "bench_present".into(),
        ends: serde_json::json!({"peer": ["member", "group"]}),
        is_symmetric: true,
        priority: 5,
        effects: Effects {
            see: Some(Directed::BOTH),
            present: Some(PresentValue::ByPurpose(crate::sort::map(
                ["access", "reading", "chat_alerts"].map(|p| (p.to_string(), Directed::BOTH)),
            ))),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut push = |id: String, type_id: &str, ends: Vec<End>| {
        // R2b: exercise time, member/group presence and boolean conditions on the
        // same 300-row graph. These remain true across the benchmark's switch,
        // so the warm measurement still measures graph reuse, not a cold rebuild.
        let condition = match cfg.relations.len() % 4 {
            0 => Some(serde_json::json!({"time":{"from":"00:00","to":"01:00","zone":"system"}})),
            1 => Some(serde_json::json!({"not":{"present":{"who":{"member":"m499"},"layers":["front","cocon"]}}})),
            2 => Some(serde_json::json!({"all":[true,{"not":false}]})),
            _ => None,
        };
        cfg.relations.push(Relation { id, type_id: type_id.into(), ends, condition, ..Default::default() });
    };
    for k in 0..60 {
        // Equivalent: chains of three (k even links a-b, k odd links b-c).
        let (a, b) = if k % 2 == 0 { (5 * k + 1, 5 * k + 3) } else { (5 * (k - 1) + 3, 5 * k + 1) };
        push(
            format!("eq{k}"),
            &equivalent.id,
            vec![end(EndRole::Peer, EndKind::Member, m(a)), end(EndRole::Peer, EndKind::Member, m(b))],
        );
        // Overseer: every other row oversees one of the Contains groups.
        let to = if k % 2 == 0 {
            end(EndRole::To, EndKind::Group, format!("g{}-{}", k % 10, k % 6))
        } else {
            end(EndRole::To, EndKind::Member, m(k * 7 + 2))
        };
        push(format!("ov{k}"), &overseer.id, vec![end(EndRole::From, EndKind::Member, m(300 + k)), to]);
        // Exclusive on `from`: rows 50..60 contest a `from` that rows 0..10 already hold.
        let from = if k < 50 { 200 + k } else { 200 + k - 50 };
        push(
            format!("ex{k:02}"),
            &exclusive.id,
            vec![end(EndRole::From, EndKind::Member, m(from)), end(EndRole::To, EndKind::Member, m(400 + k))],
        );
        // Present: member-member, or member-group on every third row.
        let other = if k % 3 == 0 {
            end(EndRole::Peer, EndKind::Group, format!("g{}-{}", (k + 3) % 10, k % 6))
        } else {
            end(EndRole::Peer, EndKind::Member, m(k * 11 + 250))
        };
        push(format!("pr{k}"), &present.id, vec![end(EndRole::Peer, EndKind::Member, m(k * 11)), other]);
    }
    // Reciprocal: 28 complete units (both directions) and four lone rows.
    for u in 0..28 {
        let (x, y) = (m(120 + 2 * u), m(121 + 2 * u));
        push(
            format!("rc{u}a"),
            &reciprocal.id,
            vec![end(EndRole::From, EndKind::Member, x.clone()), end(EndRole::To, EndKind::Member, y.clone())],
        );
        push(
            format!("rc{u}b"),
            &reciprocal.id,
            vec![end(EndRole::From, EndKind::Member, y), end(EndRole::To, EndKind::Member, x)],
        );
    }
    for u in 0..4 {
        push(
            format!("rc_lone{u}"),
            &reciprocal.id,
            vec![end(EndRole::From, EndKind::Member, m(180 + u)), end(EndRole::To, EndKind::Member, m(190 + u))],
        );
    }
    cfg.time_rules = serde_json::from_value(
        serde_json::json!({"version":1,"tz":"Etc/UTC","transitions":[[0,0]],"covered_until":86400000}),
    )
    .unwrap();
    for ty in [equivalent, overseer, exclusive, reciprocal, present] {
        cfg.types.insert(ty.id.clone(), ty);
    }
}

/// Eight configured layers and three named fronts, plus Body.
fn bench_system() -> System {
    let layers: BTreeMap<String, crate::front_system::Layer> = (0..8)
        .map(|i| {
            let id = format!("l{i}");
            (id.clone(), crate::front_system::Layer { id: id.clone(), name: id, level: i, deleted: false })
        })
        .collect();
    let mut fronts = BTreeMap::new();
    let mut body = Front::new("acct".into(), "Body".into());
    body.authorship_layers = None;
    body.notification_layers = None;
    body.set_presence(vec![entry("m000", "front"), entry("m050", "cocon"), entry("m100", "present")]);
    fronts.insert("acct".into(), body);
    for (n, id) in ["front-a", "front-b", "front-c"].into_iter().enumerate() {
        let mut front = Front::new(id.into(), id.into());
        front.authorship_layers = cset(&["l0", "l1"]);
        front.notification_layers = cset(&["l0"]);
        for (i, purpose) in expand::PURPOSES.iter().cycle().take(8).enumerate() {
            let layer = format!("l{}", (i + n) % 8);
            front.purpose_layers.insert((*purpose).to_string(), cset(&[layer.as_str()]));
        }
        front.set_presence(vec![entry(&format!("m{:03}", n * 3), "l0"), entry(&format!("m{:03}", n * 3 + 1), "l3")]);
        fronts.insert(id.into(), front);
    }
    System { layers, fronts }
}

fn cset(layers: &[&str]) -> Option<crate::map::Set<String>> {
    Some(layers.iter().map(|l| (*l).to_string()).collect())
}

fn bench_presence() -> crate::front_projection::Current {
    let system = bench_system();
    let resolved = system.resolve();
    crate::front_projection::Current { system, resolved }
}

fn bench_presence_after_switch() -> crate::front_projection::Current {
    let mut system = bench_system();
    system.fronts.get_mut("acct").unwrap().set_presence(vec![entry("m060", "front"), entry("m000", "cocon")]);
    let resolved = system.resolve();
    crate::front_projection::Current { system, resolved }
}

/// 400 chats: half a DM kept to a subsystem, half an internal channel kept to one member.
fn bench_chats(cfg: &Config) -> access::Chats {
    let mut chats = BTreeMap::new();
    for i in 0..400 {
        let id = format!("c{i:03}");
        let (space, listed) = if i % 2 == 0 {
            (access::SpaceKind::Dm, vec![format!("m{:03}", (i / 2) % 10 * 50)])
        } else {
            (access::SpaceKind::Internal, vec![format!("m{:03}", (i / 2) % 500)])
        };
        let listed = listed.into_iter().filter(|m| cfg.members.contains_key(m)).collect();
        chats.insert(
            id.clone(),
            access::Chat { id, kind: access::ChannelKind::MemberDm, space, listed: Ok(listed), ..Default::default() },
        );
    }
    chats
}

#[test]
fn a_composition_missing_its_policy_reads_widen_and_loosen() {
    // D-269: a composition missing `audience`/`alerts` widens and loosens, the owner's union rule.
    let bare: Dated = serde_json::from_str("{\"since_at\":10}").unwrap();
    assert_eq!(bare.audience, CompositionAudience::Widen);
    assert_eq!(bare.alerts, CompositionAlerts::Loosen);
    let explicit: Dated = serde_json::from_str("{\"audience\":\"narrow\",\"alerts\":\"tighten\"}").unwrap();
    assert_eq!(explicit.audience, CompositionAudience::Narrow);
    assert_eq!(explicit.alerts, CompositionAlerts::Tighten);
    assert_eq!(Dated::default().audience, CompositionAudience::Widen);
    assert_eq!(Dated::default().alerts, CompositionAlerts::Loosen);
}

#[test]
fn a_null_fronting_layers_pref_reads_as_the_default() {
    // D-260/§1.2: the pref is absent or null for an account that never set it; `[]` is refused
    // when written, so null must not be a deserialization error.
    let bare: Prefs = serde_json::from_str("{}").unwrap();
    assert!(bare.fronting_layers.is_empty());
    assert_eq!(bare.fronting_layers(), ["front", "cocon"]);
    let null: Prefs = serde_json::from_str("{\"fronting_layers\":null}").unwrap();
    assert!(null.fronting_layers.is_empty());
    assert_eq!(null.fronting_layers(), ["front", "cocon"]);
    let set: Prefs = serde_json::from_str("{\"fronting_layers\":[\"front\",\"quiet\"]}").unwrap();
    assert_eq!(set.fronting_layers(), ["front", "quiet"]);
}

#[test]
fn lineage_resolve_current_and_ancestors_cover_all_modes_chains_swaps_bounds_and_reversals() {
    use super::lineage::{Lineage, Remap, RemapEntry, RemapMode, RemapScope, ancestors, resolve_current};

    let entry = |id: &str, from: &[&str], to: &[&str], mode: RemapMode| RemapEntry {
        id: id.into(),
        from: from.iter().map(|s| (*s).into()).collect(),
        to: to.iter().map(|s| (*s).into()).collect(),
        mode,
        ..Default::default()
    };
    let remap = |id: &str, eff: i64, until: Option<i64>, reversed: bool, entries: Vec<RemapEntry>| Remap {
        id: id.into(),
        effective_at: eff,
        until_at: until,
        scope: RemapScope::Partial,
        entries,
        reversed,
        ..Default::default()
    };

    // All six modes at once + chains + bounded + reversed.
    let l = Lineage {
        remaps: vec![
            remap(
                "r1",
                100,
                None,
                false,
                vec![
                    entry("e1", &["wren"], &["ember"], RemapMode::Replaced),
                    entry("e2", &["moss"], &["fern"], RemapMode::Recreated),
                    entry("e3", &["sky"], &["cloud"], RemapMode::Shared),
                    entry("e4", &["sleepy"], &[], RemapMode::Dormant),
                    entry("e5", &["mystery"], &[], RemapMode::Unknown),
                    entry("e6", &["gone"], &[], RemapMode::Ended),
                ],
            ),
            // Chain: ember -> ash at 200
            remap("r2", 200, None, false, vec![entry("e7", &["ember"], &["ash"], RemapMode::Replaced)]),
            // Bounded: fern -> ivy for [150, 250)
            remap("r3", 150, Some(250), false, vec![entry("e8", &["fern"], &["ivy"], RemapMode::Replaced)]),
            // Reversed: cloud -> ghost (must be ignored)
            remap("r4", 100, None, true, vec![entry("e9", &["cloud"], &["ghost"], RemapMode::Replaced)]),
        ],
    };

    let s = |xs: &[&str]| xs.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();
    assert_eq!(
        resolve_current(&l, &s(&["wren", "moss", "sky", "sleepy", "mystery", "gone"]), 120),
        s(&["ember", "fern", "sky", "cloud", "sleepy", "mystery"])
    );
    assert_eq!(resolve_current(&l, &s(&["wren", "moss"]), 220), s(&["ash", "ivy"]));
    assert_eq!(resolve_current(&l, &s(&["wren", "moss"]), 300), s(&["ash", "fern"]), "bounded r3 expires at 250");

    // Ancestors: most-recent first; ended and reversed produce none.
    assert_eq!(ancestors(&l, "ember", 120), s(&["wren"]));
    assert_eq!(ancestors(&l, "ash", 220), s(&["ember", "wren"]), "chain returns immediate ancestor first");
    assert_eq!(ancestors(&l, "ivy", 220), s(&["fern", "moss"]));
    assert_eq!(ancestors(&l, "ivy", 300), s(&[]), "expired bounded remap has no active ancestor");
    assert_eq!(ancestors(&l, "fern", 300), s(&["moss"]));
    assert_eq!(ancestors(&l, "cloud", 220), s(&["sky"]), "shared gives from as ancestor of to");
    assert_eq!(ancestors(&l, "ghost", 220), s(&[]), "reversed remap ignored");
    assert_eq!(ancestors(&l, "gone", 220), s(&[]), "ended member has no ancestor");
    assert_eq!(ancestors(&l, "sleepy", 220), s(&[]), "dormant keeps self, no other ancestor");
    assert_eq!(ancestors(&l, "mystery", 220), s(&[]), "unknown keeps self, no other ancestor");

    // Swap in a single remap: a -> b, b -> a must not swap back.
    let swap = Lineage {
        remaps: vec![remap(
            "rs",
            100,
            None,
            false,
            vec![entry("s1", &["a"], &["b"], RemapMode::Replaced), entry("s2", &["b"], &["a"], RemapMode::Replaced)],
        )],
    };
    assert_eq!(resolve_current(&swap, &s(&["a"]), 100), s(&["b"]));
    assert_eq!(resolve_current(&swap, &s(&["b"]), 100), s(&["a"]));
    assert_eq!(ancestors(&swap, "a", 100), s(&["b"]));
    assert_eq!(ancestors(&swap, "b", 100), s(&["a"]));

    // Chained into ended: a -> b at 100, b -> ended at 200 -> ancestors(b, 200) is empty.
    let chained_end = Lineage {
        remaps: vec![
            remap("c1", 100, None, false, vec![entry("ce1", &["a"], &["b"], RemapMode::Replaced)]),
            remap("c2", 200, None, false, vec![entry("ce2", &["b"], &[], RemapMode::Ended)]),
        ],
    };
    assert_eq!(ancestors(&chained_end, "b", 200), s(&[]));

    // Competing merged ancestors: within one remap, `from` / entry order decides; across remaps,
    // more recent remap comes first (identity-i3f-r3 carry-over).
    let single_merge = Lineage {
        remaps: vec![remap("m1", 100, None, false, vec![entry("me1", &["a", "b"], &["m"], RemapMode::Replaced)])],
    };
    assert_eq!(ancestors(&single_merge, "m", 100), s(&["a", "b"]));

    let staged_merge = Lineage {
        remaps: vec![
            remap("sm1", 100, None, false, vec![entry("se1", &["a"], &["m"], RemapMode::Replaced)]),
            remap("sm2", 200, None, false, vec![entry("se2", &["b"], &["m"], RemapMode::Replaced)]),
        ],
    };
    assert_eq!(ancestors(&staged_merge, "m", 200), s(&["b", "a"]));
}

#[test]
fn remap_preview_swap_does_not_swap_back() {
    use super::access::{ChannelKind, Chat, SpaceKind};
    use super::lineage::{Remap, RemapEntry, RemapMode, RemapScope};
    use super::remap::{Inputs, preview};

    let mut cfg = Config { account_id: "acct".into(), ..Config::default() };
    for id in ["a", "b"] {
        cfg.members.insert(id.into(), Member { id: id.into(), ..Member::default() });
    }
    let swap = Remap {
        id: "rswap".into(),
        effective_at: 100,
        scope: RemapScope::Partial,
        entries: vec![
            RemapEntry {
                id: "e1".into(),
                from: vec!["a".into()],
                to: vec!["b".into()],
                mode: RemapMode::Replaced,
                ..Default::default()
            },
            RemapEntry {
                id: "e2".into(),
                from: vec!["b".into()],
                to: vec!["a".into()],
                mode: RemapMode::Replaced,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let mut chats = access::Chats::new();
    chats.insert(
        "c1".into(),
        Chat {
            id: "c1".into(),
            kind: ChannelKind::MemberDm,
            space: SpaceKind::Dm,
            listed: Ok(vec!["a".into()]),
            ..Default::default()
        },
    );
    let system = crate::front_system::System::legacy("acct", Vec::new());
    let presence = crate::front_projection::Current { resolved: system.resolve(), system };
    let moment = Moment { at: 100, presence: &presence, reader: None };
    let diff = preview(&cfg, &moment, &chats, &Inputs::default(), &swap);
    assert_eq!(diff.gains.iter().map(|m| m.heir.as_str()).collect::<Vec<_>>(), vec!["b"]);
    assert_eq!(diff.losses.iter().map(|m| m.member.as_str()).collect::<Vec<_>>(), vec!["a"]);
}

#[test]
fn reciprocal_units_resolve_before_greedy_exclusivity() {
    let mut cfg = Config { account_id: "acct".into(), release_caps: Some(IDENT4_RELEASE), ..Default::default() };
    for id in ["a", "b", "c", "d", "x"] {
        cfg.members.insert(id.into(), Member { id: id.into(), ..Default::default() });
    }
    cfg.groups.insert("g_empty".into(), Group { id: "g_empty".into(), kind: GroupKind::Group, ..Default::default() });
    cfg.types.insert(
        "bond".into(),
        RelType {
            id: "bond".into(),
            directional: true,
            reciprocal: true,
            exclusive: Exclusive::All,
            priority: 10,
            effects: Effects { see: Some(Directed::FORWARD), ..Default::default() },
            ..Default::default()
        },
    );
    let pair = |id: &str, from: &str, to: &str, to_kind: EndKind, seq: u64| Relation {
        id: id.into(),
        type_id: "bond".into(),
        ends: vec![
            End { role: EndRole::From, kind: EndKind::Member, id: from.into() },
            End { role: EndRole::To, kind: to_kind, id: to.into() },
        ],
        created_seq: Some(seq),
        ..Default::default()
    };
    cfg.relations = vec![
        // Unreciprocated a -> b arrives first (seq 1): must claim nothing.
        pair("r1_unrecip", "a", "b", EndKind::Member, 1),
        // Complete unit b <-> c (seq 2, 3): must be kept whole without colliding with itself or r1.
        pair("r2_bc", "b", "c", EndKind::Member, 2),
        pair("r3_cb", "c", "b", EndKind::Member, 3),
        // Complete unit c <-> d (seq 4, 5): collides with kept b <-> c on c, set aside whole.
        pair("r4_cd", "c", "d", EndKind::Member, 4),
        pair("r5_dc", "d", "c", EndKind::Member, 5),
        // Unreciprocated x -> empty group: must not vacuously pass reciprocity.
        pair("r6_empty", "x", "g_empty", EndKind::Group, 6),
    ];
    let presence = quiet_body(vec![]);
    let moment = Moment { at: 100, presence: &presence, reader: None };
    let counted = resolve(&cfg, &moment).counted;
    let c = counted.value();
    let see: Vec<(&str, &str)> =
        c.edges.get(&Effect::See).into_iter().flatten().map(|e| (e.from.as_str(), e.to.as_str())).collect();
    assert_eq!(see, vec![("c", "b"), ("b", "c")], "only the kept reciprocal unit b<->c produces edges");
    assert_eq!(c.exclusive_set_aside, vec!["r4_cd", "r5_dc"], "only the losing complete unit is set aside");
}

#[test]
fn ended_member_end_discards_row_at_eligibility() {
    use super::lineage::{Lineage, Remap, RemapEntry, RemapMode, RemapScope};

    let mut cfg = Config { account_id: "acct".into(), release_caps: Some(IDENT4_RELEASE), ..Default::default() };
    for id in ["a", "a1", "a2", "b", "c", "gone"] {
        cfg.members.insert(id.into(), Member { id: id.into(), ..Default::default() });
    }
    cfg.groups.insert(
        "g_sub".into(),
        Group { id: "g_sub".into(), kind: GroupKind::Subsystem, members: vec!["b".into()], ..Default::default() },
    );
    cfg.prefs.member_subsystem.insert("gone".into(), (Some("g_sub".into()), Hlc::new(1, 0, 1), "op1".into()));
    cfg.lineage = Lineage {
        remaps: vec![Remap {
            id: "rm1".into(),
            effective_at: 50,
            scope: RemapScope::Partial,
            entries: vec![
                RemapEntry {
                    id: "e1".into(),
                    from: vec!["a".into()],
                    to: vec!["a1".into(), "a2".into()],
                    mode: RemapMode::Replaced,
                    ..Default::default()
                },
                RemapEntry {
                    id: "e2".into(),
                    from: vec!["gone".into()],
                    to: vec![],
                    mode: RemapMode::Ended,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }],
    };
    cfg.types.insert(
        "t_excl".into(),
        RelType {
            id: "t_excl".into(),
            is_symmetric: true,
            exclusive: Exclusive::All,
            priority: 10,
            effects: Effects { see: Some(Directed::BOTH), ..Default::default() },
            ..Default::default()
        },
    );
    cfg.relations = vec![
        // 3-end row where one end (`gone`) ended: must be inactive and claim nothing!
        Relation {
            id: "r1_three_with_ended".into(),
            type_id: "t_excl".into(),
            ends: vec![
                End { role: EndRole::Peer, kind: EndKind::Member, id: "b".into() },
                End { role: EndRole::Peer, kind: EndKind::Member, id: "c".into() },
                End { role: EndRole::Peer, kind: EndKind::Member, id: "gone".into() },
            ],
            created_seq: Some(1),
            ..Default::default()
        },
        // 2-end row where `a` splits into [a1, a2] and `gone` ended: must be inactive and claim nothing!
        Relation {
            id: "r2_split_with_ended".into(),
            type_id: "t_excl".into(),
            ends: vec![
                End { role: EndRole::Peer, kind: EndKind::Member, id: "a".into() },
                End { role: EndRole::Peer, kind: EndKind::Member, id: "gone".into() },
            ],
            created_seq: Some(2),
            ..Default::default()
        },
        // Live row on b and a1: must NOT be blocked by r1 or r2!
        Relation {
            id: "r3_live".into(),
            type_id: "t_excl".into(),
            ends: vec![
                End { role: EndRole::Peer, kind: EndKind::Member, id: "b".into() },
                End { role: EndRole::Peer, kind: EndKind::Member, id: "a1".into() },
            ],
            created_seq: Some(3),
            ..Default::default()
        },
    ];
    let presence = quiet_body(vec![]);
    let moment = Moment { at: 100, presence: &presence, reader: None };
    let c = resolve(&cfg, &moment).counted;
    let c = c.value();
    assert!(c.exclusive_set_aside.is_empty(), "inactive rows with ended ends must claim nothing");
    let see: Vec<(&str, &str)> =
        c.edges.get(&Effect::See).into_iter().flatten().map(|e| (e.from.as_str(), e.to.as_str())).collect();
    assert_eq!(see, vec![("b", "a1"), ("a1", "b")], "only r3_live acts; pref-only Contains for ended member dropped");
}

#[test]
fn inseparable_false_overrides_lower_priority_before_closure() {
    let mut cfg = Config { account_id: "acct".into(), release_caps: Some(IDENT4_RELEASE), ..Default::default() };
    for id in ["a", "b", "c"] {
        cfg.members.insert(id.into(), Member { id: id.into(), ..Default::default() });
    }
    cfg.types.insert(
        "low_insep".into(),
        RelType {
            id: "low_insep".into(),
            is_symmetric: true,
            priority: 5,
            effects: Effects { inseparable: Some(true), ..Default::default() },
            ..Default::default()
        },
    );
    cfg.types.insert(
        "high_sep".into(),
        RelType {
            id: "high_sep".into(),
            is_symmetric: true,
            priority: 20,
            effects: Effects { inseparable: Some(false), ..Default::default() },
            ..Default::default()
        },
    );
    let peer = |id: &str, ty: &str, x: &str, y: &str| Relation {
        id: id.into(),
        type_id: ty.into(),
        ends: vec![
            End { role: EndRole::Peer, kind: EndKind::Member, id: x.into() },
            End { role: EndRole::Peer, kind: EndKind::Member, id: y.into() },
        ],
        ..Default::default()
    };
    cfg.relations =
        vec![peer("r1", "low_insep", "a", "b"), peer("r2", "low_insep", "b", "c"), peer("r3", "high_sep", "a", "b")];
    let presence = quiet_body(vec![]);
    let moment = Moment { at: 100, presence: &presence, reader: None };
    let c = resolve(&cfg, &moment).counted;
    let c = c.value();
    assert!(!c.inseparable.contains_key("a"), "higher-priority inseparable:false must remove (a,b) before closure");
    assert_eq!(
        c.inseparable.get("b"),
        Some(&crate::sort::set(["b".to_string(), "c".to_string()])),
        "(b,c) remains inseparable"
    );
}

#[test]
fn profile_posts_is_one_level_direct_active_only_d441() {
    let mut cfg = Config { account_id: "acct".into(), ..Default::default() };
    for id in ["garden", "moss", "wren", "pip"] {
        cfg.members.insert(id.into(), Member { id: id.into(), ..Default::default() });
    }
    cfg.members.insert("old".into(), Member { id: "old".into(), archived: true, ..Default::default() });
    cfg.groups.insert(
        "g_garden".into(),
        Group {
            id: "g_garden".into(),
            kind: GroupKind::Subsystem,
            members: vec!["moss".into(), "wren".into()],
            ..Default::default()
        },
    );
    cfg.groups.insert(
        "g_wren".into(),
        Group { id: "g_wren".into(), kind: GroupKind::Subsystem, members: vec!["pip".into()], ..Default::default() },
    );
    cfg.types.insert("contains".into(), RelType::contains());
    cfg.types.insert(
        "post_link".into(),
        RelType {
            id: "post_link".into(),
            directional: true,
            transitive: true,
            effects: Effects { posts: Some(Directed::FORWARD), ..Default::default() },
            ..Default::default()
        },
    );
    cfg.relations = vec![
        Relation {
            id: "r1".into(),
            type_id: "contains".into(),
            ends: vec![
                End { role: EndRole::From, kind: EndKind::Member, id: "garden".into() },
                End { role: EndRole::To, kind: EndKind::Group, id: "g_garden".into() },
            ],
            ..Default::default()
        },
        Relation {
            id: "r2".into(),
            type_id: "contains".into(),
            ends: vec![
                End { role: EndRole::From, kind: EndKind::Member, id: "wren".into() },
                End { role: EndRole::To, kind: EndKind::Group, id: "g_wren".into() },
            ],
            ..Default::default()
        },
        Relation {
            id: "r3".into(),
            type_id: "post_link".into(),
            ends: vec![
                End { role: EndRole::From, kind: EndKind::Member, id: "garden".into() },
                End { role: EndRole::To, kind: EndKind::Member, id: "old".into() },
            ],
            ..Default::default()
        },
    ];
    let presence = quiet_body(vec![]);
    let moment = Moment { at: 100, presence: &presence, reader: None };
    let c = resolve(&cfg, &moment).counted;
    assert_eq!(access::profile_posts(&cfg, c.value(), "garden"), vec!["garden", "moss", "wren"]);
    assert_eq!(access::profile_posts(&cfg, c.value(), "wren"), vec!["wren", "pip"]);
}

#[test]
fn one_shown_co_heir_exclusion_applies_to_all_types_not_group_ends_d538() {
    use super::lineage::{Lineage, Remap, RemapEntry, RemapMode, RemapScope};

    let mut cfg = Config { account_id: "acct".into(), ..Default::default() };
    for id in ["a", "a1", "a2", "b", "m1", "m2"] {
        cfg.members.insert(id.into(), Member { id: id.into(), ..Default::default() });
    }
    cfg.groups.insert(
        "g_pair".into(),
        Group {
            id: "g_pair".into(),
            kind: GroupKind::Group,
            members: vec!["m1".into(), "m2".into()],
            ..Default::default()
        },
    );
    cfg.lineage = Lineage {
        remaps: vec![Remap {
            id: "rm1".into(),
            effective_at: 50,
            scope: RemapScope::Partial,
            entries: vec![RemapEntry {
                id: "e1".into(),
                from: vec!["a".into()],
                to: vec!["a1".into(), "a2".into()],
                mode: RemapMode::Replaced,
                ..Default::default()
            }],
            ..Default::default()
        }],
    };
    // Custom (non-Dual!) one_shown type
    cfg.types.insert(
        "custom_alt".into(),
        RelType {
            id: "custom_alt".into(),
            is_symmetric: true,
            priority: 15,
            effects: Effects {
                one_shown: Some(OneShown::In(vec![ShowScope::Fronts, ShowScope::Lists])),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    cfg.relations = vec![
        Relation {
            id: "r_member_split".into(),
            type_id: "custom_alt".into(),
            ends: vec![
                End { role: EndRole::Peer, kind: EndKind::Member, id: "a".into() },
                End { role: EndRole::Peer, kind: EndKind::Member, id: "b".into() },
            ],
            ..Default::default()
        },
        Relation {
            id: "r_group_end".into(),
            type_id: "custom_alt".into(),
            ends: vec![
                End { role: EndRole::Peer, kind: EndKind::Group, id: "g_pair".into() },
                End { role: EndRole::Peer, kind: EndKind::Member, id: "m1".into() },
            ],
            ..Default::default()
        },
    ];
    let presence = quiet_body(vec![entry("a1", "front"), entry("a2", "front"), entry("b", "front")]);
    let moment = Moment { at: 100, presence: &presence, reader: None };
    let c = resolve(&cfg, &moment).counted;
    let c = c.value();
    // D-538: a1 and a2 came from one member end -> neither hides the other; b IS hidden.
    assert!(
        !c.hidden_lists.contains("a1") && !c.hidden_lists.contains("a2"),
        "co-heirs both show: {:?}",
        c.hidden_lists
    );
    assert!(c.hidden_lists.contains("b"), "other end b is hidden");
    assert_eq!(c.hidden_fronts.get("acct"), Some(&crate::sort::set(["b".to_string()])));
    // Distinct members expanded from a group end (m1, m2) still compete normally: m2 is hidden.
    assert!(c.hidden_lists.contains("m2") && !c.hidden_lists.contains("m1"), "group end members still compete");
}

/// R2a1 r2 (Astra M1, IDENTITY §5.3): a `one_shown` row whose group end expands to nobody is
/// inactive, for display too: it hides no one, groups no one and vetoes nothing, while its
/// exclusivity claims stay. Once the group has a member, the row acts.
#[test]
fn empty_group_end_makes_a_one_shown_row_inactive_for_display() {
    let peer = |kind: EndKind, id: &str| End { role: EndRole::Peer, kind, id: id.into() };
    let ty = |id: &str, priority: i32, one_shown: OneShown, exclusive: Exclusive| RelType {
        id: id.into(),
        is_symmetric: true,
        priority,
        exclusive,
        effects: Effects { one_shown: Some(one_shown), ..Default::default() },
        ..Default::default()
    };
    let on = || OneShown::In(vec![ShowScope::Fronts, ShowScope::Lists]);
    let config = |group: &[&str], types: Vec<RelType>, relations: Vec<Relation>| {
        let mut cfg = Config { account_id: "acct".into(), ..Default::default() };
        for id in ["a", "b", "c"] {
            cfg.members.insert(id.into(), Member { id: id.into(), ..Default::default() });
        }
        cfg.groups.insert(
            "g".into(),
            Group {
                id: "g".into(),
                kind: GroupKind::Group,
                members: group.iter().map(|m| m.to_string()).collect(),
                ..Default::default()
            },
        );
        cfg.types = types.into_iter().map(|t| (t.id.clone(), t)).collect();
        cfg.relations = relations;
        cfg
    };
    let row = |id: &str, type_id: &str, ends: Vec<End>| Relation {
        id: id.into(),
        type_id: type_id.into(),
        ends,
        ..Default::default()
    };
    let presence = quiet_body(vec![entry("a", "front"), entry("b", "front")]);
    let moment = Moment { at: 100, presence: &presence, reader: None };
    let hidden = |cfg: &Config| {
        let c = resolve(cfg, &moment).counted;
        (c.value().hidden_lists.clone(), c.value().hidden_fronts.clone())
    };
    let abg = || vec![peer(EndKind::Member, "a"), peer(EndKind::Member, "b"), peer(EndKind::Group, "g")];

    // One row: a, b and an empty group. Nobody is hidden until the group has a member.
    let types = vec![ty("t", 10, on(), Exclusive::Off)];
    let (lists, fronts) = hidden(&config(&[], types.clone(), vec![row("r", "t", abg())]));
    assert!(lists.is_empty() && fronts.is_empty(), "empty group end: no suppression ({lists:?}, {fronts:?})");
    let (lists, _) = hidden(&config(&["c"], types, vec![row("r", "t", abg())]));
    assert!(lists.contains("b") && !lists.contains("a"), "the group filled: the row acts ({lists:?})");

    // No veto: a higher-priority `one_shown: off` row with an empty group end does not stop a
    // lower-priority row from hiding b.
    let types = vec![ty("veto", 50, OneShown::Off, Exclusive::Off), ty("t", 10, on(), Exclusive::Off)];
    let rows = vec![
        row("r_veto", "veto", abg()),
        row("r_on", "t", vec![peer(EndKind::Member, "a"), peer(EndKind::Member, "b")]),
    ];
    let (lists, _) = hidden(&config(&[], types.clone(), rows.clone()));
    assert!(lists.contains("b"), "an inactive row vetoes nothing ({lists:?})");
    let (lists, _) = hidden(&config(&["c"], types, rows));
    assert!(lists.is_empty(), "the group filled: the veto acts ({lists:?})");

    // Claims stay: an exclusive type's inactive row still holds a and b, so a later row of that
    // type is set aside and hides no one (§5.3: empty ends do not restart exclusivity).
    let types = vec![ty("x", 10, on(), Exclusive::All)];
    let rows =
        vec![row("r1", "x", abg()), row("r2", "x", vec![peer(EndKind::Member, "a"), peer(EndKind::Member, "b")])];
    let (lists, fronts) = hidden(&config(&[], types, rows));
    assert!(lists.is_empty() && fronts.is_empty(), "claims retained: r2 stays aside ({lists:?})");
}

#[test]
fn acting_widens_to_all_types_only_with_ident4() {
    let mut cfg = Config { account_id: "acct".into(), release_caps: Some(DEPLOY5_RELEASE), ..Default::default() };
    for id in ["sol", "luna"] {
        cfg.members.insert(id.into(), Member { id: id.into(), ..Default::default() });
    }
    let dual = RelType::dual("acct");
    let dual_id = dual.id.clone();
    cfg.types.insert(dual_id.clone(), dual);
    cfg.relations.push(Relation {
        id: "r_dual".into(),
        type_id: dual_id,
        ends: vec![
            End { role: EndRole::Peer, kind: EndKind::Member, id: "sol".into() },
            End { role: EndRole::Peer, kind: EndKind::Member, id: "luna".into() },
        ],
        ..Default::default()
    });
    let presence = quiet_body(vec![entry("sol", "front")]);
    let moment = Moment { at: 100, presence: &presence, reader: None };
    let c = resolve(&cfg, &moment).counted;
    let chats: access::Chats = crate::sort::map([(
        "d1".to_string(),
        access::Chat {
            id: "d1".into(),
            kind: access::ChannelKind::MemberDm,
            space: access::SpaceKind::Dm,
            listed: Ok(vec!["luna".into()]),
            ..Default::default()
        },
    )]);
    // The deploy-5 release: a Dual acts on display only (R2a1 r2, Astra H1, Fox H1).
    assert!(!access::chat(&cfg, c.value(), &chats, "d1", None).visible, "no ident4: Dual see does not act");
    assert!(!access::may_speak(&cfg, c.value(), &chats, "d1", "sol"), "no ident4: Dual act does not act");
    // R2a2's release: every type acts.
    let cfg = Config { release_caps: Some(IDENT4_RELEASE), ..cfg };
    let c = resolve(&cfg, &moment).counted;
    assert!(access::chat(&cfg, c.value(), &chats, "d1", None).visible, "ident4: Dual see acts");
    assert!(access::may_speak(&cfg, c.value(), &chats, "d1", "sol"), "ident4: Dual act acts");
}

// ─── the config-derived graph, reused across presence-only resolves (R2a1 r3) ─────────────

/// Six members: a Dual (sol, luna), an Overseer row in force on `[200, 500)`, a custom `watch`
/// type that acts only under ident4, and `extra` more custom rows (a config edit adds one).
fn reuse_config(extra: usize, caps: Option<&'static [&'static str]>) -> Config {
    let mut cfg = Config { account_id: "acct".into(), release_caps: caps, ..Default::default() };
    for id in ["sol", "luna", "ash", "bea", "cy", "dee"] {
        cfg.members.insert(id.into(), Member { id: id.into(), ..Default::default() });
    }
    let member = |role: EndRole, id: &str| End { role, kind: EndKind::Member, id: id.into() };
    let dual = RelType::dual("acct");
    let overseer = RelType::overseer("acct");
    let watch = RelType {
        id: "watch".into(),
        ends: serde_json::json!({"from": ["member"], "to": ["member"]}),
        directional: true,
        effects: Effects { see: Some(Directed::FORWARD), act: Some(Directed::FORWARD), ..Default::default() },
        ..Default::default()
    };
    cfg.relations.push(Relation {
        id: "r_dual".into(),
        type_id: dual.id.clone(),
        ends: vec![member(EndRole::Peer, "sol"), member(EndRole::Peer, "luna")],
        ..Default::default()
    });
    cfg.relations.push(Relation {
        id: "r_over".into(),
        type_id: overseer.id.clone(),
        ends: vec![member(EndRole::From, "ash"), member(EndRole::To, "bea")],
        since_at: Some(200),
        until_at: Some(500),
        ..Default::default()
    });
    let names = ["sol", "luna", "ash", "bea", "cy", "dee"];
    for i in 0..=extra {
        cfg.relations.push(Relation {
            id: format!("r_watch{i}"),
            type_id: "watch".into(),
            ends: vec![member(EndRole::From, names[(i + 4) % 6]), member(EndRole::To, names[i % 6])],
            ..Default::default()
        });
    }
    for ty in [dual, overseer, watch] {
        cfg.types.insert(ty.id.clone(), ty);
    }
    cfg
}

fn reuse_presence(front: &str) -> crate::front_projection::Current {
    quiet_body(vec![entry(front, "front")])
}

/// Resolves with `cache` and checks the answer equals a fresh resolve; whether the graph was reused.
fn reused_equals_fresh(cfg: &Config, revision: &str, at: i64, front: &str, cache: &mut GraphCache) -> bool {
    let presence = reuse_presence(front);
    let moment = Moment { at, presence: &presence, reader: None };
    let fresh = resolve(cfg, &moment);
    let reused = resolve_reusing(cfg, &moment, revision, cache);
    assert_eq!(reused.counted, fresh.counted, "rev {revision} at {at} fronting {front}");
    assert_eq!(reused.presence, fresh.presence);
    cache.reused()
}

#[test]
fn a_presence_only_resolve_reuses_the_config_graph() {
    let cfg = reuse_config(1, Some(IDENT4_RELEASE));
    let mut cache = GraphCache::default();
    assert!(!reused_equals_fresh(&cfg, "c1", 300, "sol", &mut cache), "the first resolve fills");
    assert!(reused_equals_fresh(&cfg, "c1", 301, "ash", &mut cache), "a switch inside the window reuses");
    assert!(reused_equals_fresh(&cfg, "c1", 499, "bea", &mut cache), "up to the window's last instant");
}

#[test]
fn a_config_change_rebuilds_the_graph() {
    let mut cache = GraphCache::default();
    assert!(!reused_equals_fresh(&reuse_config(1, Some(IDENT4_RELEASE)), "c1", 300, "sol", &mut cache));
    // One more relation row is a new config revision: the graph is rebuilt, not reused.
    let edited = reuse_config(2, Some(IDENT4_RELEASE));
    assert!(!reused_equals_fresh(&edited, "c2", 300, "sol", &mut cache), "a new revision rebuilds");
    assert!(reused_equals_fresh(&edited, "c2", 300, "cy", &mut cache));
}

#[test]
fn a_release_caps_change_rebuilds_the_graph() {
    let mut cache = GraphCache::default();
    // The same config revision under two releases: acting() reads the release (Astra H1).
    assert!(!reused_equals_fresh(&reuse_config(1, Some(DEPLOY5_RELEASE)), "c1", 300, "sol", &mut cache));
    assert!(
        !reused_equals_fresh(&reuse_config(1, Some(IDENT4_RELEASE)), "c1", 300, "sol", &mut cache),
        "ident4 rebuilds"
    );
    assert!(
        !reused_equals_fresh(&reuse_config(1, Some(DEPLOY5_RELEASE)), "c1", 300, "sol", &mut cache),
        "and so does a rollback"
    );
    // The default and the explicit shipped set agree, including held review.
    assert!(!reused_equals_fresh(&reuse_config(1, None), "c1", 300, "sol", &mut cache));
    let shipped = reuse_config(1, Some(crate::sync::ENABLED_CAPS_FOR_RELEASE));
    assert!(reused_equals_fresh(&shipped, "c1", 300, "sol", &mut cache));
    assert!(
        !reused_equals_fresh(&reuse_config(1, Some(IDENT4_RELEASE)), "c1", 300, "sol", &mut cache),
        "rolling back ident3 rebuilds"
    );
}

#[test]
fn crossing_a_timed_row_boundary_rebuilds_the_graph() {
    let cfg = reuse_config(1, Some(IDENT4_RELEASE));
    let mut cache = GraphCache::default();
    assert!(!reused_equals_fresh(&cfg, "c1", 100, "ash", &mut cache), "before the Overseer row");
    assert!(reused_equals_fresh(&cfg, "c1", 199, "ash", &mut cache));
    assert!(!reused_equals_fresh(&cfg, "c1", 200, "ash", &mut cache), "its since_at");
    assert!(!reused_equals_fresh(&cfg, "c1", 500, "ash", &mut cache), "its until_at");
    assert!(!reused_equals_fresh(&cfg, "c1", 499, "ash", &mut cache), "and back before it");
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(24))]
    /// Reused and fresh resolves agree over any sequence of switches, config edits, release
    /// changes and clock moves (the moves cross the Overseer row's window both ways).
    #[test]
    fn reused_resolves_equal_fresh_ones(steps in proptest::collection::vec((0u8..4, 0u8..6), 1..40)) {
        let names = ["sol", "luna", "ash", "bea", "cy", "dee"];
        let (mut extra, mut ident4, mut at, mut front, mut revision) = (0usize, true, 300i64, "sol", 0u32);
        let mut cache = GraphCache::default();
        for (kind, value) in steps {
            match kind {
                0 => front = names[value as usize],
                1 => {
                    extra = value as usize;
                    revision += 1;
                }
                2 => ident4 = value % 2 == 0,
                _ => at = [100, 199, 200, 350, 499, 500][value as usize],
            }
            let cfg = reuse_config(extra, if ident4 { Some(IDENT4_RELEASE) } else { None });
            reused_equals_fresh(&cfg, &format!("c{revision}"), at, front, &mut cache);
        }
    }
}

#[test]
fn starter_templates_match_d540_and_omit_duality() {
    let acct = "a1";
    // Four D-540 templates exist; Duality is dropped.
    for name in ["contains", "dual", "equivalent", "overseer"] {
        let id = stable_id(acct, &format!("reltype:{name}"));
        assert_eq!(template(acct, &id), Some(name));
        let (tid, patches) = template_patches(acct, name).expect("template patches exist");
        assert_eq!(tid, id);
        assert!(patches[0]["name"].is_string(), "{name} v1 patch has name");
        assert_eq!(patches[1]["template"], name, "{name} v2 patch carries template");
    }
    assert_eq!(template(acct, &stable_id(acct, "reltype:duality")), None);
    assert!(template_patches(acct, "duality").is_none());

    // Permanent templates: only contains and dual.
    assert!(is_permanent_template(acct, &stable_id(acct, "reltype:contains")));
    assert!(is_permanent_template(acct, &stable_id(acct, "reltype:dual")));
    assert!(!is_permanent_template(acct, &stable_id(acct, "reltype:equivalent")));
    assert!(!is_permanent_template(acct, &stable_id(acct, "reltype:overseer")));

    // Exact §5.4 / D-540 defaults (D-265: see_messages never on in any template):
    let eq = RelType::equivalent(acct);
    assert!(eq.is_symmetric && !eq.directional && eq.transitive);
    assert_eq!(eq.priority, 30);
    assert_eq!(eq.effects.see, Some(Directed::BOTH));
    assert_eq!(eq.effects.act, Some(Directed::BOTH));
    assert_eq!(eq.effects.side, Some(Directed::BOTH));
    assert_eq!(eq.effects.inseparable, Some(true));
    assert_eq!(eq.effects.one_shown, Some(OneShown::Off));
    assert_eq!(eq.effects.see_messages, Some(Directed::OFF));
    assert!(matches!(eq.effects.present, Some(PresentValue::ByPurpose(ref m)) if m.len() == 5));

    let ov = RelType::overseer(acct);
    assert!(!ov.is_symmetric && ov.directional && !ov.transitive);
    assert_eq!(ov.priority, 10);
    assert_eq!(ov.effects.see, Some(Directed::FORWARD));
    assert_eq!(ov.effects.listed, Some(Directed::FORWARD));
    assert_eq!(ov.effects.act, Some(Directed::OFF));
    assert_eq!(ov.effects.inseparable, Some(false));
    assert_eq!(ov.effects.present, Some(PresentValue::Off));
    assert_eq!(ov.effects.see_messages, Some(Directed::OFF));

    let dual = RelType::dual(acct);
    assert_eq!(dual.priority, 25);
    assert_eq!(dual.effects.see, Some(Directed::BOTH));
    assert_eq!(dual.effects.act, Some(Directed::BOTH));
    assert_eq!(dual.effects.inseparable, Some(false));
    assert_eq!(dual.effects.see_messages, Some(Directed::OFF));
    assert!(matches!(dual.effects.one_shown, Some(OneShown::In(ref s)) if s.len() == 3));
}

/// §3.6 (S1a): a row's own switches were chosen for "M in G". While the pref points M at another group the link is
/// as shipped, in the resolver and in the effect preview alike; back at G they count again, tombstone or not.
#[test]
fn switches_count_only_for_the_group_they_were_set_for() {
    let account = "acct";
    let bridge = |group: &str, effects: serde_json::Value| -> Relation {
        serde_json::from_value(serde_json::json!({"id": legacy_contains_id(account, "m"),
            "type_id": contains_type_id(account), "created_seq": 1, "link_clock": "000000000001-0000-00000001",
            "effects": effects, "ends": [{"role": "from", "kind": "member", "id": "m"},
                {"role": "to", "kind": "group", "id": group}]}))
        .unwrap()
    };
    let switches = || serde_json::json!({"see": null, "inseparable": true});
    let config = |row: Relation, pref: Option<&str>| {
        let mut cfg = Config { account_id: account.into(), relations: vec![row], ..Default::default() };
        for id in ["m", "p", "q"] {
            cfg.members.insert(id.into(), Member { id: id.into(), ..Default::default() });
        }
        for (id, part) in [("g", "p"), ("g2", "q")] {
            let members = vec![part.to_string()];
            cfg.groups
                .insert(id.into(), Group { id: id.into(), kind: GroupKind::Subsystem, members, ..Default::default() });
        }
        cfg.types.insert(contains_type_id(account), RelType::contains_for(account));
        if let Some(group) = pref {
            let link = (Some(group.to_string()), Hlc::new(9, 0, 1), String::new());
            cfg.prefs.member_subsystem.insert("m".into(), link);
        }
        cfg
    };
    let presence = quiet_body(vec![entry("m", "front")]);
    let answer = |cfg: &Config| {
        let r = resolve(cfg, &Moment { at: 1, presence: &presence, reader: None });
        serde_json::to_value(r.counted.value()).unwrap()
    };
    let rows = |cfg: &Config| expand::preview_rows(cfg).into_iter().map(|r| r.effects).collect::<Vec<_>>();
    let chosen = config(bridge("g", switches()), None);
    assert_ne!(answer(&chosen), answer(&config(bridge("g", serde_json::json!({})), None)), "the switches do something");

    let moved = config(bridge("g", switches()), Some("g2"));
    assert_eq!(answer(&moved), answer(&config(bridge("g", serde_json::json!({})), Some("g2"))));
    assert_eq!(rows(&moved), [EffectOverrides::default()]);
    // a write of its own won the link of a pref's row: whatever its effects were written for, and that group too
    for of in ["g", "g2", ""] {
        let mut own = config(bridge("g2", switches()), None);
        own.relations[0].effects_for = Some(of.into());
        assert_eq!(answer(&own), answer(&config(bridge("g2", serde_json::json!({})), None)), "{of:?}");
        assert_eq!(rows(&own), [EffectOverrides::default()], "{of:?}");
    }
    for deleted in [false, true] {
        let mut back = config(bridge("g", switches()), Some("g"));
        back.relations[0].deleted = deleted;
        assert_eq!(answer(&back), answer(&chosen), "deleted: {deleted}");
        assert_eq!(rows(&back), [chosen.relations[0].effects.clone()]);
    }
}
