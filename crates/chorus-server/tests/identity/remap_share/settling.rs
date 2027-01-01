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

#[test]
fn strip_is_per_reader_and_bucket_only_ember_stays_wren() {
    let _on = share::enable_for_test();
    let w = ready("strip_names");
    let c = &w.conn;
    c.execute("UPDATE member SET display_name='Ember' WHERE id=?1", [&w.kb]).unwrap();
    c.execute("UPDATE space_sharing SET fronts=1", []).unwrap();
    c.execute("INSERT INTO space_member(space_id,account_id,joined_hlc) VALUES (?1,?2,'1')", params![w.space, uid(70)])
        .unwrap();
    c.execute("INSERT INTO bucket(id,account_id) VALUES (?1,?2)", params![uid(80), w.acct]).unwrap();
    c.execute(
        "INSERT INTO bucket_assignment(bucket_id,follower_account_id,added_hlc) VALUES (?1,?2,'1')",
        params![uid(80), w.bob],
    )
    .unwrap();
    let seen = chorus_core::notify::Seen::Subject {
        subject_type: chorus_core::front::SubjectType::Member,
        subject_id: w.kit.clone(),
        level: "front".into(),
        is_primary: true,
    };
    let mut row = json!(seen);
    row["name"] = json!("Wren");
    row["color"] = json!("#abcdef");
    row["glyph"] = json!("W");
    c.execute(
        "INSERT OR REPLACE INTO space_front_view(space_id,account_id,entries) VALUES (?1,?2,?3)",
        params![w.space, w.acct, json!([row]).to_string()],
    )
    .unwrap();
    let read = |v: &str| chorus_server::space_fronts::list(c, v, &w.space).unwrap();
    let before = read(&w.bob);
    assert_eq!(before["items"][0]["entries"][0]["name"], "Wren");
    let item = share::list(c, &w.acct, T).unwrap().items.remove(0);
    share::put(c, &w.acct, &uid(100), Some(&item.expect), &json!({"mode":"buckets","bucket_ids":[uid(80)]}), T)
        .unwrap();
    assert_eq!(read(&w.bob), before);
    share::minute_pass(c, group(&w).1).unwrap();
    assert_eq!(flags(&w), Some((true, true)));
    let mut expected = before.clone();
    let e = &mut expected["items"][0]["entries"][0];
    e["name"] = json!("Ember");
    e["color"] = Value::Null;
    e["glyph"] = Value::Null;
    assert_eq!(read(&w.bob), expected);
    assert_eq!(read(&uid(70)), before);
    c.execute(
        "UPDATE member SET notify_policy=?1 WHERE id=?2",
        params![json!({"announce":{"buckets":[uid(80)]}}).to_string(), w.kb],
    )
    .unwrap();
    assert_eq!(flags(&w), Some((true, false)));
    assert_eq!(read(&w.bob), before);
}

#[test]
fn cards_search_and_reactions_follow_release_and_stop() {
    use chorus_server::{access, api_data::Principal, posts};
    let _on = share::enable_for_test();
    let w = ready("read_cards");
    let c = &w.conn;
    make_account(c, &uid(90), "outside");
    seed_cards(&w);
    let read = |v: &str| {
        let chat = access::redact::message_author_cards(c, v, &uid(711)).unwrap();
        let post = posts::one(c, v, &uid(712)).unwrap().unwrap();
        let hits =
            posts::search(c, &Principal::owner(v), &posts::PostSearch { q: "garden".into(), ..Default::default() })
                .unwrap();
        json!([chat, post, hits])
    };
    let baseline = read(&w.bob);
    assert_eq!(baseline[0][0]["id"], w.kit);
    assert_eq!(baseline[0][0]["handle"], "wren");
    assert_eq!(baseline[1]["author_cards"][0]["profile"], true);
    assert_eq!(baseline[2]["items"][0]["id"], uid(712));
    let owner = read(&w.acct).to_string();
    let outside = read(&uid(90)).to_string();
    save(&w, T);
    assert_eq!(read(&w.bob).to_string(), baseline.to_string());
    let due = group(&w).1;
    share::minute_pass(c, due).unwrap();
    assert_eq!(read(&w.acct).to_string(), owner);
    assert_eq!(read(&uid(90)).to_string(), outside);
    let mut expected = baseline.clone();
    for i in 0..3 {
        let card = match i {
            0 => &mut expected[0][0],
            1 => &mut expected[1]["author_cards"][0],
            _ => &mut expected[2]["items"][0]["author_cards"][0],
        };
        card["name"] = json!("Ember");
        card["display_name"] = json!("Ember");
        for key in ["avatar_blob", "color", "pronouns"] {
            card[key] = Value::Null;
        }
        card["sigils"] = json!([]);
        if i > 0 {
            card["profile"] = json!(false);
            for key in ["handle", "handles"] {
                card.as_object_mut().unwrap().remove(key);
            }
            let post = if i == 1 { &mut expected[1] } else { &mut expected[2]["items"][0] };
            post["reactions"][0]["member_name"] = json!("Ember");
            assert!(post["reactions"][1]["member_name"].is_null());
        }
    }
    assert_eq!(read(&w.bob), expected);
    let activity = posts::activity(c, &w.bob, None, 20).unwrap();
    assert_eq!(activity["items"][0]["member_name"], "Ember");
    assert_eq!(activity["reactions"][uid(713)][0]["member_name"], "Ember");
    assert_eq!(posts::one(c, &w.bob, &uid(713)).unwrap().unwrap()["reactions"][0]["member_name"], "Ember");
    {
        let _off = share::disable_for_test();
        assert_eq!(read(&w.bob).to_string(), baseline.to_string());
    }
    share::stop(c, &w.acct, &uid(100), due + 1).unwrap();
    assert_eq!(read(&w.bob).to_string(), baseline.to_string());
}

#[test]
fn follower_labels_preserve_recorded_history_stats_and_order() {
    let _on = share::enable_for_test();
    let w = ready("read_fronts");
    let c = &w.conn;
    c.execute("UPDATE member SET display_name='Ember' WHERE id=?1", [&w.kb]).unwrap();
    seed_fronts(&w, &w.bob);
    let read = || chorus_server::notifier::follower_view_at(c, &w.bob, &w.acct, T).unwrap().unwrap();
    let before = read();
    assert_eq!(before["history"].as_array().unwrap().len(), 3);
    assert_eq!(before["stats"]["members"][2]["name"], "Wren");
    assert_eq!(before["fronts"][0]["entries"][0]["name"], "Wren");
    save(&w, T);
    assert_eq!(read(), before);
    let due = group(&w).1;
    share::minute_pass(c, due).unwrap();
    let mut expected = before.clone();
    clear_member(&mut expected["entries"][0]);
    clear_member(&mut expected["fronts"][0]["entries"][0]);
    for i in [0, 2] {
        let e = &mut expected["history"][i]["entries"][0];
        e["name"] = json!("Ember");
        e["color"] = Value::Null;
        e["glyph"] = Value::Null;
    }
    expected["stats"]["members"][2]["name"] = json!("Ember");
    assert_eq!(
        expected["stats"]["members"],
        json!([{"name":"Mixed","share_pct":50},{"name":"Ember","share_pct":25},{"name":"Ember","share_pct":25}])
    );
    assert_eq!(read(), expected);
    {
        let _off = share::disable_for_test();
        assert_eq!(read(), before);
    }
    share::stop(c, &w.acct, &uid(100), due + 1).unwrap();
    assert_eq!(read(), before);

    fn clear_member(e: &mut Value) {
        e["name"] = json!("Ember");
        for key in ["color", "glyph", "avatar_blob"] {
            e[key] = Value::Null;
        }
        e.as_object_mut().unwrap().remove("state");
    }
}

mod delivery;

fn seed_cards(w: &World) {
    use chorus_server::access;
    let c = &w.conn;
    access::scope::grant(c, &w.acct, &format!("space:{}", w.space)).unwrap();
    access::scope::grant(c, &w.bob, &format!("space:{}", w.space)).unwrap();
    for (n, kind, body) in [
        (710, "channel.create", json!({"space_id":w.space,"kind":"text","name":"general"})),
        (711, "message.send", json!({"channel_id":uid(710),"authors":[w.kit],"text":"hello","entities":[]})),
    ] {
        let mut op = mk_op(&w.s1, n, kind, 1, Some(&uid(n)), 0, body);
        op.scope = format!("space:{}", w.space);
        push(c, &w.s1, op, T, false);
    }
    let post = json!({"text":"garden","authors":[w.kit],"visibility":{"mode":"server"}});
    push(c, &w.s1, mk_op(&w.s1, 712, "post.create", 1, Some(&uid(712)), 0, post), T, false);
    c.execute(
        "UPDATE member SET display_name='Wren',color='#abcdef',avatar_blob='avatar',sigils=json_array('W') WHERE id=?1",
        [&w.kit],
    )
    .unwrap();
    c.execute("UPDATE member SET display_name='Ember' WHERE id=?1", [&w.kb]).unwrap();
    c.execute("UPDATE member SET visibility=?1 WHERE id=?2", params![json!({"mode":"private"}).to_string(), w.kc])
        .unwrap();
    c.execute("INSERT INTO reaction(target_type,target_id,emoji,member_id,added_hlc) VALUES ('post',?1,'A',?2,'1'),('post',?1,'B',?3,'1')",params![uid(712),w.kit,w.kc]).unwrap();
    c.execute("INSERT INTO post(id,account_id,occurred_at) VALUES (?1,?2,1)", params![uid(713), w.bob]).unwrap();
    c.execute(
        "INSERT INTO reaction(target_type,target_id,emoji,member_id,added_hlc) VALUES ('post',?1,'A',?2,'1')",
        params![uid(713), w.kit],
    )
    .unwrap();
}

fn seed_fronts(w: &World, reader: &str) {
    let c = &w.conn;
    let ceiling = json!({"fronts":[uid(81)],"share_history":true,"share_stats":true});
    c.execute("UPDATE follow SET ceiling=?1 WHERE follower_account_id=?2", params![ceiling.to_string(), reader])
        .unwrap();
    let entry = |id: &str, name: &str| json!({"t":"subject","subject_type":"member","subject_id":id,"level":"front","is_primary":true,"name":name,"color":"red","glyph":"W","avatar_blob":"avatar","state":{"tags":["quiet"]}});
    let mut entries = json!([entry(&w.kit,"Wren"),entry(&w.kit,"Group"),entry(&w.kit,"State"),{"t":"someone","level":"front","name":"Someone"}]);
    entries[1]["subject_type"] = json!("group");
    entries[2]["subject_type"] = json!("state");
    for id in [String::new(), uid(81)] {
        c.execute("INSERT OR REPLACE INTO follower_front_view(follower_account_id,target_account_id,front_id,entries,displayed_since,revealed_at) VALUES (?1,?2,?3,?4,123,456)",params![reader,w.acct,id,entries.to_string()]).unwrap();
    }
    let day = 86_400_000;
    let today = T - T.rem_euclid(day);
    for (i, (id, name)) in
        [(&w.kit, "Wren"), (&w.kb, "Ember"), (&w.kit, "Mixed"), (&w.kc, "Mixed")].into_iter().enumerate()
    {
        let at = today - (4 - i as i64) * day;
        c.execute("INSERT INTO follower_front_log(follower_account_id,target_account_id,revealed_at,displayed,entries) VALUES (?1,?2,?3,?4,?5)",params![reader,w.acct,at,json!({"at":at,"precision":"exact","part":null}).to_string(),json!([entry(id,name)]).to_string()]).unwrap();
    }
}

mod proof;
