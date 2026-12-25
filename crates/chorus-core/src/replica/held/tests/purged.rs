//! Purged ops and a device (I2a2c E1, E2, D-463): it drops the content of an op only on the server's
//! word that the person deleted it for good, and nothing brings it back; of an op an operator purged
//! it keeps its copy and folds a tombstone, as the server does.

use super::*;
use crate::op::{held_erased_payload, is_held_erased, is_purged};
use crate::replica::Record;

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
    assert!(again.take_record_changes().ops.iter().any(|o| o.id == id && is_held_erased(&o.payload)), "saved again");

    // another tab's unsent copy of the op, when this one holds no row of it
    let mut r = erased();
    r.store.ops.remove(id);
    let unsent =
        Op { seq: None, account_id: None, device_id: None, occurred_at: None, received_at: None, ..full.clone() };
    r.adopt_local(vec![unsent], 0);
    gone(&mut r, "adopted from another tab");

    // a restore: the copy that goes back carries no content, and a server restored to before the
    // erase, whose evidence lists nothing, does not bring it back
    let mut r = erased();
    let out = r.on_frame(welcome("E2", true, true), 0);
    let pushed = out.iter().find_map(|f| match f {
        Frame::Push { ops, restore: true, .. } => ops.iter().find(|o| o.id == id),
        _ => None,
    });
    assert!(is_held_erased(&pushed.expect("sent back").payload));
    r.on_frame(ops_frame(&before), 0);
    evidence(&mut r, &snapshot("E2", &before));
    gone(&mut r, "a server restored to before the erase");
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
