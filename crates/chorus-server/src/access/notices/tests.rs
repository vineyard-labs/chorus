use super::*;

fn club() -> Connection {
    let mut c = crate::db::open_memory().unwrap();
    crate::db::migrate(&mut c).unwrap();
    c.execute_batch(
        "INSERT INTO space(id,kind,owner_account_id,created_at) VALUES ('s','shared','owner',0);
    WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<50)
    INSERT INTO account(id,kind,handle,created_at) SELECT 'a'||i,'person','a'||i,0 FROM ids;
    INSERT INTO space_member(space_id,account_id,role,joined_hlc)
        SELECT 's',id,'member','1:0:1' FROM account;
    INSERT INTO scope_access(account_id,scope) SELECT id,'space:s' FROM account;
    WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<200)
    INSERT INTO channel(id,space_id,kind,created_at,root_channel_id)
        SELECT 'c'||i,'s','text',0,'c'||i FROM ids;",
    )
    .unwrap();
    c
}

#[test]
fn notice_budget_and_clock_in_a_fifty_by_two_hundred_space() {
    let c = club();
    let caps = vec![CAP_ACCESS1.to_string()];
    let mut cursor = 0;
    for (i, at) in [42, 42, 1].into_iter().enumerate() {
        let started = std::time::Instant::now();
        let change = Change {
            filter: Filter { space: Some("s".into()), root: Some("c1".into()), account: None },
            before: BTreeSet::new(),
        }
        .capture(&c)
        .unwrap();
        assert_eq!(change.before.len(), if i == 1 { 0 } else { 50 });
        c.execute(
            "INSERT OR REPLACE INTO channel_permission(channel_id,target_type,target_id,allow,deny,hlc)
            VALUES ('c1','role','everyone','[]',?1,'1:0:1')",
            [if i == 1 { "[]" } else { r#"["view"]"# }],
        )
        .unwrap();
        change.finish(&c, Some(i as i64 + 1), at).unwrap();
        let elapsed = started.elapsed();
        assert!(elapsed < std::time::Duration::from_secs(2), "single-root 50-member diff took {elapsed:?}");
        let empty = std::collections::BTreeMap::new();
        let notices = welcome(&c, "a1", &caps, &empty, false, 100).unwrap().notices.list();
        assert_eq!(notices.len(), 1);
        assert_eq!(since(&c, "a1", cursor).unwrap(), notices);
        cursor = welcome(&c, "a1", &caps, &empty, false, 100).unwrap().cursor.unwrap();
        assert!(since(&c, "a1", cursor).unwrap().is_empty());
        assert_eq!(notices[0].since, 42 + i as i64);
        assert_eq!(notices[0].state, if i == 1 { "back" } else { "gone" });
        assert!(welcome(&c, "a1", &[], &empty, false, 100).unwrap().notices.is_empty());
        assert!(welcome(&c, "stranger", &caps, &empty, false, 100).unwrap().notices.is_empty());
    }
}

#[test]
fn space_wide_permission_change_fifty_by_two_hundred_budget() {
    let c = club();
    // Space-wide deny-view to everyone: 50 members × 200 channels = 10,000 pairs.
    let started = std::time::Instant::now();
    let change =
        Change { filter: Filter { space: Some("s".into()), root: None, account: None }, before: BTreeSet::new() }
            .capture(&c)
            .unwrap();
    assert_eq!(change.before.len(), 10_000);
    c.execute(
        "INSERT OR REPLACE INTO space_permission(space_id,target_type,target_id,allow,deny,hlc)
        VALUES ('s','role','everyone','[]','[\"view\"]','1:0:1')",
        [],
    )
    .unwrap();
    change.finish(&c, Some(1), 100).unwrap();
    let deny_elapsed = started.elapsed();
    let gone_rows: i64 = c.query_row("SELECT count(*) FROM access_notice WHERE kind='gone'", [], |r| r.get(0)).unwrap();
    assert_eq!(gone_rows, 10_000);
    assert!(deny_elapsed < std::time::Duration::from_secs(10), "50×200 space-wide deny took {deny_elapsed:?}");

    // Reverse: clear the space-wide deny, producing 10,000 `back` rows.
    let started = std::time::Instant::now();
    let change =
        Change { filter: Filter { space: Some("s".into()), root: None, account: None }, before: BTreeSet::new() }
            .capture(&c)
            .unwrap();
    assert_eq!(change.before.len(), 0);
    c.execute(
        "INSERT OR REPLACE INTO space_permission(space_id,target_type,target_id,allow,deny,hlc)
        VALUES ('s','role','everyone','[]','[]','2:0:1')",
        [],
    )
    .unwrap();
    change.finish(&c, Some(2), 200).unwrap();
    let restore_elapsed = started.elapsed();
    let back_rows: i64 = c.query_row("SELECT count(*) FROM access_notice WHERE kind='back'", [], |r| r.get(0)).unwrap();
    assert_eq!(back_rows, 10_000);
    assert!(restore_elapsed < std::time::Duration::from_secs(10), "50×200 space-wide restore took {restore_elapsed:?}");
}

#[test]
fn ordinary_messages_skip_the_notice_diff() {
    let c = club();
    let op: Op = serde_json::from_value(serde_json::json!({
        "id":"send", "scope":"space:s", "entity_id":"new-message", "kind":"message.send",
        "hlc":chorus_core::hlc::Hlc::new(1,0,1),"device_at":1,"seq":1,
        "payload":{"channel_id":"c1","text":"hello"}
    }))
    .unwrap();
    // The existing digest witness is the only dispatch to Change::start.
    assert!(!crate::digests::before_project(&c, &op).unwrap());
    assert!(live(&c, &[op]).unwrap().is_empty());
}

#[test]
fn welcome_known_channels_never_persists_or_discloses_unseen_channels() {
    let c = club();
    // Space `s`: `a1` is a member with space-level view; `c1` is denied to everyone (never visible).
    c.execute(
        "INSERT OR REPLACE INTO channel_permission(channel_id,target_type,target_id,allow,deny,hlc)
        VALUES ('c1','role','everyone','[]','[\"view\"]','1:0:1')",
        [],
    )
    .unwrap();
    // Space `s_out`: `a1` is not a member and has no scope_access; `c_out` is a real channel.
    c.execute_batch(
        "INSERT INTO space(id,kind,owner_account_id,created_at) VALUES ('s_out','shared','owner',0);
        INSERT INTO channel(id,space_id,kind,created_at,root_channel_id) VALUES ('c_out','s_out','text',0,'c_out');",
    )
    .unwrap();
    // Space `s_guest`: `a1` is a guest with view only on `c_guest_ok` (not space-level view); `c_guest_hidden` exists.
    c.execute_batch(
        "INSERT INTO space(id,kind,owner_account_id,created_at) VALUES ('s_guest','shared','owner',0);
        INSERT INTO scope_access(account_id,scope) VALUES ('a1','space:s_guest');
        INSERT INTO channel(id,space_id,kind,created_at,root_channel_id) VALUES ('c_guest_ok','s_guest','text',0,'c_guest_ok');
        INSERT INTO channel(id,space_id,kind,created_at,root_channel_id) VALUES ('c_guest_hidden','s_guest','text',0,'c_guest_hidden');
        INSERT INTO channel_permission(channel_id,target_type,target_id,allow,deny,hlc)
            VALUES ('c_guest_ok','account','a1','[\"view\"]','[]','1:0:1');",
    )
    .unwrap();

    let caps = vec![CAP_ACCESS1.to_string()];
    let probe = |space: &str, ch: &str, reconcile: bool| {
        let mut known = std::collections::BTreeMap::new();
        known.insert(space.to_string(), vec![ch.to_string()]);
        let w = welcome(&c, "a1", &caps, &known, reconcile, 500).unwrap();
        // Normalize the probed channel ID so real-hidden and nonexistent answers must be identical.
        w.notices.list().into_iter().map(|n| (n.space, n.state, n.since, n.channel == ch)).collect::<Vec<_>>()
    };

    for reconcile in [false, true] {
        // Inside member space (`can_space_view == true`): real hidden vs nonexistent must match.
        let real_in = probe("s", "c1", reconcile);
        let fake_in = probe("s", "c_nonexistent", reconcile);
        assert_eq!(real_in, fake_in, "reconcile={reconcile}: inside member space must be indistinguishable");
        if reconcile {
            assert!(real_in.is_empty(), "reconcile with space view skips both real hidden and nonexistent");
        } else {
            assert_eq!(real_in, vec![("s".into(), "gone".into(), 500, true)]);
        }

        // Outside account's spaces: real hidden vs nonexistent must match.
        let real_out = probe("s_out", "c_out", reconcile);
        let fake_out = probe("s_out", "c_out_nonexistent", reconcile);
        assert_eq!(real_out, fake_out, "reconcile={reconcile}: outside space must be indistinguishable");
        assert_eq!(real_out, vec![("s_out".into(), "gone".into(), 500, true)]);

        // Inside guest space (`can_space_view == false`): real hidden vs nonexistent must match.
        let real_guest = probe("s_guest", "c_guest_hidden", reconcile);
        let fake_guest = probe("s_guest", "c_guest_nonexistent", reconcile);
        assert_eq!(real_guest, fake_guest, "reconcile={reconcile}: guest space must be indistinguishable");
        assert_eq!(real_guest, vec![("s_guest".into(), "gone".into(), 500, true)]);
    }

    // Zero rows persisted to `access_notice`; reconnect with empty `known_channels` sees nothing.
    let rows: i64 = c.query_row("SELECT count(*) FROM access_notice", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0, "welcome must never persist access_notice rows from known_channels");
    assert!(since(&c, "a1", 0).unwrap().is_empty());
    let empty = std::collections::BTreeMap::new();
    assert!(welcome(&c, "a1", &caps, &empty, false, 600).unwrap().notices.is_empty());
    assert!(welcome(&c, "a1", &caps, &empty, true, 600).unwrap().notices.is_empty());
}
