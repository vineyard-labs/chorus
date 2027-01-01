//! What a device does with its remaps around their first sync (D-548, D-551): a batch made before the
//! update, a remap undone before it was sent, and what the server could not make of a plan.

use crate::api::JsonReplica;
use crate::id::new_id;
use crate::op::Op;
use crate::replica::held::tests::{account, acked, device, evidence, kit, ops_frame, scope, snapshot, welcome};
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

/// A remap made before the update and still unsent goes nowhere, nor its companions and its moves to Trash; only
/// its new members do. One Sync issue has its entries; Dismiss drops all that was kept back and nothing else.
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
        assert_eq!(kinds(&sent), ["member.create", "member.create", "member.set", "pref.set"], "{refused_before}");
        let issues = r.sync_issues();
        let heads = [&first[2], &second[2]];
        assert_eq!(issues.iter().map(|i| &i.id).collect::<Vec<_>>(), heads, "one for each remap");
        assert_eq!((issues[0].kind.as_str(), issues[0].code.as_str()), ("remap.create", "made_before_update"));
        assert_eq!(issues[0].message, "Made before the update: make this remap again.");
        assert_eq!(issues[0].payload["entries"][0]["from"][0], json!(kit()), "it lists the remap's entries");
        assert!(r.projection().row("member", &id(19)).is_some(), "the new member is there");
        assert!(r.remaps(&account()).is_empty(), "nothing else of it shows as done");
        // kept back for good: also over a restart and the next Welcome
        let mut r = reload(&mut r);
        assert!(pushes(r.on_frame(welcome("E", false, true), 6000)).is_empty());
        assert_eq!(r.sync_issues().len(), 2);
        assert!(r.dismiss_issue(&first[2]));
        assert_eq!(r.sync_issues().iter().map(|i| &i.id).collect::<Vec<_>>(), [&second[2]]);
        for id in &first[1..] {
            assert_eq!(r.op_status(id), "unknown", "dropped");
        }
        for id in &second[1..] {
            assert_eq!(r.op_status(id), "refused", "the other one is as it was");
        }
        assert!(r.dismiss_issue(&second[2]));
        assert!(r.sync_issues().is_empty());
        for id in [&first[0], &second[0], &after.id] {
            assert_eq!(r.op_status(id), "confirmed");
        }
        assert_eq!(r.pending_count(), 0);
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
    let goes = [before.id, batch[0].clone(), other[0].clone(), other[1].clone(), plain.id];
    assert_eq!(crate::sort::set(sent), crate::sort::set(goes));
    assert_eq!(r.sync_issues().iter().map(|i| &i.id).collect::<Vec<_>>(), [&batch[2]]);
}

/// What was written as the new member meanwhile goes, so the member goes too: a switch and a message by somebody
/// the server never hears of would stay nameless, and the remap made again has a new member of its own.
#[test]
fn a_new_member_of_a_batch_kept_back_goes_with_what_they_wrote() {
    let mut r = device(true);
    let batch = step1(&mut r, 10, 1000);
    let entries = json!([{"subject_type": "member", "subject_id": id(19), "layer_id": "front"}]);
    let switch = write(&mut r, "front.change", Some(&account()), json!({"action": "switch", "entries": entries}), 1001);
    let message = NewOp {
        scope: format!("space:{}", id(90)),
        ..new_op(
            "message.send",
            Some(&id(91)),
            json!({"channel_id": id(92), "authors": [id(19)], "text": "Hi", "entities": []}),
        )
    };
    let now = DeviceNow { now: 1002, tz_offset_min: 0, mono: None, boot_id: None };
    let message = r.create(message, &now, [93; 10]).unwrap().0;
    let sent: Vec<String> = sent_when_on(&mut r).into_iter().map(|o| o.id).collect();
    for id in [&batch[0], &switch.0.id, &message.id] {
        assert!(sent.contains(id), "{sent:?}");
    }
    assert!(batch[1..].iter().all(|id| !sent.contains(id)));
    assert!(r.dismiss_issue(&batch[2]));
    assert!(r.projection().row("member", &id(19)).is_some() && r.op_status(&batch[0]) == "confirmed");
}

/// A switch moved to Trash by hand right after the remap is the person's own move, not the sheet's: it goes, and
/// letting go of the remap leaves it.
#[test]
fn a_move_to_trash_by_hand_is_no_part_of_the_batch() {
    let mut r = device(true);
    let batch = step1(&mut r, 10, 1000);
    let by_hand = write(&mut r, "front.retract", None, json!({"target_op_id": id(202)}), 1001).0;
    let also = json!({"action": "retract", "target_op_id": id(203)});
    let also = write(&mut r, "front.change", Some(&account()), also, 1002).0;
    let sent: Vec<String> = sent_when_on(&mut r).into_iter().map(|o| o.id).collect();
    assert!(sent.contains(&by_hand.id) && sent.contains(&also.id), "{sent:?}");
    assert!(batch[3..].iter().all(|id| r.op_status(id) == "refused"), "the sheet's own two are kept back");
    assert_eq!(r.sync_issues().iter().map(|i| &i.id).collect::<Vec<_>>(), [&batch[2]]);
    assert!(r.dismiss_issue(&batch[2]));
    assert_eq!((r.op_status(&by_hand.id), r.op_status(&also.id)), ("confirmed", "confirmed"));
    assert!(batch[3..].iter().all(|id| r.op_status(id) == "unknown"));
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
    assert_eq!(crate::sort::set(sent), crate::sort::set([1, 3, 4].map(|i| batch[i].clone())));
    assert!(r.sync_issues().is_empty());
}

/// The issue says what the server has of the batch all the same: how many new members there are, and whether
/// anything else of it is there (an archive, a move to Trash), so that the words beside it are true.
#[test]
fn made_before_update_partial_sent_and_new_members() {
    let facts = |r: &Replica| {
        let issues = r.sync_issues();
        let issue = issues.iter().find(|i| i.code == "made_before_update").unwrap();
        (issue.payload["partial_sent"].clone(), issue.payload["new_members"].clone())
    };
    // nothing of it was sent: the new member goes at the update, and is all there is
    let mut r = device(true);
    step1(&mut r, 10, 1000);
    sent_when_on(&mut r);
    assert_eq!(facts(&r), (json!(false), json!(1)));

    // the server took the first `n` of the batch, and the connection was lost: the archive went, or a move to Trash
    for (taken, partial) in [(&[0][..], false), (&[0, 1], true), (&[0, 3], true), (&[0, 4], true)] {
        let mut r = device(true);
        let batch = step1(&mut r, 10, 1000);
        let there: Vec<Op> = taken
            .iter()
            .map(|&i| Op {
                seq: Some(i as i64 + 1),
                account_id: Some(account()),
                device_id: Some("tab".into()),
                occurred_at: Some(1000),
                received_at: Some(1000),
                ..r.store.ops[&batch[i]].op().clone()
            })
            .collect();
        r.on_frame(welcome("E", false, false), 2000);
        r.on_frame(ops_frame(&there), 2000);
        r.disconnect();
        sent_when_on(&mut r);
        assert_eq!(facts(&r), (json!(partial), json!(1)), "{taken:?}");
        let mut r = reload(&mut r);
        assert_eq!(facts(&r), (json!(partial), json!(1)), "{taken:?}, opened again");
        assert!(r.dismiss_issue(&batch[2]) && r.sync_issues().is_empty());
    }

    // no new member, and a switch moved to Trash by hand at another time is no part of it
    let mut r = device(true);
    let by_hand = write(&mut r, "front.retract", None, json!({"target_op_id": id(202)}), 999).0;
    let archive = (id(41), new_op("member.archive", Some(&kit()), json!({})));
    let header = remap_payload(&id(59), json!({"companion_ids": [id(41)]}));
    let now = DeviceNow { now: 1000, tz_offset_min: 0, mono: None, boot_id: None };
    r.create_batch_with(vec![archive, (id(42), new_op("remap.create", Some(&id(48)), header))], &now, Egress::Unsigned)
        .unwrap();
    sent_when_on(&mut r);
    assert_eq!(r.op_status(&by_hand.id), "confirmed");
    assert_eq!(facts(&r), (json!(false), json!(0)));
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
/// judges the header first, so it is not sent; its reversal is, and holds should the header be there after all. The
/// new member stays, an ordinary member.
#[test]
fn a_remap_undone_before_its_first_sync_is_never_sent() {
    let mut r = device(true);
    let (heir, header, back) = undone(&mut r);
    assert_eq!(r.remaps(&account()).iter().map(|m| m.reversed).collect::<Vec<_>>(), [true], "undone, offline");
    let mut r = reload(&mut r);
    let sent = sent_when_on(&mut r);
    assert_eq!(kinds(&sent), ["member.create", "pref.set", "remap.reverse"]);
    assert_eq!((&sent[0].id, &sent[2].id), (&heir.id, &back.id));
    assert!(r.remaps(&account()).is_empty() && r.sync_issues().is_empty() && r.pending_count() == 0);
    let mut r = reload(&mut r);
    assert!(pushes(r.on_frame(welcome("E", false, true), 6000)).is_empty());
    assert_eq!((r.op_status(&header.id), r.op_status(&back.id)), ("unknown", "confirmed"));
    assert!(r.remaps(&account()).is_empty());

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

/// A step-1 remap that was undone before the update is not asked for again: it and what is kept back with it are
/// dropped, in silence. Applied again since, it is kept back as any other.
#[test]
fn a_step1_remap_undone_before_the_update_is_no_issue() {
    let mut r = device(true);
    let batch = step1(&mut r, 10, 1000);
    let back = write(&mut r, "remap.reverse", Some(&id(18)), json!({"reversed": true}), 1001).0;
    let sent: Vec<String> = sent_when_on(&mut r).into_iter().filter(|o| o.kind != "pref.set").map(|o| o.id).collect();
    assert_eq!(crate::sort::set(sent), crate::sort::set([batch[0].clone(), back.id]));
    assert!(r.sync_issues().is_empty() && r.pending_count() == 0);
    assert!(batch[1..].iter().all(|id| r.op_status(id) == "unknown"));
    assert!(r.projection().row("member", &id(19)).is_some());

    let mut r = device(true);
    let batch = step1(&mut r, 10, 1000);
    for (at, reversed) in [(1001, true), (1002, false)] {
        write(&mut r, "remap.reverse", Some(&id(18)), json!({"reversed": reversed}), at);
    }
    sent_when_on(&mut r);
    assert_eq!(r.sync_issues().iter().map(|i| &i.id).collect::<Vec<_>>(), [&batch[2]]);
}

/// Once a push may have carried the remap, undoing it is a reversal like any other: on its way it is not
/// taken back, and if the server turns out to have it, or gets it late, it is reversed there by the undo itself, at
/// the undo's own time: an earlier word of another device doesn't stand, a later one does.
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

    // sent on a connection that ended before the ack, and the server has it; another device reversed it and
    // applied it again there, at that time
    for again_there in [None, Some(6000), Some(6002)] {
        let mut r = device(true);
        sent_when_on(&mut r);
        let (header, out) = write(&mut r, "remap.create", Some(&id(18)), planned(&kit()), 6000);
        assert_eq!(pushes(out).len(), 1);
        r.disconnect();
        let (back, _) = write(&mut r, "remap.reverse", Some(&id(18)), json!({"reversed": true}), 6001);
        let mut r = reload(&mut r);
        let (batch, sent) = pushes(r.on_frame(welcome("E", false, true), 7000)).remove(0);
        assert_eq!(sent.iter().map(|o| &o.id).collect::<Vec<_>>(), [&back.id], "the undo itself, and not the remap");
        let stamped = |o: &Op, seq| Op {
            seq: Some(seq),
            account_id: Some(account()),
            device_id: Some("tab".into()),
            occurred_at: Some(6000),
            received_at: Some(6000),
            ..o.clone()
        };
        let mut there = vec![stamped(&header, 9)];
        for (n, reversed) in [(1, true), (2, false)] {
            let Some(at) = again_there else { continue };
            let hlc = crate::hlc::Hlc { pt: at as u64, c: n, node: 9 };
            let id = id(100 + n as u8);
            there.push(Op { id, hlc, payload: json!({"reversed": reversed}), ..stamped(&back, 9 + i64::from(n)) });
        }
        assert!(pushes(r.on_frame(ops_frame(&there), 7000)).is_empty(), "nothing more to say");
        take(&mut r, &batch, &sent, 12);
        let reversed = again_there != Some(6002);
        assert_eq!(r.remaps(&account()).iter().map(|m| m.reversed).collect::<Vec<_>>(), [reversed], "{again_there:?}");
        assert_eq!(r.pending_count(), 0);
    }
}

// ─── what the server made of a plan ──────────────────────────────────────────

/// A stored remap with a plan of three edits and two moves to Trash, and the server's records of it.
fn unpacked(edits: Value, trash: Value) -> Vec<Op> {
    let plan = json!({
        "edits": [
            {"kind": "member.archive", "entity_id": kit(), "payload": {}},
            {"kind": "handle.move", "payload": {"handle": "wren", "from": kit(), "to": id(19)}},
            {"kind": "group.add_member", "entity_id": id(70), "payload": {"member_id": id(19)}},
        ],
        "trash": [id(80), id(81)],
    });
    let header =
        Op { v: 2, ..acked(3, 3, "remap.create", Some(&id(18)), remap_payload(&id(19), json!({"plan": plan}))) };
    let record = |n, seq, part: &str, outcomes: Value| Op {
        device_id: Some("server".into()),
        ..acked(n, seq, "remap.unpacked", None, json!({"remap_op_id": header.id, "part": part, "outcomes": outcomes}))
    };
    vec![header.clone(), record(4, 4, "edits", edits), record(5, 5, "trash", trash)]
}

/// Whatever parts and codes there are, one issue for the remap, on each of the account's devices, with the
/// entries it is about and their codes; what was changed since is passed over in silence. Dismissing it is
/// each device's own, and lasts.
#[test]
fn unpacked_outcome_one_issue_on_every_device() {
    let ops = unpacked(
        json!([{"result": "refused", "why": "taken", "indexes": [1]}, {"result": "superseded", "indexes": [0]}]),
        json!([{"result": "refused", "why": "gone", "indexes": [0, 1]}]),
    );
    let on_device = |name: &str| {
        let mut r = Replica::new(name, 5);
        r.set_caps(vec![CAP_IDENT3.into()]);
        r.on_frame(welcome("E", false, true), 0);
        r.on_frame(ops_frame(&ops), 0);
        r
    };
    let mut want = None;
    for name in ["pc", "phone", "tab"] {
        let mut r = on_device(name);
        let issues = r.sync_issues();
        assert_eq!(issues.len(), 1, "{name}");
        let i = &issues[0];
        assert_eq!((i.kind.as_str(), i.code.as_str(), i.message.as_str()), ("remap.unpacked", "remap_unpacked", ""));
        assert_eq!((i.entity_id.as_deref(), i.at), (Some(id(18).as_str()), ops[0].device_at));
        assert_eq!(
            i.payload["unpacked"],
            json!([
                {"part": "edits", "outcomes": ops[1].payload["outcomes"]},
                {"part": "trash", "outcomes": ops[2].payload["outcomes"]},
            ])
        );
        assert_eq!(want.get_or_insert_with(|| issues.clone()), &issues, "the same on every device");
        assert!(r.dismiss_issue(&i.id));
        assert!(r.sync_issues().is_empty() && !r.dismiss_issue(&i.id));
        let mut r = reload(&mut r);
        r.on_frame(welcome("E", false, true), 0);
        r.on_frame(ops_frame(&ops), 0);
        assert!(r.sync_issues().is_empty(), "{name}: still dismissed, also when the records come again");
        assert!(r.store.holds(&ops[1].id), "the record itself stays");
    }
    // a reload with the issue open shows it again
    let mut r = on_device("tab");
    assert_eq!(reload(&mut r).sync_issues(), want.unwrap());
    // nothing refused: nothing to say
    let quiet = unpacked(json!([{"result": "superseded", "indexes": [0]}]), json!([]));
    let mut r = device(true);
    r.on_frame(welcome("E", false, true), 0);
    r.on_frame(ops_frame(&quiet), 0);
    assert!(r.sync_issues().is_empty());
}

/// The remap list carries each remap's plan and what the server recorded of it; a remap without a plan is as
/// it was.
#[test]
fn the_remap_list_has_the_plan_and_what_became_of_it() {
    let taken = json!([{"result": "refused", "why": "taken", "indexes": [1]}]);
    let ops = unpacked(taken.clone(), json!([]));
    let mut j = JsonReplica::new("tab", 3);
    j.0.on_frame(welcome("E", false, false), 0);
    j.0.on_frame(ops_frame(&ops[..2]), 0);
    let row = |j: &mut JsonReplica, n: usize| {
        serde_json::from_str::<Value>(&j.remaps(&account())).unwrap()["remaps"][n].clone()
    };
    let r = row(&mut j, 0);
    assert_eq!(r["plan"], ops[0].payload["plan"]);
    assert_eq!(r["unpacked"], json!([{"part": "edits", "outcomes": taken}]), "Trash is not unpacked yet");
    j.0.on_frame(ops_frame(&ops[2..]), 0);
    assert_eq!(row(&mut j, 0)["unpacked"][1], json!({"part": "trash", "outcomes": []}));
    // without a plan
    let plain = acked(6, 6, "remap.create", Some(&id(60)), remap_payload(&id(19), json!({"effective_at": 9000})));
    j.0.on_frame(ops_frame(&[plain]), 0);
    let r = row(&mut j, 1);
    assert_eq!(r["id"], json!(id(60)));
    assert!(r.get("plan").is_none() && r.get("unpacked").is_none(), "{r}");
}

/// The list says which remap has a change the server has not taken yet: its create, a companion of it or a
/// reversal. Once all of it is taken it says nothing, so a client asks about sharing only then.
#[test]
fn the_remap_list_says_what_is_still_on_its_way() {
    let mut j = JsonReplica::new("tab", 3);
    j.0.on_frame(welcome("E", false, false), 0);
    let old = acked(1, 1, "remap.create", Some(&id(61)), remap_payload(&id(20), json!({"effective_at": 500})));
    j.0.on_frame(ops_frame(&[old]), 0);
    let waiting = |j: &mut JsonReplica| -> Vec<bool> {
        let listed: Value = serde_json::from_str(&j.remaps(&account())).unwrap();
        listed["remaps"].as_array().unwrap().iter().map(|r| r["pending"] == true).collect()
    };
    assert_eq!(waiting(&mut j), [false]);

    let now = DeviceNow { now: 1000, tz_offset_min: 0, mono: None, boot_id: None };
    let batch = vec![
        (id(10), new_op("member.create", Some(&id(19)), json!({"name": "Kb"}))),
        (
            id(12),
            new_op(
                "remap.create",
                Some(&id(18)),
                remap_payload(&id(19), json!({"effective_at": 900, "companion_ids": [id(10), id(13)]})),
            ),
        ),
        (id(13), new_op("member.archive", Some(&kit()), json!({}))),
    ];
    let (_, frames) = j.0.create_batch_with(batch, &now, Egress::Unsigned).unwrap();
    assert_eq!(waiting(&mut j), [false, true]);
    let sent = pushes(crate::sync::legacy(frames));
    let [(batch, ops)] = &sent[..] else { panic!("one push, got {sent:?}") };
    let (batch, ops) = pushes(take(&mut j.0, batch, &ops[..2], 2)).remove(0);
    assert_eq!(kinds(&ops), ["member.archive"]);
    assert_eq!(waiting(&mut j), [false, true], "its archive is not there yet");
    take(&mut j.0, &batch, &ops, 4);
    assert_eq!(waiting(&mut j), [false, false]);

    let (_, out) = write(&mut j.0, "remap.reverse", Some(&id(61)), json!({"reversed": true}), 2000);
    assert_eq!(waiting(&mut j), [true, false]);
    for (batch, ops) in pushes(out) {
        take(&mut j.0, &batch, &ops, 5);
    }
    assert_eq!(waiting(&mut j), [false, false]);
}
