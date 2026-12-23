use super::*;
use crate::identity::held::Reason;

fn snapshot(items: usize) -> Snapshot {
    let mut e = Evidence {
        t_held_op: Some("turn-on".into()),
        t_held: Some(4),
        through_seq: Some(90),
        erase_fence_seq: 12,
        unproven_ranges: vec![(5, 7), (40, 40)],
        ..Default::default()
    };
    for n in 0..items {
        let op = format!("0192f8c2-0000-7000-8000-{n:012x}");
        e.items.insert(
            format!("held:{op}"),
            Pinned {
                op_id: op.clone(),
                kind: "front.change".into(),
                front_id: Some("body".into()),
                reason: Reason::Late,
                detail: vec!["m1".into(), "m2".into()],
                decided_by: op.clone(),
            },
        );
        if n % 3 == 0 {
            e.applied.insert(op.clone());
        }
        if n % 4 == 0 {
            e.ever_won.insert(format!("won-{n}"));
        }
    }
    Snapshot { account_id: "acct".into(), epoch: "inst:2-branch".into(), covered: 95, evidence: e }
}

fn wire(f: &Frame) -> String {
    serde_json::to_string(f).unwrap()
}

#[test]
fn a_snapshot_travels_in_chunks_under_the_budget_and_comes_back_whole() {
    for (items, budget) in [(0, 4096), (1, 4096), (200, 4096), (200, 600), (50, 0)] {
        let s = snapshot(items);
        let frames = to_frames(&s, budget);
        assert!(!frames.is_empty());
        let mut slot = None;
        let mut out = None;
        for (n, f) in frames.iter().enumerate() {
            let text = wire(f);
            assert!(text.len() <= budget.max(MIN_BUDGET), "chunk {n} of {items} items is {} bytes", text.len());
            assert!(text.starts_with(r#"{"t":"held_evidence""#), "{text}");
            let back: Frame = serde_json::from_str(&text).unwrap();
            assert_eq!(&back, f);
            let got = assemble(&mut slot, back);
            assert_eq!(got.is_some(), n + 1 == frames.len(), "only the last chunk completes it");
            out = out.or(got);
        }
        assert_eq!(out, Some(s), "{items} items at {budget}");
        assert!(slot.is_none());
    }
}

#[test]
fn a_broken_chunk_sequence_is_dropped_and_the_next_snapshot_stands_alone() {
    let a = to_frames(&snapshot(200), 700);
    let b = to_frames(&snapshot(3), 4096);
    assert!(a.len() > 3);
    // a lost middle chunk
    let mut slot = None;
    assert!(assemble(&mut slot, a[0].clone()).is_none());
    assert!(assemble(&mut slot, a[2].clone()).is_none());
    assert!(slot.is_none(), "out of order drops what was gathered");
    for f in &a[3..] {
        assert!(assemble(&mut slot, f.clone()).is_none(), "the rest of a broken snapshot is ignored");
    }
    // another snapshot's chunk in the middle
    assert!(assemble(&mut slot, a[0].clone()).is_none());
    assert!(assemble(&mut slot, b[0].clone()) == Some(snapshot(3)), "a chunk 0 starts again");
    // a chunk 0 without its head
    let mut headless = a[0].clone();
    if let Frame::HeldEvidence { head, .. } = &mut headless {
        *head = None;
    }
    assert!(assemble(&mut slot, headless).is_none());
    assert!(slot.is_none());
    // other frames are not chunks
    assert!(assemble(&mut slot, Frame::Pong { server_time: 1 }).is_none());
}

#[test]
fn a_snapshot_names_ids_and_numbers_only() {
    let text: String = to_frames(&snapshot(2), 4096).iter().map(wire).collect();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["applied", "chunk", "ever_won", "head", "items", "snapshot", "t", "unproven"]);
    let pin = v["items"].as_object().unwrap().values().next().unwrap();
    let mut fields: Vec<&str> = pin.as_object().unwrap().keys().map(String::as_str).collect();
    fields.sort();
    assert_eq!(fields, ["decided_by", "detail", "front_id", "kind", "op_id", "reason"]);
}

/// Step 4 review M4: a head-only advance is one small frame; applied to the snapshot whose lists it
/// names it gives the newer snapshot exactly, and on other lists, another account or another epoch
/// it gives nothing. Inside a chunk run it breaks the run.
#[test]
fn an_advance_moves_only_the_head_of_the_lists_it_names() {
    let base = snapshot(300);
    let mut newer = base.clone();
    newer.covered = 140;
    newer.evidence.through_seq = Some(140);
    let f = advance_frame(&newer);
    assert!(wire(&f).len() < 512, "{}", wire(&f).len());
    assert_eq!(advance(&base, &f), Some(newer.clone()));
    assert_eq!(lists_id(&base), lists_id(&newer));
    let mut other = base.clone();
    other.evidence.applied.insert("one more".into());
    assert_eq!(advance(&other, &f), None, "other lists");
    for change in [|s: &mut Snapshot| s.epoch = "E9".into(), |s: &mut Snapshot| s.account_id = "x".into()] {
        let mut b = base.clone();
        change(&mut b);
        assert_eq!(advance(&b, &f), None);
    }
    assert_eq!(advance(&base, &to_frames(&newer, 4096)[0]), None, "a chunk is no advance");
    let frames = to_frames(&base, 4096);
    let mut slot = None;
    assert!(assemble(&mut slot, frames[0].clone()).is_none());
    assert!(assemble(&mut slot, f).is_none());
    assert!(slot.is_none(), "an advance breaks a run");
}
