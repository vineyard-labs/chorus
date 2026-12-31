use super::*;
use crate::identity_held_effects::World;

fn ready(tag: &str) -> World {
    let w = system(tag);
    push(&w.conn, &w.s1, simple_remap(&w.s1, 40, &uid(100), &w.kit, &w.kb, T - 1000), T, false);
    w.conn.execute("UPDATE member SET visibility = ?1", [json!({"mode":"server"}).to_string()]).unwrap();
    w.conn.execute("UPDATE space_sharing SET fronts = 0", []).unwrap();
    delay(&w, &w.bob, 10);
    make_account(&w.conn, &uid(70), "slow");
    w.conn
        .execute(
            "INSERT INTO follow(id,follower_account_id,target_account_id,status,ceiling,prefs,created_at)
         VALUES (?1,?2,?3,'active','{}','{}',0)",
            params![uid(71), uid(70), w.acct],
        )
        .unwrap();
    delay(&w, &uid(70), 600);
    w
}

fn delay(w: &World, reader: &str, seconds: i64) {
    let ceiling = json!({"delay":{"min_s":seconds,"max_s":seconds}});
    w.conn
        .execute("UPDATE follow SET ceiling=?1 WHERE follower_account_id=?2", params![ceiling.to_string(), reader])
        .unwrap();
}

fn save(w: &World, now: i64) -> share::Item {
    let item = share::list(&w.conn, &w.acct, now).unwrap().items.remove(0);
    share::put(&w.conn, &w.acct, &item.remap_id, Some(&item.expect), &json!({"mode":"server"}), now).unwrap()
}

fn group(w: &World) -> (i64, i64, Option<i64>) {
    w.conn
        .query_row(
            "SELECT count(*),due_at,released_at FROM remap_share_reader GROUP BY accepted_at,draws,due_at,released_at",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
}

#[test]
fn slowest_leaves_others_wait_until_old_due() {
    let _on = share::enable_for_test();
    let w = ready("slowest");
    assert_eq!(save(&w, T).readers, "some");
    let due = T + chorus_core::notify::DEFAULT_SETTLE_MS + 600_000;
    assert_eq!(group(&w), (2, due, None));
    w.conn.execute("DELETE FROM follow WHERE follower_account_id=?1", [uid(70)]).unwrap();
    share::minute_pass(&w.conn, due - 1).unwrap();
    assert_eq!(group(&w), (1, due, None));
    let w = w.restarted();
    share::minute_pass(&w.conn, due).unwrap();
    assert_eq!(group(&w), (1, due, Some(due)));
}

#[test]
fn stricter_moves_whole_group_looser_never_advances_it() {
    let _on = share::enable_for_test();
    let w = ready("stricter");
    save(&w, T);
    let (_, old, _) = group(&w);
    delay(&w, &w.bob, 900);
    share::minute_pass(&w.conn, old).unwrap();
    let due = old + 300_000;
    assert_eq!(group(&w), (2, due, None));
    delay(&w, &w.bob, 0);
    share::minute_pass(&w.conn, due - 1).unwrap();
    assert_eq!(group(&w), (2, due, None));
    share::minute_pass(&w.conn, due).unwrap();
    assert_eq!(group(&w), (2, due, Some(due)));
}

fn flags(w: &World) -> Option<(bool, bool)> {
    let map = share::names(&w.conn, &w.bob, &w.acct).unwrap();
    assert!(!map.contains_key(&w.kb));
    map.get(&w.kit).map(|n| {
        assert_eq!(n.name, "Ember");
        (n.fronts, n.strip)
    })
}

#[test]
fn live_rights_and_name_matrix() {
    let _on = share::enable_for_test();
    let w = ready("rights");
    let c = &w.conn;
    c.execute("UPDATE member SET display_name='Ember' WHERE id=?1", [&w.kb]).unwrap();
    save(&w, T);
    assert_eq!(flags(&w), None);
    assert_eq!(share::list(c, &w.acct, T).unwrap().items[0].readers, "some");
    let due = group(&w).1;
    {
        let _off = share::disable_for_test();
        share::minute_pass(c, due).unwrap();
        assert_eq!(group(&w), (2, due, Some(due)));
        assert_eq!(flags(&w), None);
    }
    assert_eq!(flags(&w), Some((true, false)));
    assert!(share::names(c, &w.acct, &w.acct).unwrap().is_empty());
    c.execute("UPDATE space_sharing SET fronts=1", []).unwrap();
    assert_eq!(flags(&w), Some((true, true)));
    for id in [&w.kit, &w.kb] {
        for (mode, expected) in [("private", None), ("server", Some((true, true)))] {
            c.execute("UPDATE member SET visibility=?1 WHERE id=?2", params![json!({"mode":mode}).to_string(), id])
                .unwrap();
            assert_eq!(flags(&w), expected);
        }
    }
    let off = json!({"share_current_front":false,"switch_notifications":false});
    c.execute("UPDATE follow SET ceiling=?1", [off.to_string()]).unwrap();
    assert_eq!(flags(&w), Some((false, true)));
    c.execute("UPDATE account SET settings=?1 WHERE id=?2", params![json!({"follow_ceiling":off}).to_string(), w.acct])
        .unwrap();
    assert_eq!(flags(&w), None);
    c.execute(
        "INSERT INTO bucket(id,account_id,name,ceiling) VALUES (?1,?2,'b',?3)",
        params![uid(80), w.acct, json!({"switch_notifications":true}).to_string()],
    )
    .unwrap();
    c.execute(
        "INSERT INTO bucket_assignment(bucket_id,follower_account_id,added_hlc) VALUES (?1,?2,'1')",
        params![uid(80), w.bob],
    )
    .unwrap();
    c.execute("UPDATE follow SET ceiling='{}'", []).unwrap();
    assert_eq!(flags(&w), Some((true, false)));
    c.execute("UPDATE account SET settings='{}'", []).unwrap();
    c.execute(
        "UPDATE member SET notify_policy=?1 WHERE id=?2",
        params![json!({"announce":{"buckets":[uid(80)]}}).to_string(), w.kb],
    )
    .unwrap();
    assert_eq!(flags(&w), Some((true, false)));
    c.execute("DELETE FROM bucket_assignment", []).unwrap();
    assert_eq!(flags(&w), None);
    c.execute("UPDATE member SET notify_policy='{}'", []).unwrap();
    assert_eq!(flags(&w), Some((true, true)));
    share::stop(c, &w.acct, &uid(100), due + 1).unwrap();
    assert_eq!(flags(&w), None);
}

#[test]
fn errors_roll_back_put_and_only_one_share_in_a_pass() {
    let _on = share::enable_for_test();
    let w = ready("pass");
    let c = &w.conn;
    save(&w, T);
    let due = group(&w).1;
    let rid = uid(101);
    push(c, &w.s1, simple_remap(&w.s1, 41, &rid, &w.kc, &w.rin, T - 1000), T, false);
    let item = share::list(c, &w.acct, T).unwrap().items.into_iter().find(|i| i.remap_id == rid).unwrap();
    share::put(c, &w.acct, &rid, Some(&item.expect), &json!({"mode":"server"}), T).unwrap();
    let before = share_state(c, &w.acct, &uid(100)).unwrap();
    c.execute("UPDATE member SET notify_policy='42' WHERE id=?1", [&w.kb]).unwrap();
    let result = share::put(c, &w.acct, &uid(100), Some(&before.1), &json!({"mode":"friends"}), due);
    assert!(result.is_err());
    assert_eq!(share_state(c, &w.acct, &uid(100)).unwrap(), before);
    share::minute_pass(c, due).unwrap();
    assert_eq!(share_state(c, &w.acct, &uid(100)).unwrap(), before);
    let released: Vec<String> = c
        .prepare("SELECT remap_id FROM remap_share_reader WHERE released_at IS NOT NULL")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(released, vec![rid.clone(), rid]);
    assert_eq!(
        c.query_row("SELECT count(*) FROM remap_share_reader WHERE released_at IS NULL", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn bucket_only_replacement_waits_for_space_and_both_member_extras() {
    let _on = share::enable_for_test();
    let w = ready("space_delay");
    let c = &w.conn;
    c.execute("UPDATE space_sharing SET fronts=1,fronts_delay_min=30", []).unwrap();
    c.execute("INSERT INTO bucket(id,account_id) VALUES (?1,?2),(?3,?2)", params![uid(80), w.acct, uid(81)]).unwrap();
    c.execute(
        "INSERT INTO bucket_assignment(bucket_id,follower_account_id,added_hlc) VALUES (?1,?2,'1')",
        params![uid(80), w.bob],
    )
    .unwrap();
    for (id, extra) in [(&w.kit, 90), (&w.kb, 60)] {
        let p = json!({"announce":{"buckets":[uid(80)]},"extra_delay_range":{"min_s":extra,"max_s":extra}});
        c.execute("UPDATE member SET notify_policy=?1 WHERE id=?2", params![p.to_string(), id]).unwrap();
    }
    let item = share::list(c, &w.acct, T).unwrap().items.remove(0);
    let audience = json!({"mode":"buckets","bucket_ids":[uid(80),uid(81)]});
    share::put(c, &w.acct, &uid(100), Some(&item.expect), &audience, T).unwrap();
    let (count, due, _) = group(&w);
    assert_eq!(count, 1);
    let draw: String = c.query_row("SELECT draws FROM remap_share_reader", [], |r| r.get(0)).unwrap();
    let draws: chorus_core::notify::Draws = serde_json::from_str(&draw).unwrap();
    let range = chorus_core::notify::DelayRange { min_s: 1800, max_s: 2700 };
    assert_eq!(due, T + chorus_core::notify::DEFAULT_SETTLE_MS + range.draw_ms(draws.delay) + 90_000);
    c.execute("UPDATE bucket SET deleted_at=1 WHERE id=?1", [uid(80)]).unwrap();
    share::minute_pass(c, due).unwrap();
    let item = share::list(c, &w.acct, due).unwrap().items.remove(0);
    assert_eq!((item.state, item.readers), ("on", "none"));
    c.execute("UPDATE bucket SET deleted_at=1", []).unwrap();
    share::minute_pass(c, due + 1).unwrap();
    assert_eq!(share_state(c, &w.acct, &uid(100)).unwrap().0, "off");
}

#[test]
fn lost_reader_rejoins_separately_and_missing_member_ends_share() {
    let _on = share::enable_for_test();
    let w = ready("rejoin");
    let c = &w.conn;
    save(&w, T);
    let due = group(&w).1;
    share::minute_pass(c, due).unwrap();
    c.execute("UPDATE follow SET status='ended' WHERE follower_account_id=?1", [&w.bob]).unwrap();
    share::minute_pass(c, due + 1).unwrap();
    assert_eq!(group(&w), (1, due, Some(due)));
    c.execute("UPDATE follow SET status='active'", []).unwrap();
    share::minute_pass(c, due + 2).unwrap();
    assert!(share::names(c, &w.bob, &w.acct).unwrap().is_empty());
    assert!(share::names(c, &uid(70), &w.acct).unwrap().contains_key(&w.kit));
    c.execute("DELETE FROM member WHERE id=?1", [&w.kb]).unwrap();
    share::minute_pass(c, due + 3).unwrap();
    assert_eq!(share_state(c, &w.acct, &uid(100)).unwrap().0, "off");
    assert_eq!(c.query_row("SELECT count(*) FROM remap_share_reader", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
}

#[test]
fn changed_projection_ends_share_instead_of_retargeting_it() {
    let _on = share::enable_for_test();
    let w = ready("changed_projection");
    let c = &w.conn;
    let item = save(&w, T);
    c.execute("UPDATE remap_member SET member_id=?1 WHERE remap_id=?2 AND side='to'", params![w.kc, uid(100)]).unwrap();
    share::minute_pass(c, T + 1).unwrap();
    let (state, revision) = share_state(c, &w.acct, &uid(100)).unwrap();
    assert_eq!(state, "off");
    assert_ne!(revision, item.expect);
    assert_eq!(c.query_row("SELECT count(*) FROM remap_share_reader", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
}
