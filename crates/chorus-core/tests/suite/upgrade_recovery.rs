//! IDENTITY §11.2, the upgrade recovery: what an older build saved after the server refused it
//! `upgrade_required`, reopened by this one (`fixtures/upgrade_recovery/`; web and Android run the
//! same cases). Once a welcome says every need is met, only those refusals are dropped and their
//! ops sent as they were written; every other refusal stays, and so do all of them otherwise.

use chorus_core::api::JsonReplica;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const NOW: i64 = 1_765_600_000_000;

fn fixture() -> Value {
    serde_json::from_str(include_str!("../../../../fixtures/upgrade_recovery/saved_by_60da0ba6.json")).unwrap()
}

/// What a host keeps: the metadata text, the rows by id, and the clock.
#[derive(Clone)]
struct Saved {
    meta: String,
    rows: BTreeMap<String, Value>,
    hlc: String,
}

impl Saved {
    fn of(fx: &Value) -> Saved {
        let s = &fx["saved"];
        Saved {
            meta: s["meta"].as_str().unwrap().into(),
            rows: s["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| (r["id"].as_str().unwrap().to_string(), r.clone()))
                .collect(),
            hlc: s["hlc"].as_str().unwrap().into(),
        }
    }

    fn open(&self, caps: &Value) -> JsonReplica {
        let rows = Value::Array(self.rows.values().cloned().collect()).to_string();
        let mut r = JsonReplica::restore_records("d1", 10, &self.meta, &rows, &self.hlc).unwrap();
        r.set_caps(&caps.to_string()).unwrap();
        r
    }

    fn take(&mut self, r: &mut JsonReplica) {
        let p: Value = serde_json::from_str(&r.take_record_changes()).unwrap();
        for row in p["ops"].as_array().unwrap() {
            self.rows.insert(row["id"].as_str().unwrap().into(), row.clone());
        }
        for id in p["removed"].as_array().unwrap() {
            self.rows.remove(id.as_str().unwrap());
        }
        if let Some(m) = p["meta_json"].as_str() {
            self.meta = m.into();
        }
        self.hlc = p["hlc_last"].as_str().unwrap().into();
    }

    /// The op a row holds, its meaning and times (what the server stamps is null or absent).
    fn op(&self, id: &str) -> Value {
        let mut o: Value = serde_json::from_str(self.rows[id]["json"].as_str().unwrap()).unwrap();
        o.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        o
    }
}

/// The frames the core wants sent after `welcome`.
fn welcomed(r: &mut JsonReplica, welcome: &Value) -> Vec<String> {
    r.connect(&json!({"wall": NOW}).to_string(), "tok").unwrap();
    serde_json::from_str(&r.on_frame_records(&welcome.to_string(), NOW).unwrap()).unwrap()
}

/// Every op pushed until nothing more is, each batch answered as landed.
fn run(r: &mut JsonReplica, mut frames: Vec<String>) -> Vec<Value> {
    let mut pushed = Vec::new();
    let mut seq = 100;
    while !frames.is_empty() {
        let f: Value = serde_json::from_str(&frames.remove(0)).unwrap();
        if f["t"] != "push" {
            continue;
        }
        let results: Vec<Value> = f["ops"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| {
                pushed.push(o.clone());
                seq += 1;
                json!({"id": o["id"], "seq": seq, "occurred_at": o["device_at"], "received_at": NOW, "error": null})
            })
            .collect();
        let ack = json!({"t": "ack", "batch": f["batch"], "results": results});
        let more: Vec<String> = serde_json::from_str(&r.on_frame_records(&ack.to_string(), NOW).unwrap()).unwrap();
        frames.extend(more);
    }
    pushed
}

fn ids(list: &[Value]) -> Vec<&str> {
    list.iter().map(|o| o["id"].as_str().unwrap()).collect()
}

fn issues(r: &JsonReplica) -> Value {
    let v: Value = serde_json::from_str(&r.sync_issues()).unwrap();
    v.as_array().unwrap().iter().map(|i| i["id"].clone()).collect()
}

#[test]
fn an_older_builds_saved_refusals_are_sent_once_the_needs_are_met() {
    let fx = fixture();
    for case in fx["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let mut saved = Saved::of(&fx);
        let mut r = saved.open(&case["caps"]);
        let before: Vec<Value> = fx["cases"][1]["issues"].as_array().unwrap().to_vec();
        assert_eq!(issues(&r), Value::Array(before), "{name}: all still listed before the welcome");
        let frames = welcomed(&mut r, &case["welcome"]);
        let pushed = run(&mut r, frames);
        assert_eq!(json!(ids(&pushed)), case["pushed"], "{name}");
        assert_eq!(issues(&r), case["issues"], "{name}");
        for o in &pushed {
            let mut o = o.clone();
            o.as_object_mut().unwrap().retain(|_, v| !v.is_null());
            assert_eq!(o, Saved::of(&fx).op(o["id"].as_str().unwrap()), "{name}: sent as it was written");
        }
        // saved and opened again: nothing is sent twice
        saved.take(&mut r);
        let mut again = saved.open(&case["caps"]);
        let frames = welcomed(&mut again, &case["welcome"]);
        assert!(run(&mut again, frames).is_empty(), "{name}: once");
        assert_eq!(issues(&again), case["issues"], "{name}");
    }
}

/// What is sent is what an outbox holding the same ops, never refused, sends: same order, same ops.
#[test]
fn a_recovered_outbox_sends_what_one_never_refused_would() {
    let fx = fixture();
    let met = &fx["cases"][0];
    let saved = Saved::of(&fx);
    let mut never = saved.clone();
    let mut meta: Value = serde_json::from_str(&never.meta).unwrap();
    meta["rejected"].as_object_mut().unwrap().retain(|_, e| e["code"] != "upgrade_required");
    never.meta = meta.to_string();
    let sent = |s: &Saved| {
        let mut r = s.open(&met["caps"]);
        let frames = welcomed(&mut r, &met["welcome"]);
        run(&mut r, frames)
    };
    assert_eq!(sent(&saved), sent(&never));
}

/// The app is closed between the welcome and the answer: what was relisted is saved with it, and the
/// next start sends the same ops, in the same order.
#[test]
fn a_relist_survives_the_app_closing_before_the_answer() {
    let fx = fixture();
    let met = &fx["cases"][0];
    let mut saved = Saved::of(&fx);
    let mut r = saved.open(&met["caps"]);
    assert!(!welcomed(&mut r, &met["welcome"]).is_empty());
    saved.take(&mut r);
    let meta: Value = serde_json::from_str(&saved.meta).unwrap();
    assert_eq!(meta["rejected"].as_object().unwrap().keys().map(|k| json!(k)).collect::<Value>(), met["issues"]);
    let mut again = saved.open(&met["caps"]);
    let frames = welcomed(&mut again, &met["welcome"]);
    assert_eq!(json!(ids(&run(&mut again, frames))), met["pushed"]);
}

/// A refused op whose place in the order was lost is sent in the order it was written, and a refusal
/// of an op that is gone (discarded, its row deleted) brings nothing back.
#[test]
fn the_order_is_the_written_one_and_a_discarded_op_stays_gone() {
    let fx = fixture();
    let met = &fx["cases"][0];
    let mut saved = Saved::of(&fx);
    let mut meta: Value = serde_json::from_str(&saved.meta).unwrap();
    let gone = fx["ids"]["dismissed"].as_str().unwrap();
    let refusal = json!({"code": "upgrade_required", "message": "x", "retry": false});
    meta["rejected"][gone] = refusal;
    let order = meta["local_order"].as_array_mut().unwrap();
    order.reverse();
    order.retain(|id| *id != fx["ids"]["switch"]);
    saved.meta = meta.to_string();
    let mut r = saved.open(&met["caps"]);
    let frames = welcomed(&mut r, &met["welcome"]);
    assert_eq!(json!(ids(&run(&mut r, frames))), met["pushed"]);
    assert_eq!(issues(&r), met["issues"]);
    assert_eq!(r.op_status(gone), "unknown");
}
