//! A device's held view (I2a2a step 4): evidence and ops in either order, a snapshot staged until
//! its ops are here, a reload in the middle, a new epoch, and nothing at all with the cap off.

use super::*;
use crate::hlc::Hlc;
use crate::id::new_id;
use crate::identity::held::HOLDS_ON;
use crate::replica::Replica;
use serde_json::{Value, json};

fn account() -> String {
    new_id(1, [0xac; 10])
}

fn scope() -> String {
    format!("account:{}", account())
}

fn kit() -> String {
    new_id(2, [0x11; 10])
}

fn acked(n: u64, seq: i64, kind: &str, entity: Option<&str>, payload: Value) -> Op {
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
fn history() -> Vec<Op> {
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
fn snapshot(epoch: &str, ops: &[Op]) -> Snapshot {
    let mut evidence = held::fold(&account(), ops, &Evidence::default()).evidence;
    evidence.judged.clear();
    evidence.before.clear();
    evidence.through_seq = ops.iter().filter_map(|o| o.seq).max();
    let covered = ops.iter().filter_map(|o| o.seq).max().unwrap_or(0);
    Snapshot { account_id: account(), epoch: epoch.into(), covered, evidence }
}

fn welcome(epoch: &str, reconcile: bool, server_caps: bool) -> Frame {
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
    }
}

fn device(device_caps: bool) -> Replica {
    let mut r = Replica::new("phone", 3);
    if device_caps {
        r.set_caps(vec![CAP_IDENT3.into()]);
    }
    r
}

fn ops_frame(ops: &[Op]) -> Frame {
    Frame::Ops { scope: scope(), ops: ops.to_vec(), to: ops.last().and_then(|o| o.seq).unwrap() }
}

fn evidence(r: &mut Replica, s: &Snapshot) {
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
        let view = r.held_view().cloned().unwrap();
        assert_eq!(items(Some(&view)), want.items);
        assert!(view.overlay.hidden.contains(&ops[3].id));
        let item = &want.items[0].item_id;
        assert_eq!(can_erase(Some(&view), item), want.never_applied.contains(&ops[3].id));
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
    let mut again = Replica::restore("phone", 3, saved.meta, saved.ops, Some(saved.hlc_last));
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
    assert!(!can_erase(r.held_view(), "anything"), "nothing is erased while settling");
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
    assert_eq!(plain.3.version, 16);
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
    let stamped = Op { seq: Some(4), account_id: Some(account()), device_id: Some("phone".into()), ..mine.clone() };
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
        device_id: Some("phone".into()),
        error: None,
    };
    r.on_frame(Frame::Ack { batch, results: vec![ack] }, 0);
    assert!(r.store.held_sync.as_ref().unwrap().adopted.is_some(), "the ack completes what it covers");
}
