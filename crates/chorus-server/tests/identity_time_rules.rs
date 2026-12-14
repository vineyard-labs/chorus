mod common;
use chorus_core::{hlc::Hlc, op::Op};
use chorus_server::{ingest, project};
use common::identity::{NOW, World};
use serde_json::{Value, json};

fn candidate(w: &mut World, account: &str, n: u64, kind: &str, payload: Value) -> Op {
    serde_json::from_value(json!({"id":w.id(),"kind":kind,"v":2,"scope":format!("account:{account}"),"entity_id":account,"hlc":Hlc::new(NOW as u64+n,0,77),"device_at":NOW+n as i64,"payload":payload})).unwrap()
}

fn submit(w: &World, account: &str, o: Op) -> chorus_core::sync::AckResult {
    let now = o.device_at;
    let s = ingest::Session {
        account_id: account.into(),
        device_id: "phone".into(),
        caps: vec!["ident4".into()],
        sample: chorus_core::time::ClockSample { server_time: now, mono: None, boot_id: None, offset_ms: 0 },
    };
    ingest::accept(&w.c, &s, o, now, false).unwrap().0
}

#[test]
fn time_rules_projection_and_device_loader_agree_after_rebuild() {
    let mut w = World::new();
    let account = w.account("system", "r2brules");
    let has_column: bool =
        w.c.query_row("SELECT count(*)>0 FROM pragma_table_info('system') WHERE name='time_rules'", [], |r| r.get(0))
            .unwrap();
    assert!(has_column, "migration 0045 adds the structural system schedule");
    w.op(&account, "system.set", &format!("account:{account}"), &account, json!({"timezone":"Asia/Manila"}));
    let o = candidate(
        &mut w,
        &account,
        100_000,
        "system.set",
        json!({"time_rules":{"version":1,"tz":"Asia/Manila","transitions":[[0,480]],"covered_until":NOW+40_000_000_000_i64}}),
    );
    assert!(submit(&w, &account, o).error.is_none());
    let before = chorus_server::access::identity::load(&w.c, &account, NOW + 100_001).unwrap();
    assert_eq!(before.config.time_rules.tz, "Asia/Manila");
    let ops = chorus_server::oplog::applied_after(&w.c, 0, 1000).unwrap();
    let projection = chorus_core::model::project(ops.iter()).canonical();
    let device = chorus_core::identity::device_config(&projection, &account);
    assert_eq!(before.config.time_rules, device.time_rules);
    project::rebuild(&mut w.c).unwrap();
    let after = chorus_server::access::identity::load(&w.c, &account, NOW + 100_001).unwrap();
    assert_eq!(before.config.time_rules, after.config.time_rules);
}

#[test]
fn conditions_reject_foreign_member_group_and_front_ids() {
    let mut w = World::new();
    let a = w.account("system", "r2ba");
    let b = w.account("system", "r2bb");
    let member = w.member(&b, "Other");
    let group = w.group(&b, "Other group", "group");
    let layer = w.id();
    w.op(&b, "front.layer", &format!("account:{b}"), &b, json!({"layer_id":layer,"name":"Quiet","level":4}));
    let front = w.id();
    w.define(&b, &front, json!({"name":"Quiet front"}));
    for (i, condition) in [
        json!({"present":{"who":{"member":member}}}),
        json!({"not":{"present":{"who":{"group":group}}}}),
        json!({"present":{"who":"anyone","front":b}}),
        json!({"present":{"who":"anyone","front":front}}),
        json!({"present":{"who":"anyone","layers":[layer]}}),
    ]
    .into_iter()
    .enumerate()
    {
        let o = candidate(&mut w, &a, 200_000 + i as u64, "relationship.set", json!({"condition":condition}));
        let ack = submit(&w, &a, o);
        assert!(ack.error.is_some(), "foreign condition id is refused, including under not");
    }
}

#[test]
fn time_rules_migration_replays_on_a_rewound_schema() {
    let mut c = chorus_server::db::open_memory().unwrap();
    let migrations = chorus_server::db::MIGRATIONS;
    let index = migrations.iter().position(|(name, _)| *name == "0045_time_rules").unwrap();
    for &(name, sql) in &migrations[..index] {
        chorus_server::db::apply_bare(&c, name, sql).unwrap();
    }
    c.execute_batch(migrations[index].1).unwrap();
    chorus_server::db::set_meta(&c, "schema_version", &index.to_string()).unwrap();
    chorus_server::db::set_meta(&c, "last_migration", migrations[index - 1].0).unwrap();
    assert_eq!(chorus_server::db::migrate(&mut c).unwrap(), migrations.len() - index);
    let columns: i64 = c
        .query_row("SELECT count(*) FROM pragma_table_info('system') WHERE name='time_rules'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(columns, 1, "the existing column survives an atomic migration replay");
}
