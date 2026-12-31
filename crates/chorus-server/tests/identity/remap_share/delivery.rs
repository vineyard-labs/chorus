use super::*;
use chorus_server::notifier;

fn setup() -> World {
    let w = ready("delivery");
    w.conn
        .execute("UPDATE member SET display_name='Wren',color='#abcdef',avatar_blob='avatar' WHERE id=?1", [&w.kit])
        .unwrap();
    w.conn.execute("UPDATE member SET display_name='Ember' WHERE id=?1", [&w.kb]).unwrap();
    w
}

const AT: i64 = T + 3_600_000;

fn switches(mode: &str, state: &str, count: u64) -> String {
    let _on = share::enable_for_test();
    let w = setup();
    let c = &w.conn;
    let view = json!([{"t":"subject","subject_type":"member","subject_id":w.kit,"level":"front","is_primary":true}]);
    let q = json!({"target_account_id":w.acct,"follow_id":uid(4),"view":view,"names":{(w.kit.clone()):["Wren",null,null]},
        "diff_arrived":view,"diff_left":[],"occurred_at":T,"tz_offset_min":0,"notify":"default",
        "draws":{"delay":0,"extra":0,"late":0,"jitter":0},"state":state,"text":"Wren is fronting"});
    for i in 0..count {
        c.execute("INSERT INTO notification(id,recipient_account_id,kind,payload,created_at,due_at) VALUES(?1,?2,'switch',?3,?4,?5)",params![uid(800+i),w.bob,q.to_string(),T,AT]).unwrap();
    }
    release(&w, mode);
    let _off = (mode == "off").then(share::disable_for_test);
    notifier::process_due(c, AT - 1).unwrap();
    assert_eq!(notifier::list(c, &w.bob, 10).unwrap()["items"], json!([]));
    notifier::process_due(c, AT).unwrap();
    let inbox = notifier::list(c, &w.bob, 10).unwrap();
    let name = if mode == "shared" { "Ember" } else { "Wren" };
    assert_eq!(inbox.to_string().matches(name).count(), count as usize, "{inbox}");
    if mode == "shared" {
        share::stop(c, &w.acct, &uid(100), AT + 1).unwrap();
        assert_eq!(notifier::list(c, &w.bob, 10).unwrap(), inbox);
    }
    // Compare every stored byte except the delivered text. In particular a digest's
    // collapsed rows and the summary's recorded names must never be rewritten.
    let mut st = c
        .prepare(
            "SELECT id, due_at, delivered_at, cancelled_at, collapsed_into, payload
         FROM notification WHERE kind='switch' ORDER BY id",
        )
        .unwrap();
    let mut rows = st.query([]).unwrap();
    let mut result = Vec::new();
    while let Some(row) = rows.next().unwrap() {
        let payload: String = row.get(5).unwrap();
        let stored: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(stored["names"], q["names"]);
        assert_eq!(stored["view"], view);
        let delivered: Option<i64> = row.get(2).unwrap();
        let normalized = if delivered.is_some() {
            assert_eq!(delivered, Some(AT));
            payload.replace("Ember", "Wren")
        } else {
            payload
        };
        result.push((
            row.get::<_, String>(0).unwrap(),
            row.get::<_, i64>(1).unwrap(),
            delivered,
            row.get::<_, Option<i64>>(3).unwrap(),
            row.get::<_, Option<String>>(4).unwrap(),
            normalized,
        ));
    }
    serde_json::to_string(&result).unwrap()
}

fn release(w: &World, mode: &str) {
    if mode != "none" {
        save(w, T);
        let due = group(w).1;
        assert!(due < AT);
        share::minute_pass(&w.conn, due).unwrap();
        if mode == "stop" {
            share::stop(&w.conn, &w.acct, &uid(100), AT - 1).unwrap();
        }
    }
}

#[test]
fn twin_switch_histories_differ_only_in_delivered_names() {
    for (state, n) in [("pending", 1), ("held", 1), ("digest", 1), ("digest", 2)] {
        let plain = switches("none", state, n);
        for mode in ["shared", "stop", "off"] {
            assert_eq!(switches(mode, state, n), plain);
        }
    }
}

#[test]
fn delayed_post_and_reply_use_released_names_but_keep_the_subscribed_member() {
    use chorus_server::activity;
    let _on = share::enable_for_test();
    for mode in ["shared", "stop", "off", "none"] {
        let w = setup();
        let c = &w.conn;
        c.execute("INSERT INTO post_alert(subscriber_account_id,member_id,owner_account_id,status,created_at) VALUES(?1,?2,?3,'active',0)",params![w.bob,w.rin,w.acct]).unwrap();
        c.execute(
            "INSERT INTO post(id,account_id,occurred_at,visibility) VALUES(?1,?2,1,?3)",
            params![uid(710), w.bob, json!({"mode":"server"}).to_string()],
        )
        .unwrap();
        for n in [711, 712] {
            let mut body = json!({"text":"garden","authors":[w.kit],"visibility":{"mode":"server"},"alerts":"delayed"});
            if n == 711 {
                body["authors"] = json!([w.kit, w.rin]);
            } else {
                body["reply_to"] = json!(uid(710));
            }
            push(c, &w.s1, mk_op(&w.s1, n, "post.create", 1, Some(&uid(n)), 0, body), T, false);
        }
        assert_eq!(
            c.execute(
                "UPDATE notification SET due_at=?1 WHERE kind IN ('post','post_reply') AND due_at>?2",
                params![AT, T]
            )
            .unwrap(),
            2
        );
        let read = || {
            c.prepare("SELECT payload FROM notification WHERE kind IN ('post','post_reply') ORDER BY kind")
                .unwrap()
                .query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        };
        let queued = read();
        c.execute("UPDATE member SET color='blue', avatar_blob='later' WHERE id=?1", [&w.rin]).unwrap();
        release(&w, mode);
        let _off = (mode == "off").then(share::disable_for_test);
        activity::process_due(c, AT - 1).unwrap();
        assert_eq!(read(), queued);
        activity::process_due(c, AT).unwrap();
        let delivered = read();
        assert_eq!(notifier::list(c, &w.bob, 10).unwrap()["items"].as_array().unwrap().len(), 2);
        if mode != "shared" {
            assert_eq!(delivered, queued);
        }
        for (i, suffix) in [" & Rin posted", " replied to your post"].iter().enumerate() {
            let mut expected: Value = serde_json::from_str(&queued[i]).unwrap();
            assert_eq!(expected["title"], format!("Wren{suffix}"));
            assert_eq!(expected["member_id"], if i == 0 { w.rin.as_str() } else { w.kit.as_str() });
            if mode == "shared" {
                expected["title"] = json!(format!("Ember{suffix}"));
                if i == 0 {
                    expected["sender"]["name"] = json!("Ember & Rin");
                } else {
                    expected["sender"] = json!({"name":"Ember"});
                }
            }
            assert_eq!(serde_json::from_str::<Value>(&delivered[i]).unwrap(), expected);
        }
    }
}

#[test]
fn chat_mention_respects_names_off_and_uses_a_bare_initial() {
    use chorus_server::{access, activity};
    let _on = share::enable_for_test();
    for mode in ["shared", "hidden", "off", "stop"] {
        let w = setup();
        let c = &w.conn;
        let scope = format!("space:{}", w.space);
        for account in [&w.acct, &w.bob] {
            access::scope::grant(c, account, &scope).unwrap();
        }
        let bob = session(w.bob.clone(), "dev1-bob".into());
        push(c, &bob, mk_op(&bob, 709, "member.create", 1, Some(&uid(709)), 0, json!({"name":"June"})), T, false);
        for (n, kind, body) in [
            (710, "channel.create", json!({"space_id":w.space,"kind":"text","name":"general"})),
            (
                711,
                "message.send",
                json!({"channel_id":uid(710),"authors":[w.kit],"text":"@June hi","entities":[{"type":"mention","offset":0,"length":5,"target_type":"member","target_id":uid(709)}]}),
            ),
        ] {
            let mut op = mk_op(&w.s1, n, kind, 1, Some(&uid(n)), 0, body);
            op.scope = scope.clone();
            push(c, &w.s1, op, T, false);
        }
        let read = || {
            c.query_row(
                "SELECT payload FROM notification WHERE kind='mention' AND recipient_account_id=?1",
                [&w.bob],
                |r| r.get::<_, String>(0),
            )
            .unwrap()
        };
        let queued = read();
        assert!(queued.contains("Wren"));
        release(&w, mode);
        if mode == "hidden" {
            c.execute("UPDATE space_sharing SET member_names=0", []).unwrap();
        }
        let _off = (mode == "off").then(share::disable_for_test);
        activity::process_due(c, AT).unwrap();
        let inbox = notifier::list(c, &w.bob, 10).unwrap();
        let item = &inbox["items"][0];
        match mode {
            "shared" => {
                assert_eq!(item["sender"], json!({"name":"Ember","glyph":"E"}));
                assert!(item["title"].as_str().unwrap().starts_with("Ember"));
            }
            "hidden" => assert_eq!(item["sender"]["name"], "@alice"),
            _ => {
                assert_eq!(item["sender"]["name"], "Wren");
                assert_eq!(read(), queued);
            }
        }
    }
}
