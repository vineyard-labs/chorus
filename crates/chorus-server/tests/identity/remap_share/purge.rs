use super::*;

#[test]
fn purge_rename_keeps_share_and_last_set_stops_with_fresh_revision() {
    let _on = share::enable_for_test();
    let dir = TempDir::new("bucket_purge");
    let mut cfg = Config::default();
    cfg.server.data_dir = dir.path().join("data");
    std::fs::create_dir_all(&cfg.server.data_dir).unwrap();
    let mut conn = db::open(&cfg.db_path()).unwrap();
    db::migrate(&mut conn).unwrap();
    let (acct, rid, bucket) = (uid(1), uid(105), uid(201));
    let (s, _) = make_account(&conn, &acct, "owner");
    conn.execute("UPDATE account SET kind = 'system' WHERE id = ?1", [&acct]).unwrap();
    for n in 1..=2 {
        push(&conn, &s, mk_op(&s, n, "member.create", 1, Some(&uid(n + 10)), 0, json!({"name":"M"})), T, false);
    }
    push(&conn, &s, simple_remap(&s, 3, &rid, &uid(11), &uid(12), T - 1000), T, false);
    let first = push(&conn, &s, bucket_op(&s, 4, &bucket, "First"), T, false);
    let rename = push(&conn, &s, bucket_op(&s, 5, &bucket, "Renamed"), T, false);
    push(&conn, &s, bucket_op(&s, 6, &uid(202), "Second"), T, false);
    let stale = share::list(&conn, &acct, T).unwrap().items.remove(0).expect;
    let stopped = share::stop(&conn, &acct, &rid, T).unwrap();
    let audience = json!({"mode":"buckets","bucket_ids":[bucket,uid(202)]});
    let live = share::put(&conn, &acct, &rid, Some(&stopped.expect), &audience, T).unwrap();
    let reader = uid(9);
    make_account(&conn, &reader, "reader");
    conn.execute(
        "INSERT INTO remap_share_reader (account_id, remap_id, reader_id, accepted_at, draws, due_at)
         VALUES (?1, ?2, ?3, ?4, '[0.5]', ?4)",
        params![acct, rid, reader, T],
    )
    .unwrap();
    let readers = |conn: &Connection| {
        conn.query_row("SELECT count(*) FROM remap_share_reader", [], |r| r.get::<_, i64>(0)).unwrap()
    };
    let delayed =
        |conn: &Connection| share::put(conn, &acct, &rid, Some(&stale), &json!({"mode":"friends"}), T + 1).unwrap_err();

    purge::run(&cfg, &mut conn, &purge::Target::Op(rename.id), "test").unwrap();
    assert!(matches!(delayed(&conn), share::ShareError::Changed(i) if i.state == "on" && i.expect == live.expect));
    assert_eq!(readers(&conn), 1);

    // The purged rename tombstone cannot keep this bucket alive, even in a mixed audience.
    purge::run(&cfg, &mut conn, &purge::Target::Op(first.id), "test").unwrap();
    assert!(matches!(delayed(&conn), share::ShareError::Changed(i) if i.state == "off" && i.expect != live.expect));
    assert_eq!(readers(&conn), 0);
}
