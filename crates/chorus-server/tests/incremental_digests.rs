//! Cache equality through out-of-order messages, history/permission churn and lifecycle work.
mod common;

use chorus_core::{hlc::Hlc, id::new_id, op::Op, time::TimeSource};
use chorus_server::{db, digests, oplog, project, visibility};
use proptest::prelude::*;
use rusqlite::Connection;
use serde_json::{Value, json};

fn id(n: u8) -> String {
    new_id(1, [n; 10])
}
fn scope(n: u8) -> String {
    format!("space:{}", id(n))
}

fn apply(conn: &Connection, author: u8, space: u8, kind: &str, entity: u8, payload: Value, clock: u64) {
    let next: i64 = conn.query_row("SELECT coalesce(max(seq),0)+1 FROM op", [], |r| r.get(0)).unwrap();
    let mut op = Op {
        id: new_id(next as u64 + 1000, [240; 10]),
        kind: kind.into(),
        v: 1,
        scope: scope(space),
        entity_id: Some(id(entity)),
        hlc: Hlc::new(clock, 0, 1),
        device_at: clock as i64,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: Some(id(author)),
        device_id: Some(id(200)),
        occurred_at: Some(clock as i64),
        received_at: Some(next),
    };
    assert!(chorus_core::op::validate(&op).is_ok(), "{kind} must really be projectable");
    conn.execute_batch("SAVEPOINT cache_test_op").unwrap();
    op.seq = Some(oplog::insert(conn, &op, false, false).unwrap());
    project::after_insert(conn, &op).unwrap();
    conn.execute_batch("RELEASE cache_test_op").unwrap();
}

fn setup(conn: &Connection) {
    for a in [1, 2, 3] {
        conn.execute("INSERT INTO account(id,kind,created_at) VALUES (?1,'system',0)", [id(a)]).unwrap();
    }
    for s in [10, 11] {
        apply(conn, 1, s, "space.create", s, json!({"name":"room","kind":"shared"}), 1);
        apply(conn, 1, s, "space.join", s, json!({"account_id":id(2)}), 2);
        apply(conn, 1, s, "channel.create", s + 10, json!({"space_id":id(s),"name":"chat","kind":"text"}), 3);
    }
}

fn compare(conn: &Connection, window: Option<i64>) {
    digests::verify(conn).unwrap();
    for a in [1, 2, 3] {
        for s in [10, 11] {
            let actual = digests::digest_in(conn, &id(a), &scope(s), window).unwrap();
            let full = visibility::visible_digest_in(conn, &id(a), &scope(s), window).unwrap();
            assert_eq!(actual, full, "account {a}, scope {s}, window {window:?}");
        }
    }
    digests::verify(conn).unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn random_visibility_changes_always_equal_full_refolds(steps in prop::collection::vec((any::<u8>(), any::<u8>(), any::<bool>()), 1..48)) {
        let mut conn = db::open_memory().unwrap();
        db::migrate(&mut conn).unwrap();
        setup(&conn);
        compare(&conn,None);
        for (i,(kind, value, flag)) in steps.into_iter().enumerate() {
            let s = if flag {10} else {11};
            let m = 40+value%4;
            let a = if value%3 == 0 {2} else {1};
            let clock = 10+(value as u64); // HLC order differs from arrival order.
            let (k,e,p) = match kind%18 {
                0 => ("message.edit",m,json!({"message_id":id(m),"text":"edit before send"})),
                1 | 2 => ("message.send",m,json!({"channel_id":id(s+10),"text":"hi","visibility":{"mode":if flag {"all"} else {"system_only"}}})),
                3 => ("message.forward",m,json!({"channel_id":id(s+10),"text":"forward","attachments":[id(60+value%2)]})),
                4 => ("message.edit",m,json!({"visibility":{"mode":if flag {"all"} else {"system_only"}},"attachments":[id(60+value%2)]})),
                5 => (if flag {"message.delete"} else {"message.restore"},m,json!({})),
                6 => ("channel.create",30,json!({"space_id":id(s),"kind":"thread","parent_message_id":id(m)})),
                7 => ("channel.set_permission",s+10,json!({"target_type":"account","target_id":id(2),"allow":if flag {json!(["view"])} else {json!([])},"deny":if flag {json!([])} else {json!(["view"])}})),
                8 => ("space.set_permission",s,json!({"target_type":"role","target_id":"everyone","allow":if flag {json!(["history"])} else {json!([])},"deny":if flag {json!([])} else {json!(["history"])}})),
                9 => (if flag {"space.join"} else {"space.leave"},s,json!({"account_id":id(2)})),
                10 => ("space.set_role",s,json!({"account_id":id(2),"role":if flag {"admin"} else {"read_only"}})),
                11 => ("space.set_roles",s,json!({"roles":[{"id":"custom","name":"Custom","perms":if flag {json!(["view","history"])} else {json!([])}}]})),
                12 => ("attachment.create",60+value%2,json!({"blob_hash":"a".repeat(64),"name":"file"})),
                13 => ("reaction.add",70,json!({"target_type":"message","target_id":id(m),"member_id":id(80),"emoji":"x"})),
                14 => ("message.send",m,json!({"channel_id":id(30),"text":"thread child"})),
                15 => (if flag {"channel.delete"} else {"channel.restore"},s+10,json!({})),
                16 => ("channel.set",s+10,json!({"name":"renamed"})),
                _ => (if flag {"space.create"} else {"space.set"},s,if flag {json!({"name":"renamed","kind":"shared"})} else {json!({"name":"renamed"})}),
            };
            apply(&conn,a,s,k,e,p,clock);
            compare(&conn,None);
            compare(&conn,Some(i as i64));
        }
    }
}

#[test]
fn new_message_storm_preserves_warmed_rows_and_rollback_preserves_digests() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    compare(&conn, None);
    let count = digests::verify(&conn).unwrap();
    for n in 100..120 {
        apply(&conn, 1, 10, "message.send", n, json!({"channel_id":id(20),"text":"ordinary new message"}), n as u64);
        assert_eq!(digests::verify(&conn).unwrap(), count, "ordinary sends do not drop any warmed row");
    }
    conn.execute_batch("SAVEPOINT rolled_back_batch").unwrap();
    apply(&conn, 1, 10, "space.leave", 10, json!({"account_id":id(2)}), 999);
    assert_eq!(digests::verify(&conn).unwrap(), 0);
    conn.execute_batch("ROLLBACK TO rolled_back_batch; RELEASE rolled_back_batch").unwrap();
    assert_eq!(digests::verify(&conn).unwrap(), count);
    compare(&conn, None);
    project::rebuild(&mut conn).unwrap();
    assert_eq!(digests::verify(&conn).unwrap(), 0);
    compare(&conn, None);
}

#[test]
fn upgrade_restore_and_purge_start_correct_or_empty() {
    let root = common::http_test_dir("digest-lifecycle");
    let mut cfg = chorus_server::config::Config::default();
    cfg.server.data_dir = root.join("data");
    let mut conn = db::open(&cfg.db_path()).unwrap();
    let previous = db::MIGRATIONS.len() - 1;
    for (_, sql) in &db::MIGRATIONS[..previous] {
        conn.execute_batch(sql).unwrap();
    }
    db::set_meta(&conn, "schema_version", &previous.to_string()).unwrap();
    assert_eq!(db::migrate(&mut conn).unwrap(), 1);
    assert_eq!(digests::verify(&conn).unwrap(), 0);
    setup(&conn);
    apply(&conn, 1, 10, "message.send", 40, json!({"channel_id":id(20),"text":"purge me"}), 99);
    compare(&conn, None);
    let snapshot = chorus_server::backup::create(&cfg, Some(&root.join("snapshot"))).unwrap();
    chorus_server::backup::restore(&snapshot, &root.join("restored")).unwrap();
    let restored = db::open(&root.join("restored/chorus.db")).unwrap();
    assert_eq!(digests::verify(&restored).unwrap(), 0);
    compare(&restored, None);
    chorus_server::purge::run(&cfg, &mut conn, &chorus_server::purge::Target::Message(id(40)), "test").unwrap();
    assert_eq!(digests::verify(&conn).unwrap(), 0);
    compare(&conn, None);
    drop(restored);
    drop(conn);
    project::rebuild_swap(&cfg.db_path()).unwrap();
    let rebuilt = db::open(&cfg.db_path()).unwrap();
    assert_eq!(digests::verify(&rebuilt).unwrap(), 0);
    compare(&rebuilt, None);
    drop(rebuilt);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn readonly_miss_does_not_fill_and_writer_fill_is_reused() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    let db = db::Db::new(conn, 2).unwrap();
    {
        let reader = db.read(chorus_server::metrics::Class::RestRead);
        let full = visibility::visible_digest(&reader, &id(2), &scope(10)).unwrap();
        assert_eq!(digests::digest_in(&reader, &id(2), &scope(10), None).unwrap(), full);
        assert_eq!(digests::verify(&reader).unwrap(), 0);
    }
    {
        let writer = db.write(chorus_server::metrics::Class::Catchup);
        digests::digest_in(&writer, &id(2), &scope(10), None).unwrap();
    }
    let reader = db.read(chorus_server::metrics::Class::RestRead);
    assert!(digests::cached(&reader, &id(2), &scope(10)).unwrap().is_some());
    assert_eq!(digests::verify(&reader).unwrap(), 1);
}

#[test]
fn window_replacement_is_bounded_and_keeps_full_rows() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    compare(&conn, None);
    for (i, window) in [0, 200, 5, -1].into_iter().enumerate() {
        compare(&conn, Some(window));
        assert_eq!(digests::verify(&conn).unwrap(), 12);
        apply(
            &conn,
            1,
            10,
            "message.send",
            120 + i as u8,
            json!({"channel_id":id(20),"text":"windowed append"}),
            400 + i as u64,
        );
        assert_eq!(digests::verify(&conn).unwrap(), 12, "appends preserve both rows");
        compare(&conn, Some(window));
        for account in [1, 2, 3] {
            for space in [10, 11] {
                assert!(digests::cached(&conn, &id(account), &scope(space)).unwrap().is_some());
            }
        }
    }
}

#[test]
fn late_parent_of_a_superseded_thread_create_changes_old_visibility() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    setup(&conn);
    apply(
        &conn,
        1,
        11,
        "channel.create",
        30,
        json!({"space_id":id(11),"kind":"thread","parent_message_id":id(41)}),
        47,
    );
    apply(
        &conn,
        1,
        11,
        "channel.create",
        30,
        json!({"space_id":id(11),"kind":"thread","parent_message_id":id(42)}),
        48,
    );
    compare(&conn, None);
    // The channel row now points at 42, but the old create still tests visibility of 41.
    apply(&conn, 2, 10, "message.send", 41, json!({"channel_id":id(20),"text":"late old parent"}), 223);
    compare(&conn, None);
}
