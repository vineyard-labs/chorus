//! The applied-op count `/metrics` and `/admin/health` report: maintained on every insert, not
//! counted per scrape (D8's scale audit: `count(*) FROM op WHERE status='applied'` is 14.7 s cold
//! and 1.07 s warm at 2 M ops, on the one core, per scrape).
//!
//! `oplog::insert` is the only production writer of `op` (`ingest::accept` and the importer write
//! through it), and nothing but that function changes an op's `status` or removes a row: a purge
//! rewrites payloads and keeps the rows, a rebuild swaps projection tables, and `rebuild_swap`
//! copies `server_meta` with the log. So the counter is bumped in the insert's own transaction and
//! nowhere else; this test pins that it still equals the real count after each of those paths.
use crate::common;

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::time::TimeSource;
use chorus_server::{db, oplog, project, purge};
use rusqlite::Connection;

fn id(n: u8) -> String {
    new_id(1, [n; 10])
}

/// The truth the counter stands for.
fn real(conn: &Connection) -> i64 {
    conn.query_row("SELECT count(*) FROM op WHERE status='applied'", [], |r| r.get(0)).unwrap()
}

/// One op through the only writer: `insert` is what `ingest::accept` calls for every accepted op.
fn insert(conn: &Connection, seq: u64, scope: &str, kind: &str, entity: &str) {
    let op = Op {
        id: new_id(seq + 1_000, [3; 10]),
        kind: kind.into(),
        v: 1,
        scope: scope.into(),
        entity_id: Some(entity.into()),
        hlc: Hlc::new(seq * 10, 0, 1),
        device_at: seq as i64 * 10,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: serde_json::json!({"text": "x"}),
        seq: None,
        account_id: Some(id(1)),
        device_id: Some(id(2)),
        occurred_at: Some(seq as i64 * 10),
        received_at: Some(seq as i64),
        unit: Vec::new(),
    };
    oplog::insert(conn, &op, false, false).unwrap();
}

#[test]
fn the_maintained_op_count_matches_the_real_count_through_ingest_purge_and_rebuild() {
    let root = common::TestDir::new("op-count");
    let mut cfg = chorus_server::config::Config::default();
    cfg.server.data_dir = root.path().to_path_buf();
    let mut conn = db::open(&cfg.db_path()).unwrap();
    db::migrate(&mut conn).unwrap();
    assert_eq!(real(&conn), 0);

    // A database written before the counter existed: the first read counts once and remembers, so
    // the key is there from then on.
    assert_eq!(oplog::applied_count(&conn).unwrap(), 0);
    assert!(db::meta(&conn, oplog::APPLIED_COUNT).unwrap().is_some(), "the count is filled once");

    // Ingest: every insert moves it.
    let space = format!("space:{}", id(10));
    insert(&conn, 1, &space, "space.create", &id(10));
    insert(&conn, 2, &space, "channel.create", &id(20));
    let message = id(30);
    insert(&conn, 3, &space, "message.send", &message);
    assert_eq!(oplog::applied_count(&conn).unwrap(), 3);
    assert_eq!(oplog::applied_count(&conn).unwrap(), real(&conn), "after ingest");

    // A batch that rolls back rolls the count back with it: the bump is in the same transaction.
    conn.execute_batch("SAVEPOINT rolled_back").unwrap();
    insert(&conn, 4, &space, "message.send", &id(31));
    assert_eq!(oplog::applied_count(&conn).unwrap(), 4);
    conn.execute_batch("ROLLBACK TO rolled_back; RELEASE rolled_back").unwrap();
    assert_eq!(oplog::applied_count(&conn).unwrap(), real(&conn), "after a rollback");

    // A purge rewrites the target's payloads and keeps its rows, so the count does not move.
    purge::run(&cfg, &mut conn, &purge::Target::Message(message.clone()), "test").unwrap();
    assert_eq!(oplog::applied_count(&conn).unwrap(), real(&conn), "after a purge");
    let masked: String = conn.query_row("SELECT payload FROM op WHERE entity_id=?1", [&message], |r| r.get(0)).unwrap();
    assert!(masked.contains("purged"), "the purge really rewrote the op: {masked}");

    // A rebuild replays the log into new projection tables; the log (and the count) is untouched.
    project::rebuild(&mut conn).unwrap();
    assert_eq!(oplog::applied_count(&conn).unwrap(), real(&conn), "after a rebuild in place");

    // The swap rebuild replaces the file from a copy of the log and the server tables; the count
    // travels with `server_meta` and still equals the real one.
    drop(conn);
    project::rebuild_swap(&cfg.db_path()).unwrap();
    let conn = db::open(&cfg.db_path()).unwrap();
    assert_eq!(oplog::applied_count(&conn).unwrap(), real(&conn), "after a swap rebuild");
    assert_eq!(oplog::applied_count(&conn).unwrap(), 3);

    // And the route that answers `/admin/health` reads the same number.
    let health = chorus_server::health::snapshot_db(&conn, 0).unwrap();
    assert_eq!(health["op_count"], serde_json::json!(3));
}
