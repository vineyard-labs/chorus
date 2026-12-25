//! I2a2a step 4: held evidence reaches the account's own devices, at the points `held::evidence`
//! names, and nowhere else.
use super::*;
use chorus_core::identity::held::HOLDS_ON;
use chorus_core::sync::CAP_IDENT3;

fn ident3() -> Vec<String> {
    vec![CAP_IDENT3.to_string()]
}

fn set_caps(f: &Fixture, device: u8, caps: Vec<String>) {
    let mut peers = f.s.peers.lock().unwrap_or_else(|e| e.into_inner());
    peers.by_device.get_mut(&id(device)).expect("a registered device").caps = caps;
}

fn kinds(frames: &[serde_json::Value]) -> Vec<String> {
    frames
        .iter()
        .map(|f| {
            let t = f["t"].as_str().unwrap_or_default();
            match t {
                "ops" => format!("ops:{}", f["scope"].as_str().unwrap_or_default().split(':').next().unwrap_or("")),
                _ => t.to_string(),
            }
        })
        .collect()
}

fn own(account: u8) -> String {
    format!("account:{}", id(account))
}

fn switch(n: u8) -> serde_json::Value {
    let entries = json!([{"subject_type": "member", "subject_id": new_id(3, [n; 10]), "layer_id": "front"}]);
    json!({"action": "switch", "effective_at": i64::from(n) * 1000, "entries": entries})
}

/// The live path: a batch that moves an account's held ledger sends that account's evidence first,
/// to each of its devices that reads it; never to another account's device, never for a batch that
/// moves no ledger, never with the release gate off.
#[test]
fn live_evidence_reaches_the_own_devices_before_their_ops_and_no_one_else() {
    // devices 2 and 3 are account 1's, 4 is account 9's
    let run = |enabled: bool, caps: [Vec<String>; 3]| {
        let _g = enabled.then(crate::held::enable_ident3_for_test);
        let mut f = Fixture::new(&[1, 9], &[(1, 2), (1, 3), (9, 4)]);
        for (device, caps) in [2, 3, 4].into_iter().zip(caps) {
            set_caps(&f, device, caps);
        }
        let mut out = Vec::new();
        let on = json!({"device": "", "key": HOLDS_ON, "value": true});
        f.batch_at(false, Some(&id(2)), vec![(1, own(1), "pref.set", id(1), on)]).unwrap();
        out.push(f.frames());
        f.batch_at(false, None, vec![(1, own(1), "front.change", id(1), switch(1))]).unwrap();
        out.push(f.frames());
        // an own op that moves no ledger, and another account's switch
        f.batch_at(false, None, vec![(1, own(1), "member.create", new_id(3, [9; 10]), json!({"name": "m"}))]).unwrap();
        out.push(f.frames());
        f.batch_at(false, None, vec![(9, own(9), "front.change", id(9), switch(2))]).unwrap();
        out.push(f.frames());
        out
    };
    let all = [ident3(), ident3(), ident3()];
    let got = run(true, all.clone());
    let d = id;
    for batch in &got[..2] {
        for device in [d(2), d(3)] {
            assert_eq!(kinds(&batch[&device]), ["held_evidence", "ops:account"], "{device}");
        }
        assert_eq!(kinds(&batch[&d(4)]), Vec::<String>::new(), "another account's device");
    }
    let head = &got[1][&d(3)][0]["head"];
    assert_eq!(head["account_id"], id(1));
    assert_eq!(head["epoch"], f_epoch());
    let ops_to = got[1][&d(3)][1]["to"].as_i64().unwrap();
    assert_eq!(head["covered"].as_i64(), Some(ops_to), "the evidence covers the batch it precedes");
    // M4: the switch moved no list, so the device gets the head only, naming the lists it was sent
    assert!(got[0][&d(3)][0]["base"].is_null(), "the first snapshot on a socket goes whole");
    let base = got[1][&d(3)][0]["base"].as_str().expect("a head-only advance");
    let first: Frame = serde_json::from_value(got[0][&d(3)][0].clone()).unwrap();
    let mut slot = None;
    let first = chorus_core::identity::held_wire::assemble(&mut slot, first).expect("one chunk");
    assert_eq!(base, chorus_core::identity::held_wire::lists_id(&first));
    assert_eq!(kinds(&got[2][&d(3)]), ["ops:account"], "a batch that moves no ledger");
    assert_eq!(kinds(&got[3][&d(4)]), ["held_evidence", "ops:account"], "account 9 gets its own");
    assert_eq!(kinds(&got[3][&d(3)]), Vec::<String>::new());
    assert_eq!(got[3][&d(4)][0]["head"]["account_id"], id(9));
    // a device that does not state ident3, and the release gate off: what was sent before
    let without = run(true, [ident3(), Vec::new(), ident3()]);
    assert_eq!(kinds(&without[1][&d(3)]), ["ops:account"]);
    assert_eq!(kinds(&without[1][&d(2)]), ["held_evidence", "ops:account"]);
    let off = run(false, all);
    let before = run(false, [Vec::new(), Vec::new(), Vec::new()]);
    assert_eq!(off, before, "with the cap off, stating ident3 changes no frame");
    assert!(off.iter().flat_map(|b| b.values()).flatten().all(|f| f["t"] != "held_evidence"));
}

/// I2a2c E2: a device on the socket has the evidence with these lists already, so the next goes as an
/// advance, unless an op was purged meanwhile: then it goes whole, or the device would never hear of it.
#[test]
fn a_purge_sends_the_whole_evidence_again() {
    let _g = crate::held::enable_ident3_for_test();
    let mut f = Fixture::new(&[1], &[(1, 2)]);
    set_caps(&f, 2, ident3());
    let on = json!({"device": "", "key": HOLDS_ON, "value": true});
    f.batch_at(false, None, vec![(1, own(1), "pref.set", id(1), on)]).unwrap();
    f.batch_at(false, None, vec![(1, own(1), "front.change", id(1), switch(1))]).unwrap();
    f.frames();
    let last = |f: &mut Fixture, n: u8| {
        f.batch_at(false, None, vec![(1, own(1), "front.change", id(1), switch(n))]).unwrap();
        f.frames().remove(&id(2)).unwrap().remove(0)
    };
    assert!(last(&mut f, 2)["base"].is_string(), "nothing purged: a head-only advance");
    let mut lists = Vec::new();
    for (n, payload) in [(3, json!({"purged": true})), (4, chorus_core::op::held_erased_payload())] {
        let op: String = {
            let conn = f.s.db.write(Class::Other);
            let op = conn
                .query_row("SELECT id FROM op WHERE kind = 'front.change' ORDER BY seq LIMIT 1", [], |r| r.get(0))
                .unwrap();
            conn.execute("UPDATE op SET payload = ?2 WHERE id = ?1", rusqlite::params![op, payload.to_string()])
                .unwrap();
            crate::db::rotate_generation(&conn).unwrap();
            op
        };
        let sent = last(&mut f, n);
        assert!(sent["base"].is_null(), "whole: {sent}");
        lists.push((sent["purged"].clone(), sent["erased"].clone(), op));
        assert!(last(&mut f, n + 10)["base"].is_string(), "and an advance after it");
    }
    let null = serde_json::Value::Null;
    assert_eq!((&lists[0].0, &lists[0].1), (&json!([lists[0].2]), &null));
    assert_eq!((&lists[1].0, &lists[1].1), (&null, &json!([lists[1].2])));
}

fn f_epoch() -> String {
    // a `Fixture` database has no instance id and no meta epoch: `Shared::epoch` reads ":1"
    ":1".to_string()
}

/// A bounded socket queue admits every chunk of a large snapshot behind a waiting frame.
#[test]
fn chunked_held_evidence_completes_over_configured_queue_limit() {
    use chorus_core::identity::held::{Evidence, Pinned, Reason};
    use chorus_core::identity::held_wire::{Assembly, Snapshot, assemble, to_frames};
    let mut evidence =
        Evidence { t_held_op: Some("on".into()), t_held: Some(1), through_seq: Some(9), ..Default::default() };
    for n in 0..400u32 {
        let op = new_id(u64::from(n) + 1, [5; 10]);
        let pin = Pinned {
            op_id: op.clone(),
            kind: "front.change".into(),
            front_id: Some(id(1)),
            reason: Reason::Lineage,
            detail: vec![new_id(3, [1; 10])],
            decided_by: op.clone(),
        };
        evidence.items.insert(format!("held:{op}#lineage"), pin);
    }
    let snap = Snapshot { account_id: id(1), epoch: "e".into(), covered: 9, evidence, ..Default::default() };
    let max = 8 * 1024;
    let (queue, mut rx) = queue::Queue::new(max, 0);
    assert!(queue.frame(Frame::Pong { server_time: 1 }));
    let frames = to_frames(&snap, crate::held::evidence::budget(max));
    assert!(frames.len() > 4, "the snapshot is larger than the queue");
    let counters = queue.counters();
    let mut slot: Option<Assembly> = None;
    let mut whole = None;
    for f in frames {
        assert!(queue.frame(f), "a chunk is admitted behind what waits");
        // the socket writes as it goes
        while let Ok(item) = rx.try_recv() {
            let (out, written) = item.take(&counters);
            written();
            let text = serde_json::to_string(&out).unwrap();
            if let Ok(frame @ Frame::HeldEvidence { .. }) = serde_json::from_str::<Frame>(&text) {
                whole = whole.or(assemble(&mut slot, frame));
            }
        }
        assert!(queue.frame(Frame::Pong { server_time: 2 }));
    }
    assert!(!queue.overflowed());
    assert_eq!(whole, Some(snap));
}

/// The catch-up: one snapshot right after `Welcome` and one before the account scope's `caught`,
/// covering everything paged; nothing for a device that does not state ident3 or with the release
/// gate off. A pull of the account scope gets one before its `caught` too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn catch_up_sends_evidence_after_welcome_and_before_the_own_caught() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let (s, base, token, device) = socket_server().await;
    let account: String = {
        let conn = s.db.write(Class::Other);
        conn.query_row("SELECT account_id FROM device WHERE id = ?1", [&device], |r| r.get(0)).unwrap()
    };
    let scope = format!("account:{account}");
    {
        let _g = crate::held::enable_ident3_for_test();
        let conn = s.db.write(Class::Ingest);
        let caps = [chorus_core::sync::CAP_IDENT2, CAP_IDENT3, chorus_core::sync::CAP_IDENT4];
        let sess = ingest::Session {
            caps: caps.map(Into::into).to_vec(),
            account_id: account.clone(),
            device_id: device.clone(),
            sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
        };
        let base = 1_795_000_000_000i64;
        let take = |n: u64, kind: &str, entity: Option<String>, payload: serde_json::Value| {
            let o = Op {
                id: new_id(n, [7; 10]),
                kind: kind.into(),
                v: 1,
                scope: scope.clone(),
                entity_id: entity,
                hlc: Hlc::new(base as u64 + n, 0, 1),
                device_at: base + n as i64,
                tz_offset_min: 0,
                mono: None,
                boot_id: None,
                time_source: TimeSource::Auto,
                seen_seq: 0,
                member_id: None,
                payload,
                seq: None,
                account_id: None,
                device_id: None,
                occurred_at: None,
                received_at: None,
                unit: Vec::new(),
            };
            let (ack, _) = ingest::accept(&conn, &sess, o, base + 100, false).unwrap();
            assert_eq!(ack.error, None, "{kind}");
        };
        take(1, "member.create", Some(new_id(3, [1; 10])), json!({"name": "m1"}));
        take(2, "pref.set", None, json!({"device": "", "key": HOLDS_ON, "value": true}));
        take(3, "front.change", Some(account.clone()), switch(1));
    }
    let max = {
        let conn = s.db.write(Class::Other);
        oplog::max_seq(&conn, &scope).unwrap()
    };
    let hello = |caps: Vec<String>| {
        let mut store = chorus_core::sync::MemStore::default();
        let mut engine = chorus_core::sync::ClientEngine::new(&device);
        engine.caps = caps;
        let clock = chorus_core::sync::ClockReading { wall: now_ms(), mono: None, boot_id: None };
        serde_json::to_string(&engine.on_connect(&mut store, clock, &token)).unwrap()
    };
    async fn until_caught(ws: &mut Ws, scope: &str) -> Vec<Frame> {
        let mut out = Vec::new();
        loop {
            let next = tokio::time::timeout(std::time::Duration::from_secs(10), ws.next()).await;
            let Ok(Some(Ok(Message::Text(t)))) = next else { panic!("no caught for {scope}: {out:?}") };
            let f: Frame = serde_json::from_str(&t).unwrap();
            let done = matches!(&f, Frame::Caught { scope: sc, .. } if sc == scope);
            out.push(f);
            if done {
                return out;
            }
        }
    }
    let names = |frames: &[Frame]| -> Vec<String> {
        frames
            .iter()
            .map(|f| match f {
                Frame::Welcome { .. } => "welcome".to_string(),
                Frame::HeldEvidence { head, .. } => format!("held:{}", head.as_ref().map_or(-1, |h| h.covered)),
                Frame::Ops { scope: sc, .. } if *sc == scope => "ops".to_string(),
                Frame::Caught { scope: sc, .. } if *sc == scope => "caught".to_string(),
                _ => "other".to_string(),
            })
            .filter(|n| n != "other")
            .collect()
    };
    for (enabled, caps, sent) in [(false, ident3(), false), (true, Vec::new(), false), (true, ident3(), true)] {
        s.ident3_for_test.store(enabled, std::sync::atomic::Ordering::Relaxed);
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        ws.send(Message::Text(hello(caps.clone()).into())).await.unwrap();
        let frames = until_caught(&mut ws, &scope).await;
        let held = format!("held:{max}");
        let expect: Vec<String> = if sent {
            vec!["welcome".into(), held.clone(), "ops".into(), held.clone(), "caught".into()]
        } else {
            vec!["welcome".into(), "ops".into(), "caught".into()]
        };
        assert_eq!(names(&frames), expect, "enabled {enabled}, caps {caps:?}");
        if sent {
            // a pull of the account scope: its evidence before its caught
            wait_registered(&s, &mut ws, &device).await;
            let pull = serde_json::to_string(&Frame::Pull { scope: scope.clone(), after: 0 }).unwrap();
            ws.send(Message::Text(pull.into())).await.unwrap();
            let frames = until_caught(&mut ws, &scope).await;
            assert_eq!(names(&frames), vec!["ops".to_string(), held.clone(), "caught".into()]);
            let Some(Frame::HeldEvidence { head: Some(head), .. }) =
                frames.iter().find(|f| matches!(f, Frame::HeldEvidence { .. }))
            else {
                unreachable!()
            };
            assert_eq!(head.account_id, account);
            assert!(head.t_held_op.is_some(), "held review is on for the account");
        }
        drop(ws);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    s.shutdown();
}
