//! One notifier tick must cost what is due, not the notification history it sits on
//! (docs/NOTES.md, "Notifier cost and history size"). The seeded 2 M-op database spent 83.6 % of
//! its 6.2 h of seeding inside `notifier::process_due`, and the per-window drain grew from 6 s to
//! ~304 s: `sent_today`, run once for every switch reveal, counted a follower's switches with a
//! full scan of `notification`. The index in migration 0031 makes it an index seek; this test
//! proves the reveal still happens and that a history of 300 000 notifications costs the tick no
//! more than an empty one, measured against one full scan of the same history.

use std::time::Instant;

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::time::{ClockSample, TimeSource};
use chorus_server::{db, follows, ingest, notifier};
use rusqlite::Connection;
use serde_json::{Value, json};

const NOW: i64 = 1_790_000_000_000;
const SETTLE: i64 = 15_000;
const DELAY: i64 = 60_000;
/// Notifications standing in for a server that has been running: old, delivered, never scanned.
const HISTORY: usize = 300_000;

struct World {
    c: Connection,
    sys: String,
    friend: String,
    n: u8,
}

impl World {
    fn new() -> World {
        let mut c = db::open_memory().unwrap();
        db::migrate(&mut c).unwrap();
        let sys = new_id(1, [1; 10]);
        let friend = new_id(1, [2; 10]);
        c.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'system', 'stars', 0)", [&sys])
            .unwrap();
        c.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'person', 'alex', 0)", [&friend])
            .unwrap();
        for a in [&sys, &friend] {
            chorus_server::access::scope::grant(&c, a, &format!("account:{a}")).unwrap();
        }
        World { c, sys, friend, n: 0 }
    }

    fn push(&mut self, kind: &str, entity: &str, payload: Value, at: i64) -> Op {
        self.n += 1;
        let o = Op {
            id: new_id(at as u64, [self.n; 10]),
            kind: kind.into(),
            v: 1,
            scope: format!("account:{}", self.sys),
            entity_id: Some(entity.into()),
            hlc: Hlc::new(at as u64, u16::from(self.n), 1),
            device_at: at,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload,
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        };
        let s = ingest::Session {
            caps: Vec::new(),
            account_id: self.sys.clone(),
            device_id: "phone".into(),
            sample: ClockSample { server_time: at, mono: None, boot_id: None, offset_ms: 0 },
        };
        let (r, new) = ingest::accept(&self.c, &s, o, at, false).unwrap();
        assert!(r.error.is_none(), "{kind}: {:?}", r.error);
        new.unwrap().op
    }

    fn view(&self) -> Vec<String> {
        let v = notifier::follower_view(&self.c, &self.friend, &self.sys).unwrap().unwrap();
        v["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect()
    }
}

/// A followed account with one member fronting, its reveal queued, and `history` delivered switch
/// notifications from a month of use already in the table.
fn world(history: usize) -> (World, String) {
    let mut w = World::new();
    let kai = new_id(NOW as u64, [50; 10]);
    w.push("member.create", &kai, json!({"name": "Kai", "notify_policy": {"announce": "everyone"}}), NOW - 10_000);
    let (follow, _) = follows::request(&w.c, &w.friend, "@stars", NOW - 5_000).unwrap();
    w.push("follow.accept", &follow, json!({}), NOW - 4_000);
    let ceiling = json!({"delay": {"min_s": DELAY / 1000, "max_s": DELAY / 1000}, "time": {"mode": "exact"}, "levels": ["front"]});
    w.push("follow.set_ceiling", &follow, json!({"ceiling": ceiling}), NOW - 3_000);
    let entries = json!([{"subject_type": "member", "subject_id": kai, "level": "front"}]);
    w.push("front.switch", &new_id(NOW as u64, [80; 10]), json!({"entries": entries}), NOW);
    let id: String =
        w.c.query_row("SELECT id FROM notification WHERE kind = 'switch' ORDER BY created_at DESC LIMIT 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    if history > 0 {
        // delivered, and older than a day: the shape of history, not of work
        let payload = json!({"target_account_id": w.sys, "state": "delivered"}).to_string();
        w.c.execute_batch("BEGIN").unwrap();
        {
            let mut st = w
                .c
                .prepare("INSERT INTO notification (id, recipient_account_id, kind, payload, created_at, due_at, delivered_at) VALUES (?1, ?2, 'switch', ?3, ?4, ?4, ?4)")
                .unwrap();
            for i in 0..history {
                let at = NOW - 30 * 86_400_000 + i as i64;
                st.execute(rusqlite::params![format!("history{i:07}"), w.friend, payload, at]).unwrap();
            }
        }
        w.c.execute_batch("COMMIT").unwrap();
    }
    (w, id)
}

/// Make the queued reveal due again and time one whole tick (notifier, activity and space fronts).
fn tick_min_ms(w: &World, id: &str, runs: usize) -> f64 {
    let now = NOW + SETTLE + DELAY;
    let mut best = f64::MAX;
    for _ in 0..runs {
        w.c.execute(
            "UPDATE notification SET delivered_at = NULL, cancelled_at = NULL, due_at = ?1,
               payload = json_set(payload, '$.state', 'pending') WHERE id = ?2",
            rusqlite::params![now, id],
        )
        .unwrap();
        let t = Instant::now();
        let p = notifier::process_due(&w.c, now).unwrap();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(p.handled, 1, "one reveal was due");
        best = best.min(ms);
    }
    best
}

/// What `sent_today` used to do on every reveal: read the whole notification table.
fn full_scan_min_ms(w: &World, runs: usize) -> f64 {
    let mut best = f64::MAX;
    for _ in 0..runs {
        let t = Instant::now();
        let n: i64 = w
            .c
            .query_row("SELECT count(json_extract(payload, '$.target_account_id')) FROM notification", [], |r| r.get(0))
            .unwrap();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(n as usize, HISTORY + 1);
        best = best.min(ms);
    }
    best
}

#[test]
fn a_tick_with_one_reveal_costs_the_reveal_not_the_notification_history() {
    // No history: what one reveal costs on a young server.
    let (small, small_id) = world(0);
    let small_ms = tick_min_ms(&small, &small_id, 7);
    assert_eq!(small.view(), ["Kai"], "the reveal still happens");

    // A month of history: the same work, and no more.
    let (large, large_id) = world(HISTORY);
    let large_ms = tick_min_ms(&large, &large_id, 7);
    assert_eq!(large.view(), ["Kai"], "the reveal still happens with history");

    let scan_ms = full_scan_min_ms(&large, 5);
    let bound = small_ms * 8.0 + 2.0;
    assert!(
        large_ms <= bound,
        "one due switch with {HISTORY} notifications of history took {large_ms:.2} ms, against \
         {small_ms:.2} ms with none (bound {bound:.2} ms): the tick is paying for the history"
    );
    assert!(
        large_ms * 8.0 <= scan_ms + 8.0,
        "one due switch took {large_ms:.2} ms while one full scan of the same history takes \
         {scan_ms:.2} ms: the reveal is still scanning the history"
    );
}
