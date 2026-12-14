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
    // Both prefs, each with the clock the projection kept, and no op id (today's `pref` has none).
    let (group, clock, op) = loaded.config.prefs.member_subsystem.get(&garden).expect("garden's pref");
    assert_eq!(group.as_deref(), Some(garden_group.as_str()));
    assert!(clock.pt > 0, "the pref's HLC comes from `pref.hlc`");
    assert!(op.is_empty());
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
        // ACCESS-0 (Neon #6): a front-only read must use the partial `op_front_scope_seq` index,
        // which SQLite matches only when the statement itself says `kind GLOB 'front.*'`;
        // `kind IN (...)` alone falls back to `op_scope_seq` and reads every op of the account.
        if matches!(name, "front bounds" | "front times") {
            assert!(
                plan.iter().any(|step| step.contains("USING INDEX op_front_scope_seq")),
                "{name} does not use op_front_scope_seq: {plan:?}"
            );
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
        predicate("front times"),
        "the cold bounds and the cached times are one definition"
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
