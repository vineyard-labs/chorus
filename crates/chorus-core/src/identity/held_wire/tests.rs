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
    Snapshot {
        account_id: "acct".into(),
        epoch: "inst:2-branch".into(),
        covered: 95,
        evidence: e,
        ..Default::default()
    }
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

fn with_purges(items: usize, purges: usize) -> Snapshot {
    let ids = |tag: &str| (0..purges).map(|n| format!("0192f8c2-{tag}-7000-8000-{n:012x}")).collect();
    Snapshot { erased: ids("0001"), purged: ids("0002"), ..snapshot(items) }
}

/// The purge lists travel in the chunks like the others.
#[test]
fn the_purge_lists_travel_in_the_chunks() {
    for (items, purges, budget) in [(0, 1, 4096), (3, 150, 4096), (100, 60, 600), (1, 9, 0)] {
        let s = with_purges(items, purges);
        let (mut slot, mut out) = (None, None);
        for f in to_frames(&s, budget) {
            let text = wire(&f);
            assert!(text.len() <= budget.max(MIN_BUDGET), "{} bytes at {budget}", text.len());
            out = out.or(assemble(&mut slot, serde_json::from_str(&text).unwrap()));
        }
        assert_eq!(out, Some(s));
    }
}

/// Saved data and frames from before the lists parse, and mean none; without a purge nothing new is
/// written or sent; and the lists' own name leaves the old one alone, so a core from before them, which
/// reads past what it does not know, still takes an advance.
#[test]
fn the_purge_lists_change_nothing_for_a_peer_without_them() {
    let s = snapshot(4);
    let text = serde_json::to_string(&s).unwrap() + &to_frames(&s, 4096).iter().map(wire).collect::<String>();
    for word in ["erased", "purged", "purges"] {
        assert!(!text.contains(word), "{word} in {text}");
    }
    assert_eq!(serde_json::from_str::<Snapshot>(&serde_json::to_string(&s).unwrap()).unwrap(), s);
    assert_eq!(purges_id(&s), None);

    let purged = with_purges(4, 2);
    assert_eq!(lists_id(&purged), lists_id(&s));
    // what such a core reads of the frames
    let mut old: Vec<serde_json::Value> =
        to_frames(&purged, 4096).iter().map(|f| serde_json::to_value(f).unwrap()).collect();
    for f in &mut old {
        let f = f.as_object_mut().unwrap();
        f.remove("erased");
        f.remove("purged");
        if let Some(head) = f.get_mut("head").and_then(|h| h.as_object_mut()) {
            head.remove("purges");
        }
    }
    let mut slot = None;
    let got = old.into_iter().find_map(|f| assemble(&mut slot, serde_json::from_value(f).unwrap()));
    assert_eq!(got, Some(s));
}

/// An advance keeps the purge lists of the snapshot it moves, and moves none whose lists are others: a
/// device that missed the lists would keep an erased op's content.
#[test]
fn an_advance_names_the_purge_lists_too() {
    let base = with_purges(3, 2);
    let mut newer = base.clone();
    newer.covered = 140;
    newer.evidence.through_seq = Some(140);
    assert_eq!(advance(&base, &advance_frame(&newer)), Some(newer.clone()));
    let bare = Snapshot { erased: Default::default(), purged: Default::default(), ..base.clone() };
    let mut moved = base.clone();
    let id = moved.purged.pop_first().unwrap();
    moved.erased.insert(id);
    for other in [bare, moved] {
        assert_eq!(advance(&other, &advance_frame(&newer)), None);
        assert_ne!(purges_id(&other), purges_id(&base));
    }
}
