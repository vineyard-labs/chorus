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
        let notices = welcome(&c, "a1", &caps, &empty, &Default::default(), false, 100).unwrap().notices.list();
        assert_eq!(notices.len(), 1);
        assert_eq!(since(&c, "a1", cursor).unwrap(), notices);
        cursor = welcome(&c, "a1", &caps, &empty, &Default::default(), false, 100).unwrap().cursor.unwrap();
        assert!(since(&c, "a1", cursor).unwrap().is_empty());
        assert_eq!(notices[0].since, 42 + i as i64);
        assert_eq!(notices[0].state, if i == 1 { "back" } else { "gone" });
        assert!(welcome(&c, "a1", &[], &empty, &Default::default(), false, 100).unwrap().notices.is_empty());
        assert!(welcome(&c, "stranger", &caps, &empty, &Default::default(), false, 100).unwrap().notices.is_empty());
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

    // The log has the op that made each real chat. Its id is what a prober can't know.
    for (i, (space, ch)) in [("s", "c1"), ("s_out", "c_out"), ("s_guest", "c_guest_hidden")].into_iter().enumerate() {
        create_op(&c, i as i64 + 1, &format!("made-{ch}"), space, ch);
    }

    let caps = vec![CAP_ACCESS1.to_string()];
    let clock = Cell::new(10_000);
    let probe = |space: &str, ch: &str, creates: &[&str], lost: Option<i64>, reconcile: bool| {
        let creates = creates.iter().map(|id| id.to_string()).collect();
        let known = KnownChannels::from([(space.to_string(), [(ch.to_string(), creates)].into())]);
        let lost = lost.map(|at| (ch.to_string(), at)).into_iter().collect();
        let now = clock.replace(clock.get() + 1000);
        let w = welcome(&c, "a1", &caps, &known, &lost, reconcile, now).unwrap();
        // Normalize the probed channel ID and "now" so real-hidden and nonexistent answers must be identical.
        let since = |n: &AccessNotice| if n.since == now { 500 } else { n.since };
        w.notices
            .list()
            .into_iter()
            .map(|n| (since(&n), n))
            .map(|(at, n)| (n.space, n.state, at, n.channel == ch))
            .collect::<Vec<_>>()
    };
    let gone = |space: &str, at: i64| vec![(space.to_string(), "gone".to_string(), at, true)];

    for reconcile in [false, true] {
        // `may_view`: whether the account has space-level view there.
        for (space, real, may_view) in
            [("s", "c1", true), ("s_out", "c_out", false), ("s_guest", "c_guest_hidden", false)]
        {
            let label = format!("reconcile={reconcile} space={space}");
            // no proof, a made-up one, and the real id of another chat's create: a real hidden chat and
            // one that does not exist must match whatever the hello claims
            let other = if real == "c1" { "made-c_out" } else { "made-c1" };
            for creates in [&[][..], &["made-up"][..], &[other][..], &["made-up", other][..]] {
                for lost in [None, Some(300), Some(900), Some(i64::MAX)] {
                    let answer = probe(space, real, creates, lost, reconcile);
                    assert_eq!(answer, probe(space, "c_nonexistent", creates, lost, reconcile), "{label} {creates:?}");
                    if may_view && !creates.is_empty() {
                        assert!(answer.is_empty(), "{label}: a chat the log never had may be one a backup lacks");
                    } else {
                        // a loss the device has heard of keeps its time, unless that is still to come
                        let lost = lost.filter(|at| *at < 10_000);
                        assert_eq!(answer, gone(space, lost.unwrap_or(500)), "{label} {creates:?}");
                    }
                }
            }
            // the proof a device that could view it has: lost, not missing
            let proof = format!("made-{real}");
            assert_eq!(probe(space, real, &[&proof], None, reconcile), gone(space, 500), "{label}");
            assert_eq!(probe(space, real, &["made-up", &proof], None, reconcile), gone(space, 500), "{label}");
        }
        // A chat in view that the device hides: it hears so, but after a restore it has dropped that itself.
        assert!(probe("s", "c2", &[], None, reconcile).is_empty());
        let back = probe("s", "c2", &[], Some(900), reconcile);
        assert_eq!(back, if reconcile { vec![] } else { vec![("s".into(), "back".into(), 500, true)] });
    }

    // Zero rows persisted to `access_notice`; reconnect with empty `known_channels` sees nothing.
    let rows: i64 = c.query_row("SELECT count(*) FROM access_notice", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0, "welcome must never persist access_notice rows from known_channels");
    assert!(since(&c, "a1", 0).unwrap().is_empty());
    for reconcile in [false, true] {
        let empty = welcome(&c, "a1", &caps, &Default::default(), &Default::default(), reconcile, 600).unwrap();
        assert!(empty.notices.is_empty());
    }
}

fn create_op(c: &Connection, seq: i64, id: &str, space: &str, channel: &str) {
    let op: Op = serde_json::from_value(serde_json::json!({
        "id": id, "scope": format!("space:{space}"), "entity_id": channel, "kind": "channel.create",
        "hlc": chorus_core::hlc::Hlc::new(seq as u64, 0, 1), "device_at": 1, "occurred_at": 1, "received_at": 1,
        "account_id": "owner", "device_id": "d", "payload": {"space_id": space, "kind": "text"}
    }))
    .unwrap();
    crate::oplog::insert(c, &op, false, false).unwrap();
}

/// D-453 B2 Round 5 High: what a device hears only in a welcome and what the log says are one order. The
/// device is the real store, which takes only a newer notice, and the clock stands still or goes back.
#[test]
fn a_loss_after_an_unlogged_back_is_newer_whatever_the_clock_says() {
    use chorus_core::sync::{ClientStore, MemStore};
    let caps = vec![CAP_ACCESS1.to_string()];
    for (live, later) in [(true, 500), (true, 100), (false, 500), (false, 100)] {
        let label = format!("live={live} later={later}");
        let c = club();
        create_op(&c, 1, "made-c1", "s", "c1");
        let known = KnownChannels::from([("s".into(), [("c1".into(), vec!["made-c1".into()])].into())]);
        let mut device = MemStore::default();
        let everyone = |deny: &str| {
            c.execute(
                "INSERT OR REPLACE INTO channel_permission(channel_id,target_type,target_id,allow,deny,hlc)
                VALUES ('c1','role','everyone','[]',?1,'1:0:1')",
                [deny],
            )
            .unwrap();
        };
        let hello = |device: &mut MemStore, now: i64| {
            let w = welcome(&c, "a1", &caps, &known, &device.lost_channels(), false, now).unwrap();
            device.take_access(w.notices.list(), false);
            w
        };
        let hides = |device: &MemStore| device.lost_channels().contains_key("c1");

        // lost before there was a log, heard in a welcome, granted while away
        everyone(r#"["view"]"#);
        assert!(hello(&mut device, 500).unlogged.contains_key("c1"), "{label}");
        assert!(hides(&device), "{label}");
        everyone("[]");
        assert!(hello(&mut device, 500).unlogged.is_empty(), "{label}");
        assert!(!hides(&device), "{label}: the welcome says it is back");

        // and each change after that is logged
        for (seq, lost) in [(1, true), (2, false), (3, true)] {
            let change = Change::default().capture(&c).unwrap();
            everyone(if lost { r#"["view"]"# } else { "[]" });
            change.finish(&c, Some(seq), later).unwrap();
            if live {
                let sql = "SELECT channel_id,space_id,kind,at FROM access_notice WHERE account_id='a1' AND seq=?1";
                device.take_access(vec![c.query_row(sql, [seq], notice).unwrap()], false);
                assert_eq!(hides(&device), lost, "{label} seq={seq}: live");
            }
            hello(&mut device, later);
            assert_eq!(hides(&device), lost, "{label} seq={seq}: reconnect");
        }
    }
}

/// A restored server whose clock is behind the one that told of the loss: its own `back` is newer all the same.
#[test]
fn a_restored_server_never_repeats_a_time_ahead_of_its_clock() {
    use chorus_core::sync::{ClientStore, MemStore};
    let c = club();
    create_op(&c, 1, "made-c1", "s", "c1");
    let known = KnownChannels::from([("s".into(), [("c1".into(), vec!["made-c1".into()])].into())]);
    let mut device = MemStore::default();
    let gone = AccessNotice { channel: "c1".into(), space: "s".into(), state: GONE.into(), since: 9000 };
    device.take_access(vec![gone], false);
    let everyone = |deny: &str| {
        c.execute(
            "INSERT OR REPLACE INTO channel_permission(channel_id,target_type,target_id,allow,deny,hlc)
            VALUES ('c1','role','everyone','[]',?1,'1:0:1')",
            [deny],
        )
        .unwrap();
    };
    everyone(r#"["view"]"#);
    let caps = vec![CAP_ACCESS1.to_string()];
    let w = welcome(&c, "a1", &caps, &known, &device.lost_channels(), true, 500).unwrap();
    device.take_access(w.notices.list(), true);
    assert!(device.lost_channels().contains_key("c1"));
    everyone("[]");
    let mut lost = w.unlogged;
    for f in ended(&c, "a1", &mut lost, 500).unwrap() {
        let Frame::Access { channel, space, state, since } = f else { panic!() };
        device.take_access(vec![AccessNotice { channel, space, state, since }], false);
    }
    assert!(lost.is_empty() && device.lost_channels().is_empty(), "{:?}", device.access);
}

/// A chat that a late create moved to another space goes from the one and comes to the other in one change.
#[test]
fn a_chat_that_moved_to_another_space_is_gone_first_and_then_back() {
    let c = club();
    let at = |space: &str| BTreeSet::from([("a1".into(), "c1".into(), space.into(), "c1".into())]);
    let told = record_delta(&c, &at("s"), &at("s2"), Some(1), 500).unwrap();
    let told: Vec<_> = told
        .into_iter()
        .map(|(_, f)| match f {
            Frame::Access { space, state, since, .. } => (space, state, since),
            f => panic!("{f:?}"),
        })
        .collect();
    assert_eq!(told, [("s".into(), "gone".into(), 500), ("s2".into(), "back".into(), 501)]);
    let logged = since(&c, "a1", 0).unwrap();
    assert_eq!(logged.iter().map(|n| (&*n.space, &*n.state)).collect::<Vec<_>>(), [("s2", "back")], "the latest");
}
