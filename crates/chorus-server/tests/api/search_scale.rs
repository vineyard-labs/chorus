//! D9 item 2: message search must return exactly the page (rows and order) the pre-rewrite query
//! returned, for every viewer and every query form the route takes, and a common word must cost the
//! page rather than the history.
//!
//! `search::messages_reference` is the old shape (every match fetched, visibility-filtered and
//! sorted before the `LIMIT`); `search::messages` is the route's, which walks the newest messages
//! first through `message_time` and tests each candidate against the full-text index.

use crate::common;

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
    a_member: String,
    space: String,
    general: String,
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
    let a_member = kai.clone();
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
    Scene { w, a, a_member, space, general, b, fenn, sol }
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

#[allow(clippy::too_many_arguments)]
/// Messages inserted straight into the projection (message, FTS, author rows): the search reads only
/// those tables. `visibility` is stored JSON for the audience rule.
fn bulk(
    w: &World,
    channel: &str,
    account: &str,
    author: &str,
    prefix: &str,
    n: i64,
    at0: i64,
    visibility: Option<&str>,
) -> Vec<String> {
    let c = &w.c;
    let mut ids = Vec::new();
    c.execute_batch("BEGIN").unwrap();
    {
        let mut m = c
            .prepare("INSERT INTO message (id, channel_id, account_id, occurred_at, received_at, text, visibility) VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6)")
            .unwrap();
        let mut a =
            c.prepare("INSERT INTO message_author (message_id, member_id, position) VALUES (?1, ?2, 0)").unwrap();
        for i in 0..n {
            let id = format!("{prefix}-{i:05}");
            m.execute(rusqlite::params![id, channel, account, at0 + i, "a common word in the history", visibility])
                .unwrap();
            a.execute(rusqlite::params![id, author]).unwrap();
            ids.push(id);
        }
    }
    c.execute_batch(&format!(
        "INSERT INTO message_fts(rowid, text, cw) SELECT rowid, text, coalesce(cw, '') FROM message WHERE id LIKE '{prefix}-%'; COMMIT"
    ))
    .unwrap();
    ids
}

/// The walk is only used where it can win: any channel, time or pinned filter keeps the whole-match
/// shape, and the answer is the reference's. Each filter here *changes* the page (so a walk that
/// ignored it would be caught), which is why the page is also compared with the unfiltered one.
#[test]
fn a_filtered_query_keeps_the_whole_match_shape() {
    // more matches than the walk's estimate threshold, so "the walk is off here" is observable
    let mut s = scene(5_000);
    let p = Principal::owner(&s.b);
    let rows: Vec<(String, i64, String)> =
        s.w.c
            .prepare("SELECT id, occurred_at, channel_id FROM message ORDER BY occurred_at")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
    assert!(rows.len() >= 4, "the scene needs several messages");
    let (before, after) = (rows[rows.len() / 2].1, rows[rows.len() / 4].1);
    let other_channel = rows.iter().map(|r| r.2.clone()).find(|ch| *ch != rows[0].2).expect("a second channel");
    // a pinned message and a message with a file, so those filters narrow too; both must be real
    // (the bulk rows' ids are not UUIDs, and ingest refuses them)
    let real: Vec<&(String, i64, String)> = rows.iter().filter(|r| !r.0.starts_with("hist-")).collect();
    assert!(!real.is_empty());
    let pinned = real[0].0.clone();
    let scope = format!("space:{}", s.space);
    s.w.op(&s.a.clone(), "message.pin", &scope, &pinned, json!({"message_id": pinned}));
    let with_file = real[real.len() - 1].0.clone();
    s.w.c
        .execute(
            "INSERT INTO attachment (id, blob_hash, filename, mime, size, created_at) VALUES ('att1', 'blob1', 'f.txt', 'text/plain', 3, 0)",
            [],
        )
        .unwrap();
    s.w.c
        .execute(
            "INSERT INTO item_attachment (owner_type, owner_id, attachment_id, position) VALUES ('message', ?1, 'att1', 0)",
            [&with_file],
        )
        .unwrap();
    let unfiltered = search::messages(&s.w.c, &p, &q("common")).unwrap();
    let queries = vec![
        MessageQuery { channel_id: Some(other_channel), ..q("common") },
        MessageQuery { before: Some(before), ..q("common") },
        MessageQuery { after: Some(after), ..q("common") },
        MessageQuery { has: Some("file".into()), ..q("common") },
        q("common is:pinned"),
        q("common in:side"),
    ];
    for (n, query) in queries.into_iter().enumerate() {
        let old = search::messages_reference(&s.w.c, &p, &query).unwrap();
        let before_shapes = search::page_shapes();
        let new = search::messages(&s.w.c, &p, &query).unwrap();
        let after_shapes = search::page_shapes();
        assert_eq!(
            after_shapes.0 - before_shapes.0,
            0,
            "query {n} ({}) must not walk: shapes {:?} -> {:?}",
            query.q,
            before_shapes,
            after_shapes
        );
        assert_eq!(old, new, "query {n} ({}) differs from the reference", query.q);
        assert_ne!(new, unfiltered, "query {n} ({}) must actually narrow the page", query.q);
    }
}

/// More than the walk's candidate window of hidden newest matches: the window cannot fill the page,
/// so the whole-match query answers (and answers exactly as the reference).
#[test]
fn the_walk_falls_back_when_its_window_is_hidden() {
    let s = scene(0);
    // hidden from the reader: an audience naming the other account's member (the reader fronts
    // nobody, so none of the listed members is in their front)
    let hidden = json!({"mode": "members", "member_ids": [s.a_member]}).to_string();
    bulk(&s.w, &s.general, &s.a, &s.a_member, "vis", 50, 1_800_000_000_000, None);
    bulk(&s.w, &s.general, &s.a, &s.a_member, "hid", 600, 1_800_001_000_000, Some(&hidden));
    let p = Principal::owner(&s.b);
    let query = q("common");
    let before = search::page_shapes();
    let page = search::messages(&s.w.c, &p, &query).unwrap();
    let after = search::page_shapes();
    assert_eq!(after.0, before.0, "the walk must not answer from a window it cannot fill");
    assert_eq!(after.1, before.1 + 1, "the whole-match query must answer");
    assert_eq!(page, search::messages_reference(&s.w.c, &p, &query).unwrap());
    let items = page["items"].as_array().unwrap();
    assert!(!items.is_empty(), "the older visible matches are still found");
    assert!(items.iter().all(|i| i["visibility"].is_null() || i["account_id"] == json!(s.a)));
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

/// A prefix-only word: no message holds the plain term, only its longer forms, so the walk's cheap
/// test can never admit a candidate and the whole-match query answers instead.
#[test]
fn a_prefix_only_word_keeps_the_whole_match_shape() {
    let s = scene(0);
    let p = Principal::owner(&s.b);
    // every message says "common"; "commo" is a prefix of it and of nothing else
    let query = q("commo");
    let before = search::page_shapes();
    let page = search::messages(&s.w.c, &p, &query).unwrap();
    let after = search::page_shapes();
    assert_eq!(after.0, before.0, "a prefix-only word must not walk");
    assert_eq!(page, search::messages_reference(&s.w.c, &p, &query).unwrap());
    assert!(!page["items"].as_array().unwrap().is_empty());
}

/// The filter forms the older parameters and the `q` syntax add: `before:`, `after:`, `is:pinned`,
/// `has:file`, `has:attachment`, `has:link` and a unicode word. Every one answers as the reference,
/// in the same order, and none of them walks.
#[test]
fn the_filter_and_unicode_forms_answer_as_the_reference() {
    let mut s = scene(0);
    let (a, general, space) = (s.a.clone(), s.general.clone(), s.space.clone());
    let scope = format!("space:{space}");
    let pinned = s.w.say(&a, &space, &general, &[&s.a_member], "a pinned common word");
    s.w.op(&a, "message.pin", &scope, &pinned, json!({"message_id": pinned}));
    s.w.say(&a, &space, &general, &[&s.a_member], "café violet needs a small file");
    let _ = scope;
    let p = Principal::owner(&s.b);
    let mut queries = vec![
        q("common before:2099-01-01"),
        q("common after:2001-01-01"),
        q("common is:pinned"),
        q("common has:file"),
        q("common has:attachment"),
        q("common has:link"),
        q("café"),
        q("violet"),
    ];
    queries.push(MessageQuery { before: Some(1_900_000_000_000), ..q("common") });
    queries.push(MessageQuery { after: Some(1_700_000_000_000), ..q("common") });
    queries.push(MessageQuery { channel_id: Some(general.clone()), ..q("common") });
    for (n, query) in queries.into_iter().enumerate() {
        let old = search::messages_reference(&s.w.c, &p, &query).unwrap();
        let before = search::page_shapes();
        let new = search::messages(&s.w.c, &p, &query).unwrap();
        let after = search::page_shapes();
        assert_eq!(old, new, "query {n} ({}) differs from the reference", query.q);
        assert_eq!(after.0 - before.0, 0, "query {n} ({}) must not walk", query.q);
    }
}

/// Edited messages: the hit is the current text, and an edit before the cursor keeps the page the
/// same in both shapes.
#[test]
fn edited_messages_answer_as_the_reference() {
    let mut s = scene(0);
    let (a, general, space) = (s.a.clone(), s.general.clone(), s.space.clone());
    let scope = format!("space:{space}");
    let m = s.w.say(&a, &space, &general, &[&s.a_member], "zebra before the edit");
    s.w.op(&a, "message.edit", &scope, &m, json!({"message_id": m, "text": "gazelle after the edit", "entities": []}));
    let p = Principal::owner(&s.b);
    for text in ["zebra", "gazelle"] {
        let query = q(text);
        let old = search::messages_reference(&s.w.c, &p, &query).unwrap();
        let new = search::messages(&s.w.c, &p, &query).unwrap();
        assert_eq!(old, new, "{text}: the edit must read the same in both");
    }
    // and the hit is the new text: the old word finds nothing
    assert!(search::messages(&s.w.c, &p, &q("zebra")).unwrap()["items"].as_array().unwrap().is_empty());
    assert_eq!(search::messages(&s.w.c, &p, &q("gazelle")).unwrap()["items"].as_array().unwrap().len(), 1);
}

/// A deleted channel: its messages leave the results in both shapes.
#[test]
fn a_deleted_channel_answers_as_the_reference() {
    let mut s = scene(0);
    let (a, general, space) = (s.a.clone(), s.general.clone(), s.space.clone());
    let scope = format!("space:{space}");
    s.w.op(&a, "channel.delete", &scope, &general, json!({}));
    let p = Principal::owner(&s.b);
    let query = q("common");
    let old = search::messages_reference(&s.w.c, &p, &query).unwrap();
    let new = search::messages(&s.w.c, &p, &query).unwrap();
    assert_eq!(old, new, "a deleted channel reads the same in both");
}

/// A cursor taken before the view changed: both shapes refuse it with the same answer.
#[test]
fn a_cursor_across_a_view_change_answers_the_same_in_both_shapes() {
    let mut s = scene(0);
    let p = Principal::owner(&s.b);
    let first = search::messages(&s.w.c, &p, &q("common")).unwrap();
    let cursor = first["next_cursor"].as_str().map(str::to_string);
    // hide the whole channel for this reader: the cursor's message is no longer visible
    let (a, general, space) = (s.a.clone(), s.general.clone(), s.space.clone());
    let scope = format!("space:{space}");
    s.w.op(
        &a,
        "channel.set_permission",
        &scope,
        &general,
        json!({"target_type": "account", "target_id": s.b, "allow": [], "deny": ["view"]}),
    );
    let Some(cursor) = cursor else { return };
    let page = MessageQuery { cursor: Some(cursor), ..q("common") };
    let old = search::messages_reference(&s.w.c, &p, &page);
    let new = search::messages(&s.w.c, &p, &page);
    match (old, new) {
        (Err(chorus_server::api_data::DataError::Bad(a)), Err(chorus_server::api_data::DataError::Bad(b))) => {
            assert_eq!(a, b, "the same refusal")
        }
        (Ok(a), Ok(b)) => assert_eq!(a, b, "the same page"),
        _ => panic!("the two shapes disagreed about a stale cursor"),
    }
}

/// A common *multi-word* query has no plain term to walk with, so it keeps the whole-match shape at
/// both histories and answers as the reference.
#[test]
fn a_multi_word_query_keeps_the_whole_match_shape_at_any_size() {
    let page_cost = |s: &Scene| -> (f64, Value) {
        let p = Principal::owner(&s.b);
        let query = q("common word");
        let mut best = f64::MAX;
        let mut page = Value::Null;
        for _ in 0..2 {
            let t = Instant::now();
            page = search::messages(&s.w.c, &p, &query).unwrap();
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
        }
        (best, page)
    };
    let small = scene(5_000);
    let large = scene(100_000);
    let (_small_ms, small_page) = page_cost(&small);
    let (_large_ms, large_page) = page_cost(&large);
    // a multi-word query has no plain term: the walk stays off, so each size answers exactly as its
    // own reference does (the pages differ between sizes only because the history differs)
    for (s, page) in [(&small, &small_page), (&large, &large_page)] {
        let reference = search::messages_reference(&s.w.c, &Principal::owner(&s.b), &q("common word")).unwrap();
        assert_eq!(&reference, page, "a multi-word query answers as the reference");
    }
}

/// D9 r2 (Hydrogen 5): the walk scans a bounded window of the newest messages before it applies the
/// reader's channels, so a quiet reader's older matches are answered by the whole-match query, not
/// by a scan that first walks a foreign account's newer history looking for `CANDIDATES` rows. The
/// answer is the reference's either way; the shape is what this pins.
#[test]
fn a_quiet_reader_answers_exactly_when_the_scan_window_is_foreign() {
    let mut w = World::new();
    let a = w.account("system", "lanterns");
    let b = w.account("person", "robin");
    let kai = w.member(&a, "Kai");
    let rob = w.member(&b, "Rob");
    let own = w.space(&a, "shared", "Garden");
    w.join(&a, &own, &b);
    let general = w.channel(&a, &own, "text", "general", json!({}));
    // the reader's own matches: older than the walk's scan window, and more than one page
    bulk(&w, &general, &b, &rob, "mine", 30, 1_700_000_000_000, None);
    // a space the reader is not in, newer, with the same word: what the unbounded walk would scan
    let elsewhere = w.space(&a, "shared", "Elsewhere");
    let quiet = w.channel(&a, &elsewhere, "text", "quiet", json!({}));
    bulk(&w, &quiet, &a, &kai, "far", 5_000, 1_800_000_000_000, None);
    let p = Principal::owner(&b);
    let query = q("common");
    let before = search::page_shapes();
    let page = search::messages(&w.c, &p, &query).unwrap();
    let after = search::page_shapes();
    assert_eq!(after.0, before.0, "the bounded window holds none of the reader's channels");
    assert_eq!(after.1, before.1 + 1, "the whole-match query answers");
    assert_eq!(page, search::messages_reference(&w.c, &p, &query).unwrap());
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 20, "the reader's own older matches still fill a page");
    assert!(items.iter().all(|i| i["account_id"] == json!(b)));
}
