//! The held-changes fixtures of both apps (`fixtures/identity/held/`), from core: a case's `core` is an account's log
//! and what the device went through; its `input.view` is all that `heldView` then answers and `input.can_erase` what
//! `canEraseHeld` says yes to; in `sync_issues.json`, `input.issues` is `syncIssues`, and `remaps` what a card reads of
//! `remaps()`. A case that says anything else fails here, so none can be written to fit a screen; what core has no way
//! to is made by hand, and its `by_hand` says why.
//!
//! To change one: write its `core`, run this test, and take the view it prints.

use super::*;
use crate::api::JsonReplica;
use crate::sync::{AckResult, unit_answers};

const NOW: &str = r#"{"now": 5000, "tz_offset_min": 0}"#;

fn read(file: &str) -> Vec<Value> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/identity/held").join(file);
    let data: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    data["cases"].as_array().unwrap().clone()
}

/// The readable ids of one case and the UUIDs core is given for them, in the same order: the first six letters are the
/// UUID's time, so that lists sorted by id read the same.
struct Ids(Vec<(String, String)>);

impl Ids {
    fn new(names: impl IntoIterator<Item = String>) -> Self {
        let mut ids: Vec<(String, String)> = Vec::new();
        for name in names {
            let (mut time, mut rest) = ([0u8; 8], [0u8; 10]);
            for (i, b) in name.bytes().enumerate() {
                *(if i < 6 { &mut time[2 + i] } else { &mut rest[i + 4 - 6] }) = b;
            }
            let id = new_id(u64::from_be_bytes(time), rest);
            if !ids.iter().any(|(n, _)| *n == name) {
                assert!(ids.iter().all(|(_, taken)| *taken != id), "{name}: an id like another");
                ids.push((name, id));
            }
        }
        Self(ids)
    }

    /// Every id of the case: its ops and what they are about, its members and groups, its fresh ids, the switches a
    /// plan moves to Trash, and the account.
    fn of(case: &Value, log: &[Value]) -> Self {
        let text = |v: &Value| v.as_str().map(String::from);
        let mut names = vec!["acct".to_string()];
        for known in ["names", "groups"] {
            names.extend(case["input"][known].as_object().into_iter().flat_map(|m| m.keys().cloned()));
        }
        let trash = log.iter().flat_map(|o| o["payload"]["plan"]["trash"].as_array().into_iter().flatten());
        names.extend(trash.filter_map(text));
        names.extend(case["input"]["op_ids"].as_array().into_iter().flatten().filter_map(text));
        names.extend(case["core"]["others"].as_array().into_iter().flatten().filter_map(text));
        let coming = case["core"]["coming"].as_array().into_iter().flatten();
        let wrote = case["core"]["wrote"].as_array().into_iter().flatten();
        let wrote = wrote.flat_map(|u| u["ops"].as_array().into_iter().flatten());
        let then = case["expect"]["presses"].as_array().into_iter().flatten();
        let then = then.flat_map(|p| p["then"]["log"].as_array().into_iter().flatten());
        names.extend(
            log.iter()
                .chain(coming)
                .chain(wrote)
                .chain(then)
                .flat_map(|o| [text(&o["id"]), text(&o["entity_id"])])
                .flatten(),
        );
        Self::new(names)
    }

    fn swap(&self, v: &Value, real: bool) -> Value {
        let mut out = v.to_string();
        let item = format!("\"{}", held::ITEM_PREFIX);
        for (name, id) in &self.0 {
            let (from, to) = if real { (name, id) } else { (id, name) };
            // a whole string, the account in a scope, or the op in a held item's id
            for (open, close) in [("\"", "\""), ("\"account:", "\""), (&item, "\""), (&item, "#")] {
                out = out.replace(&format!("{open}{from}{close}"), &format!("{open}{to}{close}"));
            }
        }
        serde_json::from_str(&out).unwrap()
    }
}

/// `core.log`, with what `core.repeat` stands for written out (`n` in an op's id is its number).
fn log_of(case: &Value) -> Vec<Value> {
    let mut log = case["core"]["log"].as_array().unwrap().clone();
    if let Some(times) = case["core"]["repeat"]["times"].as_u64() {
        log.extend((1..=times).map(|n| numbered(&case["core"]["repeat"]["op"], n)));
    }
    log
}

fn numbered(v: &Value, n: u64) -> Value {
    serde_json::from_str(&v.to_string().replace("sw-n", &format!("sw-{n}"))).unwrap()
}

/// The op at `seq` of a case's log. Unless it says otherwise: written on another device that had seen all before it, at
/// a second for each seq.
fn op_at(ids: &Ids, seq: i64, o: &Value) -> Op {
    let short = o.as_object().unwrap();
    for key in short.keys() {
        let known = ["id", "kind", "entity_id", "device_id", "at", "seen", "restored", "payload"];
        assert!(known.contains(&key.as_str()), "{key} is no field of a log entry");
    }
    let o = ids.swap(o, true);
    let at = o["at"].as_i64().unwrap_or(seq * 1000);
    let kind = o["kind"].as_str().unwrap();
    let mut v = json!(acked(1, seq, kind, o["entity_id"].as_str(), o["payload"].clone()));
    v["id"] = o["id"].clone();
    v["hlc"] = json!(Hlc::new(seq as u64 * 1000, 0, 1));
    v["account_id"] = json!(ids.swap(&json!("acct"), true));
    v["scope"] = json!(format!("account:{}", v["account_id"].as_str().unwrap()));
    v["v"] = json!(crate::op::event_version(kind, &o["payload"]).unwrap_or(1));
    v["device_id"] = o.get("device_id").cloned().unwrap_or(json!("pc"));
    v["seen_seq"] = json!(o["seen"].as_i64().unwrap_or(seq - 1));
    for key in ["device_at", "occurred_at", "received_at"] {
        v[key] = json!(at);
    }
    let op: Op = serde_json::from_value(v).unwrap();
    assert!(matches!(crate::op::validate(&op), Ok(crate::op::Known::Yes(_))), "{op:?}: {:?}", crate::op::validate(&op));
    op
}

/// The evidence the server sends for `ops`; `core.quarantined`: it can't trust what it kept; `core.pinned`: items with
/// a reason only a later server gives; `core.purged`: ops an operator purged there.
fn sent(core: &Value, ids: &Ids, ops: &[Op], restored: &BTreeSet<String>) -> Snapshot {
    let account = ops[0].account_id.clone().unwrap();
    let mut evidence = held::fold_with_unproven(&account, ops, &Evidence::default(), restored).evidence;
    evidence.judged.clear();
    evidence.before.clear();
    evidence.through_seq = ops.last().and_then(|o| o.seq);
    if core["quarantined"] == true {
        evidence = Evidence { quarantined: true, unproven_ranges: evidence.unproven_ranges, ..Evidence::default() };
    }
    for pin in core["pinned"].as_array().into_iter().flatten() {
        let pin = ids.swap(pin, true);
        let mut pinned = pin.clone();
        let id = pinned.as_object_mut().unwrap().remove("item_id").unwrap();
        evidence.items.insert(id.as_str().unwrap().into(), serde_json::from_value(pinned).unwrap());
    }
    let covered = ops.last().and_then(|o| o.seq).unwrap();
    let purged = core["purged"].as_array().into_iter().flatten();
    let purged = purged.map(|id| ids.swap(id, true).as_str().unwrap().to_string()).collect();
    Snapshot { account_id: account, epoch: "E".into(), covered, evidence, purged, ..Default::default() }
}

struct Case {
    host: JsonReplica,
    ids: Ids,
    log: Vec<Value>,
}

impl Case {
    fn open(case: &Value) -> Self {
        let log = log_of(case);
        let ids = Ids::of(case, &log);
        let mut host = JsonReplica::new("tab", 0);
        let core = &case["core"];
        if core["device"] == "without it" {
            return Self { host, ids, log };
        }
        host.0 = device(true);
        let me = ids.swap(&json!("acct"), true).as_str().unwrap().to_string();
        host.0.on_frame(with_account(welcome("E", false, true), &me), 0);
        let mut c = Self { host, ids, log };
        if core["device"] == "updated since" {
            c.update(core);
            return c;
        }
        if core["device"] != "no evidence yet" {
            c.arrive(core, 0);
        }
        for unit in core["wrote"].as_array().into_iter().flatten() {
            c.write(unit);
        }
        if let Some(coming) = core["coming"].as_array() {
            c.log.extend(coming.iter().cloned());
            let (snap, _) = c.server(core);
            evidence(&mut c.host.0, &snap);
        }
        match core["device"].as_str() {
            None | Some("no evidence yet") => {}
            Some("offline" | "another tab syncs") => c.host.0.disconnect(),
            Some(other) => panic!("no such device: {other}"),
        }
        c
    }

    /// What this device wrote, as one unit; what the server said to it, unless it hasn't: `refused` by op, and
    /// `unit_refused` to the rest of them.
    fn write(&mut self, unit: &Value) {
        let ops = self.ids.swap(&unit["ops"], true);
        let out: Value = serde_json::from_str(&self.host.create_unit(&ops.to_string(), &at(unit)).unwrap()).unwrap();
        let frames = out["frames"].as_array().unwrap().iter();
        let push = frames.map(|f| serde_json::from_str(f.as_str().unwrap()).unwrap());
        let batch = push.filter_map(|f| if let Frame::Push { batch, .. } = f { Some(batch) } else { None }).next();
        let Some(refused) = unit["refused"].as_object() else { return };
        let results = unit["ops"].as_array().unwrap().iter().map(|o| {
            let id = self.ids.swap(&o["id"], true).as_str().unwrap().to_string();
            match refused.get(o["id"].as_str().unwrap()) {
                Some(why) => {
                    AckResult::err(id, why["code"].as_str().unwrap(), why["message"].as_str().unwrap().into(), false)
                }
                None => AckResult::later(id, "", String::new(), 0), // the server never got to it
            }
        });
        let results = unit_answers(results.collect(), &Default::default()).unwrap_err();
        self.host.0.on_frame(Frame::Ack { batch: batch.expect("it is sent"), results }, 0);
    }

    /// `core.wrote` by a Chorus from before held review, `taken` of it by the server; then the update, and all that
    /// still goes is taken.
    fn update(&mut self, core: &Value) {
        let me = self.ids.swap(&json!("acct"), true).as_str().unwrap().to_string();
        self.host.0.disconnect();
        let mut there = Vec::new();
        for batch in core["wrote"].as_array().unwrap() {
            self.host.create_batch(&self.ids.swap(&batch["ops"], true).to_string(), &at(batch)).unwrap();
            let taken = self.ids.swap(&batch["taken"], true);
            there.extend(taken.as_array().into_iter().flatten().map(|id| id.as_str().unwrap().to_string()));
        }
        let stamp = |(n, id): (usize, &String)| {
            let mut o = json!(self.host.0.store.shown(id).unwrap());
            o["seq"] = json!(n + 1);
            for (key, value) in [("account_id", json!(me)), ("device_id", json!("tab"))] {
                o[key] = value;
            }
            (o["occurred_at"], o["received_at"]) = (json!(2000), json!(2000));
            serde_json::from_value::<Op>(o).unwrap()
        };
        let ops: Vec<Op> = there.iter().enumerate().map(stamp).collect();
        // what it wrote was sent, and of the answers only these came before the connection was lost
        self.host.0.on_frame(with_account(welcome("E", false, false), &me), 0);
        if let Some(first) = ops.first() {
            let (scope, to) = (first.scope.clone(), ops.len() as i64);
            self.host.0.on_frame(Frame::Ops { scope, ops, to }, 0);
        }
        self.host.0.disconnect();
        let mut out = self.host.0.on_frame(with_account(welcome("E", false, true), &me), 0);
        let none = Snapshot { account_id: me, ..snapshot("E", &[]) };
        for f in held_wire::to_frames(&none, 512) {
            out.extend(self.host.0.on_frame(f, 0));
        }
        let mut seq = there.len() as i64;
        while let Some(f) = out.pop() {
            let Frame::Push { batch, ops, .. } = f else { continue };
            let taken = |o: &Op| {
                seq += 1;
                serde_json::from_value(json!({"id": o.id, "seq": seq, "occurred_at": 5000, "received_at": 5000,
                    "account_id": none.account_id, "device_id": "tab"}))
                .unwrap()
            };
            let results = ops.iter().map(taken).collect();
            out.extend(self.host.0.on_frame(Frame::Ack { batch, results }, 0));
        }
    }

    /// `syncIssues`, and of each of `remaps()` what a card reads.
    fn issues(&mut self) -> [(&'static str, Value); 2] {
        let me = self.ids.swap(&json!("acct"), true).as_str().unwrap().to_string();
        let issues = serde_json::from_str(&self.host.sync_issues()).unwrap();
        let listed: Value = serde_json::from_str(&self.host.remaps(&me)).unwrap();
        let read = |r: &Value| json!({"id": r["id"], "plan": r["plan"], "unpacked": r["unpacked"]});
        let remaps = listed["remaps"].as_array().unwrap().iter().map(read).collect();
        [("issues", self.ids.swap(&issues, false)), ("remaps", self.ids.swap(&remaps, false))]
    }

    /// What the server has: the log, and its evidence for all of it.
    fn server(&self, core: &Value) -> (Snapshot, Vec<Op>) {
        let ops: Vec<Op> = self.log.iter().zip(1..).map(|(o, seq)| op_at(&self.ids, seq, o)).collect();
        let restored = self.log.iter().zip(&ops).filter(|(o, _)| o["restored"] == true).map(|(_, o)| o.id.clone());
        (sent(core, &self.ids, &ops, &restored.collect()), ops)
    }

    /// The log from `from` on, the evidence for all of it, and the end of the catch-up.
    fn arrive(&mut self, core: &Value, from: usize) {
        let (snap, ops) = self.server(core);
        let (r, scope) = (&mut self.host.0, ops[0].scope.clone());
        evidence(r, &snap);
        let to = snap.covered;
        r.on_frame(Frame::Ops { scope: scope.clone(), ops: ops[from..].to_vec(), to }, 0);
        let digest = crate::sync::Digest::of(ops.iter().map(|o| o.id.as_str()));
        r.on_frame(Frame::Caught { scope, to, digest }, 0);
    }

    /// `heldView`, in the case's ids.
    fn view(&mut self, core: &Value) -> Value {
        let mut v: Value = serde_json::from_str(&self.host.held_answer(r#"{"view":true}"#).unwrap()).unwrap();
        if core["device"] == "another tab syncs" {
            v["checking"] = v["settling"].clone(); // as the web's `SyncClient.heldView`
        }
        self.ids.swap(&v, false)
    }

    fn erasable(&mut self, view: &Value) -> Value {
        let items = view["items"].as_array().unwrap().iter().map(|i| i["item_id"].clone());
        items
            .collect::<Vec<_>>()
            .into_iter()
            .filter(|id| {
                let question = json!({"can_erase": self.ids.swap(id, true)}).to_string();
                self.host.held_answer(&question).unwrap() == "true"
            })
            .collect()
    }
}

/// When a unit was written.
fn at(unit: &Value) -> String {
    json!({"now": unit["at"].as_i64().unwrap_or(2000), "tz_offset_min": 0}).to_string()
}

fn with_account(mut welcome: Frame, me: &str) -> Frame {
    if let Frame::Welcome { account_id, scopes, .. } = &mut welcome {
        *account_id = me.into();
        *scopes = vec![format!("account:{me}")];
    }
    welcome
}

/// `input.view`, with what `input.repeat` stands for written out.
fn view_of(input: &Value) -> Value {
    let mut view = input["view"].clone();
    for n in 1..=input["repeat"]["times"].as_u64().unwrap_or(0) {
        let (item, op) = (numbered(&input["repeat"]["item"], n), numbered(&input["repeat"]["op"], n));
        let id = op["id"].as_str().unwrap().to_string();
        view["items"].as_array_mut().unwrap().push(item);
        view["outcomes"][&id] = json!({"state": "waiting"});
        view["ops"][&id] = op;
    }
    view["items"].as_array_mut().unwrap().sort_by_key(|i| i["item_id"].as_str().unwrap().to_string());
    view
}

#[test]
fn every_view_in_the_held_fixtures_is_what_core_answers() {
    let (mut wrong, mut seen) = (Vec::new(), 0);
    for file in ["ui_cards.json", "place_trash.json", "sync_issues.json"] {
        for case in read(file) {
            let name = format!("{file}: {}", case["name"].as_str().unwrap());
            if case.get("core").is_none() {
                assert!(file == "sync_issues.json" && case["by_hand"].is_string(), "{name}: no log");
                continue;
            }
            seen += 1;
            let mut c = Case::open(&case);
            let got = c.view(&case["core"]);
            if file == "sync_issues.json" {
                let ops = [("held_ops", got["ops"].clone())];
                for (key, got) in c.issues().into_iter().chain(ops) {
                    if got != case["input"][key] {
                        wrong.push(format!("{name}\n{key} {got}"));
                    }
                }
                continue;
            }
            if got != view_of(&case["input"]) {
                wrong.push(format!("{name}\nview {got}"));
            }
            let erasable = c.erasable(&got);
            if erasable != case["input"]["can_erase"] {
                wrong.push(format!("{name}\ncan_erase {erasable}"));
            }
            // what the case says came meanwhile, between a press and its confirmation
            for press in case["expect"]["presses"].as_array().into_iter().flatten().filter(|p| p.get("then").is_some())
            {
                let from = c.log.len();
                c.log.extend(press["then"]["log"].as_array().unwrap().iter().cloned());
                c.arrive(&case["core"], from);
                let got = c.view(&case["core"]);
                let then =
                    json!({"log": press["then"]["log"], "can_erase": c.erasable(&got), "outcomes": got["outcomes"]});
                if then != press["then"] {
                    wrong.push(format!("{name}\nthen {then}"));
                }
            }
        }
    }
    assert!(seen > 40, "the fixtures are found: {seen}");
    assert!(wrong.is_empty(), "core answers otherwise in {} places:\n{}", wrong.len(), wrong.join("\n"));
}

/// What placing a change writes is one unit (D-547), taken by the device it was written on, and folds in the change's
/// place. The server takes such a unit whole or not at all (its `sync/held_placement_e2e.rs`).
#[test]
fn every_placement_in_the_held_fixtures_places_its_change() {
    let mut placed = 0;
    for case in read("place_trash.json").iter().filter(|c| c["do"] == "place") {
        let name = case["name"].as_str().unwrap();
        let Some(ops) = case["expect"]["ops"].as_array() else { continue };
        let mut c = Case::open(case);
        let ops = c.ids.swap(&json!(ops), true).to_string();
        c.host.create_unit(&ops, NOW).unwrap_or_else(|e| panic!("{name}: {e}"));
        let last = case["expect"]["ops"].as_array().unwrap().iter().find(|o| o["payload"]["resolution"] == "replaced");
        let want = json!({"state": "replaced", "by": last.unwrap()["payload"]["by"]});
        let op = case["input"]["op_id"].as_str().unwrap();
        assert_eq!(c.view(&case["core"])["outcomes"][op], want, "{name}");
        placed += 1;
    }
    assert!(placed > 8, "{placed}");
}
