//! R2b: conditions must agree on the cold path, the warm path and replay.
use chorus_core::{front_projection::Current, front_system::System, hlc::Hlc, identity::*, model, op};
use serde_json::{Value, json};

fn patch(n: u64, payload: Value) -> op::Op {
    let account = stable_id("r2b", "account");
    op::Op {
        id: stable_id("r2b", &format!("op{n}")),
        scope: format!("account:{account}"),
        entity_id: Some(account),
        hlc: Hlc::new(n, 0, 1),
        kind: "system.set".into(),
        v: 2,
        payload,
        device_at: n as i64,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: Default::default(),
        seen_seq: 0,
        member_id: None,
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    }
}

#[test]
fn time_rules_stale_zone_renewal_rejected_preserves_history() {
    let rules = |tz, offset| json!({"version":1,"tz":tz,"transitions":[[0,offset]],"covered_until":40_000_000_000_i64});
    let mut london = patch(9, json!({"timezone":"Europe/London"}));
    london.v = 1;
    let initial = patch(10, json!({"time_rules":rules("Europe/London",0)}));
    assert!(matches!(op::validate(&initial), Ok(op::Known::Yes(_))), "system.set v2 is recognized");
    let mut manila = patch(19, json!({"timezone":"Asia/Manila"}));
    manila.v = 1;
    let change = patch(20, json!({"time_rules":rules("Asia/Manila",480)}));
    let stale = patch(30, json!({"time_rules":rules("Europe/London",60)}));
    let renewal = patch(40, json!({"time_rules":rules("Asia/Manila",500)}));
    // Change-only intermediate state: the retained historical schedule is rebound to the winning
    // zone and timezone clock, and coverage ends at the change (no London label left behind).
    let intermediate = model::project([&london, &initial, &manila]);
    let r = intermediate.row("system", london.entity().unwrap()).unwrap();
    let held: TimeRules = serde_json::from_value(r.fields["time_rules"].clone()).unwrap();
    assert_eq!(held.tz, "Asia/Manila");
    assert_eq!(held.tz_clock, Some(manila.hlc));
    assert_eq!(held.covered_until, 19);
    assert_eq!(held.transitions, vec![(0, 0)]);
    let ops = [london, initial, manila, change, stale, renewal];
    let expected = json!([[0, 0], [19, 480], [40, 500]]);
    for ordered in [ops.iter().collect::<Vec<_>>(), ops.iter().rev().collect()] {
        let p = model::project(ordered);
        let r = p.row("system", ops[0].entity().unwrap()).unwrap();
        assert_eq!(r.fields["time_rules"]["tz"], "Asia/Manila");
        assert_eq!(r.fields["time_rules"]["transitions"], expected);
    }
}

/// F3: zone-only changes and same-zone clock changes rebind projected schedule metadata to the
/// winning timezone/clock, preserve historical offsets, never add coverage, refuse stale writes,
/// and replay identically in any op order. A time condition is false (and `not time` true) in the
/// coverage gap until a matching-zone renewal arrives.
#[test]
fn timezone_and_clock_changes_rebind_metadata_without_new_coverage() {
    let rules = |extra: Value, offset: i64, covered: i64| {
        let mut r = json!({"version":1,"tz":"Asia/Manila","transitions":[[0,offset]],"covered_until":covered});
        if let Some(tz_clock) = extra.get("tz_clock") {
            r["tz_clock"] = tz_clock.clone();
        }
        json!({"time_rules": r})
    };
    let mut london = patch(9, json!({"timezone":"Europe/London"}));
    london.v = 1;
    let initial = patch(
        10,
        json!({"time_rules":{"version":1,"tz":"Europe/London","transitions":[[0,0]],"covered_until":40_000_000_000_i64}}),
    );
    let mut manila = patch(19, json!({"timezone":"Asia/Manila"}));
    manila.v = 1;
    // Same-zone timezone write with a newer clock: metadata binds to this clock, no truncation.
    let mut clock = patch(25, json!({"timezone":"Asia/Manila"}));
    clock.v = 1;
    let stale = patch(30, rules(json!({"tz_clock": manila.hlc}), 60, 50_000_000_000));
    let renewal = patch(40, rules(json!({}), 500, 50_000_000_000));
    let ops = [london.clone(), initial.clone(), manila.clone(), clock.clone(), stale.clone(), renewal.clone()];
    let row_of = |ordered: Vec<&op::Op>| {
        let p = model::project(ordered);
        let r = p.row("system", ops[0].entity().unwrap()).unwrap();
        let rules: TimeRules = serde_json::from_value(r.fields["time_rules"].clone()).unwrap();
        assert_eq!(r.fields["timezone"], "Asia/Manila");
        assert_eq!(rules.tz, "Asia/Manila");
        assert_eq!(rules.tz_clock, Some(clock.hlc), "binding clock follows the winning timezone write");
        assert_eq!(
            rules.transitions,
            vec![(0, 0), (19, 500)],
            "historical offset kept; renewal continues from coverage end"
        );
        assert_eq!(
            rules.covered_until, 50_000_000_000,
            "the renewal sets its own coverage; zone changes never add any"
        );
        assert_eq!(r.clocks.get("time_rules"), Some(renewal.hlc));
        rules
    };
    let forward = row_of(ops.iter().collect());
    let reverse = row_of(ops.iter().rev().collect());
    assert_eq!(forward, reverse, "replay order converges");

    // After the zone change, before any same-zone renewal: coverage ended at the change time.
    let zone_only = model::project([&london, &initial, &manila]);
    let r = zone_only.row("system", ops[0].entity().unwrap()).unwrap();
    let held: TimeRules = serde_json::from_value(r.fields["time_rules"].clone()).unwrap();
    assert_eq!(held.tz, "Asia/Manila");
    assert_eq!(held.tz_clock, Some(manila.hlc));
    assert_eq!(held.covered_until, 19);
    assert_eq!(held.transitions, vec![(0, 0)]);
    let cfg = Config { time_rules: held, ..Config::default() };
    let time = json!({"time":{"from":"00:00","to":"23:59","zone":"system"}});
    assert!(!condition::eval(&cfg, &[], 100, &time), "outside coverage a time test is false");
    assert!(condition::eval(&cfg, &[], 100, &json!({"not":time})), "and its negation is true in the gap");

    // Same-zone clock change alone never truncates or extends coverage.
    let same_zone = model::project([&london, &initial, &manila, &clock]);
    let r = same_zone.row("system", ops[0].entity().unwrap()).unwrap();
    let held: TimeRules = serde_json::from_value(r.fields["time_rules"].clone()).unwrap();
    assert_eq!(held.tz, "Asia/Manila");
    assert_eq!(held.tz_clock, Some(clock.hlc));
    assert_eq!(held.covered_until, 19);
    assert_eq!(held.transitions, vec![(0, 0)]);

    // The stale renewal (older timezone clock) is refused; the matching renewal restores coverage.
    let after_renewal = model::project(ops.iter().rev().collect::<Vec<_>>());
    let r = after_renewal.row("system", ops[0].entity().unwrap()).unwrap();
    let cfg =
        Config { time_rules: serde_json::from_value(r.fields["time_rules"].clone()).unwrap(), ..Config::default() };
    assert!(condition::eval(&cfg, &[], 100, &time), "the matching renewal restores time tests");
}

/// F6: the warm GraphCache crossing an offset transition boundary rebuilds for the new offset and
/// matches a cold resolve on both sides of the transition and the next local-time boundary.
#[test]
fn warm_condition_crosses_an_offset_transition_and_rebuilds() {
    let transition = 12 * 60 * 60_000_i64;
    let mut cfg = config(json!({"time":{"from":"12:30","to":"13:30","zone":"system"}}));
    cfg.time_rules = serde_json::from_value(json!({
        "version":1,"tz":"Etc/UTC","transitions":[[0,0],[transition,60]],"covered_until":10*transition
    }))
    .unwrap();
    assert_eq!(timed_bounds(&cfg, transition - 1).1, transition, "the transition is a cache expiry");
    assert_eq!(timed_bounds(&cfg, transition).0, transition);
    let system = System::legacy("acct", vec![]);
    let presence = Current { resolved: system.resolve(), system };
    let mut cache = GraphCache::default();
    for (at, active, reused) in [
        (transition - 1, false, false),           // 11:59:59.999 local: outside 12:30-13:30
        (transition, true, false),                // crossing the offset transition rebuilds: 13:00 local
        (transition + 1, true, true),             // reused inside the new offset's window
        (transition + 30 * 60_000, false, false), // 13:30 local boundary rebuilds
        (transition + 30 * 60_000 + 1, false, true),
    ] {
        let m = Moment { at, presence: &presence, reader: None };
        let result = resolve_reusing(&cfg, &m, "offset", &mut cache);
        assert_eq!(!result.counted.value().edges.is_empty(), active, "at {at}");
        assert_eq!(cache.reused(), reused, "at {at}");
        assert_eq!(result.counted, resolve(&cfg, &m).counted, "at {at}");
    }
}

fn config(condition: Value) -> Config {
    let mut cfg = Config { account_id: "acct".into(), release_caps: Some(&["ident4"]), ..Config::default() };
    for id in ["a", "b"] {
        cfg.members.insert(id.into(), Member { id: id.into(), ..Member::default() });
    }
    cfg.types.insert(
        "t".into(),
        RelType {
            id: "t".into(),
            effects: Effects { see: Some(Directed::BOTH), ..Effects::default() },
            ..RelType::default()
        },
    );
    cfg.relations.push(Relation {
        id: "r".into(),
        type_id: "t".into(),
        condition: Some(condition),
        ends: vec![
            End { role: EndRole::Peer, kind: EndKind::Member, id: "a".into() },
            End { role: EndRole::Peer, kind: EndKind::Member, id: "b".into() },
        ],
        ..Relation::default()
    });
    cfg.time_rules =
        serde_json::from_value(json!({"version":1,"tz":"Etc/UTC","transitions":[[0,0]],"covered_until":86400000}))
            .unwrap();
    cfg
}

#[test]
fn warm_condition_boundary_rebuilds_and_matches_cold() {
    let cfg = config(json!({"time":{"from":"00:01","to":"00:02","zone":"system"}}));
    assert_eq!(
        timed_bounds(&cfg, 59_999),
        (0, 60_000),
        "the server's outer resolution cache also expires at the condition boundary"
    );
    assert_eq!(timed_bounds(&cfg, 60_000), (60_000, 120_000));
    let system = System::legacy("acct", vec![]);
    let presence = Current { resolved: system.resolve(), system };
    let mut cache = GraphCache::default();
    for (at, active, reused) in [
        (59_999, false, false),
        (60_000, true, false),
        (60_001, true, true),
        (120_000, false, false),
        (59_999, false, false),
    ] {
        let m = Moment { at, presence: &presence, reader: None };
        let result = resolve_reusing(&cfg, &m, "unchanged", &mut cache);
        assert_eq!(!result.counted.value().edges.is_empty(), active, "at {at}");
        assert_eq!(cache.reused(), reused, "at {at}");
        assert_eq!(result.counted, resolve(&cfg, &m).counted);
    }
}

#[test]
fn warm_presence_condition_rebuilds_when_its_truth_changes() {
    use chorus_core::{front::SubjectType, front_system::Presence};
    let cfg = config(json!({"present":{"who":{"member":"a"},"layers":["front"]}}));
    let mut cache = GraphCache::default();
    for active in [false, true, false] {
        let entries = if active {
            vec![Presence {
                subject_type: SubjectType::Member,
                subject_id: "a".into(),
                layer_id: "front".into(),
                is_primary: false,
            }]
        } else {
            vec![]
        };
        let system = System::legacy("acct", entries);
        let presence = Current { resolved: system.resolve(), system };
        let m = Moment { at: 1, presence: &presence, reader: None };
        let r = resolve_reusing(&cfg, &m, "same", &mut cache);
        assert_eq!(!r.counted.value().edges.is_empty(), active);
        assert_eq!(r.counted, resolve(&cfg, &m).counted);
    }
}

#[test]
fn time_rules_equal_clocks_keep_the_canonical_lww_winner() {
    let mut zone = patch(1, json!({"timezone":"Etc/UTC"}));
    zone.v = 1;
    let mut x =
        patch(2, json!({"time_rules":{"version":1,"tz":"Etc/UTC","transitions":[[0,10]],"covered_until":1000}}));
    let mut y =
        patch(3, json!({"time_rules":{"version":1,"tz":"Etc/UTC","transitions":[[0,20]],"covered_until":1000}}));
    x.hlc = Hlc::new(2, 0, 1);
    y.hlc = x.hlc;
    let expected = if x.id < y.id { 10 } else { 20 };
    let p = model::project([&zone, &x, &y]);
    let r = p.row("system", zone.entity().unwrap()).unwrap();
    assert_eq!(r.fields["time_rules"]["transitions"], json!([[0, expected]]));
}

#[test]
fn condition_reads_recorded_members_through_current_lineage() {
    use chorus_core::{front::SubjectType, front_system::Presence};
    // (condition names, recorded subject): both read as the heir `b` after `a` is replaced by it,
    // so either side alone needs lineage (an old id in the condition, or an old recorded id).
    for (named, recorded) in [("a", "b"), ("b", "a"), ("a", "a")] {
        let mut cfg = config(json!({"present":{"who":{"member":named}}}));
        cfg.members.insert("c".into(), Member { id: "c".into(), ..Member::default() });
        cfg.relations[0].ends[0].id = "c".into();
        cfg.lineage.remaps.push(lineage::Remap {
            id: "remap".into(),
            effective_at: 50,
            entries: vec![lineage::RemapEntry {
                id: "entry".into(),
                from: vec!["a".into()],
                to: vec!["b".into()],
                mode: lineage::RemapMode::Replaced,
                ..Default::default()
            }],
            ..Default::default()
        });
        let system = System::legacy(
            "acct",
            vec![Presence {
                subject_type: SubjectType::Member,
                subject_id: recorded.into(),
                layer_id: "front".into(),
                is_primary: false,
            }],
        );
        let presence = Current { resolved: system.resolve(), system };
        let r = resolve(&cfg, &Moment { at: 100, presence: &presence, reader: None });
        assert!(!r.counted.value().edges.is_empty(), "condition {named}, recorded {recorded}: both read as b");
    }
}

/// IDENTITY §3.2's server checks: a device writing a malformed schedule or condition now is refused
/// (`validate_new`, ingest), while a log that already holds one replays it as opaque (`validate`,
/// projection and restore), as every older core treated an unknown v2 (R2b takeover).
#[test]
fn malformed_schedules_and_conditions_are_refused_live_and_opaque_on_replay() {
    let unsorted =
        patch(7, json!({"time_rules":{"version":1,"tz":"Etc/UTC","transitions":[[5,0],[0,0]],"covered_until":1000}}));
    let mut condition = patch(8, json!({"condition":{"time":{"from":"09:00","to":"17:00","zone":"device"}}}));
    condition.kind = "relationship.set".into();
    condition.entity_id = Some(stable_id("r2b", "row"));
    for bad in [&unsorted, &condition] {
        assert!(op::validate_new(bad).is_err(), "{} is refused at ingest", bad.kind);
        assert_eq!(op::validate(bad), Ok(op::Known::Opaque), "{} replays as opaque", bad.kind);
    }
    let good =
        patch(9, json!({"time_rules":{"version":1,"tz":"Etc/UTC","transitions":[[0,0],[5,0]],"covered_until":1000}}));
    assert!(matches!(op::validate_new(&good), Ok(op::Known::Yes(_))));
}

#[test]
fn time_rule_capability_ignores_opaque_schedules_and_waits_for_release() {
    let valid = patch(5, json!({"time_rules":{"version":1,"tz":"Etc/UTC","transitions":[[0,0]],"covered_until":1000}}));
    assert_eq!(chorus_core::sync::needs_for([&valid], &["ident4"]), vec!["ident4"]);
    assert!(chorus_core::sync::needs_for([&valid], &[]).is_empty());
    for (version, rules) in [
        (3, valid.payload["time_rules"].clone()),
        (2, json!({"version":2,"tz":"Etc/UTC","transitions":[[0,0]],"covered_until":1000})),
    ] {
        let mut op = patch(6, json!({"time_rules":rules}));
        op.v = version;
        assert!(chorus_core::sync::needs_for([&op], &["ident4"]).is_empty(), "opaque system schedule does not act");
    }
}

#[test]
fn condition_grammar_and_time_rule_shape_are_bounded() {
    for expression in [
        json!({}),
        json!({"not":true,"all":[]}),
        json!({"present":{"who":{"state":"s"}}}),
        json!({"present":{"who":"reader"}}),
        json!({"time":{"from":"24:00","to":"01:00","zone":"system"}}),
        json!({"time":{"from":"00:00","to":"01:00","zone":"device"}}),
        json!({"time":{"from":"00:00","to":"01:00","zone":"system","days":[8]}}),
    ] {
        assert!(!condition::valid(&expression), "{expression}");
    }
    assert!(condition::valid(&json!({"all":vec![true;63]})));
    assert!(!condition::valid(&json!({"all":vec![true;64]})));
    let mut nested = json!(true);
    for _ in 0..7 {
        nested = json!({"not":nested});
    }
    assert!(condition::valid(&nested));
    assert!(!condition::valid(&json!({"not":nested})));
    let rules = json!({"version":1,"tz":"Etc/UTC","transitions":[[0,0],[100,60]],"covered_until":1000});
    assert!(condition::valid_time_rules(&rules));
    for (key, value) in [
        ("version", json!(2)),
        ("tz", json!("../UTC")),
        ("tz_clock", json!("bad-clock")),
        ("transitions", json!([[100, 0], [0, 0]])),
        ("transitions", json!([[0, 0], [0, 60]])),
        ("transitions", json!([[0, 1441]])),
        ("covered_until", json!(100)),
        ("future_field", json!(true)),
    ] {
        let mut invalid = rules.clone();
        invalid[key] = value;
        assert!(!condition::valid_time_rules(&invalid), "{invalid}");
    }
}

#[test]
fn same_zone_renewal_with_stale_timezone_clock_is_ignored() {
    let mut zone = patch(1, json!({"timezone":"Etc/UTC"}));
    zone.v = 1;
    let initial =
        patch(2, json!({"time_rules":{"version":1,"tz":"Etc/UTC","transitions":[[0,0]],"covered_until":1000}}));
    let mut new_clock = patch(3, json!({"timezone":"Etc/UTC"}));
    new_clock.v = 1;
    let stale = patch(
        4,
        json!({"time_rules":{"version":1,"tz":"Etc/UTC","tz_clock":zone.hlc,"transitions":[[0,60]],"covered_until":2000}}),
    );
    let p = model::project([&stale, &zone, &new_clock, &initial]);
    let row = p.row("system", zone.entity().unwrap()).unwrap();
    assert_eq!(row.fields["time_rules"]["transitions"], json!([[0, 0]]));
    assert_eq!(row.fields["time_rules"]["covered_until"], 1000);
    assert_eq!(row.clocks.get("time_rules"), Some(initial.hlc));
}

#[test]
fn unavailable_follow_recovery_does_not_satisfy_a_condition() {
    use chorus_core::{front::SubjectType, front_system::Presence};
    let cfg = config(json!({"present":{"who":{"member":"a"}}}));
    let mut system = System::legacy(
        "acct",
        vec![Presence {
            subject_type: SubjectType::Member,
            subject_id: "a".into(),
            layer_id: "front".into(),
            is_primary: false,
        }],
    );
    system.fronts.get_mut("acct").unwrap().set_follow(Some("missing".into()), Hlc::new(1, 0, 1));
    let presence = Current { resolved: system.resolve(), system };
    assert_eq!(presence.resolved["acct"].state, chorus_core::front_system::FollowState::Unavailable);
    assert!(!presence.resolved["acct"].effective.is_empty(), "own entries are retained for recovery display");
    let r = resolve(&cfg, &Moment { at: 100, presence: &presence, reader: None });
    assert!(r.counted.value().edges.is_empty(), "display-only fallback cannot activate functional relations");
}

/// `identity_shown` (the web and Android Dual display bridge) reads a condition from the same
/// recorded fronts it displays: one partial front object must not turn every condition false,
/// and an unavailable follow's recovery entries still never satisfy one (R2b takeover).
#[test]
fn identity_shown_conditions_read_the_displayed_recorded_fronts() {
    let data: Value =
        serde_json::from_str(include_str!("../../../../fixtures/identity/relations/dual_groups.json")).unwrap();
    let case = data["cases"].as_array().unwrap().iter().find(|c| c["name"] == "ab primary").unwrap();
    let mut p = case["projection"].clone();
    p["rows"]["relationship"]["r"]["fields"]["condition"] = json!({"present":{"who":{"member":"a"}}});
    let entry = |id: &str| json!({"subject_type":"member","subject_id":id,"layer_id":"front","is_primary":id == "b"});
    let effective = json!([entry("a"), entry("b")]);
    p.as_object_mut().unwrap().remove("fronts");
    for (state, grouped) in [("independent", true), ("unavailable", false)] {
        // Only the keys the display bridge reads: no `own`, `name` or purpose pools.
        p["front_systems"] =
            json!({"acct":{"resolved":{"acct":{"deleted":false,"state":state,"effective":effective}}}});
        let got = identity_shown(&p, "acct", 10);
        assert_eq!(!got.groups.is_empty(), grouped, "{state}: {got:?}");
    }
}

/// F2 / F6: the display bridge and the resolver share one D-181 recorded-presence predicate across
/// every follow state, deleted exclusion, partial front JSON and the legacy `fronts` fallback.
#[test]
fn identity_shown_conditions_follow_the_shared_recorded_predicate() {
    use chorus_core::front_system::{FollowState, Presence, ResolvedFront};
    use chorus_core::map::Map as BTreeMap;

    let data: Value =
        serde_json::from_str(include_str!("../../../../fixtures/identity/relations/dual_groups.json")).unwrap();
    let original =
        data["cases"].as_array().unwrap().iter().find(|c| c["name"] == "ab primary").unwrap()["projection"].clone();
    let entry = |id: &str| json!({"subject_type":"member","subject_id":id,"layer_id":"front","is_primary":id == "b"});
    let effective = json!([entry("a"), entry("b")]);
    let states: [(&str, FollowState, bool); 4] = [
        ("independent", FollowState::Independent, true),
        ("following", FollowState::Following, true),
        ("overridden", FollowState::Overridden, true),
        ("unavailable", FollowState::Unavailable, false),
    ];
    for (name, state, recorded) in states {
        let entries: Vec<Presence> = serde_json::from_value(effective.clone()).unwrap();
        let decoded_state = serde_json::from_value::<FollowState>(json!(name)).unwrap();
        assert_eq!(decoded_state, state);
        let projected = [("acct", false, decoded_state, entries.clone())];
        let from_projection = condition::recorded_projected(&projected);
        let mut typed = BTreeMap::new();
        typed.insert(
            "acct".to_string(),
            ResolvedFront {
                id: "acct".into(),
                name: "Body".into(),
                deleted: false,
                own: entries.clone(),
                effective: entries.clone(),
                source: None,
                state,
                issue: None,
                authorship: entries.clone(),
                notifications: entries.clone(),
                purpose_candidates: Default::default(),
            },
        );
        let from_resolver = condition::recorded(&typed);
        assert_eq!(
            from_projection.iter().map(|(id, e)| (*id, *e)).collect::<Vec<_>>(),
            from_resolver.iter().map(|(id, e)| (*id, *e)).collect::<Vec<_>>(),
            "{name}: the shared predicate gives the resolver's answer"
        );
        assert_eq!(!from_projection.is_empty(), recorded, "{name}: recorded presence");

        // The display bridge's condition input follows the same predicate for full JSON.
        let mut p = original.clone();
        p["rows"]["relationship"]["r"]["fields"]["condition"] = json!({"present":{"who":{"member":"a"}}});
        p.as_object_mut().unwrap().remove("fronts");
        p["front_systems"] = json!({"acct":{"resolved":{"acct":{"deleted":false,"state":name,"effective":effective}}}});
        let got = identity_shown(&p, "acct", 10);
        assert_eq!(!got.groups.is_empty(), recorded, "{name}: condition sees recorded presence");

        // Availability still leaves an unavailable follow visible for recovery display: an
        // unconditional Dual row still acts on its entries while the condition above stays false.
        if state == FollowState::Unavailable {
            p["rows"]["relationship"]["r"]["fields"]["condition"] = json!(true);
            let got = identity_shown(&p, "acct", 10);
            assert!(!got.hidden_lists.is_empty(), "unavailable follow keeps its display entries for recovery: {got:?}");
        }
    }

    // A deleted front is neither displayed nor recorded.
    let mut p = original.clone();
    p["rows"]["relationship"]["r"]["fields"]["condition"] = json!(true);
    p.as_object_mut().unwrap().remove("fronts");
    p["front_systems"] =
        json!({"acct":{"resolved":{"acct":{"deleted":true,"state":"independent","effective":effective}}}});
    let got = identity_shown(&p, "acct", 10);
    assert!(got.hidden_fronts.is_empty(), "deleted front is never displayed: {got:?}");
    let projected = ("acct", true, FollowState::Independent, Vec::new());
    assert!(condition::recorded_projected(&[projected]).is_empty(), "deleted front is never recorded");

    // Partial JSON (no `state`, no `deleted`) and an unknown state decode through the same predicate.
    let (deleted, state, entries) = condition::projected_front(&json!({"effective": effective}));
    assert!(!deleted && state == FollowState::Independent && entries.len() == 2);
    let mut p = original.clone();
    p["rows"]["relationship"]["r"]["fields"]["condition"] = json!({"present":{"who":{"member":"a"}}});
    p.as_object_mut().unwrap().remove("fronts");
    p["front_systems"] = json!({"acct":{"resolved":{"acct":{"effective":effective}}}});
    assert!(!identity_shown(&p, "acct", 10).groups.is_empty(), "partial front JSON still records presence");
    let (_, unknown, _) = condition::projected_front(&json!({"state":"future_state","effective":effective}));
    assert_eq!(unknown, FollowState::Unavailable, "an unknown state never acts as recorded presence");

    // The legacy `fronts` fallback (no `front_systems`) feeds the same predicate.
    let mut legacy = original.clone();
    legacy["rows"]["relationship"]["r"]["fields"]["condition"] = json!({"present":{"who":{"member":"a"}}});
    assert!(!identity_shown(&legacy, "acct", 10).groups.is_empty(), "legacy fronts fallback records presence");
}

/// F6: a remap preview reads its eligible rows through the same recorded-presence input as the
/// resolver (condition-bearing rows are active only while their condition holds).
#[test]
fn remap_preview_reads_condition_bearing_rows_from_recorded_presence() {
    use chorus_core::front::SubjectType;
    use chorus_core::front_system::Presence;

    let run = |condition: Value| {
        let mut cfg = config(condition);
        cfg.members.insert("c".into(), Member { id: "c".into(), ..Member::default() });
        let remap: lineage::Remap = serde_json::from_value(json!({
            "id": "rm",
            "effective_at": 50,
            "scope": "partial",
            "entries": [{"id": "e1", "from": ["a"], "to": ["c"], "mode": "replaced", "past": "heirs"}]
        }))
        .unwrap();
        let system = System::legacy(
            "acct",
            vec![Presence {
                subject_type: SubjectType::Member,
                subject_id: "a".into(),
                layer_id: "front".into(),
                is_primary: false,
            }],
        );
        let presence = Current { resolved: system.resolve(), system };
        let moment = Moment { at: 100, presence: &presence, reader: None };
        remap::preview(&cfg, &moment, &Default::default(), &Default::default(), &remap)
    };
    let active = run(json!({"present":{"who":{"member":"a"}}}));
    let inactive = run(json!({"present":{"who":{"member":"missing"}}}));
    let relation = |p: &remap::Preview| {
        p.gains.iter().any(|g| g.what == remap::What::Relation && g.id == "r")
            || p.losses.iter().any(|l| l.what == remap::What::Relation && l.id == "r")
    };
    assert!(relation(&active), "a satisfied condition keeps the row in the preview");
    assert!(!relation(&inactive), "a false condition drops the row from the preview");
}
