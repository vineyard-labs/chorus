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
    let data: Value = serde_json::from_str(include_str!("../../../../fixtures/identity/held/ledger.json")).unwrap();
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
    let data: Value = serde_json::from_str(include_str!("../../../../fixtures/identity/held/ledger.json")).unwrap();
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

// ─── I2a2a Step 1 (D-544, v4 FINAL) ─────────────────────────────────────────

fn remap_reverse_op(n: u64, seq: i64, entity: &str, reversed: bool) -> Op {
    acked(n, seq, "pc", "remap.reverse", 1, Some(entity), json!({"reversed": reversed}))
}

/// A restored reversal whose restored `apply` lies before the turn-on is let in as it arrives. The first fold
/// of the log must record it as ever applied, as a fold from the stored evidence does (replay seed 1124).
#[test]
fn a_restored_reversal_let_in_before_it_arrived_counts_as_applied() {
    let remap = split_kit(1, 1, "phone", 0);
    let back = remap_reverse_op(4, 4, remap.entity().unwrap(), true);
    let apply = review(2, 2, &held::item_id(&back.id, &held::Part::Restored), "apply");
    let unproven = unproven_set([apply.id.as_str(), back.id.as_str()]);
    // with its remap in the log, and without (it comes later, or was purged)
    for ops in [vec![remap, apply.clone(), holds(3, 3), back.clone()], vec![apply.clone(), holds(3, 3), back.clone()]] {
        let first = held::restore_evidence(ACCT, &ops, &Default::default(), &unproven).unwrap();
        assert_eq!(first.outcomes[&back.id], held::Outcome::Applied);
        assert!(first.evidence.applied.contains(&back.id));
        let mut stored = first.evidence.clone();
        stored.judged.clear();
        stored.before.clear();
        stored.through_seq = first.through;
        let again = held::restore_evidence(ACCT, &ops, &stored, &unproven).unwrap();
        assert_eq!(again.evidence.applied, first.evidence.applied);
        assert_eq!((again.outcomes, again.never_applied), (first.outcomes, first.never_applied));
    }
}

fn pub_members(account: &str, ops: &[Op], ledger: &held::Ledger) -> Vec<String> {
    held::publication_fold(account, ops, ledger)
        .fronts
        .get(account)
        .map(|f| f.notifications.iter().map(|p| p.subject_id.clone()).collect())
        .unwrap_or_default()
}

fn own_members(account: &str, ops: &[Op], ledger: &held::Ledger) -> Vec<String> {
    front_history::fold_masked(account, ops, &ledger.mask)
        .resolved
        .get(account)
        .map(|f| f.notifications.iter().map(|p| p.subject_id.clone()).collect())
        .unwrap_or_default()
}

fn unproven_set<'a>(ids: impl IntoIterator<Item = &'a str>) -> chorus_core::map::Set<String> {
    ids.into_iter().map(String::from).collect()
}

#[test]
fn holds_on_after_old_restore_or_import_keeps_existing_remaps_and_reversals() {
    let split = split_kit(1, 1, "pc", 0);
    let entity = split.entity().unwrap().to_string();
    let rev = remap_reverse_op(2, 2, &entity, true);
    let sw = switch_to(3, 3, "pc", &["moss"], 1500);
    let on = holds(4, 4);
    let ops = vec![split.clone(), rev.clone(), sw.clone(), on.clone()];
    let unproven = unproven_set([split.id.as_str(), rev.id.as_str(), sw.id.as_str()]);

    let ledger = held::restore_evidence(ACCT, &ops, &held::Evidence::default(), &unproven).unwrap();
    assert_eq!(ledger.t_held, Some(4));
    assert!(!ledger.evidence.t_held_unproven);
    assert!(ledger.items.is_empty(), "pre-holds unproven remaps/reversals/switches are not quarantined");
    assert!(ledger.remap_out.is_empty());
    assert!(ledger.excluded_reversals.is_empty());
    assert!(ledger.never_applied.is_empty());
    assert_eq!(pub_members(ACCT, &ops, &ledger), vec!["moss"]);
    assert_eq!(own_members(ACCT, &ops, &ledger), vec!["moss"]);
}

#[test]
fn held_restored_resolution_grammar_and_apply_discard_hold_across_rebuild() {
    let op_id = uid(701);
    let restored_item = held::item_id(&op_id, &held::Part::Restored);
    assert_eq!(restored_item, format!("held:{op_id}#restored"));
    assert_eq!(held::parse_item(&restored_item), Some(held::ItemRef { op_id: &op_id, part: held::Part::Restored }));

    // Closed action set: allow only apply, discard, hold; reject erase, replaced, by, companion_action.
    for ok_res in ["apply", "discard", "hold"] {
        assert!(
            held::resolution_problem(&json!({"review_id": restored_item, "resolution": ok_res})).is_none(),
            "{ok_res} must be allowed on #restored"
        );
    }
    for bad in [
        json!({"review_id": restored_item, "resolution": "erase"}),
        json!({"review_id": restored_item, "resolution": "replaced", "by": [uid(702)]}),
        json!({"review_id": restored_item, "resolution": "replaced", "by": []}),
        json!({"review_id": restored_item, "resolution": "apply", "by": [uid(702)]}),
        json!({"review_id": restored_item, "resolution": "discard", "companion_action": "release"}),
    ] {
        assert!(held::resolution_problem(&bad).is_some(), "must reject {bad}");
    }
    assert!(held::replaces_problem(&json!([restored_item])).is_some(), "replaces must reject #restored");

    // Apply -> Discard -> Hold LWW over unproven remap.create survives rebuild, never erasable.
    let on = holds(1, 1);
    let post_sw = switch_to(2, 2, "pc", &["kit"], 2000);
    let remap = split_kit(3, 3, "phone", 1);
    let entity = remap.entity().unwrap().to_string();
    let item = held::item_id(&remap.id, &held::Part::Restored);
    let unproven = unproven_set([remap.id.as_str()]);

    let waiting =
        held::restore_evidence(ACCT, &[on.clone(), post_sw.clone(), remap.clone()], &Default::default(), &unproven)
            .unwrap();
    assert_eq!(waiting.items.len(), 1);
    assert_eq!(waiting.items[0].item_id, item);
    assert_eq!(waiting.items[0].reason, held::Reason::Restored);
    assert!(!waiting.items[0].at_ingest);
    assert!(waiting.remap_out.contains(&entity));
    assert!(!waiting.never_applied.contains(&remap.id));

    let apply = review(4, 4, &item, "apply");
    let ops_apply = vec![on.clone(), post_sw.clone(), remap.clone(), apply.clone()];
    let applied = held::restore_evidence(ACCT, &ops_apply, &Default::default(), &unproven).unwrap();
    assert_eq!(applied.outcomes[&remap.id], held::Outcome::Applied);
    assert!(!applied.remap_out.contains(&entity));
    // Applying the restored split runs full §4.10 lineage reconciliation on post_sw!
    assert!(applied.items.iter().any(|i| i.op_id == post_sw.id && i.reason == held::Reason::Lineage));
    assert!(!applied.never_applied.contains(&remap.id));

    let discard = review(5, 5, &item, "discard");
    let mut ops_discard = ops_apply.clone();
    ops_discard.push(discard.clone());
    let discarded = held::restore_evidence(ACCT, &ops_discard, &Default::default(), &unproven).unwrap();
    assert_eq!(discarded.outcomes[&remap.id], held::Outcome::Trash);
    assert!(discarded.remap_out.contains(&entity));
    assert!(!discarded.never_applied.contains(&remap.id));

    let hold = review(6, 6, &item, "hold");
    let mut ops_hold = ops_discard.clone();
    ops_hold.push(hold.clone());
    let held_again = held::restore_evidence(ACCT, &ops_hold, &Default::default(), &unproven).unwrap();
    assert_eq!(held_again.outcomes[&remap.id], held::Outcome::Waiting);
    assert!(held_again.remap_out.contains(&entity));
    assert!(!held_again.never_applied.contains(&remap.id));

    // Rebuilding from compact through_seq evidence produces identical results.
    let mut compact_ev = held_again.evidence.clone();
    compact_ev.judged.clear();
    compact_ev.before.clear();
    compact_ev.through_seq = held_again.through;
    let rebuilt = held::restore_evidence(ACCT, &ops_hold, &compact_ev, &unproven).unwrap();
    assert_eq!(rebuilt.outcomes, held_again.outcomes);
    assert_eq!(rebuilt.remap_out, held_again.remap_out);
    assert_eq!(rebuilt.items, held_again.items);
    assert_eq!(rebuilt.never_applied, held_again.never_applied);
}

#[test]
fn held_proven_discard_erase_and_never_winning_by_succeed() {
    let on = holds(1, 1);
    let sw = switch_to(2, 2, "pc", &["kit"], 2000);
    let late = split_kit(3, 3, "phone", 1);
    let other_late = split_kit(4, 4, "phone", 1);
    let item_late = held::item_id(&late.id, &held::Part::Whole);
    let item_other = held::item_id(&other_late.id, &held::Part::Whole);

    // Proven own-resolution (discard) + proven never-winning `by` mentioning `late.id`:
    // both exemptions keep `late` eligible for D-262 erase.
    let discard_late = review(5, 5, &item_late, "discard");
    let win_other = review(7, 6, &item_other, "discard"); // HLC 7000 wins
    let mut lose_other = review(6, 7, &item_other, "replaced"); // HLC 6000 loses
    lose_other.payload["by"] = json!([late.id]);
    let ops = vec![on, sw, late.clone(), other_late.clone(), discard_late, win_other, lose_other];

    let ledger = held::fold(ACCT, &ops, &Default::default());
    assert!(ledger.never_applied.contains(&late.id), "proven own discard + never-winning by keep erase eligibility");
    assert!(ledger.never_applied.contains(&other_late.id));
}

#[test]
fn held_unproven_reference_blocks_only_named_item_not_unrelated_candidate() {
    let on = holds(1, 1);
    let sw = switch_to(2, 2, "pc", &["kit"], 2000);
    let cand_a = split_kit(3, 3, "phone", 1);
    let cand_b = split_kit(4, 4, "phone", 1);
    let item_a = held::item_id(&cand_a.id, &held::Part::Whole);
    // An unproven resolution names cand_a's item; later a live discard supersedes it.
    let unproven_res = review(5, 5, &item_a, "apply");
    let live_discard = review(6, 6, &item_a, "discard");
    let ops = vec![on, sw, cand_a.clone(), cand_b.clone(), unproven_res.clone(), live_discard];
    let unproven = unproven_set([unproven_res.id.as_str()]);

    let ledger = held::restore_evidence(ACCT, &ops, &Default::default(), &unproven).unwrap();
    assert!(!ledger.never_applied.contains(&cand_a.id), "unproven ref vetoes cand_a even after supersession");
    assert!(ledger.never_applied.contains(&cand_b.id), "unrelated candidate cand_b stays erasable");
    // Display/active outcome still reflects the live discard (unproven apply did not apply cand_a).
    assert_eq!(ledger.outcomes[&cand_a.id], held::Outcome::Trash);
}

#[test]
fn held_purged_t_held_and_decided_by_kind_bound() {
    let on = holds(1, 1);
    let sw1 = switch_to(2, 2, "pc", &["kit"], 2000);
    let split = split_kit(3, 3, "phone", 0);
    let apply = review(4, 4, &held::item_id(&split.id, &held::Part::Whole), "apply");
    let sw2 = switch_to(5, 5, "pc", &["kit"], 3000);
    let mut ops = vec![on.clone(), sw1.clone(), split.clone(), apply.clone(), sw2.clone()];

    let original = held::fold(ACCT, &ops, &Default::default());
    assert_eq!(original.t_held, Some(1));
    assert!(original.items.iter().any(|i| i.op_id == sw1.id && i.decided_by == apply.id));

    // Purge both t_held_op and the deciding resolution (apply), plus sw2 (pinned op_id).
    ops[0].payload = json!({"purged": true});
    ops[3].payload = json!({"purged": true});
    ops[4].payload = json!({"purged": true});
    let rebuilt = held::restore_evidence(ACCT, &ops, &original.evidence, &Default::default()).unwrap();
    assert_eq!(rebuilt.t_held, Some(1), "purged t_held_op keeps t_held pinned");
    assert!(rebuilt.items.iter().any(|i| i.op_id == sw1.id && i.decided_by == apply.id));
    assert!(!rebuilt.items.iter().any(|i| i.op_id == sw2.id), "purged pin op_id dropped cleanly");

    // A purged decided_by with an invalid non-deciding kind (e.g. message.post) must be rejected.
    let bad_decider = acked(99, 99, "pc", "message.post", 1, None, json!({"purged": true}));
    let mut ops_bad = ops.clone();
    ops_bad.push(bad_decider.clone());
    let mut bad_ev = original.evidence.clone();
    for pin in bad_ev.items.values_mut() {
        if pin.op_id == sw1.id {
            pin.decided_by = bad_decider.id.clone();
        }
    }
    assert!(held::restore_evidence(ACCT, &ops_bad, &bad_ev, &Default::default()).is_err());

    // A purged decided_by from another account must also be rejected.
    let mut foreign = acked(98, 98, "pc", "front.review_resolve", 2, None, json!({"purged": true}));
    foreign.scope = "account:0192f8c2-0000-7000-8000-0000000000ff".into();
    let mut ops_foreign = ops.clone();
    ops_foreign.push(foreign.clone());
    let mut foreign_ev = original.evidence.clone();
    for pin in foreign_ev.items.values_mut() {
        if pin.op_id == sw1.id {
            pin.decided_by = foreign.id.clone();
        }
    }
    assert!(held::restore_evidence(ACCT, &ops_foreign, &foreign_ev, &Default::default()).is_err());
}

#[test]
fn held_erase_fence_blocks_pre_restore_not_post_restore() {
    let on = holds(1, 1);
    let sw = switch_to(2, 2, "pc", &["kit"], 2000);
    let pre_cand = split_kit(3, 3, "phone", 1);
    let post_cand = split_kit(4, 10, "phone", 1);
    let ops = vec![on, sw, pre_cand.clone(), post_cand.clone()];

    let ev = held::Evidence { erase_fence_seq: 5, ..Default::default() };
    let ledger = held::fold(ACCT, &ops, &ev);
    assert!(!ledger.never_applied.contains(&pre_cand.id), "seq 3 <= fence 5 is blocked from erase");
    assert!(ledger.never_applied.contains(&post_cand.id), "seq 10 > fence 5 stays erasable");
}

#[test]
fn held_unproven_remap_reverse_preserves_proven_winner() {
    let on = holds(1, 1);
    let split = split_kit(2, 2, "pc", 1);
    let entity = split.entity().unwrap().to_string();
    let proven_rev = remap_reverse_op(3, 3, &entity, true); // HLC 3000: reversed = true
    let unproven_unrev = remap_reverse_op(4, 4, &entity, false); // HLC 4000: reversed = false (unproven!)
    let unproven = unproven_set([unproven_unrev.id.as_str()]);

    let ops = vec![on.clone(), split.clone(), proven_rev.clone(), unproven_unrev.clone()];
    let ledger = held::restore_evidence(ACCT, &ops, &Default::default(), &unproven).unwrap();
    assert!(!ledger.remap_out.contains(&entity), "remap.reverse is never added to remap_out");
    assert!(ledger.excluded_reversals.contains(&unproven_unrev.id));
    assert!(
        ledger.items.iter().any(|i| i.op_id == unproven_unrev.id && i.reason == held::Reason::Restored && !i.at_ingest)
    );
    // Lineage filter restores the proven winner (reversed = true) even if raw projection had reversed = false.
    let raw_proj = chorus_core::model::project(&ops);
    let raw_lineage = chorus_core::identity::lineage::from_projection(&raw_proj, ACCT);
    assert!(!raw_lineage.remaps[0].reversed, "raw projection picked the higher-HLC unproven un-reverse");
    let filtered = ledger.filter_lineage(raw_lineage.clone());
    assert!(filtered.remaps[0].reversed, "filter_lineage preserves the proven reversed=true winner");

    // Entering apply activates the unproven un-reversal -> reversed = false.
    let rev_item = held::item_id(&unproven_unrev.id, &held::Part::Restored);
    let apply = review(5, 5, &rev_item, "apply");
    let mut ops_apply = ops.clone();
    ops_apply.push(apply);
    let applied = held::restore_evidence(ACCT, &ops_apply, &Default::default(), &unproven).unwrap();
    assert!(!applied.excluded_reversals.contains(&unproven_unrev.id));
    assert!(!applied.filter_lineage(raw_lineage.clone()).remaps[0].reversed);

    // Leaving apply (discard) reverts back to proven winner (reversed = true).
    let discard = review(6, 6, &rev_item, "discard");
    let mut ops_discard = ops_apply;
    ops_discard.push(discard);
    let discarded = held::restore_evidence(ACCT, &ops_discard, &Default::default(), &unproven).unwrap();
    assert!(discarded.excluded_reversals.contains(&unproven_unrev.id));
    assert!(discarded.filter_lineage(raw_lineage).remaps[0].reversed);
}

#[test]
fn held_restored_holds_on_stays_active() {
    let on = holds(1, 1);
    let sw = switch_to(2, 2, "pc", &["kit"], 2000);
    let live_late = split_kit(3, 3, "phone", 1);
    let ops = vec![on.clone(), sw, live_late.clone()];
    let unproven = unproven_set([on.id.as_str()]);

    let ledger = held::restore_evidence(ACCT, &ops, &Default::default(), &unproven).unwrap();
    assert_eq!(ledger.t_held, Some(1));
    assert!(ledger.evidence.t_held_unproven);
    assert!(
        ledger.items.iter().any(|i| i.op_id == live_late.id && i.reason == held::Reason::Late),
        "holds stay active for later live writes after restored holds_on"
    );
    assert!(ledger.never_applied.contains(&live_late.id), "live op seq 3 > t_held 1 is still erasable");
}

#[test]
fn held_no_quarantine_without_t_held() {
    let split = split_kit(1, 1, "pc", 0);
    let entity = split.entity().unwrap().to_string();
    let rev = remap_reverse_op(2, 2, &entity, true);
    let sw = switch_to(3, 3, "pc", &["moss"], 2000);
    let ops = vec![split.clone(), rev.clone(), sw.clone()];
    let unproven = unproven_set([split.id.as_str(), rev.id.as_str(), sw.id.as_str()]);

    let ledger = held::restore_evidence(ACCT, &ops, &Default::default(), &unproven).unwrap();
    assert_eq!(ledger.t_held, None);
    assert!(ledger.items.is_empty());
    assert!(ledger.mask.out.is_empty());
    assert!(ledger.remap_out.is_empty());
    assert!(ledger.excluded_reversals.is_empty());
    assert_eq!(pub_members(ACCT, &ops, &ledger), vec!["moss"]);
    assert_eq!(own_members(ACCT, &ops, &ledger), vec!["moss"]);
}

#[test]
fn restored_discarded_or_placed_switch_waits_regardless_of_arrival_order_even_under_through_seq() {
    for res_kind in ["discard", "replaced"] {
        let on = holds(1, 1);
        let sw = switch_to(2, 5, "phone", &["rin"], 2000);
        let mut res = review(3, 10, &held::item_id(&sw.id, &held::Part::Whole), res_kind);
        if res_kind == "replaced" {
            res.payload["by"] = json!([uid(888)]);
        }

        // Order A: switch arrives first, advances through_seq to 5; then restricting res arrives at seq 10.
        let unproven_a = unproven_set([sw.id.as_str()]);
        let step1 = held::restore_evidence(ACCT, &[on.clone(), sw.clone()], &Default::default(), &unproven_a).unwrap();
        assert!(step1.items.is_empty(), "D-544: recovered switch returns to own timeline first");
        assert_eq!(own_members(ACCT, &[on.clone(), sw.clone()], &step1), vec!["rin"]);
        assert!(pub_members(ACCT, &[on.clone(), sw.clone()], &step1).is_empty(), "never published");

        let mut compact_ev = step1.evidence.clone();
        compact_ev.judged.clear();
        compact_ev.before.clear();
        compact_ev.through_seq = Some(5);
        let unproven_both = unproven_set([sw.id.as_str(), res.id.as_str()]);
        let ops_a = vec![on.clone(), sw.clone(), res.clone()];
        let step2 = held::restore_evidence(ACCT, &ops_a, &compact_ev, &unproven_both).unwrap();
        assert!(
            step2.items.iter().any(|i| i.op_id == sw.id && i.reason == held::Reason::Restored && !i.at_ingest),
            "{res_kind}: late-arriving restricting res must move switch under through_seq back to waiting"
        );
        assert_eq!(step2.outcomes[&sw.id], held::Outcome::Waiting);
        assert!(own_members(ACCT, &ops_a, &step2).is_empty());
        assert!(pub_members(ACCT, &ops_a, &step2).is_empty());

        // Order B: restricting res arrives first at seq 5; switch arrives later at seq 10.
        let mut res_first = res.clone();
        res_first.seq = Some(5);
        let mut sw_second = sw.clone();
        sw_second.seq = Some(10);
        let ops_b = vec![on, res_first, sw_second.clone()];
        let ledger_b = held::restore_evidence(ACCT, &ops_b, &Default::default(), &unproven_both).unwrap();
        assert!(
            ledger_b
                .items
                .iter()
                .any(|i| i.op_id == sw_second.id && i.reason == held::Reason::Restored && !i.at_ingest),
            "{res_kind}: switch arriving after restricting res must also wait"
        );
        assert_eq!(ledger_b.outcomes[&sw_second.id], held::Outcome::Waiting);
        assert!(own_members(ACCT, &ops_b, &ledger_b).is_empty());
    }
}

#[test]
fn unselected_replacements_hidden_in_own_and_publication_views() {
    let on = holds(1, 1);
    let sw = switch_to(2, 2, "pc", &["kit"], 1000);
    let rep = acked(
        3,
        3,
        "phone",
        "front.change",
        2,
        Some(ACCT),
        json!({
            "action": "switch",
            "history_only": true,
            "effective_at": 2000,
            "entries": [entry("rin")],
            "replaces": [held::item_id(&sw.id, &held::Part::Lineage)],
        }),
    );
    let ops = vec![on, sw, rep.clone()];
    let unproven = unproven_set([rep.id.as_str()]);

    let ledger = held::restore_evidence(ACCT, &ops, &Default::default(), &unproven).unwrap();
    assert!(!ledger.items.iter().any(|i| i.op_id == rep.id), "unselected replacements never emit #restored cards");
    assert!(!ledger.mask.selected.contains(&rep.id));
    assert_eq!(own_members(ACCT, &ops, &ledger), vec!["kit"]);
    assert_eq!(pub_members(ACCT, &ops, &ledger), vec!["kit"]);
}

#[test]
fn restored_retract_or_end_never_republishes_the_old_front() {
    let on = holds(1, 1);
    let s1 = switch_to(2, 2, "pc", &["kit"], 1000);
    let s2 = switch_to(3, 3, "pc", &["moss"], 2000);

    // Case 1: unproven retract of s2 — fold (a) has [moss], fold (b) has [kit]; intersection is empty.
    let retract = front_control(4, 4, json!({"action": "retract", "target_op_id": s2.id}));
    let ops_ret = vec![on.clone(), s1.clone(), s2.clone(), retract.clone()];
    let ledger_ret =
        held::restore_evidence(ACCT, &ops_ret, &Default::default(), &unproven_set([retract.id.as_str()])).unwrap();
    assert_eq!(own_members(ACCT, &ops_ret, &ledger_ret), vec!["kit"], "own view sees the retracted timeline");
    assert!(pub_members(ACCT, &ops_ret, &ledger_ret).is_empty(), "followers must see neither moss nor old kit");

    // Case 2: unproven empty switch (end front) — fold (a) has [moss], fold (b) has []; intersection is empty.
    let end = switch_to(5, 4, "phone", &[], 3000);
    let ops_end = vec![on, s1, s2, end.clone()];
    let ledger_end =
        held::restore_evidence(ACCT, &ops_end, &Default::default(), &unproven_set([end.id.as_str()])).unwrap();
    assert!(own_members(ACCT, &ops_end, &ledger_end).is_empty());
    assert!(pub_members(ACCT, &ops_end, &ledger_end).is_empty());
}

#[test]
fn restored_discard_of_a_proven_applied_switch_is_withheld_from_followers() {
    let on = holds(1, 1);
    let s1 = switch_to(2, 2, "pc", &["kit"], 1000);
    let s2 = switch_to(3, 3, "pc", &["moss"], 2000);
    // Post-backup unproven discard naming proven applied s2.
    let discard = review(4, 4, &held::item_id(&s2.id, &held::Part::Whole), "discard");
    let ops = vec![on, s1, s2, discard.clone()];
    let unproven = unproven_set([discard.id.as_str()]);

    let ledger = held::restore_evidence(ACCT, &ops, &Default::default(), &unproven).unwrap();
    assert_eq!(own_members(ACCT, &ops, &ledger), vec!["moss"], "unproven resolve excluded from own LWW");
    assert!(
        pub_members(ACCT, &ops, &ledger).is_empty(),
        "proven applied switch discarded post-backup must be withheld from followers without republishing kit"
    );
}

#[test]
fn live_switch_naming_a_restored_member_publishes_it() {
    let on = holds(1, 1);
    let s1 = switch_to(2, 2, "pc", &["kit"], 1000);
    let restored_sw = switch_to(3, 3, "phone", &["rin"], 2000);
    let unproven = unproven_set([restored_sw.id.as_str()]);

    // Before live switch: rin is private only, followers see nothing (neither kit nor rin).
    let ops_before = vec![on.clone(), s1.clone(), restored_sw.clone()];
    let before = held::restore_evidence(ACCT, &ops_before, &Default::default(), &unproven).unwrap();
    assert_eq!(own_members(ACCT, &ops_before, &before), vec!["rin"]);
    assert!(pub_members(ACCT, &ops_before, &before).is_empty());

    // Later live switch naming rin publishes rin on its own authority.
    let live_sw = switch_to(4, 4, "pc", &["rin"], 3000);
    let ops_after = vec![on, s1, restored_sw, live_sw];
    let after = held::restore_evidence(ACCT, &ops_after, &Default::default(), &unproven).unwrap();
    assert_eq!(own_members(ACCT, &ops_after, &after), vec!["rin"]);
    assert_eq!(pub_members(ACCT, &ops_after, &after), vec!["rin"]);
}

// ─── Round 2 review tests (Opus H1, M1, L1; Astra H2, H5; D-546) ─────────────

#[test]
fn applied_bit_matches_between_incremental_and_full_replay_on_retroactive_lineage() {
    let on = holds(1, 1);
    let sw = switch_to(2, 2, "pc", &["kit"], 2000);
    let split = split_kit(3, 3, "phone", 0);
    let apply = review(4, 4, &held::item_id(&split.id, &held::Part::Whole), "apply");

    // Incremental step-by-step with compact through_seq (as the server persists on every write).
    let mut ev = held::Evidence { through_seq: Some(0), ..Default::default() };
    let mut prefix = Vec::new();
    for op in [on.clone(), sw.clone(), split.clone(), apply.clone()] {
        prefix.push(op);
        let step = held::restore_evidence(ACCT, &prefix, &ev, &Default::default()).unwrap();
        ev = step.evidence;
    }

    let full = held::fold(ACCT, &prefix, &Default::default());
    assert!(full.evidence.applied.contains(&sw.id), "full replay marks sw applied");
    assert_eq!(
        ev.applied, full.evidence.applied,
        "incremental applied set must equal full replay when a later remap creates a #lineage item"
    );
}

#[test]
fn restored_discard_of_placed_switch_hides_replacement_in_publication_fold() {
    let on = holds(1, 1);
    let split = split_kit(2, 2, "pc", 1);
    let held_sw = switch_to(3, 3, "pc", &["kit"], 3000);
    let item = held::item_id(&held_sw.id, &held::Part::Lineage);
    let rep = acked(
        4,
        4,
        "pc",
        "front.change",
        2,
        Some(ACCT),
        json!({
            "action": "switch",
            "history_only": true,
            "effective_at": 3000,
            "entries": [{"subject_type": "member", "subject_id": "kb", "layer_id": "front"}],
            "replaces": [item],
        }),
    );
    let place = acked(
        5,
        5,
        "pc",
        "front.review_resolve",
        2,
        None,
        json!({"review_id": item, "resolution": "replaced", "by": [rep.id]}),
    );
    let restored_discard = review(6, 6, &item, "discard");
    let ops = vec![on, split, held_sw, rep, place, restored_discard.clone()];
    let unproven = unproven_set([restored_discard.id.as_str()]);

    let ledger = held::restore_evidence(ACCT, &ops, &Default::default(), &unproven).unwrap();
    assert_eq!(own_members(ACCT, &ops, &ledger), vec!["kb"], "own view keeps proven placement");
    assert!(
        pub_members(ACCT, &ops, &ledger).is_empty(),
        "Opus M1: recovered discard of placed switch must remove its replacement from fold (b) and withhold Kb"
    );
}

#[test]
fn publication_fold_withholds_disagreeing_front_name() {
    let on = holds(1, 1);
    let fid = "0192f8c2-0000-7000-8000-0000000000f1";
    let def =
        acked(2, 2, "pc", "front.define", 1, Some(fid), json!({"name": "Work", "notification_layers": ["front"]}));
    let sw = acked(
        3,
        3,
        "pc",
        "front.change",
        1,
        Some(fid),
        json!({
            "action": "switch",
            "effective_at": 3000,
            "entries": [{"subject_type": "member", "subject_id": "kit", "layer_id": "front"}],
        }),
    );
    let rename = acked(4, 4, "phone", "front.define", 1, Some(fid), json!({"name": "SecretName"}));
    let ops = vec![on, def, sw, rename.clone()];
    let unproven = unproven_set([rename.id.as_str()]);

    let ledger = held::restore_evidence(ACCT, &ops, &Default::default(), &unproven).unwrap();
    let published = held::publication_fold(ACCT, &ops, &ledger).fronts;
    let f = published.get(fid).expect("front present in publication fold");
    assert_eq!(f.notifications.len(), 1, "presence agrees on Kit");
    assert_ne!(
        f.name.as_deref(),
        Some("SecretName"),
        "Opus L1 / Astra H2: unproven front rename must never leak into PublicationFront"
    );
    assert!(
        f.name.is_none(),
        "Opus L1 / Astra H2: disagreeing front names between fold (a) and fold (b) must be withheld (None)"
    );
}

#[test]
fn quarantine_keeps_own_front_history_hides_publication_and_rejects_repeated_activation_cutoff() {
    // Astra H5 + D-546: restored activation, remap + reversal + switch, then later live activation,
    // then checkpoint lost (quarantined).
    let restored_on = holds(1, 1);
    let split = split_kit(2, 2, "phone", 0);
    let entity = split.entity().unwrap().to_string();
    let rev = remap_reverse_op(3, 3, &entity, true);
    let sw = switch_to(4, 4, "pc", &["kit"], 4000);
    let repeated_live_on = holds(5, 5);
    let live_sw_after = switch_to(6, 6, "pc", &["rin"], 6000);
    let ops =
        vec![restored_on.clone(), split.clone(), rev.clone(), sw.clone(), repeated_live_on, live_sw_after.clone()];
    let unproven = unproven_set([restored_on.id.as_str()]);

    let q_ev = held::Evidence { quarantined: true, ..Default::default() };
    let ledger = held::restore_evidence(ACCT, &ops, &q_ev, &unproven).unwrap();
    assert!(ledger.quarantined);
    assert!(ledger.never_applied.is_empty());

    // D-546: owner STILL sees own front history and newly recorded live switches privately!
    assert_eq!(
        own_members(ACCT, &ops, &ledger),
        vec!["rin"],
        "D-546: owner still sees own front history and new live switches"
    );

    // D-546 + Astra H5: followers/spaces see NOTHING uncertain during quarantine!
    assert!(pub_members(ACCT, &ops, &ledger).is_empty(), "followers/spaces see nothing during quarantine");

    // Astra H5: repeated live activation does NOT create a safe cutoff exposing earlier uncertain remap/reversal!
    assert!(ledger.remap_out.contains(&entity), "uncertain remap before repeated activation must stay masked");
    assert!(
        ledger.excluded_reversals.contains(&rev.id),
        "uncertain reversal before repeated activation must stay masked"
    );
}

/// I2a2c E1: `op::is_held_erased` is the one marker predicate (`{"purged": true, "held_erase": true}`),
/// and the held fold counts an `erase` register ONLY when the target op carries that marker.
/// On an unmarked op (waiting, applied, discarded, CLI-purged, or unproven), an `erase` resolution
/// has no effect at all — neither on the register, nor on outcomes, nor on `ever_won`, nor on
/// `pub_with_unproven`.
#[test]
fn unmarked_erase_register_has_no_effect() {
    // 1. Marker predicate truth table.
    assert!(op::is_held_erased(&op::held_erased_payload()));
    assert!(op::is_purged(&op::held_erased_payload()));
    for not_marked in [
        json!({"purged": true}),
        json!({"purged": true, "held_erase": false}),
        json!({"purged": true, "held_erase": "true"}),
        json!({"held_erase": true}),
        json!({"purged": true, "held_erase": true, "extra": 1}),
        json!({"purged": true, "key": held::HOLDS_ON}),
        json!(null),
        json!([]),
    ] {
        assert!(!op::is_held_erased(&not_marked), "must not be held-erased: {not_marked}");
    }

    // 2. Waiting unmarked held remap + erase resolution: stays Waiting, resolution stays None, not in ever_won.
    let on = holds(1, 1);
    let sw = switch_to(2, 2, "pc", &["kit"], 2000);
    let late = split_kit(3, 3, "phone", 0);
    let item = held::item_id(&late.id, &held::Part::Whole);
    let erase_waiting = review(4, 4, &item, "erase");
    let ops = vec![on.clone(), sw.clone(), late.clone(), erase_waiting.clone()];
    let ledger = held::fold(ACCT, &ops, &Default::default());
    assert_eq!(ledger.outcomes.get(&late.id), Some(&held::Outcome::Waiting));
    assert_eq!(ledger.items[0].resolution, None);
    assert!(!ledger.evidence.ever_won.contains(&erase_waiting.id));

    // 3. Applied unmarked held remap + higher-HLC erase resolution: stays Applied, NOT masked out.
    let apply = review(4, 4, &item, "apply");
    let erase_after_apply = review(5, 5, &item, "erase");
    let ops_applied = vec![on.clone(), sw.clone(), late.clone(), apply.clone(), erase_after_apply.clone()];
    let ledger_applied = held::fold(ACCT, &ops_applied, &Default::default());
    assert_eq!(ledger_applied.outcomes.get(&late.id), Some(&held::Outcome::Applied));
    assert!(!ledger_applied.mask.out.contains(&late.id));
    // (applied, the split holds the switch it splits: that is the ledger's other item)
    let applied_item = ledger_applied.items.iter().find(|i| i.item_id == item).expect("the applied item");
    assert_eq!(applied_item.resolution, Some(held::Resolution::Apply));
    assert!(!ledger_applied.evidence.ever_won.contains(&erase_after_apply.id));

    // 4. Discarded unmarked held remap + higher-HLC erase: stays Trash (Discard).
    let discard = review(4, 4, &item, "discard");
    let erase_after_discard = review(5, 5, &item, "erase");
    let ops_discard = vec![on.clone(), sw.clone(), late.clone(), discard.clone(), erase_after_discard.clone()];
    let ledger_discard = held::fold(ACCT, &ops_discard, &Default::default());
    assert_eq!(ledger_discard.outcomes.get(&late.id), Some(&held::Outcome::Trash));
    assert_eq!(ledger_discard.items[0].resolution, Some(held::Resolution::Discard));
    assert!(!ledger_discard.evidence.ever_won.contains(&erase_after_discard.id));

    // 5. Unproven erase on an unmarked applied switch: has no effect on own view OR publication fold.
    let live_split = split_kit(2, 2, "pc", 1);
    let sw_ambig = switch_to(3, 3, "phone", &["kit"], 3000);
    let lin_item = held::item_id(&sw_ambig.id, &held::Part::Lineage);
    let rep = acked(
        4,
        4,
        "pc",
        "front.change",
        2,
        Some(ACCT),
        json!({
            "action": "switch",
            "history_only": true,
            "effective_at": 3000,
            "entries": [{"subject_type": "member", "subject_id": "kb", "layer_id": "front"}],
            "replaces": [lin_item],
        }),
    );
    let place = acked(
        5,
        5,
        "pc",
        "front.review_resolve",
        2,
        None,
        json!({"review_id": lin_item, "resolution": "replaced", "by": [rep.id]}),
    );
    let unproven_erase = review(6, 6, &lin_item, "erase");
    let ops_unp = vec![on.clone(), live_split, sw_ambig.clone(), rep, place, unproven_erase.clone()];
    let ledger_unp =
        held::restore_evidence(ACCT, &ops_unp, &Default::default(), &unproven_set([unproven_erase.id.as_str()]))
            .unwrap();
    assert_eq!(own_members(ACCT, &ops_unp, &ledger_unp), vec!["kb"]);
    assert_eq!(pub_members(ACCT, &ops_unp, &ledger_unp), vec!["kb"], "unproven erase on unmarked op must not withhold");

    // 6. CLI-purged (unmarked) O + erase: erase is NOT counted in ever_won.
    let mut cli_purged = late.clone();
    cli_purged.payload = json!({"purged": true});
    let ops_cli = vec![on.clone(), sw.clone(), cli_purged, erase_waiting.clone()];
    let ledger_cli = held::fold(ACCT, &ops_cli, &Default::default());
    assert!(!ledger_cli.evidence.ever_won.contains(&erase_waiting.id));

    // 7. Marked held-erased O + erase: erase IS counted in ever_won.
    let mut marked = late.clone();
    marked.payload = op::held_erased_payload();
    let ops_marked = vec![on, sw, marked, erase_waiting.clone()];
    let ledger_marked = held::fold(ACCT, &ops_marked, &Default::default());
    assert!(ledger_marked.evidence.ever_won.contains(&erase_waiting.id));
    assert!(ledger_marked.items.is_empty());
}
