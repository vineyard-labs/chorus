//! The server loader (`identity_load`) on worlds built through the real ingest path.
//!
//! Each test states one thing the loader must carry over: nested subsystems with their groups and
//! pref clocks, an archived part, a malformed stored member list, a deleted channel, and a named
//! front with configured layers (which stage 2 reads). The last test prints every statement's plan
//! and asserts none of them scans a table that grows with history.

mod common;

use chorus_core::identity::access::ChannelKind;
use chorus_core::identity::access::Malformed;
use common::identity::{World, dm};
use serde_json::json;

#[test]
fn nested_subsystems_load_their_groups_members_and_pref_clocks() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let (garden, garden_group) = w.subsystem_named(&a, "Garden");
    let (moss, moss_group) = w.subsystem_named(&a, "Moss");
    let fern = w.member(&a, "Fern");
    w.group_member(&a, &garden_group, &moss);
    w.group_member(&a, &moss_group, &fern);
    let at = w.at();

    let loaded = chorus_server::access::identity::load(&w.c, &a, at).unwrap();
    assert_eq!(loaded.config.account_id, a);
    assert_eq!(loaded.config.groups[&garden_group].kind, chorus_core::identity::GroupKind::Subsystem);
    assert_eq!(loaded.config.groups[&garden_group].members, vec![moss.clone()]);
    assert_eq!(loaded.config.groups[&moss_group].members, vec![fern.clone()]);
    // Both prefs, each with the clock and the op id the projection kept (`pref.hlc`, `pref.op_id`,
    // migration 0044; R2a2 reads the id, which was the empty id before).
    let (group, clock, op) = loaded.config.prefs.member_subsystem.get(&garden).expect("garden's pref");
    assert_eq!(group.as_deref(), Some(garden_group.as_str()));
    assert!(clock.pt > 0, "the pref's HLC comes from `pref.hlc`");
    let stored: String =
        w.c.query_row(
            "SELECT op_id FROM pref WHERE account_id = ?1 AND key = ?2",
            [&a, &format!("member_subsystem:{garden}")],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!op.is_empty() && *op == stored, "the pref's op id comes from `pref.op_id`");
    assert_eq!(loaded.config.prefs.member_subsystem[&moss].0.as_deref(), Some(moss_group.as_str()));
    // Members: active, not self, with the stored visibility and notify policy.
    assert!(!loaded.config.members[&garden].archived && !loaded.config.members[&garden].deleted);
    assert!(!loaded.config.members[&garden].is_self);
    assert_eq!(loaded.config.members[&garden].visibility, json!({"mode": "private"}));
    assert_eq!(loaded.config.limit, chorus_core::identity::DEFAULT_LIMIT);
}

#[test]
fn an_archived_part_keeps_its_flag_and_its_group_membership() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let (garden, garden_group) = w.subsystem_named(&a, "Garden");
    let moss = w.member(&a, "Moss");
    w.group_member(&a, &garden_group, &moss);
    w.archive(&a, &moss);
    let deleted = w.member(&a, "Deleted");
    w.group_member(&a, &garden_group, &deleted);
    w.delete(&a, &deleted);
    let at = w.at();

    let loaded = chorus_server::access::identity::load(&w.c, &a, at).unwrap();
    assert!(loaded.config.members[&moss].archived);
    assert!(!loaded.config.members[&moss].deleted);
    assert!(loaded.config.members[&deleted].deleted);
    // The resolver decides activity from the member, so the membership itself is loaded as stored.
    assert_eq!(loaded.config.groups[&garden_group].members.len(), 2);
    assert!(loaded.config.members.contains_key(&garden));
}

#[test]
fn a_malformed_stored_member_list_loads_as_malformed() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, general) = dm(&mut w, &a, &b);
    let chat = w.private_channel(&a, &space, "Kept", &[]);
    // The column's CHECK keeps it valid JSON, so `{"a": 1}` is what a bad writer can leave — the
    // shape `perms::kept_to` reads as an empty (unrestricted) list and the resolver reads as
    // malformed (the known difference, R1).
    w.c.execute("UPDATE channel SET member_ids = ?2 WHERE id = ?1", rusqlite::params![chat, r#"{"a": 1}"#]).unwrap();
    let at = w.at();

    let loaded = chorus_server::access::identity::load(&w.c, &a, at).unwrap();
    assert_eq!(loaded.chats[&chat].listed, Err(Malformed));
    assert_eq!(loaded.chats[&general].listed, Ok(Vec::new()), "an absent list is unrestricted");
}

#[test]
fn a_deleted_channel_loads_with_its_flag_and_a_thread_with_its_parent() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("person", "b");
    let (space, general) = dm(&mut w, &a, &b);
    let gone = w.private_channel(&a, &space, "Gone", &[]);
    let scope = format!("space:{space}");
    w.op(&a, "channel.delete", &scope, &gone, json!({}));
    // A thread: its parent is the message's channel, not the thread's own `member_ids`.
    let message = w.say(&a, &space, &general, &[], "hello");
    let thread = w.channel(&a, &space, "thread", "Thread", json!({"parent_message_id": message}));
    let at = w.at();

    let loaded = chorus_server::access::identity::load(&w.c, &a, at).unwrap();
    assert!(loaded.chats[&gone].deleted, "channel.delete sets deleted_at");
    assert!(!loaded.chats[&gone].archived);
    assert_eq!(loaded.chats[&thread].kind, ChannelKind::Thread);
    assert_eq!(loaded.chats[&thread].thread_parent_channel.as_deref(), Some(general.as_str()));
    assert_eq!(loaded.chats[&space_kind(&w, &space)].kind, ChannelKind::Text);
}

fn space_kind(w: &World, space: &str) -> String {
    w.c.query_row("SELECT id FROM channel WHERE space_id = ?1 AND kind = 'text' LIMIT 1", [space], |r| r.get(0))
        .unwrap()
}

#[test]
fn a_named_front_with_configured_layers_loads_as_stage_2_reads_it() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let kai = w.member(&a, "Kai");
    let rin = w.member(&a, "Rin");
    w.define(&a, &a, json!({"name": "Body", "authorship_layers": ["quiet"], "purpose_layers": {"mentions": []}}));
    w.layer(&a, "quiet", "Quiet", 2);
    w.named_switch(
        &a,
        &a,
        json!([
            {"subject_type": "member", "subject_id": kai, "layer_id": "front"},
            {"subject_type": "member", "subject_id": rin, "layer_id": "quiet"}
        ]),
    );
    let at = w.at();

    let loaded = chorus_server::access::identity::load(&w.c, &a, at).unwrap();
    let body = &loaded.presence.system.fronts[&a];
    assert_eq!(body.authorship_layers, Some(chorus_core::sort::set(["quiet".to_string()])), "configured");
    assert_eq!(body.purpose_layers.get("mentions"), Some(&Some(std::collections::BTreeSet::new())));
    let resolved = &loaded.presence.resolved[&a];
    assert!(resolved.effective.iter().any(|e| e.subject_id == rin && e.layer_id == "quiet"));
    // A configured front is not a legacy one, so stage 3's flag must not list it.
    let resolved_all = chorus_core::identity::resolve(
        &loaded.config,
        &chorus_core::identity::Moment { at, presence: &loaded.presence, reader: None },
    );
    assert!(!resolved_all.counted.value().authorship_layers_unset.contains(&a));
    assert!(resolved_all.counted.value().present[&a]["authorship"].iter().any(|e| e.member == rin));
}

#[test]
fn remaps_load_into_config_lineage_and_respect_reversal() {
    let mut w = World::new();
    w.enable_ident2();
    let a = w.account("system", "a");
    let wren = w.member(&a, "Wren");
    let ember = w.member(&a, "Ember");
    let scope = format!("account:{a}");
    let effective_at = w.at();
    let remap_id = chorus_core::id::new_id(effective_at as u64, [7; 10]);
    w.op(
        &a,
        "remap.create",
        &scope,
        &remap_id,
        json!({
            "effective_at": effective_at,
            "scope": "partial",
            "entries": [{
                "id": "e1",
                "from": [wren],
                "to": [ember],
                "mode": "replaced",
                "past": "keep",
                "counts": "split",
                "handles": "keep"
            }]
        }),
    );

    let at = w.at();
    let loaded = chorus_server::access::identity::load(&w.c, &a, at).unwrap();
    assert_eq!(loaded.config.lineage.remaps.len(), 1);
    let r = &loaded.config.lineage.remaps[0];
    assert_eq!(r.id, remap_id);
    assert_eq!(r.effective_at, effective_at);
    assert!(!r.reversed);
    assert_eq!(r.entries.len(), 1);
    assert_eq!(r.entries[0].from, vec![wren.clone()]);
    assert_eq!(r.entries[0].to, vec![ember.clone()]);
    assert_eq!(r.entries[0].mode, chorus_core::identity::lineage::RemapMode::Replaced);

    w.op(&a, "remap.reverse", &scope, &remap_id, json!({"reversed": true}));
    let at = w.at();
    let after = chorus_server::access::identity::load(&w.c, &a, at).unwrap();
    assert_eq!(after.config.lineage.remaps.len(), 1);
    assert!(after.config.lineage.remaps[0].reversed);
}

#[test]
fn current_boundary_and_interval_seeks_preserve_historical_membership() {
    let mut w = World::new();
    let a = w.account("system", "a");
    let b = w.account("system", "b");
    let first = w.member(&a, "First");
    let second = w.member(&a, "Second");
    let entries = |id: &str| json!([{"subject_type":"member","subject_id":id,"level":"front"}]);
    let start = w.legacy_switch(&a, entries(&first)).time();
    let change = w.legacy_switch(&a, entries(&second)).time();
    w.legacy_switch(&b, json!([]));
    let statements = chorus_server::access::identity::statements();
    let sql = |name: &str| statements.iter().find(|(key, _)| *key == name).unwrap().1.as_str();
    let current: i64 = w.c.query_row(sql("latest front op"), [format!("account:{a}")], |r| r.get(0)).unwrap();
    assert_eq!(current, change);
    let edges: (i64, i64) = w.c.query_row(sql("latest legacy edges"), [&a], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(edges, (change, change));
    let mut stmt = w.c.prepare(sql("legacy front")).unwrap();
    for (at, expected) in [
        (start - 1, None),
        (start, Some(&first)),
        (change - 1, Some(&first)),
        (change, Some(&second)),
        (change + 1, Some(&second)),
    ] {
        let ids = stmt
            .query_map(rusqlite::params![a, at], |r| r.get::<_, String>(1))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(ids, expected.into_iter().cloned().collect::<Vec<_>>(), "at {at}");
    }
}

#[test]
fn every_statement_is_a_lookup_or_a_bounded_read() {
    let w = World::new();
    for (name, sql) in chorus_server::access::identity::statements() {
        let mut st = w.c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let count = st.parameter_count();
        let bound: Vec<rusqlite::types::Value> = vec![rusqlite::types::Value::Text("acct".into()); count];
        let plan: Vec<String> = st
            .query_map(rusqlite::params_from_iter(bound), |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        eprintln!("{name}:\n  {}", plan.join("\n  "));
        for step in &plan {
            assert!(!step.starts_with("SCAN op"), "{name} scans op: {step}");
            assert!(!step.contains("SCAN message"), "{name} scans message: {step}");
        }
        // Current reads must seek by time, even when there are years of switches.
        let uses = |index: &str| plan.iter().any(|step| step.contains("SEARCH") && step.contains(index));
        match name {
            "front bounds" => assert!(uses("op_front_scope_seq") || uses("op_front_time"), "{name}: {plan:?}"),
            "latest front op" => assert!(uses("op_front_time"), "{name}: {plan:?}"),
            "latest legacy edges" => assert!(uses("fi_account_time") && uses("fi_account_end"), "{name}: {plan:?}"),
            "legacy front" => {
                assert_eq!(plan.iter().filter(|step| step.contains("fi_account_end")).count(), 2, "{plan:?}")
            }
            _ => {}
        }
    }
}

/// ACCESS-0 (Opus r3 finding L1, D-443): "which front ops bound presence" is one definition. The
/// cold one-pass bounds and the memoized time list must answer with the same predicate, or the
/// cache's bypass and interval drift from the cold resolve as soon as a front kind is added to one
/// list, and the source may spell it out only once (the `front_ops_where!` macro).
#[test]
fn the_front_op_predicate_is_written_once() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/access/identity.rs");
    let src = std::fs::read_to_string(&path).expect("read access/identity.rs");
    let lexed = common::source_scan::lex(&src);
    let spelled: Vec<String> = lexed
        .strings
        .iter()
        .map(|&(s, e)| lexed.chars[s..e].iter().collect::<String>())
        .filter(|text| text.contains("GLOB 'front.*'"))
        .collect();
    assert_eq!(spelled.len(), 1, "the front-op predicate is spelled {} times: {spelled:?}", spelled.len());

    let statements = chorus_server::access::identity::statements();
    let sql = |name: &str| {
        statements.iter().find(|(n, _)| *n == name).unwrap_or_else(|| panic!("{name} is in statements()")).1.clone()
    };
    let predicate = |name: &str| {
        sql(name)
            .split("WHERE scope = ?1 AND ")
            .nth(1)
            .unwrap_or_else(|| panic!("{name} carries the shared predicate"))
            .to_string()
    };
    assert_eq!(
        predicate("front bounds"),
        predicate("latest front op"),
        "the cold bounds and the cached maximum are one definition"
    );
    assert_eq!(predicate("front bounds"), spelled[0], "and it is the one in the source");
}

/// R2a1 r4 (Astra Low, Fox L1, IDENTITY §3.6): a reachable v1 relink. A v1 row gets an unmarked v2
/// `ends` patch (ingest accepts it: only a `form: "v2"` mark forbids a later v1 write), then a
/// newer v1 relink. The v1 write is the winning link control, so its columns name the row's ends:
/// the older v2 `ends` leave no `relation_end` rows, live or rebuilt, and the device projection
/// of the same ops reads the same pair.
#[test]
fn a_v1_relink_after_an_unmarked_v2_ends_patch_leaves_no_stale_relation_ends() {
    use chorus_core::hlc::Hlc;
    use chorus_core::op::Op;
    use chorus_core::time::{ClockSample, TimeSource};

    let mut w = World::new();
    let a = w.account("system", "a");
    let scope = format!("account:{a}");
    let mut ops: Vec<Op> = Vec::new();
    let mut push = |w: &mut World, kind: &str, entity: &str, v: u32, payload: serde_json::Value| {
        let at = w.at();
        let o = Op {
            id: chorus_core::id::new_id(at as u64, [0x3c; 10]),
            kind: kind.into(),
            v,
            scope: scope.clone(),
            entity_id: Some(entity.into()),
            hlc: Hlc::new(at as u64, 0, 1),
            device_at: at,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload,
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        };
        let s = chorus_server::ingest::Session {
            caps: Vec::new(),
            account_id: a.clone(),
            device_id: "phone".into(),
            sample: ClockSample { server_time: at, mono: None, boot_id: None, offset_ms: 0 },
        };
        let (r, new) = chorus_server::ingest::accept(&w.c, &s, o, at, false).unwrap();
        assert!(r.error.is_none(), "{kind} v{v}: {:?}", r.error);
        ops.push(new.expect("accepted").op);
    };
    let [m1, m2, m3, m4, ty, row] = std::array::from_fn(|_| w.id());
    for (m, name) in [(&m1, "a"), (&m2, "b"), (&m3, "c"), (&m4, "d")] {
        push(&mut w, "member.create", m, 1, json!({"name": name}));
    }
    push(&mut w, "reltype.set", &ty, 1, json!({"name": "Mentor", "is_symmetric": false}));
    let v1 = |to: &str| json!({"type_id": ty, "from_member_id": m1, "to_kind": "member", "to_id": to});
    push(&mut w, "relationship.set", &row, 1, v1(&m2));
    let unmarked = json!({"ends": [
        {"role": "from", "kind": "member", "id": m1},
        {"role": "to", "kind": "member", "id": m3},
    ]});
    push(&mut w, "relationship.set", &row, 2, unmarked);
    push(&mut w, "relationship.set", &row, 1, v1(&m4));

    let check = |c: &rusqlite::Connection, when: &str| {
        let (from, to): (String, String) = c
            .query_row("SELECT from_member_id, to_id FROM relationship WHERE id = ?1", [&row], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((from.as_str(), to.as_str()), (m1.as_str(), m4.as_str()), "{when}: the v1 columns");
        let ends: Vec<String> = c
            .prepare("SELECT end_id FROM relation_end WHERE relationship_id = ?1 ORDER BY idx")
            .unwrap()
            .query_map([&row], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(ends.is_empty(), "{when}: no relation_end rows from the outranked v2 ends: {ends:?}");
    };
    check(&w.c, "live");
    chorus_server::project::rebuild(&mut w.c).unwrap();
    check(&w.c, "rebuilt");

    // The device projection of the same ops reads the v1 pair.
    let cfg = chorus_core::identity::device_config(&chorus_core::model::project(ops.iter()).canonical(), &a);
    let rel = cfg.relations.iter().find(|r| r.id == row).expect("the row");
    let ends: Vec<(&str, chorus_core::identity::EndRole)> = rel.ends.iter().map(|e| (e.id.as_str(), e.role)).collect();
    use chorus_core::identity::EndRole::{From, To};
    assert_eq!(ends, vec![(m1.as_str(), From), (m4.as_str(), To)], "the device agrees");
}

/// R2a2 (IDENTITY_STEP2 row 3): the server loads relation types, rows, their ends and provenance,
/// and the `member_subsystem:` pref with its op id exactly as `device_config` reads the same ops:
/// a row's four effect states (absent, `null`, a value, an object, and a v3 `"inherit"` reset), a
/// deleted row that keeps its ends, and the stable bridge with its link clock.
#[test]
fn the_server_loads_relations_exactly_as_the_device_reads_them() {
    use chorus_core::identity::{self, Override};
    let mut w = World::new();
    w.enable_release_caps();
    let a = w.account("system", "a");
    let scope = format!("account:{a}");
    let (garden, garden_group) = w.subsystem_named(&a, "Garden");
    let fern = w.member(&a, "Fern");
    let moss = w.member(&a, "Moss");
    w.group_member(&a, &garden_group, &fern);
    let mut types = std::collections::BTreeMap::new();
    for name in ["contains", "dual", "overseer"] {
        let (ty, [v1, v2]) = identity::template_patches(&a, name).unwrap();
        w.push(&a, "reltype.set", &scope, &ty, v1).unwrap();
        w.push(&a, "reltype.set", &scope, &ty, v2).unwrap();
        types.insert(name, ty);
    }
    let end = |role: &str, kind: &str, id: &str| json!({"role": role, "kind": kind, "id": id});
    let dual = w.id();
    let dual_ends = json!([end("peer", "member", &fern), end("peer", "member", &moss)]);
    w.push(
        &a,
        "relationship.set",
        &scope,
        &dual,
        json!({"form": "v2", "type_id": types["dual"], "ends": dual_ends, "shown": null, "see": "back",
               "present": {"mentions": "both"}, "priority": 3, "since_at": common::identity::NOW, "certain": false}),
    )
    .unwrap();
    w.push(&a, "relationship.set", &scope, &dual, json!({"act": "both"})).unwrap();
    w.push(&a, "relationship.set", &scope, &dual, json!({"act": "inherit"})).unwrap();
    let gone = w.id();
    let gone_ends = json!([end("from", "member", &moss), end("to", "group", &garden_group)]);
    w.push(
        &a,
        "relationship.set",
        &scope,
        &gone,
        json!({"form": "v2", "type_id": types["overseer"], "ends": gone_ends}),
    )
    .unwrap();
    w.push(&a, "relationship.delete", &scope, &gone, json!({})).unwrap();
    let bridge = identity::legacy_contains_id(&a, &garden);
    let bridge_ends = json!([end("from", "member", &garden), end("to", "group", &garden_group)]);
    w.push(
        &a,
        "relationship.set",
        &scope,
        &bridge,
        json!({"form": "v2", "type_id": types["contains"], "ends": bridge_ends}),
    )
    .unwrap();
    let at = w.at();

    let server = chorus_server::access::identity::load(&w.c, &a, at).unwrap().config;
    // every op of the account's scope, as its device holds them
    let ops = chorus_server::oplog::scope_after(&w.c, &scope, 0, 100_000).unwrap();
    let device = identity::device_config(&chorus_core::model::project(ops.iter()).canonical(), &a);
    assert_eq!(server.types, device.types, "types");
    assert_eq!(server.relations, device.relations, "rows, ends, provenance and effects");
    assert_eq!(server.prefs.member_subsystem, device.prefs.member_subsystem, "the pref with its op id");
    assert_eq!(server.types.len(), 3);

    let row = |id: &str| server.relations.iter().find(|r| r.id == id).expect("the row loads");
    let d = row(&dual);
    assert_eq!(d.ends.len(), 2);
    assert!(!d.certain && d.priority == Some(3) && d.since_at == Some(common::identity::NOW));
    assert!(matches!(d.effects.shown, Override::Defer), "null defers: {:?}", d.effects.shown);
    assert!(matches!(d.effects.see, Override::Set(_)), "a value overrides");
    assert!(matches!(d.effects.present, Override::Set(_)), "an object overrides");
    assert!(d.effects.act.is_inherit(), "\"inherit\" resets the override");
    assert!(d.effects.listed.is_inherit(), "absent inherits");
    let g = row(&gone);
    assert!(g.deleted, "the delete is read through `row_deleted`");
    assert_eq!(g.ends.len(), 2, "a deleted row keeps its ends");
    let b = row(&bridge);
    assert!(identity::is_stable_bridge(&a, &b.id, Some(&b.type_id), identity::RowEnds::Decoded(&b.ends)));
    assert!(b.link_clock.is_some() && b.link_op.is_some(), "the explicit link's control");
    let (_, _, op) = &server.prefs.member_subsystem[&garden];
    assert!(!op.is_empty(), "the pref's own op id (migration 0044), not the empty id");
}

/// Switches act only on a link the pref decides (§3.6): with a write of the row's own that is older or newer than the
/// flip, sparse, for the same group or for another member altogether, in whichever order the ops came, live and after a
/// rebuild, nobody gets what they grant; and they count again once the subsystem is chosen again. The server reads the
/// same rows as a device does at every step.
#[test]
fn switches_turned_for_one_group_act_for_no_other_on_the_server() {
    use chorus_core::hlc::Hlc;
    use chorus_core::identity;
    let runs = ["move", "sparse move", "same group", "foreign"].map(|own| [true, false].map(|first| (own, first)));
    for (own, flip_first) in runs.concat() {
        let mut w = World::new();
        w.enable_release_caps();
        w.caps.push("ident1".into());
        let a = w.account("system", "a");
        let scope = format!("account:{a}");
        let (garden, group) = w.subsystem_named(&a, "Garden");
        let fern = w.member(&a, "Fern");
        w.group_member(&a, &group, &fern);
        let hill = w.group(&a, "Hill", "subsystem");
        w.group_member(&a, &hill, &fern);
        let kai = w.member(&a, "Kai");
        let (ty, patches) = identity::template_patches(&a, "contains").unwrap();
        for patch in patches {
            w.push(&a, "reltype.set", &scope, &ty, patch).unwrap();
        }
        let bridge = identity::legacy_contains_id(&a, &garden);
        let source: String = w
            .c
            .query_row("SELECT op_id FROM pref WHERE key = ?1", [format!("member_subsystem:{garden}")], |r| r.get(0))
            .unwrap();
        let row = |to: &str| {
            json!({"form": "v2", "type_id": ty, "visibility": {"mode": "private"}, "ends": [
                {"role": "from", "kind": "member", "id": garden}, {"role": "to", "kind": "group", "id": to}]})
        };
        let mut flip = row(&group);
        flip["migration_source"] = json!(source);
        flip["see"] = json!("both");
        let check = |c: &rusqlite::Connection, what: &str, both: bool, turns: bool| {
            let what = format!("{own}, flip first: {flip_first}, {what}");
            let at = common::identity::NOW + 3_600_000;
            let server = chorus_server::access::identity::load(c, &a, at).unwrap().config;
            let ops = chorus_server::oplog::scope_after(c, &scope, 0, 100_000).unwrap();
            let device = identity::device_config(&chorus_core::model::project(ops.iter()).canonical(), &a);
            assert_eq!(server.relations, device.relations, "{what}");
            let system: chorus_core::front_system::System =
                serde_json::from_value(json!({"layers": {}, "fronts": {}})).unwrap();
            let presence = chorus_core::front_projection::Current { resolved: system.resolve(), system };
            let answer = identity::resolve(&server, &identity::Moment { at, presence: &presence, reader: None });
            let sees = &answer.counted.value().edges[&identity::Effect::See];
            let has = |from: &str, to: &str| sees.iter().any(|e| e.from == from && e.to == to);
            assert_eq!((has(&garden, &fern), has(&fern, &garden)), (both, true), "{what}");
            assert!(!has(&kai, &fern), "{what}: somebody else's link gets nothing of it");
            let link = identity::expand::subsystem_link(&server, &garden, at);
            assert_eq!(link == json!({"group": group}), turns, "{what}: whether the switches can be turned");
        };
        // one of the two arrives late; a move and somebody else's link are the older write, the others the newer
        let mut written = row(if own == "same group" { &group } else { &hill });
        match own {
            "sparse move" => written["act"] = json!("forward"),
            "foreign" => written["ends"][0]["id"] = json!(kai),
            _ => {}
        }
        let flipped = w.at() as u64 + 60;
        let at = if matches!(own, "move" | "foreign") { flipped - 10 } else { flipped + 10 };
        let mut ops = vec![(Hlc::new(at, 0, 1), written), (Hlc::new(flipped, 0, 1), flip)];
        if flip_first {
            ops.reverse();
        }
        for (hlc, payload) in ops {
            w.push_hlc(&a, "relationship.set", &scope, &bridge, payload, hlc).unwrap();
        }
        check(&w.c, "its own write decides", false, false);
        chorus_server::project::rebuild(&mut w.c).unwrap();
        check(&w.c, "rebuilt", false, false);
        w.pref(&a, &format!("member_subsystem:{garden}"), json!(group));
        // after a newer move the row says its switches are for the other group; and a pref takes no foreign row back
        let (back, turns) = (matches!(own, "move" | "same group"), own != "foreign");
        check(&w.c, "chosen again", back, turns);
        chorus_server::project::rebuild(&mut w.c).unwrap();
        check(&w.c, "and rebuilt", back, turns);
    }
}

/// R2a2 (Astra's R2a1 r4 Medium): a pair type's arity does not depend on arrival order. With the
/// type stored, a three-end row is refused at the door; written before the type arrived, it is
/// stored but gives no effect once the type says `pair`, on the server's resolver as on a device
/// (`identity::ends_fit_type`, one predicate). A group-arity type takes the same three ends.
#[test]
fn pair_arity_holds_on_the_server_whichever_arrived_first() {
    use chorus_core::identity;
    let end = |role: &str, kind: &str, id: &str| json!({"role": role, "kind": kind, "id": id});
    for template in ["contains", "overseer"] {
        for type_first in [true, false] {
            let mut w = World::new();
            w.enable_release_caps();
            let a = w.account("system", "a");
            let scope = format!("account:{a}");
            let m = w.member(&a, "M");
            let p1 = w.member(&a, "P1");
            let p2 = w.member(&a, "P2");
            let g1 = w.group(&a, "G1", "subsystem");
            let g2 = w.group(&a, "G2", "subsystem");
            w.group_member(&a, &g1, &p1);
            w.group_member(&a, &g2, &p2);
            let (ty, [v1, v2]) = identity::template_patches(&a, template).unwrap();
            let row = w.id();
            let three = json!({"form": "v2", "type_id": ty,
                               "ends": [end("from", "member", &m), end("to", "group", &g1), end("to", "group", &g2)]});
            let write_type = |w: &mut World| {
                w.push(&a, "reltype.set", &scope, &ty, v1.clone()).unwrap();
                w.push(&a, "reltype.set", &scope, &ty, v2.clone()).unwrap();
            };
            let order = if type_first { "type first" } else { "row first" };
            if type_first {
                write_type(&mut w);
                let pushed = w.push(&a, "relationship.set", &scope, &row, three.clone());
                if template == "contains" {
                    let refusal = pushed.expect_err("a three-end row of a pair type is refused");
                    assert!(refusal.contains("relation ends disagree with type"), "{order}: {refusal}");
                    continue;
                }
                pushed.expect("a group-arity type takes three ends");
            } else {
                w.push(&a, "relationship.set", &scope, &row, three.clone()).expect("no type yet to check against");
                write_type(&mut w);
            }
            let at = w.at();
            let cfg = chorus_server::access::identity::load(&w.c, &a, at).unwrap().config;
            let stored = cfg.relations.iter().find(|r| r.id == row).expect("the row is stored");
            let (rows, _) = identity::expand::row_views(&cfg, at);
            let live = rows.iter().any(|r| r.id == row);
            let fits = identity::ends_fit_type(&cfg.types[&ty], &stored.ends);
            if template == "contains" {
                assert!(!fits && !live, "{order}: a three-end row of the pair type gives nothing");
            } else {
                assert!(fits && live, "{order}: a group-arity type takes all three ends");
            }
        }
    }
}
