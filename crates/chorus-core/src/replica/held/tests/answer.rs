//! What a held-changes screen is given ([`super::answer`], `heldView` on the hosts; slice I2b/c S0).

use super::*;
use crate::api::JsonReplica;
use crate::sync::AckError;

const VIEW: &str = r#"{"view":true}"#;

fn id(n: u8) -> String {
    new_id(7, [n; 10])
}

/// The answer as a host reads it.
fn ask(j: &mut JsonReplica) -> Value {
    serde_json::from_str(&j.held_answer(VIEW).unwrap()).unwrap()
}

fn host(r: Replica) -> JsonReplica {
    let mut j = JsonReplica::new("tab", 0);
    j.0 = r;
    j
}

fn connected(caps: bool) -> JsonReplica {
    let mut r = device(caps);
    r.on_frame(welcome("E", false, true), 0);
    host(r)
}

/// The rest of the log, the evidence for all of it, and the end of the catch-up.
fn arrives(j: &mut JsonReplica, log: &[Op], from: usize) {
    evidence(&mut j.0, &snapshot("E", log));
    j.0.on_frame(ops_frame(&log[from..]), 0);
    caught(&mut j.0, log);
}

fn entries(members: &[&str]) -> Value {
    members
        .iter()
        .map(|m| json!({"subject_type": "member", "subject_id": m, "layer_id": "front", "is_primary": false}))
        .collect()
}

fn split(from: &str, to: [&str; 2]) -> Value {
    json!({"effective_at": 1000, "scope": "partial", "entries": [
        {"id": "e1", "from": [from], "to": to, "mode": "recreated", "past": "heirs"}]})
}

fn change(n: u64, payload: Value) -> Op {
    acked(n, n as i64, "front.change", Some(&account()), payload)
}

fn items_of<'a>(v: &'a Value, op: &str) -> Vec<&'a Value> {
    v["items"].as_array().unwrap().iter().filter(|i| i["op_id"] == op).collect()
}

/// [`history`] (a remap held `late` after a switch) with that switch moved to Trash since; then a split of Moss that
/// applied, a switch naming Moss after it (`lineage`), and a correction of that switch.
fn log() -> Vec<Op> {
    let (moss, fern) = (id(1), id(2));
    let mut log = history();
    log.push(change(5, json!({"action": "retract", "target_op_id": log[2].id})));
    log.push(acked(6, 6, "remap.create", Some(&id(9)), split(&moss, [&id(3), &id(4)])));
    log.push(change(7, json!({"action": "switch", "entries": entries(&[&moss, &kit()]), "effective_at": 3000})));
    let amend =
        json!({"action": "amend", "target_op_id": log[6].id, "occurred_at": 3500, "entries": entries(&[&moss, &fern])});
    log.push(change(8, amend));
    log
}

#[test]
fn held_view_exposes_hidden_ops_amended_change_heirs_and_waiting_remaps() {
    let mut log = log();
    let mut j = connected(true);
    arrives(&mut j, &log, 0);
    let v = ask(&mut j);
    assert_eq!(
        [&v["on"], &v["checking"], &v["settling"], &v["quarantined"], &v["paused"]],
        [true, false, false, false, false]
    );
    assert_eq!(v["waiting_remaps"], 1, "the split of Kit waits, the one of Moss applied");

    // the items are the ledger's own, each field of them
    let want = held::fold(&account(), &log, &Evidence::default());
    assert_eq!(want.items.len(), 2);
    for (got, want) in v["items"].as_array().unwrap().iter().zip(&want.items) {
        for (key, value) in json!(want).as_object().unwrap() {
            assert_eq!(&got[key], value, "{key}");
        }
    }
    assert_eq!(v["outcomes"], json!(want.outcomes));

    // placing the switch starts from the switch as corrected, not from what was first written
    let lineage = items_of(&v, &log[6].id)[0];
    assert_eq!((&lineage["reason"], &lineage["detail"]), (&json!("lineage"), &json!([id(1)])));
    assert_eq!(lineage["at"], 3500);
    assert_eq!(lineage["change"]["action"], "switch");
    let named: Vec<&Value> =
        lineage["change"]["entries"].as_array().unwrap().iter().map(|e| &e["subject_id"]).collect();
    assert_eq!(named, [&json!(id(1)), &json!(id(2))]);
    assert_eq!(lineage["heirs"], json!({id(1): {"ids": [id(3), id(4)], "ended": false}}));
    let late = items_of(&v, &log[3].id)[0];
    assert!(late["reason"] == "late" && late.get("heirs").is_none() && late.get("change").is_none());

    // the held ops and the switches they clashed with, and no other
    let ops = v["ops"].as_object().unwrap();
    let mut ids = vec![&log[3].id, &log[6].id];
    ids.extend(&want.items.iter().find(|i| i.op_id == log[3].id).unwrap().detail);
    assert!(ids.contains(&&log[2].id));
    assert_eq!(crate::sort::set(ops.keys()), crate::sort::set(ids));
    let held = &ops[&log[3].id];
    assert_eq!((&held["kind"], &held["device_id"]), (&json!("remap.create"), &json!("phone")));
    assert_eq!((&held["entity_id"], &held["payload"]), (&json!(log[3].entity_id), &log[3].payload));
    assert_eq!((&held["at"], &held["unpacked"]), (&json!(log[3].time()), &json!([])));
    assert!(j.0.projection().row("remap", log[3].entity_id.as_deref().unwrap()).is_none(), "nowhere else to read it");
    let moved = &ops[&log[2].id];
    assert_eq!((&moved["retracted"], &moved["at"]), (&json!(true), &json!(2000)), "already in Trash");
    let switch = &ops[&log[6].id];
    assert_eq!((&switch["retracted"], &switch["at"]), (&json!(false), &json!(3500)));
    assert_eq!((&switch["change"], &switch["payload"]), (&lineage["change"], &log[6].payload));

    // the split undone since: Moss is Moss again, and the switch still waits to be placed
    log.push(acked(9, 9, "remap.reverse", Some(&id(9)), json!({"reversed": true})));
    arrives(&mut j, &log, 8);
    let v = ask(&mut j);
    assert_eq!(items_of(&v, &log[6].id)[0]["heirs"], json!({id(1): {"ids": [id(1)], "ended": false}}));

    // what the server recorded of a plan shows with its remap, though no held change moved
    let record = json!({"remap_op_id": log[3].id, "part": "edits", "outcomes": []});
    log.push(acked(10, 10, "remap.unpacked", None, record));
    j.0.on_frame(ops_frame(&log[9..]), 0);
    let v = ask(&mut j);
    assert_eq!(v["ops"][&log[3].id]["unpacked"], json!([{"part": "edits", "outcomes": []}]));
}

/// An op in Trash is still there to be read; one that was put back, or placed, is no longer a held op.
#[test]
fn held_view_lists_the_ops_that_wait_or_are_in_trash() {
    let decided = |resolution: &str| {
        let mut log = history();
        let review = held::item_id(&log[3].id, &held::Part::Whole);
        let payload = json!({"resolution": resolution, "review_id": review});
        log.push(Op { v: 2, ..acked(5, 5, "front.review_resolve", None, payload) });
        let mut j = connected(true);
        arrives(&mut j, &log, 0);
        let v = ask(&mut j);
        let there = v["ops"].get(&log[3].id).is_some();
        (v["outcomes"][&log[3].id]["state"].as_str().unwrap().to_string(), there, v["waiting_remaps"].clone())
    };
    assert_eq!(decided("discard"), ("trash".into(), true, json!(0)));
    assert_eq!(decided("hold"), ("waiting".into(), true, json!(1)));
    assert_eq!(decided("apply"), ("applied".into(), false, json!(0)));
}

/// While the device doesn't know what waits, it says so: an empty list is then no "nothing waits".
#[test]
fn held_view_checking_and_quarantine_states() {
    let log = history();
    let states = |j: &mut JsonReplica| {
        let v = ask(j);
        assert_eq!(v["on"], true);
        let flag = |key: &str| v[key].as_bool().unwrap();
        (flag("checking"), flag("settling"), flag("quarantined"), v["items"].as_array().unwrap().len())
    };
    // no evidence yet, then evidence of ops that are not here yet
    let mut j = connected(true);
    assert_eq!(states(&mut j), (true, true, false, 0), "no evidence");
    evidence(&mut j.0, &snapshot("E", &log[..3]));
    j.0.on_frame(ops_frame(&log[..3]), 0);
    caught(&mut j.0, &log[..3]);
    assert_eq!(states(&mut j), (false, false, false, 0), "nothing waits, and it knows");
    evidence(&mut j.0, &snapshot("E", &log));
    assert_eq!(states(&mut j), (true, true, false, 0), "newer evidence names a change that is not here");
    j.0.on_frame(ops_frame(&log[3..]), 0);
    caught(&mut j.0, &log);
    assert_eq!(states(&mut j), (false, false, false, 1));

    // opened again without a connection: what it knew, and others may have sent something since
    let saved = j.0.take_record_changes();
    let mut cold = host(Replica::restore("tab", 3, saved.meta, saved.ops, Some(saved.hlc_last)));
    assert_eq!(states(&mut cold), (true, false, false, 1));

    // a restored server: nothing known until its own evidence
    j.0.on_frame(welcome("E2", true, true), 0);
    assert_eq!(states(&mut j), (true, true, false, 0));

    // the server cannot trust its own evidence
    let mut j = connected(true);
    let evidence_lost = Evidence { quarantined: true, erase_fence_seq: 4, ..Default::default() };
    evidence(&mut j.0, &Snapshot { evidence: evidence_lost, ..snapshot("E", &log) });
    j.0.on_frame(ops_frame(&log), 0);
    caught(&mut j.0, &log);
    let (checking, settling, quarantined, _) = states(&mut j);
    assert_eq!((checking, settling, quarantined), (false, false, true));
}

/// Evidence that held review was never on is an answer: the screens don't say "Checking" for good.
#[test]
fn held_view_adopted_inactive_not_checking() {
    let log = &history()[..1];
    let mut j = connected(true);
    arrives(&mut j, log, 0);
    assert!(j.0.store.held_sync.as_ref().unwrap().adopted.as_ref().is_some_and(|s| !s.active()));
    let v = ask(&mut j);
    let nothing = json!({"on": true, "checking": false, "settling": false, "quarantined": false, "paused": false,
        "waiting_remaps": 0, "items": [], "outcomes": {}, "ops": {}});
    assert_eq!(v, nothing);
}

/// Without the cap on both sides there is nothing to fold or to show, and asking folds nothing.
#[test]
fn cap_off_held_view_folds_nothing() {
    let views = || VIEWS.with(std::cell::Cell::get);
    let nothing = json!({"on": false, "checking": false, "settling": false, "quarantined": false, "paused": false,
        "waiting_remaps": 0, "items": [], "outcomes": {}, "ops": {}});
    for (device_caps, server_caps) in [(false, false), (true, false), (false, true)] {
        let mut j = host(device(device_caps));
        assert_eq!(ask(&mut j), nothing, "before any connection");
        j.0.on_frame(welcome("E", false, server_caps), 0);
        j.0.on_frame(ops_frame(&history()), 0);
        let (before, pending) = (views(), j.0.store.touched.clone());
        assert!(!pending.is_empty());
        assert_eq!(ask(&mut j), nothing, "device {device_caps} server {server_caps}");
        assert_eq!(views(), before, "device {device_caps} server {server_caps}: no view is folded");
        assert_eq!(j.0.store.touched, pending, "and nothing else is worked out");
    }
}

/// The text is made once for each change: asking again folds nothing and gives the same.
#[test]
fn held_view_is_made_once_per_change() {
    let mut j = connected(true);
    arrives(&mut j, &log(), 0);
    let first = j.held_answer(VIEW).unwrap();
    let before = ANSWERS.with(std::cell::Cell::get);
    assert_eq!(j.held_answer(VIEW).unwrap(), first);
    assert_eq!(ANSWERS.with(std::cell::Cell::get), before);
    // losing the connection changes what it can know, and nothing else
    let mut before: Value = serde_json::from_str(&first).unwrap();
    j.0.disconnect();
    assert_eq!(before["checking"], false);
    before["checking"] = json!(true);
    assert_eq!(ask(&mut j), before);
    assert!(j.held_answer(r#"{"items":true}"#).is_err() && j.held_answer("{}").is_err());
}

/// A correction doesn't renew what the switch was held for, so the sheet asks about whom it names as corrected: also
/// someone a later time put after a split of their own, and nobody it no longer names.
#[test]
fn heirs_are_asked_for_whom_the_corrected_switch_names() {
    let (moss, oak, fern) = (id(1), id(5), id(2));
    // Moss was split at 1000 and Oak at 3000; a switch of both, held for Moss alone, and a correction of it
    let ask_after = |at: i64, amend: Value| {
        let mut log = history()[..2].to_vec();
        log.push(acked(3, 3, "remap.create", Some(&id(9)), split(&moss, [&id(3), &id(4)])));
        let mut later = split(&oak, [&id(6), &id(7)]);
        later["effective_at"] = json!(3000);
        log.push(acked(4, 4, "remap.create", Some(&id(8)), later));
        log.push(change(5, json!({"action": "switch", "entries": entries(&[&moss, &oak]), "effective_at": at})));
        let mut payload = json!({"action": "amend", "target_op_id": log[4].id});
        payload.as_object_mut().unwrap().extend(amend.as_object().unwrap().clone());
        log.push(change(6, payload));
        let mut j = connected(true);
        arrives(&mut j, &log, 0);
        let v = ask(&mut j);
        let item = items_of(&v, &log[4].id)[0].clone();
        (item["detail"].clone(), item["at"].clone(), item["heirs"].clone())
    };
    let two = |a: u8, b: u8| json!({"ids": [id(a), id(b)], "ended": false});
    let (both, time) = (json!({&moss: two(3, 4), &oak: two(6, 7)}), json!({"occurred_at": 4000}));
    assert_eq!(ask_after(2000, time), (json!([moss]), json!(4000), both), "its time corrected: Oak is unclear too");
    let named = |ids: &[&str]| json!({"entries": entries(ids)});
    let asked = |amend| ask_after(2000, amend).2;
    assert_eq!(asked(named(&[&fern])), json!({}), "corrected to someone else: nobody is left to ask about");
    assert_eq!(asked(named(&[])), json!({}));
    assert_eq!(asked(named(&[&moss, &fern])), json!({&moss: two(3, 4)}));
    // one it was held for who is clear again since is still the person's to say
    assert_eq!(asked(json!({"occurred_at": 500})), json!({&moss: {"ids": [&moss], "ended": false}}));
}

/// The app opens from its snapshot because projecting a whole log takes seconds (D-070), and asks this at once, for the
/// badge: whatever waits, the answer reads no whole projection. The heirs are still those of the remaps it shows.
#[test]
fn held_view_projects_nothing_at_a_start_from_a_snapshot() {
    let undone = || {
        let mut log = log();
        log.push(acked(9, 9, "remap.reverse", Some(&id(9)), json!({"reversed": true})));
        log
    };
    for (what, log, heirs) in [
        ("nothing waits", history()[..3].to_vec(), None),
        ("a remap waits", history(), None),
        ("a switch waits", log(), Some(vec![id(3), id(4)])),
        ("a switch waits, its remap undone", undone(), Some(vec![id(1)])),
    ] {
        let mut j = connected(true);
        arrives(&mut j, &log, 0);
        let first = ask(&mut j);
        j.0.projection();
        let (digest, saved) = (j.0.projection_digest(), j.0.take_record_changes());

        let mut r = Replica::begin("tab", 3, saved.meta, Some(saved.hlc_last));
        r.add_ops(saved.ops);
        assert!(r.adopt(Some(digest)), "{what}: opened from the snapshot");
        let mut j = host(r);
        let v = ask(&mut j);
        assert!(j.0.projector.is_partial(), "{what}: the whole log was projected");
        assert_eq!((&v["items"], &v["ops"]), (&first["items"], &first["ops"]), "{what}");
        if let Some(heirs) = heirs {
            let got = &items_of(&v, &log[6].id)[0]["heirs"][id(1)];
            assert_eq!(got, &json!({"ids": heirs, "ended": false}), "{what}");
            let shown = crate::identity::lineage::from_projection(j.0.projection(), &account());
            let read = lineage::resolve(&shown, &id(1), 3500, 3500, Reading::Current);
            assert_eq!(read.ids, heirs, "{what}: as the remaps shown say");
        }
    }
}

/// A list that may be short never reads as "nothing waits": newer evidence has hidden a change that the older one calls
/// applied, or in Trash, and the connection was lost before the ops that say why came. So also after a restart, and
/// for any device that is not caught up, since what others wrote may wait.
#[test]
fn held_view_is_checking_whenever_the_device_cannot_know() {
    let whole = |op: &Op| held::item_id(&op.id, &held::Part::Whole);
    let answers = |seq: i64, op: &Op, resolution: &str| {
        let payload = json!({"review_id": whole(op), "resolution": resolution});
        Op { v: 2, ..acked(seq as u64, seq, "front.review_resolve", None, payload) }
    };
    for was in ["apply", "discard"] {
        let mut log = history();
        log.push(answers(5, &log[3], was));
        let mut j = connected(true);
        arrives(&mut j, &log, 0);
        let v = ask(&mut j);
        assert_eq!((&v["checking"], &v["waiting_remaps"]), (&json!(false), &json!(0)), "{was}: caught up");

        // put back on hold elsewhere: the evidence comes first, and the connection goes before the op
        log.push(answers(6, &log[3], "hold"));
        evidence(&mut j.0, &snapshot("E", &log));
        let split = log[3].entity_id.clone().unwrap();
        assert!(j.0.projection().row("remap", &split).is_none(), "{was}: it shows nowhere");
        assert_eq!(ask(&mut j)["checking"], true, "{was}: newer evidence is here");
        j.0.disconnect();
        assert_eq!(ask(&mut j)["checking"], true, "{was}: offline");
        let saved = j.0.take_record_changes();
        let mut cold = host(Replica::restore("tab", 3, saved.meta, saved.ops, Some(saved.hlc_last)));
        assert_eq!(ask(&mut cold)["checking"], true, "{was}: opened again");

        // back, and the op comes
        cold.0.set_caps(vec![CAP_IDENT3.into()]);
        cold.0.on_frame(welcome("E", false, true), 0);
        assert_eq!(ask(&mut cold)["checking"], true, "{was}: catching up");
        arrives(&mut cold, &log, 5);
        let v = ask(&mut cold);
        assert_eq!((&v["checking"], &v["waiting_remaps"]), (&json!(false), &json!(1)), "{was}: it waits again");
    }
    // nothing waited when the connection was lost: another device may have sent something since
    let mut j = connected(true);
    arrives(&mut j, &history()[..3], 0);
    assert_eq!(ask(&mut j)["checking"], false);
    j.0.disconnect();
    assert_eq!(ask(&mut j)["checking"], true, "offline, and the list is empty");
}

/// A switch an operator purged keeps its content on this device (D-463), and is still no switch a remap clashes with:
/// it is not there to be counted, or to be moved to Trash with the others.
#[test]
fn held_view_leaves_out_what_the_server_purged() {
    let log = history();
    let mut j = connected(true);
    evidence(&mut j.0, &Snapshot { purged: [log[2].id.clone()].into_iter().collect(), ..snapshot("E", &log) });
    j.0.on_frame(ops_frame(&log), 0);
    caught(&mut j.0, &log);
    let v = ask(&mut j);
    let late = items_of(&v, &log[3].id)[0];
    assert!(late["detail"].as_array().unwrap().contains(&json!(log[2].id)), "precondition: it was a clash");
    assert!(j.0.store.shown(&log[2].id).is_some_and(|o| !crate::op::is_purged(&o.payload)), "precondition: a copy");
    let there: Vec<&String> = v["ops"].as_object().unwrap().keys().collect();
    assert_eq!(there, [&log[0].id, &log[3].id], "the remap and the other switch");
}

fn became(pairs: &[(&str, &str)]) -> Value {
    let entry = |(n, (from, to)): (usize, &(&str, &str))| json!({"id": format!("e{n}"), "from": [from], "to": [to], "mode": "replaced", "past": "heirs"});
    let entries: Vec<Value> = pairs.iter().enumerate().map(entry).collect();
    json!({"effective_at": 1000, "scope": "partial", "entries": entries})
}

/// Whom a held remap clashes over with each remap and switch is the rule that held it: whom one of two remaps changes and
/// the other names, and whom of its own a switch names or is read as. Never everybody both name, or it changes.
#[test]
fn held_view_says_whom_a_late_remap_clashes_over() {
    let (moss, fern, kb, one, two) = (id(1), id(2), id(3), id(4), id(5));
    let over = |then: Vec<Op>, late: Value| {
        let mut log = history()[..2].to_vec();
        log.extend(then);
        let n = log.len() as i64 + 1;
        // written offline, before it heard of the last of them
        let phone = Op {
            device_id: Some("phone".into()),
            seen_seq: 3,
            ..acked(n as u64, n, "remap.create", Some(&id(9)), late)
        };
        log.push(phone);
        let mut j = connected(true);
        arrives(&mut j, &log, 0);
        let v = ask(&mut j);
        items_of(&v, &log[n as usize - 1].id)[0].clone()
    };
    let other = |payload| acked(4, 4, "remap.create", Some(&id(8)), payload);
    let switch = |n: u64, who: &str| {
        change(n, json!({"action": "switch", "entries": entries(&[who]), "effective_at": 1000 + n as i64}))
    };
    let first = || acked(3, 3, "remap.create", Some(&id(7)), became(&[(&kit(), &kb)]));

    // both name Moss, and neither changes them
    let known = switch(3, &id(6));
    let item = over(vec![known.clone(), other(became(&[(&kit(), &kb), (&fern, &moss)]))], became(&[(&kit(), &moss)]));
    assert_eq!(item["over"], json!({item["detail"][0].as_str().unwrap(): [kit()]}));
    // one of them was made of someone the other changes
    let item = over(vec![known, other(became(&[(&kit(), &moss)]))], became(&[(&moss, &one)]));
    assert_eq!(item["over"], json!({item["detail"][0].as_str().unwrap(): [moss]}));

    // Kit is Kb since: a switch to Kit is about Kb, and never about Fern, whom the remap changes too
    let late = || became(&[(&kb, &one), (&fern, &two)]);
    let (to_kit, to_fern) = (switch(4, &kit()), switch(5, &fern));
    let item = over(vec![first(), to_kit.clone(), to_fern.clone()], late());
    assert_eq!(item["over"], json!({&to_kit.id: [kb], &to_fern.id: [fern]}));
    // corrected to someone else since: the two still clashed, over nobody any more
    let amend = json!({"action": "amend", "target_op_id": to_fern.id, "entries": entries(&[&id(6)])});
    let mut log = vec![first(), to_kit.clone(), to_fern.clone()];
    log.push(change(6, amend.clone()));
    assert_eq!(over(log, late())["over"], json!({&to_kit.id: [kb]}), "it didn't clash when the remap came");

    // a remap that applied has none to show
    let mut j = connected(true);
    let mut log = history();
    log.push(resolve(5, 5, &log[3], "apply"));
    arrives(&mut j, &log, 0);
    let v = ask(&mut j);
    assert_eq!(v["outcomes"][&log[3].id]["state"], "applied");
    assert_eq!(items_of(&v, &log[3].id)[0].get("over"), None);
}

/// "Delete forever" of a change, from the press to the server's answer, is in the device's own copies of the answers:
/// also after a restart, and of another device's.
#[test]
fn held_view_says_where_a_deletion_stands() {
    let mut log = history();
    let split = log[3].id.clone();
    let mut j = connected(true);
    arrives(&mut j, &log, 0);
    let stands = |j: &mut JsonReplica| ask(j)["ops"][&split].get("erase").cloned();
    assert_eq!(stands(&mut j), None);

    let items = [held::Part::Whole, held::Part::Unsettled].map(|part| held::item_id(&split, &part));
    // one answer for each of its items, as the apps write them; the batch it goes out in
    let press = |j: &mut JsonReplica, ids: &[u8]| -> String {
        let ops: Vec<Value> = ids
            .iter()
            .zip(&items)
            .map(|(n, r)| json!({"id": id(*n), "kind": "front.review_resolve", "scope": scope(), "entity_id": null, "payload": {"review_id": r, "resolution": "erase"}}))
            .collect();
        let out = j.create_unit(&json!(ops).to_string(), r#"{"now": 9000, "tz_offset_min": 0}"#).unwrap();
        let out: Value = serde_json::from_str(&out).unwrap();
        let frames = out["frames"].as_array().unwrap().iter();
        let frames = frames.map(|f| serde_json::from_str::<Frame>(f.as_str().unwrap()).unwrap());
        frames.filter_map(|f| if let Frame::Push { batch, .. } = f { Some(batch) } else { None }).next().unwrap()
    };
    let answer = |j: &mut JsonReplica, batch: String, said: &[(u8, Result<i64, &str>)]| {
        let results = said
            .iter()
            .map(|(n, r)| crate::sync::AckResult {
                id: id(*n),
                seq: r.ok(),
                occurred_at: Some(9000),
                received_at: Some(9000),
                account_id: Some(account()),
                device_id: Some("tab".into()),
                error: r.err().map(|code| AckError {
                    code: code.into(),
                    message: format!("{code}!"),
                    retry: false,
                    retry_after_ms: None,
                }),
            })
            .collect();
        j.0.on_frame(Frame::Ack { batch, results }, 0);
    };

    let batch = press(&mut j, &[20, 21]);
    assert_eq!(stands(&mut j), Some(json!({"refused": null})), "not answered");
    let saved = j.0.take_record_changes();
    let mut again = host(Replica::restore("tab", 3, saved.meta, saved.ops, Some(saved.hlc_last)));
    again.0.set_caps(vec![CAP_IDENT3.into()]);
    assert_eq!(stands(&mut again), Some(json!({"refused": null})), "after a restart");

    // refused as a unit: the one refused for its own sake says why, whichever it is
    answer(&mut j, batch, &[(20, Err("forbidden")), (21, Err("unit_refused"))]);
    let why = |code: &str| Some(json!({"refused": {"code": code, "message": format!("{code}!"), "retry": false}}));
    assert_eq!(stands(&mut j), why("forbidden"));
    // asked again: that refusal is over, though Sync issues still has it
    let batch = press(&mut j, &[22, 23]);
    assert_eq!(stands(&mut j), Some(json!({"refused": null})));
    answer(&mut j, batch, &[(22, Err("unit_refused")), (23, Err("already_applied"))]);
    assert_eq!(stands(&mut j), why("already_applied"));
    // answered another way since: that says what the person wants now, and the refusal is over, also were it refused
    let about = |change: &str, n: u8| {
        json!([{"id": id(n), "kind": "front.review_resolve", "scope": scope(), "entity_id": null, "payload": {"review_id": held::item_id(change, &held::Part::Whole), "resolution": "discard"}}]).to_string()
    };
    let now = r#"{"now": 9001, "tz_offset_min": 0}"#;
    j.create_batch(&about(&id(90), 30), now).unwrap();
    assert_eq!(stands(&mut j), why("already_applied"), "of another change");
    let out: Value = serde_json::from_str(&j.create_batch(&about(&split, 31), now).unwrap()).unwrap();
    assert_eq!(stands(&mut j), None);
    let sent = out["frames"].as_array().unwrap().iter().map(|f| serde_json::from_str(f.as_str().unwrap()).unwrap());
    let batch = sent.filter_map(|f| if let Frame::Push { batch, .. } = f { Some(batch) } else { None }).next();
    answer(&mut j, batch.expect("the later answer was sent"), &[(31, Err("forbidden"))]);
    assert_eq!(j.op_status(&id(31)), "refused");
    assert_eq!(stands(&mut j), None);
    // let go of in Sync issues
    for n in (20..24).chain([31]) {
        j.0.dismiss_issue(&id(n));
    }
    assert_eq!(stands(&mut j), None);

    // taken: the evidence that says so is still on its way
    let batch = press(&mut j, &[24]);
    answer(&mut j, batch, &[(24, Ok(5))]);
    assert_eq!(stands(&mut j), Some(json!({"refused": null})));
    // evidence that covers it and still lists the change: it was no deletion, and the change is the person's to answer
    log.push(resolve(5, 5, &log[3], "erase"));
    log[4].id = id(24);
    evidence(&mut j.0, &snapshot("E", &log));
    assert_eq!(ask(&mut j)["outcomes"][&split]["state"], "waiting");
    assert_eq!(stands(&mut j), None);
    // any other answer is no deletion
    let mut j = connected(true);
    let mut log = history();
    log.push(resolve(5, 5, &log[3], "discard"));
    arrives(&mut j, &log, 0);
    assert_eq!(ask(&mut j)["outcomes"][&split]["state"], "trash");
    assert_eq!(stands(&mut j), None);
}

/// What goes in one unit with an answer to a held change belongs to that change, though Body's `front.define` doesn't
/// name it: refused, it is no issue of its own, and put off by a paused server it wakes no closed phone. All else is
/// as it was before held review.
#[test]
fn what_goes_with_an_answer_to_a_held_change_says_so() {
    let log = history();
    let split = log[3].id.clone();
    let op = |n: u8, kind: &str, entity: Option<&str>, payload: Value| json!({"id": id(n), "kind": kind, "scope": scope(), "entity_id": entity, "payload": payload});
    let me = account();
    let item = held::item_id(&split, &held::Part::Lineage);
    let placing = json!([
        op(40, "front.define", Some(&me), json!({"name": "Body"})),
        op(
            41,
            "front.change",
            Some(&me),
            json!({"action": "switch", "entries": entries(&[&id(6)]), "effective_at": 2000, "history_only": true, "replaces": [item]})
        ),
        op(42, "front.review_resolve", None, json!({"review_id": item, "resolution": "replaced", "by": [id(41)]})),
    ]);
    // the same two ops when nothing is placed, an answer to two switches made together, and what else the server puts off
    let poll = json!({"member_ids": [kit()], "by_member_id": kit()});
    let rest = [
        op(50, "front.define", Some(&me), json!({"name": "Body"})),
        op(51, "front.change", Some(&me), json!({"action": "switch", "entries": entries(&[&id(6)])})),
        op(
            52,
            "front.review_resolve",
            None,
            json!({"review_id": format!("{}:{}", id(6), id(7)), "resolution": "keep_a"}),
        ),
        op(53, "poll.nudge", Some(&id(8)), poll),
        op(54, "member.set", Some(&id(9)), json!({"name": "Kb"})),
        op(55, "pref.set", None, json!({"device": "", "key": "theme", "value": "dark"})),
    ];
    let now = r#"{"now": 9000, "tz_offset_min": 0}"#;
    for later in [false, true] {
        let mut j = connected(true);
        arrives(&mut j, &log, 0);
        // Keep within the in-flight window so every op is in these initial pushes.
        let out =
            [j.create_unit(&placing.to_string(), now).unwrap(), j.create_batch(&json!(rest).to_string(), now).unwrap()];
        for o in out {
            let o: Value = serde_json::from_str(&o).unwrap();
            for f in o["frames"].as_array().unwrap() {
                let Frame::Push { batch, ops, .. } = serde_json::from_str(f.as_str().unwrap()).unwrap() else {
                    continue;
                };
                let said = |o: &Op| {
                    let wait = later.then_some(60_000);
                    let error =
                        AckError { code: "no".into(), message: String::new(), retry: later, retry_after_ms: wait };
                    crate::sync::AckResult {
                        error: Some(error),
                        ..crate::sync::AckResult::err(o.id.clone(), "", String::new(), later)
                    }
                };
                j.0.on_frame(Frame::Ack { batch, results: ops.iter().map(said).collect() }, 0);
            }
        }
        // the queue as a restart finds it
        let saved = j.0.take_record_changes();
        let mut again = host(Replica::restore("tab", 3, saved.meta, saved.ops, Some(saved.hlc_last)));
        again.0.set_caps(vec![CAP_IDENT3.into()]);
        for j in [&mut j, &mut again] {
            let listed: Value = serde_json::from_str(&if later { j.held() } else { j.sync_issues() }).unwrap();
            let listed = listed.as_array().unwrap();
            let of = |n: u8| listed.iter().find(|i| i["id"] == id(n)).unwrap_or_else(|| panic!("{n}: {listed:?}"));
            for n in 40..43 {
                let got = if later { of(n)["review"] == true } else { of(n)["held"] == split };
                assert!(got, "{later}: {}", of(n));
            }
            for n in 50..56 {
                let got = if later { of(n)["review"] == false } else { of(n).get("held").is_none() };
                assert!(got, "{later}: {}", of(n));
            }
        }
    }
}

fn resolve(n: u64, seq: i64, target: &Op, resolution: &str) -> Op {
    let payload = json!({"resolution": resolution, "review_id": held::item_id(&target.id, &held::Part::Whole)});
    Op { v: 2, ..acked(n, seq, "front.review_resolve", None, payload) }
}
