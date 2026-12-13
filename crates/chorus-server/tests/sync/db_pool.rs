//! Real WAL connections: isolation, fail-closed readers, exhaustion and private memory fallback.
use crate::common;

use std::sync::{Arc, mpsc};
use std::time::Duration;

use chorus_server::{db, metrics::Class};

/// A file-backed pool in a directory the guard deletes when the test ends, pass or fail. The guard
/// is the first element so it is dropped last, after the pool has closed its connections.
fn file_db(readers: usize) -> (common::TestDir, db::Db) {
    let dir = common::TestDir::new("db-pool");
    let conn = db::open(&dir.join("test.db")).unwrap();
    conn.execute_batch("CREATE TABLE value(n INTEGER); INSERT INTO value VALUES(1)").unwrap();
    (dir, db::Db::new(conn, readers).unwrap())
}

fn value(conn: &rusqlite::Connection) -> i64 {
    conn.query_row("SELECT n FROM value", [], |r| r.get(0)).unwrap()
}

#[test]
fn readers_are_readonly_wal_snapshots_and_new_leases_see_commits() {
    let (_dir, db) = file_db(2);
    let reader = db.read(Class::RestRead);
    assert!(reader.is_readonly("main").unwrap());
    assert_eq!(reader.pragma_query_value(None, "query_only", |r| r.get::<_, i64>(0)).unwrap(), 1);
    assert_eq!(reader.pragma_query_value(None, "cache_size", |r| r.get::<_, i64>(0)).unwrap(), -2048);
    assert_eq!(reader.pragma_query_value(None, "mmap_size", |r| r.get::<_, i64>(0)).unwrap(), 0);
    assert_eq!(value(&reader), 1);
    assert!(reader.execute("UPDATE value SET n=9", []).is_err());
    // Even turning off the SQL-level defence cannot turn the read-only file handle writable.
    reader.pragma_update(None, "query_only", false).unwrap();
    assert!(reader.execute("UPDATE value SET n=9", []).is_err());
    reader.pragma_update(None, "query_only", true).unwrap();
    {
        let mut writer = db.write(Class::Ingest);
        let tx = writer.transaction().unwrap();
        tx.execute("UPDATE value SET n=2", []).unwrap();
        assert_eq!(value(&reader), 1);
        tx.commit().unwrap();
        // The second reader doesn't wait for the held writer; its first query sees that commit.
        let second = db.read(Class::RestRead);
        assert_eq!(value(&second), 2);
        assert_eq!(value(&reader), 1, "the first handler keeps a consistent permission/data snapshot");
    }
    drop(reader);
    assert_eq!(value(&db.read(Class::RestRead)), 2);
    drop(db);
}

#[test]
fn exhausted_pool_waits_for_a_returned_lease() {
    let (_dir, db) = file_db(1);
    let db = Arc::new(db);
    let reader = db.read(Class::RestRead);
    let (started_tx, started) = mpsc::channel();
    let (got_tx, got) = mpsc::channel();
    let worker_db = db.clone();
    let worker = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        let reader = worker_db.read(Class::RestRead);
        got_tx.send(value(&reader)).unwrap();
    });
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(got.recv_timeout(Duration::from_millis(50)).is_err());
    // Readers waiting on the pool do not own the writer either.
    db.write(Class::Ingest).execute("UPDATE value SET n=3", []).unwrap();
    drop(reader);
    assert_eq!(got.recv_timeout(Duration::from_secs(5)).unwrap(), 3);
    worker.join().unwrap();
    drop(db);
}

#[test]
fn private_memory_uses_the_same_connection() {
    let conn = db::open_memory().unwrap();
    conn.execute_batch("CREATE TABLE value(n INTEGER); INSERT INTO value VALUES(1)").unwrap();
    let db = db::Db::new(conn, 2).unwrap();
    {
        let reader = db.read(Class::RestRead);
        assert!(!reader.is_autocommit());
        assert!(reader.execute("UPDATE value SET n=9", []).is_err());
        assert_eq!(value(&reader), 1);
    }
    db.write(Class::RestWrite).execute("UPDATE value SET n=4", []).unwrap();
    assert_eq!(value(&db.read(Class::RestRead)), 4);
}

#[test]
fn ended_snapshot_and_unwinding_never_lose_a_reader() {
    let (_dir, db) = file_db(1);
    for _ in 0..3 {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let reader = db.read(Class::RestRead);
            reader.execute_batch("ROLLBACK; PRAGMA query_only=OFF").unwrap();
            panic!("caller panic after ending snapshot");
        }));
        assert!(result.is_err());
        let reader = db.read(Class::RestRead);
        assert!(!reader.is_autocommit());
        assert_eq!(reader.pragma_query_value(None, "query_only", |r| r.get::<_, i64>(0)).unwrap(), 1);
        assert_eq!(value(&reader), 1);
    }
    drop(db);
}

#[test]
fn an_open_snapshot_has_an_age_and_none_when_it_closes() {
    let (_dir, db) = file_db(1);
    assert_eq!(db.oldest_snapshot_ms(), None);
    {
        let snapshot = db.snapshot(Class::Catchup).unwrap();
        let age = db.oldest_snapshot_ms().expect("an open snapshot has an age");
        assert!((0..60_000).contains(&age), "age {age} ms");
        drop(snapshot);
    }
    assert_eq!(db.oldest_snapshot_ms(), None, "closing the snapshot clears the age");
    drop(db);
}
