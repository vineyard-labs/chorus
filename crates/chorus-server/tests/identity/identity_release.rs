use chorus_core::identity::release::PlanInput;
use chorus_server::{
    db,
    identity_release::{self as journal, Audience},
    notifier::Worker,
};
use rusqlite::Connection;

fn case(name: &str) -> PlanInput {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../../fixtures/identity/effects/release_plan.json")).unwrap();
    serde_json::from_value(fixture["cases"].as_array().unwrap().iter().find(|c|c["name"].as_str().unwrap().starts_with(name)).unwrap()["input"].clone()).unwrap()
}
fn memory() -> Connection {
    let mut c = db::open_memory().unwrap();
    db::migrate(&mut c).unwrap();
    c
}

#[test]
fn backup_rebuild_keeps_waiting_provenance_and_committed_view() {
    let c = memory();
    journal::stage(&c, "s", V, case("time-only")).unwrap();
    journal::process_due(&c, 32475000).unwrap();
    let original = journal::released_view(&c, "s", V).unwrap().unwrap();
    let mut input = case("H4 fact path");
    input.pending = case("H2 per-planned").pending;
    journal::stage(&c, "s", V, input.clone()).unwrap();
    let path = std::env::temp_dir().join(format!("journal-copy-{}.db", std::process::id()));
    db::backup_to(&c, &path).unwrap();
    let mut restored = db::open(&path).unwrap();
    chorus_server::project::rebuild(&mut restored).unwrap();
    journal::verify(&restored).unwrap();
    let raw: String =
        restored.query_row("SELECT staged -> '$.input' FROM identity_release_viewer", [], |r| r.get(0)).unwrap();
    let waiting: PlanInput = serde_json::from_str(&raw).unwrap();
    assert_eq!(waiting.pending, input.pending);
    assert!(waiting.stored.iter().any(|s| s.reader.is_some()));
    assert_eq!(original.validator, journal::released_view(&restored, "s", V).unwrap().unwrap().validator);
    drop(restored);
    std::fs::remove_file(path).unwrap();
}
const V: Audience = Audience::Viewer("v");

#[test]
fn replacement_fact_keeps_the_waiting_revision_floor() {
    let c = memory();
    for (id, due) in [("F1", 40_000_000), ("F2", 33_000_000)] {
        let mut input = case("time-only");
        input.facts[0].id = id.into();
        input.settle_ms = due - 32_400_000 - 60_000;
        assert_eq!(chorus_core::identity::release::plan(&input).revision_due(), Some(due));
        journal::stage(&c, "s", V, input).unwrap();
    }
    assert!(journal::process_due(&c, 33_000_000).unwrap().is_empty());
    assert!(journal::process_due(&c, 39_999_999).unwrap().is_empty());
    assert_eq!(journal::process_due(&c, 40_000_000).unwrap().len(), 1);
}

#[test]
fn staged_proof_covers_the_stored_input_before_defaults() {
    use sha2::{Digest, Sha256};
    let c = memory();
    journal::stage(&c, "s", V, case("time-only")).unwrap();
    // A writer with a different schema omits a default and includes an unknown field.
    let raw: String = c.query_row("SELECT json_set(json_remove(staged,'$.input.facts[0].accepted_at'),'$.input.future',1) -> '$.input' FROM identity_release_viewer", [], |r| r.get(0)).unwrap();
    let bytes = format!(r#"["s","identity_release_viewer","v",0,{raw}]"#);
    let proof = format!("{:x}", Sha256::digest(bytes));
    c.execute(
        "UPDATE identity_release_viewer SET staged=json_set(staged,'$.input',json(?1),'$.proof',?2)",
        [raw, proof],
    )
    .unwrap();
    journal::verify(&c).unwrap();
    assert_eq!(journal::process_due(&c, 32_475_000).unwrap().len(), 1);
}

#[test]
fn damaged_rows_do_not_block_other_releases_or_backup() {
    let c = memory();
    for source in ["bad", "bad_view", "good"] {
        journal::stage(&c, source, V, case("time-only")).unwrap();
    }
    c.execute("UPDATE identity_release_viewer SET staged='{}' WHERE source_id='bad'", []).unwrap();
    c.execute("UPDATE identity_release_viewer SET released='{}' WHERE source_id='bad_view'", []).unwrap();
    let notices = journal::process_due(&c, 32_475_000).unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].source, "good");
    assert_eq!(journal::verify(&c).unwrap(), 2);
    let kept: i64 = c
        .query_row("SELECT count(*) FROM identity_release_viewer WHERE staged IS NOT NULL AND quarantined=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(kept, 2);
    for source in ["bad", "bad_view"] {
        journal::stage(&c, source, V, case("time-only")).unwrap();
    }
    assert_eq!(journal::verify(&c).unwrap(), 0);
    assert_eq!(journal::process_due(&c, 32_475_000).unwrap().len(), 2);
}

#[test]
fn restriction_with_a_new_fact_waits_for_the_stricter_due() {
    let c = memory();
    let mut input = case("time-only");
    input.pending = case("D-531 loss-only").pending;
    for pending in &mut input.pending {
        pending.schedule_floor = Some(40_000_000);
    }
    journal::stage(&c, "s", V, input.clone()).unwrap();
    // A second policy edit cannot shorten the original stricter schedule.
    for pending in &mut input.pending {
        pending.schedule_floor = None;
    }
    journal::stage(&c, "s", V, input).unwrap();
    assert!(journal::process_due(&c, 39_999_999).unwrap().is_empty());
    assert_eq!(journal::process_due(&c, 40_000_000).unwrap().len(), 1);
}

#[test]
fn access_change_requires_restage_but_unrelated_traffic_does_not() {
    for (scope, kind, payload, visible) in [
        ("account:source", "relationship.set", "{}", false),
        ("account:source", "reltype.set", "{}", false),
        ("account:source", "remap.create", "{}", false),
        ("account:source", "group.set", "{}", false),
        ("account:source", "state.set", "{}", false),
        ("account:source", "system.set", "{}", false),
        ("account:source", "member.create", "{}", false),
        ("account:source", "member.archive", "{}", false),
        ("account:source", "member.unarchive", "{}", false),
        ("account:source", "member.delete", "{}", false),
        ("account:source", "member.restore", "{}", false),
        ("account:source", "bucket.unassign", r#"{"bucket":"close","follower":"v"}"#, false),
        ("account:source", "bucket.assign", "{}", false),
        ("account:source", "bucket.delete", "{}", false),
        ("account:source", "bucket.set", r#"{"ceiling":null}"#, false),
        ("account:source", "bucket.set", r#"{"name":"close"}"#, true),
        ("account:source", "pref.set", r#"{"key":"follow_ceiling"}"#, false),
        ("account:source", "pref.set", r#"{"key":"theme","device":"d"}"#, true),
        ("account:source", "pref.set", r#"{"key":"follow_ceiling","device":"d"}"#, true),
        ("account:source", "pref.set", r#"{"key":"identity.fronting_layers","value":["front"]}"#, false),
        ("account:source", "pref.set", r#"{"key":"identity.limit","value":1}"#, false),
        ("account:source", "pref.set", r#"{"key":"member_subsystem:m","value":"s"}"#, false),
        ("account:source", "pref.set", r#"{"key":"chat_exclude:c","value":true}"#, false),
        ("account:source", "pref.set", r#"{"key":"chat.hide_private","value":true}"#, false),
        ("account:source", "pref.set", r#"{"key":"theme","value":"dark"}"#, true),
        ("account:source", "pref.set", r#"{"key":"identity.fronting_layers","device":"d"}"#, true),
        ("account:source", "front.change", "{}", true),
        ("account:source", "front.switch", "{}", true),
        ("account:source", "front.define", "{}", false),
        ("account:source", "member.set", r#"{"name":"Ada"}"#, true),
        ("account:source", "member.set", r#"{"visibility":null}"#, false),
        ("account:source", "member.set", r#"{"field_visibility":null}"#, false),
        ("account:source", "member.set", r#"{"is_locked":true}"#, false),
        ("account:source", "member.set", r#"{"notify_policy":null}"#, false),
        ("account:v", "follow.end", "{}", false),
        ("account:other", "member.set", "{}", true),
        ("space:chat", "message.send", "{}", true),
    ] {
        let c = memory();
        journal::stage(&c, "source", V, case("time-only")).unwrap();
        c.execute("INSERT INTO op(id,scope,kind,payload,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at) VALUES('op',?1,?2,?3,'h','a','d',0,0,0,0)",[scope,kind,payload]).unwrap();
        assert_eq!(!journal::process_due(&c, 32475000).unwrap().is_empty(), visible, "{scope} {kind}");
        if !visible {
            assert_eq!(journal::needs_restage(&c, false).unwrap(), [("source".into(), "v".into())]);
            journal::stage(&c, "source", V, case("time-only")).unwrap();
            assert!(journal::needs_restage(&c, false).unwrap().is_empty());
            assert_eq!(journal::process_due(&c, 32_475_000).unwrap().len(), 1);
        }
    }
}

#[test]
fn space_and_viewer_matrix() {
    for (name, visible) in [("H4 fact path", true), ("H3 permitted", false)] {
        let c = memory();
        let input = case(name);
        let space = Audience::Space("hive");
        for a in [V, space] {
            journal::stage(&c, "s", a, input.clone()).unwrap();
        }
        let due = chorus_core::identity::release::plan(&input).releases[0].due_at;
        assert!(journal::process_due(&c, due - 1).unwrap().is_empty());
        assert_eq!(journal::process_due(&c, due).unwrap().len(), 1 + usize::from(visible));
        assert!(journal::released_view(&c, "s", V).unwrap().is_some());
        assert_eq!(journal::released_view(&c, "s", space).unwrap().is_some(), visible);
    }
}

#[test]
fn idle_tick_with_500_members_300_relations() {
    let c = memory();
    c.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<500)
 INSERT INTO member(id,account_id,created_at) SELECT i,'s',0 FROM n;
 INSERT INTO relationship(id,account_id,created_at) SELECT id,'s',0 FROM member LIMIT 300;",
    )
    .unwrap();
    journal::stage(&c, "s", V, case("time-only")).unwrap();
    let before = c.total_changes();
    let start = std::time::Instant::now();
    for _ in 0..1000 {
        assert!(journal::process_due(&c, 1).unwrap().is_empty());
    }
    eprintln!("idle tick {:?}", start.elapsed() / 1000);
    assert_eq!(before, c.total_changes());
}

#[test]
fn identity_release_atomic_commit_before_emission() {
    let c = memory();
    let input = case("time-only");
    journal::stage(&c, "source", V, input).unwrap();
    c.execute_batch("CREATE TRIGGER fail BEFORE UPDATE OF released ON identity_release_viewer BEGIN SELECT RAISE(ABORT,'stop'); END;").unwrap();
    assert!(journal::process_due(&c, 32475000).is_err());
    assert!(journal::released_view(&c, "source", V).unwrap().is_none());
    c.execute_batch("DROP TRIGGER fail").unwrap();
    let notices = journal::process_due(&c, 32475000).unwrap();
    let released = journal::released_view(&c, "source", V).unwrap().unwrap();
    assert_eq!(released.validator, notices[0].validator);
    assert!(released.actions[0].eligible.contains("r1"));
    assert!(journal::process_due(&c, i64::MAX).unwrap().is_empty());
}
/// More sources than a tick reads fail again and again, all due before a healthy one: some when they are released,
/// some when they are staged again after it. Each goes back whole and is tried again after its pause; the healthy one
/// has its release in the next tick, and they have theirs once they can.
#[test]
fn a_source_whose_release_fails_holds_back_only_itself() {
    const DUE: i64 = 32_475_000;
    let c = memory();
    let bad: Vec<String> = (0..70).map(|i| format!("bad-{i:02}")).collect();
    for source in bad.iter().map(String::as_str).chain(["good"]) {
        journal::stage(&c, source, V, case("time-only")).unwrap();
    }
    c.execute("UPDATE identity_release_viewer SET due_at = due_at - 1 WHERE source_id <> 'good'", []).unwrap();
    c.execute_batch(
        "CREATE TEMP TRIGGER fail BEFORE UPDATE OF released ON identity_release_viewer
         WHEN OLD.source_id LIKE 'bad-_1' BEGIN SELECT RAISE(ABORT,'stop'); END;
         INSERT INTO member(id,account_id,created_at) SELECT randomblob(8),source_id,0
         FROM identity_release_viewer WHERE source_id LIKE 'bad-%' AND source_id NOT LIKE 'bad-_1';",
    )
    .unwrap();
    let released = || {
        let sql = "SELECT source_id FROM identity_release_viewer WHERE released IS NOT NULL ORDER BY source_id";
        let mut st = c.prepare(sql).unwrap();
        st.query_map([], |r| r.get::<_, String>(0)).unwrap().collect::<Result<Vec<_>, _>>().unwrap()
    };
    let mut worker = Worker::default();
    let mut tick = |at: i64| assert!(worker.pass(&c, at).failed.is_none());
    tick(DUE);
    assert!(released().is_empty(), "the first tick is full of them");
    tick(DUE + 5_000);
    assert_eq!(released(), ["good"]);
    c.execute_batch("DROP TRIGGER fail; DELETE FROM member").unwrap();
    tick(DUE + 10_000);
    assert_eq!(released(), ["good"], "their pause isn't over");
    tick(DUE + 65_000);
    tick(DUE + 70_000);
    assert_eq!(released().len(), 71);
}

#[test]
fn identity_release_time_only_job_and_restart() {
    let path = std::env::temp_dir().join(format!("release-{}.db", std::process::id()));
    let mut c = db::open(&path).unwrap();
    db::migrate(&mut c).unwrap();
    journal::stage(&c, "source", V, case("time-only")).unwrap();
    drop(c);
    let c = db::open(&path).unwrap();
    assert!(journal::process_due(&c, 32474999).unwrap().is_empty());
    assert_eq!(journal::process_due(&c, 32475000).unwrap().len(), 1);
    drop(c);
    std::fs::remove_file(path).unwrap();
}
#[test]
fn empty_account_no_writes() {
    let c = memory();
    let before = c.total_changes();
    journal::stage(&c, "s", V, serde_json::from_str("{}").unwrap()).unwrap();
    assert!(journal::process_due(&c, 0).unwrap().is_empty());
    assert_eq!(before, c.total_changes());
}
#[test]
fn reader_draws_survive() {
    let input = case("H4 fact path");
    let (result, stored) = chorus_core::identity::release::plan_with_schedules(&input);
    assert!(stored.iter().any(|s| s.reader.is_some() && s.path.is_some()));
    let mut replay = input;
    replay.stored = stored;
    assert_eq!(result, chorus_core::identity::release::plan(&replay));
}

#[test]
fn manifest_is_immutable() {
    let c = memory();
    journal::stage_manifest(&c, "s", "rev", &["a", "b"]).unwrap();
    journal::stage_manifest(&c, "s", "rev", &["a", "b"]).unwrap();
    assert!(journal::stage_manifest(&c, "s", "rev", &["b", "a"]).is_err());
    assert!(journal::stage_manifest(&c, "s", "bad", &["a", "a"]).is_err());
}
#[test]
fn registry_and_restore() {
    let c = memory();
    for name in ["identity_release_viewer", "identity_release_space", "identity_companion_stage"] {
        assert!(chorus_server::data_locations::TABLES.iter().any(|t| t.name == name));
        assert!(!chorus_server::data_locations::projections().contains(&name));
    }
    journal::stage(&c, "s", V, case("time-only")).unwrap();
    journal::verify(&c).unwrap();
    c.execute("UPDATE identity_release_viewer SET due_at=1", []).unwrap();
    assert_eq!(journal::verify(&c).unwrap(), 0);
    assert!(journal::process_due(&c, 1).unwrap().is_empty());
    assert_eq!(journal::process_due(&c, 32_475_000).unwrap().len(), 1);
}

#[test]
fn repaired_revision_keeps_readable_due_through_withholding() {
    let c = memory();
    journal::stage(&c, "s", V, case("time-only")).unwrap();
    c.execute("UPDATE identity_release_viewer SET staged='{}', due_at=40000000", []).unwrap();
    assert!(journal::process_due(&c, 40_000_000).unwrap().is_empty());
    assert_eq!(journal::verify(&c).unwrap(), 1);
    journal::stage(&c, "s", V, case("follow with no permitted reveal")).unwrap();
    journal::stage(&c, "s", V, case("time-only")).unwrap();
    assert!(journal::process_due(&c, 39_999_999).unwrap().is_empty());
    assert_eq!(journal::process_due(&c, 40_000_000).unwrap().len(), 1);
}

#[test]
fn later_stored_due_survives_replanning() {
    let c = memory();
    journal::stage(&c, "s", V, case("time-only")).unwrap();
    c.execute("UPDATE identity_release_viewer SET due_at=40000000", []).unwrap();
    journal::stage(&c, "s", V, case("time-only")).unwrap();
    assert!(journal::process_due(&c, 39_999_999).unwrap().is_empty());
    assert_eq!(journal::process_due(&c, 40_000_000).unwrap().len(), 1);
}

#[test]
fn damaged_key_rows_do_not_block_healthy_sources() {
    use chorus_server::notifier::Worker;

    let c = memory();
    // Damaged due row (earliest due_at, non-UTF-8 BLOB audience_id) and damaged parked row.
    c.execute(
        "INSERT INTO identity_release_viewer(source_id, audience_id, staged, due_at, needs_restage, quarantined)
         VALUES ('bad_due', x'ff', '{}', 1, 0, 0)",
        [],
    )
    .unwrap();
    c.execute(
        "INSERT INTO identity_release_viewer(source_id, audience_id, staged, due_at, needs_restage, quarantined)
         VALUES ('bad_parked', x'ff', '{}', NULL, 1, 0)",
        [],
    )
    .unwrap();
    // Healthy source behind both damaged rows.
    journal::stage(&c, "good", V, case("time-only")).unwrap();

    let mut worker = Worker::default();
    let pass = worker.pass(&c, 32_475_000);
    assert!(pass.failed.is_none(), "damaged keys must not abort the tick");

    let released: Vec<String> = c
        .prepare("SELECT source_id FROM identity_release_viewer WHERE released IS NOT NULL")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(released, ["good"]);

    let quarantined: i64 = c
        .query_row(
            "SELECT count(*) FROM identity_release_viewer WHERE source_id IN ('bad_due', 'bad_parked') AND quarantined = 1 AND needs_restage = 0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(quarantined, 2, "both damaged rows should be quarantined");
}
