//! I2a1 (`docs/IDENTITY_STEP2.md` §3 row 2): explicit event-version dispatch (D-536, IDENTITY §3.1)
//! and the pure held-changes ledger (`identity::held`, IDENTITY §8).
use chorus_core::front_history;
use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::identity::held;
use chorus_core::op::{self, Known, Op};
use serde_json::{Value, json};

fn acct() -> String {
    new_id(1, [0xac; 10])
}

fn uid(n: u64) -> String {
    new_id(1_790_000_000_000 + n, [n as u8; 10])
}

fn front_op(n: u64, kind: &str, v: u32, payload: Value) -> Op {
    serde_json::from_value(json!({
        "id": uid(n), "kind": kind, "v": v, "scope": format!("account:{}", acct()),
        "entity_id": acct(), "hlc": Hlc::new(n * 1000, 0, 1), "device_at": n * 1000, "payload": payload,
    }))
    .unwrap()
}

fn entry(member: &str) -> Value {
    json!({"subject_type": "member", "subject_id": member, "layer_id": "front"})
}

/// D-536: `front.change` and `front.review_resolve` take their version from what the payload is,
/// never from a generic field diff, so an ordinary switch and a D-037 resolution stay v1, a v1 op
/// cannot smuggle v2 content (or v2 claim v1 content), and I6's v3 is opaque to this core.
/// "Old core replay": a log an older core wrote (v1 only) folds byte-for-byte as it always did,
/// and the v2 events a newer device adds stay out of that history until a resolution selects them.
#[test]
fn event_version_explicit_dispatch_and_old_core_replay() {
    let kai = uid(900);
    let held_item = format!("held:{}", uid(1));
    let switch = json!({"action": "switch", "entries": [entry(&kai)]});
    let replacement = json!({"action": "switch", "entries": [entry(&kai)], "history_only": true,
        "effective_at": 500, "replaces": [held_item]});
    let v3 = json!({"action": "switch", "entries": [entry(&kai)], "break_locks": true});
    let v3_entry = json!({"action": "add", "entry": {"subject_type": "member", "subject_id": kai,
        "layer_id": "front", "layer_ids": ["front"]}});
    let d037 = json!({"review_id": "rev_1", "resolution": "keep_both"});
    let held = json!({"review_id": held_item, "resolution": "discard"});

    // the one dispatch, and `patch_version` (what replicas stamp on new ops) asks it for events
    for (kind, payload, v) in [
        ("front.change", &switch, 1),
        ("front.change", &replacement, 2),
        ("front.change", &v3, 3),
        ("front.change", &v3_entry, 3),
        ("front.review_resolve", &d037, 1),
        ("front.review_resolve", &held, 2),
    ] {
        assert_eq!(op::event_version(kind, payload), Some(v), "{kind} {payload}");
        assert_eq!(op::patch_version(kind, payload), v, "{kind} {payload}");
    }
    assert_eq!(op::event_version("member.set", &json!({"name": "x"})), None);

    // the right version is accepted, the wrong one refused for a new write
    let ok = |kind: &str, v: u32, p: &Value| op::validate_new(&front_op(10, kind, v, p.clone()));
    assert!(matches!(ok("front.change", 1, &switch), Ok(Known::Yes(_))));
    assert!(matches!(ok("front.change", 2, &replacement), Ok(Known::Yes(_))));
    assert!(matches!(ok("front.review_resolve", 1, &d037), Ok(Known::Yes(_))));
    assert!(matches!(ok("front.review_resolve", 2, &held), Ok(Known::Yes(_))));
    for (kind, v, p) in [
        ("front.change", 1, &replacement),  // v1 smuggling `replaces`
        ("front.change", 2, &switch),       // v2 claimed for an ordinary switch
        ("front.review_resolve", 1, &held), // v1 smuggling a held item
        ("front.review_resolve", 2, &d037), // v2 claimed for a D-037 card
    ] {
        assert!(ok(kind, v, p).is_err(), "{kind} v{v} {p}");
        // and replayed from history, a mislabelled event is kept but never projected
        assert_eq!(op::validate(&front_op(10, kind, v, p.clone())), Ok(Known::Opaque), "{kind} v{v} {p}");
    }
    // v2 is frozen: history_only, a non-empty `replaces` of held ids (≤ 100), single-layer v1 shapes
    let mut bad = Vec::new();
    let mut p = replacement.clone();
    p["history_only"] = json!(false);
    bad.push(p);
    let mut p = replacement.clone();
    p.as_object_mut().unwrap().remove("history_only");
    bad.push(p);
    let mut p = replacement.clone();
    p["replaces"] = json!([]);
    bad.push(p);
    let mut p = replacement.clone();
    p["replaces"] = json!(["rev_1"]);
    bad.push(p);
    let mut p = replacement.clone();
    p["replaces"] = json!((0..101).map(|i| format!("held:{}", uid(i))).collect::<Vec<_>>());
    bad.push(p);
    bad.push(json!({"action": "resume", "replaces": [format!("held:{}", uid(1))]}));
    for p in bad {
        assert!(ok("front.change", 2, &p).is_err(), "{p}");
    }
    // a held resolution: shape, `by` only with replaced, no apply on a lineage item
    let review = |p: Value| ok("front.review_resolve", 2, &p);
    let by = vec![uid(30)];
    assert!(review(json!({"review_id": held_item, "resolution": "replaced", "by": by})).is_ok());
    assert!(review(json!({"review_id": format!("{held_item}#lineage"), "resolution": "replaced", "by": []})).is_ok());
    assert!(review(json!({"review_id": held_item, "resolution": "discard", "companion_action": "release"})).is_ok());
    for p in [
        json!({"review_id": held_item, "resolution": "keep_both"}),
        json!({"review_id": held_item, "resolution": "apply", "by": by}),
        json!({"review_id": format!("{held_item}#lineage"), "resolution": "apply"}),
        json!({"review_id": "held:not-an-op", "resolution": "apply"}),
        json!({"review_id": format!("{held_item}#nonsense"), "resolution": "apply"}),
        json!({"review_id": held_item, "resolution": "apply", "companion_action": "release"}),
        json!({"review_id": held_item, "resolution": "apply", "extra": 1}),
    ] {
        assert!(review(p.clone()).is_err(), "{p}");
    }

    // I6's v3 is not this core's: stored, never projected
    assert_eq!(op::validate(&front_op(11, "front.change", 3, v3.clone())), Ok(Known::Opaque));

    // old-core replay: v1 history folds exactly as before; v2 events, however they arrive, stay out
    // (an unselected replacement, a held resolution, a mislabelled copy of either version)
    let old_log: Vec<Op> = vec![
        front_op(20, "front.change", 1, switch.clone()),
        front_op(21, "front.change", 1, json!({"action": "add", "entry": entry(&uid(901))})),
        front_op(22, "front.review_resolve", 1, d037.clone()),
    ];
    let mut new_log = old_log.clone();
    new_log.push(front_op(23, "front.change", 2, replacement.clone()));
    new_log.push(front_op(24, "front.review_resolve", 2, held.clone()));
    new_log.push(front_op(25, "front.change", 1, replacement.clone()));
    new_log.push(front_op(26, "front.change", 2, switch.clone()));
    new_log.push(front_op(27, "front.change", 3, v3.clone()));
    let old = front_history::fold(&acct(), &old_log);
    let new = front_history::fold(&acct(), &new_log);
    assert_eq!(serde_json::to_value(&new).unwrap(), serde_json::to_value(&old).unwrap());
    // and the D-037 card store never takes a held item
    let card = |p: &Value, v| {
        chorus_core::front::review_resolution(&front_op(30, "front.review_resolve", v, p.clone()))
            .map(|(id, r)| (id.to_string(), r.to_string()))
    };
    assert_eq!(card(&d037, 1), Some(("rev_1".into(), "keep_both".into())));
    assert_eq!(card(&held, 2), None);
    assert_eq!(card(&json!({"review_id": held_item, "resolution": "keep_both"}), 1), None);
}

// ─── the ledger ──────────────────────────────────────────────────────────────

/// §3.2: `identity.holds_on` is an account-scoped bool (a later `false` is accepted and ignored by
/// the ledger), and plain: the server's ingest ledger reads it.
#[test]
fn holds_on_is_an_account_wide_bool_the_server_reads() {
    let pref = |p: Value| op::validate_new(&front_op(40, "pref.set", 1, p));
    assert!(pref(json!({"device": "", "key": "identity.holds_on", "value": true})).is_ok());
    assert!(pref(json!({"device": "", "key": "identity.holds_on", "value": false})).is_ok());
    assert!(pref(json!({"device": "phone", "key": "identity.holds_on", "value": true})).is_err());
    assert!(pref(json!({"device": "", "key": "identity.holds_on", "value": "yes"})).is_err());
    assert!(pref(json!({"device": "", "key": "identity.holds_on", "value": null})).is_err());
    assert!(chorus_core::seal::classes::server_reads_pref(held::HOLDS_ON));
}

const ACCT: &str = "0192f8c2-0000-7000-8000-0000000000a1";

/// The parts of a ledger the fixtures pin (`fixtures/identity/held/ledger.json`).
fn summary(l: &held::Ledger) -> Value {
    json!({
        "t_held": l.t_held,
        "items": l.items.iter().map(|i| json!({
            "item_id": i.item_id, "op_id": i.op_id, "reason": i.reason, "detail": i.detail,
            "at_ingest": i.at_ingest, "decided_by": i.decided_by, "resolution": i.resolution,
        })).collect::<Vec<_>>(),
        "out": l.mask.out, "selected": l.mask.selected, "never_applied": l.never_applied,
    })
}

#[test]
fn held_ledger_fixtures() {
    let data: Value = serde_json::from_str(include_str!("../../../fixtures/identity/held/ledger.json")).unwrap();
    assert_eq!(data["account_id"], ACCT);
    for case in data["cases"].as_array().unwrap() {
        let ops: Vec<Op> = serde_json::from_value(case["ops"].clone()).unwrap();
        let ledger = held::fold(ACCT, &ops, &held::Evidence::default());
        assert_eq!(summary(&ledger), case["expect"], "{}", case["name"]);
        // replica delivery order never matters: the ledger replays the acked prefix in seq order
        let reversed: Vec<Op> = ops.iter().rev().cloned().collect();
        assert_eq!(held::fold(ACCT, &reversed, &held::Evidence::default()), ledger, "{} (reversed)", case["name"]);
        // and a rebuild handed its evidence back decides the same
        assert_eq!(held::fold(ACCT, &ops, &ledger.evidence), ledger, "{} (rebuilt)", case["name"]);
    }
}

/// §8.3: the front fold under the ledger's mask leaves the held op out and takes the selected
/// replacement in at the original time; the unselected one stays out; the index agrees.
#[test]
fn masked_fold_skips_held_ops_and_takes_selected_replacements() {
    let data: Value = serde_json::from_str(include_str!("../../../fixtures/identity/held/ledger.json")).unwrap();
    let case = data["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "placing a lineage-held switch selects its replacement")
        .unwrap();
    let ops: Vec<Op> = serde_json::from_value(case["ops"].clone()).unwrap();
    let ledger = held::fold(ACCT, &ops, &held::Evidence::default());
    let (held_op, chosen, other) = (&ops[2], &ops[3], &ops[4]);
    let folded = front_history::fold_masked(ACCT, &ops, &ledger.mask);
    let rows: Vec<(&str, i64)> =
        folded.histories[ACCT].switches.iter().map(|r| (r.id.as_str(), r.occurred_at)).collect();
    assert_eq!(rows, [(chosen.id.as_str(), 2000)]);
    assert!(rows.iter().all(|(id, _)| *id != held_op.id && *id != other.id));
    let index = chorus_core::front_projection::Index::from_ops_masked(ACCT, &ops, &ledger.mask, ledger.through);
    assert_eq!((&index.current.system, &index.current.resolved), (&folded.system, &folded.resolved));
    assert_eq!(index.guard.ledger, Some(6));
    // with no ledger, nothing is placed and the held op still folds as recorded (step 1)
    let plain = front_history::fold(ACCT, &ops);
    let plain: Vec<&str> = plain.histories[ACCT].switches.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(plain, [held_op.id.as_str()]);
}

fn acked(n: u64, seq: i64, device: &str, kind: &str, v: u32, entity: Option<&str>, payload: Value) -> Op {
    serde_json::from_value(json!({
        "id": format!("0192f8c2-0000-7000-8000-{n:012x}"), "kind": kind, "v": v,
        "scope": format!("account:{ACCT}"), "entity_id": entity, "hlc": Hlc::new(n * 1000, 0, 1),
        "device_at": n * 1000, "seq": seq, "seen_seq": 0, "device_id": device, "payload": payload,
    }))
    .unwrap()
}

/// §8.2 `T_held`, the pre-cutover evidence rule (IDENTITY_STEP2 §3 row 2): an offline split that
/// arrives after the turn-on is held `late` by switches recorded meanwhile, including one from
/// before the turn-on (frozen prefix evidence). Applying it holds the post-cutover switch it splits
/// (`lineage`, applied history), but the pre-cutover switch keeps its recorded reading: it folds,
/// is never an item, and its fold is the one it had before the split arrived. A rebuild whose seqs
/// a restore reassigned (SYNC §7.3) decides the same from the evidence.
#[test]
fn late_split_over_pre_cutover_switch_not_retroactively_held() {
    let body = Some(ACCT);
    let switch = |n, seq, member: &str, at| {
        let entries = json!([{"subject_type": "member", "subject_id": member, "layer_id": "front"}]);
        acked(
            n,
            seq,
            "pc",
            "front.change",
            1,
            body,
            json!({"action": "switch", "entries": entries, "effective_at": at}),
        )
    };
    let pre = switch(1, 1, "kit", 1500);
    let holds_on =
        acked(2, 2, "pc", "pref.set", 1, None, json!({"device": "", "key": "identity.holds_on", "value": true}));
    let post = switch(3, 3, "kit", 2000);
    let split = acked(
        4,
        4,
        "phone",
        "remap.create",
        1,
        Some(&uid(400)),
        json!({"effective_at": 1000, "scope": "partial",
        "entries": [{"id": "e1", "from": ["kit"], "to": ["kb", "kc"], "mode": "recreated", "past": "heirs"}]}),
    );
    let late = format!("held:{}", split.id);
    let apply =
        acked(5, 5, "phone", "front.review_resolve", 2, None, json!({"review_id": late, "resolution": "apply"}));
    let ops = vec![pre.clone(), holds_on.clone(), post.clone(), split.clone(), apply.clone()];

    let ledger = held::fold(ACCT, &ops, &held::Evidence::default());
    assert_eq!(ledger.t_held, Some(2));
    let items: Vec<(&str, held::Reason, bool)> =
        ledger.items.iter().map(|i| (i.op_id.as_str(), i.reason, i.at_ingest)).collect();
    assert_eq!(
        items,
        [(post.id.as_str(), held::Reason::Lineage, false), (split.id.as_str(), held::Reason::Late, true)]
    );
    assert_eq!(ledger.items[1].detail, [pre.id.clone(), post.id.clone()], "the pre-cutover switch is evidence");
    assert_eq!(ledger.items[0].decided_by, apply.id, "found when the held split was applied");
    assert!(!ledger.items.iter().any(|i| i.op_id == pre.id), "never retroactively held");
    assert_eq!(ledger.outcomes[&split.id], held::Outcome::Applied);
    assert_eq!(ledger.mask.out.iter().collect::<Vec<_>>(), [&post.id]);
    assert!(ledger.never_applied.is_empty(), "both were applied history");
    // the split now applies to the account's readers, and the pre-cutover switch is still in the
    // front fold exactly as it was before the split arrived
    assert!(ledger.remap_out.is_empty());
    let history = front_history::fold_masked(ACCT, &ops, &ledger.mask);
    let before = front_history::fold(ACCT, [&pre]);
    let rows: Vec<&str> = history.histories[ACCT].switches.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(rows, [pre.id.as_str()]);
    assert_eq!(history.histories[ACCT], before.histories[ACCT]);

    // a held split that is never applied holds nothing retroactively either
    let waiting = held::fold(ACCT, &ops[..4], &held::Evidence::default());
    assert_eq!(waiting.items.len(), 1);
    assert_eq!(waiting.remap_out.iter().collect::<Vec<_>>(), [&uid(400)]);

    // a restore reassigns every seq (SYNC §7.3): here the pre-cutover switch comes back last, after
    // the turn-on. Judged afresh it would be held; handed the evidence, nothing changes.
    let mut restored = ops.clone();
    for (o, seq) in restored.iter_mut().zip([105, 101, 102, 103, 104]) {
        o.seq = Some(seq);
    }
    let rebuilt = held::fold(ACCT, &restored, &ledger.evidence);
    assert_eq!(rebuilt.items, ledger.items);
    assert_eq!(rebuilt.mask, ledger.mask);
    assert_eq!(rebuilt.never_applied, ledger.never_applied);
    let fresh = held::fold(ACCT, &restored, &held::Evidence::default());
    assert_ne!(fresh.items, ledger.items, "without the evidence a reordered restore decides differently");
}

// ─── round 2 (Astra r2, Hydrogen r2) ─────────────────────────────────────────

#[test]
fn corrections_are_local_even_before_the_target_arrives() {
    for late in [false, true] {
        for amend in [false, true] {
            let x = switch_to(2, if late { 5 } else { 2 }, "pc", &["kit"], 2000);
            let correction = |n, here| {
                let payload = if amend {
                    json!({"action":"amend","target_op_id":x.id,"entries":[entry(if here {"moss"} else {"kit"})]})
                } else {
                    json!({"action":if here {"retract"} else {"unretract"},"target_op_id":x.id})
                };
                let mut op = front_control(n, n as i64, payload);
                if !here {
                    op.entity_id = Some(uid(99));
                }
                op
            };
            let ops = [holds(1, 1), x.clone(), correction(3, true), correction(4, false), split_kit(6, 6, "phone", 1)];
            assert!(held::fold(ACCT, &ops, &Default::default()).items.is_empty(), "late={late}, amend={amend}");
        }
    }
}

#[test]
fn empty_placement_requires_an_ended_prefix() {
    for ended in [false, true] {
        let mut remap = split_kit(2, 2, "pc", 1);
        if ended {
            remap.payload["entries"][0] = json!({"id":"e1","from":["kit"],"to":[],"mode":"ended","past":"keep"});
        }
        let x = switch_to(3, 3, "pc", &["kit"], 2000);
        let mut drop = review(4, 4, &format!("held:{}#lineage", x.id), "replaced");
        drop.payload["by"] = json!([]);
        let ledger = held::fold(ACCT, &[holds(1, 1), remap, x, drop], &Default::default());
        assert_eq!(ledger.items[0].resolution.is_some(), ended);
    }
}

#[test]
fn restored_without_proof_is_quarantined_until_evidence_returns() {
    let mut ops = [holds(1, 1), switch_to(2, 2, "pc", &["kit"], 2000), split_kit(3, 3, "phone", 1)];
    let original = held::fold(ACCT, &ops, &Default::default());
    let remap = ops[2].clone();
    let restored = [remap.id.clone()].into_iter().collect();
    ops[2].seq = Some(8);
    let unproven = held::restore_evidence(ACCT, &ops, &Default::default(), &restored).unwrap();
    assert!(unproven.remap_out.contains(remap.entity().unwrap()));
    assert!(!unproven.evidence.judged.contains_key(&remap.id));
    assert!(!unproven.never_applied.contains(&remap.id));
    let proven = held::restore_evidence(ACCT, &ops, &original.evidence, &restored).unwrap();
    assert_eq!(proven.evidence, original.evidence);
    assert_eq!(proven.never_applied, original.never_applied);
    let mut damaged = original.evidence.clone();
    damaged.items.values_mut().next().unwrap().op_id = ops[1].id.clone();
    assert!(held::restore_evidence(ACCT, &ops, &damaged, &restored).is_err());
    assert!(held::restore_evidence("other", &ops, &original.evidence, &restored).is_err());
}

#[test]
fn purged_items_do_not_hydrate_or_remove_unrelated_proof() {
    let mut ops = [
        holds(1, 1),
        split_kit(2, 2, "pc", 1),
        switch_to(3, 3, "pc", &["kit"], 2000),
        switch_to(4, 4, "pc", &["kit"], 3000),
    ];
    let original = held::fold(ACCT, &ops, &Default::default());
    assert_eq!(original.items.len(), 2);
    ops[2].payload = json!({"purged":true});
    let rebuilt = held::restore_evidence(ACCT, &ops, &original.evidence, &Default::default()).unwrap();
    assert_eq!(rebuilt.items, [original.items[1].clone()]);
    assert!(!rebuilt.evidence.judged.contains_key(&ops[2].id));
    assert_eq!(rebuilt.evidence.applied, original.evidence.applied);
    assert!(rebuilt.never_applied.contains(&ops[3].id));
    assert_eq!(held::restore_evidence(ACCT, &ops, &rebuilt.evidence, &Default::default()).unwrap(), rebuilt);
}

fn holds(n: u64, seq: i64) -> Op {
    acked(n, seq, "pc", "pref.set", 1, None, json!({"device": "", "key": "identity.holds_on", "value": true}))
}

fn switch_to(n: u64, seq: i64, device: &str, members: &[&str], at: i64) -> Op {
    let entries: Vec<Value> = members.iter().map(|m| entry(m)).collect();
    let payload = json!({"action": "switch", "entries": entries, "effective_at": at});
    acked(n, seq, device, "front.change", 1, Some(ACCT), payload)
}

fn split_kit(n: u64, seq: i64, device: &str, seen: i64) -> Op {
    let payload = json!({"effective_at": 1000, "scope": "partial",
        "entries": [{"id": "e1", "from": ["kit"], "to": ["kb", "kc"], "mode": "recreated", "past": "heirs"}]});
    let mut o = acked(n, seq, device, "remap.create", 1, Some(&uid(0x100 + n)), payload);
    o.seen_seq = seen;
    o
}

fn review(n: u64, seq: i64, item: &str, resolution: &str) -> Op {
    acked(n, seq, "pc", "front.review_resolve", 2, None, json!({"review_id": item, "resolution": resolution}))
}

fn front_control(n: u64, seq: i64, payload: Value) -> Op {
    acked(n, seq, "pc", "front.change", 1, Some(ACCT), payload)
}

/// Astra r2 L7, Hydrogen r2 L4: an op at a version this core does not know stays opaque to the
/// ledger, whatever its payload looks like.
#[test]
fn a_future_version_is_opaque_to_the_ledger() {
    let mut on = holds(1, 1);
    on.v = 2;
    assert_eq!(held::fold(ACCT, [&on], &held::Evidence::default()).t_held, None, "a v2 pref.set is not the turn-on");
    let mut split = split_kit(2, 2, "pc", 1);
    split.v = 2;
    let ops = vec![holds(1, 1), split, switch_to(3, 3, "phone", &["kit"], 2000)];
    let ledger = held::fold(ACCT, &ops, &held::Evidence::default());
    assert_eq!(ledger.t_held, Some(1));
    assert!(ledger.items.is_empty(), "a v2 remap.create is in no lineage");
}

/// Everything a ledger decides, without `through` (a restore's own seqs).
fn verdicts(l: &held::Ledger) -> Value {
    json!({
        "t_held": l.t_held, "items": l.items, "outcomes": l.outcomes, "mask": l.mask,
        "never_applied": l.never_applied, "remap_out": l.remap_out, "evidence": l.evidence,
    })
}

/// SYNC §7.3 restores renumber every seq and may bring ops back in any order. Handed the evidence,
/// the ledger decides exactly what it decided before, for every renumbering, and again on a second
/// rebuild (Astra r2 H1: a pinned post-cutover lineage hold found when a held split was applied;
/// Hydrogen r2 M: a losing lower-HLC apply restored before the higher-HLC discard that beat it).
#[test]
fn a_restore_that_renumbers_and_reorders_decides_the_same() {
    // H1: pre, turn-on, post, a late split, apply: the post switch is held lineage by the apply
    let pre = switch_to(1, 1, "pc", &["kit"], 1500);
    let post = switch_to(3, 3, "pc", &["kit"], 2000);
    let split = split_kit(4, 4, "phone", 0);
    let apply = review(5, 5, &format!("held:{}", split.id), "apply");
    let ops = vec![pre, holds(2, 2), post.clone(), split, apply];
    let ledger = held::fold(ACCT, &ops, &held::Evidence::default());
    assert!(ledger.mask.out.contains(&post.id));
    let mut seqs: Vec<i64> = (101..=105).collect();
    permutations(&mut seqs, 0, &mut |seqs| {
        let mut restored = ops.clone();
        for (o, s) in restored.iter_mut().zip(seqs) {
            o.seq = Some(*s);
        }
        let rebuilt = held::fold(ACCT, &restored, &ledger.evidence);
        assert_eq!(verdicts(&rebuilt), verdicts(&ledger), "restored as {seqs:?}");
        let again = held::fold(ACCT, &restored, &rebuilt.evidence);
        assert_eq!(verdicts(&again), verdicts(&ledger), "rebuilt twice as {seqs:?}");
    });

    // Hydrogen M: a late remap, a later switch naming its member, the higher-HLC discard acked
    // first and a losing lower-HLC apply after it: never applied, nothing held lineage
    let late = split_kit(3, 3, "phone", 1);
    let item = format!("held:{}", late.id);
    let ops = vec![
        holds(1, 1),
        switch_to(2, 2, "pc", &["kit"], 2000),
        late.clone(),
        switch_to(4, 4, "pc", &["kit"], 2500),
        review(6, 5, &item, "discard"),
        review(5, 6, &item, "apply"),
    ];
    let ledger = held::fold(ACCT, &ops, &held::Evidence::default());
    assert_eq!(ledger.never_applied.iter().collect::<Vec<_>>(), [&late.id]);
    assert_eq!(ledger.items.len(), 1, "only the late item");
    // restored in reverse order, renumbered: the apply comes back first
    let restored: Vec<Op> = ops
        .iter()
        .rev()
        .zip(101..)
        .map(|(o, s)| {
            let mut o = o.clone();
            o.seq = Some(s);
            o
        })
        .collect();
    let rebuilt = held::fold(ACCT, &restored, &ledger.evidence);
    assert_eq!(rebuilt.items, ledger.items);
    assert_eq!(rebuilt.never_applied, ledger.never_applied);
    assert_eq!(rebuilt.mask, ledger.mask);
    assert_eq!(verdicts(&rebuilt), verdicts(&ledger));
}

fn permutations(v: &mut Vec<i64>, k: usize, f: &mut dyn FnMut(&[i64])) {
    if k == v.len() {
        return f(v);
    }
    for i in k..v.len() {
        v.swap(k, i);
        permutations(v, k + 1, f);
        v.swap(k, i);
    }
}

/// Astra r2 M3: a resolution a device has not had acked is provisional. Its apply shows on that
/// device, but never enters the evidence: if the server rejects it, a rebuild of the acked log from
/// that evidence equals a clean replay.
#[test]
fn a_provisional_resolution_never_enters_the_evidence() {
    let late = split_kit(3, 3, "phone", 1);
    let acked_ops = vec![holds(1, 1), switch_to(2, 2, "pc", &["kit"], 2000), late.clone()];
    let mut pending = review(4, 0, &format!("held:{}", late.id), "apply");
    pending.seq = None;
    let mut with_pending = acked_ops.clone();
    with_pending.push(pending);
    let shown = held::fold(ACCT, &with_pending, &held::Evidence::default());
    assert_eq!(shown.outcomes[&late.id], held::Outcome::Applied, "the writing device shows it applied");
    let clean = held::fold(ACCT, &acked_ops, &held::Evidence::default());
    let rebuilt = held::fold(ACCT, &acked_ops, &shown.evidence);
    assert_eq!(verdicts(&rebuilt), verdicts(&clean));
    assert_eq!(rebuilt.never_applied.iter().collect::<Vec<_>>(), [&late.id]);
}

/// Astra r2 M2 (§8.5): a winning `replaced` names its whole replacement set; none of it enters the
/// history until every op in `by` is present and replaces that item, in whichever order they
/// arrive. `replaced` always carries `by`; an empty one only drops an ended lineage entry.
#[test]
fn a_replacement_set_enters_history_only_complete() {
    let x = switch_to(3, 3, "phone", &["kit"], 2000);
    let lineage = format!("held:{}#lineage", x.id);
    let replacement = |n, seq, member: &str| {
        acked(
            n,
            seq,
            "pc",
            "front.change",
            2,
            Some(ACCT),
            json!({"action": "switch", "history_only": true,
            "effective_at": 2000, "entries": [entry(member)], "replaces": [lineage]}),
        )
    };
    let (p, q) = (replacement(4, 4, "kb"), replacement(6, 6, "kc"));
    let placed = acked(
        5,
        5,
        "pc",
        "front.review_resolve",
        2,
        None,
        json!({"review_id": lineage, "resolution": "replaced", "by": [p.id, q.id]}),
    );
    let ops = vec![holds(1, 1), split_kit(2, 2, "pc", 1), x.clone(), p.clone(), placed, q.clone()];
    let partial = held::fold(ACCT, &ops[..5], &held::Evidence::default());
    assert!(partial.mask.selected.is_empty(), "q is missing, so p waits too");
    assert!(partial.mask.out.contains(&x.id));
    let whole = held::fold(ACCT, &ops, &held::Evidence::default());
    assert_eq!(whole.mask.selected.iter().collect::<Vec<_>>(), [&p.id, &q.id]);
    let reversed: Vec<Op> = ops.iter().rev().cloned().collect();
    assert_eq!(held::fold(ACCT, &reversed, &held::Evidence::default()), whole);

    let resolve = |item: &str, by: Option<Value>| {
        let mut p = json!({"review_id": item, "resolution": "replaced"});
        if let Some(by) = by {
            p["by"] = by;
        }
        op::validate_new(&acked(9, 9, "pc", "front.review_resolve", 2, None, p))
    };
    assert!(resolve(&lineage, None).is_err(), "replaced without by");
    assert!(resolve(&format!("held:{}", x.id), Some(json!([]))).is_err(), "an empty by on a whole op");
    assert!(resolve(&lineage, Some(json!([]))).is_ok(), "an ended lineage entry dropped");
}

/// Astra r2 H2 (§4.10, D-186): "apply up to the remap" retracts the later switches; restoring one
/// (unretract) after the split applies re-judges it under the lineage it now reads through, so an
/// ambiguous switch is held for placement, never silently restored under its old id. Both orders.
#[test]
fn an_unretracted_switch_is_rejudged_for_lineage() {
    let x = switch_to(2, 2, "pc", &["kit"], 2000);
    let late = split_kit(3, 3, "phone", 1);
    let item = format!("held:{}", late.id);
    let retract = |n, seq| front_control(n, seq, json!({"action": "retract", "target_op_id": x.id}));
    let unretract = |n, seq| front_control(n, seq, json!({"action": "unretract", "target_op_id": x.id}));
    let retract_first =
        vec![holds(1, 1), x.clone(), late.clone(), retract(4, 4), review(5, 5, &item, "apply"), unretract(6, 6)];
    let apply_first =
        vec![holds(1, 1), x.clone(), late.clone(), review(4, 4, &item, "apply"), retract(5, 5), unretract(6, 6)];
    for (name, ops) in [("retract, apply, unretract", retract_first), ("apply, retract, unretract", apply_first)] {
        let ledger = held::fold(ACCT, &ops, &held::Evidence::default());
        let lineage: Vec<&str> =
            ledger.items.iter().filter(|i| i.reason == held::Reason::Lineage).map(|i| i.op_id.as_str()).collect();
        assert_eq!(lineage, [x.id.as_str()], "{name}");
        assert_eq!(ledger.outcomes[&x.id], held::Outcome::Waiting, "{name}");
        assert!(ledger.mask.out.contains(&x.id), "{name}");
        assert!(!ledger.never_applied.contains(&x.id), "{name}: it was applied history");
    }
}

/// Astra r2 H3: the ledger reads a switch as the history fold does, amendments included. A PC switch
/// amended from moss to kit names kit, so a phone's offline split of kit that had not seen it is
/// late; amended from kit to moss it does not. An amendment after a split applies re-judges the
/// switch's lineage.
#[test]
fn an_amended_switch_is_read_with_its_amendment() {
    let amend = |n, seq, target: &str, member: &str| {
        front_control(n, seq, json!({"action": "amend", "target_op_id": target, "entries": [entry(member)]}))
    };
    // moss → kit: the late split now clashes
    let x = switch_to(2, 2, "pc", &["moss"], 2000);
    let late = split_kit(4, 4, "phone", 1);
    let ops = vec![holds(1, 1), x.clone(), amend(3, 3, &x.id, "kit"), late.clone()];
    let ledger = held::fold(ACCT, &ops, &held::Evidence::default());
    let items: Vec<(&str, held::Reason)> = ledger.items.iter().map(|i| (i.op_id.as_str(), i.reason)).collect();
    assert_eq!(items, [(late.id.as_str(), held::Reason::Late)], "moss → kit");
    // kit → moss: it no longer does
    let x = switch_to(2, 2, "pc", &["kit"], 2000);
    let ops = vec![holds(1, 1), x.clone(), amend(3, 3, &x.id, "moss"), split_kit(4, 4, "phone", 1)];
    assert!(held::fold(ACCT, &ops, &held::Evidence::default()).items.is_empty(), "kit → moss");
    // amended to kit after the split applies: held lineage, decided by the amendment
    let x = switch_to(3, 3, "pc", &["moss"], 2000);
    let fix = amend(4, 4, &x.id, "kit");
    let ops = vec![holds(1, 1), split_kit(2, 2, "pc", 1), x.clone(), fix.clone()];
    let ledger = held::fold(ACCT, &ops, &held::Evidence::default());
    let items: Vec<(&str, held::Reason, &str)> =
        ledger.items.iter().map(|i| (i.op_id.as_str(), i.reason, i.decided_by.as_str())).collect();
    assert_eq!(items, [(x.id.as_str(), held::Reason::Lineage, fix.id.as_str())]);
    assert!(ledger.mask.out.contains(&x.id));
}
