use super::*;
use crate::ingest;
use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::identity::held::{HOLDS_ON, Part, item_id};
use chorus_core::time::{ClockSample, TimeSource};
use serde_json::json;

const BASE: i64 = 1_795_000_000_000;

fn id(n: u8) -> String {
    new_id(1, [n; 10])
}

fn member(n: u8) -> String {
    new_id(3, [n; 10])
}

struct Account {
    conn: Connection,
    sess: ingest::Session,
}

impl Account {
    fn new() -> Self {
        Account::of(id(1))
    }

    fn of(me: String) -> Self {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,created_at) VALUES (?1,'system',0)", [&me]).unwrap();
        conn.execute(
            "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
             VALUES (?1,?2,?1,?1,'cli','key',0)",
            params![id(2), &me],
        )
        .unwrap();
        crate::access::scope::grant(&conn, &me, &format!("account:{me}")).unwrap();
        let caps = [chorus_core::sync::CAP_IDENT2, CAP_IDENT3, chorus_core::sync::CAP_IDENT4];
        let sess = ingest::Session {
            caps: caps.map(Into::into).to_vec(),
            account_id: me,
            device_id: id(2),
            sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
        };
        Account { conn, sess }
    }

    fn take(&self, n: u64, kind: &str, entity: Option<String>, payload: serde_json::Value, restore: bool) -> Op {
        let o = Op {
            id: new_id(n, [7; 10]),
            kind: kind.into(),
            v: 1,
            scope: format!("account:{}", self.sess.account_id),
            entity_id: entity,
            hlc: Hlc::new(BASE as u64 + n, 0, 1),
            device_at: BASE + n as i64,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload,
            seq: None,
            account_id: restore.then(|| self.sess.account_id.clone()),
            device_id: restore.then(|| id(2)),
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        };
        let (ack, new) = ingest::accept(&self.conn, &self.sess, o, BASE + 1000, restore).unwrap();
        assert_eq!(ack.error, None, "{kind}");
        new.unwrap().op
    }

    fn switch(&self, n: u64, m: u8, restore: bool) -> Op {
        let entries = json!([{"subject_type": "member", "subject_id": member(m), "layer_id": "front"}]);
        let payload = json!({"action": "switch", "effective_at": BASE + n as i64, "entries": entries});
        self.take(n, "front.change", Some(self.sess.account_id.clone()), payload, restore)
    }

    /// Three members, held review on, a split of the first, a switch to it (held: lineage), and a
    /// restored switch (unproven).
    fn with_held_items() -> (Self, String) {
        let a = Account::new();
        for n in 1..=3 {
            a.take(u64::from(n), "member.create", Some(member(n)), json!({"name": format!("m{n}")}), false);
        }
        a.take(10, "pref.set", None, json!({"device": "", "key": HOLDS_ON, "value": true}), false);
        let entries = json!([{"id": "e1", "from": [member(1)], "to": [member(2), member(3)], "mode": "recreated",
            "past": "heirs"}]);
        a.take(
            11,
            "remap.create",
            Some(id(60)),
            json!({"effective_at": BASE, "scope": "partial", "entries": entries}),
            false,
        );
        let held = a.switch(12, 1, false);
        a.switch(13, 2, false);
        a.switch(14, 3, true);
        (a, item_id(&held.id, &Part::Lineage))
    }
}

fn whole_ledger_ops(conn: &Connection) -> Vec<Op> {
    load_whole_log(conn, &id(1), None).unwrap().0
}

/// The device folds its account's ops with the snapshot through the same core function the server's
/// erase answer uses: every field a reader takes agrees, with no provenance flag on the device's ops.
fn assert_device_agrees(conn: &Connection, snap: &Snapshot) {
    let ops = whole_ledger_ops(conn);
    let device = if snap.evidence.quarantined {
        core_held::fold_with_unproven(&id(1), &ops, &snap.evidence, &BTreeSet::new())
    } else {
        core_held::restore_evidence(&id(1), &ops, &snap.evidence, &BTreeSet::new()).unwrap()
    };
    let server = load_whole_ledger(conn, &id(1)).unwrap().unwrap();
    assert_eq!(device.t_held, server.t_held);
    assert_eq!(device.items, server.items);
    assert_eq!(device.outcomes, server.outcomes);
    assert_eq!(device.mask, server.mask);
    assert_eq!(device.remap_out, server.remap_out);
    assert_eq!(device.reversed_overrides, server.reversed_overrides);
    assert_eq!(device.never_applied, server.never_applied);
    assert_eq!(device.quarantined, server.quarantined);
}

#[test]
fn the_evidence_is_what_the_server_folds_with_and_reads_no_whole_log() {
    let _g = enable_ident3_for_test();
    let (a, item) = Account::with_held_items();
    let scope = format!("account:{}", id(1));
    let loads = whole_loads_for_test();
    let snap = snapshot(&a.conn, &id(1), "test:1").unwrap();
    assert_eq!(whole_loads_for_test(), loads, "reading the evidence reads no whole log");
    assert!(snap.active());
    assert_eq!(snap.account_id, id(1));
    assert_eq!(snap.epoch, "test:1");
    assert_eq!(snap.covered, crate::oplog::max_seq(&a.conn, &scope).unwrap());
    assert!(snap.evidence.items.contains_key(&item), "{:?}", snap.evidence.items.keys());
    assert!(!snap.evidence.unproven_ranges.is_empty(), "the restored switch is unproven");
    assert!(snap.evidence.judged.is_empty() && snap.evidence.before.is_empty());
    assert_device_agrees(&a.conn, &snap);

    // a quarantined account: the fence and the provenance, nothing pinned
    a.conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash = 'x'", []).unwrap();
    let snap = snapshot(&a.conn, &id(1), "test:1").unwrap();
    assert!(snap.evidence.quarantined && snap.active());
    assert!(snap.evidence.items.is_empty() && snap.evidence.t_held_op.is_none());
    assert!(!snap.evidence.unproven_ranges.is_empty());
    assert_device_agrees(&a.conn, &snap);
}

#[test]
fn an_account_without_held_review_sends_no_turn_on() {
    let _g = enable_ident3_for_test();
    let a = Account::new();
    a.take(1, "member.create", Some(member(1)), json!({"name": "m1"}), false);
    a.switch(2, 1, false);
    let snap = snapshot(&a.conn, &id(1), "e").unwrap();
    assert!(!snap.active());
    assert!(snap.evidence.items.is_empty());
    assert_eq!(snap.covered, crate::oplog::max_seq(&a.conn, &format!("account:{}", id(1))).unwrap());
}

#[test]
fn only_a_device_that_states_ident3_on_a_release_that_enables_it_is_sent_any() {
    let ident3 = vec![CAP_IDENT3.to_string()];
    let a = Account::new();
    assert!(!wanted(&ident3), "the release does not enable ident3");
    assert!(frames(&a.conn, &id(1), "e", &ident3, 4096).unwrap().is_empty());
    let _g = enable_ident3_for_test();
    assert!(!wanted(&[]) && !wanted(&["ident2".into()]));
    assert!(frames(&a.conn, &id(1), "e", &[], 4096).unwrap().is_empty());
    let sent = frames(&a.conn, &id(1), "e", &ident3, 4096).unwrap();
    assert_eq!(sent.len(), 1);
    assert!(matches!(&sent[0], Frame::HeldEvidence { chunk: 0, more: false, .. }));
}

#[test]
fn a_chunk_fits_behind_other_frames_in_a_bounded_queue() {
    for max in [0usize, 2048, 8192, 1 << 20] {
        let b = budget(max);
        assert!((512..=16 * 1024).contains(&b));
        if max > 0 {
            assert!(b * 4 <= max.max(2048));
        }
    }
}

/// What a purge does to a stored op, and to what is remembered of the log.
fn rewrite(conn: &Connection, op: &str, payload: serde_json::Value) {
    assert_eq!(conn.execute("UPDATE op SET payload = ?2 WHERE id = ?1", params![op, payload.to_string()]).unwrap(), 1);
    crate::db::rotate_generation(conn).unwrap();
}

fn lists(conn: &Connection) -> (Vec<String>, Vec<String>) {
    let me: String = conn.query_row("SELECT id FROM account WHERE kind = 'system'", [], |r| r.get(0)).unwrap();
    let s = snapshot(conn, &me, "e").unwrap();
    (s.erased.into_iter().collect(), s.purged.into_iter().collect())
}

/// I2a2c E2: the evidence names the purged ops the held ledger reads, and as deleted for good only one
/// whose stored tombstone says so. An operator's purge of the same op is the other list.
#[test]
fn the_evidence_names_every_purged_ledger_op_by_what_its_tombstone_says() {
    let _g = enable_ident3_for_test();
    let a = Account::new();
    let on = a.take(1, "pref.set", None, json!({"device": "", "key": HOLDS_ON, "value": true}), false).id;
    let theme = a.take(2, "pref.set", None, json!({"device": "", "key": "theme", "value": "dark"}), false).id;
    let person = a.take(3, "member.create", Some(member(1)), json!({"name": "m1"}), false).id;
    let (one, two) = (a.switch(4, 1, false).id, a.switch(5, 1, false).id);
    assert_eq!(lists(&a.conn), (vec![], vec![]));
    rewrite(&a.conn, &one, json!({"purged": true}));
    rewrite(&a.conn, &person, json!({"purged": true}));
    rewrite(&a.conn, &theme, json!({"purged": true, "key": "theme"}));
    assert_eq!(lists(&a.conn), (vec![], vec![one.clone()]), "no other kind and no other preference");
    rewrite(&a.conn, &two, chorus_core::op::held_erased_payload());
    assert_eq!(lists(&a.conn), (vec![two.clone()], vec![one.clone()]));
    rewrite(&a.conn, &two, json!({"purged": true, "held_erase": true, "key": "x"}));
    assert_eq!(lists(&a.conn), (vec![], vec![one.clone(), two.clone()]), "not the exact marker: no word to drop it");
    rewrite(&a.conn, &on, json!({"purged": true, "key": HOLDS_ON}));
    assert_eq!(lists(&a.conn).1, [on, one, two], "the turn-on's tombstone, whatever became of the ledger");
}

/// Between purges only what is new in the log is read, a tombstone a restore brings back included; and
/// what a rolled back write saw is not remembered.
#[test]
fn purged_ops_are_found_without_reading_the_log_again() {
    let _g = enable_ident3_for_test();
    // an account of its own: what is remembered is kept by account, for every test of this process
    let mut a = Account::of(id(201));
    a.take(1, "pref.set", None, json!({"device": "", "key": HOLDS_ON, "value": true}), false);
    let old = a.switch(2, 1, false).id;
    assert_eq!(lists(&a.conn), (vec![], vec![]));
    // a stored op changed without a new generation: seen only by a read of the whole log
    let quietly = |conn: &Connection, op: &str| {
        conn.execute("UPDATE op SET payload = '{\"purged\":true}' WHERE id = ?1", [op]).unwrap();
    };
    quietly(&a.conn, &old);
    assert_eq!(lists(&a.conn), (vec![], vec![]), "the log is not read again");
    // (as a restore copy of a tombstone comes in)
    let back = a.switch(3, 1, false).id;
    quietly(&a.conn, &back);
    assert_eq!(lists(&a.conn), (vec![], vec![back.clone()]), "only past what was read");

    let tx = a.conn.transaction().unwrap();
    tx.execute("DELETE FROM op WHERE id = ?1", [&back]).unwrap();
    assert_eq!(lists(&tx), (vec![], vec![]), "a remembered id is looked up again");
    drop(tx);
    a.conn.execute_batch("BEGIN").unwrap();
    a.switch(4, 1, false);
    assert_eq!(lists(&a.conn).1, std::slice::from_ref(&back));
    a.conn.execute_batch("ROLLBACK").unwrap();
    // the next op takes the seq the rolled back one had
    let next = a.switch(5, 1, false).id;
    quietly(&a.conn, &next);
    assert_eq!(lists(&a.conn).1, [back.clone(), next.clone()]);
    crate::db::rotate_generation(&a.conn).unwrap();
    assert_eq!(lists(&a.conn).1, [old, back, next], "another generation: the whole log");
}
