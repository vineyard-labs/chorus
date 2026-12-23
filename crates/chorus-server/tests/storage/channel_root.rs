//! The recorded root (`channel.root_channel_id` + `depth`, migration 0041, `docs/ACCESS.md` §4.6):
//! derived from structural ids only, equal to `access::chain::walk` for every channel after every
//! op in any arrival order, rebuild-equal (purged parents included, D-463), refilled by a replayed
//! migration, and reached through its indexes.

use crate::common;

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::time::TimeSource;
use chorus_server::access::chain::{self, WalkOutcome};
use chorus_server::{db, oplog, project};
use common::Rng;
use rusqlite::Connection;
use serde_json::{Value, json};

const T0: i64 = 1_790_000_000_000;

fn id(n: u8) -> String {
    new_id(1, [n; 10])
}

fn op(n: usize, kind: &str, scope: &str, entity: &str, payload: Value) -> Op {
    let at = T0 + n as i64 * 1000;
    let mut r = [7u8; 10];
    r[..8].copy_from_slice(&(n as u64).to_be_bytes());
    Op {
        id: new_id(at as u64, r),
        kind: kind.into(),
        v: 1,
        scope: scope.into(),
        entity_id: Some(entity.into()),
        hlc: Hlc::new(at as u64, 0, 1),
        device_at: at,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: Some(id(1)),
        device_id: Some("d".into()),
        occurred_at: Some(at),
        received_at: Some(at),
        unit: Vec::new(),
    }
}

fn fresh() -> Connection {
    let mut c = db::open_memory().unwrap();
    db::migrate(&mut c).unwrap();
    c.execute("INSERT INTO account(id, kind, created_at) VALUES (?1, 'system', 0)", [id(1)]).unwrap();
    c
}

/// Store and project one op the way ingest does after its checks (this is a projection test:
/// arrival orders the access gates would hold are exactly the late fills under test).
fn apply(c: &Connection, o: &Op) {
    oplog::insert(c, o, false, false).unwrap();
    project::after_insert(c, o).unwrap();
}

fn space_scope(n: u8) -> String {
    format!("space:{}", id(n))
}

/// A space with a root channel, a thread chain three levels deep under it (with a message at each
/// level), a thread whose parent message lives in another space (never placed), and two threads
/// whose parents are in each other (a cycle, never placed).
fn world() -> Vec<Op> {
    let s = space_scope(10);
    let s_id = id(10);
    let s2 = space_scope(11);
    let s2_id = id(11);
    let (root, other) = (id(20), id(21));
    let (t1, t2, t3, cross, cyc_a, cyc_b) = (id(30), id(31), id(32), id(33), id(34), id(35));
    let (m0, m1, m2, m_other, m_a, m_b) = (id(40), id(41), id(42), id(43), id(44), id(45));
    let author = id(50);
    let send = |n, ch: &str, m: &str, sc: &str| {
        op(n, "message.send", sc, m, json!({"channel_id": ch, "authors": [author], "text": "x", "entities": []}))
    };
    let thread = |n, ch: &str, parent: &str| {
        op(
            n,
            "channel.create",
            &s,
            ch,
            json!({"space_id": s_id, "kind": "thread", "name": "t", "parent_message_id": parent}),
        )
    };
    vec![
        op(0, "space.create", &s, &s_id, json!({"kind": "internal", "name": "Home"})),
        op(1, "space.create", &s2, &s2_id, json!({"kind": "internal", "name": "Away"})),
        op(2, "channel.create", &s, &root, json!({"space_id": s_id, "kind": "text", "name": "general"})),
        op(3, "channel.create", &s2, &other, json!({"space_id": s2_id, "kind": "text", "name": "away"})),
        send(4, &root, &m0, &s),
        thread(5, &t1, &m0),
        send(6, &t1, &m1, &s),
        thread(7, &t2, &m1),
        send(8, &t2, &m2, &s),
        thread(9, &t3, &m2),
        send(10, &other, &m_other, &s2),
        thread(11, &cross, &m_other),
        thread(12, &cyc_a, &m_b),
        thread(13, &cyc_b, &m_a),
        send(14, &cyc_a, &m_a, &s),
        send(15, &cyc_b, &m_b, &s),
    ]
}

/// `(id, root_channel_id, depth)` of one channel, as recorded.
type Recorded = (String, Option<String>, Option<i64>);

/// Every channel's [`Recorded`] row.
fn recorded(c: &Connection) -> Vec<Recorded> {
    let mut st = c.prepare("SELECT id, root_channel_id, depth FROM channel ORDER BY id").unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(Result::unwrap).collect()
}

/// Every channel's recorded root equals the walk's answer.
fn assert_equals_walk(c: &Connection, what: &str) {
    for (ch, root, depth) in recorded(c) {
        let walked = match chain::walk(c, &ch).unwrap() {
            WalkOutcome::Root { hops, .. } => Some((hops.last().unwrap().channel.id.clone(), hops.len() as i64 - 1)),
            _ => None,
        };
        let stored = root.map(|r| (r, depth.expect("a placed channel has a depth")));
        assert_eq!(stored, walked, "{what}: channel {ch}");
        assert_eq!(
            chain::recorded_root(c, &ch).unwrap().map(|(r, d)| (r, d as i64)),
            walked,
            "{what}: recorded_root({ch})"
        );
    }
}

#[test]
fn the_recorded_root_equals_the_walk_after_every_op_in_any_arrival_order() {
    let ops = world();
    let mut first: Option<Vec<Recorded>> = None;
    for seed in 1..=40u64 {
        let mut order = ops.clone();
        let mut r = Rng((seed * 0x9e37_79b9) | 1);
        if seed > 1 {
            for i in (1..order.len()).rev() {
                order.swap(i, r.below(i as u64 + 1) as usize);
            }
        }
        let mut c = fresh();
        for (k, o) in order.iter().enumerate() {
            apply(&c, o);
            assert_equals_walk(&c, &format!("seed {seed} after op {k} ({})", o.kind));
        }
        let live = recorded(&c);
        // the three-level chain is placed, the cross-space thread and the cycle are not
        let depth_of = |ch: &str| live.iter().find(|(i, ..)| i == ch).and_then(|(_, _, d)| *d);
        assert_eq!(depth_of(&id(32)), Some(3), "seed {seed}");
        assert_eq!(depth_of(&id(33)), None, "seed {seed}: a parent in another space");
        assert_eq!((depth_of(&id(34)), depth_of(&id(35))), (None, None), "seed {seed}: a cycle");
        // the same fixpoint in every order, and rebuild-equal
        match &first {
            None => first = Some(live.clone()),
            Some(f) => assert_eq!(&live, f, "seed {seed}: arrival order changed a root"),
        }
        project::rebuild(&mut c).unwrap();
        assert_eq!(recorded(&c), live, "seed {seed}: rebuild");
    }
}

/// Erase a message the way a purge leaves it (D-463): no row, its send rewritten to a tombstone
/// that keeps the structural keys.
fn erase(c: &Connection, message: &str, channel: &str) {
    c.execute(
        "UPDATE op SET payload = json_object('purged', json('true'), 'channel_id', ?2,
                                             'visibility', json_object('mode', 'all'))
          WHERE entity_id = ?1 AND kind = 'message.send'",
        rusqlite::params![message, channel],
    )
    .unwrap();
}

#[test]
fn a_purged_parent_keeps_its_threads_placed_across_rebuilds_and_late_arrivals() {
    let ops = world();
    // the chain arrives, then the middle parent is purged and the projections rebuilt
    let mut c = fresh();
    for o in &ops {
        apply(&c, o);
    }
    let before = recorded(&c);
    erase(&c, &id(41), &id(30));
    project::rebuild(&mut c).unwrap();
    assert_eq!(c.query_row("SELECT count(*) FROM message WHERE id = ?1", [id(41)], |r| r.get::<_, i64>(0)).unwrap(), 0);
    assert_eq!(recorded(&c), before, "the tombstone keeps the parent's channel (D-463)");
    assert_equals_walk(&c, "after purge + rebuild");

    // a late root: everything below `general` arrives first, the purged parent's tombstone already in
    // the log, then the root channel itself places the whole subtree in one settle
    let mut c = fresh();
    let root_create = ops.iter().position(|o| o.entity_id.as_deref() == Some(id(20).as_str())).unwrap();
    for (k, o) in ops.iter().enumerate() {
        if k != root_create {
            apply(&c, o);
        }
    }
    erase(&c, &id(41), &id(30));
    c.execute("DELETE FROM message WHERE id = ?1", [id(41)]).unwrap();
    assert_eq!(chain::recorded_root(&c, &id(32)).unwrap(), None, "waiting for its root");
    apply(&c, &ops[root_create]);
    assert_eq!(
        chain::recorded_root(&c, &id(32)).unwrap(),
        Some((id(20), 3)),
        "the whole subtree, through the tombstone"
    );
    assert_equals_walk(&c, "late root over a purged parent");
    let live = recorded(&c);
    project::rebuild(&mut c).unwrap();
    assert_eq!(recorded(&c), live, "rebuild-equal");
}

#[test]
fn the_depth_cap_fails_closed() {
    let c = fresh();
    let s = space_scope(10);
    let s_id = id(10);
    apply(&c, &op(0, "space.create", &s, &s_id, json!({"kind": "internal", "name": "Home"})));
    let root = id(20);
    apply(&c, &op(1, "channel.create", &s, &root, json!({"space_id": s_id, "kind": "text", "name": "g"})));
    // 33 nested threads: levels 1..=32 are placed, the 33rd is past D-442's cap
    let mut parent_channel = root.clone();
    let mut n = 2;
    let mut threads = Vec::new();
    for level in 1..=33u32 {
        let m = new_id(100 + u64::from(level), [3; 10]);
        let t = new_id(200 + u64::from(level), [4; 10]);
        apply(
            &c,
            &op(
                n,
                "message.send",
                &s,
                &m,
                json!({"channel_id": parent_channel, "authors": [id(50)], "text": "x", "entities": []}),
            ),
        );
        apply(
            &c,
            &op(
                n + 1,
                "channel.create",
                &s,
                &t,
                json!({"space_id": s_id, "kind": "thread", "name": "t", "parent_message_id": m}),
            ),
        );
        n += 2;
        threads.push(t.clone());
        parent_channel = t;
    }
    assert_eq!(chain::recorded_root(&c, &threads[31]).unwrap(), Some((root.clone(), 32)));
    assert_eq!(chain::recorded_root(&c, &threads[32]).unwrap(), None, "depth 33 is past the cap");
    assert_equals_walk(&c, "a 33-deep chain");
    let _ = n;
    assert_equals_walk(&c, "a 33-deep chain, finally");
}

/// Astra stage-A review, finding 8: the derived columns are not payload fields. Core validation
/// refuses an op naming them at the top level (the projector writes a payload key only when it is a
/// field of the entity), so no op can place a channel; and a recorded value that is wrong anyway (a
/// damaged row) is repaired by a rebuild, which records every root from structure.
#[test]
fn the_derived_columns_are_no_payload_field_and_a_rebuild_repairs_a_wrong_one() {
    let s = space_scope(10);
    let sp = id(10);
    let (root, t) = (id(20), id(30));
    for (kind, payload) in [
        ("channel.create", json!({"space_id": sp, "kind": "thread", "name": "t", "root_channel_id": root, "depth": 1})),
        ("channel.create", json!({"space_id": sp, "kind": "text", "name": "t", "depth": 0})),
        ("channel.set", json!({"root_channel_id": root})),
        ("channel.set", json!({"depth": 3})),
    ] {
        let o = op(1, kind, &s, &t, payload.clone());
        match chorus_core::op::validate(&o) {
            Err(chorus_core::op::OpError::FieldNotAllowed(..)) => {}
            other => panic!("{kind} {payload} was not refused as a field: {other:?}"),
        }
    }
    let mut c = fresh();
    for o in &world() {
        apply(&c, o);
    }
    let right = recorded(&c);
    c.execute("UPDATE channel SET root_channel_id = ?1, depth = 7 WHERE id = ?2", [id(21), id(32)]).unwrap();
    c.execute("UPDATE channel SET root_channel_id = ?1, depth = 0 WHERE id = ?2", [id(20), id(33)]).unwrap();
    assert_ne!(recorded(&c), right, "seeded wrong values");
    project::rebuild(&mut c).unwrap();
    assert_eq!(recorded(&c), right, "a rebuild records every root from structure");
    assert_equals_walk(&c, "after repairing seeded values");
}

#[test]
fn a_replayed_migration_refills_every_root() {
    let mut c = fresh();
    for o in &world() {
        apply(&c, o);
    }
    let live = recorded(&c);
    c.execute("UPDATE channel SET root_channel_id = NULL, depth = NULL", []).unwrap();
    // the schema just before 0041, whatever migrations came after it: 0041 runs again (replayable,
    // like 0039) and its fill runs with it
    let at = db::MIGRATIONS.iter().position(|(n, _)| *n == "0041_channel_root").unwrap();
    db::set_meta(&c, "schema_version", &at.to_string()).unwrap();
    db::set_meta(&c, "last_migration", db::MIGRATIONS[at - 1].0).unwrap();
    assert_eq!(db::migrate(&mut c).unwrap(), db::MIGRATIONS.len() - at);
    assert_eq!(recorded(&c), live);
    assert_equals_walk(&c, "after the migration's fill");
}

#[test]
fn the_root_indexes_are_used() {
    let c = fresh();
    let plan = |sql: &str| -> String {
        let mut st = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        st.query_map([], |r| r.get::<_, String>(3)).unwrap().map(Result::unwrap).collect::<Vec<_>>().join(" | ")
    };
    let p = plan("SELECT id FROM channel WHERE root_channel_id = 'r'");
    assert!(p.contains("channel_root"), "{p}");
    let p = plan(
        "SELECT o.entity_id FROM op o WHERE o.kind IN ('message.send', 'message.forward')
           AND (json_valid(o.payload) AND coalesce(json_extract(o.payload, '$.purged'), 0) = 1)
           AND json_extract(o.payload, '$.channel_id') = 'c'",
    );
    assert!(p.contains("op_purged_send_channel"), "{p}");
    let p = plan("SELECT space_id FROM channel WHERE parent_message_id = 'm' AND root_channel_id IS NULL");
    assert!(p.contains("channel_parent_message"), "{p}");
}

/// Live roots, the walk and a rebuild all agree (the backup verifier's `EXCEPT` compares live and
/// rebuilt `channel` rows, so a live-only root fails a restore check).
fn assert_live_walk_rebuild_agree(c: &mut Connection, what: &str) {
    assert_equals_walk(c, what);
    let live = recorded(c);
    project::rebuild(c).unwrap();
    assert_eq!(recorded(c), live, "{what}: the rebuild records other roots than the live projector");
}

/// Astra stage-A review, finding 1: a waiting thread's parent that arrives as a purged tombstone
/// (a restore replay of a send already erased) is never projected as a row, yet the walk follows it
/// to its channel; the live projector must place the waiting subtree too.
#[test]
fn late_parent_tombstone_places_waiting_subtree() {
    let s = space_scope(10);
    let (root, m0) = (id(20), id(40));
    let mut ops = world();
    let at = ops.iter().position(|o| o.entity_id.as_deref() == Some(m0.as_str())).unwrap();
    let mut late = ops.remove(at);
    late.payload = json!({"purged": true, "channel_id": root, "visibility": {"mode": "all"}});
    assert_eq!(late.scope, s);
    let mut c = fresh();
    for o in &ops {
        apply(&c, o);
    }
    assert_eq!(chain::recorded_root(&c, &id(32)).unwrap(), None, "waiting for m0");
    apply(&c, &late);
    assert_eq!(chain::recorded_root(&c, &id(32)).unwrap(), Some((root, 3)), "the tombstone woke the subtree");
    assert_live_walk_rebuild_agree(&mut c, "late purged parent");
}

/// Astra stage-A review, finding 3: threads in two spaces wait on one missing parent; when the
/// parent arrives in the second space, its waiter there is placed whichever waiter came first (the
/// other stays unplaced: its parent is in another space).
#[test]
fn a_late_parent_places_its_waiter_whatever_space_waits_first() {
    for b_first in [false, true] {
        let (sa, sb) = (space_scope(10), space_scope(11));
        let (a, b) = (id(10), id(11));
        let (ra, rb, ta, tb, m) = (id(20), id(21), id(30), id(31), id(40));
        let thread = |n, sc: &str, sp: &str, ch: &str| {
            op(
                n,
                "channel.create",
                sc,
                ch,
                json!({"space_id": sp, "kind": "thread", "name": "t", "parent_message_id": m}),
            )
        };
        let mut ops = vec![
            op(0, "space.create", &sa, &a, json!({"kind": "internal", "name": "A"})),
            op(1, "space.create", &sb, &b, json!({"kind": "internal", "name": "B"})),
            op(2, "channel.create", &sa, &ra, json!({"space_id": a, "kind": "text", "name": "a"})),
            op(3, "channel.create", &sb, &rb, json!({"space_id": b, "kind": "text", "name": "b"})),
        ];
        let (wa, wb) = (thread(4, &sa, &a, &ta), thread(5, &sb, &b, &tb));
        if b_first {
            ops.extend([wb, wa]);
        } else {
            ops.extend([wa, wb]);
        }
        ops.push(op(
            6,
            "message.send",
            &sb,
            &m,
            json!({"channel_id": rb, "authors": [id(50)], "text": "x", "entities": []}),
        ));
        let mut c = fresh();
        for o in &ops {
            apply(&c, o);
        }
        assert_eq!(chain::recorded_root(&c, &tb).unwrap(), Some((rb.clone(), 1)), "b_first {b_first}");
        assert_eq!(chain::recorded_root(&c, &ta).unwrap(), None, "b_first {b_first}: a parent in another space");
        assert_live_walk_rebuild_agree(&mut c, &format!("two waiting spaces, b_first {b_first}"));
    }
}

/// Astra stage-A review, finding 2: a restore replay can store a second op for an entity the
/// projector already placed, with a later clock that moves its structure: a parent message to
/// another channel, or a thread to another parent. Every root below must follow, exactly as a
/// rebuild (and the walk) finds it.
#[test]
fn a_replayed_structural_replacement_re_places_the_subtree() {
    let s = space_scope(10);
    let sp = id(10);
    let (root_a, root_b, t1, t2) = (id(20), id(22), id(30), id(31));
    let (m0, m1, mb) = (id(40), id(41), id(46));
    let send = |n, ch: &str, m: &str| {
        op(n, "message.send", &s, m, json!({"channel_id": ch, "authors": [id(50)], "text": "x", "entities": []}))
    };
    let thread = |n, ch: &str, parent: &str| {
        op(
            n,
            "channel.create",
            &s,
            ch,
            json!({"space_id": sp, "kind": "thread", "name": "t", "parent_message_id": parent}),
        )
    };
    let base = vec![
        op(0, "space.create", &s, &sp, json!({"kind": "internal", "name": "Home"})),
        op(1, "channel.create", &s, &root_a, json!({"space_id": sp, "kind": "text", "name": "a"})),
        op(2, "channel.create", &s, &root_b, json!({"space_id": sp, "kind": "text", "name": "b"})),
        send(3, &root_a, &m0),
        thread(4, &t1, &m0),
        send(5, &t1, &m1),
        thread(6, &t2, &m1),
        send(7, &root_b, &mb),
    ];
    // (what moves, the replayed op)
    for (what, replay) in [
        ("the parent message moves to #b", send(8, &root_b, &m0)),
        ("the thread moves under #b's message", thread(8, &t1, &mb)),
    ] {
        let mut c = fresh();
        for o in &base {
            apply(&c, o);
        }
        assert_eq!(chain::recorded_root(&c, &t2).unwrap(), Some((root_a.clone(), 2)), "{what}: before");
        apply(&c, &replay);
        assert_eq!(chain::recorded_root(&c, &t1).unwrap(), Some((root_b.clone(), 1)), "{what}: the thread");
        assert_eq!(chain::recorded_root(&c, &t2).unwrap(), Some((root_b.clone(), 2)), "{what}: its child");
        assert_live_walk_rebuild_agree(&mut c, what);
    }
}

/// Astra stage-A review, finding 7: an op that cannot change a chain's structure (a permission,
/// a rename) runs no placement statement, and placing a new channel advances only from it: a
/// backlog of threads waiting for parents that never arrive is not probed again and again.
#[test]
fn only_structural_ops_place_and_a_fill_advances_from_what_it_places() {
    let s = space_scope(10);
    let sp = id(10);
    let root = id(20);
    let c = fresh();
    apply(&c, &op(0, "space.create", &s, &sp, json!({"kind": "internal", "name": "Home"})));
    apply(&c, &op(1, "channel.create", &s, &root, json!({"space_id": sp, "kind": "text", "name": "g"})));
    let m = new_id(9, [9; 10]);
    apply(
        &c,
        &op(2, "message.send", &s, &m, json!({"channel_id": root, "authors": [id(50)], "text": "x", "entities": []})),
    );
    // a backlog: 40 threads waiting for parents that never arrive
    for k in 0..40u64 {
        let t = new_id(300 + k, [5; 10]);
        let missing = new_id(400 + k, [6; 10]);
        apply(
            &c,
            &op(
                3 + k as usize,
                "channel.create",
                &s,
                &t,
                json!({"space_id": sp, "kind": "thread", "name": "w", "parent_message_id": missing}),
            ),
        );
    }
    let before = chain::placement_probes_on_this_thread();
    for k in 0..10usize {
        apply(
            &c,
            &op(
                100 + k,
                "channel.set_permission",
                &s,
                &root,
                json!({"target_type": "role", "target_id": "everyone", "allow": ["view"], "deny": []}),
            ),
        );
        apply(&c, &op(200 + k, "channel.set", &s, &root, json!({"name": format!("g{k}")})));
    }
    assert_eq!(
        chain::placement_probes_on_this_thread() - before,
        0,
        "permission and rename ops ran placement statements"
    );
    // a new thread under a live message: placed, and its (empty) subtree visited, not the backlog
    let before = chain::placement_probes_on_this_thread();
    let t = new_id(500, [7; 10]);
    apply(
        &c,
        &op(
            300,
            "channel.create",
            &s,
            &t,
            json!({"space_id": sp, "kind": "thread", "name": "t", "parent_message_id": m}),
        ),
    );
    assert_eq!(chain::recorded_root(&c, &t).unwrap(), Some((root.clone(), 1)));
    let probes = chain::placement_probes_on_this_thread() - before;
    assert!(probes <= 3, "placing one thread with no children ran {probes} placement statements");
    assert_equals_walk(&c, "a backlog of waiters and unrelated channel ops");
}
