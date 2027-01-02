use super::*;
use chorus_server::{access, api_data::Principal, api_journal, feeds, notifier, posts, search, space_fronts};

fn surfaces(w: &World, reader: &str) -> std::collections::BTreeMap<&'static str, String> {
    let c = &w.conn;
    let principal = Principal::owner(reader);
    let message = search::MessageQuery { q: "hello".into(), ..Default::default() };
    let reply = posts::one(c, reader, &uid(714)).unwrap().unwrap();
    let page = posts::list(c, reader, &posts::PostQuery::default()).unwrap();
    let context =
        |n, field: &str| page["items"].as_array().unwrap().iter().find(|v| v["id"] == uid(n)).unwrap()[field].clone();
    let search = posts::PostSearch { q: "garden".into(), ..Default::default() };
    [
        ("cards", json!(access::redact::message_author_cards(c, reader, &uid(711)).unwrap())),
        ("authors", access::redact::authors(c, reader, &w.space).unwrap()),
        ("post", posts::one(c, reader, &uid(712)).unwrap().unwrap()),
        ("parent", context(714, "parent")),
        ("quoted", context(715, "quoted")),
        ("list", page),
        ("search", posts::search(c, &principal, &search).unwrap()),
        ("activity", posts::activity(c, reader, None, 20).unwrap()),
        ("follower", json!(notifier::follower_view_at(c, reader, &w.acct, T).unwrap())),
        ("strip", space_fronts::list(c, reader, &w.space).unwrap()),
        ("message", search::message_by_id(c, &principal, &uid(711)).unwrap().unwrap()),
        ("messages", search::messages(c, &principal, &message).unwrap()),
        ("replies", json!(posts::replies(c, reader, &uid(712), 1).unwrap())),
        ("ancestors", json!(posts::ancestors(c, reader, &reply).unwrap())),
        ("quotes", json!(posts::quotes(c, reader, &uid(712)).unwrap())),
        ("feed", feeds::items(c, &principal, &uid(716), &Default::default()).unwrap().unwrap()),
        ("profile", api_journal::profile(c, &principal, reader).unwrap().unwrap()),
        ("timeline", api_journal::list_timeline(c, &principal, reader, &Default::default()).unwrap().unwrap()),
        ("inbox", notifier::list(c, reader, 20).unwrap()),
    ]
    .into_iter()
    .map(|(name, value)| (name, value.to_string()))
    .collect()
}

#[test]
fn every_read_matches_its_own_unshared_bytes() {
    let _on = share::enable_for_test();
    let w = ready("surface_matrix");
    let c = &w.conn;
    seed_cards(&w);
    // The outsider can actually read the same content, including whole-day history and stats.
    let outsider = uid(70);
    for reader in [&w.bob, &outsider] {
        seed_fronts(&w, reader);
    }
    c.execute(
        "INSERT INTO space_member(space_id,account_id,joined_hlc) VALUES (?1,?2,'1')",
        params![w.space, outsider],
    )
    .unwrap();
    access::scope::grant(c, &outsider, &format!("space:{}", w.space)).unwrap();
    c.execute("UPDATE space_sharing SET fronts=1", []).unwrap();
    c.execute(
        "INSERT OR REPLACE INTO space_front_view(space_id,account_id,entries)
        SELECT ?1,target_account_id,entries FROM follower_front_view WHERE follower_account_id=?2 AND front_id=''",
        params![w.space, w.bob],
    )
    .unwrap();
    c.execute("INSERT INTO bucket(id,account_id) VALUES (?1,?2)", params![uid(80), w.acct]).unwrap();
    c.execute(
        "INSERT INTO bucket_assignment(bucket_id,follower_account_id,added_hlc) VALUES (?1,?2,'1')",
        params![uid(80), w.bob],
    )
    .unwrap();
    for (n, reader, follow) in [(800, &w.bob, 4), (801, &outsider, 71)] {
        let q = json!({"target_account_id":w.acct,"follow_id":uid(follow),"view":[],"names":{},
          "diff_arrived":[],"diff_left":[],"occurred_at":T,"tz_offset_min":0,"notify":"default",
          "draws":{"delay":0,"extra":0,"late":0,"jitter":0},"state":"held","text":"Wren is fronting"});
        c.execute("INSERT INTO notification(id,recipient_account_id,kind,payload,created_at,due_at,delivered_at) VALUES(?1,?2,'switch',?3,?4,?4,?4)",params![uid(n),reader,q.to_string(),T]).unwrap();
    }
    for (n, key, value) in [(714, "reply_to", json!(uid(712))), (715, "quote", json!({"post_id":uid(712)}))] {
        let body = json!({"text":"garden","authors":[w.kit],"visibility":{"mode":"server"},(key):value});
        push(c, &w.s1, mk_op(&w.s1, n, "post.create", 1, Some(&uid(n)), 0, body), T, false);
    }
    let ast = chorus_core::feed::parse("garden").unwrap();
    c.execute(
        "INSERT INTO feed(id,account_id,query,query_ast,visibility) VALUES(?1,?2,'garden',?3,?4)",
        params![uid(716), w.acct, json!(ast).to_string(), json!({"mode":"server"}).to_string()],
    )
    .unwrap();
    // The journal reads only one's own lists and profiles. Each highlights Alice's post.
    for reader in [&w.acct, &outsider, &w.bob] {
        c.execute("INSERT INTO member(id,account_id,name,created_at) VALUES(?1,?1,'Reader',1)", [reader]).unwrap();
        c.execute(
            "INSERT INTO highlight(profile_member_id,post_id,added_hlc) VALUES(?1,?2,'1')",
            params![reader, uid(712)],
        )
        .unwrap();
        c.execute("INSERT INTO member_list(id,account_id) VALUES(?1,?1)", [reader]).unwrap();
        c.execute(
            "INSERT INTO member_list_item(list_id,member_id,added_hlc) VALUES(?1,?2,'1')",
            params![reader, w.kit],
        )
        .unwrap();
    }
    let all = || {
        // The owner's preview intentionally follows the reader, including at release.
        for (reader, id) in [(&w.bob, 4), (&outsider, 71)] {
            assert_eq!(
                notifier::view_of_follower(c, &w.acct, &uid(id)).unwrap().unwrap(),
                notifier::follower_view(c, reader, &w.acct).unwrap().unwrap()
            );
        }
        [&w.acct, &outsider, &w.bob].map(|reader| surfaces(&w, reader))
    };
    let plain = all();
    for reader in [1, 2] {
        for (route, value) in &plain[reader] {
            if reader == 1 && *route == "activity" {
                continue;
            }
            assert!(value.contains("Wren"), "{reader} {route}: {value}");
        }
    }
    let item = share::list(c, &w.acct, T).unwrap().items.remove(0);
    share::put(c, &w.acct, &uid(100), Some(&item.expect), &json!({"mode":"buckets","bucket_ids":[uid(80)]}), T)
        .unwrap();
    let due = group(&w).1;
    share::minute_pass(c, due - 1).unwrap();
    assert_eq!(all(), plain);
    share::minute_pass(c, due).unwrap();
    let released = all();
    assert_eq!(released[..2], plain[..2]);
    for (&route, value) in &released[2] {
        if route == "inbox" {
            assert_eq!(*value, plain[2][route]); // already delivered
        } else {
            assert_ne!(*value, plain[2][route], "{route}");
            assert!(value.contains("Ember"), "{route}: {value}");
        }
    }
    {
        let _off = share::disable_for_test();
        assert_eq!(all(), plain);
    }
    assert_eq!(all(), released);
    {
        let _off = share::disable_for_test();
        share::stop(c, &w.acct, &uid(100), due + 1).unwrap();
    }
    assert_eq!(all(), plain);
}

// Compare the queue by source time. Queue ids and draws are local to each
// database, so use fixed delay ranges and identify digest parents by time.
fn trace(w: &World) -> Vec<String> {
    w.conn
        .prepare(
            "SELECT json_array(n.created_at,n.due_at,n.delivered_at,n.cancelled_at,
        parent.created_at,json_extract(n.payload,'$.state'),json_extract(n.payload,'$.text'))
        FROM notification n LEFT JOIN notification parent ON parent.id=n.collapsed_into
        WHERE n.kind='switch' AND n.recipient_account_id=?1 ORDER BY n.created_at,n.rowid",
        )
        .unwrap()
        .query_map([&w.bob], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn recorded(w: &World, table: &str) -> Vec<Vec<rusqlite::types::Value>> {
    let mut stmt = w.conn.prepare(&format!("SELECT * FROM {table} ORDER BY 1,2,3")).unwrap();
    let columns = stmt.column_count();
    stmt.query_map([], |row| (0..columns).map(|i| row.get(i)).collect::<rusqlite::Result<Vec<_>>>())
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn random_switch_histories_only_change_at_reveal_release_or_restriction() {
    use crate::identity_held::switch_op;
    let _on = share::enable_for_test();
    const HOUR: i64 = 3_600_000;
    let day = T - T.rem_euclid(24 * HOUR) + 24 * HOUR;
    for (seed, capped) in [11_u64, 37, 93].into_iter().flat_map(|seed| [(seed, true), (seed, false)]) {
        let mut rng = seed;
        let mut next = || {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            rng >> 32
        };
        let plain = ready("plain_history");
        let shared = ready("shared_history");
        let twins = [&plain, &shared];
        for w in twins {
            let c = &w.conn;
            c.execute("UPDATE member SET display_name='Wren' WHERE id=?1", [&w.kit]).unwrap();
            c.execute("UPDATE member SET display_name='Ember' WHERE id=?1", [&w.kb]).unwrap();
            if capped {
                c.execute(
                    "UPDATE follow SET ceiling=?1,prefs=?2 WHERE follower_account_id=?3",
                    params![
                        json!({"delay":{"min_s":10,"max_s":10},"max_per_day":1}).to_string(),
                        json!({"quiet_hours":{"from":"23:00","to":"08:00"},"tz_offset_min":0}).to_string(),
                        w.bob
                    ],
                )
                .unwrap();
            }
            c.execute("UPDATE space_sharing SET fronts=1", []).unwrap();
        }
        let view = |w: &World| {
            json!([
                notifier::follower_view_at(&w.conn, &w.bob, &w.acct, day).unwrap(),
                space_fronts::list(&w.conn, &w.bob, &w.space).unwrap()
            ])
        };
        let compare = |events: &[(i64, bool)]| {
            for table in ["follower_front_view", "follower_front_log", "space_front_view"] {
                assert_eq!(recorded(&plain, table), recorded(&shared, table), "{table}, seed {seed}");
            }
            let a = trace(&plain);
            let b = trace(&shared);
            // Predict from the plain delivery. A real Ember is already Ember there.
            assert_eq!(a.len(), b.len());
            for (row, actual) in a.iter().zip(b) {
                let mut expected: Value = serde_json::from_str(row).unwrap();
                if let Some(at) = expected[2].as_i64()
                    && events.iter().rev().find(|(t, _)| *t <= at).is_some_and(|(_, on)| *on)
                    && let Some(text) = expected[6].as_str()
                {
                    expected[6] = json!(text.replace("Wren", "Ember"));
                }
                assert_eq!(expected.to_string(), actual, "seed {seed}, capped {capped}");
            }
        };
        let mut at = day + 7 * HOUR;
        let mut events = Vec::new();
        let mut active = false;
        for i in 0..18 {
            let mut before = view(&shared);
            if i == 0 || i == 12 {
                save(&shared, at);
                assert_eq!(view(&shared), before);
            }
            if i == 9 {
                share::stop(&shared.conn, &shared.acct, &uid(100), at).unwrap();
                events.push((at, false));
                active = false;
                before = view(&shared);
                assert_eq!(before, view(&plain));
            }
            compare(&events);
            // Force Wren while waiting, released and stopped, then the real Ember.
            let choice = match i {
                0 | 2 | 10 | 12 | 16 => 0,
                1 | 3 | 9 | 11 | 15 => 3,
                _ => next() % 4,
            };
            for w in twins {
                let id = [&w.kit, &w.rin, &w.kc, &w.kb][choice as usize];
                let n = ((at - T) / 1000 + 100) as u64;
                push(&w.conn, &w.s1, switch_op(&w.s1, n, id, at), at, false);
            }
            compare(&events);
            assert_eq!(view(&shared), before);
            for delta in [14_999, 15_000, 24_999, 25_000] {
                let previous = view(&shared);
                for w in twins {
                    w.deliver(at + delta);
                }
                compare(&events);
                let after = view(&shared);
                if delta != 15_000 {
                    assert_eq!(after[1], previous[1]);
                }
                if delta != 25_000 {
                    assert_eq!(after[0], previous[0]);
                }
                if !active {
                    assert_eq!(after, view(&plain));
                }
            }
            if i == 0 || i == 12 {
                let due = group(&shared).1;
                let waiting = view(&shared);
                share::minute_pass(&shared.conn, due - 1).unwrap();
                compare(&events);
                assert_eq!(view(&shared), waiting);
                share::minute_pass(&shared.conn, due).unwrap();
                events.push((due, true));
                compare(&events);
                active = true;
                assert_eq!(flags(&shared), Some((true, true)));
                if i == 0 {
                    assert!(waiting.to_string().contains("Wren"));
                    assert!(view(&shared).to_string().contains("Ember"));
                    if capped {
                        assert!(trace(&shared).join("").contains("held"));
                    }
                }
                at = due;
            }
            if i == 0 && capped {
                at = day + 8 * HOUR;
                for w in twins {
                    w.deliver(at);
                }
                compare(&events);
                assert!(trace(&shared).join("").contains("Ember"));
            }
            at += (30 + (next() % 300) as i64) * 1000;
        }
        if !capped {
            let deliveries =
                trace(&plain).into_iter().map(|row| serde_json::from_str::<Value>(&row).unwrap()).collect::<Vec<_>>();
            for (start, end) in
                [(day, events[0].0), (events[0].0, events[1].0), (events[1].0, events[2].0), (events[2].0, i64::MAX)]
            {
                assert!(
                    deliveries.iter().any(|row| row[2].as_i64().is_some_and(|t| (start..end).contains(&t))
                        && row[6].as_str().is_some_and(|t| t.contains("Wren"))),
                    "{deliveries:?}"
                );
            }
            assert!(
                deliveries.iter().any(|row| row[2].is_number() && row[6].as_str().is_some_and(|t| t.contains("Ember")))
            );
            continue;
        }
        assert!(trace(&shared).join("").contains("digest"));
        for w in twins {
            w.deliver(day + 21 * HOUR);
            let inbox = notifier::list(&w.conn, &w.bob, 100).unwrap();
            assert_eq!(inbox["items"].as_array().unwrap().len(), 2);
            let folded: i64 = w
                .conn
                .query_row(
                    "SELECT count(*) FROM notification WHERE recipient_account_id=?1 AND collapsed_into IS NOT NULL",
                    [&w.bob],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(folded > 1);
        }
        compare(&events);
    }
}

// Three more systems, each sharing a remap and writing as 33 different members.
fn seed_authors(w: &World) {
    let c = &w.conn;
    for base in [8000, 8100, 8200] {
        let owner = uid(base);
        let (session, _) = make_account(c, &owner, &format!("writer{base}"));
        c.execute("UPDATE account SET kind='system' WHERE id=?1", [&owner]).unwrap();
        c.execute(
            "INSERT INTO space_member(space_id,account_id,joined_hlc) VALUES (?1,?2,'1')",
            params![w.space, owner],
        )
        .unwrap();
        c.execute("INSERT INTO follow(id,follower_account_id,target_account_id,status,ceiling,prefs,created_at) VALUES(?1,?2,?3,'active','{}','{}',0)",params![owner,w.bob,owner]).unwrap();
        let scope = format!("space:{}", w.space);
        access::scope::grant(c, &owner, &scope).unwrap();
        let tx = c.unchecked_transaction().unwrap();
        for n in base + 1..=base + 34 {
            let name = if n == base + 34 { "Ember" } else { "Writer" };
            let body = json!({"name":name,"visibility":{"mode":"server"}});
            push(&tx, &session, mk_op(&session, n, "member.create", 1, Some(&uid(n)), 0, body), T, false);
        }
        tx.execute(
            "UPDATE member SET visibility=?1 WHERE account_id=?2",
            params![json!({"mode":"server"}).to_string(), owner],
        )
        .unwrap();
        let rid = uid(base + 35);
        push(
            &tx,
            &session,
            simple_remap(&session, base + 35, &rid, &uid(base + 1), &uid(base + 34), T - 1000),
            T,
            false,
        );
        for n in base + 1..=base + 33 {
            let body = json!({"channel_id":uid(710),"authors":[uid(n)],"text":"hello","entities":[]});
            let mut op = mk_op(&session, n + 35, "message.send", 1, Some(&uid(n + 35)), 0, body);
            op.scope = scope.clone();
            push(&tx, &session, op, T, false);
        }
        tx.commit().unwrap();
        let item = share::list(c, &owner, T).unwrap().items.remove(0);
        share::put(c, &owner, &rid, Some(&item.expect), &json!({"mode":"server"}), T).unwrap();
    }
    // Each share draws its own delay (5 to 20 minutes by default), so only their own latest deadline
    // releases all three.
    let due = c.query_row("SELECT max(due_at) FROM remap_share_reader", [], |r| r.get(0)).unwrap();
    share::minute_pass(c, due).unwrap();
    let waiting: i64 = c
        .query_row("SELECT count(*) FROM remap_share_reader WHERE released_at IS NULL", [], |r| r.get(0))
        .unwrap();
    assert_eq!(waiting, 0);
}

#[test]
fn remap_share_read_settle_and_ingest_budgets() {
    use std::time::{Duration, Instant};
    let _on = share::enable_for_test();
    let w = ready("share_cost");
    let c = &w.conn;
    seed_cards(&w);
    let tx = c.unchecked_transaction().unwrap();
    for n in 0..298 {
        let reader = uid(2000 + n);
        make_account(&tx, &reader, &format!("reader{n}"));
        tx.execute(
            "INSERT INTO follow(id,follower_account_id,target_account_id,status,ceiling,prefs,created_at)
            VALUES (?1,?2,?3,'active','{}','{}',0)",
            params![uid(3000 + n), reader, w.acct],
        )
        .unwrap();
    }
    for n in 1000..1100 {
        let body = json!({"text":"garden","authors":[w.kit,w.rin],"visibility":{"mode":"server"}});
        push(&tx, &w.s1, mk_op(&w.s1, n, "post.create", 1, Some(&uid(n)), 0, body), T, false);
    }
    tx.commit().unwrap();
    save(&w, T);
    let due = group(&w).1;
    assert_eq!(group(&w), (300, due, None));
    let start = Instant::now();
    share::minute_pass(c, due).unwrap();
    let settle = start.elapsed();
    assert_eq!(group(&w), (300, due, Some(due)));
    let start = Instant::now();
    share::minute_pass(c, due + 60_000).unwrap();
    let idle = start.elapsed();
    assert_eq!(group(&w), (300, due, Some(due)));
    let read_page = || {
        let start = Instant::now();
        let page = posts::list(c, &w.bob, &posts::PostQuery { limit: Some(100), ..Default::default() }).unwrap();
        (start.elapsed(), page)
    };
    let baseline = {
        let _off = share::disable_for_test();
        let (elapsed, page) = read_page();
        assert_eq!(page["items"][0]["author_cards"][0]["name"], "Wren");
        elapsed
    };
    let (posts, page) = read_page();
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 100);
    assert!(items.iter().all(|p| p["author_cards"][0]["name"] == "Ember" && p["author_cards"][1]["name"] == "Rin"));
    seed_authors(&w);
    let start = Instant::now();
    let cards = access::redact::authors(c, &w.bob, &w.space).unwrap();
    let authors = start.elapsed();
    let members = cards["members"].as_array().unwrap();
    assert_eq!(members.len(), 100);
    assert_eq!(members.iter().filter(|m| m["name"] == "Ember").count(), 4);
    let ops: Vec<_> = (5000..7000)
        .map(|n| {
            let mut op = mk_op(
                &w.s1,
                n,
                "read.mark",
                1,
                None,
                0,
                json!({"channel_id":uid(710),"message_id":uid(711),"message_at":T,"reader_member_id":""}),
            );
            op.scope = format!("space:{}", w.space);
            op
        })
        .collect();
    let start = Instant::now();
    for chunk in ops.chunks(100) {
        let tx = c.unchecked_transaction().unwrap();
        for op in chunk {
            push(&tx, &w.s1, op.clone(), op.device_at, false);
        }
        tx.commit().unwrap();
    }
    let rate = ops.len() as f64 / start.elapsed().as_secs_f64();
    println!(
        "share: 100 posts {posts:?} (off {baseline:?}), 100 authors {authors:?}, 300 readers {settle:?}, idle {idle:?}, read.mark {rate:.0} ops/s"
    );
    // SPEC §9 sets the ingestion floor. Use its first-screen allowance as
    // a local ceiling for each read. Settlement precedes pings on the same writer.
    assert!(posts <= Duration::from_millis(150));
    assert!(authors <= Duration::from_millis(150));
    assert!(posts.saturating_sub(baseline) <= Duration::from_millis(25));
    for pass in [settle, idle] {
        assert!(pass <= Duration::from_millis(250), "settlement blocked the notifier for {pass:?}");
    }
    assert!(rate >= 2000.);
}

// The throughput floor alone would miss a cheap extra query on every op.
#[test]
fn ordinary_ops_return_after_the_kind_check() {
    assert_eq!(include_str!("../../../src/ingest.rs").matches("remap::share").count(), 2);
    let source = include_str!("../../../src/remap/share.rs");
    let body = source.split_once("pub(crate) fn on_op(").unwrap().1.split_once('{').unwrap().1;
    let prefix = body.split_once('}').unwrap().0;
    assert_eq!(
        prefix.split_whitespace().collect::<String>(),
        r#"letkind=o.kind.as_str();if!matches!(kind,"member.archive"|"member.delete"|"remap.reverse"){returnOk(());"#
    );
}
