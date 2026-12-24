//! What a device does with its remaps around their first sync (D-551): a batch made before the
//! update, and a remap undone before it was sent.

use crate::id::new_id;
use crate::op::Op;
use crate::replica::held::tests::{account, device, evidence, kit, ops_frame, scope, snapshot, welcome};
use crate::replica::turn_on::tests::{kinds, planned, pushes, refuse, remap_payload, take, write};
use crate::replica::{DeviceNow, NewOp, Replica};
use crate::sync::{AckError, CAP_IDENT3, Egress};
use serde_json::{Value, json};

fn id(n: u8) -> String {
    new_id(1_700_000_000_000, [n; 10])
}

fn new_op(kind: &str, entity: Option<&str>, payload: Value) -> NewOp {
    NewOp {
        kind: kind.into(),
        scope: scope(),
        entity_id: entity.map(str::to_string),
        payload,
        member_id: None,
        user_time: None,
    }
}

/// The batch a step-1 sheet writes at `at`: an heir, an archive, the remap naming both, then two switches moved
/// to Trash. Ids from `n` up; the ids in the order they go.
fn step1(r: &mut Replica, n: u8, at: i64) -> Vec<String> {
    let heir = id(n + 9);
    let batch = vec![
        (id(n), new_op("member.create", Some(&heir), json!({"name": "Kb"}))),
        (id(n + 1), new_op("member.archive", Some(&kit()), json!({}))),
        (
            id(n + 2),
            new_op(
                "remap.create",
                Some(&id(n + 8)),
                remap_payload(&heir, json!({"companion_ids": [id(n), id(n + 1)]})),
            ),
        ),
        (id(n + 3), new_op("front.retract", None, json!({"target_op_id": id(200)}))),
        (id(n + 4), new_op("front.change", Some(&account()), json!({"action": "retract", "target_op_id": id(201)}))),
    ];
    let now = DeviceNow { now: at, tz_offset_min: 0, mono: None, boot_id: None };
    r.create_batch_with(batch, &now, Egress::Unsigned).unwrap().0
}

/// Every op a server with held review on (and nothing else in the log) is sent, each batch accepted.
fn sent_when_on(r: &mut Replica) -> Vec<Op> {
    let mut out = pushes(r.on_frame(welcome("E", false, true), 5000));
    for f in crate::identity::held_wire::to_frames(&snapshot("E", &[]), 512) {
        out.extend(pushes(r.on_frame(f, 5000)));
    }
    let (mut all, mut seq) = (Vec::new(), 1);
    while !out.is_empty() {
        let (batch, ops) = out.remove(0);
        out.extend(pushes(take(r, &batch, &ops, seq)));
        seq += ops.len() as i64;
        all.extend(ops);
    }
    all
}

fn reload(r: &mut Replica) -> Replica {
    let saved = r.take_record_changes();
    let mut r = Replica::restore("tab", 3, saved.meta, saved.ops, Some(saved.hlc_last));
    r.set_caps(vec![CAP_IDENT3.into()]);
    r
}

/// A remap made before the update and still unsent goes nowhere, whole: its companions and its moves to Trash
/// neither. One Sync issue has its entries; Dismiss drops all of it and nothing else.
#[test]
fn step1_batch_kept_back_and_dismiss_drops_it_whole() {
    // also when an older build had it refused until the update (it would come back at this Welcome)
    for refused_before in [false, true] {
        let mut r = device(true);
        let first = step1(&mut r, 10, 1000);
        let second = step1(&mut r, 30, 1001);
        let after = write(&mut r, "member.set", Some(&kit()), json!({"name": "Kit!"}), 1002).0;
        if refused_before {
            for id in first.iter().chain(&second) {
                let error = AckError {
                    code: crate::sync::UPGRADE_REQUIRED.into(),
                    message: String::new(),
                    retry: false,
                    retry_after_ms: None,
                };
                r.store.rejected.insert(id.clone(), error);
            }
        }
        let sent = sent_when_on(&mut r);
        assert_eq!(kinds(&sent), ["member.set", "pref.set"], "{refused_before}");
        let issues = r.sync_issues();
        let heads = [&first[2], &second[2]];
        assert_eq!(issues.iter().map(|i| &i.id).collect::<Vec<_>>(), heads, "one for each remap");
        assert_eq!((issues[0].kind.as_str(), issues[0].code.as_str()), ("remap.create", "made_before_update"));
        assert_eq!(issues[0].message, "Made before the update: make this remap again.");
        assert_eq!(issues[0].payload["entries"][0]["from"][0], json!(kit()), "it lists the remap's entries");
        assert!(r.projection().row("member", &id(19)).is_none(), "nothing of it shows as done");
        // kept back for good: also over a restart and the next Welcome
        let mut r = reload(&mut r);
        assert!(pushes(r.on_frame(welcome("E", false, true), 6000)).is_empty());
        assert_eq!(r.sync_issues().len(), 2);
        assert!(r.dismiss_issue(&first[2]));
        assert_eq!(r.sync_issues().iter().map(|i| &i.id).collect::<Vec<_>>(), [&second[2]]);
        for id in &first {
            assert_eq!(r.op_status(id), "unknown", "dropped");
        }
        for id in &second {
            assert_eq!(r.op_status(id), "refused", "the other one is as it was");
        }
        assert!(r.dismiss_issue(&second[2]));
        assert!(r.sync_issues().is_empty());
        assert_eq!((r.op_status(&after.id), r.pending_count()), ("confirmed", 0));
    }
}

/// What goes back with the remap is what it names and the moves to Trash right behind it, not what happens to
/// share its time: two batches made in one millisecond are two batches.
#[test]
fn step1_keep_back_ignores_same_millisecond_batch() {
    let mut r = device(true);
    let before = write(&mut r, "front.retract", None, json!({"target_op_id": id(202)}), 1000).0;
    let batch = step1(&mut r, 10, 1000);
    let now = DeviceNow { now: 1000, tz_offset_min: 0, mono: None, boot_id: None };
    let other = vec![
        (id(50), new_op("member.create", Some(&id(59)), json!({"name": "Moss"}))),
        (id(51), new_op("front.retract", None, json!({"target_op_id": id(203)}))),
    ];
    let other = r.create_batch_with(other, &now, Egress::Unsigned).unwrap().0;
    // a remap that names nothing it wrote is no batch
    let plain = write(&mut r, "remap.create", Some(&id(60)), remap_payload(&id(59), json!({})), 1000).0;
    let sent: Vec<String> = sent_when_on(&mut r).into_iter().filter(|o| o.kind != "pref.set").map(|o| o.id).collect();
    assert_eq!(crate::sort::set(sent), crate::sort::set([before.id, other[0].clone(), other[1].clone(), plain.id]));
    assert_eq!(r.sync_issues().iter().map(|i| &i.id).collect::<Vec<_>>(), [&batch[2]]);
}

/// The connection was lost halfway: what the server took of the batch stays as it is, and what it refused keeps
/// its own reason. Only the rest is kept back, and dismissed.
#[test]
fn a_step1_batch_half_sent_keeps_what_was_answered() {
    let mut r = device(true);
    let batch = step1(&mut r, 10, 1000);
    let (name, ops) = pushes(r.on_frame(welcome("E", false, false), 2000)).remove(0);
    let (name, ops) = pushes(take(&mut r, &name, &ops[..1], 1)).remove(0);
    let forbidden =
        |_: &Op| AckError { code: "forbidden".into(), message: "No.".into(), retry: false, retry_after_ms: None };
    refuse(&mut r, &name, &ops[..1], forbidden);
    r.disconnect();
    assert_eq!(kinds(&sent_when_on(&mut r)), ["pref.set"]);
    let issues = r.sync_issues();
    let codes: Vec<_> = issues.iter().map(|i| (i.id.as_str(), i.code.as_str())).collect();
    assert_eq!(codes, [(batch[1].as_str(), "forbidden"), (batch[2].as_str(), "made_before_update")]);
    assert!(r.dismiss_issue(&batch[2]));
    assert_eq!((r.op_status(&batch[0]), r.op_status(&batch[1])), ("confirmed", "refused"));
    assert!(r.projection().row("member", &id(19)).is_some(), "the new member the server has is there");
}

/// A plain v1 remap with a new member, made **after** the update, is an ordinary remap: it goes.
#[test]
fn a_remap_made_after_the_update_is_never_kept_back() {
    let mut r = device(true);
    sent_when_on(&mut r);
    r.disconnect();
    let batch = step1(&mut r, 10, 6000);
    let sent: Vec<String> =
        pushes(r.on_frame(welcome("E", false, true), 7000)).into_iter().flat_map(|p| p.1).map(|o| o.id).collect();
    assert!(batch[..2].iter().all(|id| sent.contains(id)), "{sent:?}");
    assert!(r.sync_issues().is_empty());
}

/// The server had the remap after all (its ack was lost before the update): its copy comes back, and what was
/// kept back with it goes on its way, as before the update. Nothing is left hidden.
#[test]
fn a_batch_whose_remap_had_arrived_is_let_go() {
    let mut r = device(true);
    let batch = step1(&mut r, 10, 1000);
    let header = r.store.ops[&batch[2]].op().clone();
    sent_when_on(&mut r);
    let arrived = Op {
        seq: Some(9),
        account_id: Some(account()),
        device_id: Some("tab".into()),
        occurred_at: Some(1000),
        received_at: Some(1000),
        ..header
    };
    let sent: Vec<String> =
        pushes(r.on_frame(ops_frame(&[arrived]), 5000)).into_iter().flat_map(|p| p.1).map(|o| o.id).collect();
    assert_eq!(crate::sort::set(sent), crate::sort::set([0, 1, 3, 4].map(|i| batch[i].clone())));
    assert!(r.sync_issues().is_empty());
}

// ─── undone before its first sync ────────────────────────────────────────────

/// An heir, a remap with a plan and its reversal, written without a connection.
fn undone(r: &mut Replica) -> (Op, Op, Op) {
    let heir = write(r, "member.create", Some(&id(19)), json!({"name": "Kb"}), 1000).0;
    let header = write(r, "remap.create", Some(&id(18)), planned(&id(19)), 1001).0;
    let back = write(r, "remap.reverse", Some(&id(18)), json!({"reversed": true}), 1002).0;
    (heir, header, back)
}

/// Owner, 2026-12-24: the edits of a remap that was undone before its first sync are not made. The server
/// judges the header first, so neither op is sent; the new member stays, an ordinary member.
#[test]
fn a_remap_undone_before_its_first_sync_is_never_sent() {
    let mut r = device(true);
    let (heir, header, back) = undone(&mut r);
    assert_eq!(r.remaps(&account()).iter().map(|m| m.reversed).collect::<Vec<_>>(), [true], "undone, offline");
    let mut r = reload(&mut r);
    let sent = sent_when_on(&mut r);
    assert_eq!(kinds(&sent), ["member.create", "pref.set"]);
    assert_eq!(sent[0].id, heir.id);
    assert!(r.remaps(&account()).is_empty() && r.sync_issues().is_empty() && r.pending_count() == 0);
    let mut r = reload(&mut r);
    assert!(pushes(r.on_frame(welcome("E", false, true), 6000)).is_empty());
    assert_eq!((r.op_status(&header.id), r.op_status(&back.id)), ("unknown", "unknown"));

    // undone, then applied again, both offline: it goes, as the person left it
    let mut r = device(true);
    undone(&mut r);
    write(&mut r, "remap.reverse", Some(&id(18)), json!({"reversed": false}), 1003);
    let sent = sent_when_on(&mut r);
    assert_eq!(kinds(&sent), ["member.create", "pref.set", "remap.create", "remap.reverse", "remap.reverse"]);

    // connected, while the remap still waits for the turn-on: the same, at once
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 5000);
    evidence(&mut r, &snapshot("E", &[]));
    undone(&mut r);
    assert!(r.remaps(&account()).is_empty());
}

/// Once a push may have carried the remap, undoing it is a reversal like any other: on its way it is not
/// taken back, and if the server turns out to have it, it is reversed there.
#[test]
fn a_remap_that_may_have_been_sent_is_reversed() {
    // on its way on this connection
    let mut r = device(true);
    sent_when_on(&mut r);
    let (header, out) = write(&mut r, "remap.create", Some(&id(18)), planned(&kit()), 6000);
    let (batch, ops) = pushes(out).remove(0);
    assert_eq!(ops[0].id, header.id);
    let (back, out) = write(&mut r, "remap.reverse", Some(&id(18)), json!({"reversed": true}), 6001);
    assert!(pushes(out).is_empty(), "it waits for the remap it names");
    let out = pushes(take(&mut r, &batch, &ops, 9));
    assert_eq!(out[0].1[0].id, back.id);

    // sent on a connection that ended before the ack, and the server has it
    for reversed_there in [false, true] {
        let mut r = device(true);
        sent_when_on(&mut r);
        let (header, out) = write(&mut r, "remap.create", Some(&id(18)), planned(&kit()), 6000);
        assert_eq!(pushes(out).len(), 1);
        r.disconnect();
        let (back, _) = write(&mut r, "remap.reverse", Some(&id(18)), json!({"reversed": true}), 6001);
        let mut r = reload(&mut r);
        assert!(pushes(r.on_frame(welcome("E", false, true), 7000)).is_empty());
        let stamped = |o: &Op, seq| Op {
            seq: Some(seq),
            account_id: Some(account()),
            device_id: Some("tab".into()),
            occurred_at: Some(6000),
            received_at: Some(6000),
            ..o.clone()
        };
        let mut there = vec![stamped(&header, 9)];
        if reversed_there {
            there.push(stamped(&back, 10));
        }
        let sent: Vec<Op> = pushes(r.on_frame(ops_frame(&there), 7000)).into_iter().flat_map(|p| p.1).collect();
        if reversed_there {
            assert!(sent.is_empty(), "the server has its reversal too: {sent:?}");
            continue;
        }
        assert_eq!(kinds(&sent), ["remap.reverse"]);
        assert_eq!((sent[0].entity(), &sent[0].payload), (Some(id(18).as_str()), &json!({"reversed": true})));
        assert_eq!(r.remaps(&account()).iter().map(|m| m.reversed).collect::<Vec<_>>(), [true]);
    }
}
