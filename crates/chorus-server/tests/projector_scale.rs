//! One reorder must cost the same with a long reorder history behind it as with none (Astra's
//! MEDIUM finding on the order-independent projectors). The old live projector asked the log
//! whether an earlier op of the same kind/key already won:
//!
//! ```sql
//! SELECT EXISTS(SELECT 1 FROM op WHERE kind='highlight.reorder'
//!   AND json_extract(payload,'$.profile_member_id')=?1 AND json_extract(payload,'$.post_id')=?2
//!   AND seq<?3 AND hlc>=?4)
//! ```
//!
//! A new highest-clock reorder has no earlier winner, so that EXISTS had to examine every reorder
//! ever written (other accounts' too), under the single writer: quadratic over time. The winner's
//! clock and op id are now kept on the `highlight` row (migration 0028), so one reorder is one
//! primary-key read and one write. This test builds `HISTORY` reorders of the same highlight,
//! replays them through `project::rebuild`, and compares one more reorder with the same work on an
//! empty server - against one run of the old query on the same history.

use std::time::Instant;

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::time::{ClockSample, TimeSource};
use chorus_server::{db, ingest, oplog, project};
use rusqlite::Connection;
use serde_json::json;

const NOW: i64 = 1_790_000_000_000;
/// Reorders of one highlight standing in for years of use.
const HISTORY: usize = 200_000;

struct World {
    c: Connection,
    account: String,
    pm: String,
    post: String,
}

impl World {
    /// A server with one highlighted post. `history` reorders of it, oldest first, are in the log
    /// and in the projection (as if the server had run that long).
    fn new(history: usize) -> World {
        let mut c = db::open_memory().unwrap();
        db::migrate(&mut c).unwrap();
        let account = new_id(1, [1; 10]);
        c.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'person', 'kai', 0)", [&account])
            .unwrap();
        let scope = format!("account:{account}");
        chorus_server::access::scope::grant(&c, &account, &scope).unwrap();
        let pm = new_id(1, [2; 10]);
        let post = new_id(1, [3; 10]);
        // The post exists: a highlight naming one the server has not seen is held (round 7).
        ingest::server_op(
            &c,
            &account,
            "post.create",
            &scope,
            Some(&post),
            json!({"kind": "note", "authors": [pm], "text": "x", "entities": [], "visibility": {"mode": "private"}}),
            NOW,
        )
        .unwrap();
        ingest::server_op(
            &c,
            &account,
            "highlight.add",
            &scope,
            Some(&post),
            json!({"profile_member_id": pm, "post_id": post}),
            NOW,
        )
        .unwrap();
        if history > 0 {
            c.execute_batch("BEGIN").unwrap();
            for i in 0..history {
                let at = NOW + 1 + i as i64;
                let o = Op {
                    id: new_id(at as u64, [4; 10]),
                    kind: "highlight.reorder".into(),
                    v: 1,
                    scope: scope.clone(),
                    entity_id: Some(post.clone()),
                    hlc: Hlc::new(at as u64, 0, 1),
                    device_at: at,
                    tz_offset_min: 0,
                    mono: None,
                    boot_id: None,
                    time_source: TimeSource::Auto,
                    seen_seq: 0,
                    member_id: None,
                    payload: json!({"profile_member_id": pm, "post_id": post, "sort_key": format!("h{i}")}),
                    seq: None,
                    account_id: Some(account.clone()),
                    device_id: Some("phone".into()),
                    occurred_at: Some(at),
                    received_at: Some(at),
                    unit: Vec::new(),
                };
                oplog::insert(&c, &o, false, false).unwrap();
            }
            c.execute_batch("COMMIT").unwrap();
            project::rebuild(&mut c).unwrap();
        }
        World { c, account, pm, post }
    }

    /// One more reorder at a clock above everything already there; returns its sort key and the
    /// milliseconds the whole ingest took (validation, log write and projection).
    fn reorder(&self, n: usize) -> (String, f64) {
        let at = NOW + HISTORY as i64 + 10_000 + n as i64;
        let sort_key = format!("new{n}");
        let o = Op {
            id: new_id(at as u64, [9; 10]),
            kind: "highlight.reorder".into(),
            v: 1,
            scope: format!("account:{}", self.account),
            entity_id: Some(self.post.clone()),
            hlc: Hlc::new(at as u64, 0, 1),
            device_at: at,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload: json!({"profile_member_id": self.pm, "post_id": self.post, "sort_key": sort_key}),
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        };
        let s = ingest::Session {
            caps: Vec::new(),
            account_id: self.account.clone(),
            device_id: "phone".into(),
            sample: ClockSample { server_time: at, mono: None, boot_id: None, offset_ms: 0 },
        };
        let t = Instant::now();
        let (ack, new) = ingest::accept(&self.c, &s, o, at, false).unwrap();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        assert!(ack.error.is_none(), "{:?}", ack.error);
        let stored: String = self
            .c
            .query_row(
                "SELECT sort_key FROM highlight WHERE profile_member_id = ?1 AND post_id = ?2",
                [&self.pm, &self.post],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored, sort_key, "the reorder was projected (op {:?})", new.map(|a| a.op.id));
        (sort_key, ms)
    }

    /// What the projector used to run for every reorder: an EXISTS over the whole reorder history.
    /// The parameters are a new op with the highest clock there is (its seq would be the next one),
    /// so no earlier row wins and the scan runs to the end, as it did in production.
    fn old_query_min_ms(&self) -> f64 {
        let hlc = Hlc::new((NOW + HISTORY as i64 + 1) as u64, 0, 1).to_string();
        let seq: i64 = self.c.query_row("SELECT coalesce(max(seq), 0) + 1 FROM op", [], |r| r.get(0)).unwrap();
        let mut best = f64::MAX;
        for _ in 0..3 {
            let t = Instant::now();
            let found: i64 = self
                .c
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM op WHERE kind='highlight.reorder'
                       AND json_extract(payload,'$.profile_member_id')=?1
                       AND json_extract(payload,'$.post_id')=?2 AND seq<?3 AND hlc>=?4)",
                )
                .unwrap()
                .query_row(rusqlite::params![self.pm, self.post, seq, hlc], |r| r.get(0))
                .unwrap();
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(found, 0, "nothing earlier has a higher clock");
            best = best.min(ms);
        }
        best
    }
}

fn reorder_min_ms(world: &World, runs: usize) -> f64 {
    let mut best = f64::MAX;
    for n in 0..runs {
        let (_, ms) = world.reorder(n);
        best = best.min(ms);
    }
    best
}

#[test]
fn a_reorder_costs_its_own_work_not_the_reorder_history() {
    // A young server: what one reorder costs.
    let small = World::new(0);
    let small_ms = reorder_min_ms(&small, 7);

    // Years of reorders of the same highlight: the same work, and no more. The old query is timed
    // before the measured reorders so its parameters are the ones production used (a new highest
    // clock), and it sees the same history.
    let large = World::new(HISTORY);
    let old_ms = large.old_query_min_ms();
    let large_ms = reorder_min_ms(&large, 7);
    let bound = small_ms * 8.0 + 2.0;
    assert!(
        large_ms <= bound,
        "one reorder with {HISTORY} reorders of history took {large_ms:.3} ms, against \
         {small_ms:.3} ms with none (bound {bound:.3} ms): the projector is paying for the history"
    );
    assert!(
        large_ms * 8.0 <= old_ms + 8.0,
        "one reorder took {large_ms:.3} ms while the old EXISTS over the same history takes \
         {old_ms:.3} ms: the projector is still scanning the log"
    );
}
