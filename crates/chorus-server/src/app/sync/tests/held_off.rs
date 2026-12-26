//! I2a2c step 10 (D-556): a server with held review off stores nothing that only held review understands, whoever
//! brings it and however, so that the first start with it finds none (`held::waits_for_held_review`). What a device
//! does with the refusal is `tests/sync/held_upgrade_e2e.rs`.
use super::held_erase::*;
use super::*;
use chorus_core::identity::held::HOLDS_ON;
use chorus_core::sync::AckResult;

/// The ops an account can have only from a server that runs held review.
fn held_only(a: &Account) -> Vec<(&'static str, Op)> {
    let held = a.switch(1);
    let named = |device: &str, value: bool| {
        a.op("pref.set", 1, None, json!({"device": device, "key": HOLDS_ON, "value": value}))
    };
    let turn_on = |device: &str| named(device, true);
    let purged = |o: Op| Op { payload: json!({"purged": true}), ..o };
    let mut tombstone = turn_on("");
    tombstone.payload = json!({"purged": true, "key": HOLDS_ON});
    vec![
        ("a turn-on", turn_on("")),
        ("a turn-on's tombstone", tombstone),
        // (purged, these would leave the same tombstone)
        ("the turn-on's name with false", named("", false)),
        ("the turn-on's name for one device", turn_on("d1")),
        ("a remap with a plan", a.remap(71, 2, &[4, 5], json!({"plan": plan()}))),
        ("a placement", a.placement(4, &whole(&held))),
        ("a purged placement", purged(a.placement(4, &whole(&held)))),
        ("a decision to discard", a.resolve(&whole(&held), "discard")),
        ("a decision to delete for good", a.erase(&whole(&held))),
        ("a purged decision", purged(a.resolve(&whole(&held), "discard"))),
    ]
}

/// What a server without held review has always taken.
fn others(a: &Account) -> Vec<Op> {
    let not_the_turn_on =
        |key: &str, value| a.op("pref.set", 1, None, json!({"device": "", "key": key, "value": value}));
    vec![
        a.switch(2),
        a.remap(72, 2, &[4], json!({})),
        a.op("front.review_resolve", 1, None, json!({"review_id": "r1", "resolution": "keep_both"})),
        not_the_turn_on("theme", json!(true)),
    ]
}

fn told(results: &[AckResult]) -> (String, String, bool) {
    let e = results[0].error.as_ref().expect("refused");
    (e.code.clone(), e.message.clone(), e.retry)
}

/// The restore window opens, as after a restore: a copy counts as one that a server took before.
fn restored(a: &Account) {
    crate::reconcile::start(&a.f.s.db.write(Class::Other), crate::now_ms()).unwrap();
}

#[test]
fn while_held_review_is_off_nothing_of_it_is_stored() {
    for copies in [false, true] {
        // (the fixture turns held review on, which a server without it never took)
        let mut a = Account::bare(false);
        a.f.s.db.write(Class::Other).execute_batch("DELETE FROM op WHERE kind = 'pref.set'").unwrap();
        a._ident3 = None;
        let _off = crate::held::disable_ident3_for_test();
        if copies {
            restored(&a);
        }
        let push = |o: Op| if copies { a.push_back(vec![o]) } else { a.push(2, vec![o]) };
        for (what, o) in held_only(&a) {
            // (a device sends a tombstone only as a restore copy)
            if copies || !chorus_core::op::is_purged(&o.payload) {
                let refused = ("upgrade_required", "held review is not enabled on this server yet", false);
                let (code, message, retry) = told(&push(o.clone()));
                assert_eq!((code.as_str(), message.as_str(), retry), refused, "{what}, copy: {copies}");
            }
            assert!(a.stored(&o.id).is_none(), "{what} was stored");
        }
        for o in others(&a) {
            assert_eq!(codes(&push(o.clone())), ["ok"], "{} {}, copy: {copies}", o.kind, o.payload);
        }
    }
}

/// With it on, only a live remap with a plan has to wait for the account's turn-on.
#[test]
fn with_held_review_on_a_copy_of_a_plan_does_not_wait() {
    let a = Account::bare(false);
    {
        let conn = a.f.s.db.write(Class::Other);
        conn.execute_batch("DELETE FROM op WHERE kind = 'pref.set'; DELETE FROM identity_ledger_checkpoint").unwrap();
    }
    let split = || a.remap(71, 2, &[4, 5], json!({"plan": plan()}));
    let refused = ("upgrade_required".into(), "held review is not turned on for this account yet".into(), false);
    assert_eq!(told(&a.push(2, vec![split()])), refused);
    restored(&a);
    assert_eq!(codes(&a.push_back(vec![split()])), ["ok"]);
}

/// A server's own export is the other way in.
#[test]
fn an_import_with_any_of_it_is_refused_whole() {
    for n in 0..held_only(&Account::bare(false)).len() {
        let a = Account::bare(true);
        let (what, o) = held_only(&a).swap_remove(n);
        a.f.s.db.write(Class::Other).execute_batch("DELETE FROM op WHERE kind = 'pref.set'").unwrap();
        crate::oplog::insert(&a.f.s.db.write(Class::Other), &sent(&o), false, true).unwrap();
        let mut cfg = Config::default();
        cfg.server.data_dir = a.dir.0.join("exported");
        let conn = a.f.s.db.read(Class::Other);
        crate::export_job::build(&cfg, &conn, "job1", &id(1), crate::now_ms(), &mut |_| true).unwrap();
        let zip = crate::export_job::dir(&cfg).join("job1.zip");
        let import = |conn: &mut Connection| {
            crate::import::import_account(&cfg, conn, &zip, &Default::default(), crate::now_ms())
        };
        let mut empty = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut empty).unwrap();
        crate::db::rotate_generation(&empty).unwrap();
        {
            let _off = crate::held::disable_ident3_for_test();
            let said = import(&mut empty).unwrap_err().to_string();
            assert!(said.contains(&o.id) && said.contains("held review is not enabled"), "{what}: {said}");
            let ops: i64 = empty.query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap();
            assert_eq!(ops, 0, "{what}: something was imported");
        }
        import(&mut empty).unwrap_or_else(|e| panic!("{what}, held review on: {e:#}"));
    }
}

/// `o` as a server has it.
fn sent(o: &Op) -> Op {
    Op {
        account_id: Some(id(1)),
        device_id: Some(id(2)),
        occurred_at: Some(o.device_at),
        received_at: Some(o.device_at),
        ..o.clone()
    }
}
