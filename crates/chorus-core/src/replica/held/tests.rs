//! A device's held view (I2a2a step 4): evidence and ops in either order, a snapshot staged until
//! its ops are here, a reload in the middle, a new epoch, and nothing at all with the cap off.

use super::*;
use crate::hlc::Hlc;
use crate::id::new_id;
use crate::identity::held::HOLDS_ON;
use crate::replica::{DeviceNow, NewOp, Replica};
use serde_json::{Value, json};

mod answer;
mod fixtures;

pub(in crate::replica) fn account() -> String {
    new_id(1, [0xac; 10])
}

pub(in crate::replica) fn scope() -> String {
    format!("account:{}", account())
}

pub(in crate::replica) fn kit() -> String {
    new_id(2, [0x11; 10])
}

pub(in crate::replica) fn acked(n: u64, seq: i64, kind: &str, entity: Option<&str>, payload: Value) -> Op {
    serde_json::from_value(json!({
        "id": new_id(1_790_000_000_000 + n, [n as u8; 10]), "kind": kind, "v": 1, "scope": scope(),
        "entity_id": entity, "hlc": Hlc::new(n * 1000, 0, 1), "device_at": n * 1000, "seq": seq,
        "seen_seq": 0, "account_id": account(), "device_id": "pc", "occurred_at": n * 1000,
        "received_at": n * 1000, "payload": payload,
    }))
    .unwrap()
}

/// A switch before the turn-on, the turn-on, a switch after it, and a split of kit that arrives
/// late: held (`late`), waiting, so the split's remap is out of the account's lineage.
pub(in crate::replica) fn history() -> Vec<Op> {
    let a = account();
    let switch = |n, seq, at: i64| {
        let entries = json!([{"subject_type": "member", "subject_id": kit(), "layer_id": "front"}]);
        acked(n, seq, "front.change", Some(&a), json!({"action": "switch", "entries": entries, "effective_at": at}))
    };
    let split = json!({"effective_at": 1000, "scope": "partial", "entries": [{"id": "e1", "from": [kit()],
        "to": [new_id(3, [0x12; 10]), new_id(3, [0x13; 10])], "mode": "recreated", "past": "heirs"}]});
    vec![
        switch(1, 1, 1500),
        acked(2, 2, "pref.set", None, json!({"device": "", "key": HOLDS_ON, "value": true})),
        switch(3, 3, 2000),
        // written offline on another device, before it heard of the switches
        Op { device_id: Some("phone".into()), ..acked(4, 4, "remap.create", Some(&new_id(5, [0x40; 10])), split) },
    ]
}

/// The evidence as the server stores and sends it: pinned items and watermarks, no `judged`.
pub(in crate::replica) fn snapshot(epoch: &str, ops: &[Op]) -> Snapshot {
    let mut evidence = held::fold(&account(), ops, &Evidence::default()).evidence;
    evidence.judged.clear();
    evidence.before.clear();
    evidence.through_seq = ops.iter().filter_map(|o| o.seq).max();
    let covered = ops.iter().filter_map(|o| o.seq).max().unwrap_or(0);
    Snapshot { account_id: account(), epoch: epoch.into(), covered, evidence, ..Default::default() }
}

pub(in crate::replica) fn welcome(epoch: &str, reconcile: bool, server_caps: bool) -> Frame {
    Frame::Welcome {
        server_time: 0,
        epoch: epoch.into(),
        account_id: account(),
        offset_ms: 0,
        scopes: vec![scope()],
        max_seq: Default::default(),
        reconcile,
        core_min: String::new(),
        read_only: None,
        enabled_caps: if server_caps { vec![CAP_IDENT3.into()] } else { Vec::new() },
        access: Default::default(),
    }
}

pub(in crate::replica) fn device(device_caps: bool) -> Replica {
    let mut r = Replica::new("tab", 3);
    if device_caps {
        r.set_caps(vec![CAP_IDENT3.into()]);
    }
    r
}

pub(in crate::replica) fn ops_frame(ops: &[Op]) -> Frame {
    Frame::Ops { scope: scope(), ops: ops.to_vec(), to: ops.last().and_then(|o| o.seq).unwrap() }
}

pub(in crate::replica) fn evidence(r: &mut Replica, s: &Snapshot) {
    for f in held_wire::to_frames(s, 512) {
        r.on_frame(f, 0);
    }
}

fn remaps(r: &mut Replica) -> usize {
    r.remaps(&account()).len()
}

/// What the device holds out is what the shared fold holds out, whichever of the evidence and the
/// ops comes first; a device without the evidence shows the held split.
#[test]
fn a_device_holds_out_what_the_evidence_holds_out_in_either_order() {
    let ops = history();
    let want = held::fold(&account(), &ops, &Evidence::default());
    assert_eq!(want.items.len(), 1, "the split is held");
    assert!(want.mask.out.contains(&ops[3].id));
    let snap = snapshot("E", &ops);
    for evidence_first in [true, false] {
        let mut r = device(true);
        r.on_frame(welcome("E", false, true), 0);
        if evidence_first {
            evidence(&mut r, &snap);
            assert_eq!(r.store.held_sync.as_ref().unwrap().adopted, None, "staged until its ops are here");
        }
        r.on_frame(ops_frame(&ops), 0);
        if !evidence_first {
            evidence(&mut r, &snap);
        }
        assert_eq!(remaps(&mut r), 0, "evidence_first={evidence_first}: the held split is not shown");
        let view = r.held_view_for_erase().cloned().unwrap();
        assert_eq!(items(Some(&view)), want.items);
        assert!(view.overlay.hidden.contains(&ops[3].id));
        let item = &want.items[0].item_id;
        assert_eq!(can_erase(Some(&view), item, false), want.never_applied.contains(&ops[3].id));
    }
    let mut plain = device(false);
    plain.on_frame(welcome("E", false, true), 0);
    plain.on_frame(ops_frame(&ops), 0);
    assert_eq!(remaps(&mut plain), 1, "without held evidence the split shows (D-185's old core)");
}

/// A snapshot covering ops the device has not got yet waits for them, also across a reload: the
/// staged snapshot is saved with the metadata.
#[test]
fn a_staged_snapshot_waits_for_its_ops_across_a_reload() {
    let ops = history();
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    evidence(&mut r, &snapshot("E", &ops));
    r.on_frame(ops_frame(&ops[..2]), 0);
    let hs = r.store.held_sync.as_ref().unwrap();
    assert!(hs.adopted.is_none() && hs.staged.is_some(), "covers seq 4, the device holds 2");
    let saved = r.take_record_changes();
    let mut again = Replica::restore("tab", 3, saved.meta, saved.ops, Some(saved.hlc_last));
    again.set_caps(vec![CAP_IDENT3.into()]);
    again.on_frame(welcome("E", false, true), 0);
    again.on_frame(ops_frame(&ops[2..]), 0);
    assert!(again.store.held_sync.as_ref().unwrap().adopted.is_some(), "adopted once its ops are here");
    assert_eq!(remaps(&mut again), 0);
}

/// A restore (a new epoch, a reconcile): the old evidence is forgotten, what it held out stays out
/// until a snapshot of the new epoch is adopted, and evidence of the old epoch is never taken.
#[test]
fn a_new_epoch_keeps_out_what_was_held_until_its_own_evidence() {
    let ops = history();
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    r.on_frame(ops_frame(&ops), 0);
    evidence(&mut r, &snapshot("E", &ops));
    assert_eq!(remaps(&mut r), 0);
    r.on_frame(welcome("E2", true, true), 0);
    let hs = r.store.held_sync.as_ref().unwrap();
    assert!(hs.adopted.is_none() && hs.stale.as_ref().is_some_and(|s| s.hidden.contains(&ops[3].id)));
    assert_eq!(remaps(&mut r), 0, "still held out");
    assert!(!erasable(&mut r, "anything"), "nothing is erased while settling");
    // evidence cut before the restore is of another epoch
    evidence(&mut r, &snapshot("E", &ops));
    assert!(r.store.held_sync.as_ref().unwrap().staged.is_none(), "another epoch's evidence is dropped");
    // the restored server takes the ops again (new seqs) and sends its own evidence
    let renumbered: Vec<Op> =
        ops.iter().enumerate().map(|(i, o)| Op { seq: Some(10 + i as i64), ..o.clone() }).collect();
    r.on_frame(ops_frame(&renumbered), 0);
    evidence(&mut r, &snapshot("E2", &renumbered));
    let hs = r.store.held_sync.as_ref().unwrap();
    assert!(hs.adopted.is_some() && hs.stale.is_none());
    assert_eq!(remaps(&mut r), 0);
    assert_eq!(items(r.held_view()).len(), 1);
}

/// With `ident3` off on either side nothing changes: no held sync, the evidence frames (an older
/// server never sends them) are ignored, and the saved metadata, the projection and its digest are
/// exactly a plain device's.
#[test]
fn with_the_cap_off_frames_saved_data_and_projection_are_as_before() {
    let ops = history();
    let run = |device_caps: bool, server_caps: bool, send_evidence: bool| {
        let mut r = device(device_caps);
        let mut out = Vec::new();
        out.extend(r.on_frame(welcome("E", false, server_caps), 0));
        if send_evidence {
            for f in held_wire::to_frames(&snapshot("E", &ops), 512) {
                out.extend(r.on_frame(f, 0));
            }
        }
        out.extend(r.on_frame(ops_frame(&ops), 0));
        let changes = r.take_record_changes();
        let meta = serde_json::to_string(&changes.meta).unwrap();
        let projection = serde_json::to_string(r.projection()).unwrap();
        (serde_json::to_string(&out).unwrap(), meta, projection, r.projection_digest(), r.store.held_sync.is_some())
    };
    let views = || VIEWS.with(std::cell::Cell::get);
    let before = views();
    let plain = run(false, false, false);
    assert!(!plain.1.contains("held_sync"));
    for (device_caps, server_caps) in [(true, false), (false, true)] {
        assert_eq!(run(device_caps, server_caps, true), plain, "device {device_caps} server {server_caps}");
    }
    // and no held work at all: not one view is folded, so the cost is today's
    assert_eq!(views(), before, "a device without the cap never folds a held view");
    assert_eq!(plain.3.version, 17);
    // with both on, the same device holds evidence and shows less
    let on = run(true, true, true);
    assert!(on.4 && on.1.contains("held_sync") && on.2 != plain.2);
}

/// Chunks of another account, and a broken chunk run, are never staged.
#[test]
fn another_accounts_evidence_or_a_broken_run_is_dropped() {
    let ops = history();
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    let mut other = snapshot("E", &ops);
    other.account_id = new_id(9, [9; 10]);
    evidence(&mut r, &other);
    assert!(r.store.held_sync.as_ref().unwrap().staged.is_none());
    let mut frames = held_wire::to_frames(&snapshot("E", &ops), 512);
    if frames.len() > 1 {
        frames.remove(0);
    } else if let Some(Frame::HeldEvidence { chunk, .. }) = frames.first_mut() {
        *chunk = 1;
    }
    for f in frames {
        r.on_frame(f, 0);
    }
    assert!(r.store.held_sync.as_ref().unwrap().staged.is_none(), "a run without its head");
}

/// The pusher gets no Ops frame for its own op, only its ack: evidence that covers the op waits
/// for the ack, then is adopted. While the scope is still being pulled, only the cursor counts.
#[test]
fn the_pusher_adopts_once_its_own_op_is_acked() {
    let ops = history();
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    r.on_frame(ops_frame(&ops[..3]), 0);
    let ids: Vec<&str> = ops[..3].iter().map(|o| o.id.as_str()).collect();
    r.on_frame(Frame::Caught { scope: scope(), to: 3, digest: crate::sync::Digest::of(ids) }, 0);
    let entries = json!([{"subject_type": "member", "subject_id": kit(), "layer_id": "front"}]);
    let switch = crate::replica::NewOp {
        kind: "front.change".into(),
        scope: scope(),
        entity_id: Some(account()),
        payload: json!({"action": "switch", "entries": entries}),
        member_id: None,
        user_time: None,
    };
    let now = crate::replica::DeviceNow { now: 9000, tz_offset_min: 0, mono: None, boot_id: None };
    let (mine, out) = r.create(switch, &now, [7; 10]).unwrap();
    let Some(Frame::Push { batch, .. }) = out.into_iter().find(|f| matches!(f, Frame::Push { .. })) else {
        panic!("the switch goes out")
    };
    let stamped = Op { seq: Some(4), account_id: Some(account()), device_id: Some("tab".into()), ..mine.clone() };
    let mut server_log = ops[..3].to_vec();
    server_log.push(stamped);
    evidence(&mut r, &snapshot("E", &server_log));
    assert!(r.store.held_sync.as_ref().unwrap().adopted.is_none(), "seq 4 is not acked yet");
    let ack = crate::sync::AckResult {
        id: mine.id.clone(),
        seq: Some(4),
        occurred_at: Some(9000),
        received_at: Some(9000),
        account_id: Some(account()),
        device_id: Some("tab".into()),
        error: None,
    };
    r.on_frame(Frame::Ack { batch, results: vec![ack] }, 0);
    assert!(r.store.held_sync.as_ref().unwrap().adopted.is_some(), "the ack completes what it covers");
}

// ─── rule 1: what no adopted snapshot covers yet (step 4 review M1, M2, M3) ────────────────────

/// The evidence a restored server stores: `unproven` are the seqs that came back in restore batches.
fn restored_snapshot(epoch: &str, ops: &[Op], unproven: &[i64]) -> Snapshot {
    let ids: BTreeSet<String> =
        ops.iter().filter(|o| o.seq.is_some_and(|s| unproven.contains(&s))).map(|o| o.id.clone()).collect();
    let mut evidence = held::fold_with_unproven(&account(), ops, &Evidence::default(), &ids).evidence;
    evidence.judged.clear();
    evidence.before.clear();
    evidence.through_seq = ops.iter().filter_map(|o| o.seq).max();
    let covered = ops.iter().filter_map(|o| o.seq).max().unwrap_or(0);
    Snapshot { account_id: account(), epoch: epoch.into(), covered, evidence, ..Default::default() }
}

fn hidden(r: &mut Replica, id: &str) -> bool {
    r.held_view().is_some_and(|v| v.overlay.hidden.contains(id))
}

fn erasable(r: &mut Replica, item: &str) -> bool {
    let pulling = r.own_scope_pulling();
    let view = r.held_view_for_erase().cloned();
    can_erase(view.as_ref(), item, pulling)
}

pub(in crate::replica) fn caught(r: &mut Replica, ops: &[Op]) {
    let ids: Vec<&str> = ops.iter().map(|o| o.id.as_str()).collect();
    let to = ops.iter().filter_map(|o| o.seq).max().unwrap_or(0);
    r.on_frame(Frame::Caught { scope: scope(), to, digest: crate::sync::Digest::of(ids) }, 0);
}

/// A switch before the turn-on, the turn-on, a switch after it, and a split of kit written after
/// both: it applies when the server judges it live, and waits for review when it came back from a
/// restore (D-544).
fn applied_split_history() -> Vec<Op> {
    let mut ops = history();
    let split = json!({"effective_at": 3000, "scope": "partial", "entries": [{"id": "e1", "from": [kit()],
        "to": [new_id(3, [0x12; 10]), new_id(3, [0x13; 10])], "mode": "recreated", "past": "heirs"}]});
    ops[3] = Op { seen_seq: 3, ..acked(4, 4, "remap.create", Some(&new_id(5, [0x40; 10])), split) };
    ops
}

/// M1: a reconcile turns every own op into a restore copy. The restored server takes the switch and
/// the split again as unproven, and the snapshot sent right after the Welcome covers only what its
/// backup had. Once the copies are acked and that snapshot is adopted, the split must stay out until
/// a snapshot covers it: the device's own fold would judge it fresh and apply it, while the server
/// holds it as restored.
/// With the late split of [`history`], held before the reconcile too, stale mode lasts as long.
#[test]
fn acked_restore_copies_stay_out_until_a_snapshot_covers_them() {
    let live = held::fold(&account(), &applied_split_history(), &Evidence::default());
    assert!(live.items.is_empty(), "written live, the split applies");
    for (ops, held_before) in [(applied_split_history(), false), (history(), true)] {
        reconcile_with_restored_copies(ops, held_before);
    }
}

fn reconcile_with_restored_copies(ops: Vec<Op>, held_before: bool) {
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    r.on_frame(ops_frame(&ops), 0);
    evidence(&mut r, &snapshot("E", &ops));
    assert_eq!(remaps(&mut r), usize::from(!held_before));
    let out = r.on_frame(welcome("E2", true, true), 0);
    let Some(Frame::Push { batch, ops: pushed, restore: true }) =
        out.into_iter().find(|f| matches!(f, Frame::Push { restore: true, .. }))
    else {
        panic!("the reconcile sends restore copies")
    };
    assert_eq!(pushed.len(), 4);
    // the backup had the first two; the server sends its evidence before it reads the push
    evidence(&mut r, &snapshot("E2", &ops[..2]));
    let ack = |o: &Op| crate::sync::AckResult {
        id: o.id.clone(),
        seq: o.seq,
        occurred_at: o.occurred_at,
        received_at: o.received_at,
        account_id: Some(account()),
        device_id: o.device_id.clone(),
        error: None,
    };
    r.on_frame(Frame::Ack { batch, results: ops.iter().map(ack).collect() }, 0);
    r.on_frame(ops_frame(&ops[..2]), 0);
    assert!(r.store.held_sync.as_ref().unwrap().adopted.is_some(), "the Welcome's snapshot is adopted");
    assert_eq!(remaps(&mut r), 0, "an acked restore copy above what the snapshot covers stays out");
    assert!(hidden(&mut r, &ops[2].id), "the switch after the turn-on too, until it is covered");
    assert!(!hidden(&mut r, &ops[0].id), "covered, and before the turn-on");
    let hs = r.store.held_sync.as_ref().unwrap();
    assert!(hs.restored.contains(&ops[2].id) && hs.restored.contains(&ops[3].id), "remembered after the ack");
    assert_eq!(hs.stale.is_some(), held_before, "stale mode lasts while acked copies lie above what it covers");
    assert!(!erasable(&mut r, "anything"));
    // the rest of the pull, and the snapshot before the scope's caught: they came back unproven
    r.on_frame(ops_frame(&ops[2..]), 0);
    let last = restored_snapshot("E2", &ops, &[3, 4]);
    evidence(&mut r, &last);
    caught(&mut r, &ops);
    let hs = r.store.held_sync.as_ref().unwrap();
    assert!(hs.adopted.as_ref().is_some_and(|s| s.covered == 4) && hs.stale.is_none() && hs.restored.is_empty());
    let want = held::restore_evidence(&account(), &ops, &last.evidence, &BTreeSet::new()).unwrap();
    assert!(want.mask.out.contains(&ops[3].id), "the server holds the restored split");
    for o in &ops {
        assert_eq!(hidden(&mut r, &o.id), want.mask.out.contains(&o.id), "{} as the server folds it", o.kind);
    }
    assert_eq!(remaps(&mut r), 0);
    assert_eq!(items(r.held_view()), want.items);
}

/// M2: a device with no adopted snapshot (new, or just given `ident3`) catches up past the turn-on
/// the staged snapshot names. What lies above it stays out until a snapshot covers it; what lies
/// below it shows; with held review never on, nothing is kept out.
#[test]
fn a_first_catch_up_keeps_out_what_no_snapshot_covers_yet() {
    let a = account();
    let entries = json!([{"subject_type": "member", "subject_id": kit(), "layer_id": "front"}]);
    let mut server = history();
    server.push(acked(
        5,
        5,
        "front.change",
        Some(&a),
        json!({"action": "switch", "entries": entries, "effective_at": 2500}),
    ));
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    evidence(&mut r, &snapshot("E", &server));
    r.on_frame(ops_frame(&server[..4]), 0);
    assert!(r.store.held_sync.as_ref().unwrap().adopted.is_none(), "covers seq 5, the device holds 4");
    assert_eq!(remaps(&mut r), 0, "the held split is not shown during the catch-up");
    assert!(hidden(&mut r, &server[2].id), "nor a switch after the turn-on");
    assert!(!hidden(&mut r, &server[0].id), "a switch before the turn-on shows");
    r.on_frame(ops_frame(&server[4..]), 0);
    assert!(r.store.held_sync.as_ref().unwrap().adopted.is_some());
    assert!(!hidden(&mut r, &server[2].id), "the fold applies it once its snapshot is adopted");
    assert!(hidden(&mut r, &server[3].id));
    assert_eq!(remaps(&mut r), 0);
    // held review never turned on: nothing to keep out
    let off: Vec<Op> = server.iter().filter(|o| o.kind != "pref.set").cloned().collect();
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    evidence(&mut r, &snapshot("E", &off));
    r.on_frame(ops_frame(&off[..3]), 0);
    assert!(r.held_view().is_none_or(|v| v.overlay.hidden.is_empty()));
    assert_eq!(remaps(&mut r), 1, "no held review: the split shows");
}

/// The device's own turn-on, not yet acked, gets a seq above everything the evidence was read from: what
/// arrives from below that was made with held review off, and shows. What lies above is unsure, so kept out.
#[test]
fn an_own_turn_on_on_its_way_keeps_out_nothing_the_evidence_covers() {
    let mut off: Vec<Op> = history().into_iter().filter(|o| o.kind != "pref.set").collect();
    off.push(acked(5, 5, "member.set", Some(&kit()), json!({"name": "Kit"})));
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    let on = NewOp {
        kind: "pref.set".into(),
        scope: scope(),
        entity_id: None,
        payload: json!({"device": "", "key": held::HOLDS_ON, "value": true}),
        member_id: None,
        user_time: None,
    };
    r.create(on, &DeviceNow { now: 0, tz_offset_min: 0, mono: None, boot_id: None }, [77; 10]).unwrap();
    evidence(&mut r, &snapshot("E", &off));
    r.on_frame(ops_frame(&off[..3]), 0);
    assert!(r.store.held_sync.as_ref().unwrap().adopted.is_none(), "still catching up");
    assert!(r.held_view().is_none_or(|v| v.overlay.hidden.is_empty()));
    assert_eq!(remaps(&mut r), 1);
    let later = acked(
        60,
        60,
        "front.change",
        Some(&account()),
        json!({"action": "switch", "entries": [], "effective_at": 2600}),
    );
    r.on_frame(ops_frame(std::slice::from_ref(&later)), 0);
    assert!(hidden(&mut r, &later.id), "it may lie after the turn-on");
}

/// A turn-on that is a restore copy is no fresh one: a remap restored before it waits for the person too (D-544),
/// so while it is on its way nothing is certain, also below what the evidence covers.
#[test]
fn a_turn_on_going_back_as_a_copy_keeps_out_what_came_before_it() {
    let old = history();
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    evidence(&mut r, &snapshot("E", &old));
    r.on_frame(ops_frame(&old), 0);
    r.on_frame(welcome("F", true, true), 0);
    // the server lost the turn-on, and has a split another device restored
    let split = Op { id: new_id(1_790_000_000_040, [40; 10]), seq: Some(1), ..old[3].clone() };
    let there = [split, acked(41, 2, "member.set", Some(&kit()), json!({"name": "Kit"}))];
    evidence(&mut r, &restored_snapshot("F", &there, &[1]));
    r.on_frame(ops_frame(&there[..1]), 0);
    assert!(hidden(&mut r, &there[0].id));
    // as the server will have it once the copy is there
    let mut then = there.to_vec();
    then.push(Op { seq: Some(3), ..old[1].clone() });
    let ids: BTreeSet<String> = [then[0].id.clone(), then[2].id.clone()].into_iter().collect();
    assert!(held::fold_with_unproven(&account(), &then, &Evidence::default(), &ids).mask.out.contains(&then[0].id));
}

/// The same with a turn-on of its own still on its way beside the copy: the copy hides the most, so it counts.
#[test]
fn a_turn_on_going_back_as_a_copy_counts_beside_a_fresh_one() {
    let old = history();
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    evidence(&mut r, &snapshot("E", &old[..1]));
    let own = r.store.ops.values().map(|x| x.op()).find(|o| held::is_turn_on(o)).cloned().expect("written");
    r.on_frame(ops_frame(&old), 0);
    r.disconnect();
    r.on_frame(welcome("F", true, true), 0);
    assert!(r.store.is_restoring(&old[1].id) && !r.store.is_restoring(&own.id), "precondition: a copy and a fresh one");
    let split = Op { id: new_id(1_790_000_000_040, [40; 10]), seq: Some(1), ..old[3].clone() };
    let there = [split, acked(41, 2, "member.set", Some(&kit()), json!({"name": "Kit"}))];
    evidence(&mut r, &restored_snapshot("F", &there, &[1]));
    r.on_frame(ops_frame(&there[..1]), 0);
    assert!(hidden(&mut r, &there[0].id));
}

/// This device turned it on, but another's turn-on came first, and the ack of its own comes before that one:
/// evidence that names an op it lacks can't be folded, so it is not adopted, whatever seq the device holds.
/// Taken early it let everything held show, and this device's own turn-on stood for the one named.
#[test]
fn evidence_waits_for_the_ops_it_names_when_an_own_ack_overtakes_them() {
    let log = history();
    let hold = |n: u64, seq, op: &Op| {
        let p = json!({"review_id": held::item_id(&op.id, &held::Part::Restored), "resolution": "hold"});
        Op { v: 2, ..acked(n, seq, "front.review_resolve", None, p) }
    };
    // all of it restored by another device: a switch and its hold, a split, the turn-on
    let mut there = vec![log[0].clone(), hold(20, 2, &log[0]), Op { seq: Some(3), ..log[3].clone() }];
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    evidence(&mut r, &restored_snapshot("E", &there, &[1, 2, 3]));
    r.on_frame(ops_frame(&there), 0);
    caught(&mut r, &there);
    r.disconnect();
    let mut out = r.on_frame(welcome("E", false, true), 0);
    for f in held_wire::to_frames(&restored_snapshot("E", &there, &[1, 2, 3]), 512) {
        out.extend(r.on_frame(f, 0));
    }
    let own = r.store.ops.values().map(|x| x.op()).find(|o| held::is_turn_on(o)).cloned().expect("written");
    caught(&mut r, &there);
    let batch = out
        .iter()
        .find_map(|f| match f {
            Frame::Push { batch, ops, .. } if ops[0].id == own.id => Some(batch.clone()),
            _ => None,
        })
        .expect("sent");
    there.push(Op { seq: Some(4), ..log[1].clone() });
    there.push(Op { seq: Some(5), account_id: Some(account()), device_id: Some("tab".into()), ..own.clone() });
    let snap = restored_snapshot("E", &there, &[1, 2, 3, 4]);
    assert_eq!(snap.evidence.t_held_op.as_ref(), Some(&log[1].id), "the server's first");
    evidence(&mut r, &snap);
    let check = |r: &mut Replica, when: &str| {
        for o in [&there[0], &there[2]] {
            assert!(hidden(r, &o.id), "{when}: {} waits on the server", o.kind);
        }
    };
    crate::replica::turn_on::tests::take(&mut r, &batch, &[own], 5);
    assert!(r.store.held_sync.as_ref().unwrap().adopted.as_ref().is_some_and(|s| !s.active()), "not adopted yet");
    check(&mut r, "acked");
    r.on_frame(ops_frame(&there[3..4]), 0);
    assert!(r.store.held_sync.as_ref().unwrap().adopted.as_ref().is_some_and(Snapshot::active));
    check(&mut r, "adopted");
}

/// M3: while a newer snapshot is staged, the account scope is being pulled, or the device is offline,
/// it does not know the server's answer yet: nothing may be erased. Both end, and the answer comes back.
#[test]
fn nothing_is_erasable_while_a_snapshot_is_staged_or_the_scope_is_pulled() {
    let ops = history();
    let want = held::fold(&account(), &ops, &Evidence::default());
    let item = want.items[0].item_id.clone();
    assert!(want.never_applied.contains(&ops[3].id), "the held split never applied");
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    r.on_frame(ops_frame(&ops), 0);
    evidence(&mut r, &snapshot("E", &ops));
    caught(&mut r, &ops);
    assert!(erasable(&mut r, &item));
    r.on_frame(welcome("E", false, true), 0);
    assert!(!erasable(&mut r, &item), "the account scope is being pulled");
    caught(&mut r, &ops);
    assert!(erasable(&mut r, &item), "caught up");
    // offline, or connected but not welcomed yet, what it holds may be behind (an operator's purge)
    r.disconnect();
    assert!(!erasable(&mut r, &item), "offline");
    r.on_frame(welcome("E", false, true), 0);
    caught(&mut r, &ops);
    assert!(erasable(&mut r, &item), "caught up again");
    let a = account();
    let entries = json!([{"subject_type": "member", "subject_id": kit(), "layer_id": "front"}]);
    let mut more = ops.clone();
    more.push(acked(
        5,
        5,
        "front.change",
        Some(&a),
        json!({"action": "switch", "entries": entries, "effective_at": 2500}),
    ));
    let mut ahead = snapshot("E", &more);
    ahead.covered = 6;
    evidence(&mut r, &ahead);
    assert!(r.store.held_sync.as_ref().unwrap().staged.is_some());
    assert!(!erasable(&mut r, &item), "a newer snapshot is staged");
}

pub(in crate::replica) fn local_switch(r: &mut Replica, at: i64, random: u8) -> Op {
    let entries = json!([{"subject_type": "member", "subject_id": kit(), "layer_id": "front"}]);
    let switch = crate::replica::NewOp {
        kind: "front.change".into(),
        scope: scope(),
        entity_id: Some(account()),
        payload: json!({"action": "switch", "entries": entries}),
        member_id: None,
        user_time: None,
    };
    let now = crate::replica::DeviceNow { now: at, tz_offset_min: 0, mono: None, boot_id: None };
    r.create(switch, &now, [random; 10]).unwrap().0
}

/// Rule 1 never sticks, and never hides a genuine local write: a refused restore copy is on its way
/// nowhere and ends stale mode; a Welcome without `ident3` ends held sync and everything shows; a
/// turn-on newer than an inactive snapshot keeps out what follows it only until a snapshot covers it;
/// a switch this device writes shows at once, while anything is kept out.
#[test]
fn rule_one_ends_in_every_case_and_never_hides_a_local_write() {
    let ops = history();
    // a refused restore copy
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    r.on_frame(ops_frame(&ops), 0);
    evidence(&mut r, &snapshot("E", &ops));
    let out = r.on_frame(welcome("E2", true, true), 0);
    let Some(Frame::Push { batch, .. }) = out.into_iter().find(|f| matches!(f, Frame::Push { restore: true, .. }))
    else {
        panic!("copies go out")
    };
    evidence(&mut r, &snapshot("E2", &ops[..2]));
    let refused =
        crate::sync::AckError { code: "invalid".into(), message: String::new(), retry: false, retry_after_ms: None };
    let results = ops
        .iter()
        .map(|o| crate::sync::AckResult {
            id: o.id.clone(),
            seq: o.seq.filter(|s| *s <= 2),
            occurred_at: o.occurred_at,
            received_at: o.received_at,
            account_id: Some(account()),
            device_id: o.device_id.clone(),
            error: (o.seq > Some(2)).then(|| refused.clone()),
        })
        .collect();
    r.on_frame(Frame::Ack { batch, results }, 0);
    let mine = local_switch(&mut r, 9000, 7);
    assert!(!hidden(&mut r, &mine.id), "a local write shows while stale");
    r.on_frame(ops_frame(&ops[..2]), 0);
    let hs = r.store.held_sync.as_ref().unwrap();
    assert!(hs.adopted.is_some() && hs.restored.is_empty() && hs.stale.is_none(), "nothing left on its way");
    assert!(!hidden(&mut r, &mine.id));

    // a Welcome without ident3: held sync ends, nothing is kept out
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    r.on_frame(ops_frame(&ops), 0);
    assert!(hidden(&mut r, &ops[2].id), "no evidence yet: unsure, so hidden");
    r.on_frame(welcome("E", false, false), 0);
    assert!(r.store.held_sync.is_none() && r.held_view().is_none());
    assert_eq!(remaps(&mut r), 1);

    // a turn-on after an inactive snapshot: what follows it waits for the snapshot that covers it
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    r.on_frame(ops_frame(&ops[..1]), 0);
    evidence(&mut r, &snapshot("E", &ops[..1]));
    assert!(r.store.held_sync.as_ref().unwrap().adopted.as_ref().is_some_and(|s| !s.active()));
    assert!(r.held_view().is_none(), "held review off: nothing kept out");
    r.on_frame(welcome("E", false, true), 0);
    r.on_frame(ops_frame(&ops[1..]), 0);
    assert!(hidden(&mut r, &ops[2].id) && hidden(&mut r, &ops[3].id), "after a turn-on no snapshot has seen");
    assert!(!hidden(&mut r, &ops[0].id));
    let mine = local_switch(&mut r, 9000, 8);
    assert!(!hidden(&mut r, &mine.id), "a local write shows during the catch-up");
    evidence(&mut r, &snapshot("E", &ops));
    caught(&mut r, &ops);
    assert!(!hidden(&mut r, &ops[2].id) && hidden(&mut r, &ops[3].id), "the fold decides once covered");
    assert!(!hidden(&mut r, &mine.id));
}

/// L4: with the cap off, a history read is today's: it folds no held view and leaves the
/// projector's pending changes for the projection to take.
#[test]
fn with_the_cap_off_history_readers_touch_nothing() {
    let ops = history();
    let mut j = crate::api::JsonReplica::new("tab", 3);
    j.0.on_frame(welcome("E", false, false), 0);
    j.0.on_frame(ops_frame(&ops), 0);
    let pending = j.0.store.touched.clone();
    assert!(!pending.is_empty());
    let _ = j.front_system_history(&account());
    let _ = j.effective_front_history(&account(), "front");
    let _ = j.last_leaves(&account());
    assert_eq!(j.0.store.touched, pending, "no refresh ran");
}

/// L5: an account switch leaves no held selection or all-held front system of the old account.
#[test]
fn an_account_switch_drops_the_old_accounts_held_selection() {
    let ops = history();
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    r.on_frame(ops_frame(&ops), 0);
    let _ = r.projection();
    assert!(r.projector.held_accounts().contains(&account()), "nothing covered yet: its fronts are held out");
    let other = new_id(9, [9; 10]);
    let Frame::Welcome { epoch, offset_ms, max_seq, enabled_caps, server_time, core_min, read_only, .. } =
        welcome("E", false, true)
    else {
        unreachable!()
    };
    let w = Frame::Welcome {
        epoch,
        account_id: other.clone(),
        offset_ms,
        scopes: vec![format!("account:{other}")],
        max_seq,
        reconcile: false,
        core_min,
        read_only,
        enabled_caps,
        server_time,
        access: Default::default(),
    };
    r.on_frame(w, 0);
    let _ = r.projection();
    assert!(r.projector.held_accounts().is_empty(), "{:?}", r.projector.held_accounts());
}

/// M4: a device takes a head-only advance over the newest snapshot it has, and adopts it once its
/// ops are here; an advance naming other lists changes nothing.
#[test]
fn a_device_takes_an_advance_over_the_lists_it_holds() {
    let ops = history();
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    r.on_frame(ops_frame(&ops), 0);
    let first = snapshot("E", &ops);
    evidence(&mut r, &first);
    caught(&mut r, &ops);
    let a = account();
    let entries = json!([{"subject_type": "member", "subject_id": kit(), "layer_id": "front"}]);
    let next =
        acked(5, 5, "front.change", Some(&a), json!({"action": "switch", "entries": entries, "effective_at": 2500}));
    let mut newer = first.clone();
    newer.covered = 5;
    newer.evidence.through_seq = Some(5);
    let mut wrong = newer.clone();
    wrong.evidence.applied.insert(ops[0].id.clone());
    r.on_frame(held_wire::advance_frame(&wrong), 0);
    assert!(r.store.held_sync.as_ref().unwrap().staged.is_none(), "other lists: dropped");
    r.on_frame(held_wire::advance_frame(&newer), 0);
    r.on_frame(ops_frame(std::slice::from_ref(&next)), 0);
    let hs = r.store.held_sync.as_ref().unwrap();
    assert_eq!(hs.adopted.as_ref(), Some(&newer), "advanced and adopted");
    assert!(!hidden(&mut r, &next.id), "covered: the fold applies the switch");
}

/// Newer evidence staged during a catch-up can hold an op the device already shows, by an op that
/// has not arrived yet: a restored switch shows at once (D-544), and a restored `hold` of it, still
/// on its way, makes it wait. Until the device adopts that snapshot it keeps out the op of every
/// item the snapshot names (step 4 fixes, the random device check).
#[test]
fn a_staged_snapshot_keeps_out_what_it_names_before_its_ops_arrive() {
    let a = account();
    let entries = json!([{"subject_type": "member", "subject_id": kit(), "layer_id": "front"}]);
    let switch =
        acked(5, 4, "front.change", Some(&a), json!({"action": "switch", "entries": entries, "effective_at": 2500}));
    let hold = json!({"resolution": "hold", "review_id": held::item_id(&switch.id, &held::Part::Whole)});
    let hold = Op { v: 2, ..acked(6, 5, "front.review_resolve", None, hold) };
    let mut ops = history()[..3].to_vec();
    ops.push(switch.clone());
    let old = restored_snapshot("E", &ops, &[4]);
    let before = held::fold_with_unproven(&a, &ops, &Evidence::default(), &[switch.id.clone()].into_iter().collect());
    assert!(!before.mask.out.contains(&switch.id), "a restored switch shows at once");
    let mut all = ops.clone();
    all.push(hold.clone());
    let new = restored_snapshot("E", &all, &[4, 5]);
    let unproven = [switch.id.clone(), hold.id.clone()].into_iter().collect();
    let after = held::fold_with_unproven(&a, &all, &Evidence::default(), &unproven);
    assert!(after.mask.out.contains(&switch.id), "the restored hold makes it wait");

    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    r.on_frame(ops_frame(&ops), 0);
    evidence(&mut r, &old);
    assert!(r.store.held_sync.as_ref().unwrap().adopted.is_some());
    assert!(!hidden(&mut r, &switch.id), "shown by the snapshot the device has");
    evidence(&mut r, &new);
    assert!(r.store.held_sync.as_ref().unwrap().staged.is_some(), "staged: the hold is not here yet");
    assert!(hidden(&mut r, &switch.id), "the staged snapshot names it: out while its ops arrive");
    r.on_frame(ops_frame(std::slice::from_ref(&hold)), 0);
    assert!(r.store.held_sync.as_ref().unwrap().staged.is_none(), "adopted once the hold is here");
    assert!(hidden(&mut r, &switch.id), "and the fold of it keeps it out");
}

/// The server sends evidence through a socket's slot and in a catch-up's tail, and nothing orders the
/// two: an older snapshot can land after a newer one. The device keeps the newer one, staged or
/// adopted, whole or advanced; otherwise the switch only the newer one covers would stay hidden
/// until the account's next evidence.
#[test]
fn an_older_snapshot_never_replaces_a_newer_one() {
    let a = account();
    let entries = json!([{"subject_type": "member", "subject_id": kit(), "layer_id": "front"}]);
    let next =
        acked(5, 5, "front.change", Some(&a), json!({"action": "switch", "entries": entries, "effective_at": 2500}));
    let ops = history();
    let mut all = ops.clone();
    all.push(next.clone());
    let (older, newer) = (snapshot("E", &ops), snapshot("E", &all));
    assert!(older.covered < newer.covered);

    // staged: the newer one came through the slot, ahead of the catch-up's tail
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    evidence(&mut r, &newer);
    r.on_frame(ops_frame(&ops), 0);
    evidence(&mut r, &older);
    caught(&mut r, &ops);
    r.on_frame(ops_frame(std::slice::from_ref(&next)), 0);
    assert_eq!(r.store.held_sync.as_ref().unwrap().adopted.as_ref(), Some(&newer));
    assert!(!hidden(&mut r, &next.id), "the other device's switch shows");

    // adopted: a late older one, whole or as an advance, changes nothing
    evidence(&mut r, &older);
    r.on_frame(held_wire::advance_frame(&older), 0);
    let hs = r.store.held_sync.as_ref().unwrap();
    assert_eq!((hs.adopted.as_ref(), &hs.staged), (Some(&newer), &None));
    assert!(!hidden(&mut r, &next.id));

    // the same coverage with other lists is news (a repair, a quarantine), and is taken
    let mut same = newer.clone();
    same.evidence.applied.insert(ops[0].id.clone());
    evidence(&mut r, &same);
    assert_eq!(r.store.held_sync.as_ref().unwrap().adopted.as_ref(), Some(&same));
}

/// Purged ops and a device (I2a2c E1, E2, D-463): it drops the content of an op only on the server's
/// word that the person deleted it for good, and nothing brings it back; of an op an operator purged
/// it keeps its copy and folds a tombstone, as the server does.
mod purged {
    use super::*;
    use crate::op::{held_erased_payload, is_held_erased, is_purged};
    use crate::replica::Record;
    use crate::sync::AckResult;

    /// `log` with op `i` purged as the server stores it: marked, or by an operator.
    fn purge(log: &[Op], i: usize, marked: bool) -> Vec<Op> {
        let mut log = log.to_vec();
        log[i].payload = if marked { held_erased_payload() } else { json!({"purged": true}) };
        log
    }

    /// What the server sends for its log: the evidence, and the purged ops by their stored payload.
    fn sent(epoch: &str, log: &[Op]) -> Snapshot {
        let ids = |f: &dyn Fn(&Op) -> bool| log.iter().filter(|o| f(o)).map(|o| o.id.clone()).collect();
        Snapshot {
            erased: ids(&|o| is_held_erased(&o.payload)),
            purged: ids(&|o| is_purged(&o.payload) && !is_held_erased(&o.payload)),
            ..snapshot(epoch, log)
        }
    }

    fn resolve(n: u64, seq: i64, target: &Op, resolution: &str) -> Op {
        let payload = json!({"resolution": resolution, "review_id": held::item_id(&target.id, &held::Part::Whole)});
        Op { v: 2, ..acked(n, seq, "front.review_resolve", None, payload) }
    }

    /// A device that holds the whole of `ops` and the evidence from before anything was purged.
    fn holding(ops: &[Op]) -> Replica {
        let mut r = device(true);
        r.on_frame(welcome("E", false, true), 0);
        r.on_frame(ops_frame(ops), 0);
        evidence(&mut r, &snapshot("E", ops));
        caught(&mut r, ops);
        let _ = r.take_record_changes();
        r
    }

    fn payload<'a>(r: &'a Replica, id: &str) -> &'a Value {
        &r.store.ops[id].payload
    }

    /// The held split deleted for good: the log the server has, and what this device had before.
    fn erased_split() -> (Vec<Op>, Vec<Op>) {
        let before = history();
        let mut after = purge(&before, 3, true);
        after.push(resolve(5, 5, &before[3], "erase"));
        (before, after)
    }

    #[test]
    fn the_device_drops_the_content_once_it_adopts_evidence_that_lists_the_op() {
        let (before, after) = erased_split();
        let id = &before[3].id;
        let mut r = holding(&before);
        evidence(&mut r, &sent("E", &after));
        assert_eq!(payload(&r, id), &before[3].payload, "staged: the ops it covers are not all here");
        assert!(hidden(&mut r, id), "but out of the view");
        r.on_frame(ops_frame(&after[4..]), 0);
        assert!(is_held_erased(payload(&r, id)));
        assert_eq!(remaps(&mut r), 0);
        assert!(items(r.held_view()).is_empty());
        // the host saves the tombstone over the content
        let saved = r.take_record_changes();
        let row = saved.ops.iter().find(|o| &o.id == id).expect("saved again");
        assert!(is_held_erased(&row.payload));
        // evidence with held review off carries the server's word too
        let mut r = holding(&before[..1]);
        let gone = purge(&before[..1], 0, true);
        let s = sent("E", &gone);
        assert!(!s.active());
        evidence(&mut r, &s);
        assert!(is_held_erased(payload(&r, &before[0].id)));
    }

    /// Every way a copy with content can come to a device that holds the marked tombstone.
    #[test]
    fn device_never_untombstones_held_erase() {
        let (before, after) = erased_split();
        let full = &before[3];
        let id = full.id.as_str();
        let erased = || {
            let mut r = holding(&before);
            evidence(&mut r, &sent("E", &after));
            r.on_frame(ops_frame(&after[4..]), 0);
            assert!(is_held_erased(payload(&r, id)));
            r
        };
        let gone = |r: &mut Replica, how: &str| {
            assert!(is_held_erased(payload(r, id)), "{how}");
            assert_eq!(remaps(r), 0, "{how}: shown");
        };

        // a pull or a repair, from a server that has the content (again)
        let mut r = erased();
        r.on_frame(ops_frame(std::slice::from_ref(full)), 0);
        gone(&mut r, "an ops frame");

        // another tab's copy, confirmed or not, and an operator's tombstone
        for copy in [full.clone(), Op { seq: None, ..full.clone() }, purge(&before, 3, false)[3].clone()] {
            let mut r = erased();
            r.absorb(vec![copy], vec![]);
            gone(&mut r, "another tab's copy");
            assert_eq!(r.store.ops[id].seq, Some(4));
        }

        // the tombstone reaches a tab that still has the content, whichever of the two has the seq
        for (mine, theirs) in [(Some(4), None), (None, Some(4)), (Some(4), Some(4))] {
            let mut tab = Replica::new("tab", 4);
            tab.absorb(vec![Op { seq: mine, ..full.clone() }], vec![]);
            tab.absorb(vec![Op { seq: theirs, payload: held_erased_payload(), ..full.clone() }], vec![]);
            assert!(is_held_erased(payload(&tab, id)), "mine {mine:?}, theirs {theirs:?}");
            assert_eq!(tab.store.ops[id].seq, Some(4));
        }

        // also over a copy with a receipt, which no other copy without one may replace
        let mut tab = Replica::new("tab", 4);
        tab.store.ops.insert(id.into(), crate::server_auth::test_record(full.clone(), false));
        tab.absorb(vec![purge(&before, 3, false)[3].clone()], vec![]);
        assert_eq!(payload(&tab, id), &full.payload, "an operator's tombstone from another tab replaces no receipt");
        tab.absorb(vec![Op { payload: held_erased_payload(), ..full.clone() }], vec![]);
        assert!(is_held_erased(payload(&tab, id)) && matches!(tab.store.ops[id], Record::Unsigned(_)));

        // a takeover or a reload whose saved row is older than the saved evidence
        let mut r = erased();
        let mut saved = r.take_record_changes();
        saved.meta = Some(r.store.clone_meta());
        let rows: Vec<Record> = before.iter().chain(&after[4..]).cloned().map(Record::Unsigned).collect();
        let mut again = Replica::restore("tab", 3, saved.meta, rows, Some(saved.hlc_last));
        again.set_caps(vec![CAP_IDENT3.into()]);
        gone(&mut again, "a saved row");
        assert!(
            again.take_record_changes().ops.iter().any(|o| o.id == id && is_held_erased(&o.payload)),
            "saved again"
        );

        // another tab's unsent copy of the op, when this one holds no row of it
        let mut r = erased();
        r.store.ops.remove(id);
        let unsent =
            Op { seq: None, account_id: None, device_id: None, occurred_at: None, received_at: None, ..full.clone() };
        r.adopt_local(vec![unsent], 0);
        gone(&mut r, "adopted from another tab");

        // a restore: the copy that goes back carries no content, and the new epoch's server, whose own
        // record has the erase too, sends none (one that has not: the test after this one)
        let mut r = erased();
        let out = r.on_frame(welcome("E2", true, true), 0);
        let pushed = out.iter().find_map(|f| match f {
            Frame::Push { ops, restore: true, .. } => ops.iter().find(|o| o.id == id),
            _ => None,
        });
        assert!(is_held_erased(&pushed.expect("sent back").payload));
        r.on_frame(ops_frame(&after), 0);
        evidence(&mut r, &sent("E2", &after));
        gone(&mut r, "a restored server that has the erase on record");
        for copy in [full.clone(), Op { seq: None, ..full.clone() }] {
            r.absorb(vec![copy.clone()], vec![]);
            r.adopt_local(vec![copy], 0);
            gone(&mut r, "a tab's copy, in the new epoch");
        }
    }

    /// The push of the restore copies: its batch, and what it carries.
    fn copies(out: Vec<Frame>) -> (String, Vec<Op>) {
        let push = out.into_iter().find_map(|f| match f {
            Frame::Push { batch, ops, restore: true, .. } => Some((batch, ops)),
            _ => None,
        });
        push.expect("the copies go back")
    }

    /// The restored server's answer to each copy: `ok` where its log has the op, else refused for good.
    fn answers(ops: &[Op], log: &[Op]) -> Vec<AckResult> {
        ops.iter()
            .map(|o| match log.iter().find(|l| l.id == o.id) {
                Some(stored) => AckResult::ok(stored),
                None => AckResult::err(o.id.clone(), "forbidden", "not on this server's record".into(), false),
            })
            .collect()
    }

    #[test]
    fn pause_survives_a_retry_and_clears_on_the_last_answer() {
        let before = history();
        let mut r = holding(&before);
        let decision = |n| Op {
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            ..resolve(n, 5, &before[3], "discard")
        };
        let (a, b) = (decision(5), decision(6));
        let paused = |r: &mut Replica| serde_json::from_str::<Value>(&r.held_answer()).unwrap()["paused"] == true;
        let batch = |out: Vec<Frame>| {
            out.into_iter()
                .find_map(|f| match f {
                    Frame::Push { batch, .. } => Some(batch),
                    _ => None,
                })
                .expect("sent")
        };
        let wait = |r: &mut Replica, batch: String, op: &Op, code: &str, now| {
            let later = AckResult::later(op.id.clone(), code, "wait".into(), 60_000);
            r.on_frame(Frame::Ack { batch, results: vec![later] }, now);
        };
        let first = batch(r.adopt_local(vec![a.clone()], 0));
        let second = batch(r.adopt_local(vec![b.clone()], 1));
        assert!(!paused(&mut r));
        wait(&mut r, "stale".into(), &a, "held_paused", 1);
        assert!(!paused(&mut r));
        wait(&mut r, first, &a, "held_paused", 2);
        assert!(paused(&mut r));
        assert!(r.take_record_changes().meta.is_some());
        wait(&mut r, second, &b, "held_paused", 3);
        let mut restarted = reopened(&mut r);
        assert!(!paused(&mut restarted));
        assert_eq!(restarted.held().len(), 2);
        let retry = batch(r.tick(60_002));
        assert!(paused(&mut r));
        wait(&mut r, retry, &a, "slow_mode", 60_002);
        assert!(paused(&mut r), "the other decision");
        let last = batch(r.tick(60_003));
        assert!(paused(&mut r), "even in flight");
        wait(&mut r, last, &b, "unit_waiting", 60_003);
        assert!(!paused(&mut r), "other waits alone");
        let retry = batch(r.tick(120_002));
        wait(&mut r, retry, &a, "held_paused", 120_002);
        assert!(paused(&mut r));
        assert!(r.cancel_held(&a.id));
        assert!(!paused(&mut r));
    }

    fn reopened(r: &mut Replica) -> Replica {
        let saved = r.take_record_changes();
        let rows = r.store.ops.values().cloned().collect();
        let mut again = Replica::restore("tab", 3, Some(r.store.clone_meta()), rows, Some(saved.hlc_last));
        again.set_caps(vec![CAP_IDENT3.into()]);
        again
    }

    /// The server was restored to before the erase, and its own record does not name it: what the server
    /// delivers is the change, and a marker must not outlive its erase (step 9, M2). Whatever comes first,
    /// this device shows what every other device shows, and holds nothing back.
    #[test]
    fn a_marker_the_restored_server_does_not_confirm_gives_way_to_its_content() {
        let (before, after) = erased_split();
        let id = before[3].id.as_str();
        for order in ["ack, ops, evidence", "ops, ack, evidence", "evidence, ack, ops", "ack, reopen, ops, evidence"] {
            let mut r = holding(&before);
            evidence(&mut r, &sent("E", &after));
            r.on_frame(ops_frame(&after[4..]), 0);
            let (batch, ops) = copies(r.on_frame(welcome("E2", true, true), 0));
            assert!(ops.iter().any(|o| o.id == id && is_held_erased(&o.payload)), "{order}: no content goes back");
            for what in order.split(", ") {
                match what {
                    "ack" => {
                        r.on_frame(Frame::Ack { batch: batch.clone(), results: answers(&ops, &before) }, 0);
                    }
                    "ops" => {
                        r.on_frame(ops_frame(&before), 0);
                    }
                    "evidence" => evidence(&mut r, &snapshot("E2", &before)),
                    _ => {
                        r = reopened(&mut r);
                        r.on_frame(welcome("E2", false, true), 0);
                    }
                }
            }
            caught(&mut r, &before);
            assert_eq!(payload(&r, id), &before[3].payload, "{order}: the server's word");
            assert_eq!(r.store.ops[id].seq, Some(4), "{order}");
            assert!(r.sync_issues().is_empty(), "{order}: {:?}", r.sync_issues());
            let shown = items(r.held_view());
            assert_eq!(shown.len(), 1, "{order}: it waits for the person again");
            assert_eq!((shown[0].op_id.as_str(), shown[0].resolution), (id, None), "{order}");
            // and once the person deletes it again, it is gone again
            let mut again = purge(&before, 3, true);
            again.push(resolve(6, 5, &before[3], "erase"));
            evidence(&mut r, &sent("E2", &again));
            r.on_frame(ops_frame(&again[4..]), 0);
            assert!(is_held_erased(payload(&r, id)), "{order}: deleted again");
            r.on_frame(ops_frame(std::slice::from_ref(&before[3])), 0);
            assert!(is_held_erased(payload(&r, id)), "{order}: and final");
        }
    }

    /// The server was restored to before the change was made, and its record does not name it: it refuses the
    /// tombstone and the decision. Neither says anything a person could act on, so neither becomes a sync
    /// issue or waits in the outbox (step 9, L1); another device's copy of the change still comes.
    #[test]
    fn a_refused_copy_of_a_deletion_is_let_go() {
        let (before, after) = erased_split();
        let (id, erase) = (before[3].id.as_str(), after[4].id.as_str());
        for reopen in [false, true] {
            let mut r = holding(&before);
            evidence(&mut r, &sent("E", &after));
            r.on_frame(ops_frame(&after[4..]), 0);
            let (batch, ops) = copies(r.on_frame(welcome("E2", true, true), 0));
            assert!([id, erase].iter().all(|i| ops.iter().any(|o| &o.id == i)), "both go back");
            r.on_frame(Frame::Ack { batch, results: answers(&ops, &before[..3]) }, 0);
            assert!(r.sync_issues().is_empty(), "{:?}", r.sync_issues());
            assert!(!r.store.restore_pending(), "nothing waits");
            assert!([id, erase].iter().all(|i| !r.store.ops.contains_key(*i)));
            let saved = r.take_record_changes();
            assert!([id, erase].iter().all(|i| saved.removed.iter().any(|gone| gone == i)), "nor on the disk");
            assert!(saved.meta.is_some_and(|m| [id, erase].iter().all(|i| m.dropped.contains(*i))));
            if reopen {
                r = reopened(&mut r);
                r.on_frame(welcome("E2", false, true), 0);
            }
            // a tab of this device that still has the content sends none of it
            let unsent = Op {
                seq: None,
                account_id: None,
                device_id: None,
                occurred_at: None,
                received_at: None,
                ..before[3].clone()
            };
            r.adopt_local(vec![unsent], 0);
            assert!(!r.store.ops.contains_key(id));
            // the second device had the content still, and the server took it: one device's word was not enough
            r.on_frame(ops_frame(&before), 0);
            evidence(&mut r, &snapshot("E2", &before));
            caught(&mut r, &before);
            assert_eq!(payload(&r, id), &before[3].payload);
            assert_eq!(items(r.held_view()).len(), 1, "it waits for the person again");
            assert!(r.sync_issues().is_empty());
        }
    }

    /// Only that: a deletion the person makes now and the server refuses is told to them, and what is refused
    /// for now, or until an update, stays to be sent.
    #[test]
    fn only_a_final_no_to_a_restore_copy_of_a_deletion_is_let_go() {
        let (before, after) = erased_split();
        let (id, erase) = (before[3].id.as_str(), after[4].id.as_str());
        let answer = |code: &str, retry| {
            let mut r = holding(&before);
            evidence(&mut r, &sent("E", &after));
            r.on_frame(ops_frame(&after[4..]), 0);
            let (batch, ops) = copies(r.on_frame(welcome("E2", true, true), 0));
            let results = ops.iter().map(|o| AckResult::err(o.id.clone(), code, "no".into(), retry)).collect();
            r.on_frame(Frame::Ack { batch, results }, 0);
            r
        };
        // every other copy that is refused is still shown
        let r = answer("forbidden", false);
        let shown: Vec<String> = r.sync_issues().into_iter().map(|i| i.id).collect();
        assert_eq!(shown, [&before[0].id, &before[1].id, &before[2].id].map(String::clone));
        for (code, retry) in [("suspended", true), ("upgrade_required", false)] {
            let r = answer(code, retry);
            assert!([id, erase].iter().all(|i| r.store.ops.contains_key(*i)), "{code}: kept");
            assert!(is_held_erased(payload(&r, id)), "{code}");
        }

        // a decision with more in it than one has: nobody here knows what that is, so it is shown
        for (key, value) in
            [("note", json!("words")), ("review_id", json!(before[3].id)), ("by", json!([before[3].id]))]
        {
            let mut odd = after.clone();
            odd[4].payload[key] = value;
            let mut r = holding(&before);
            evidence(&mut r, &sent("E", &after));
            r.on_frame(ops_frame(&odd[4..]), 0);
            let (batch, ops) = copies(r.on_frame(welcome("E2", true, true), 0));
            r.on_frame(Frame::Ack { batch, results: answers(&ops, &before[..3]) }, 0);
            let shown: Vec<String> = r.sync_issues().into_iter().map(|i| i.id).collect();
            assert_eq!(shown, [erase], "{key}");
        }

        // the person's own decision, sent now
        let mut r = holding(&before);
        let decision = Op {
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            ..after[4].clone()
        };
        let out = r.adopt_local(vec![decision], 0);
        let batch = out.iter().find_map(|f| match f {
            Frame::Push { batch, restore: false, .. } => Some(batch.clone()),
            _ => None,
        });
        let no = AckResult::err(erase.into(), "forbidden", "no".into(), false);
        r.on_frame(Frame::Ack { batch: batch.expect("sent"), results: vec![no] }, 0);
        assert_eq!(r.sync_issues().into_iter().map(|i| i.id).collect::<Vec<_>>(), [erase]);
        assert!(r.dismiss_issue(erase) && r.sync_issues().is_empty(), "and the person can let it go");
    }

    /// The content can also come after the evidence: a pull of an op the device did not hold.
    #[test]
    fn content_that_arrives_after_the_evidence_is_not_kept() {
        let (before, after) = erased_split();
        let mut r = holding(&[&before[..3], &after[4..]].concat());
        evidence(&mut r, &sent("E", &after));
        assert!(!r.store.ops.contains_key(&before[3].id));
        r.on_frame(ops_frame(&before[3..]), 0);
        assert!(is_held_erased(payload(&r, &before[3].id)));
    }

    /// An erase decision from before the marker (or from a client that knows none) names an op nobody
    /// deleted: whatever its seq, the device keeps the copy, and the change still waits.
    #[test]
    fn pre_ident3_seq_bearing_erase_never_invalidates_device_copy() {
        let mut log = history();
        log.push(resolve(5, 5, &log[3], "erase"));
        let mut r = holding(&log[..4]);
        evidence(&mut r, &sent("E", &log));
        r.on_frame(ops_frame(&log[4..]), 0);
        caught(&mut r, &log);
        assert!(r.store.held_sync.as_ref().unwrap().adopted.as_ref().is_some_and(|s| s.covered == 5));
        assert_eq!(payload(&r, &log[3].id), &log[3].payload);
        let shown = items(r.held_view());
        assert_eq!(shown.len(), 1, "still for the person to decide");
        assert_eq!((&shown[0].op_id, shown[0].resolution), (&log[3].id, None));
    }

    /// D-463: the device keeps its copy of what an operator purged. The held change is gone on the
    /// server, so it is out of the view too, not shown as applied because no evidence holds it.
    #[test]
    fn cli_purge_tombstone_keeps_device_copy() {
        let before = history();
        let after = purge(&before, 3, false);
        let s = sent("E", &after);
        assert!(s.erased.is_empty() && s.purged.contains(&before[3].id));
        let mut r = holding(&before);
        evidence(&mut r, &s);
        let check = |r: &mut Replica| {
            assert_eq!(r.store.held_sync.as_ref().unwrap().adopted.as_ref(), Some(&s));
            assert_eq!(payload(r, &before[3].id), &before[3].payload, "the copy stays");
            assert!(items(r.held_view()).is_empty());
            assert_eq!(remaps(r), 0, "the held split does not come into effect");
        };
        check(&mut r);
        let saved = r.take_record_changes();
        assert!(saved.ops.is_empty(), "nothing is written over it");
        let rows: Vec<Record> = before.iter().cloned().map(Record::Unsigned).collect();
        let mut again = Replica::restore("tab", 3, saved.meta, rows, Some(saved.hlc_last));
        again.set_caps(vec![CAP_IDENT3.into()]);
        check(&mut again);
    }

    /// An operator purged the decision, not the change: the server folds it as if it was never made,
    /// and so does a device that still holds the decision in full.
    #[test]
    fn cli_purged_resolution_folds_as_purged_on_a_device_that_keeps_its_copy() {
        for resolution in ["apply", "discard"] {
            let mut before = history();
            before.push(resolve(5, 5, &before[3], resolution));
            let mut r = holding(&before);
            let decided = held::fold(&account(), &before, &Evidence::default());
            assert_eq!(items(r.held_view()), decided.items);
            assert!(decided.items.iter().any(|i| i.op_id == before[3].id && i.resolution.is_some()));

            let after = purge(&before, 4, false);
            let s = sent("E", &after);
            evidence(&mut r, &s);
            let want = held::restore_evidence(&account(), &after, &s.evidence, &BTreeSet::new()).unwrap();
            assert!(want.mask.out.contains(&before[3].id), "{resolution}: waits again");
            assert_eq!(items(r.held_view()), want.items, "{resolution}");
            assert_eq!(remaps(&mut r), 0, "{resolution}");
            for o in &before[..4] {
                assert_eq!(hidden(&mut r, &o.id), want.mask.out.contains(&o.id), "{resolution}: {}", o.kind);
            }
            let item = held::item_id(&before[3].id, &held::Part::Whole);
            assert_eq!(erasable(&mut r, &item), want.never_applied.contains(&before[3].id), "{resolution}");
            assert_eq!(payload(&r, &before[4].id), &before[4].payload, "{resolution}: the copy stays");
        }
    }

    /// The turn-on itself, purged by an operator: its tombstone keeps the key (D-546), and the device
    /// folds with that, not with the value it still holds.
    #[test]
    fn a_purged_turn_on_folds_as_the_server_folds_it() {
        let before = history();
        let mut after = before.clone();
        after[1].payload = json!({"purged": true, "key": HOLDS_ON});
        let s = sent("E", &after);
        assert_eq!(s.tombstone(&before[1]).map(|o| o.payload), Some(after[1].payload.clone()));
        assert_eq!(s.tombstone(&after[1]), None, "a copy that is one already");
        let mut r = holding(&before);
        let quarantined =
            Snapshot { evidence: Evidence { quarantined: true, erase_fence_seq: 4, ..Default::default() }, ..s };
        evidence(&mut r, &quarantined);
        let want = closed(&account(), &after.iter().collect::<Vec<_>>(), &quarantined.evidence);
        assert_eq!(items(r.held_view()), want.items);
        for o in before.iter().filter(|o| o.id != before[1].id) {
            assert_eq!(hidden(&mut r, &o.id), want.mask.out.contains(&o.id), "{}", o.kind);
        }
    }

    /// The word counts for the account's own ledger ops only: a list that names anything else drops
    /// nothing.
    #[test]
    fn a_list_that_names_another_kind_or_scope_drops_nothing() {
        let mut log = history();
        log.push(acked(5, 5, "member.set", Some(&kit()), json!({"name": "Kit"})));
        let other = Op { scope: "space:x".into(), ..acked(6, 6, "front.switch", None, json!({"fronters": []})) };
        let mut r = holding(&log);
        r.absorb(vec![other.clone()], vec![]);
        let mut s = snapshot("E", &log);
        s.covered = 5;
        s.erased = [log[4].id.clone(), other.id.clone()].into();
        evidence(&mut r, &s);
        assert_eq!(r.store.held_sync.as_ref().unwrap().adopted.as_ref(), Some(&s));
        assert_eq!(payload(&r, &log[4].id), &log[4].payload);
        assert_eq!(payload(&r, &other.id), &other.payload);
    }

    /// Every op of the account's named front is purged: the device shows no front of its own making, as
    /// the server, whose log parses none (the random histories' seed 269).
    #[test]
    fn purged_front_ops_alone_make_no_front_system() {
        let before = history();
        let mut after = purge(&before, 0, false);
        after[2].payload = json!({"purged": true});
        let mut r = holding(&before);
        assert!(r.projection().front_systems.contains_key(&account()));
        evidence(&mut r, &sent("E", &after));
        assert!(!r.projection().front_systems.contains_key(&account()));
    }

    /// The same while a new epoch catches up: the evidence that named them is forgotten at the Welcome,
    /// and what it named is not, until the new epoch's evidence says otherwise.
    #[test]
    fn purged_front_ops_make_no_front_system_while_a_new_epoch_catches_up() {
        let before = history();
        let mut after = purge(&before, 0, false);
        after[2].payload = json!({"purged": true});
        for reconcile in [false, true] {
            let mut r = holding(&before);
            evidence(&mut r, &sent("E", &after));
            let shown = |r: &mut Replica| r.projection().front_systems.contains_key(&account());
            assert!(!shown(&mut r));
            for epoch in ["E2", "E3"] {
                r.on_frame(welcome(epoch, reconcile, true), 0);
                assert!(!shown(&mut r), "{epoch}, reconcile {reconcile}: an empty front system came back");
            }
            // saved and opened again before any evidence of the new epoch
            let saved = r.take_record_changes();
            let rows: Vec<Record> = r.store.ops.values().cloned().collect();
            let mut again = Replica::restore("tab", 3, saved.meta, rows, Some(saved.hlc_last));
            again.set_caps(vec![CAP_IDENT3.into()]);
            assert!(!shown(&mut again), "reconcile {reconcile}: opened again");
            // a server restored to before the purge has them: its word is the newer one
            if !reconcile {
                let more = [&before[..], &[acked(9, 9, "member.set", Some(&kit()), json!({"name": "Kit"}))]].concat();
                evidence(&mut r, &snapshot("E3", &more));
                assert!(r.store.held_sync.as_ref().unwrap().adopted.is_none(), "it covers an op that is not here yet");
                assert!(!shown(&mut r), "staged: what was purged is still out, so there is nothing to show");
                r.on_frame(ops_frame(&more), 0);
                caught(&mut r, &more);
                assert!(shown(&mut r), "the new epoch's evidence names none of them");
            }
        }
    }

    /// The marker is final only where "Delete forever" reaches: the account's own ledger ops. Anywhere
    /// else it is a tombstone like any other (review M1): another member of a shared space can get one
    /// stored under somebody's message, and the server's real copy must still replace it.
    #[test]
    fn a_marker_outside_the_accounts_own_ledger_is_not_final() {
        let marked = |o: &Op| Op { payload: held_erased_payload(), ..o.clone() };
        let base = |n, kind: &str, payload| acked(n, n as i64, kind, Some(&new_id(7, [n as u8; 10])), payload);
        let space = |o: Op| Op { scope: "space:x".into(), account_id: Some(new_id(9, [0xbb; 10])), ..o };
        let cases = [
            space(base(11, "message.send", json!({"channel_id": "c", "text": "hi"}))),
            space(base(12, "front.switch", json!({"fronters": []}))),
            base(13, "member.set", json!({"name": "Kit"})),
            Op {
                scope: format!("account:{}", new_id(9, [0xbb; 10])),
                ..base(14, "front.switch", json!({"fronters": []}))
            },
        ];
        for o in &cases {
            let how = format!("{} in {}", o.kind, o.scope);
            let page = |o: &Op| Frame::Ops { scope: o.scope.clone(), ops: vec![o.clone()], to: o.seq.unwrap() };
            let connected = || {
                let mut r = device(true);
                let Frame::Welcome {
                    mut scopes,
                    server_time,
                    epoch,
                    account_id,
                    offset_ms,
                    max_seq,
                    reconcile,
                    core_min,
                    read_only,
                    enabled_caps,
                    access,
                } = welcome("E", false, true)
                else {
                    unreachable!()
                };
                if !scopes.contains(&o.scope) {
                    scopes.push(o.scope.clone());
                }
                r.on_frame(
                    Frame::Welcome {
                        scopes,
                        server_time,
                        epoch,
                        account_id,
                        offset_ms,
                        max_seq,
                        reconcile,
                        core_min,
                        read_only,
                        enabled_caps,
                        access: Default::default(),
                    },
                    0,
                );
                r
            };
            // the server's copy after a marked one, in an ops frame
            let mut r = connected();
            r.on_frame(page(&marked(o)), 0);
            assert!(is_held_erased(payload(&r, &o.id)), "{how}: taken as the tombstone it is");
            r.on_frame(page(o), 0);
            assert_eq!(payload(&r, &o.id), &o.payload, "{how}: the server's content");
            // from the disk and from another tab
            let mut r = connected();
            r.on_frame(page(&marked(o)), 0);
            r.absorb(vec![o.clone()], vec![]);
            assert_eq!(payload(&r, &o.id), &o.payload, "{how}: another tab's content");
            // a marked copy has no way past the rules that keep a tab's better copy
            r.absorb(vec![Op { seq: None, ..marked(o) }], vec![]);
            assert_eq!(payload(&r, &o.id), &o.payload, "{how}: an unconfirmed marked copy");
            let mut r = connected();
            r.store.ops.insert(o.id.clone(), crate::server_auth::test_record(o.clone(), false));
            r.absorb(vec![marked(o)], vec![]);
            assert_eq!(payload(&r, &o.id), &o.payload, "{how}: a copy with a receipt");
        }
    }
}
