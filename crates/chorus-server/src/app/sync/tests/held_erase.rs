//! I2a2c step 7: who may delete a held change for good (`ingest::admit_erase_group`; D-262, IDENTITY §8.7),
//! through the real push: one account, two of its devices and another account. What an admitted erase then
//! does is `held_purge.rs`'s, with the same fixture.
use super::*;
use crate::config::Config;
use chorus_core::identity::held::{ALREADY_APPLIED, ALREADY_ERASED, HOLDS_ON, Part, item_id};
use chorus_core::sync::{AckResult, CAP_IDENT2, CAP_IDENT3, CAP_IDENT4, UPGRADE_REQUIRED};
use std::cell::Cell;

pub(super) const BASE: i64 = 1_795_000_000_000;

pub(super) fn member(n: u8) -> String {
    new_id(3, [n; 10])
}

pub(super) fn whole(o: &Op) -> String {
    item_id(&o.id, &Part::Whole)
}

pub(super) fn lineage(o: &Op) -> String {
    item_id(&o.id, &Part::Lineage)
}

/// The ops as one unit (D-547).
pub(super) fn unit(mut ops: Vec<Op>) -> Vec<Op> {
    let ids: Vec<String> = ops.iter().map(|o| o.id.clone()).collect();
    for o in &mut ops {
        o.unit = ids.clone();
    }
    ops
}

/// A data directory that goes with the test.
pub(super) struct Dir(pub(super) std::path::PathBuf);

impl Dir {
    pub(super) fn new() -> Dir {
        let dir = std::env::temp_dir().join(format!("chorus-held-erase-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) struct Account {
    pub(super) f: Fixture,
    pub(super) next: Cell<u64>,
    pub(super) _ident3: Option<crate::held::Ident3Guard>,
    /// (after the fixture, whose database is in it)
    pub(super) dir: Dir,
}

impl Account {
    /// Account 1 (devices 2 and 3) with members 1 to 5, held review on, and 1 split into 2 and 3, so that a
    /// switch naming 1 is held (`lineage`).
    pub(super) fn new() -> Account {
        let a = Account::bare(false);
        a.take(2, a.remap(70, 1, &[2, 3], json!({})));
        a
    }

    /// [`Account::new`] without the split, its database a file or not.
    pub(super) fn bare(on_disk: bool) -> Account {
        let _ident3 = Some(crate::held::enable_ident3_for_test());
        let dir = Dir::new();
        let mut cfg = Config::default();
        cfg.server.data_dir = dir.0.join("data");
        std::fs::create_dir_all(&cfg.server.data_dir).unwrap();
        let conn = if on_disk {
            let lock = crate::server_lock::ServerLock::hold(&cfg).unwrap();
            crate::open_for_server(&cfg, &lock).unwrap()
        } else {
            let mut conn = crate::db::open_memory().unwrap();
            crate::db::migrate(&mut conn).unwrap();
            conn
        };
        let f = Fixture::on(conn, cfg, &[1, 9], &[(1, 2), (1, 3), (9, 4)]);
        let a = Account { f, next: Cell::new(100), _ident3, dir };
        for n in 1..=5 {
            a.take(2, a.op("member.create", 1, Some(member(n)), json!({"name": format!("m{n}")})));
        }
        a.take(2, a.op("pref.set", 1, None, json!({"device": "", "key": HOLDS_ON, "value": true})));
        a
    }

    pub(super) fn op(&self, kind: &str, v: u32, entity: Option<String>, payload: serde_json::Value) -> Op {
        let n = self.next.replace(self.next.get() + 1);
        Op {
            id: new_id(n, [7; 10]),
            kind: kind.into(),
            v,
            scope: format!("account:{}", id(1)),
            entity_id: entity,
            hlc: Hlc::new(BASE as u64 + n, 0, 1),
            device_at: BASE + n as i64,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            // as if every other device's ops up to here had reached it, unless a test says otherwise
            seen_seq: i64::MAX,
            member_id: None,
            payload,
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        }
    }

    /// `from` becomes `to`, with `more` in the payload.
    pub(super) fn remap(&self, entity: u8, from: u8, to: &[u8], more: serde_json::Value) -> Op {
        let to: Vec<String> = to.iter().map(|n| member(*n)).collect();
        let entry = json!({"id": "e1", "from": [member(from)], "to": to, "mode": "recreated", "past": "heirs"});
        let mut payload = json!({"effective_at": BASE, "scope": "partial", "entries": [entry]});
        payload.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let v = if payload.get("plan").is_some() { 2 } else { 1 };
        self.op("remap.create", v, Some(id(entity)), payload)
    }

    pub(super) fn switch(&self, m: u8) -> Op {
        let at = BASE + self.next.get() as i64;
        self.op("front.change", 1, Some(id(1)), json!({"action": "switch", "effective_at": at, "entries": entries(m)}))
    }

    /// A placement of `item` as member `m`.
    pub(super) fn placement(&self, m: u8, item: &str) -> Op {
        let at = BASE + self.next.get() as i64;
        let payload = json!({"action": "switch", "history_only": true, "effective_at": at, "entries": entries(m),
            "replaces": [item]});
        self.op("front.change", 2, Some(id(1)), payload)
    }

    pub(super) fn resolve(&self, item: &str, resolution: &str) -> Op {
        self.op("front.review_resolve", 2, None, json!({"review_id": item, "resolution": resolution}))
    }

    pub(super) fn erase(&self, item: &str) -> Op {
        self.resolve(item, "erase")
    }

    pub(super) fn push_as(
        &self,
        account: u8,
        device: u8,
        caps: &[&str],
        ops: Vec<Op>,
        restore: bool,
    ) -> Vec<AckResult> {
        let sess = ingest::Session {
            caps: caps.iter().map(|c| c.to_string()).collect(),
            account_id: id(account),
            device_id: id(device),
            sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
        };
        let (queue, mut rx) = queue::Queue::new(0, 0);
        // This synchronous push stands in for both the socket and the writer lane.
        self.f.s.ident3_for_test.store(crate::held::is_enabled(), Relaxed);
        let ahead = match asks_the_log(&self.f.s, &sess, &ops, restore) {
            true => read_erases_ahead(&self.f.s, &sess, "b", &ops),
            false => Default::default(),
        };
        push(&self.f.s, &queue, &sess, "b".into(), ops, restore, None, ahead).unwrap();
        ack_in(&queue, &mut rx)
    }

    pub(super) fn push(&self, device: u8, ops: Vec<Op>) -> Vec<AckResult> {
        self.push_as(1, device, &[CAP_IDENT2, CAP_IDENT3, CAP_IDENT4], ops, false)
    }

    /// The copies a device pushes back to a restored server.
    pub(super) fn push_back(&self, mut ops: Vec<Op>) -> Vec<AckResult> {
        for o in &mut ops {
            o.account_id = Some(id(1));
            o.device_id = Some(id(2));
            o.occurred_at = Some(o.device_at);
            o.received_at = Some(o.device_at);
        }
        self.push_as(1, 2, &[CAP_IDENT2, CAP_IDENT3, CAP_IDENT4], ops, true)
    }

    /// Push `o`, which is taken, and return it as stored.
    pub(super) fn take(&self, device: u8, o: Op) -> Op {
        let results = self.push(device, vec![o.clone()]);
        assert_eq!(results[0].error, None, "{} {}", o.kind, o.payload);
        self.stored(&o.id).unwrap()
    }

    /// What each op was answered: `ok`, or the code it was refused with.
    pub(super) fn codes(&self, device: u8, ops: Vec<Op>) -> Vec<String> {
        codes(&self.push(device, ops))
    }

    pub(super) fn stored(&self, op: &str) -> Option<Op> {
        crate::oplog::by_id(&self.f.s.db.read(Class::Other), op).unwrap()
    }

    pub(super) fn erased(&self, op: &str) -> bool {
        chorus_core::op::is_held_erased(&self.stored(op).unwrap().payload)
    }

    /// Everything a refused push must leave as it was.
    pub(super) fn state(&self) -> Vec<String> {
        let conn = self.f.s.db.read(Class::Other);
        ["op", "front_held", "identity_ledger_win", "identity_ledger_checkpoint", "front_system_cache", "remap"]
            .iter()
            .map(|t| crate::held::table_text_for_test(&conn, t).unwrap())
            .chain(
                ["held_erase_audit", "purge_generation", "purge_scrub"]
                    .map(|k| format!("{k}={:?}", crate::db::meta(&conn, k).unwrap())),
            )
            .chain([self.log().join("\n")])
            .collect()
    }

    /// The lines of `purge.log`.
    pub(super) fn log(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.f.s.cfg.server.data_dir.join("purge.log")).unwrap_or_default();
        text.lines().map(String::from).collect()
    }

    /// The changes that were admitted and deleted, as the audit says: `purge.log`, then what is not in it yet.
    /// Each was judged at the last op of its decision, so every op of it is stored.
    pub(super) fn admitted(&self) -> Vec<String> {
        let line = |l: &String| serde_json::from_str::<serde_json::Value>(l).unwrap();
        let mut all: Vec<_> =
            self.log().iter().map(line).map(|l| (l["ops"][0].clone(), l["held_change"]["group"].clone())).collect();
        let conn = self.f.s.db.read(Class::Other);
        all.extend(
            crate::purge::held_erases_unlogged(&conn).unwrap().into_iter().map(|e| (json!(e.op), json!(e.group))),
        );
        let mut erases = conn
            .prepare("SELECT payload ->> 'review_id' FROM op WHERE scope = ?1 AND seq = ?2 AND payload ->> 'resolution' = 'erase'")
            .unwrap();
        all.into_iter()
            .map(|(op, group)| {
                let op = op.as_str().unwrap().to_string();
                let items: BTreeSet<String> = group
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|seq| {
                        erases
                            .query_row(rusqlite::params![format!("account:{}", id(1)), seq.as_i64()], |r| r.get(0))
                            .unwrap()
                    })
                    .collect();
                assert_eq!(items.len(), group.as_array().unwrap().len(), "each reason once");
                assert!(!items.is_empty() && items.iter().all(|i| i.contains(&op)), "{items:?}: decisions about {op}");
                op
            })
            .collect()
    }

    pub(super) fn ledger(&self) -> chorus_core::identity::held::Ledger {
        crate::held::load_whole_ledger(&self.f.s.db.read(Class::Other), &id(1)).unwrap().unwrap()
    }

    /// A switch to member 1, held for its two heirs.
    pub(super) fn held_switch(&self) -> Op {
        let o = self.take(2, self.switch(1));
        assert!(self.ledger().never_applied.contains(&o.id), "precondition: it may be erased");
        o
    }

    /// `o` held for another reason too. Today no op has two items that may both be erased (a remap is only
    /// ever `late`, a switch only `lineage`), so the second is put into the stored evidence and signed. The
    /// next op that is stored folds it away: call this last.
    pub(super) fn held_twice(&self) -> Op {
        let o = self.held_switch();
        let conn = self.f.s.db.write(Class::Other);
        hold_twice(&conn, &o);
        drop(conn);
        let ledger = self.ledger();
        assert!(!ledger.quarantined && ledger.never_applied.contains(&o.id), "precondition: it may be erased");
        assert_eq!(ledger.items.iter().filter(|i| i.op_id == o.id).count(), 2);
        o
    }

    /// A remap of member 4 that device 3 made without knowing of device 2's switch to 4: held `late`.
    pub(super) fn held_remap(&self, more: serde_json::Value) -> Op {
        let mut o = self.remap(80, 4, &[5], more);
        let seen = crate::oplog::max_seq(&self.f.s.db.read(Class::Other), &o.scope).unwrap();
        self.take(2, self.switch(4));
        o.seen_seq = seen;
        let o = self.take(3, o);
        assert!(self.ledger().items.iter().any(|i| i.item_id == whole(&o)), "precondition: it is held");
        o
    }
}

#[test]
fn paused_refuses_resolutions_and_erase_retryably_and_keeps_masks() {
    let a = Account::new();
    let deleted = a.held_switch();
    let done = a.erase(&lineage(&deleted));
    a.take(2, done.clone());
    let change = a.held_switch();
    let item = lineage(&change);
    let erase = a.erase(&item);
    let ahead =
        ingest::PushErases::read_ahead(&a.f.s.db.read(Class::Other), &id(1), std::slice::from_ref(&erase)).unwrap();
    let sess = ingest::Session {
        caps: [CAP_IDENT2, CAP_IDENT3, CAP_IDENT4].map(String::from).to_vec(),
        account_id: id(1),
        device_id: id(2),
        sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
    };
    let pause = |value| crate::db::set_meta(&a.f.s.db.write(Class::Other), "held_paused", value).unwrap();
    pause("1");
    let before = a.state();
    let check = |r: &AckResult| {
        let e = r.error.as_ref().expect("should wait");
        assert_eq!((e.code.as_str(), e.retry, e.retry_after_ms), ("held_paused", true, Some(60_000)));
    };
    {
        let conn = a.f.s.db.write(Class::Other);
        let push = ingest::InPush { erases: &ahead, unit: None };
        check(&ingest::accept_uncounted(&conn, &sess, erase.clone(), BASE + 90_000, false, push).unwrap().0);
    }
    for op in [a.resolve(&item, "discard"), a.resolve(&item, "hold"), a.placement(3, &item), erase.clone()] {
        check(&a.push(2, vec![op])[0]);
    }
    let body = a.op("front.define", 1, Some(id(1)), json!({"name":"Body"}));
    let place = a.placement(2, &item);
    let mut by = a.resolve(&item, "replaced");
    by.payload["by"] = json!([place.id]);
    let placement = unit(vec![body, place, by]);
    let results = a.push(2, placement);
    assert_eq!(codes(&results), ["unit_waiting", "held_paused", "unit_waiting"]);
    assert!(results.iter().all(|r| r.error.as_ref().is_some_and(|e| e.retry && e.retry_after_ms == Some(60_000))));
    assert_eq!(a.codes(2, vec![done]), ["ok"]);
    assert_eq!(a.codes(2, vec![a.placement(2, &lineage(&deleted))]), [ALREADY_ERASED]);
    assert!(a.erased(&deleted.id));
    assert_eq!(before, a.state());
    pause("0");
    a.take(2, erase);
    assert!(a.erased(&change.id));
}

#[test]
fn paused_remap_and_move_to_trash_wait_as_one() {
    let a = Account::new();
    let mut remap = a.remap(80, 4, &[5], json!({}));
    remap.seen_seq = crate::oplog::max_seq(&a.f.s.db.read(Class::Other), &remap.scope).unwrap();
    let switch = a.take(2, a.switch(4));
    let remap = a.take(3, remap);
    let apply = a.resolve(&whole(&remap), "apply");
    let retract = a.op("front.change", 1, Some(id(1)), json!({"action":"retract","target_op_id":switch.id}));
    let choice = unit(vec![apply, retract]);
    let pause = |value| crate::db::set_meta(&a.f.s.db.write(Class::Other), "held_paused", value).unwrap();
    pause("1");
    let before = a.state();
    assert_eq!(a.codes(2, choice.clone()), ["held_paused", "unit_waiting"]);
    assert_eq!(before, a.state());
    pause("0");
    assert_eq!(a.codes(2, choice), ["ok", "ok"]);
}

#[test]
fn every_hold_answers_through_the_one_mode_gate() {
    let a = Account::new();
    let item = lineage(&a.held_switch());
    crate::db::set_meta(&a.f.s.db.write(Class::Other), "held_paused", "1").unwrap();
    let decision = a.resolve(&item, "discard");
    assert_eq!(codes(&a.push_back(vec![decision.clone()])), ["held_paused"], "flag alone");
    crate::reconcile::start(&a.f.s.db.write(Class::Other), crate::now_ms()).unwrap();
    assert_eq!(codes(&a.push_back(vec![decision])), ["ok"], "preserved");
    assert_eq!(codes(&a.push_back(vec![a.erase(&item)])), ["forbidden"], "standing refusal");
}

/// [`Account::held_twice`]: a second item for `o`, in evidence that is signed.
fn hold_twice(conn: &Connection, o: &Op) {
    conn.execute(
        "INSERT INTO front_held(account_id, item_id, op_id, kind, front_id, reason, detail, decided_by, at_ingest)
         SELECT account_id, ?2, op_id, kind, front_id, 'late', '[]', op_id, 1 FROM front_held WHERE item_id = ?1",
        [lineage(o), whole(o)],
    )
    .unwrap();
    let hash = crate::held::compute_integrity_hash_for_test(conn, &id(1)).unwrap();
    conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash = ?1", [hash]).unwrap();
}

pub(super) fn entries(m: u8) -> serde_json::Value {
    json!([{"subject_type": "member", "subject_id": member(m), "layer_id": "front"}])
}

pub(super) fn codes(results: &[AckResult]) -> Vec<String> {
    results.iter().map(|r| r.error.as_ref().map_or("ok".into(), |e| e.code.clone())).collect()
}

pub(super) fn plan() -> serde_json::Value {
    json!({"plan": {"edits": [{"kind": "member.archive", "entity_id": member(4), "payload": {}}], "trash": []}})
}

/// The person deletes a change with 499 others waiting to be sent, so the last place of a push of 500 is
/// where its erase would be cut in two. The device sends it whole in the next one; and half of it, from
/// whatever sends one, deletes nothing and is not kept.
#[test]
fn held_erase_indivisible_at_slot_500() {
    let a = Account::new();
    let held = a.held_twice();
    let mut r = chorus_core::api::JsonReplica::new(&id(2), 7);
    r.connect(&json!({"wall": BASE, "mono": null, "boot_id": null}).to_string(), "token").unwrap();
    let now = json!({"now": BASE + 5_000, "tz_offset_min": 0, "mono": null, "boot_id": null}).to_string();
    let scope = format!("account:{}", id(1));
    for n in 0..499u32 {
        let new =
            json!({"kind": "member.set", "scope": scope, "entity_id": member(2), "payload": {"name": format!("n{n}")}});
        let mut random = [9u8; 10];
        random[..4].copy_from_slice(&n.to_be_bytes());
        r.create(&new.to_string(), &now, &random).unwrap();
    }
    let erase = |n: u8, item: String| {
        json!({"id": new_id(BASE as u64 + 6_000, [n; 10]), "kind": "front.review_resolve", "scope": scope,
            "entity_id": null, "payload": {"review_id": item, "resolution": "erase"}})
    };
    r.create_unit(&json!([erase(1, whole(&held)), erase(2, lineage(&held))]).to_string(), &now).unwrap();
    let welcome = Frame::Welcome {
        server_time: BASE,
        epoch: "e".into(),
        account_id: id(1),
        offset_ms: 0,
        scopes: vec![scope.clone()],
        max_seq: Default::default(),
        reconcile: false,
        core_min: String::new(),
        read_only: None,
        enabled_caps: Vec::new(),
        access: Default::default(),
    };
    let mut out: Vec<Frame> =
        serde_json::from_str(&r.on_frame(&serde_json::to_string(&welcome).unwrap(), BASE).unwrap()).unwrap();
    let mut sizes = Vec::new();
    while let Some(at) = out.iter().position(|f| matches!(f, Frame::Push { .. })) {
        let Frame::Push { batch, ops, .. } = out.swap_remove(at) else { unreachable!() };
        assert!(!a.erased(&held.id), "before its own push");
        sizes.push(ops.len());
        let ack = Frame::Ack { batch, results: a.push(2, ops) };
        out.extend(
            serde_json::from_str::<Vec<Frame>>(&r.on_frame(&serde_json::to_string(&ack).unwrap(), BASE).unwrap())
                .unwrap(),
        );
    }
    assert_eq!(sizes, [499, 2], "the erase is not cut at the 500th place");
    assert!(a.erased(&held.id));
    assert_eq!(a.admitted(), std::slice::from_ref(&held.id), "judged once, for the whole of it");
    let line: serde_json::Value = serde_json::from_str(&a.log()[0]).unwrap();
    assert_eq!(line["held_change"]["group"].as_array().unwrap().len(), 2, "with both of its reasons");

    // a push cut there all the same: the half that came first is refused, and so is the other after it
    let a = Account::new();
    let held = a.held_twice();
    let mut first: Vec<Op> =
        (0..499).map(|n| a.op("member.set", 1, Some(member(2)), json!({"name": format!("n{n}")}))).collect();
    let mut halves = unit(vec![a.erase(&whole(&held)), a.erase(&lineage(&held))]);
    let last = halves.pop().unwrap();
    let ids = [halves[0].id.clone(), last.id.clone()];
    first.extend(halves);
    let answers = a.codes(2, first);
    assert!(answers[..499].iter().all(|c| c == "ok"), "what came before it is taken");
    assert_eq!(answers[499], "incomplete_unit");
    assert_eq!(a.codes(2, vec![last]), ["incomplete_unit"]);
    assert!(!a.erased(&held.id) && ids.iter().all(|i| a.stored(i).is_none()));
    assert_eq!(a.admitted(), Vec::<String>::new());
}

/// The ack was lost: the device sends the same again, and it is answered as before. Another device that had
/// decided the same, without knowing, is told that it is done.
#[test]
fn held_erase_lost_ack_idempotent() {
    for twice in [false, true] {
        let a = Account::new();
        let held = if twice { a.held_twice() } else { a.held_switch() };
        let again = |a: &Account| {
            if twice {
                unit(vec![a.erase(&whole(&held)), a.erase(&lineage(&held))])
            } else {
                vec![a.erase(&lineage(&held))]
            }
        };
        let ops = again(&a);
        let first = a.push(2, ops.clone());
        assert!(first.iter().all(|r| r.error.is_none() && r.seq.is_some()), "{first:?}");
        assert!(a.erased(&held.id));
        let state = a.state();
        assert_eq!(a.push(2, ops.clone()), first, "the same answer");
        assert_eq!(a.push_back(ops), first, "as a restore copy too");
        assert_eq!(a.state(), state, "and nothing else happened");

        let other = again(&a);
        let ids: Vec<String> = other.iter().map(|o| o.id.clone()).collect();
        assert!(codes(&a.push(3, other)).iter().all(|c| c == "ok"));
        assert!(ids.iter().all(|i| a.stored(i).is_some()), "kept as a decision about what is gone");
        // one item of it is enough: nothing is left to delete
        assert_eq!(a.codes(3, vec![a.erase(&whole(&held))]), ["ok"]);
        assert!(a.erased(&held.id));
        assert_eq!(a.admitted(), std::slice::from_ref(&held.id), "deleted once");
        let ledger = a.ledger();
        assert!(!ledger.quarantined && !ledger.items.iter().any(|i| i.op_id == held.id));
    }
}

/// Another device let the change in, or placed it, first: it is history, and the answer says so. So does one
/// about a change that was never held, or was held only after it had counted; setting it aside again doesn't
/// undo that.
#[test]
fn erase_refused_when_applied_first() {
    let a = Account::new();
    let refused = |what: &str, item: &str| {
        let state = a.state();
        assert_eq!(a.codes(2, vec![a.erase(item)]), [ALREADY_APPLIED], "{what}");
        assert_eq!(a.state(), state, "{what}: nothing is kept of it");
    };
    let placed = a.held_switch();
    let rep = a.placement(2, &lineage(&placed));
    let mut by = a.resolve(&lineage(&placed), "replaced");
    by.payload["by"] = json!([rep.id]);
    let rep_id = rep.id.clone();
    assert_eq!(a.codes(3, unit(vec![rep, by])), ["ok", "ok"]);
    refused("placed", &lineage(&placed));
    refused("the switch in its place", &whole(&a.stored(&rep_id).unwrap()));
    a.take(3, a.resolve(&lineage(&placed), "discard"));
    refused("placed, then set aside", &lineage(&placed));

    let plain = a.take(2, a.switch(2));
    refused("never held", &whole(&plain));
    refused("never held, by an item it doesn't have", &lineage(&plain));

    let folded = a.take(2, a.switch(4));
    let remap = a.held_remap(json!({}));
    assert!(a.ledger().never_applied.contains(&remap.id));
    a.take(3, a.resolve(&whole(&remap), "apply"));
    refused("let in on another device", &whole(&remap));
    a.take(3, a.resolve(&whole(&remap), "hold"));
    refused("let in, then on hold", &whole(&remap));
    assert!(a.stored(&folded.id).is_some());

    // member 4 becomes two people with a remap that is let in later: the switch to 4 folded until then
    let split = {
        let mut o = a.remap(81, 5, &[2, 3], json!({}));
        let seen = crate::oplog::max_seq(&a.f.s.db.read(Class::Other), &o.scope).unwrap();
        let folded = a.take(2, a.switch(5));
        o.seen_seq = seen;
        let o = a.take(3, o);
        a.take(3, a.resolve(&whole(&o), "apply"));
        assert!(a.ledger().items.iter().any(|i| i.item_id == lineage(&folded)), "precondition: held afterwards");
        folded
    };
    refused("counted before it was held", &lineage(&split));
    assert_eq!(a.admitted(), Vec::<String>::new());
}

/// The device knew of one reason the change waits, and there are two: what the person confirmed was not all
/// of it. Nor is it an erase of one change if anything else is in the unit.
#[test]
fn erase_missing_late_lineage_item_refused() {
    let a = Account::new();
    let other = a.held_switch();
    let held = a.held_twice();
    let (w, l) = (whole(&held), lineage(&held));
    let mixed = |ops: Vec<Op>| {
        let state = a.state();
        let answers = a.codes(2, ops);
        assert_eq!(a.state(), state, "{answers:?}: nothing is kept of it");
        assert!(!answers.iter().any(|c| c == "ok" || c == ALREADY_APPLIED), "{answers:?}");
        answers
    };
    assert_eq!(mixed(vec![a.erase(&w)]), ["forbidden"]);
    assert_eq!(mixed(vec![a.erase(&l)]), ["forbidden"]);
    assert_eq!(mixed(vec![a.erase(&w), a.erase(&l)]), ["forbidden", "forbidden"], "together, but not as a unit");
    mixed(unit(vec![a.erase(&w), a.erase(&w)]));
    mixed(unit(vec![a.erase(&w), a.erase(&item_id(&held.id, &Part::Unsettled))]));
    mixed(unit(vec![a.erase(&w), a.erase(&l), a.erase(&item_id(&held.id, &Part::Unsettled))]));
    mixed(unit(vec![a.erase(&w), a.erase(&l), a.erase(&lineage(&other))]));
    mixed(unit(vec![a.erase(&lineage(&other)), a.erase(&w)]));
    mixed(unit(vec![a.erase(&lineage(&other)), a.erase(&lineage(&other))]));
    // the last op is no erase, or decides otherwise: no erase of it may be left waiting to be judged
    mixed(unit(vec![a.erase(&w), a.erase(&l), a.op("member.set", 1, Some(member(2)), json!({"name": "x"}))]));
    mixed(unit(vec![a.erase(&w), a.resolve(&l, "discard")]));
    mixed(unit(vec![a.resolve(&w, "hold"), a.erase(&w), a.erase(&l)]));
    // an op of the unit that is stored already is no part of it: a unit may name one and leave it out
    let mut one = a.erase(&lineage(&other));
    one.unit = vec![one.id.clone(), held.id.clone()];
    mixed(vec![one]);
    // nor does a stored op stand for the erase that is sent under its id
    let mut posing = a.erase(&l);
    posing.id = other.id.clone();
    for order in [[0, 1], [1, 0]] {
        let pair = [posing.clone(), a.erase(&w)];
        let ops = unit(order.iter().map(|n| pair[*n].clone()).collect());
        let state = a.state();
        assert!(a.codes(2, ops).contains(&"forbidden".into()));
        assert_eq!(a.state(), state);
    }
    assert_eq!(a.admitted(), Vec::<String>::new());

    let both = unit(vec![a.erase(&l), a.erase(&w)]);
    assert_eq!(a.codes(2, both), ["ok", "ok"], "all of it, in any order");
    assert_eq!(a.admitted(), [held.id]);
}

/// A ledger that doesn't match its own seal says nothing about what was applied: no erase is taken on it.
#[test]
fn a_quarantined_ledger_admits_no_erase() {
    let a = Account::new();
    let held = a.held_switch();
    let conn = a.f.s.db.write(Class::Other);
    conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash = 'x'", []).unwrap();
    drop(conn);
    let erase = a.erase(&lineage(&held));
    let answer = a.push(2, vec![erase.clone()]).remove(0).error.expect("refused");
    assert_eq!((answer.code.as_str(), answer.message.contains("being checked")), ("forbidden", true), "{answer:?}");
    assert!(a.ledger().quarantined && a.stored(&erase.id).is_none() && !a.erased(&held.id));
    assert_eq!(a.admitted(), Vec::<String>::new());
    // it stays so until it is repaired, and a device can ask as often as it likes: no answer reads the whole log
    let loads = || (crate::held::whole_loads_for_test(), crate::held::locked_loads_for_test());
    let before = loads();
    for _ in 0..3 {
        assert_eq!(a.codes(2, vec![a.erase(&lineage(&held)), a.erase(&whole(&held))]), ["forbidden"; 2]);
    }
    assert_eq!(loads(), before);
}

/// What is refused without the log doesn't open a copy of the database to read it: a server on which held review is
/// off, and a push that is too big for any device to have sent it.
#[test]
fn a_push_that_is_refused_anyhow_reads_nothing_ahead() {
    let taken = || crate::db::SNAPSHOTS_TAKEN.get();
    let a = Account::new();
    let held = a.held_switch();
    let before = taken();
    let many = (0..=4 * chorus_core::sync::BATCH_OPS).map(|_| a.erase(&lineage(&held))).collect();
    assert!(a.codes(2, many).iter().all(|c| c == "rate_limited"));
    assert_eq!(taken(), before, "too big");
    let erase = a.erase(&lineage(&held));
    let _off = crate::held::disable_ident3_for_test();
    assert_eq!(a.codes(2, vec![erase.clone()]), ["upgrade_required"]);
    assert_eq!(taken(), before, "off");
    drop(_off);
    assert_eq!(a.codes(2, vec![erase]), ["ok"]);
    assert_eq!(taken(), before + 1, "precondition: it is counted");
}

/// The one frame in the queue: the ack of a push.
fn ack_in(queue: &queue::Queue, rx: &mut mpsc::UnboundedReceiver<queue::Queued>) -> Vec<AckResult> {
    let counters = queue.counters();
    let (item, written) = rx.try_recv().expect("one ack").take(&counters);
    written();
    let Outgoing::Sync(frame) = item else { panic!("an ack frame") };
    let Frame::Ack { results, .. } = *frame else { panic!("an ack frame") };
    results
}

/// One turn of a socket of `device`, as the socket loop runs it, and the ack it got.
async fn turn(a: &Account, account: u8, device: u8, batch: &str, ops: Vec<Op>) -> Vec<AckResult> {
    let gone = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut session = SocketSession::new(Unsigned::take(&a.f.s, format!("{batch}-{device}")).unwrap(), gone);
    session.me = Some(ingest::Session {
        caps: [CAP_IDENT2, CAP_IDENT3, CAP_IDENT4].map(String::from).to_vec(),
        account_id: id(account),
        device_id: id(device),
        sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
    });
    let (queue, mut rx) = queue::Queue::new(0, 0);
    let frame = Frame::Push { batch: batch.into(), ops, restore: false };
    let done = work_on(a.f.s.clone(), Class::Ingest, WorkLane::Write, queue.clone(), session, Some(frame)).await;
    done.unwrap().expect("it was wanted").1.unwrap();
    ack_in(&queue, &mut rx)
}

/// Deleting for good must not keep other people waiting: the long part, reading the whole log, is done before the
/// push has its turn to write, and a push takes so few changes that others get in between it and the next one.
#[tokio::test(flavor = "current_thread")]
async fn others_write_while_and_between_pushes_that_delete_for_good() {
    let a = Account::bare(true);
    a.take(2, a.remap(70, 1, &[2, 3], json!({})));
    a.f.s.ident3_for_test.store(true, Relaxed);
    let held: Vec<Op> = (0..12).map(|_| a.held_switch()).collect();
    let theirs = || {
        let at = BASE + a.next.get() as i64;
        let mut o =
            a.op("front.change", 1, Some(id(9)), json!({"action": "switch", "effective_at": at, "entries": []}));
        o.scope = format!("account:{}", id(9));
        o
    };
    let wait = std::time::Duration::from_secs(20);

    // while it reads
    let gate = test_hooks::Gate::new();
    const AHEAD: &str = "a push that reads the whole log";
    *test_hooks::HOLD_AHEAD.lock().unwrap() = Some((AHEAD.into(), gate.clone()));
    let first = turn(&a, 1, 2, AHEAD, held.iter().map(|o| a.erase(&lineage(o))).collect());
    let other = async {
        gate.entered.notified().await;
        let got = tokio::time::timeout(wait, turn(&a, 9, 4, "theirs", vec![theirs()])).await;
        gate.release();
        got
    };
    let (first, other) = tokio::join!(first, other);
    *test_hooks::HOLD_AHEAD.lock().unwrap() = None;
    assert_eq!(codes(&other.expect("another account's switch waited for the log to be read")), ["ok"]);
    let first = codes(&first);
    assert_eq!(first, [vec!["ok"; 8], vec!["rate_limited"; 4]].concat(), "so many, and the rest later");

    // between this push and the next: theirs came while the first had its turn, and the device doesn't wait at all
    const BATCH: &str = "a push that deletes for good";
    let gate = test_hooks::Gate::new();
    *test_hooks::HOLD_PUSH.lock().unwrap() = Some((BATCH.into(), gate.clone()));
    let (switch, last) = (theirs(), a.erase(&lineage(&held[10])));
    let first = turn(&a, 1, 2, BATCH, vec![a.erase(&lineage(&held[8])), a.erase(&lineage(&held[9]))]);
    let others = async {
        gate.entered.notified().await;
        let next = async {
            tokio::task::yield_now().await;
            gate.release();
            turn(&a, 1, 3, "the next push", vec![last.clone()]).await
        };
        tokio::join!(turn(&a, 9, 4, "theirs again", vec![switch.clone()]), next)
    };
    let (_, (other, next)) = tokio::time::timeout(wait, async { tokio::join!(first, others) }).await.unwrap();
    *test_hooks::HOLD_PUSH.lock().unwrap() = None;
    assert_eq!((codes(&other), codes(&next)), (vec!["ok".to_string()], vec!["ok".to_string()]));
    let stored = |o: &Op| a.stored(&o.id).unwrap().seq.unwrap();
    assert!(stored(&switch) < stored(&last), "theirs came first");
}

/// The new members of a remap are ordinary ops that name it: it can be set aside, not deleted.
#[test]
fn erase_of_remap_with_heirs_refused() {
    let a = Account::new();
    let heir = a.take(3, a.op("member.create", 1, Some(member(6)), json!({"name": "m6"})));
    let remap = a.held_remap(json!({"companion_ids": [heir.id]}));
    let state = a.state();
    assert_eq!(a.codes(2, vec![a.erase(&whole(&remap))]), ["forbidden"]);
    assert_eq!(a.state(), state);
    a.take(2, a.resolve(&whole(&remap), "discard"));
    assert_eq!(a.codes(2, vec![a.erase(&whole(&remap))]), ["forbidden"], "set aside");
    // the same remap without them can
    let a = Account::new();
    let remap = a.held_remap(json!({}));
    assert_eq!(a.codes(2, vec![a.erase(&whole(&remap))]), ["ok"]);
    assert_eq!(a.admitted(), [remap.id]);
}

/// A remap whose edits the server makes can be deleted until they are made. They are made when it is
/// applied, and when it is set aside but its edits kept; also if making them failed and is still to be done.
#[test]
fn erase_of_plan_only_remap_refused_after_release() {
    let a = Account::new();
    let remap = a.held_remap(plan());
    a.take(2, a.resolve(&whole(&remap), "discard"));
    assert_eq!(a.codes(2, vec![a.erase(&whole(&remap))]), ["ok"], "set aside with its edits");
    assert_eq!(a.admitted(), [remap.id]);

    for fails in [false, true] {
        let a = Account::new();
        let remap = a.held_remap(plan());
        if fails {
            let conn = a.f.s.db.write(Class::Other);
            conn.execute_batch(
                "CREATE TRIGGER no_records BEFORE INSERT ON op WHEN NEW.kind = 'remap.unpacked'
                 BEGIN SELECT RAISE(ABORT, 'no'); END",
            )
            .unwrap();
        }
        let mut release = a.resolve(&whole(&remap), "discard");
        release.payload["companion_action"] = json!("release");
        a.take(2, release);
        let made: i64 =
            a.f.s
                .db
                .read(Class::Other)
                .query_row("SELECT count(*) FROM op WHERE kind = 'remap.unpacked'", [], |r| r.get(0))
                .unwrap();
        assert_eq!(made == 0, fails);
        let state = a.state();
        assert_eq!(a.codes(2, vec![a.erase(&whole(&remap))]), ["forbidden"], "its edits are history: {fails}");
        assert_eq!(a.state(), state);
        assert_eq!(a.admitted(), Vec::<String>::new());
    }

    let a = Account::new();
    let remap = a.held_remap(plan());
    a.take(2, a.resolve(&whole(&remap), "apply"));
    assert_eq!(a.codes(2, vec![a.erase(&whole(&remap))]), [ALREADY_APPLIED]);
}

/// Without held review on this server nothing judges an erase, so none is stored, as an ordinary push or as a
/// restore copy: no success, no marker, no decision left behind. The device keeps it and sends it again
/// later. (One that is admitted and can't be carried out: `held_purge.rs`.)
#[test]
fn unadmitted_erase_refused_cap_off() {
    let a = Account::new();
    let (one, two) = (a.held_switch(), a.held_twice());
    let _off = crate::held::disable_ident3_for_test();
    let state = a.state();
    let answers = a.push(2, vec![a.erase(&lineage(&one))]);
    assert_eq!(codes(&answers), [UPGRADE_REQUIRED]);
    assert!(!answers[0].error.as_ref().unwrap().retry, "kept on the device until a later welcome");
    let both = unit(vec![a.erase(&whole(&two)), a.erase(&lineage(&two))]);
    assert_eq!(a.codes(2, both), [UPGRADE_REQUIRED, UPGRADE_REQUIRED]);
    assert_ne!(codes(&a.push_back(vec![a.erase(&lineage(&one))])), ["ok"]);
    assert_eq!(a.state(), state);
    assert_eq!(a.admitted(), Vec::<String>::new());
}

/// After a restore a device pushes back the erase it once made. On this branch the change was not deleted:
/// a copy is no decision (D-544), in the window or after it. If the change is deleted here too, all is well.
#[test]
fn restore_push_erase_of_unmarked_op_refused() {
    for open in [true, false] {
        let a = Account::new();
        let (held, two) = (a.held_switch(), a.held_twice());
        if open {
            crate::reconcile::start(&a.f.s.db.write(Class::Other), crate::now_ms()).unwrap();
        }
        let state = a.state();
        assert_eq!(codes(&a.push_back(vec![a.erase(&lineage(&held))])), ["forbidden"], "{open}");
        let both = unit(vec![a.erase(&whole(&two)), a.erase(&lineage(&two))]);
        assert_eq!(codes(&a.push_back(both)), ["forbidden", "forbidden"], "{open}");
        assert_eq!(a.state(), state);
        assert_eq!(a.admitted(), Vec::<String>::new());

        assert_eq!(a.codes(2, vec![a.erase(&lineage(&held))]), ["ok"]);
        let copy = a.erase(&lineage(&held));
        assert_eq!(codes(&a.push_back(vec![copy.clone()])), ["ok"], "{open}: it is deleted here");
        assert!(a.stored(&copy.id).is_some());
        assert_eq!(a.admitted(), [held.id]);
    }
}

/// A placement made offline for a change that was deleted for good meanwhile: refused by a code of its own,
/// with the decision it came with. One for a change an operator purged is not told that, and a restore
/// copy of an old placement is kept, as every op that was taken once.
#[test]
fn replacement_naming_erased_op_refused() {
    let a = Account::new();
    let (held, purged) = (a.held_switch(), a.held_switch());
    assert_eq!(a.codes(2, vec![a.erase(&lineage(&held))]), ["ok"]);
    let state = a.state();
    let rep = a.placement(2, &lineage(&held));
    let mut by = a.resolve(&lineage(&held), "replaced");
    by.payload["by"] = json!([rep.id]);
    let copy = rep.clone();
    let answers = a.push(3, unit(vec![rep.clone(), by.clone()]));
    assert_eq!(codes(&answers), [ALREADY_ERASED, "unit_refused"]);
    assert_eq!(a.codes(3, unit(vec![by, rep])), ["unit_refused", ALREADY_ERASED]);
    // named among others, and by whichever of its items
    let mut both = a.placement(2, &whole(&held));
    both.payload["replaces"] = json!([lineage(&purged), whole(&held)]);
    assert_eq!(a.codes(3, vec![both]), [ALREADY_ERASED]);
    assert_eq!(a.state(), state);

    a.f.s
        .db
        .write(Class::Other)
        .execute("UPDATE op SET payload = '{\"purged\":true}' WHERE id = ?1", [&purged.id])
        .unwrap();
    assert_eq!(a.codes(3, vec![a.placement(2, &lineage(&purged))]), ["ok"]);
    crate::reconcile::start(&a.f.s.db.write(Class::Other), crate::now_ms()).unwrap();
    assert_eq!(codes(&a.push_back(vec![copy])), ["ok"]);
}

/// The marker is only ever written by the server's own erase. A device that pushes a marked tombstone back
/// to a restored server is refused: for an op the server lacks, so that the content another device has can
/// still come, and of any kind, since every device would drop its copy on the marker's word.
#[test]
fn a_pushed_marker_is_never_stored() {
    for open in [true, false] {
        let a = Account::new();
        if open {
            crate::reconcile::start(&a.f.s.db.write(Class::Other), crate::now_ms()).unwrap();
        }
        let held = a.held_switch();
        let content = a.switch(1);
        for mut o in [content.clone(), a.remap(82, 2, &[4], json!({})), a.resolve(&lineage(&held), "hold")] {
            o.payload = chorus_core::op::held_erased_payload();
            let state = a.state();
            assert_ne!(codes(&a.push_back(vec![o.clone()])), ["ok"], "{} {open}", o.kind);
            assert_ne!(a.codes(2, vec![o]), ["ok"]);
            assert_eq!(a.state(), state);
        }
        // for an op the server has, it is a copy like any other: the content stays
        let mut o = held.clone();
        o.payload = chorus_core::op::held_erased_payload();
        assert_eq!(codes(&a.push_back(vec![o])), ["ok"]);
        assert_eq!(a.stored(&held.id).unwrap().payload, held.payload);
        assert_eq!(codes(&a.push_back(vec![content.clone()])), ["ok"]);
        assert_eq!(a.stored(&content.id).unwrap().payload, content.payload);
    }
    // whoever writes a new row
    let a = Account::new();
    let mut o = a.held_switch();
    o.id = new_id(9_999, [1; 10]);
    o.payload = chorus_core::op::held_erased_payload();
    let conn = a.f.s.db.write(Class::Other);
    for restored in [false, true] {
        assert!(crate::oplog::insert(&conn, &o, false, restored).is_err());
    }
}

/// Every way an erase can arrive, against every state its change can be in: one answer, from one place.
#[test]
fn every_caller_gets_the_one_answer_about_every_change() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum By {
        /// One op on its own, from either device.
        Alone,
        /// In a unit with an erase of another item the change does not have.
        Unit,
        /// A restore copy, the window open or closed.
        CopyOpen,
        CopyClosed,
        /// The server acting for the account (`ingest::op_as`, what the REST handlers call).
        Server,
        /// A device below the account's identity level.
        Below,
        CapOff,
    }
    use By::*;
    const F: &str = "forbidden";
    let callers = [Alone, Unit, CopyOpen, CopyClosed, Server, Below, CapOff];
    let rows: [(&str, [&str; 7]); 8] = [
        ("waiting", ["ok", F, F, F, "ok", UPGRADE_REQUIRED, UPGRADE_REQUIRED]),
        ("set aside", ["ok", F, F, F, "ok", UPGRADE_REQUIRED, UPGRADE_REQUIRED]),
        ("applied", [ALREADY_APPLIED, ALREADY_APPLIED, F, F, ALREADY_APPLIED, UPGRADE_REQUIRED, UPGRADE_REQUIRED]),
        ("named by a placement", [F, F, F, F, F, UPGRADE_REQUIRED, UPGRADE_REQUIRED]),
        ("erased", ["ok", "ok", "ok", "ok", "ok", UPGRADE_REQUIRED, UPGRADE_REQUIRED]),
        ("purged by the operator", [F, F, F, F, F, UPGRADE_REQUIRED, UPGRADE_REQUIRED]),
        ("unknown", [F, F, F, F, F, UPGRADE_REQUIRED, UPGRADE_REQUIRED]),
        ("another account's", [F, F, F, F, F, UPGRADE_REQUIRED, UPGRADE_REQUIRED]),
    ];
    for (what, want) in rows {
        for (by, want) in callers.into_iter().zip(want) {
            let a = Account::new();
            let held = a.held_switch();
            let mut item = lineage(&held);
            let write = |sql: &str, op: &str| {
                a.f.s.db.write(Class::Other).execute(sql, [op]).unwrap();
            };
            match what {
                "waiting" => {}
                "set aside" => drop(a.take(3, a.resolve(&item, "discard"))),
                "applied" => item = whole(&a.take(3, a.switch(2))),
                "named by a placement" => drop(a.take(3, a.placement(2, &item))),
                "erased" => assert_eq!(a.codes(3, vec![a.erase(&item)]), ["ok"]),
                "purged by the operator" => {
                    write("UPDATE op SET payload = '{\"purged\":true}' WHERE id = ?1", &held.id)
                }
                "unknown" => item = item_id(&new_id(5, [5; 10]), &Part::Lineage),
                "another account's" => write("UPDATE op SET scope = 'account:other' WHERE id = ?1", &held.id),
                _ => unreachable!(),
            }
            let before = a.admitted().len();
            if by == CopyOpen {
                crate::reconcile::start(&a.f.s.db.write(Class::Other), crate::now_ms()).unwrap();
            }
            let _off = (by == CapOff).then(crate::held::disable_ident3_for_test);
            let state = a.state();
            let erase = a.erase(&item);
            let got = match by {
                Alone | CapOff => a.codes(3, vec![erase]),
                Unit => {
                    let more = format!("{}#unsettled", item.split('#').next().unwrap());
                    a.codes(3, unit(vec![erase, a.erase(&more)]))
                }
                CopyOpen | CopyClosed => codes(&a.push_back(vec![erase])),
                Below => codes(&a.push_as(1, 3, &[], vec![erase], false)),
                Server => {
                    let conn = a.f.s.db.write(Class::Other);
                    let account = id(1);
                    let ack = ingest::op_as(
                        &conn,
                        &account,
                        ingest::SERVER_DEVICE,
                        "front.review_resolve",
                        &format!("account:{account}"),
                        None,
                        erase.payload,
                        BASE + 90_000,
                        None,
                    );
                    codes(&[ack.unwrap().0])
                }
            };
            assert!(got.iter().any(|c| c == want), "{what}, {by:?}: {got:?}, not {want}");
            assert_eq!(got.iter().any(|c| c == "ok"), want == "ok", "{what}, {by:?}: {got:?}");
            let may = want == "ok" && what != "erased";
            assert_eq!(a.admitted().len() - before, usize::from(may), "{what}, {by:?}");
            assert_eq!(a.state() == state, want != "ok", "{what}, {by:?}: a refused erase leaves nothing");
        }
    }
}

/// Judging an erase reads the account's whole log only when nothing else refuses it. A push reads it once for all
/// of its erases, admitted or refused, and before it takes the write lock.
#[test]
fn only_an_erase_that_nothing_refuses_reads_the_whole_log() {
    let a = Account::new();
    let applied = a.take(2, a.switch(2));
    let (one, two, set_aside) = (a.held_switch(), a.held_switch(), a.held_switch());
    a.take(2, a.placement(2, &lineage(&set_aside)));
    let remap = a.held_remap(plan());
    let mut release = a.resolve(&whole(&remap), "discard");
    release.payload["companion_action"] = json!("release");
    a.take(2, release);
    let cost = |ops: Vec<Op>| {
        let (before, locked) = (crate::held::whole_loads_for_test(), crate::held::locked_loads_for_test());
        let answers = a.codes(2, ops);
        assert_eq!(crate::held::locked_loads_for_test(), locked, "none under the write lock");
        (answers, crate::held::whole_loads_for_test() - before)
    };
    for _ in 0..4 {
        let many: Vec<Op> = (0..8).map(|_| a.erase(&whole(&applied))).collect();
        assert_eq!(cost(many), (vec![ALREADY_APPLIED.to_string(); 8], 0));
    }
    assert_eq!(cost(vec![a.erase(&whole(&one))]), (vec!["forbidden".into()], 0), "not the reason it waits");
    assert_eq!(cost(vec![a.erase(&whole(&remap))]), (vec!["forbidden".into()], 0), "its edits are made");
    // whether another op names it is asked of every op
    assert_eq!(cost(vec![a.erase(&lineage(&set_aside))]), (vec!["forbidden".into()], 1));
    let named: Vec<Op> = (0..8).map(|_| a.erase(&lineage(&set_aside))).collect();
    assert_eq!(cost(named), (vec!["forbidden".into(); 8], 1), "nor many of them more than one");
    assert_eq!(cost(vec![a.erase(&lineage(&one)), a.erase(&lineage(&two))]), (vec!["ok".into(); 2], 1));
}

/// What the whole log said counts as long as the log is what was read. An op that came since may name any change,
/// whoever sent it and in this push or not; and a purge or a restore window takes from what may be deleted.
#[test]
fn an_answer_from_the_whole_log_is_not_used_once_the_log_moved() {
    let ident = [CAP_IDENT2, CAP_IDENT3, CAP_IDENT4];
    for what in ["nothing", "named", "a purge", "the fence", "the evidence", "another account"] {
        let a = Account::new();
        let (one, two) = (a.held_switch(), a.held_switch());
        let erases = [a.erase(&lineage(&one)), a.erase(&lineage(&two))];
        let ahead = ingest::PushErases::read_ahead(&a.f.s.db.read(Class::Other), &id(1), &erases).unwrap();
        match what {
            "named" => drop(a.take(3, a.placement(2, &lineage(&two)))),
            "a purge" => drop(crate::purge::bump_generation(&a.f.s.db.write(Class::Other)).unwrap()),
            "the fence" => {
                let conn = a.f.s.db.write(Class::Other);
                crate::held::advance_erase_fence(&conn, two.seq.unwrap()).unwrap();
            }
            // no op says so (a repair): the second change waits for one more reason, which its erase doesn't name
            "the evidence" => hold_twice(&a.f.s.db.write(Class::Other), &two),
            "another account" => {
                let mut theirs = a.op("front.change", 1, Some(id(9)), a.switch(1).payload);
                (theirs.scope, theirs.payload["entries"]) = (format!("account:{}", id(9)), json!([]));
                assert_eq!(codes(&a.push_as(9, 4, &ident, vec![theirs], false)), ["ok"]);
            }
            _ => {}
        }
        let conn = a.f.s.db.write(Class::Other);
        let sess = ingest::Session {
            caps: ident.iter().map(|c| c.to_string()).collect(),
            account_id: id(1),
            device_id: id(2),
            sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
        };
        let locked = crate::held::locked_loads_for_test();
        let answers = erases.map(|o| {
            let push = ingest::InPush { erases: &ahead, unit: None };
            let ack = ingest::accept_uncounted(&conn, &sess, o, BASE + 90_000, false, push).unwrap().0;
            codes(&[ack]).remove(0)
        });
        let want = match what {
            "named" | "the evidence" => ["ok", "forbidden"],
            // (the fence: from a restored copy, up to the second change)
            "the fence" => ["forbidden", "forbidden"],
            _ => ["ok", "ok"],
        };
        assert_eq!(answers, want, "{what}");
        let again = crate::held::locked_loads_for_test() - locked;
        assert_eq!(again, u64::from(!["nothing", "another account"].contains(&what)), "{what}: read again, once");
    }
}

/// The same inside one push. Its own deletions leave the answer standing; any other op of the account that the
/// ledger reads doesn't. Under the lock the log is read once, and what would need it again comes in the
/// next push.
#[test]
fn an_op_between_two_erases_of_a_push_is_not_missed() {
    let a = Account::new();
    let held: Vec<Op> = (0..5).map(|_| a.held_switch()).collect();
    let erase = |n: usize| a.erase(&lineage(&held[n]));
    let loads = || (crate::held::whole_loads_for_test(), crate::held::locked_loads_for_test());
    let before = loads();
    let last = [erase(2), erase(3)];
    let names = a.placement(2, &lineage(&held[4]));
    let push = vec![erase(0), names, erase(4), erase(1), a.switch(4), last[0].clone(), last[1].clone()];
    let answers = a.push(2, push);
    assert_eq!(codes(&answers), ["ok", "ok", "forbidden", "ok", "ok", "rate_limited", "rate_limited"]);
    let later = answers[5].error.as_ref().unwrap();
    assert!(later.retry && later.retry_after_ms.is_some_and(|ms| ms > 0), "{later:?}");
    assert_eq!((loads().0 - before.0, loads().1 - before.1), (2, 1));
    assert_eq!(a.codes(2, last.to_vec()), ["ok", "ok"], "as they were, in the next push");
}

/// A refused decision is taken back, and the next op gets its seq. What was read while it was stored must not
/// take that op for it: not if the whole log refused the decision, nor if something else did after it was admitted.
#[test]
fn an_answer_read_inside_a_refused_unit_does_not_hide_the_next_op() {
    for by_the_log in [true, false] {
        let a = Account::new();
        let other = a.held_switch();
        let held = a.held_twice();
        let conn = a.f.s.db.write(Class::Other);
        if by_the_log {
            // (stored without a fold, which would end `held_twice`)
            let mut names = a.placement(2, &whole(&held));
            (names.account_id, names.device_id) = (Some(id(1)), Some(id(3)));
            (names.occurred_at, names.received_at) = (Some(BASE), Some(BASE));
            crate::oplog::insert(&conn, &names, false, false).unwrap();
        }
        let push = ingest::PushErases::default();
        let sess = ingest::Session {
            caps: [CAP_IDENT2, CAP_IDENT3, CAP_IDENT4].map(String::from).to_vec(),
            account_id: id(1),
            device_id: id(2),
            sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
        };
        let both = unit(vec![a.erase(&whole(&held)), a.erase(&lineage(&held))]);
        let seq = crate::oplog::max_seq(&conn, &other.scope).unwrap();
        let locked = crate::held::locked_loads_for_test();
        let undone = crate::db::savepoint(&conn, "refused", || -> anyhow::Result<()> {
            let group = ingest::EraseGroup::of(&both);
            let mut answers = Vec::new();
            for o in &both {
                let push = ingest::InPush { erases: &push, unit: Some(&group) };
                answers.push(ingest::accept_uncounted(&conn, &sess, o.clone(), BASE + 90_000, false, push)?.0);
            }
            assert_eq!(codes(&answers), if by_the_log { ["ok", "forbidden"] } else { ["ok", "ok"] });
            anyhow::bail!("refused after all")
        });
        assert_eq!(undone.unwrap_err().to_string(), "refused after all");
        assert_eq!(crate::held::locked_loads_for_test() - locked, 1, "precondition: the whole log was asked");
        assert_eq!(crate::oplog::max_seq(&conn, &other.scope).unwrap(), seq);
        let one = |o: Op| {
            let push = ingest::InPush { erases: &push, unit: None };
            codes(&[ingest::accept_uncounted(&conn, &sess, o, BASE + 91_000, false, push).unwrap().0]).remove(0)
        };
        assert_eq!(one(a.placement(2, &lineage(&other))), "ok");
        assert_ne!(one(a.erase(&lineage(&other))), "ok", "it is named now (by the log: {by_the_log})");
        drop(conn);
        assert_eq!(a.codes(2, vec![a.erase(&lineage(&other))]), ["forbidden"]);
    }
}

/// One push deletes so many changes and no more: each is folded and signed while nobody else can write. The rest
/// is held whole, unit by unit, nothing of it is stored, and it is taken as it is in the pushes after.
#[test]
fn a_push_deletes_so_many_and_holds_the_rest_whole() {
    let a = Account::new();
    let held: Vec<Op> = (0..60).map(|_| a.held_switch()).collect();
    let mut push: Vec<Op> = held.iter().map(|o| a.erase(&lineage(o))).collect();
    // two parts (one of them names nothing it is held by): held like the others, not refused
    let parts = unit(vec![a.erase(&lineage(&held[59])), a.erase(&whole(&held[59]))]);
    push.splice(59.., parts.clone());
    let rename = a.op("member.set", 1, Some(member(5)), json!({"name": "after"}));
    push.push(rename.clone());
    assert_eq!(push.len(), 62);

    let answers = a.push(2, push.clone());
    let got = codes(&answers);
    assert_eq!(got[..8], vec!["ok"; 8]);
    assert_eq!(got[8..59], vec!["rate_limited"; 51]);
    assert_eq!(got[59..61], ["unit_waiting", "rate_limited"]);
    assert_eq!(got[61], "ok", "what deletes nothing goes on");
    for held in &answers[8..61] {
        let error = held.error.as_ref().unwrap();
        assert!(error.retry && error.retry_after_ms.is_some_and(|ms| ms > 0), "{error:?}");
        assert!(a.stored(&held.id).is_none());
    }
    assert!(held[..8].iter().all(|o| a.erased(&o.id)) && !held[8..].iter().any(|o| a.erased(&o.id)));

    // the last push has room for the unit
    for from in (8..56).step_by(8) {
        assert_eq!(a.codes(2, push[from..from + 8].to_vec()), ["ok"; 8]);
    }
    let rest = a.codes(2, push[56..].to_vec());
    assert_eq!(rest[..3], ["ok"; 3]);
    assert_eq!(rest[3..], ["unit_refused", "forbidden", "ok"], "judged now, and it was not what waits");
    assert_eq!(a.admitted().len(), 59);
}

/// An erase that waited on its device (kept back, or offline) while the person decided about the change again:
/// their later word stands, and the change stays as it is. Later is by the clock that orders decisions, not
/// by arrival; an erase made after it deletes the change.
#[test]
fn an_erase_from_before_a_later_decision_is_refused() {
    let resolutions = ["hold", "discard"];
    for later in resolutions {
        let a = Account::new();
        let held = a.held_switch();
        a.take(2, a.resolve(&lineage(&held), "discard"));
        let erase = a.erase(&lineage(&held));
        // the server can't take it yet, and the device keeps it
        assert_eq!(codes(&a.push_as(1, 2, &[], vec![erase.clone()], false)), [UPGRADE_REQUIRED]);
        a.take(3, a.resolve(&lineage(&held), later));
        let state = a.state();
        assert_eq!(a.codes(2, vec![erase.clone()]), ["forbidden"], "{later} after it");
        let text = a.push(2, vec![erase]).remove(0).error.unwrap().message;
        assert!(text.contains("decided about this change again"), "{text}");
        assert_eq!(a.state(), state);
        assert_eq!(a.codes(2, vec![a.erase(&lineage(&held))]), ["ok"], "made after it");
    }

    // a decision from before the erase that only arrives after others is no later one
    let a = Account::new();
    let held = a.held_switch();
    let earlier = a.resolve(&lineage(&held), "hold");
    let erase = a.erase(&lineage(&held));
    a.take(3, earlier);
    assert_eq!(a.codes(2, vec![erase]), ["ok"]);

    // at one clock the smaller id stands, as for every decision
    for (n, want) in [(1, "forbidden"), (250, "ok")] {
        let a = Account::new();
        let held = a.held_switch();
        let mut hold = a.resolve(&lineage(&held), "hold");
        let mut erase = a.erase(&lineage(&held));
        erase.hlc = hold.hlc;
        (hold.id, erase.id) = (new_id(9_000, [n; 10]), new_id(9_000, [100; 10]));
        a.take(3, hold);
        assert_eq!(a.codes(2, vec![erase]), [want], "{n}");
    }

    // about any of its reasons, and for every erase of the group
    let a = Account::new();
    let held = a.held_twice();
    let both = unit(vec![a.erase(&whole(&held)), a.erase(&lineage(&held))]);
    // (written as stored: the next op that is stored would fold the second reason away)
    let mut hold = a.resolve(&whole(&held), "hold");
    hold.hlc = both[1].hlc;
    hold.id = new_id(1, [0; 10]);
    let conn = a.f.s.db.write(Class::Other);
    (hold.account_id, hold.device_id) = (Some(id(1)), Some(id(3)));
    (hold.occurred_at, hold.received_at) = (Some(BASE), Some(BASE));
    crate::oplog::insert(&conn, &hold, false, false).unwrap();
    drop(conn);
    assert_eq!(a.codes(2, both), ["unit_refused", "forbidden"]);
    assert!(!a.erased(&held.id));

    // one the operator purged no longer says what it was about: nobody can tell, so an older erase is refused
    let a = Account::new();
    let (held, other) = (a.held_switch(), a.held_switch());
    let erase = a.erase(&lineage(&held));
    let decision = a.take(3, a.resolve(&lineage(&other), "hold"));
    let purge = "UPDATE op SET payload = '{\"purged\":true}' WHERE id = ?1";
    a.f.s.db.write(Class::Other).execute(purge, [&decision.id]).unwrap();
    assert_eq!(a.codes(2, vec![erase]), ["forbidden"]);
    assert_eq!(a.codes(2, vec![a.erase(&lineage(&held))]), ["ok"]);
}

/// The record that a remap's edits were made may be purged by the operator. The edits stay history: the remap
/// can't be deleted, whatever is decided about it since.
#[test]
fn erase_of_a_remap_whose_record_was_purged_is_refused() {
    let a = Account::new();
    let remap = a.held_remap(plan());
    let mut release = a.resolve(&whole(&remap), "discard");
    release.payload["companion_action"] = json!("release");
    a.take(2, release);
    let made =
        a.f.s
            .db
            .write(Class::Other)
            .execute("UPDATE op SET payload = '{\"purged\":true}' WHERE kind = 'remap.unpacked'", [])
            .unwrap();
    assert_eq!(made, 1, "precondition: its edits were made");
    for decision in ["hold", "discard"] {
        a.take(2, a.resolve(&whole(&remap), decision));
        assert!(a.ledger().never_applied.contains(&remap.id), "precondition: the ledger alone would let it go");
        let state = a.state();
        assert_eq!(a.codes(2, vec![a.erase(&whole(&remap))]), ["forbidden"], "{decision}");
        assert_eq!(a.state(), state);
    }
}

/// Each refusal says what is so.
#[test]
fn a_change_the_operator_purged_is_refused_as_that() {
    let a = Account::new();
    let held = a.held_switch();
    let purge = "UPDATE op SET payload = '{\"purged\":true}' WHERE id = ?1";
    a.f.s.db.write(Class::Other).execute(purge, [&held.id]).unwrap();
    let state = a.state();
    let answer = a.push(2, vec![a.erase(&lineage(&held))]).remove(0).error.unwrap();
    assert_eq!((answer.code.as_str(), answer.retry), ("forbidden", false));
    assert!(answer.message.contains("operator already deleted"), "{}", answer.message);
    assert_eq!(a.state(), state);
}
