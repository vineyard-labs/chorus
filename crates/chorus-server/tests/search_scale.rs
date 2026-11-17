//! D9 item 2: message search must return exactly the page (rows and order) the pre-rewrite query
//! returned, for every viewer and every query form the route takes, and a common word must cost the
//! page rather than the history.
//!
//! `search::messages_reference` is the old shape (every match fetched, visibility-filtered and
//! sorted before the `LIMIT`); `search::messages` is the route's, which walks the newest messages
//! first through `message_time` and tests each candidate against the full-text index.

mod common;

use std::time::Instant;

use chorus_server::api_data::Principal;
use chorus_server::search::{self, MessageQuery};
use common::identity::World;
use serde_json::{Value, json};

fn q(text: &str) -> MessageQuery {
    MessageQuery {
        q: text.into(),
        current: false,
        channel_id: None,
        channel: None,
        author: None,
        before: None,
        after: None,
        has: None,
        tz: None,
        limit: Some(20),
        cursor: None,
    }
}

/// `lanterns` (system; Kai, June) owns a shared space with `robin` (Rob) in it, `fenn` follows it
/// and `sol` knows nobody. `common` occurs in every message, `needle` in one.
struct Scene {
    w: World,
    a: String,
    b: String,
    fenn: String,
    sol: String,
}

fn scene(history: usize) -> Scene {
    let mut w = World::new();
    let a = w.account("system", "lanterns");
    let b = w.account("person", "robin");
    let fenn = w.account("person", "fenn");
    let sol = w.account("person", "sol");
    let kai = w.member(&a, "Kai");
    let june = w.member(&a, "June");
    let rob = w.member(&b, "Rob");
    w.follow(&fenn, &a);
    let space = w.space(&a, "shared", "Garden");
    w.join(&a, &space, &b);
    let general = w.channel(&a, &space, "text", "general", json!({}));
    let side = w.channel(&a, &space, "text", "side", json!({}));
    w.say(&a, &space, &general, &[&kai], "a common word here");
    w.say(&a, &space, &general, &[&june], "another common word, needle");
    w.say(&a, &space, &side, &[&kai], "common words in a side channel");
    w.say(&b, &space, &general, &[&rob], "common from robin");
    w.say(&a, &space, &side, &[&june], "a phrase: common word");
    if history > 0 {
        // the rest of a long history, inserted directly: the search reads message, channel,
        // scope_access, message_fts and message_author only
        let c = &w.c;
        let account = a.clone();
        c.execute_batch("BEGIN").unwrap();
        {
            let mut m = c
                .prepare("INSERT INTO message (id, channel_id, account_id, occurred_at, received_at, text) VALUES (?1, ?2, ?3, ?4, ?4, ?5)")
                .unwrap();
            let mut au =
                c.prepare("INSERT INTO message_author (message_id, member_id, position) VALUES (?1, ?2, 0)").unwrap();
            for i in 0..history {
                let id = format!("hist-{i:07}");
                let at = 1_790_000_000_000i64 + i as i64;
                m.execute(rusqlite::params![id, general, account, at, "common word in the history"]).unwrap();
                au.execute(rusqlite::params![id, kai]).unwrap();
            }
            c.execute(
                "INSERT INTO message_fts(rowid, text, cw) SELECT rowid, text, coalesce(cw, '') FROM message WHERE id LIKE 'hist-%'",
                [],
            )
            .unwrap();
        }
        c.execute_batch("COMMIT").unwrap();
    }
    Scene { w, a, b, fenn, sol }
}

/// Every viewer, every query form, and the second and third pages through the cursor.
fn assert_same_pages(s: &Scene) {
    let queries = [
        "common",
        "needle",
        "zzzznomatch",
        "\"common word\"",
        "from:Kai",
        "in:general",
        "common in:general",
        "has:image",
        "common from:Kai",
    ];
    for viewer in [&s.a, &s.b, &s.fenn, &s.sol] {
        let p = Principal::owner(viewer);
        for text in queries {
            let mut page = q(text);
            let mut seen = 0;
            for _ in 0..3 {
                let old = match search::messages_reference(&s.w.c, &p, &page) {
                    Ok(v) => v,
                    Err(e) => panic!("{text:?} old: {e:?}"),
                };
                let new = match search::messages(&s.w.c, &p, &page) {
                    Ok(v) => v,
                    Err(e) => panic!("{text:?} new: {e:?}"),
                };
                assert_eq!(old, new, "{text:?} for {viewer}");
                check_order(&new);
                let next = new["next_cursor"].as_str().map(str::to_string);
                seen += 1;
                let Some(cursor) = next else { break };
                page = MessageQuery { cursor: Some(cursor), ..q(text) };
            }
            assert!(seen >= 1);
        }
    }
    let _ = (&s.fenn, &s.sol);
}

/// `occurred_at DESC, id DESC`, the order both shapes return (the score is the constant 0.0).
fn check_order(page: &Value) {
    let items = page["items"].as_array().unwrap();
    for pair in items.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        let (at_a, at_b) = (a["occurred_at"].as_i64().unwrap(), b["occurred_at"].as_i64().unwrap());
        assert!(at_a > at_b || (at_a == at_b && a["id"].as_str().unwrap() > b["id"].as_str().unwrap()));
    }
}

#[test]
fn the_rewritten_search_returns_exactly_the_old_pages() {
    assert_same_pages(&scene(0));
    // more matches than the walk's estimate threshold, so the walk is the shape under test
    assert_same_pages(&scene(5_000));
}

/// A common word must cost the page: the same first page at 5 000 and at 100 000 messages of
/// history, with the old whole-match query as the calibration.
#[test]
fn a_common_word_costs_the_page_not_the_history() {
    let page_ms = |s: &Scene, runs: usize| -> (f64, f64) {
        let p = Principal::owner(&s.b);
        let query = MessageQuery { limit: Some(5), ..q("common") };
        let mut new_best = f64::MAX;
        let mut old_best = f64::MAX;
        for _ in 0..runs {
            let t = Instant::now();
            let page = search::messages(&s.w.c, &p, &query).unwrap();
            new_best = new_best.min(t.elapsed().as_secs_f64() * 1000.0);
            assert!(!page["items"].as_array().unwrap().is_empty());
            let t = Instant::now();
            search::messages_reference(&s.w.c, &p, &query).unwrap();
            old_best = old_best.min(t.elapsed().as_secs_f64() * 1000.0);
        }
        (new_best, old_best)
    };
    let small = scene(5_000);
    let large = scene(100_000);
    let (small_new, small_old) = page_ms(&small, 3);
    let (large_new, large_old) = page_ms(&large, 3);
    let bound = small_new * 4.0 + 5.0;
    assert!(
        large_new <= bound,
        "a common word at 100 000 messages of history took {large_new:.2} ms, against {small_new:.2} ms at 5 000 \
         (bound {bound:.2} ms): the search is paying for the history"
    );
    assert!(
        large_old >= small_old + 20.0,
        "the old whole-match query must grow with the history for this comparison to mean anything: \
         {small_old:.2} ms at 5 000 messages, {large_old:.2} ms at 100 000"
    );
    assert!(
        large_new * 2.0 <= large_old,
        "the walk took {large_new:.2} ms while the old whole-match query takes {large_old:.2} ms on the same history"
    );
}
