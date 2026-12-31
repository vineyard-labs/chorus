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
        let change = Change { space: Some("s"), root: Some("c1"), ..Default::default() }.capture(&c).unwrap();
        assert_eq!(change.before.len(), if i == 1 { 0 } else { 50 });
        c.execute(
            "INSERT OR REPLACE INTO channel_permission(channel_id,target_type,target_id,allow,deny,hlc)
            VALUES ('c1','role','everyone','[]',?1,'1:0:1')",
            [if i == 1 { "[]" } else { r#"["view"]"# }],
        )
        .unwrap();
        change.finish(&c, Some(i as i64 + 1), at).unwrap();
        eprintln!("50 members, 200 channels: {:?}", started.elapsed());
        let notices = welcome(&c, "a1", &caps).unwrap().0.list();
        assert_eq!(notices.len(), 1);
        assert_eq!(since(&c, "a1", cursor).unwrap(), notices);
        cursor = welcome(&c, "a1", &caps).unwrap().1.unwrap();
        assert!(since(&c, "a1", cursor).unwrap().is_empty());
        assert_eq!(notices[0].since, 42 + i as i64);
        assert_eq!(notices[0].state, if i == 1 { "back" } else { "gone" });
        assert!(welcome(&c, "a1", &[]).unwrap().0.is_empty());
        assert!(welcome(&c, "stranger", &caps).unwrap().0.is_empty());
    }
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
