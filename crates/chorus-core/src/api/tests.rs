use super::*;
use crate::replica::Replica;
use crate::sync::{AckError, ClientStore, Digest, Read, Stamp};

#[test]
fn relationship_warnings_review_matrix() {
    use serde_json::json;
    let account = "0190a000-0000-7000-8000-00000000acc1";
    let scope = format!("account:{account}");
    let id = |n| crate::id::new_id(1000, [n; 10]);
    let op =
        |n, kind, payload: Value| json!({"id":id(n), "scope":scope, "kind":kind, "entity_id":id(9), "payload":payload});
    let effect = op(1, "reltype.set", json!({"see":"forward"}));
    let mut input = json!({"now":2000, "snapshot":"a", "enabled":["ident4"], "device":"here",
        "me":{"account":{"id":account},"needs":[],"devices":[{"id":"here","name":"Here"},
        {"id":"old","name":"Phone"},{"id":"other","name":"Phone","caps":[]},
        {"id":"locked","name":"Locked","seal_blocked":true}]}, "ops":[effect]});
    let mut replica = JsonReplica::new("here", 1);
    let warn = |r: &JsonReplica, v: &Value| r.relationship_warnings(&v.to_string());
    let line = r#"["Phone will be read-only until it updates Chorus."]"#;
    assert_eq!(warn(&replica, &input).unwrap(), line);
    input["ops"][0]["scope"] = json!("account:elsewhere");
    assert_eq!(warn(&replica, &input).unwrap_err(), "wrong account");
    let successor = op(
        2,
        "relationship.set",
        json!({"from_member_id":id(5), "to_kind":"member",
        "to_id":id(6), "type_id":id(7), "visibility":{"mode":"private"}}),
    );
    let patch = op(3, "relationship.set", json!({"since_at":1000,"supersedes":id(8)}));
    input["ops"] = json!([successor, patch]);
    assert_eq!(warn(&replica, &input).unwrap(), line);
    let mut history = effect;
    history["hlc"] = json!("000000000001-0000-00000002");
    history["device_at"] = json!(1);
    history["device_id"] = json!("other");
    history["v"] = json!(2);
    replica.absorb(&json!([history]).to_string(), "[]").unwrap();
    input["snapshot"] = json!("b");
    assert_eq!(warn(&replica, &input).unwrap(), "[]");
    history["payload"] = json!({"purged":true});
    let mut restored = JsonReplica::new("here", 1);
    restored.absorb(&json!([history]).to_string(), "[]").unwrap();
    assert_eq!(warn(&restored, &input).unwrap(), line);
    input["me"]["needs"] = json!(["ident4"]);
    assert_eq!(warn(&restored, &input).unwrap(), "[]");
}

/// The flip of a subsystem's switch (IDENTITY §5.6), and a remap that names a maintainer (§4.5).
fn capability_ops() -> (String, Vec<Value>, Vec<Value>) {
    use serde_json::json;
    let account = "0190a000-0000-7000-8000-00000000acc1";
    let id = |n| crate::id::new_id(1000, [n; 10]);
    let row = json!({"id": id(1), "scope": format!("account:{account}"), "kind": "relationship.set",
        "entity_id": crate::identity::legacy_contains_id(account, &id(5)),
        "payload": {"form": "v2", "type_id": crate::identity::contains_type_id(account), "ends": [
            {"role": "from", "kind": "member", "id": id(5)}, {"role": "to", "kind": "group", "id": id(6)}],
            "visibility": {"mode": "private"}, "see": {"forward": true, "back": "inherit"}}});
    let remap = json!({"id": id(2), "scope": format!("account:{account}"), "kind": "remap.create", "entity_id": id(7),
        "payload": {"effective_at": 1, "scope": "partial", "maintainer": id(6), "visibility": {"mode": "private"},
            "entries": [{"id": "e", "from": [id(5)], "to": [], "mode": "ended", "past": "keep"}]}});
    (account.into(), vec![row], vec![remap])
}

fn warned(needs: &[&str], enabled: &[&str], devices: &[(&str, &[&str])], ops: &[Value]) -> Vec<String> {
    use serde_json::json;
    let devices: Vec<Value> = devices
        .iter()
        .enumerate()
        .map(|(i, (n, caps))| json!({"id": format!("d{i}"), "name": n, "caps": caps}))
        .collect();
    let input = json!({"now": 2000, "snapshot": "a", "enabled": enabled, "device": "here", "ops": ops,
        "me": {"account": {"id": capability_ops().0}, "needs": needs, "devices": devices}});
    let out = JsonReplica::new("here", 1).relationship_warnings(&input.to_string()).unwrap();
    serde_json::from_str(&out).unwrap()
}

/// Each capability is asked on its own: whether the server has it, whether the account needs it already, which
/// devices lack it, and whether this change brings it.
#[test]
fn warnings_name_each_missing_capability() {
    let (_, switch, maintainer) = capability_ops();
    let all = ["ident1", "ident4", "ident4m", "ident2"];
    let devices: [(&str, &[&str]); 5] = [
        ("Phone", &[]),
        ("Tablet", &["ident4", "ident4m"]),
        ("Laptop", &["ident1", "ident4m"]),
        ("Desk", &["ident1", "ident4"]),
        ("New", &all),
    ];
    let locked = |n: &str| format!("{n} will be read-only until it updates Chorus.");
    let showing = |n: &str| format!("{n} will be read-only and keep showing these chats until it updates Chorus.");
    let says = |needs: &[&str], enabled: &[&str], ops: &[Value]| warned(needs, enabled, &devices, ops);
    // one line for a device, and the one that says more when it lacks `ident1` too
    assert_eq!(says(&[], &all, &switch), [showing("Phone"), showing("Tablet"), locked("Laptop")]);
    assert_eq!(says(&[], &all, &maintainer), [locked("Phone"), locked("Desk")]);
    let both: Vec<Value> = switch.iter().chain(&maintainer).cloned().collect();
    assert_eq!(says(&[], &all, &both), [showing("Phone"), showing("Tablet"), locked("Laptop"), locked("Desk")]);
    // only what the server has, and only what is new to the account
    assert_eq!(says(&[], &["ident4"], &both), [locked("Phone"), locked("Laptop")], "as the release today says it");
    assert_eq!(says(&[], &["ident1"], &both), [showing("Phone"), showing("Tablet")]);
    assert_eq!(says(&[], &["ident4m"], &both), [locked("Phone"), locked("Desk")]);
    assert_eq!(says(&["ident1", "ident4"], &all, &both), [locked("Phone"), locked("Desk")]);
    // two devices of one name are two devices, and the same line is said once
    let twins: [(&str, &[&str]); 3] = [("Phone", &["ident4"]), ("Phone", &["ident1"]), ("Phone", &[])];
    assert_eq!(warned(&[], &all, &twins, &switch), [showing("Phone"), locked("Phone")]);
    assert!(says(&["ident1", "ident4", "ident4m"], &all, &both).is_empty());
    assert!(says(&[], &["ident2", "ident3", "seal1"], &both).is_empty());
    assert!(warned(&[], &all, &[("New", &all)], &both).is_empty());
}

#[test]
fn an_account_on_ident4_is_still_warned_about_ident1() {
    use serde_json::json;
    let (account, switch, _) = capability_ops();
    let all = ["ident1", "ident4", "ident4m"];
    let line = ["Phone will be read-only and keep showing these chats until it updates Chorus."];
    assert_eq!(warned(&["ident4"], &all, &[("Phone", &["ident4"])], &switch), line);
    // the same when this device's own log says so and the server doesn't yet, and the other way round
    let id = |n| crate::id::new_id(1000, [n; 10]);
    let stored = |kind: &str, v: u8, entity: String, payload: Value| {
        json!([{"id": id(30), "scope": format!("account:{account}"), "kind": kind, "v": v, "entity_id": entity,
            "hlc": "000000000001-0000-00000002", "device_at": 1, "device_id": "other", "payload": payload}])
    };
    let ask = |history: Value| {
        let mut r = JsonReplica::new("here", 1);
        r.absorb(&history.to_string(), "[]").unwrap();
        let input = json!({"now": 2000, "snapshot": "a", "enabled": all, "device": "here", "ops": switch,
            "me": {"account": {"id": account}, "needs": [], "devices": [{"id": "old", "name": "Phone"}]}});
        r.relationship_warnings(&input.to_string()).unwrap()
    };
    let on4 = stored("reltype.set", 2, id(9), json!({"see": "forward"}));
    assert_eq!(ask(on4), json!(line).to_string());
    let on1 =
        stored("pref.set", 1, id(30), json!({"key": "identity.fronting_layers", "device": "", "value": ["front"]}));
    assert_eq!(ask(on1), r#"["Phone will be read-only until it updates Chorus."]"#);
    // a sparse edit of the link's row is read with that row's own history
    let mut sparse = switch[0].clone();
    sparse["id"] = json!(id(31));
    sparse["payload"] = json!({"see": null});
    let mut whole = switch[0].clone();
    for (k, v) in [("v", json!(2)), ("hlc", json!("000000000001-0000-00000002")), ("device_at", json!(1))] {
        whole[k] = v;
    }
    let bare = ["form", "type_id", "ends", "visibility"].map(|k| (k.to_string(), whole["payload"][k].clone()));
    whole["payload"] = Value::Object(bare.into_iter().collect());
    let mut r = JsonReplica::new("here", 1);
    r.absorb(&json!([whole]).to_string(), "[]").unwrap();
    let input = json!({"now": 2000, "snapshot": "a", "enabled": all, "device": "here", "ops": [sparse],
        "me": {"account": {"id": account}, "needs": [], "devices": [{"id": "old", "name": "Phone"}]}});
    assert_eq!(r.relationship_warnings(&input.to_string()).unwrap(), json!(line).to_string());
}

#[test]
#[ignore = "manual timing of open vs repeated edits on a 50k-op account"]
fn relationship_warnings_large_account() {
    use serde_json::json;
    let mut replica = JsonReplica::new("here", 1);
    let account = "0190a000-0000-7000-8000-00000000acc1";
    let scope = format!("account:{account}");
    let mut row = json!({"id":"a","kind":"post.create","scope":scope,"v":1,"device_at":1,
        "hlc":"000000000001-0000-00000002","payload":{}});
    let history: Vec<Op> = (0..50_000)
        .map(|n| {
            row["id"] = json!(crate::id::new_id(n, [0; 10]));
            serde_json::from_value(row.clone()).unwrap()
        })
        .collect();
    replica.0.absorb(history, vec![]);
    let input = json!({"now":100000,"device":"here","snapshot":"sheet","enabled":["ident4"],
        "me":{"account":{"id":account},"needs":[],"devices":[{"id":"old","name":"Phone"}]},
        "ops":[{"id":crate::id::new_id(100000,[1;10]), "scope":scope, "kind":"reltype.set",
        "entity_id":crate::id::new_id(100000,[2;10]),"payload":{"see":"forward"}}]})
    .to_string();
    let start = std::time::Instant::now();
    let first = replica.relationship_warnings(&input).unwrap();
    assert!(first.contains("Phone"));
    let open = start.elapsed();
    let edits = std::time::Instant::now();
    for _ in 0..100 {
        assert_eq!(replica.relationship_warnings(&input).unwrap(), first);
    }
    eprintln!("50k open {open:?}, 100 warm edits {:?}", edits.elapsed());
}

const OPS_SCOPE: &str = "space:0193a123-4567-7000-8000-000000000003";
const UNSIGNED_WIRE_OP: &str = r#"{
    "id":"plain-op","kind":"future.client_record","scope":"space:0193a123-4567-7000-8000-000000000003",
    "v":9,"\u0076":1,"hlc":"0000000003e8-0000-00000001","device_at":1000,"seq":11,
    "payload":{"v":1,"v":2,"wide":9007199254740993,"widened":18446744073709551616,
               "tiny":1e-340,"zero":-0.0,"server_auth":null,"private":{"$serde_json::private::RawValue":"[7]"}}
}"#;

fn authored_ops_fixture() -> (Value, String) {
    let fixtures: Vec<Value> =
        serde_json::from_str(include_str!("../../../../fixtures/server_auth/bytes/v1.json")).unwrap();
    let fixture = fixtures.into_iter().next().unwrap();
    let body = fixture["op_json"].as_str().unwrap().strip_suffix('}').unwrap();
    let record = format!(r#"{body},"server_\u0061uth":{}}}"#, fixture["server_auth"]);
    (fixture, record)
}

#[test]
fn legacy_journal_imports_only_this_devices_unstamped_writes() {
    // node 10's own unsent write; another device's (node 11); a server copy with a seq (another
    // account's message); a demoted copy (stamps, no seq); a receipt claim; a record row; junk
    let own = r#"{"id":"own","kind":"message.send","scope":"space:s","hlc":"0000000003e8-0000-0000000a","device_at":1000,"payload":{"text":"hi"}}"#;
    let other = own.replace(r#""id":"own""#, r#""id":"other""#).replace("0000000a", "0000000b");
    let server = own.replace(r#""id":"own""#, r#""id":"srv""#).replace(
        r#""payload""#,
        r#""seq":4,"account_id":"acct-b","device_id":"dev-b","occurred_at":1,"received_at":1,"payload""#,
    );
    let demoted = own
        .replace(r#""id":"own""#, r#""id":"demoted""#)
        .replace(r#""payload""#, r#""account_id":"acct-b","received_at":1,"payload""#);
    let claims =
        own.replace(r#""id":"own""#, r#""id":"claims""#).replace(r#""payload""#, r#""server_auth":{"v":1},"payload""#);
    let wrapped = r#"{"id":"own","record_format":1,"json":"{}"}"#;
    let input = format!(r#"[{own},{other},{server},{demoted},{claims},{wrapped},7,{{"id":""}}]"#);
    assert_eq!(legacy_journal_own(10, &input).unwrap(), "[0]");
    assert_eq!(legacy_journal_own(11, &input).unwrap(), "[1]");
    assert!(legacy_journal_own(10, "{not json").is_err());
}

fn ops_frame(rows: &str) -> String {
    format!(r#"{{"\u0074":"o\u0070s","\u006fps":[{rows}],"scope":"{OPS_SCOPE}","\u0074o":16}}"#)
}

fn assert_ops_rejected_without_mutation(input: &str) -> String {
    let mut replica = JsonReplica::new("dev", 1);
    let saved = UNSIGNED_WIRE_OP.replace("plain-op", "already-saved");
    let initial = Frame::Ops { scope: OPS_SCOPE.into(), ops: vec![decode_unsigned_wire_op(&saved).unwrap()], to: 11 };
    replica.0.on_frame(initial, 1000);
    replica.take_changes();

    let cursors = replica.0.store.cursors.clone();
    let clock = replica.0.clock.last;
    let now = replica.0.engine.now;
    let rows = js(&replica.0.store.ops);
    let error = replica.on_frame(input, 10_000).unwrap_err();
    assert_eq!(replica.0.store.cursors, cursors);
    assert_eq!(replica.0.clock.last, clock);
    assert_eq!(replica.0.engine.now, now);
    assert_eq!(js(&replica.0.store.ops), rows);
    let changes = replica.0.take_changes();
    assert!(changes.meta.is_none() && changes.ops.is_empty() && changes.removed.is_empty());
    error
}

#[test]
fn raw_ops_mixed_page_preserves_wire_values_and_strict_canonical_bytes() {
    let (fixture, signed_row) = authored_ops_fixture();
    let input = ops_frame(&format!("{UNSIGNED_WIRE_OP},{signed_row}"));
    let page = decode_raw_ops_page(&input).unwrap().unwrap();
    assert_eq!(page.scope, OPS_SCOPE);
    assert_eq!(page.to, 16);
    let [Record::Unsigned(unsigned), Record::WithEvidence(signed)] = page.records.as_slice() else {
        panic!("expected one unsigned and one receipt-bearing record");
    };
    let legacy: Frame = parse("frame", &ops_frame(UNSIGNED_WIRE_OP)).unwrap();
    let Frame::Ops { ops, .. } = legacy else { panic!("expected Ops") };
    assert_eq!(js(unsigned), js(&ops[0]));

    assert_authored_record(signed, &fixture);
    assert_eq!(assert_ops_rejected_without_mutation(&input), "server-authenticated Ops require a record-aware replica");
}

fn assert_authored_record(signed: &server_auth::RecordWithEvidence, fixture: &Value) {
    let evidence = signed.evidence();
    let bytes = server_auth::canonical_bytes(
        signed.op(),
        fixture["instance_id"].as_str().unwrap(),
        evidence.suite,
        evidence.purpose,
        evidence.key_id(),
    )
    .unwrap();
    let hex = fixture["canonical_hex"].as_str().unwrap();
    let expected: Vec<_> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
    assert_eq!(bytes, expected);
    assert_eq!(serde_json::to_value(evidence).unwrap(), fixture["server_auth"]);
}

#[test]
fn raw_ops_retention_keeps_canonical_bytes_after_demotion() {
    let (fixture, signed_row) = authored_ops_fixture();
    let filtered = UNSIGNED_WIRE_OP
        .replace("plain-op", "filtered-op")
        .replace("future.client_record", "message.send")
        .replace("0000000003e8-0000-00000001", "000000011170-0005-00000001");
    let input = ops_frame(&format!("{UNSIGNED_WIRE_OP},{signed_row},{filtered}"));
    let mut replica = Replica::new("dev", 1);
    replica.set_window(Some(2000));
    let RawOpsPage { scope, records, to } = decode_raw_ops_page(&input).unwrap().unwrap();
    let unsigned = records[0].op().clone();
    let signed = records[1].op().clone();
    let mut expected_clock = HlcClock::new(1);
    for row in &records {
        expected_clock.observe(row.hlc, 10_000);
    }
    assert!(replica.on_records(&scope, records, to, 10_000).is_empty());
    let changes = replica.take_record_changes();
    assert_eq!(changes.hlc_last, expected_clock.last);
    assert_eq!(changes.meta.unwrap().cursor(&scope), to);
    assert_eq!(changes.ops.len(), 2, "the old message is observed but not held");
    let Record::WithEvidence(received) = &changes.ops[0] else { panic!("expected receipt") };
    assert_authored_record(received, &fixture);
    assert_eq!(replica.store.shown(&signed.id), Some(&signed));
    assert_eq!(replica.store.digest(&scope), Digest::of([unsigned.id.as_str(), signed.id.as_str()]));

    let out = replica.on_frame(
        Frame::Welcome {
            server_time: 10_001,
            epoch: "restored".into(),
            account_id: "device-account".into(),
            offset_ms: 0,
            scopes: vec![scope.clone()],
            max_seq: Default::default(),
            reconcile: true,
            core_min: String::new(),
            read_only: None,
            enabled_caps: Vec::new(),
            access: Default::default(),
        },
        10_001,
    );
    let [Frame::Push { ops, restore: true, .. }, Frame::Pull { after: 0, .. }] = out.as_slice() else {
        panic!("expected the legacy restore batch and pull");
    };
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0].id, unsigned.id);
    let pending: Vec<_> = replica.store.pending_records(true).collect();
    assert_eq!(pending.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), [unsigned.id.as_str(), signed.id.as_str()]);
    assert!(pending.iter().all(|r| r.seq.is_none()));
    for read in [Read::Content, Read::Issue, Read::Status] {
        assert!(replica.store.readable(&signed.id, read).is_none());
    }

    // A legacy stamp, even if it names a retained record, cannot settle its restore copy.
    let stamp = Stamp {
        seq: 5,
        occurred_at: 10,
        received_at: 11,
        account_id: "device-account".into(),
        device_id: "dev".into(),
    };
    replica.store.ack(&signed.id, &stamp);
    replica.store.reject(
        &signed.id,
        AckError { code: "forbidden".into(), message: String::new(), retry: false, retry_after_ms: None },
    );
    assert!(!replica.store.rejected.contains_key(&signed.id));
    replica.store.ack(&unsigned.id, &stamp);
    let mut unsigned_stamped = unsigned;
    stamp.apply(&mut unsigned_stamped);
    let saved = replica.take_record_changes();
    let [saved_signed, Record::Unsigned(saved_unsigned)] = saved.ops.as_slice() else {
        panic!("expected the two dirty records");
    };
    assert_eq!(saved_unsigned, &unsigned_stamped);
    assert_eq!(saved.meta.unwrap().restoring.iter().collect::<Vec<_>>(), [signed.id.as_str()]);
    let json = js(saved_signed);
    let Record::WithEvidence(reopened) = server_auth::parse_record(&json, decode_unsigned_wire_op).unwrap() else {
        panic!("expected retained receipt");
    };
    let mut demoted = signed;
    demoted.seq = None;
    assert_eq!(reopened.op(), &demoted);
    assert_authored_record(&reopened, &fixture);
    assert!(replica.take_record_changes().ops.is_empty());
}

#[test]
fn raw_ops_retention_dirties_receipt_refresh_and_replaces_the_whole_row() {
    let (fixture, signed_row) = authored_ops_fixture();
    let page = ops_frame(&signed_row);
    let mut replica = Replica::new("dev", 1);
    let RawOpsPage { scope, records, to } = decode_raw_ops_page(&page).unwrap().unwrap();
    let op = records[0].op().clone();
    replica.on_records(&scope, records, to, 1000);
    replica.take_record_changes();

    let signature = fixture["server_auth"]["signature"].as_str().unwrap();
    let replacement = format!("B{}", &signature[1..]);
    let refresh = page.replace(signature, &replacement);
    let RawOpsPage { records, .. } = decode_raw_ops_page(&refresh).unwrap().unwrap();
    replica.on_records(&scope, records, to, 1001);
    let changes = replica.take_record_changes();
    assert!(changes.meta.is_none(), "the cursor stayed put");
    let [Record::WithEvidence(updated)] = changes.ops.as_slice() else { panic!("expected a dirty record") };
    assert_eq!(updated.op(), &op);
    assert_eq!(updated.evidence().signature(), replacement);

    replica.absorb(vec![op.clone()], Vec::new());
    assert!(matches!(replica.store.ops[&op.id], Record::WithEvidence(_)));
    let mut canonical = op;
    canonical.payload = serde_json::json!({"purged": true});
    replica.on_frame(Frame::Ops { scope, ops: vec![canonical.clone()], to }, 1002);
    assert_eq!(replica.take_changes().ops, vec![canonical]);
}

/// D-488 phase 2C: after a reconcile, the record-aware replica sends the retained receipt with
/// its body. The push freezes both records into the batch it keeps in flight, and its wire
/// text carries each record as Rust wrote it, so the strict reader gets back the authored
/// canonical bytes and receipt. The unsigned row is written byte for byte as the legacy push
/// writes it, and a receipt refresh that lands while the batch is out does not change it.
#[test]
fn raw_ops_record_egress_sends_retained_receipts_frozen_and_lossless() {
    use crate::sync::Outgoing;
    let (fixture, signed_row) = authored_ops_fixture();
    let page = ops_frame(&format!("{UNSIGNED_WIRE_OP},{signed_row}"));
    let RawOpsPage { scope, records, to } = decode_raw_ops_page(&page).unwrap().unwrap();
    let mut replica = Replica::new("dev", 1);
    let mut twin = Replica::new("dev", 1);
    assert!(replica.on_records(&scope, records.clone(), to, 10_000).is_empty());
    assert!(twin.on_records(&scope, records, to, 10_000).is_empty());

    let out = replica.on_frame_records(reconcile_welcome(&scope), 10_001);
    let [Outgoing::Push(push), Outgoing::Frame(Frame::Pull { after: 0, .. })] = out.as_slice() else {
        panic!("expected the record restore batch and the pull: {out:?}");
    };
    assert!(push.restore);
    let [Record::Unsigned(unsigned), Record::WithEvidence(signed)] = &*push.records else {
        panic!("expected both restore copies, the receipt kept");
    };
    assert_eq!((unsigned.seq, signed.op().seq), (None, None));
    assert_eq!(replica.engine.in_flight_records(&push.batch), Some(&*push.records));
    let rows: Vec<String> = push.records.iter().map(js).collect();
    let wire = out[0].to_wire();
    assert_eq!(wire, format!(r#"{{"t":"push","batch":"{}","ops":[{}],"restore":true}}"#, push.batch, rows.join(",")));
    let Record::WithEvidence(sent) = server_auth::parse_record(&rows[1], decode_unsigned_wire_op).unwrap() else {
        panic!("expected the receipt on the wire");
    };
    assert_eq!(sent.op(), signed.op());
    assert_authored_record(&sent, &fixture);

    // the legacy replica sends only the unsigned copy, in the same bytes
    let legacy = twin.on_frame(reconcile_welcome(&scope), 10_001);
    assert_eq!(
        js(&legacy[0]),
        format!(r#"{{"t":"push","batch":"{}","ops":[{}],"restore":true}}"#, push.batch, rows[0])
    );
    assert_eq!(js(&legacy[1]), out[1].to_wire());

    // a refreshed receipt delivered while the batch is out replaces the stored row only
    let signature = fixture["server_auth"]["signature"].as_str().unwrap();
    let refresh = page.replace(signature, &format!("B{}", &signature[1..]));
    let RawOpsPage { records, .. } = decode_raw_ops_page(&refresh).unwrap().unwrap();
    replica.on_records(&scope, records, to, 10_002);
    let Some(Record::WithEvidence(stored)) = replica.store.ops.get(&signed.op().id) else {
        panic!("expected the delivered record")
    };
    assert_ne!(stored.evidence(), signed.evidence());
    let [_, Record::WithEvidence(in_flight)] = replica.engine.in_flight_records(&push.batch).unwrap() else {
        panic!("expected the frozen batch");
    };
    assert_eq!(in_flight, signed);
}

/// D-488 phase 2C item 3 over the real record: the restore batch's stamp-only ack (with
/// somebody else's stamps) gives the receipt-bearing copy only its new `seq`; it stops being
/// sent, stays hidden as another account's copy, and its strict reread after a restart keeps
/// the authored canonical bytes, the receipt and the awaiting marker. The canonical page
/// settles it after the restart.
#[test]
fn raw_ops_record_ack_awaits_the_canonical_record_across_a_restart() {
    use crate::sync::{AckResult, Outgoing};
    let (fixture, signed_row) = authored_ops_fixture();
    let page = ops_frame(&format!("{UNSIGNED_WIRE_OP},{signed_row}"));
    let RawOpsPage { scope, records, to } = decode_raw_ops_page(&page).unwrap().unwrap();
    let signed = records[1].op().clone();
    let mut replica = Replica::new("dev", 1);
    replica.on_records(&scope, records, to, 10_000);
    let out = replica.on_frame_records(reconcile_welcome(&scope), 10_001);
    let Outgoing::Push(push) = &out[0] else { panic!("expected the record restore batch: {out:?}") };
    let results = push
        .records
        .iter()
        .enumerate()
        .map(|(i, r)| AckResult {
            id: r.id.clone(),
            seq: Some(100 + i as i64),
            occurred_at: Some(1),
            received_at: Some(2),
            account_id: Some("someone".into()),
            device_id: Some("else".into()),
            error: None,
        })
        .collect();
    let out = replica.on_frame_records(Frame::Ack { batch: push.batch.clone(), results }, 10_002);
    assert!(!out.iter().any(|o| matches!(o, Outgoing::Push(_))), "the copy is not sent again: {out:?}");
    assert!(replica.store.is_awaiting(&signed.id));
    for read in [Read::Content, Read::Issue, Read::Status] {
        assert!(replica.store.readable(&signed.id, read).is_none());
    }

    let saved = replica.take_record_changes();
    let (meta, rows) = reread_saved(&saved);
    assert!(meta.awaiting_canonical.contains(&signed.id));
    let Some(Record::WithEvidence(stored)) = rows.iter().find(|r| r.id == signed.id) else {
        panic!("expected the receipt-bearing row");
    };
    assert_authored_record(stored, &fixture);
    let mut expected = signed.clone();
    expected.seq = Some(101);
    assert_eq!(stored.op(), &expected, "only the epoch-local seq changed");

    // a snapshot of the screen is shown before any op is read, by what the saved metadata says; one that can't be
    // read shows nothing, and none at all is that of a new device
    let (kept, key) = (serde_json::to_string(&meta).unwrap(), replica.shown_key());
    let new = crate::sync::MemStore::default().shown_key();
    assert!(!key.is_empty() && key != new);
    for (json, key, shows) in [
        (kept.as_str(), key.as_str(), true),
        (&format!(" {kept}\n"), &key, true),
        (&kept, &new, false),
        (&kept, "", false),
        ("", &new, true),
        (" \n", &new, true),
        ("{}", &new, serde_json::from_str::<crate::sync::MemStore>("{}").is_ok()),
        (&kept[..kept.len() - 1], &key, false),
        (&format!("{kept}x"), &key, false),
        ("null", &new, false),
        // metadata is always an object: a struct written as an array is refused (`tagged::Input`)
        ("[]", &new, false),
        ("7", &new, false),
        ("not json", &new, false),
        (r#"{"cursors": 7}"#, &new, false),
        (r#"{"dropped": {"a": 1}}"#, &new, false),
        (r#"{"cursors": null}"#, &new, false),
    ] {
        assert_eq!(snapshot_shows(json, key), shows, "{} under {key}", &json[..json.len().min(40)]);
    }

    let mut reopened = Replica::restore("dev", 1, Some(meta), rows, Some(saved.hlc_last));
    assert!(reopened.store.is_awaiting(&signed.id));
    assert!(reopened.store.readable(&signed.id, Read::Status).is_none());
    assert_eq!((reopened.pending_count(), reopened.shown_key()), (0, replica.shown_key()));
    let RawOpsPage { records, .. } = decode_raw_ops_page(&page).unwrap().unwrap();
    reopened.on_records(&scope, records, to, 10_003);
    assert!(!reopened.store.is_awaiting(&signed.id));
    assert_eq!(reopened.store.shown(&signed.id), Some(&signed));
    let settled = reopened.take_record_changes();
    assert!(settled.meta.unwrap().awaiting_canonical.is_empty());
}

// ── D-488 phase 2C item 5: the record-aware facade ─────────────────────────────────────────

/// The record-aware packet as a host reads it.
fn record_packet(replica: &mut JsonReplica) -> Value {
    let packet: Value = serde_json::from_str(&replica.take_record_changes()).unwrap();
    assert_eq!(packet["v"], 2);
    packet
}

/// The wire strings of a record-aware frame list.
fn wires(out: &str) -> Vec<String> {
    serde_json::from_str(out).unwrap()
}

fn mixed_page() -> (Value, String, Op, Op) {
    let (fixture, signed_row) = authored_ops_fixture();
    let page = ops_frame(&format!("{UNSIGNED_WIRE_OP},{signed_row}"));
    let RawOpsPage { records, .. } = decode_raw_ops_page(&page).unwrap().unwrap();
    (fixture, page.clone(), records[0].op().clone(), records[1].op().clone())
}

fn assert_same_records(a: &JsonReplica, b: &JsonReplica) {
    use crate::server_auth::CopyChange;
    assert_eq!(a.0.store.ops.keys().collect::<Vec<_>>(), b.0.store.ops.keys().collect::<Vec<_>>());
    for (id, record) in &a.0.store.ops {
        assert_eq!(record.change_to(&b.0.store.ops[id]), CopyChange::Same, "{id}");
    }
}

fn send_json(n: u8) -> String {
    js(&serde_json::json!({
        "kind": "message.send", "scope": OPS_SCOPE, "entity_id": crate::id::new_id(1, [n; 10]),
        "payload": {"channel_id": crate::id::new_id(1, [2; 10]), "text": "hi", "authors": []}
    }))
}

const DEVICE_NOW: &str = r#"{"now":20000}"#;

#[test]
fn record_facade_saves_opaque_rows_and_reopens_them_from_either_host_form() {
    let (fixture, page, _, signed) = mixed_page();
    let mut replica = JsonReplica::new("dev", 1);
    assert!(wires(&replica.on_frame_records(&page, 10_000).unwrap()).is_empty());
    let packet = record_packet(&mut replica);
    let rows = packet["ops"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row.as_object().unwrap().len(), 3, "{row}");
        assert_eq!(row["record_format"], 1);
    }
    let json = rows.iter().find(|r| r["id"] == signed.id.as_str()).unwrap()["json"].as_str().unwrap();
    let Record::WithEvidence(saved) = server_auth::parse_record(json, serde_json::from_str).unwrap() else {
        panic!("expected the receipt in the saved text");
    };
    assert_eq!(saved.op(), &signed);
    assert_authored_record(&saved, &fixture);
    assert_eq!((&packet["removed"], &packet["local_ids"]), (&serde_json::json!([]), &serde_json::json!([])));
    let meta_json = packet["meta_json"].as_str().unwrap();
    assert_eq!(serde_json::from_str::<crate::sync::MemStore>(meta_json).unwrap().cursor(OPS_SCOPE), 16);
    let hlc = packet["hlc_last"].as_str().unwrap();

    // the web stores the packet rows as they are; Android stores each record's own text
    let web = js(&packet["ops"]);
    let texts: Vec<&str> = rows.iter().map(|r| r["json"].as_str().unwrap()).collect();
    let android = format!("[{}]", texts.join(","));
    for saved_rows in [&web, &android] {
        let reopened = JsonReplica::restore_records("dev", 1, meta_json, saved_rows, hlc).unwrap();
        assert_same_records(&reopened, &replica);
        assert_eq!(reopened.0.store.cursors, replica.0.store.cursors);
        let mut sliced = JsonReplica::begin("dev", 1, meta_json, hlc).unwrap();
        for row in rows {
            sliced.add_records(&format!("[{}]", js(row))).unwrap();
        }
        sliced.adopt("").unwrap();
        assert_same_records(&sliced, &replica);
        // the legacy reader refuses both forms instead of dropping the receipt
        assert!(JsonReplica::restore("dev", 1, meta_json, saved_rows, hlc).is_err());
        assert!(JsonReplica::begin("dev", 1, meta_json, hlc).unwrap().add_ops(saved_rows).is_err());
    }
    // an escaped format key is still a wrapper
    let escaped = web.replace("record_format", r"record_\u0066ormat");
    assert_same_records(&JsonReplica::restore_records("dev", 1, meta_json, &escaped, hlc).unwrap(), &replica);
}

#[test]
fn saved_rows_that_are_not_an_array_are_an_error_not_zero_rows() {
    // r16 low: the record reader's probe read any non-array as no rows
    for rows in
        [r#"{"id":"a","record_format":1,"json":"{}"}"#, r#"{"server_auth":{}}"#, r#"{"id":"a"}"#, r#""record_format""#]
    {
        assert!(JsonReplica::restore_records("dev", 1, "", rows, "").is_err(), "{rows}");
        assert!(JsonReplica::begin("dev", 1, "", "").unwrap().add_records(rows).is_err(), "{rows}");
    }
    assert!(JsonReplica::restore_records("dev", 1, "", " [] ", "").is_ok());
    assert!(JsonReplica::restore_records("dev", 1, "", "", "").is_ok());
}

#[test]
fn an_envelope_read_two_ways_is_refused_before_any_host_routes_it() {
    // r16 finding 3: hosts route by frame_kind, and the core reads the envelope the same way
    assert_eq!(frame_kind(r#"{"t":"caught","scope":"s","to":1}"#).unwrap(), "caught");
    assert_eq!(frame_kind(r#" {"t":"typing","x":{"t":1,"t":2}}"#).unwrap(), "typing");
    for bad in [
        r#"{"t":"ops","t":"typing"}"#,
        r#"{"t":"typing","t":"ops"}"#,
        r#"{"t":"read","ops":[],"ops":[]}"#,
        r#"[{"t":"ops"}]"#,
        r#"{"scope":"s"}"#,
        r#"{"t":1}"#,
        r#"{"t":"pong""#,
        "",
        "nope",
    ] {
        assert!(frame_kind(bad).is_err(), "{bad}");
    }
    // an Ops page behind a second selector: refused, and the caught after it on that socket too,
    // so the cursor never passes the page
    let ambiguous = format!(r#"{{"t":"typing","t":"ops","ops":[{UNSIGNED_WIRE_OP}],"scope":"{OPS_SCOPE}","to":16}}"#);
    let caught = js(&Frame::Caught { scope: OPS_SCOPE.into(), to: 16, digest: Digest::of(["plain-op"]) });
    let mut replica = JsonReplica::new("dev", 1);
    assert!(replica.on_frame_records(&ambiguous, 10_000).unwrap_err().contains("twice"));
    assert!(replica.on_frame_records(&caught, 10_001).is_err());
    assert_eq!(replica.0.store.cursor(OPS_SCOPE), 0);
    assert!(replica.0.store.ops.is_empty());
    // the same page, read one way, applies
    let mut replica = JsonReplica::new("dev", 1);
    replica.on_frame_records(&ops_frame(UNSIGNED_WIRE_OP), 10_000).unwrap();
    assert_eq!(replica.0.store.cursor(OPS_SCOPE), 16);
}

#[test]
fn a_delivered_page_refuses_a_row_without_its_seq_or_of_another_scope() {
    // r16 finding 4: on either decoding path, a row the server never confirmed (no seq, or one
    // the page does not cover) or of another scope stops the stream before anything is applied
    let (_, signed_row) = authored_ops_fixture();
    let no_seq = UNSIGNED_WIRE_OP.replace(r#""seq":11,"#, "");
    let past_to = UNSIGNED_WIRE_OP.replace(r#""seq":11"#, r#""seq":17"#);
    let zero = UNSIGNED_WIRE_OP.replace(r#""seq":11"#, r#""seq":0"#);
    let elsewhere = UNSIGNED_WIRE_OP.replace(OPS_SCOPE, "space:0193a123-4567-7000-8000-0000000000ff");
    for bad in [&no_seq, &past_to, &zero, &elsewhere] {
        assert_ne!(bad, UNSIGNED_WIRE_OP);
        for page in [ops_frame(bad), ops_frame(&format!("{bad},{signed_row}"))] {
            let mut replica = JsonReplica::new("dev", 1);
            let error = replica.on_frame_records(&page, 10_000).unwrap_err();
            assert!(error.contains("bad Ops page"), "{error}");
            assert!(replica.0.store.ops.is_empty());
            assert_eq!(replica.0.store.cursor(OPS_SCOPE), 0);
            assert_eq!(replica.0.clock.last, Hlc { pt: 0, c: 0, node: 1 });
        }
        let error = assert_ops_rejected_without_mutation(&ops_frame(bad));
        assert!(error.contains("bad Ops page"), "{error}");
    }

    // a copy of this device's pending write without its seq does not settle it
    let mut replica = JsonReplica::new("dev", 1);
    let made: Value =
        serde_json::from_str(&replica.create_records(&send_json(5), DEVICE_NOW, &[5; 10]).unwrap()).unwrap();
    let mut echo: Op = serde_json::from_value(made["op"].clone()).unwrap();
    echo.account_id = Some("acct".into());
    let page = js(&Frame::Ops { scope: OPS_SCOPE.into(), ops: vec![echo.clone()], to: 9 });
    assert!(replica.on_frame_records(&page, 20_001).is_err());
    assert!(replica.0.store.local_order.contains(&echo.id));
    assert_eq!(replica.0.store.ops.get(&echo.id).unwrap().op().account_id, None);
    assert_eq!(replica.0.store.cursor(OPS_SCOPE), 0);
}

#[test]
fn record_facade_opens_old_saved_rows_beside_new_ones() {
    // what a legacy host saved: plain op objects and the metadata object
    let mut old = JsonReplica::new("dev", 1);
    old.on_frame(&ops_frame(UNSIGNED_WIRE_OP), 10_000).unwrap();
    let legacy: Value = serde_json::from_str(&old.take_changes()).unwrap();
    let (rows, meta, hlc) = (js(&legacy["ops"]), js(&legacy["meta"]), legacy["hlc_last"].as_str().unwrap());
    let before = JsonReplica::restore("dev", 1, &meta, &rows, hlc).unwrap();
    let after = JsonReplica::restore_records("dev", 1, &meta, &rows, hlc).unwrap();
    assert_same_records(&after, &before);
    assert_eq!(after.0.store.cursors, before.0.store.cursors);

    // a store part way through: an old object beside a new row
    let (_, page, unsigned, signed) = mixed_page();
    let mut replica = JsonReplica::new("dev", 1);
    replica.on_frame_records(&page, 10_000).unwrap();
    let packet = record_packet(&mut replica);
    let new_row = packet["ops"].as_array().unwrap().iter().find(|r| r["id"] == signed.id.as_str()).unwrap();
    let old_row = legacy["ops"].as_array().unwrap().iter().find(|r| r["id"] == unsigned.id.as_str()).unwrap();
    let mixed = format!("[{},{}]", js(old_row), js(new_row));
    let reopened = JsonReplica::restore_records("dev", 1, packet["meta_json"].as_str().unwrap(), &mixed, hlc).unwrap();
    assert_same_records(&reopened, &replica);
}

#[test]
fn saved_rows_refuse_a_wrong_id_an_unknown_format_or_a_stray_key() {
    let (_, page, _, signed) = mixed_page();
    let mut replica = JsonReplica::new("dev", 1);
    replica.on_frame_records(&page, 10_000).unwrap();
    let packet = record_packet(&mut replica);
    let row = packet["ops"].as_array().unwrap().iter().find(|r| r["id"] == signed.id.as_str()).unwrap().clone();
    let with = |change: &dyn Fn(&mut Value)| {
        let mut r = row.clone();
        change(&mut r);
        format!("[{}]", js(&r))
    };
    let duplicate = |r: &mut Value| {
        let text = r["json"].as_str().unwrap().replacen(r#""kind""#, r#""kind":"x","kind""#, 1);
        r["json"] = text.into();
    };
    for (rows, expected) in [
        (with(&|r| r["id"] = "other".into()), "holds the record of"),
        (with(&|r| r["record_format"] = 2.into()), "unsupported saved row format 2"),
        (with(&|r| r["extra"] = true.into()), "unknown field"),
        (with(&|r| r["json"] = "{}".into()), "missing field"),
        (with(&duplicate), "duplicate key"),
        (format!("[{},{{}}]", js(&row)), "missing field"),
    ] {
        let error = JsonReplica::restore_records("dev", 1, "", &rows, "").err().unwrap();
        assert!(error.contains(expected), "{error}");
        let mut sliced = JsonReplica::begin("dev", 1, "", "").unwrap();
        assert!(sliced.add_records(&rows).is_err());
        assert!(sliced.0.store.ops.is_empty(), "nothing of a refused slice is held");
    }
}

#[test]
fn the_record_packet_names_only_this_devices_unsent_writes() {
    let (_, page, _, _) = mixed_page();
    let mut replica = JsonReplica::new("dev", 1);
    replica.on_frame_records(&page, 10_000).unwrap();
    let made: Value =
        serde_json::from_str(&replica.create_records(&send_json(5), DEVICE_NOW, &[5; 10]).unwrap()).unwrap();
    assert_eq!(made["frames"], serde_json::json!([]), "offline: nothing to send");
    let mine = made["op"]["id"].clone();
    let packet = record_packet(&mut replica);
    assert_eq!(packet["local_ids"], serde_json::json!([mine]));
    assert_eq!(packet["ops"].as_array().unwrap().len(), 3);

    // another tab's write handed over is this device's too; the server copies beside it are not
    let mut other = JsonReplica::new("dev", 1);
    let theirs: Value =
        serde_json::from_str(&other.create_records(&send_json(6), DEVICE_NOW, &[6; 10]).unwrap()).unwrap();
    let mut rows = record_packet(&mut other)["ops"].as_array().unwrap().clone();
    rows.extend(packet["ops"].as_array().unwrap().iter().cloned());
    assert!(wires(&replica.adopt_local_records(&js(&rows), 20_001).unwrap()).is_empty());
    let packet = record_packet(&mut replica);
    assert_eq!(packet["local_ids"], serde_json::json!([theirs["op"]["id"]]));
    assert_eq!(record_packet(&mut replica)["local_ids"], serde_json::json!([]));

    // a confirmed write is no longer named
    let made: Value =
        serde_json::from_str(&replica.create_records(&send_json(7), DEVICE_NOW, &[7; 10]).unwrap()).unwrap();
    let mut confirmed: Op = serde_json::from_value(made["op"].clone()).unwrap();
    confirmed.seq = Some(17);
    confirmed.account_id = Some("acct".into());
    replica.0.on_frame(Frame::Ops { scope: OPS_SCOPE.into(), ops: vec![confirmed], to: 17 }, 20_002);
    assert_eq!(record_packet(&mut replica)["local_ids"], serde_json::json!([]));

    // the legacy packet is unchanged: it never carries the provenance
    replica.create(&send_json(8), DEVICE_NOW, &[8; 10]).unwrap();
    assert!(!replica.take_changes().contains("local_ids"));
}

#[test]
fn record_frames_are_wire_strings_and_receipt_pushes_stay_off() {
    let (fixture, page, unsigned, signed) = mixed_page();
    let welcome = js(&reconcile_welcome(OPS_SCOPE));
    let mut legacy = JsonReplica::new("dev", 1);
    let mut gated = JsonReplica::new("dev", 1);
    let mut negotiated = JsonReplica::new("dev", 1);
    negotiated.allow_record_pushes();
    let RawOpsPage { scope, records, to } = decode_raw_ops_page(&page).unwrap().unwrap();
    legacy.0.on_records(&scope, records, to, 10_000);
    gated.on_frame_records(&page, 10_000).unwrap();
    negotiated.on_frame_records(&page, 10_000).unwrap();

    // the facade sends what the legacy contract sends, byte for byte: the receipt copy stays parked
    let expected: Vec<String> = legacy.0.on_frame(reconcile_welcome(OPS_SCOPE), 10_001).iter().map(js).collect();
    let sent = wires(&gated.on_frame_records(&welcome, 10_001).unwrap());
    assert_eq!(sent, expected);
    let push: Value = serde_json::from_str(&sent[0]).unwrap();
    assert_eq!(push["ops"].as_array().unwrap().len(), 1);
    assert_eq!(push["ops"][0]["id"], unsigned.id.as_str());
    assert!(gated.0.store.pending_records(true).any(|r| r.id == signed.id));
    assert_eq!(wires(&gated.recheck_records()), legacy.0.recheck().iter().map(js).collect::<Vec<_>>());
    assert_eq!(wires(&gated.tick_records(10_002)), legacy.0.tick(10_002).iter().map(js).collect::<Vec<_>>());
    let made: Value =
        serde_json::from_str(&gated.create_records(&send_json(9), DEVICE_NOW, &[9; 10]).unwrap()).unwrap();
    assert!(made["frames"].as_array().unwrap().iter().all(Value::is_string));

    // once record pushes are negotiated (test-only today) the receipt goes whole in the string
    let sent = wires(&negotiated.on_frame_records(&welcome, 10_001).unwrap());
    let fields = server_auth::json::object_spans(&sent[0]).unwrap();
    let (_, ops) = fields.iter().find(|(key, _)| key == "ops").unwrap();
    let rows = server_auth::json::array_spans(ops).unwrap();
    let Record::WithEvidence(on_wire) = server_auth::parse_record(rows[1], decode_unsigned_wire_op).unwrap() else {
        panic!("expected the receipt on the wire");
    };
    let mut demoted = signed;
    demoted.seq = None;
    assert_eq!(on_wire.op(), &demoted);
    assert_authored_record(&on_wire, &fixture);
}

#[test]
fn a_refused_frame_stops_the_stream_until_the_next_connect() {
    let (_, signed_row) = authored_ops_fixture();
    let page = ops_frame(&format!("{UNSIGNED_WIRE_OP},{signed_row}"));
    let later = UNSIGNED_WIRE_OP.replace("plain-op", "later-op").replace(r#""seq":11"#, r#""seq":30"#);
    let at_40 = |rows: &str| ops_frame(rows).replace(r#""\u0074o":16"#, r#""\u0074o":40"#);
    let refused = at_40(&format!("{later},{signed_row},{{}}"));
    let good = at_40(&later);
    let caught = js(&Frame::Caught { scope: OPS_SCOPE.into(), to: 40, digest: Digest::of(["elsewhere"]) });
    let clock = r#"{"wall":20000,"mono":null,"boot_id":null}"#;
    let mut welcome = reconcile_welcome(OPS_SCOPE);
    if let Frame::Welcome { reconcile, epoch, .. } = &mut welcome {
        *reconcile = false;
        *epoch = "e1".into();
    }
    let welcome = js(&welcome);

    let mut replica = JsonReplica::new("dev", 1);
    let mut twin = JsonReplica::new("dev", 1);
    for r in [&mut replica, &mut twin] {
        r.connect(clock, "token").unwrap();
        r.on_frame_records(&welcome, 20_000).unwrap();
        r.on_frame_records(&page, 20_001).unwrap();
        r.take_record_changes();
    }
    // the twin never refused: the queued page lands and the mismatched caught starts a repair
    twin.on_frame_records(&good, 20_003).unwrap();
    assert!(wires(&twin.on_frame_records(&caught, 20_003).unwrap()).iter().any(|w| w.contains(r#""t":"pull""#)));

    let error = replica.on_frame_records(&refused, 20_002).unwrap_err();
    assert!(error.starts_with(STREAM_STOPPED) && error.contains("missing field `id`"), "{error}");
    assert_eq!(replica.state(), "disconnected");
    let rows = js(&replica.0.store.ops);
    for frame in [&good, &caught, &welcome] {
        let error = replica.on_frame_records(frame, 20_003).unwrap_err();
        assert!(error.starts_with(STREAM_STOPPED) && error.contains("missing field `id`"), "{error}");
    }
    assert_eq!(js(&replica.0.store.ops), rows);
    assert_eq!(replica.0.store.cursor(OPS_SCOPE), 16);
    assert!(replica.0.engine.repairing().is_empty());
    let packet = record_packet(&mut replica);
    assert_eq!(packet["ops"], serde_json::json!([]));
    // nothing goes out on the stopped socket
    let made: Value =
        serde_json::from_str(&replica.create_records(&send_json(3), DEVICE_NOW, &[3; 10]).unwrap()).unwrap();
    assert_eq!(made["frames"], serde_json::json!([]));
    assert!(wires(&replica.tick_records(20_004)).is_empty());
    assert!(wires(&replica.recheck_records()).is_empty());

    // the next socket resumes from the last accepted cursor
    let hello: Value = serde_json::from_str(&replica.connect(clock, "token").unwrap()).unwrap();
    assert_eq!(hello["cursors"][OPS_SCOPE], 16);
    replica.on_frame_records(&welcome, 20_005).unwrap();
    replica.on_frame_records(&good, 20_006).unwrap();
    assert_eq!(replica.0.store.cursor(OPS_SCOPE), 40);
    assert!(replica.0.store.ops.contains_key("later-op"));
}

fn reconcile_welcome(scope: &str) -> Frame {
    Frame::Welcome {
        server_time: 10_001,
        epoch: "restored".into(),
        account_id: "device-account".into(),
        offset_ms: 0,
        scopes: vec![scope.into()],
        max_seq: Default::default(),
        reconcile: true,
        core_min: String::new(),
        read_only: None,
        enabled_caps: Vec::new(),
        access: Default::default(),
    }
}

/// A mixed page, then a reconcile that demotes both rows, saved in one take.
fn demoted_save() -> (Value, Op, Op, crate::replica::Changes<Record>) {
    let (fixture, signed_row) = authored_ops_fixture();
    let RawOpsPage { scope, records, to } =
        decode_raw_ops_page(&ops_frame(&format!("{UNSIGNED_WIRE_OP},{signed_row}"))).unwrap().unwrap();
    let unsigned = records[0].op().clone();
    let signed = records[1].op().clone();
    let mut replica = Replica::new("dev", 1);
    replica.on_records(&scope, records, to, 10_000);
    replica.on_frame(reconcile_welcome(&scope), 10_001);
    (fixture, unsigned, signed, replica.take_record_changes())
}

/// What a record-aware host reads back after a restart: each row as Rust wrote it, the saved
/// rows through the strict reader with the persisted-array decoder for proof-free rows.
fn reread_saved(changes: &crate::replica::Changes<Record>) -> (crate::sync::MemStore, Vec<Record>) {
    let meta = serde_json::from_str(&js(changes.meta.as_ref().unwrap())).unwrap();
    let rows = changes.ops.iter().map(|r| server_auth::parse_record(&js(r), serde_json::from_str).unwrap()).collect();
    (meta, rows)
}

fn assert_parked_restore_copies(replica: &Replica, fixture: &Value, signed: &Op, order: &[&str]) {
    let Some(Record::WithEvidence(held)) = replica.store.ops.get(&signed.id) else {
        panic!("the receipt did not survive the reopen");
    };
    assert_authored_record(held, fixture);
    assert_eq!(held.op().seq, None);
    assert_eq!(replica.store.restoring.iter().collect::<Vec<_>>(), order);
    assert!(replica.store.local_order.is_empty(), "a restore copy is not a fresh local write");
    assert_eq!(replica.store.pending_records(false).count(), 0);
    assert_eq!(replica.store.pending_records(true).map(|r| r.id.as_str()).collect::<Vec<_>>(), order);
    for read in [Read::Content, Read::Issue, Read::Status] {
        assert!(replica.store.readable(&signed.id, read).is_none());
    }
}

#[test]
fn raw_ops_saved_records_reopen_as_restore_copies_after_a_restart() {
    let (fixture, unsigned, signed, saved) = demoted_save();
    let (meta, rows) = reread_saved(&saved);
    let order = [unsigned.id.as_str(), signed.id.as_str()];

    let restored = Replica::restore("dev", 1, Some(meta.clone()), rows.clone(), Some(saved.hlc_last));
    let mut sliced = Replica::begin("dev", 1, Some(meta), Some(saved.hlc_last));
    sliced.add_ops(rows[..1].to_vec());
    sliced.add_ops(rows[1..].to_vec());
    sliced.adopt(None);
    for mut replica in [restored, sliced] {
        assert_parked_restore_copies(&replica, &fixture, &signed, &order);
        let reopened = replica.take_record_changes();
        assert!(reopened.ops.is_empty() && reopened.removed.is_empty() && reopened.meta.is_none());
    }
}

#[test]
fn raw_ops_saved_restore_markers_are_checked_against_their_rows() {
    let (fixture, unsigned, signed, saved) = demoted_save();
    let (meta, rows) = reread_saved(&saved);
    let scope = signed.scope.clone();
    let mut confirmed = unsigned.clone();
    confirmed.id = "confirmed-op".into();
    confirmed.seq = Some(12);
    let mut disk = rows.clone();
    disk.push(Record::Unsigned(confirmed.clone()));

    // The receipt's marker is lost, it is listed as a fresh write and a stale tombstone names
    // it; other markers name a confirmed row and a row the disk no longer has.
    let mut broken = meta.clone();
    broken.restoring = vec![unsigned.id.clone(), confirmed.id.clone(), "gone-op".into()].into();
    broken.local_order = vec![signed.id.clone()];
    broken.dropped.insert(signed.id.clone());
    let mut replica = Replica::restore("dev", 1, Some(broken), disk, Some(saved.hlc_last));
    let order = [unsigned.id.as_str(), signed.id.as_str()];
    assert_parked_restore_copies(&replica, &fixture, &signed, &order);
    assert_eq!(replica.store.ops[&confirmed.id].op(), &confirmed);
    assert!(replica.store.dropped.is_empty(), "a tombstone never removes server history");
    let repaired = replica.take_record_changes();
    assert!(repaired.ops.is_empty() && repaired.removed.is_empty());
    let repaired = repaired.meta.expect("the checked markers are saved");
    assert_eq!(repaired.restoring.iter().collect::<Vec<_>>(), order);
    assert!(repaired.local_order.is_empty() && repaired.dropped.is_empty());

    // A scope the account lost takes a receipt-bearing copy with it, marker or not.
    let mut lost = meta;
    lost.scopes = vec!["space:another".into()];
    lost.restoring = vec![unsigned.id.clone()].into();
    let mut replica = Replica::restore("dev", 1, Some(lost), rows, Some(saved.hlc_last));
    assert!(replica.store.ops.is_empty() && replica.store.restoring.is_empty());
    assert!(replica.store.local_order.is_empty());
    let mut removed = replica.take_record_changes().removed;
    removed.sort();
    let mut expected = vec![unsigned.id.clone(), signed.id.clone()];
    expected.sort();
    assert_eq!(removed, expected);
    assert_ne!(scope, "space:another");
}

#[test]
fn raw_ops_tab_absorb_takes_whole_records_and_keeps_receipts_out_of_the_outbox() {
    let (fixture, signed_row) = authored_ops_fixture();
    let page = ops_frame(&signed_row);
    let RawOpsPage { records, .. } = decode_raw_ops_page(&page).unwrap().unwrap();
    let op = records[0].op().clone();
    let mut follower = Replica::new("dev", 1);
    follower.absorb(records, Vec::new());
    let Record::WithEvidence(held) = &follower.store.ops[&op.id] else { panic!("expected the receipt") };
    assert_authored_record(held, &fixture);

    // The syncing tab saved a refreshed receipt: the whole record is replaced.
    let signature = fixture["server_auth"]["signature"].as_str().unwrap();
    let replacement = format!("B{}", &signature[1..]);
    let RawOpsPage { records: refreshed, .. } =
        decode_raw_ops_page(&page.replace(signature, &replacement)).unwrap().unwrap();
    follower.absorb(refreshed.clone(), Vec::new());
    let Record::WithEvidence(held) = &follower.store.ops[&op.id] else { panic!("expected the receipt") };
    assert_eq!(held.op(), &op);
    assert_eq!(held.evidence().signature(), replacement);

    // An older demoted broadcast never takes a confirmed copy's place.
    let mut demoted = refreshed[0].clone();
    demoted.set_local_seq(None);
    follower.absorb(vec![demoted.clone()], Vec::new());
    assert_eq!(follower.store.ops[&op.id].seq, op.seq);

    // A tab that did not hold it keeps the demoted copy, never as its own unsent write.
    let mut fresh = Replica::new("dev", 1);
    fresh.store.local_order.push(op.id.clone());
    fresh.absorb(vec![demoted.clone()], Vec::new());
    assert_eq!(fresh.store.ops[&op.id], demoted);
    assert!(fresh.store.local_order.is_empty());
    assert_eq!(fresh.store.pending_records(false).count(), 0);
}

#[test]
fn raw_ops_legacy_saved_and_handoff_entry_points_refuse_receipts() {
    let (fixture, escaped) = authored_ops_fixture();
    let plain = escaped.replace(r#""server_\u0061uth""#, r#""server_auth""#);
    assert_ne!(plain, escaped);
    // Proof-free rows may name server_auth below the top level and use escapes.
    let unsigned = fixture["op_json"].as_str().unwrap();
    let nested = unsigned.replacen(r#""id":""#, r#""id":"nested-"#, 1).replacen(
        r#""payload":{"#,
        r#""payload":{"server_auth":"caf\u00e9","#,
        1,
    );
    assert_ne!(nested, unsigned);
    let fine = format!("[{unsigned},{nested}]");
    assert_eq!(JsonReplica::restore("dev", 1, "", &fine, "").unwrap().0.store.ops.len(), 2);

    for row in [&escaped, &plain] {
        let rows = format!("[{unsigned},{row}]");
        let refused = |e: String| assert!(e.contains("require a record-aware replica"), "{e}");
        refused(JsonReplica::restore("dev", 1, "", &rows, "").err().unwrap());
        let mut replica = JsonReplica::begin("dev", 1, "", "").unwrap();
        refused(replica.add_ops(&rows).unwrap_err());
        refused(replica.absorb(&rows, "[]").unwrap_err());
        assert!(replica.0.store.ops.is_empty() && replica.0.store.local_order.is_empty());
    }
}

#[test]
fn raw_ops_checks_last_row_and_header_before_rejecting_unsupported_delivery() {
    let (_, signed_row) = authored_ops_fixture();
    let rows = format!("{UNSIGNED_WIRE_OP},{signed_row}");
    let valid = ops_frame(&rows);
    for (input, expected) in [
        (ops_frame(&format!("{rows},{{}}")), "missing field `id`"),
        (ops_frame(&format!(r#"{rows},{{"server_auth":null}}"#)), "evidence must be a JSON object"),
        (valid.replace(r#""\u0074o":16"#, r#""to":"16""#), "expected i64"),
        (valid.replace(&format!(r#""scope":"{OPS_SCOPE}","\u0074o""#), r#""\u0074o""#), "missing field `scope`"),
        (valid.replace(r#","\u0074o":16"#, ""), "missing field `to`"),
    ] {
        let error = assert_ops_rejected_without_mutation(&input);
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn raw_ops_cannot_hide_evidence_behind_duplicate_selectors_or_lists() {
    for input in [
        r#"{"t":"ops","\u0074":"pong","ops":[{"server_auth":null}],"server_time":42}"#,
        r#"{"t":"pong","\u0074":"o\u0070s","ops":[{"server_auth":null}],"scope":"s","to":42}"#,
        r#"{"t":"ops","ops":[{"server_\u0061uth":null}],"\u006fps":[],"scope":"s","to":42}"#,
        r#"{"t":"ops","ops":null,"\u006fps":[{"server_auth":null}],"scope":"s","to":42}"#,
        r#"{"t":"ops","ops":[{"server_auth":null}],"scope":"s","\u0073cope":"s","to":42}"#,
    ] {
        assert!(matches!(decode_raw_ops_page(input), Err(FormatError::DuplicateKey)));
        let error = assert_ops_rejected_without_mutation(input);
        assert!(error.contains("duplicate key"), "{error}");
    }
}

#[test]
fn raw_ops_unsigned_frames_keep_legacy_value_decoding() {
    for input in [
        ops_frame(UNSIGNED_WIRE_OP),
        format!(
            r#"{{"t":"pong","\u0074":"ops","ops":[false],"\u006fps":[{UNSIGNED_WIRE_OP}],
                 "scope":false,"\u0073cope":"{OPS_SCOPE}","to":16,"extra":true}}"#
        ),
        r#"{"t":"pong","server_time":1000,"ops":[{"server_auth":null}]}"#.into(),
    ] {
        assert!(decode_raw_ops_page(&input).unwrap().is_none());
        let old_frame: Frame = parse("frame", &input).unwrap();
        let mut legacy = JsonReplica::new("dev", 1);
        let mut replica = JsonReplica::new("dev", 1);
        assert_eq!(replica.on_frame(&input, 1000).unwrap(), js(&legacy.0.on_frame(old_frame, 1000)));
        assert_eq!(replica.take_changes(), legacy.take_changes());
    }
}

#[test]
fn raw_ops_legacy_value_cannot_supply_a_receipt_from_a_private_serde_key() {
    use serde_json::json;

    let row = UNSIGNED_WIRE_OP.replacen('{', r#"{"server_auth":null,"#, 1);
    let wrapped = json!({"$serde_json::private::RawValue": row}).to_string();
    let page = ops_frame(&row);
    for input in [ops_frame(&wrapped), json!({"$serde_json::private::RawValue": page}).to_string()] {
        assert!(decode_raw_ops_page(&input).unwrap().is_none());
        let error = assert_ops_rejected_without_mutation(&input);
        if parse::<Frame>("frame", &input).is_ok() {
            assert!(error.contains("server_auth requires a raw Ops row"), "{error}");
        }
    }

    let (_, signed_row) = authored_ops_fixture();
    let mixed = ops_frame(&format!("{signed_row},{wrapped}"));
    let error = assert_ops_rejected_without_mutation(&mixed);
    if parse::<Frame>("frame", &ops_frame(&wrapped)).is_ok() {
        assert!(error.contains("server_auth requires a raw Ops row"), "{error}");
    } else {
        assert!(error.contains("missing field"), "{error}");
    }
}

#[test]
fn replica_history_reads_include_pending_edits_and_exclude_refused_or_removed_ops() {
    use crate::sync::{AckError, ClientStore};
    let fixture: Value =
        serde_json::from_str(include_str!("../../../../fixtures/front_runtime/channel_pools.json")).unwrap();
    let account = "0192f8c2-0000-7000-8000-0000000000a1";
    let mut replica = JsonReplica::restore("dev", 1, "", &js(&fixture["args"][0]), "").unwrap();
    let created: Value = serde_json::from_str(
        &replica
            .create(
                &js(&serde_json::json!({
                    "kind":"front.change","scope":format!("account:{account}"),"entity_id":account,
                    "payload":{"action":"switch","entries":[]}
                })),
                r#"{"now":10000}"#,
                &[44; 10],
            )
            .unwrap(),
    )
    .unwrap();
    let id = created["op"]["id"].as_str().unwrap();
    let read = |r: &mut JsonReplica| -> Value { serde_json::from_str(&r.front_system_history(account)).unwrap() };
    assert_eq!(read(&mut replica)["resolved"][account]["state"], "overridden");
    let history: Value = serde_json::from_str(&replica.effective_front_history(account, account)).unwrap();
    assert_eq!(history["current"]["state"], "overridden");
    replica.0.store.reject(
        id,
        AckError { code: "forbidden".into(), message: "refused".into(), retry: false, retry_after_ms: None },
    );
    assert_eq!(read(&mut replica)["resolved"][account]["state"], "following");
    replica.absorb("[]", &js(&serde_json::json!([fixture["args"][0][1]["id"]]))).unwrap();
    let visible: Vec<_> = replica.0.store.visible().cloned().collect();
    assert_eq!(replica.front_system_history(account), js(&crate::front_history::fold(account, &visible)));
    assert_eq!(
        replica.effective_front_history(account, account),
        js(&crate::front_effective::fold(account, account, &visible))
    );
    replica.projection();
    replica.projection_delta();
    let before = replica.projection_digest();
    read(&mut replica);
    replica.effective_front_history(account, account);
    assert_eq!(replica.projection_digest(), before);
    let delta: Value = serde_json::from_str(&replica.projection_delta()).unwrap();
    assert!(delta.get("front_systems").is_none());
    assert!(delta["rows"].as_object().unwrap().is_empty());
}

#[test]
fn snapshots_require_the_current_projection_schema_even_when_ops_match() {
    let ops = js(&serde_json::json!([{
        "id":"0192f8c2-0000-7000-8000-000000000001", "kind":"member.create",
        "scope":"account:0192f8c2-0000-7000-8000-0000000000a1",
        "entity_id":"0192f8c2-0000-7000-8000-0000000000b1",
        "hlc":"0000000003e8-0000-00000001", "device_at":1000, "seq":1,
        "payload":{"name":"Kai"}
    }]));
    let mut saved = JsonReplica::restore("dev", 1, "", &ops, "").unwrap();
    let expected = saved.projection();
    let digest = saved.projection_digest();
    let token: Value = serde_json::from_str(&digest).unwrap();
    let version = crate::projector::PROJECTION_VERSION;
    let invalid = [
        String::new(),
        js(&token["ops"]), // old unversioned cache with exactly the same operations
        js(&serde_json::json!({"version":version-1,"ops":token["ops"]})),
        js(&serde_json::json!({"version":version+1,"ops":token["ops"]})),
        js(&serde_json::json!({"version":version,"ops":token["ops"],"unknown":true})),
        js(&serde_json::json!({"version":version,"ops":{"count":1,"xor":format!("aé{}","a".repeat(29))}})),
        "{bad json".into(),
    ];
    for input in std::iter::once(&digest).chain(invalid.iter()) {
        let compatible = input == &digest;
        assert_eq!(projection_snapshot_compatible(input), compatible, "{input}");
        let mut opened = JsonReplica::begin("dev", 1, "", "").unwrap();
        opened.add_ops(&ops).unwrap();
        assert!(opened.index_step(1));
        assert_eq!(opened.adopt(input).unwrap(), compatible, "{input}");
        assert_eq!(opened.0.projection_delta().full, !compatible);
        assert_eq!(opened.projection(), expected);
    }
}

#[test]
fn json_api_smoke() {
    let r = parse_markup("hi **@kai**", r#"{"mentions":{"kai":{"target_type":"member","target_id":"m1"}}}"#).unwrap();
    assert!(r.contains(r#""type":"mention""#) && r.contains(r#""type":"bold""#));
    assert_eq!(to_markup(&r).unwrap(), "hi **@kai**");
    let c = compose("🌌 hello", r#"[{"member_id":"sky","sigils":["🌌"]}]"#, "", r#"["def"]"#, "").unwrap();
    assert!(c.contains(r#""authors":["sky"]"#));
    assert!(feed_parse("kind:banana").unwrap_err().contains(r#""pos":0"#));
    assert!(adapt_color("#fff27a", false, "subtle").contains("name"));
    let h = hlc_tick("", 7, 1000).unwrap();
    assert_eq!(h, "0000000003e8-0000-00000007");
    assert!(hlc_observe(&h, 7, "0000000007d0-0005-00000009", 1000).unwrap().starts_with("0000000007d0-0006"));
    assert_eq!(fold_front("[]").unwrap(), r#"{"switches":[],"intervals":[],"current":[]}"#);
}

#[test]
fn daily_api_splits_at_an_offset_transition() {
    let intervals = r#"[{"subject_type":"member","subject_id":"kai","level":"front","is_primary":true,"start_at":0,"end_at":86400000}]"#;
    let rows: Vec<Value> =
        serde_json::from_str(&front_daily(intervals, 86_400_000, "[[0,0],[7200000,60]]").unwrap()).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["day"], "1970-01-01");
    assert_eq!(rows[0]["seconds"], 82_800);
    assert_eq!(rows[1]["day"], "1970-01-02");
    assert_eq!(rows[1]["seconds"], 3_600);
}

#[test]
fn feed_batch_filter_uses_core_expression_and_resolved_context() {
    let ast = feed_parse(r#"from:list:"close friends" kind:entry since:30d -tag:vent"#).unwrap();
    let items = js(&vec![
        feed::Item { kind: "entry".into(), author_ids: vec!["kai".into()], occurred_at: 90, ..Default::default() },
        feed::Item {
            kind: "entry".into(),
            author_ids: vec!["kai".into()],
            tags: vec!["vent".into()],
            occurred_at: 95,
            ..Default::default()
        },
        feed::Item { kind: "note".into(), author_ids: vec!["kai".into()], occurred_at: 95, ..Default::default() },
        feed::Item { kind: "entry".into(), author_ids: vec!["other".into()], occurred_at: 95, ..Default::default() },
    ]);
    let context = js(&serde_json::json!({"now":100,"lists":{"close friends":["kai"]}}));
    assert_eq!(feed_filter(&ast, &items, &context).unwrap(), "[0]");
    let date = feed_parse("since:2026-09-01").unwrap();
    assert_eq!(
        feed_filter(&date, &items, &js(&serde_json::json!({"now":100,"dates":{"2026-09-01":92}}))).unwrap(),
        "[1,2,3]"
    );
}

// ---- opening a whole op without the cipher (E1d) ----

/// A well-formed `k` envelope as the vectors carry one (no cipher is needed to parse it).
fn open_test_envelope(kid: &[u8; 16], nonce: &[u8; 12]) -> Value {
    serde_json::json!({
        "$s": 1,
        "c": crate::seal::enc::b64(&[0x7a; 48]),
        "k": crate::seal::enc::b64(kid),
        "n": crate::seal::enc::b64(nonce),
    })
}

fn open_test_op(payload: Value) -> Value {
    serde_json::json!({
        "account_id": "acc", "entity_id": "msg1", "kind": "message.send",
        "scope": "space:s1", "payload": payload,
    })
}

fn open_test_message(text: Value, entities: Value) -> Value {
    serde_json::json!({
        "channel_id": "ch1", "authors": ["m1"], "text": text, "entities": entities,
    })
}

fn nested_open_value(depth: usize) -> Value {
    (0..depth).fold(serde_json::json!("x"), |inner, _| serde_json::json!([inner]))
}

#[test]
fn seal_op_open_plan_is_keyless_and_names_the_envelope_and_its_ad() {
    let kid = [0x33; 16];
    let env = open_test_envelope(&kid, &[1; 12]);
    let op = open_test_op(open_test_message(env.clone(), open_test_envelope(&kid, &[2; 12])));
    let out: Value = serde_json::from_str(&seal_op_open_plan(&op.to_string(), "").unwrap()).unwrap();
    assert_eq!(out["failures"], serde_json::json!([]), "{out}");
    let slots = out["slots"].as_array().unwrap();
    assert_eq!(slots.len(), 2, "{out}");
    assert_eq!(slots[0]["path"], serde_json::json!("entities"));
    assert_eq!(slots[1]["path"], serde_json::json!("text"));
    assert_eq!(slots[1]["rule"], serde_json::json!("space"));
    assert_eq!(slots[1]["field"], Value::Null);
    assert_eq!(slots[1]["envelope"], env);
    assert_eq!(slots[1]["kids"], serde_json::json!([crate::seal::enc::b64(&kid)]));
    let ad = crate::seal::enc::unb64(slots[1]["ad"].as_str().unwrap(), "ad").unwrap();
    assert!(ad.starts_with(b"chorus-seal/1\0"), "{slots:?}");
}

#[test]
fn seal_op_open_plan_reports_failures_and_still_names_the_slots() {
    let kid = [0x33; 16];
    let op = open_test_op(open_test_message(serde_json::json!("plain"), open_test_envelope(&kid, &[2; 12])));
    let out: Value = serde_json::from_str(&seal_op_open_plan(&op.to_string(), "").unwrap()).unwrap();
    assert_eq!(out["failures"], serde_json::json!([["text", "must_seal"]]), "{out}");
    // the path that can be opened is still named, so a caller opens everything it can
    assert_eq!(out["slots"][0]["path"], serde_json::json!("entities"), "{out}");
    // an op that cannot be classified is one failure and no slots
    let aliased = open_test_op(serde_json::json!({
        "channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"quote.text":"secret",
    }));
    let out: Value = serde_json::from_str(&seal_op_open_plan(&aliased.to_string(), "").unwrap()).unwrap();
    assert_eq!(out["slots"], serde_json::json!([]));
    assert_eq!(out["failures"], serde_json::json!([["", "bad_input"]]));
}

#[test]
fn seal_op_open_finish_refills_every_path() {
    let kid = [0x33; 16];
    let op = open_test_op(open_test_message(open_test_envelope(&kid, &[1; 12]), open_test_envelope(&kid, &[2; 12])));
    let slots = serde_json::json!([{"path": "entities", "value": []}, {"path": "text", "value": "hi"}]);
    let out: Value =
        serde_json::from_str(&seal_op_open_finish(&op.to_string(), "", &slots.to_string()).unwrap()).unwrap();
    assert_eq!(out["payload"]["text"], serde_json::json!("hi"));
    assert_eq!(out["payload"]["entities"], serde_json::json!([]));
    assert_eq!(out["kind"], serde_json::json!("message.send"));
    // a slot list that is not exactly the sealed paths is bad_input
    for bad in [
        serde_json::json!([{"path": "text", "value": "hi"}]),
        serde_json::json!([{"path":"entities","value":[]},{"path":"text","value":"hi"},
            {"path":"channel_id","value":"ch1"}]),
        serde_json::json!([{"path":"entities","value":[]},{"path":"text","value":"a"},
            {"path":"text","value":"b"}]),
        // a slot with no value
        serde_json::json!([{"path":"entities"},{"path":"text","value":"hi"}]),
    ] {
        assert_eq!(seal_op_open_finish(&op.to_string(), "", &bad.to_string()), Err(bad_input()), "{bad}");
    }
}

/// The slots document nests the value one array and one object deep, so the bound is 2 +
/// `envelope::MAX_DEPTH`: 128 containers in a value pass, 129 are `bad_input` (§3.4).
#[test]
fn seal_op_open_finish_allows_a_value_at_the_nesting_limit_and_refuses_one_past_it() {
    let limit = envelope::MAX_DEPTH;
    let kid = [0x33; 16];
    let op = serde_json::json!({
        "account_id": "acc", "entity_id": "row", "kind": "stage.save", "scope": "account:acc",
        "payload": {"name": Value::Null, "definition": open_test_envelope(&kid, &[1; 12])},
    });
    let slots =
        |depth: usize| serde_json::json!([{"path": "definition", "value": nested_open_value(depth)}]).to_string();
    let text = seal_op_open_finish(&op.to_string(), "", &slots(limit)).unwrap();
    // the answer nests past serde's own recursion limit, so it is read as `parse_bounded` reads one
    let out = crate::seal::envelope::parse_bounded(text.as_bytes(), OPEN_SLOTS_DEPTH + 2)
        .expect("a value at the limit is read");
    assert_eq!(out["payload"]["definition"].as_array().unwrap().len(), 1);
    assert_eq!(
        seal_op_open_finish(&op.to_string(), "", &slots(limit + 1)),
        Err(bad_input()),
        "a value one container past the limit must be bad_input"
    );
}

// ---- R2r device resolver bindings (IDENTITY_STEP2 row R2r) ----

mod r2r_tests {
    use super::*;
    use serde_json::json;

    const DTO_KEYS: [&str; 13] = [
        "counted",
        "chatAccess",
        "maySpeak",
        "side",
        "profilePosts",
        "audience",
        "listed",
        "shown",
        "hiddenLists",
        "hiddenFronts",
        "dualGroups",
        "closedCycles",
        "nextExpiryMs",
    ];

    fn resolve(cfg: Value, moment: Value) -> Result<Value, String> {
        let out = identity_resolve(&cfg.to_string(), &moment.to_string())?;
        serde_json::from_str(&out).map_err(|e| e.to_string())
    }

    fn ok(cfg: Value, moment: Value) -> Value {
        let recorded = !moment["query"]["recorded"].is_null();
        let dto = resolve(cfg, moment).expect("identityResolve succeeds");
        let mut got: Vec<&str> = dto.as_object().expect("object").keys().map(String::as_str).collect();
        got.sort_unstable();
        let mut want = DTO_KEYS.to_vec();
        want.extend(recorded.then_some("recordedAllowed"));
        want.sort_unstable();
        assert_eq!(got, want, "the DTO carries exactly its 13 keys, and an answer about records only when asked");
        dto
    }

    #[test]
    fn listed_is_ordered_direct_edges_only_and_next_expiry_is_timed_bounds() {
        let cfg = json!({
            "account_id": "acct",
            "members": {"a": {"id": "a"}, "b": {"id": "b"}, "c": {"id": "c"}},
            "types": {"overseer": {
                "id": "overseer", "arity": "group", "directional": true, "is_symmetric": false,
                "transitive": true, "exclusive": false, "priority": 10, "template": "overseer",
                "ends": {"from": ["member"], "to": ["member", "group"]},
                "effects": {"listed": "forward"}
            }},
            "relations": [
                {"id": "r1", "type_id": "overseer", "ends": [
                    {"role": "from", "kind": "member", "id": "a"},
                    {"role": "to", "kind": "member", "id": "b"}
                ]},
                {"id": "r2", "type_id": "overseer", "until_at": 500, "ends": [
                    {"role": "from", "kind": "member", "id": "b"},
                    {"role": "to", "kind": "member", "id": "c"}
                ]}
            ]
        });
        let dto = ok(json!({"config": cfg.clone()}), json!({"at": 100, "chats": {}}));
        assert_eq!(
            dto["listed"],
            json!([
                {"from": "a", "to": "b", "relation": "r1", "reltype": "overseer", "kind": "direct", "transitive": true},
                {"from": "b", "to": "c", "relation": "r2", "reltype": "overseer", "kind": "direct", "transitive": true}
            ]),
            "listed is the ordered direct edges array, no transitive closure"
        );
        assert_eq!(dto["dualGroups"], json!([]));
        assert_eq!(dto["nextExpiryMs"], json!(500));
        for key in ["chatAccess", "maySpeak", "side", "profilePosts", "audience"] {
            assert_eq!(dto[key], Value::Null, "{key} without query");
        }
        let at_boundary = ok(json!({"config": cfg}), json!({"at": 500, "chats": {}}));
        assert_eq!(at_boundary["nextExpiryMs"], Value::Null, "strictly after at; infinity is null");
    }

    #[test]
    fn next_expiry_follows_time_rules_and_relation_windows() {
        let timed = json!({
            "account_id": "acct",
            "time_rules": {
                "version": 1, "tz": "Etc/UTC", "transitions": [[300, 0]], "covered_until": 600
            }
        });
        for (at, want) in [(100, json!(300)), (300, json!(600)), (600, Value::Null)] {
            let dto = ok(json!({"config": timed.clone()}), json!({"at": at, "chats": {}}));
            assert_eq!(dto["nextExpiryMs"], want, "at {at}");
        }
        let windowed = json!({
            "account_id": "acct",
            "members": {"a": {"id": "a"}, "b": {"id": "b"}},
            "types": {"pal": {"id": "pal", "directional": false}},
            "relations": [{"id": "r", "type_id": "pal", "since_at": 250, "ends": [
                {"role": "peer", "kind": "member", "id": "a"},
                {"role": "peer", "kind": "member", "id": "b"}
            ]}]
        });
        let dto = ok(json!({"config": windowed}), json!({"at": 100, "chats": {}}));
        assert_eq!(dto["nextExpiryMs"], json!(250));
    }

    #[test]
    fn dual_groups_come_from_the_same_display_pass_and_are_not_in_counted_json() {
        let dual_id = crate::identity::stable_id("acct", "reltype:dual");
        let cfg = json!({
            "account_id": "acct",
            "members": {"a": {"id": "a"}, "b": {"id": "b"}},
            "types": {
                dual_id.clone(): {
                    "id": dual_id, "arity": "group", "directional": false, "is_symmetric": true,
                    "exclusive": false, "priority": 25, "template": "dual",
                    "ends": {"peer": ["member"]},
                    "effects": {"one_shown": {"scopes": ["fronts", "lists", "others"]}}
                }
            },
            "relations": [{"id": "r", "type_id": dual_id, "ends": [
                {"role": "peer", "kind": "member", "id": "a"},
                {"role": "peer", "kind": "member", "id": "b"}
            ]}]
        });
        let presence = json!({
            "layers": {},
            "fronts": {"acct": {
                "id": "acct", "name": "Body",
                "own": [
                    {"subject_type": "member", "subject_id": "a", "layer_id": "front", "is_primary": false},
                    {"subject_type": "member", "subject_id": "b", "layer_id": "front", "is_primary": true}
                ],
                "authorship_layers": null, "notification_layers": null
            }}
        });
        let dto = ok(json!({"config": cfg}), json!({"at": 10, "presence": presence, "chats": {}}));
        assert_eq!(dto["dualGroups"], json!([{"rows": ["r"], "members": ["a", "b"]}]));
        assert_eq!(dto["hiddenLists"], json!(["a"]));
        assert_eq!(dto["hiddenFronts"], json!({"acct": ["a"]}));
        assert_eq!(dto["counted"]["hidden_lists"], json!(["a"]));
        assert_eq!(dto["counted"]["hidden_fronts"], json!({"acct": ["a"]}));
        assert!(
            dto["counted"].get("dualGroups").is_none() && dto["counted"].get("dual_groups").is_none(),
            "Counted JSON stays byte-compatible; dualGroups is skipped"
        );
        assert_eq!(dto["shown"], dto["counted"]["shown"]);
    }

    #[test]
    fn device_chat_exclusions_only_narrow_lists_and_composers() {
        let cfg = json!({"config": {"account_id":"acct",
            "members":{"a":{"id":"a"},"b":{"id":"b"},"c":{"id":"c"}},
            "prefs":{"chat_exclude":{"root":["b"],"thread":["c"]}}}});
        let ask = |device: bool, channel: &str, member: &str, here: &str| {
            ok(
                cfg.clone(),
                json!({"at":100,"reader":"a",
                "presence":{"layers":{},"fronts":{"acct":{"id":"acct","name":"Body",
                    "own":[{"subject_type":"member","subject_id":here,"layer_id":"front"}],
                    "authorship_layers":null,"notification_layers":null}}},
                "chats":{"root":{"id":"root","kind":"text","space":"internal"},
                    "thread":{"id":"thread","kind":"thread","thread_parent_channel":"root"},
                    "child":{"id":"child","kind":"thread","thread_parent_channel":"thread"}},
                "query":{"deviceView":device,"channel":channel,"member":member}}),
            )
        };
        for (channel, excluded) in [("root", "b"), ("thread", "b"), ("child", "b"), ("child", "c")] {
            let ordinary = ask(false, channel, excluded, excluded);
            assert_eq!(ordinary["chatAccess"]["visible"], true);
            assert_eq!(ordinary["maySpeak"], true);
            let hidden = ask(true, channel, "a", excluded);
            assert_eq!(hidden["chatAccess"]["visible"], false);
            assert_eq!(hidden["maySpeak"], false);
            let visible = ask(true, channel, excluded, "a");
            assert_eq!(visible["chatAccess"]["visible"], true);
            assert_eq!(visible["maySpeak"], false);
        }
        assert_eq!(ask(true, "root", "c", "c")["maySpeak"], true);
        assert_eq!(ask(true, "missing", "c", "c")["maySpeak"], false);
    }

    #[test]
    fn device_chat_vectors() {
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../../../../fixtures/device_chat/cases.json")).unwrap();
        assert!(cases.len() >= 26);
        for case in cases {
            let dto = ok(case["cfg"].clone(), case["moment"].clone());
            assert_eq!(dto["chatAccess"]["visible"], case["visible"], "{}", case["name"]);
            assert_eq!(dto["maySpeak"], case["speak"], "{}", case["name"]);
            assert_eq!(dto.get("recordedAllowed"), case.get("recorded"), "{}", case["name"]);
        }
    }

    #[test]
    fn resolver_queries_distinguish_absent_null_empty_and_fail_closed() {
        let cfg = json!({"account_id": "acct", "members": {"a": {"id": "a"}, "b": {"id": "b"}}});
        let chats = json!({
            "open": {"id": "open", "kind": "text", "space": "shared"},
            "bad": {"id": "bad", "kind": "text", "space": "internal", "listed": null}
        });
        let ask = |query: Value| -> Result<Value, String> {
            resolve(json!({"config": cfg.clone()}), json!({"at": 100, "chats": chats.clone(), "query": query}))
        };
        let no_query = ok(json!({"config": cfg.clone()}), json!({"at": 100, "chats": chats.clone()}));
        let empty = ask(json!({})).unwrap();
        for key in ["chatAccess", "maySpeak", "side", "profilePosts", "audience"] {
            assert_eq!(no_query[key], Value::Null, "no query {key}");
            assert_eq!(empty[key], Value::Null, "empty query {key}");
        }
        let chat_only = ask(json!({"channel": "open"})).unwrap();
        assert_eq!(chat_only["chatAccess"]["visible"], json!(true));
        assert_eq!(chat_only["maySpeak"], Value::Null, "no member asked");
        assert_eq!(chat_only["profilePosts"], Value::Null);

        let full = ask(json!({"channel": "open", "member": "a"})).unwrap();
        assert_eq!(full["chatAccess"]["visible"], json!(true));
        assert_eq!(full["maySpeak"], json!(true));
        assert_eq!(full["profilePosts"], json!(["a"]));
        assert_eq!(full["side"], Value::Null);
        assert_eq!(full["audience"], Value::Null);

        for missing in ["ghost", ""] {
            let r = ask(json!({"channel": "open", "member": missing})).unwrap();
            assert_eq!(r["maySpeak"], json!(false), "unknown/empty member never speaks ({missing:?})");
            assert_eq!(r["profilePosts"], json!([]), "unknown/empty member has no profile posts");
        }
        let bad = ask(json!({"channel": "bad", "member": "a"})).unwrap();
        assert_eq!(bad["chatAccess"]["visible"], json!(false), "malformed listed fails closed");
        assert_eq!(bad["maySpeak"], json!(false));

        assert_eq!(ask(json!({"speakers": []})).unwrap()["side"], json!([]));
        assert_eq!(ask(json!({"speakers": ["a", "ghost"]})).unwrap()["side"], json!(["a"]));
        assert_eq!(ask(json!({"listed": null})).unwrap()["audience"], json!("any"));
        assert_eq!(ask(json!({"listed": []})).unwrap()["audience"], json!({"only": []}));
        assert_eq!(ask(json!({"listed": ["a"]})).unwrap()["audience"], json!({"only": ["a"]}));
        assert_eq!(ask(json!({"listed": ["ghost"]})).unwrap()["audience"], json!({"only": []}));

        assert_eq!(ask(json!({"member": "a"})).unwrap()["maySpeak"], Value::Null, "missing channel never grants");
        assert_eq!(ask(json!({"channel": "open"})).unwrap()["maySpeak"], Value::Null, "missing member never grants");
        assert!(ask(json!({"listed": "all"})).is_err());
        assert!(ask(json!({"speakers": "a"})).is_err());
        assert!(ask(json!({"channel": 5})).is_err());
        assert!(identity_resolve("{", "{}").is_err());
        assert!(identity_resolve("{}", "{}").is_err());
        assert!(
            identity_resolve(&json!({"config": {"account_id": "acct"}, "projection": {}}).to_string(), "{}").is_err()
        );
        assert!(identity_resolve(&json!({"account_id": "acct"}).to_string(), "{}").is_err());
        assert!(
            identity_resolve(
                &json!({"config": {"account_id": "acct"}}).to_string(),
                "{\"presence\":{\"system\":{},\"resolved\":{}}}"
            )
            .is_err(),
            "a front_projection::Current shape is not a System"
        );
        assert!(identity_resolve(&json!({"projection": {}}).to_string(), "{}").is_err());
        assert!(identity_resolve(&json!({"projection": {}, "account": ""}).to_string(), "{}").is_err());
    }

    #[test]
    fn projection_path_matches_the_config_path() {
        let config = json!({
            "account_id": "acct",
            "members": {"a": {"id": "a"}, "b": {"id": "b"}},
            "types": {"overseer": {
                "id": "overseer", "arity": "group", "directional": true, "is_symmetric": false,
                "reciprocal": false, "transitive": true, "exclusive": false, "priority": 10,
                "template": "overseer", "ends": {"from": ["member"], "to": ["member", "group"]},
                "effects": {
                    "see": "forward", "listed": "forward", "see_messages": "off", "one_shown": "off",
                    "present": "off", "inseparable": false, "act": "off", "side": "off", "shown": "off",
                    "posts": "off"
                }
            }},
            "relations": [{"id": "r1", "type_id": "overseer", "ends": [
                {"role": "from", "kind": "member", "id": "a"},
                {"role": "to", "kind": "member", "id": "b"}
            ]}]
        });
        let mut type_fields = config["types"]["overseer"].as_object().unwrap().clone();
        if let Some(serde_json::Value::Object(effects)) = type_fields.remove("effects") {
            type_fields.extend(effects);
        }
        let projection = json!({
            "rows": {
                "member": {
                    "a": {"exists": true, "fields": {}},
                    "b": {"exists": true, "fields": {}}
                },
                "relationship_type": {"overseer": {"exists": true, "fields": type_fields}},
                "relationship": {"r1": {"exists": true, "fields": {
                    "type_id": "overseer", "form": "v2",
                    "ends": [
                        {"role": "from", "kind": "member", "id": "a"},
                        {"role": "to", "kind": "member", "id": "b"}
                    ]
                }}}
            },
            "sets": {},
            "fronts": {}
        });
        let from_config = ok(json!({"config": config}), json!({"at": 100, "chats": {}}));
        let from_projection = ok(json!({"projection": projection, "account": "acct"}), json!({"at": 100, "chats": {}}));
        assert_eq!(from_projection, from_config);
    }

    #[test]
    fn relation_templates_expose_all_four_d540_templates_without_duality() {
        let account = "acct";
        let templates: Value = serde_json::from_str(&relation_templates(account)).unwrap();
        let mut keys: Vec<&str> = templates.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["contains", "dual", "equivalent", "overseer"], "no duality template");
        let dual: Value = serde_json::from_str(&dual_template(account)).unwrap();
        assert_eq!(templates["dual"], dual, "dualTemplate stays byte-compatible in shape/values");
        for (name, priority) in [("dual", 25), ("equivalent", 30), ("overseer", 10), ("contains", 0)] {
            let entry = &templates[name];
            assert_eq!(entry["id"], json!(crate::identity::stable_id(account, &format!("reltype:{name}"))));
            let patches = entry["patches"].as_array().unwrap();
            assert_eq!(patches.len(), 2);
            assert_eq!(patches[1]["template"], json!(name));
            assert_eq!(patches[1]["priority"], json!(priority));
        }
        let dual_v2 = &templates["dual"]["patches"][1];
        assert_eq!(dual_v2["one_shown"]["scopes"], json!(["fronts", "lists", "others"]));
        assert_eq!(dual_v2["present"]["authorship"], json!("off"));
        assert_eq!(dual_v2["present"]["access"], json!("both"));
        assert_eq!(dual_v2["see"], json!("both"));
        assert_eq!(dual_v2["inseparable"], json!(false));
        assert_eq!(dual_v2["listed"], json!("off"));
        assert_eq!(dual_v2["see_messages"], json!("off"));
        let eq = &templates["equivalent"]["patches"][1];
        assert_eq!(eq["transitive"], json!(true));
        assert_eq!(eq["inseparable"], json!(true));
        for purpose in ["authorship", "mentions", "reading", "chat_alerts", "access"] {
            assert_eq!(eq["present"][purpose], json!("both"));
        }
        let ov = &templates["overseer"]["patches"][1];
        assert_eq!(ov["directional"], json!(true));
        assert_eq!(ov["listed"], json!("forward"));
        assert_eq!(ov["see"], json!("forward"));
        assert_eq!(ov["act"], json!("off"));
        let ct = &templates["contains"]["patches"][1];
        assert_eq!(ct["arity"], json!("pair"));
        assert_eq!(ct["directional"], json!(true));
        assert_eq!(ct["transitive"], json!(true));
        assert_eq!(ct["exclusive"], json!("from"));
        assert_eq!(ct["see"], json!("back"));
        assert_eq!(ct["act"], json!("back"));
        assert_eq!(ct["side"], json!("back"));
        assert_eq!(ct["posts"], json!("forward"));
        let other: Value = serde_json::from_str(&relation_templates("other")).unwrap();
        assert_ne!(other["dual"]["id"], templates["dual"]["id"]);
    }

    #[test]
    fn needs_for_ops_uses_prefix_context_and_explicit_enabled_caps() {
        let account = "0190a000-0000-7000-8000-00000000acc1";
        let contains_ty = crate::identity::contains_type_id(account);
        let legacy_row = crate::identity::legacy_contains_id(account, "m1");
        let hlc = |t: u64| format!("{t:012x}-0000-00000001");
        let op = |id: &str, kind: &str, entity: Option<&str>, v: u32, t: u64, payload: Value| -> Value {
            let mut o = json!({
                "id": id, "kind": kind, "v": v, "scope": format!("account:{account}"),
                "hlc": hlc(t), "device_at": t as i64, "payload": payload
            });
            if let Some(e) = entity {
                o["entity_id"] = json!(e);
            }
            o
        };
        let run = |prefix: Value, ops: Value, caps: Value| -> Result<Value, String> {
            let out = needs_for_ops(&prefix.to_string(), &ops.to_string(), &caps.to_string())?;
            serde_json::from_str(&out).map_err(|e| e.to_string())
        };
        let all = json!(["seal1", "ident1", "ident2", "ident4"]);
        let create = op(
            "0190a000-0000-7000-8000-000000000001",
            "relationship.set",
            Some(&legacy_row),
            2,
            1000,
            json!({
                "form": "v2", "type_id": contains_ty,
                "ends": [
                    {"role": "from", "kind": "member", "id": "m1"},
                    {"role": "to", "kind": "group", "id": "g1"}
                ]
            }),
        );
        let sparse = op(
            "0190a000-0000-7000-8000-000000000002",
            "relationship.set",
            Some(&legacy_row),
            2,
            1010,
            json!({"form": "v2", "see": "forward"}),
        );
        assert_eq!(
            run(json!([create.clone()]), json!([sparse.clone()]), all.clone()).unwrap(),
            json!(["ident1"]),
            "prefix context gives the sparse override its type_id"
        );
        assert_eq!(
            run(json!([]), json!([sparse.clone()]), all.clone()).unwrap(),
            json!(["ident4"]),
            "without the prefix a sparse effect fails safe to ident4"
        );
        assert_eq!(
            run(json!([]), json!([sparse.clone(), create.clone()]), all.clone()).unwrap(),
            json!(["ident1"]),
            "out-of-order patches in one array agree"
        );
        assert_eq!(
            run(json!([create.clone()]), json!([sparse]), json!([])).unwrap(),
            json!([]),
            "an older writable server with no capability acknowledgement enables nothing"
        );

        let (dual_id, patches) = crate::identity::template_patches(account, "dual").unwrap();
        let dual1 =
            op("0190a000-0000-7000-8000-000000000011", "reltype.set", Some(&dual_id), 1, 1060, patches[0].clone());
        let dual2 =
            op("0190a000-0000-7000-8000-000000000012", "reltype.set", Some(&dual_id), 2, 1061, patches[1].clone());
        assert_eq!(
            run(json!([]), json!([dual1.clone(), dual2.clone()]), json!(["ident4"])).unwrap(),
            json!(["ident4"])
        );
        assert_eq!(
            run(json!([]), json!([dual1.clone(), dual2]), json!(["seal1", "ident2"])).unwrap(),
            json!([]),
            "filtered enabled caps hide an unsupported capability"
        );
        let lim = op(
            "0190a000-0000-7000-8000-000000000013",
            "pref.set",
            None,
            1,
            1070,
            json!({"device": "", "key": "identity.limit", "value": 4}),
        );
        assert_eq!(run(json!([]), json!([lim.clone()]), json!(["ident1", "ident4"])).unwrap(), json!(["ident1"]));
        assert_eq!(run(json!([]), json!([lim]), json!([])).unwrap(), json!([]));
        assert!(needs_for_ops("not json", "[]", "[]").is_err());
        assert!(needs_for_ops("[]", "not json", "[]").is_err());
        assert!(needs_for_ops("[]", "[]", "\"ident4\"").is_err());
    }
}

#[test]
fn emoji_valid_name_delegates_to_core_rule() {
    assert!(emoji_valid_name("ka_wave"));
    assert!(!emoji_valid_name("k"));
    assert!(!emoji_valid_name("Ka_Wave"));
    assert!(!emoji_valid_name("two-words"));
    assert!(!emoji_valid_name(&"x".repeat(33)));
}

/// A saved stage is a client's own object: it holds its channel, and whatever a newer client adds.
#[test]
fn a_stage_plan_takes_what_both_clients_send() {
    use serde_json::json;
    let items = r#"[{"id":"a","authors":["m"],"at":1,"reply_to":null},{"id":"b","authors":["n"],"at":2,"reply_to":"a"},
        {"id":"c","authors":["n"],"at":3,"reply_to":"a"}]"#;
    let plan = |definition: Value| stage_plan(items, &definition.to_string());
    // Android's StagePlan.definition for a stage not saved yet: every key, and an empty channel
    let android = json!({"channel_id": "", "selected": ["a", "c"], "unselected": "context", "only_members": null,
        "reply_depth": null, "redact_names": false, "fake_names": {"m": {"label": "B", "color": null}},
        "time": {"mode": "real"}, "blackout": {"a": [[0, 2]]},
        "render": {"style": "chorus", "theme": "auto", "width": "phone", "blur_avatars": false, "hide_counts": false}});
    // what core answered before json::from_value
    let drawn = json!({"rows": [
        {"kind": "item", "id": "a", "selected": true, "at": 1, "reply_shown": false, "blackout": [[0, 2]]},
        {"kind": "context", "ids": ["b"], "count": 1},
        {"kind": "item", "id": "c", "selected": true, "at": 3, "reply_shown": true}],
        "names": {"m": {"label": "B", "color": null}}});
    assert_eq!(serde_json::from_str::<Value>(&plan(android.clone()).unwrap()).unwrap(), drawn);
    // the web's Stage.svelte opening one it saved: the channel's id, and no keys it left out
    let web = json!({"selected": ["a", "c"], "unselected": "context", "only_members": null, "redact_names": false,
        "fake_names": {"m": {"label": "B"}}, "time": {"mode": "real"}, "blackout": {"a": [[0, 2]]},
        "render": {"style": "chorus"}, "channel_id": "0192f8c2-0000-7000-8000-0000000000c1"});
    assert_eq!(serde_json::from_str::<Value>(&plan(web).unwrap()).unwrap(), drawn);
    let mut newer = android;
    newer["made_by_a_newer_client"] = json!({"any": ["thing"]});
    assert_eq!(serde_json::from_str::<Value>(&plan(newer).unwrap()).unwrap(), drawn);
    assert_eq!(stage_plan("[]", r#"{"channel_id":"general"}"#).unwrap(), r#"{"rows":[],"names":{}}"#);
    // a front's definition, of the same Rust name, still refuses what it does not know
    let front = crate::json::from_value::<crate::front_history::Definition>(json!({"name": "n", "channel_id": ""}));
    assert!(front.unwrap_err().to_string().starts_with("unknown field `channel_id`"));
}
