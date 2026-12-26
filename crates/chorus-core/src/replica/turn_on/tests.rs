//! The turn-on goes first (IDENTITY §8.2, D-551): what waits for it, when it is written, and that nothing
//! waits for ever.

use crate::identity::held::{self, Evidence, HOLDS_ON};
use crate::op::Op;
use crate::replica::held::tests::{
    account, acked, caught, device, evidence, kit, local_switch, ops_frame, scope, snapshot, welcome,
};
use crate::replica::{DeviceNow, NewOp, Replica};
use crate::sync::{AckError, AckResult, Egress, Frame, UPGRADE_REQUIRED};
use serde_json::{Value, json};

/// The pushes among `out`, as (batch, ops).
pub(in crate::replica) fn pushes(out: Vec<Frame>) -> Vec<(String, Vec<Op>)> {
    out.into_iter()
        .filter_map(|f| match f {
            Frame::Push { batch, ops, .. } => Some((batch, ops)),
            _ => None,
        })
        .collect()
}

pub(in crate::replica) fn kinds(ops: &[Op]) -> Vec<&str> {
    ops.iter().map(|o| o.kind.as_str()).collect()
}

/// The server takes a batch, its ops at the seqs from `seq` up.
pub(in crate::replica) fn take(r: &mut Replica, batch: &str, ops: &[Op], seq: i64) -> Vec<Frame> {
    let row = |(i, o): (usize, &Op)| AckResult {
        id: o.id.clone(),
        seq: Some(seq + i as i64),
        occurred_at: Some(o.device_at),
        received_at: Some(o.device_at),
        account_id: Some(account()),
        device_id: Some("tab".into()),
        error: None,
    };
    let results = ops.iter().enumerate().map(row).collect();
    r.on_frame(Frame::Ack { batch: batch.into(), results }, 10_000)
}

pub(in crate::replica) fn refuse(
    r: &mut Replica,
    batch: &str,
    ops: &[Op],
    error: impl Fn(&Op) -> AckError,
) -> Vec<Frame> {
    let row = |o: &Op| {
        let e = error(o);
        AckResult::err(o.id.clone(), &e.code, e.message, e.retry)
    };
    let results = ops.iter().map(row).collect();
    r.on_frame(Frame::Ack { batch: batch.into(), results }, 10_000)
}

pub(in crate::replica) fn write(
    r: &mut Replica,
    kind: &str,
    entity: Option<&str>,
    payload: Value,
    at: i64,
) -> (Op, Vec<Frame>) {
    let n = NewOp {
        kind: kind.into(),
        scope: scope(),
        entity_id: entity.map(str::to_string),
        payload,
        member_id: None,
        user_time: None,
    };
    let n_ops = r.store.ops.len() as u8;
    r.create(n, &DeviceNow { now: at, tz_offset_min: 0, mono: None, boot_id: None }, [n_ops; 10]).unwrap()
}

/// A `remap.create` payload: kit replaced by `to`, with `extra` keys.
pub(in crate::replica) fn remap_payload(to: &str, extra: Value) -> Value {
    let mut p = json!({"effective_at": 1000, "scope": "partial", "entries": [
        {"id": "e1", "from": [kit()], "to": [to], "mode": "recreated", "past": "heirs"}]});
    p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    p
}

pub(in crate::replica) fn planned(to: &str) -> Value {
    let edits = json!([{"kind": "member.archive", "entity_id": kit(), "payload": {}}]);
    remap_payload(to, json!({"plan": {"edits": edits, "trash": []}}))
}

fn id(n: u8) -> String {
    crate::id::new_id(1_700_000_000_000, [n; 10])
}

fn turns_on(o: &Op) -> bool {
    o.kind == "pref.set" && o.payload == json!({"device": "", "key": HOLDS_ON, "value": true})
}

/// A device updated while it had a member, a switch, a remap with a plan and a decision unsent.
fn queued() -> (Replica, Vec<Op>) {
    let mut r = device(true);
    let heir = id(1);
    let decision = json!({"review_id": held::item_id(&id(3), &held::Part::Whole), "resolution": "apply"});
    let ops = vec![
        write(&mut r, "member.create", Some(&heir), json!({"name": "Kb"}), 1000).0,
        local_switch(&mut r, 1001, 90),
        write(&mut r, "remap.create", Some(&id(2)), planned(&heir), 1002).0,
        write(&mut r, "front.review_resolve", None, decision, 1003).0,
        write(&mut r, "member.set", Some(&heir), json!({"name": "Kbb"}), 1004).0,
    ];
    (r, ops)
}

/// Nothing of the account's front or remaps leaves before the server has the turn-on, which goes in a push
/// of its own; everything else goes at once. Then they follow in the order they were made.
#[test]
fn holds_on_ack_barrier_before_queued_switch() {
    let before = [acked(1, 1, "member.create", Some(&kit()), json!({"name": "Kit"}))];
    // the answer to "is it on already" comes with the evidence, or, should none come, with the catch-up
    for by_evidence in [true, false] {
        let (mut r, ops) = queued();
        let out = pushes(r.on_frame(welcome("E", false, true), 5000));
        assert_eq!(kinds(&out[0].1), ["member.create"], "the rest waits: nobody has said yet whether it is on");
        assert_eq!(out.len(), 1);
        let first = out[0].clone();
        r.on_frame(ops_frame(&before), 5000);
        let mut out = Vec::new();
        if by_evidence {
            for f in crate::identity::held_wire::to_frames(&snapshot("E", &before), 512) {
                out.extend(r.on_frame(f, 5000));
            }
        } else {
            let digest = crate::sync::Digest::of([before[0].id.as_str()]);
            out = r.on_frame(Frame::Caught { scope: scope(), to: 1, digest }, 5000);
        }
        let out = pushes(out);
        assert_eq!(out.len(), 1, "by_evidence={by_evidence}");
        let (batch, on) = &out[0];
        assert!(on.len() == 1 && turns_on(&on[0]), "alone: {on:?}");
        assert_eq!(on[0].entity_id, None);
        // the member's ack lets its edit go, and still nothing that waits for the turn-on
        let out = pushes(take(&mut r, &first.0, &first.1, 2));
        assert_eq!(out.iter().flat_map(|(_, o)| kinds(o)).collect::<Vec<_>>(), ["member.set"]);
        // a switch made while waiting waits too
        let late = local_switch(&mut r, 5001, 91);
        let out = pushes(take(&mut r, batch, on, 3));
        let sent: Vec<Op> = out.into_iter().flat_map(|(_, o)| o).collect();
        let want = [&ops[1], &ops[2], &ops[3], &late].map(|o| o.id.clone());
        assert_eq!(sent.iter().map(|o| o.id.clone()).collect::<Vec<_>>(), want);
    }
}

/// An account whose held review is on (or that is quarantined) gets no second turn-on from its other devices,
/// and their switches go as soon as they know.
#[test]
fn an_account_that_has_it_on_is_not_turned_on_again() {
    for quarantined in [false, true] {
        let history = crate::replica::held::tests::history();
        let mut snap = snapshot("E", &history);
        if quarantined {
            snap.evidence = Evidence { quarantined: true, ..Evidence::default() };
        }
        let (mut r, ops) = queued();
        r.on_frame(welcome("E", false, true), 5000);
        let mut out = Vec::new();
        for f in crate::identity::held_wire::to_frames(&snap, 512) {
            out.extend(r.on_frame(f, 5000));
        }
        // the remap and the switch, though its catch-up is still on its way
        let sent: Vec<Op> = pushes(out).into_iter().flat_map(|(_, o)| o).collect();
        let want = [&ops[1].id, &ops[2].id, &ops[3].id];
        assert_eq!(sent.iter().map(|o| &o.id).collect::<Vec<_>>(), want, "{quarantined}");
        r.on_frame(ops_frame(&history), 5000);
        caught(&mut r, &history);
        // known from what it saved: the next connection waits for nothing
        r.disconnect();
        let out = pushes(r.on_frame(welcome("E", false, true), 6000));
        assert!(kinds(&out[0].1).contains(&"front.change"), "{quarantined}: {out:?}");
        assert!(!r.store.ops.values().any(|o| turns_on(o) && o.device_id.is_none()), "{quarantined}");
    }
}

/// The wait outlives the connection and the process: one turn-on is written, sent again until it is acked,
/// and never written twice.
#[test]
fn a_turn_on_not_yet_acked_is_sent_again_and_never_written_twice() {
    let (mut r, ops) = queued();
    r.on_frame(welcome("E", false, true), 5000);
    evidence(&mut r, &snapshot("E", &[]));
    let saved = r.take_record_changes();
    let mut r = Replica::restore("tab", 3, saved.meta, saved.ops, Some(saved.hlc_last));
    r.set_caps(vec![crate::sync::CAP_IDENT3.into()]);
    for _ in 0..2 {
        r.disconnect();
        let mut sent: Vec<Vec<Op>> =
            pushes(r.on_frame(welcome("E", false, true), 6000)).into_iter().map(|p| p.1).collect();
        for f in crate::identity::held_wire::to_frames(&snapshot("E", &[]), 512) {
            sent.extend(pushes(r.on_frame(f, 6000)).into_iter().map(|p| p.1));
        }
        assert!(turns_on(&sent[0][0]) && sent[0].len() == 1, "first and alone: {sent:?}");
        assert!(sent.iter().flatten().all(|o| o.id != ops[1].id), "the switch waits");
    }
    assert_eq!(r.store.ops.values().filter(|o| turns_on(o)).count(), 1);
}

/// Two devices turn it on at once: the server keeps both ops, the first is the account's turn-on, and both
/// devices' switches come after it.
#[test]
fn two_devices_write_holds_on_first_wins() {
    let mut log: Vec<Op> = Vec::new();
    let mut waiting = Vec::new();
    for node in [3, 4] {
        let mut r = Replica::new(if node == 3 { "tab" } else { "phone" }, node);
        r.set_caps(vec![crate::sync::CAP_IDENT3.into()]);
        let mine = local_switch(&mut r, 1001, node as u8);
        assert!(pushes(r.on_frame(welcome("E", false, true), 5000)).is_empty());
        // both read the evidence before either turn-on arrived
        let mut out = Vec::new();
        for f in crate::identity::held_wire::to_frames(&snapshot("E", &[]), 512) {
            out.extend(pushes(r.on_frame(f, 5000)));
        }
        waiting.push((r, mine, out.remove(0)));
        assert!(out.is_empty());
    }
    assert_ne!(waiting[0].2.1[0].id, waiting[1].2.1[0].id, "each its own op");
    let mut seq = 1;
    let mut later = Vec::new();
    for (r, mine, (batch, on)) in &mut waiting {
        assert!(turns_on(&on[0]));
        let out = pushes(take(r, batch, on, seq));
        log.push(Op { seq: Some(seq), account_id: Some(account()), ..on[0].clone() });
        seq += 1;
        assert_eq!(out[0].1[0].id, mine.id, "its switch follows its own turn-on");
        later.push(out[0].1[0].clone());
    }
    for o in later {
        log.push(Op { seq: Some(seq), account_id: Some(account()), ..o });
        seq += 1;
    }
    let ledger = held::fold(&account(), &log, &Evidence::default());
    assert_eq!((ledger.t_held, ledger.evidence.t_held_op.as_ref()), (Some(1), Some(&log[0].id)));
}

/// The server no longer lets this account in (its list shrank while the socket was open): what it refuses
/// for now stays in the outbox, is not sent again on this connection (no loop), and goes again after the
/// next Welcome. Ordinary switches go meanwhile, as for any account without held review.
#[test]
fn retryable_unlisted_refusal_resends_after_allow() {
    let unlisted =
        |_: &Op| AckError { code: UPGRADE_REQUIRED.into(), message: String::new(), retry: true, retry_after_ms: None };
    let (mut r, ops) = queued();
    let first = pushes(r.on_frame(welcome("E", false, true), 5000)).remove(0);
    let edit = pushes(take(&mut r, &first.0, &first.1, 1)).remove(0);
    take(&mut r, &edit.0, &edit.1, 2);
    let mut out = Vec::new();
    for f in crate::identity::held_wire::to_frames(&snapshot("E", &[]), 512) {
        out.extend(pushes(r.on_frame(f, 5000)));
    }
    let (batch, on) = out.remove(0);
    assert!(turns_on(&on[0]));
    let out = pushes(refuse(&mut r, &batch, &on, unlisted));
    let (batch, sent) = &out[0];
    assert_eq!(kinds(sent), ["front.change", "remap.create", "front.review_resolve"], "nothing waits for ever");
    // the server takes the switch and the old decision, and refuses the remap with a plan the same way
    let results = sent
        .iter()
        .enumerate()
        .map(|(i, o)| match o.kind.as_str() {
            "remap.create" => AckResult::err(o.id.clone(), UPGRADE_REQUIRED, String::new(), true),
            _ => AckResult { seq: Some(10 + i as i64), occurred_at: Some(1), ..AckResult::ok(o) },
        })
        .collect();
    assert!(pushes(r.on_frame(Frame::Ack { batch: batch.clone(), results }, 5000)).is_empty(), "not again now");
    assert!(pushes(r.tick(9_000_000)).is_empty(), "nor later on this connection");
    assert!(r.sync_issues().is_empty(), "nothing to tell the person");
    assert_eq!(r.pending_count(), 2);
    // still not let in: the Welcome does not name ident3; the remap is refused once more, and stays
    r.disconnect();
    let out = pushes(r.on_frame(welcome("E", false, false), 9_000_000));
    assert!(out.len() == 1 && turns_on(&out[0].1[0]), "{out:?}");
    let out = pushes(refuse(&mut r, &out[0].0, &out[0].1, unlisted));
    assert_eq!(out[0].1.iter().map(|o| &o.id).collect::<Vec<_>>(), [&ops[2].id]);
    assert!(pushes(refuse(&mut r, &out[0].0, &out[0].1, unlisted)).is_empty());
    assert_eq!(r.pending_count(), 2);
    // let in: the turn-on first, then the remap
    r.disconnect();
    let out = pushes(r.on_frame(welcome("E", false, true), 9_100_000));
    assert!(out.len() == 1 && out[0].1.len() == 1 && turns_on(&out[0].1[0]), "{out:?}");
    let out = pushes(take(&mut r, &out[0].0, &out[0].1, 20));
    assert_eq!(out[0].1.iter().map(|o| &o.id).collect::<Vec<_>>(), [&ops[2].id]);
}

/// With `ident3` off on either side the outbox is today's: every op in the order it was made, in one push,
/// a step-1 remap with its companions and its undone neighbour included, and nothing written or kept back.
#[test]
fn cap_off_outbox_unchanged() {
    let run = |device_caps: bool, server_caps: bool| {
        let mut r = device(device_caps);
        let heir = id(1);
        let member = write(&mut r, "member.archive", Some(&kit()), json!({}), 1000).0;
        let on = json!({"companion_ids": [member.id]});
        write(&mut r, "remap.create", Some(&id(2)), remap_payload(&heir, on), 1001);
        write(&mut r, "front.retract", None, json!({"target_op_id": id(9)}), 1001);
        local_switch(&mut r, 1002, 90);
        write(&mut r, "remap.reverse", Some(&id(7)), json!({"reversed": true}), 1003);
        let made = r.store.local_order.clone();
        let out = pushes(r.on_frame(welcome("E", false, server_caps), 5000));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1.iter().map(|o| o.id.clone()).collect::<Vec<_>>(), made);
        assert!(r.sync_issues().is_empty());
        serde_json::to_string(&r.take_record_changes().meta).unwrap()
    };
    let plain = run(false, false);
    for (device_caps, server_caps) in [(true, false), (false, true)] {
        assert_eq!(run(device_caps, server_caps), plain, "device {device_caps} server {server_caps}");
    }
}

/// Egress does not matter: a record-aware host's queue waits the same way.
#[test]
fn a_record_aware_host_waits_too() {
    let (mut r, _) = queued();
    let out = r.on_frame_with(welcome("E", false, true), 5000, Egress::Records);
    let text: Vec<String> = out.iter().map(|o| o.to_wire()).collect();
    assert!(text.iter().all(|t| !t.contains("front.change") && !t.contains("remap.create")), "{text:?}");
}

/// What a background socket need not wait for: an op with a time to go at (slow mode, a paused review), and one
/// the server will only take on another connection. Not one that has left the outbox since.
#[test]
fn deferred_count_tracks_parked_and_held() {
    let mut r = device(false);
    r.on_frame(welcome("E", false, false), 0);
    let mut sent = Vec::new();
    for (n, at) in [(1, 1000), (2, 1001), (3, 1002)] {
        let (op, out) = write(&mut r, "member.create", Some(&id(n)), json!({"name": "Kb"}), at);
        sent.extend(pushes(out).into_iter().map(|p| (p.0, op.clone())));
    }
    let counts = |r: &Replica| (r.pending_count(), r.deferred_count());
    assert_eq!(counts(&r), (3, 0), "on their way");
    let wait = |code: &str, ms| AckError { code: code.into(), message: String::new(), retry: true, retry_after_ms: ms };
    let answer = |r: &mut Replica, i: usize, error: AckError| {
        let (batch, op): &(String, Op) = &sent[i];
        let result = AckResult { error: Some(error), ..AckResult::err(op.id.clone(), "", String::new(), true) };
        r.on_frame(Frame::Ack { batch: batch.clone(), results: vec![result] }, 10_000);
    };
    answer(&mut r, 0, wait("held_paused", Some(60_000)));
    assert_eq!(counts(&r), (3, 1), "one waits a minute");
    answer(&mut r, 1, wait(UPGRADE_REQUIRED, None));
    assert_eq!(counts(&r), (3, 2), "one waits for another connection");
    let (batch, op) = sent[2].clone();
    take(&mut r, &batch, &[op], 1);
    assert_eq!(counts(&r), (2, 2), "nothing else is left to wait for");
    // the parked one turns out to be there: it waits no longer
    let there = Op {
        seq: Some(2),
        account_id: Some(account()),
        device_id: Some("tab".into()),
        occurred_at: Some(1001),
        received_at: Some(1001),
        ..sent[1].1.clone()
    };
    r.on_frame(ops_frame(&[there]), 10_000);
    assert_eq!(counts(&r), (1, 1));
    assert!(r.cancel_held(&sent[0].1.id));
    assert_eq!(counts(&r), (0, 0));
}

/// What waits for one that can't go can't go either, so the lease has nothing left to wait for (a reaction to one's
/// own message in slow mode); it goes with it once that one can.
#[test]
fn deferred_count_tracks_what_waits_for_a_held_op() {
    let mut r = device(false);
    r.on_frame(welcome("E", false, false), 0);
    let (kb, out) = write(&mut r, "member.create", Some(&id(1)), json!({"name": "Kb"}), 1000);
    let [(batch, _)] = &pushes(out)[..] else { panic!("it goes out") };
    let (_, out) = write(&mut r, "member.set", Some(&id(1)), json!({"name": "Kbb"}), 1001);
    assert!(pushes(out).is_empty(), "precondition: it waits for its member");
    assert_eq!((r.pending_count(), r.deferred_count()), (2, 0), "the member is on its way, so all of it may still go");
    let error =
        AckError { code: "slow_mode".into(), message: String::new(), retry: true, retry_after_ms: Some(60_000) };
    let held = AckResult { error: Some(error), ..AckResult::err(kb.id.clone(), "", String::new(), true) };
    r.on_frame(Frame::Ack { batch: batch.clone(), results: vec![held] }, 10_000);
    assert_eq!((r.pending_count(), r.deferred_count()), (2, 2), "neither can go for a minute");
    // its minute is over: it goes, and what waits for it may go next
    let out = r.tick(80_000);
    assert_eq!(pushes(out).len(), 1);
    assert_eq!((r.pending_count(), r.deferred_count()), (2, 0));
}
