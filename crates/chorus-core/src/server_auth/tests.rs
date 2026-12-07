use std::fmt::Write as _;

use serde_json::json;

use super::*;

const FIXTURES: &str = include_str!("../../../../fixtures/server_auth/bytes/v1.json");
const INSTANCE: &str = "0193a123-4567-7000-8000-000000000001";
const SUITE: SigningSuite = SigningSuite::MlDsa65;
const KEY: &str = "d1bd9cb2b68d747957230d5bdf4e714b6c8f3b5a129540979609b4faadeb25a3";

#[derive(Deserialize)]
struct Fixture {
    name: String,
    instance_id: String,
    server_auth: Value,
    op_json: String,
    canonical_hex: String,
}

fn fixtures() -> Vec<Fixture> {
    serde_json::from_str(FIXTURES).unwrap()
}

fn with_payload(payload: &str) -> Op {
    let mut op = parse_final_op(&fixtures()[0].op_json).unwrap();
    op.payload = parse_payload(payload).unwrap();
    op
}

fn encode(op: &Op) -> Result<Vec<u8>, FormatError> {
    canonical_bytes(op, INSTANCE, SUITE, Purpose::Authored, KEY)
}

#[test]
fn v1_golden_bytes_and_strict_json_roundtrip() {
    for f in fixtures() {
        let evidence = EvidenceV1::parse(&f.server_auth.to_string()).unwrap();
        assert_eq!(serde_json::to_value(&evidence).unwrap(), f.server_auth, "{}", f.name);
        let op = parse_final_op(&f.op_json).unwrap();
        let canonical =
            |op: &Op| canonical_bytes(op, &f.instance_id, evidence.suite, evidence.purpose, evidence.key_id()).unwrap();
        let bytes = canonical(&op);
        let mut got = String::new();
        for byte in &bytes {
            write!(&mut got, "{byte:02x}").unwrap();
        }
        assert_eq!(got, f.canonical_hex, "{}", f.name);
        let mut from_json = parse_final_op(&serde_json::to_string(&op).unwrap()).unwrap();
        assert_eq!(canonical(&from_json), bytes, "{}", f.name);
        from_json.seq = Some(i64::MAX);
        assert_eq!(canonical(&from_json), bytes, "{}", f.name);
        from_json.seq = None;
        assert_eq!(canonical(&from_json), bytes, "{}", f.name);
    }
}

fn combined_json(op: &str, evidence: &str) -> String {
    format!(r#"{{"server_auth":{evidence},{}"#, op.strip_prefix('{').unwrap())
}

fn read_evidenced(json: &str) -> Result<Record, FormatError> {
    parse_record(json, |_| panic!("supplied evidence must use the strict reader"))
}

#[test]
fn combined_record_relay_preserves_phase_one_canonical_bytes() {
    for f in fixtures() {
        let evidence = EvidenceV1::parse(&f.server_auth.to_string()).unwrap();
        let canonical = |op: &Op, proof: &EvidenceV1| {
            canonical_bytes(op, &f.instance_id, proof.suite, proof.purpose, proof.key_id()).unwrap()
        };
        let original = parse_final_op(&f.op_json).unwrap();
        let bytes = canonical(&original, &evidence);
        let json = combined_json(&f.op_json, &f.server_auth.to_string());
        // Recognize the same decoded field name even when an object key uses escapes.
        let json = json.replacen("server_auth", r#"server\u005fauth"#, 1);
        let record = read_evidenced(&json).unwrap();
        let relayed = serde_json::to_string(&record).unwrap();
        for record in [record, read_evidenced(&relayed).unwrap()] {
            let Record::WithEvidence(row) = record else { panic!("expected receipt for {}", f.name) };
            assert_eq!(row.evidence(), &evidence, "{}", f.name);
            assert_eq!(row.op().seq, original.seq, "{}", f.name);
            assert_eq!(canonical(row.op(), row.evidence()), bytes, "{}", f.name);
        }
    }
}

#[test]
fn combined_record_rejects_supplied_bad_proof_and_ambiguous_body() {
    let f = fixtures().remove(1);
    let evidence = f.server_auth.to_string();
    for bad in ["null", "false", "[]", "{}", "{", r#"{"v":1,"v":1}"#] {
        assert!(read_evidenced(&combined_json(&f.op_json, bad)).is_err(), "{bad}");
    }
    let json = combined_json(&f.op_json, &evidence);
    let duplicate = json.replacen("{", &format!(r#"{{"server\u005fauth":{evidence},"#), 1);
    assert!(matches!(read_evidenced(&duplicate), Err(FormatError::DuplicateKey)));
    for field in [r#""v":1,"#, r#""\u0076":1,"#, r#""unknown":true,"#] {
        let invalid = json.replacen('{', &format!("{{{field}"), 1);
        assert!(read_evidenced(&invalid).is_err(), "{field}");
    }
    let duplicate_payload = json.replace(r#"{"purged":true}"#, r#"{"a":{"x":1,"\u0078":2}}"#);
    assert!(matches!(read_evidenced(&duplicate_payload), Err(FormatError::DuplicateKey)));
}

#[test]
fn combined_record_preserves_unsigned_decoder_and_fallback() {
    fn via_value(json: &str) -> serde_json::Result<Op> {
        serde_json::from_value(serde_json::from_str(json)?)
    }

    fn direct(json: &str) -> serde_json::Result<Op> {
        serde_json::from_str(json)
    }

    let f = fixtures().remove(1);
    let minimal = r#" {"id":"id","kind":"future","scope":"s","hlc":"000000000000-0000-00000000","device_at":0} "#;
    for json in [
        minimal.to_owned(),
        f.op_json.replace(r#"{"purged":true}"#, r#"{"server_auth":null,"v":1,"v":2,"n":1e-340}"#),
        f.op_json.replace(r#"{"purged":true}"#, r#"{"$serde_json::private::RawValue":"[7]"}"#),
    ] {
        for decode in [via_value, direct] {
            let record = parse_record(&json, |raw| {
                assert_eq!(raw, json);
                decode(raw)
            })
            .unwrap();
            let Record::Unsigned(op) = record else { panic!("expected unsigned op") };
            let legacy = decode(&json).unwrap();
            assert_eq!(op, legacy);
            assert_eq!(serde_json::to_string(&Record::Unsigned(op)).unwrap(), serde_json::to_string(&legacy).unwrap());
        }
    }
    // Frame decoding historically collapses repeated envelope keys through Value; direct
    // saved-op decoding rejects them. Leave that choice with the caller for unsigned input.
    let duplicate = f.op_json.replacen('{', r#"{"v":9,"#, 1);
    assert!(matches!(parse_record(&duplicate, via_value), Ok(Record::Unsigned(_))));
    assert!(parse_record(&duplicate, serde_json::from_str::<Op>).is_err());
}

#[test]
fn combined_record_keeps_independent_body_and_receipt_limits() {
    let f = fixtures().remove(1);
    let evidence = f.server_auth.to_string();
    let pad = " ".repeat(MAX_OP_JSON_BYTES - f.op_json.len());
    let json = combined_json(&format!("{}{}", f.op_json, pad), &evidence);
    assert!(read_evidenced(&json).is_ok());
    assert!(matches!(read_evidenced(&format!("{json} ")), Err(FormatError::Limit("op JSON bytes"))));

    let evidence = evidence.replacen('{', &format!("{{{}", " ".repeat(MAX_EVIDENCE_JSON_BYTES - evidence.len())), 1);
    assert!(read_evidenced(&combined_json(&f.op_json, &evidence)).is_ok());
    let oversized = evidence.replacen('{', "{ ", 1);
    assert!(matches!(
        read_evidenced(&combined_json(&f.op_json, &oversized)),
        Err(FormatError::Limit("evidence JSON bytes"))
    ));
}

#[test]
fn every_stable_field_and_signing_context_changes_the_bytes() {
    let op = parse_final_op(&fixtures()[0].op_json).unwrap();
    let expected = encode(&op).unwrap();
    type Mutation = (&'static str, fn(&mut Op));
    let changes: [Mutation; 18] = [
        ("id", |op| op.id.push('x')),
        ("kind", |op| op.kind.push('x')),
        ("v", |op| op.v -= 1),
        ("scope", |op| op.scope.push('x')),
        ("entity_id", |op| op.entity_id = None),
        ("hlc", |op| op.hlc.c -= 1),
        ("device_at", |op| op.device_at += 1),
        ("tz_offset_min", |op| op.tz_offset_min += 1),
        ("mono", |op| op.mono = Some(0)),
        ("boot_id", |op| op.boot_id = None),
        ("time_source", |op| op.time_source = TimeSource::Auto),
        ("seen_seq", |op| op.seen_seq += 1),
        ("member_id", |op| op.member_id = None),
        ("payload", |op| op.payload = Value::Null),
        ("account_id", |op| op.account_id = Some("other".into())),
        ("device_id", |op| op.device_id = Some("other".into())),
        ("occurred_at", |op| op.occurred_at = Some(0)),
        ("received_at", |op| op.received_at = Some(0)),
    ];
    for (field, change) in changes {
        let mut changed = op.clone();
        change(&mut changed);
        assert_ne!(encode(&changed).unwrap(), expected, "{field}");
    }
    let baseline = canonical_bytes(&op, INSTANCE, SUITE, Purpose::Baseline, KEY).unwrap();
    let purge = canonical_bytes(&op, INSTANCE, SUITE, Purpose::Purge, KEY).unwrap();
    assert_ne!(baseline, expected);
    assert_ne!(purge, expected);
    assert_ne!(baseline, purge);
    assert_ne!(
        canonical_bytes(&op, "0193a123-4567-7000-8000-000000000002", SUITE, Purpose::Authored, KEY).unwrap(),
        expected
    );
    assert_ne!(canonical_bytes(&op, INSTANCE, SUITE, Purpose::Authored, &"aa".repeat(32)).unwrap(), expected);
    assert!(matches!(canonical_bytes(&op, "", SUITE, Purpose::Authored, KEY), Err(FormatError::InvalidInstanceId)));
}

#[test]
fn payload_keys_are_sorted_and_array_order_and_numeric_types_are_preserved() {
    let a = with_payload(r#"{"z":[1,1.0,0.0,-0.0],"é":{"b":null,"a":true}}"#);
    let b = with_payload(r#"{"\u00e9":{"a":true,"b":null},"z":[1,1e0,0e2,-0]}"#);
    assert_eq!(encode(&a).unwrap(), encode(&b).unwrap());
    for payload in [
        r#"{"z":[1.0,1,0.0,-0.0],"é":{"b":null,"a":true}}"#,
        r#"{"z":[1,1.0,-0.0,0.0],"é":{"b":null,"a":true}}"#,
        r#"{"z":[1,1.0,0,-0.0],"é":{"b":null,"a":true}}"#,
        r#"{"z":[1,1.0,0.0,-0.0],"e\u0301":{"b":null,"a":true}}"#,
        r#"{"z":[1,1.0,0.0,-0.0],"é":{"a":true}}"#,
    ] {
        assert_ne!(encode(&a).unwrap(), encode(&with_payload(payload)).unwrap(), "{payload}");
    }
    assert_ne!(
        encode(&with_payload(r#"{"n":9007199254740993}"#)).unwrap(),
        encode(&with_payload(r#"{"n":9007199254740992}"#)).unwrap(),
    );
    assert_eq!(encode(&with_payload("null")).unwrap(), encode(&with_payload(" null ")).unwrap());
}

#[test]
fn required_final_fields_and_known_json_types_are_strict() {
    let base: Value = serde_json::from_str(&fixtures()[1].op_json).unwrap();
    for key in [
        "account_id",
        "device_id",
        "occurred_at",
        "received_at",
        "v",
        "tz_offset_min",
        "time_source",
        "seen_seq",
        "payload",
    ] {
        let mut missing = base.clone();
        missing.as_object_mut().unwrap().remove(key);
        assert!(parse_final_op(&missing.to_string()).is_err(), "{key}");
    }
    for (key, value) in [
        ("account_id", Value::Null),
        ("device_id", json!(7)),
        ("occurred_at", json!(1.0)),
        ("received_at", json!("0")),
        ("hlc", json!("00000000000A-0000-00000000")),
        ("v", json!(-1)),
        ("v", json!(4_294_967_296_u64)),
        ("tz_offset_min", json!(2_147_483_648_i64)),
        ("mono", json!(i64::MAX as u64 + 1)),
        ("boot_id", json!(false)),
        ("time_source", json!("automatic")),
        ("time_source", json!({"user": null})),
        ("account_id", json!("")),
        ("boot_id", json!("x".repeat(MAX_FIELD_BYTES + 1))),
        ("seen_seq", json!(i64::MAX as u64 + 1)),
        ("member_id", json!([])),
        ("payload", json!(1)),
        ("seq", json!("13")),
        ("future_envelope_field", Value::Null),
    ] {
        let mut malformed = base.clone();
        malformed[key] = value;
        assert!(parse_final_op(&malformed.to_string()).is_err(), "{key}");
    }
    let mut omitted = base.clone();
    for key in ["entity_id", "mono", "boot_id", "member_id"] {
        omitted.as_object_mut().unwrap().remove(key);
    }
    let strict_bytes = |data: &Value| encode(&parse_final_op(&data.to_string()).unwrap()).unwrap();
    assert_eq!(strict_bytes(&omitted), strict_bytes(&base));
    omitted["boot_id"] = json!("");
    assert_ne!(strict_bytes(&omitted), strict_bytes(&base));

    let duplicate = fixtures()[1].op_json.replacen("\"seen_seq\":0", "\"seen_seq\":0,\"seen_seq\":0", 1);
    assert!(parse_final_op(&duplicate).is_err());
    assert!(matches!(parse_final_op("[]"), Err(FormatError::ObjectRequired("op body"))));
}

#[test]
fn typed_input_must_have_final_stamps_and_preserve_clock_width() {
    let base = parse_final_op(&fixtures()[1].op_json).unwrap();
    for field in ["account_id", "device_id", "occurred_at", "received_at"] {
        let mut op = base.clone();
        match field {
            "account_id" => op.account_id = None,
            "device_id" => op.device_id = Some(String::new()),
            "occurred_at" => op.occurred_at = None,
            "received_at" => op.received_at = None,
            _ => unreachable!(),
        }
        assert!(matches!(encode(&op), Err(FormatError::MissingStamp(name)) if name == field));
    }
    let mut op = base;
    op.hlc.pt = 1 << 48;
    assert!(matches!(encode(&op), Err(FormatError::InvalidHlc)));
    assert!(matches!(parse_stored_clock("broken", "auto"), Err(FormatError::InvalidHlc)));
    assert!(matches!(parse_stored_clock("000000000000-0000-00000000", "broken"), Err(FormatError::InvalidTimeSource)));
}

#[test]
fn payload_rejects_unrepresentable_or_ambiguous_input() {
    for text in ["18446744073709551616", "-9223372036854775809"] {
        assert!(matches!(parse_payload(&format!("{{\"n\":{text}}}")), Err(FormatError::IntegerOutOfRange)));
    }
    for text in ["1e309", "-1e309", "1e-999", "-1e-999"] {
        assert!(matches!(parse_payload(&format!("{{\"n\":{text}}}")), Err(FormatError::FloatOutOfRange)));
    }
    for json in [r#"{"a":{"k":1,"\u006b":2}}"#, r#"{"s":"\ud800"}"#, r#"{"n":01}"#, r#"{"n":}"#, "{}{}"] {
        assert!(parse_payload(json).is_err(), "{json}");
    }
    let op = with_payload(r#"{"n":2.2250738585072012e-308,"f":0.30000000000000004}"#);
    let roundtrip = parse_final_op(&serde_json::to_string(&op).unwrap()).unwrap();
    assert_eq!(encode(&op).unwrap(), encode(&roundtrip).unwrap());
}

#[test]
fn enforces_envelope_and_payload_limits() {
    let mut op = with_payload("null");
    op.boot_id = Some("x".repeat(MAX_FIELD_BYTES));
    assert!(encode(&op).is_ok());
    op.boot_id.as_mut().unwrap().push('x');
    assert!(matches!(encode(&op), Err(FormatError::Limit(_))));

    let payload = format!(r#"{{"x":"{}"}}"#, "a".repeat(MAX_PAYLOAD_BYTES - 8));
    assert_eq!(payload.len(), MAX_PAYLOAD_BYTES);
    assert!(encode(&with_payload(&payload)).is_ok());
    assert!(matches!(parse_payload(&format!("{payload} ")), Err(FormatError::Limit(_))));
    let mut typed = with_payload(&payload);
    typed.payload["x"] = json!("a".repeat(MAX_PAYLOAD_BYTES - 7));
    assert!(matches!(encode(&typed), Err(FormatError::Limit(_))));

    let nested = |arrays| format!("{{\"x\":{}null{}}}", "[".repeat(arrays), "]".repeat(arrays));
    assert!(encode(&with_payload(&nested(MAX_PAYLOAD_DEPTH - 1))).is_ok());
    assert!(matches!(parse_payload(&nested(MAX_PAYLOAD_DEPTH)), Err(FormatError::Limit("payload depth"))));
    assert!(matches!(parse_final_op(&" ".repeat(MAX_OP_JSON_BYTES + 1)), Err(FormatError::Limit("op JSON bytes"))));
}

#[test]
fn evidence_shape_rejects_unknown_and_noncanonical_forms() {
    let receipt = fixtures().remove(0).server_auth;
    for (key, value) in [
        ("v", json!(2)),
        ("v", json!(1.0)),
        ("purpose", json!("other")),
        ("purpose", json!({"authored": null})),
        ("suite", json!("p-256")),
        ("suite", json!("ml-dsa-87")),
        ("suite", json!({"ml-dsa-65": null})),
        ("key_id", json!(KEY.to_uppercase())),
        ("key_id", json!(&KEY[..63])),
        ("signature", json!("A".repeat(4411))),
        ("signature", json!("A".repeat(4413))),
        ("signature", json!(format!("{}=", "A".repeat(4411)))),
        ("signature", json!(format!("+{}", "A".repeat(4411)))),
        ("extra", Value::Null),
    ] {
        let mut evidence = receipt.clone();
        evidence[key] = value;
        assert!(EvidenceV1::parse(&evidence.to_string()).is_err(), "{key}");
    }
    let evidence = EvidenceV1::parse(&receipt.to_string()).unwrap();
    assert_eq!(evidence.signature(), "A".repeat(4412));
    let mut missing_suite = receipt.clone();
    missing_suite.as_object_mut().unwrap().remove("suite");
    assert!(EvidenceV1::parse(&missing_suite.to_string()).is_err());
    let duplicate_suite =
        receipt.to_string().replacen(r#""suite":"ml-dsa-65""#, r#""suite":"ml-dsa-65","\u0073uite":"ml-dsa-65""#, 1);
    assert!(EvidenceV1::parse(&duplicate_suite).is_err());
    let padded = format!("{}{}", " ".repeat(MAX_EVIDENCE_JSON_BYTES - receipt.to_string().len()), receipt);
    assert!(EvidenceV1::parse(&padded).is_ok());
    assert!(matches!(EvidenceV1::parse(&format!("{padded} ")), Err(FormatError::Limit(_))));
    assert!(EvidenceV1::parse("null").is_err());
    let array = json!([1, "ml-dsa-65", "authored", evidence.key_id(), evidence.signature()]);
    assert!(matches!(EvidenceV1::parse(&array.to_string()), Err(FormatError::ObjectRequired("evidence"))));
    let duplicate = receipt.to_string().replacen("\"v\":1", "\"v\":1,\"v\":1", 1);
    assert!(EvidenceV1::parse(&duplicate).is_err());
}

#[test]
fn signing_suite_fingerprints_canonical_public_key_bytes() {
    let key: Vec<_> = (0..=255u8).cycle().take(1952).collect();
    assert_eq!(SUITE.key_id(&key).unwrap(), KEY);
    assert!(matches!(SUITE.key_id(&key[1..]), Err(FormatError::InvalidPublicKeyLength)));
    let mut changed = key;
    changed[0] ^= 1;
    assert_ne!(SUITE.key_id(&changed).unwrap(), KEY);
}

#[test]
fn strict_payload_treats_serde_private_keys_as_ordinary_data() {
    for payload in
        [r#"{"$serde_json::private::RawValue":"[7]","z":1}"#, r#"{"z":1,"$serde_json::private::RawValue":"[7]"}"#]
    {
        let key = "$serde_json::private::RawValue";
        assert_eq!(parse_payload(payload).unwrap()[key], "[7]");
        let nested = format!("{{\"x\":{payload}}}");
        assert_eq!(parse_payload(&nested).unwrap()["x"][key], "[7]");
        let fixture = fixtures().remove(1);
        let envelope = fixture.op_json.replace(r#"{"purged":true}"#, &nested);
        assert_eq!(parse_final_op(&envelope).unwrap().payload["x"][key], "[7]");
    }
}

#[test]
fn decoder_rejects_compact_growth_and_typed_canonical_growth() {
    let growth = format!(r#"{{"s":"{}","n":1e1}}"#, "x".repeat(MAX_PAYLOAD_BYTES - 16));
    assert_eq!(growth.len(), MAX_PAYLOAD_BYTES);
    assert!(matches!(parse_payload(&growth), Err(FormatError::Limit("compact payload JSON bytes"))));
    let fixture = fixtures().remove(1);
    let envelope = fixture.op_json.replace(r#"{"purged":true}"#, &growth);
    assert!(matches!(parse_final_op(&envelope), Err(FormatError::Limit("compact payload JSON bytes"))));
    let mut op = with_payload("{}");
    op.payload["values"] = Value::Array(vec![json!(0); MAX_CANONICAL_PAYLOAD_BYTES / 10]);
    assert!(matches!(encode(&op), Err(FormatError::Limit("canonical payload bytes"))));
}

/// D-488 phase 2C item 4: a new copy under the same id is classified by body and by receipt
/// separately, and the body comparison agrees with the canonical bytes on the numeric boundaries:
/// integer versus float tags, signed zero, the full u64 range, a subnormal, member order and
/// unknown keys.
#[test]
fn copy_change_tells_body_from_receipt_and_agrees_with_the_canonical_bytes() {
    let pairs = [
        (r#"{"n":1}"#, r#"{"n":1.0}"#),
        (r#"{"n":0}"#, r#"{"n":0.0}"#),
        (r#"{"n":0.0}"#, r#"{"n":-0.0}"#),
        (r#"{"n":-0}"#, r#"{"n":0}"#),
        (r#"{"n":-0}"#, r#"{"n":-0.0}"#),
        (r#"{"n":18446744073709551615}"#, r#"{"n":18446744073709551614}"#),
        (r#"{"n":9007199254740993}"#, r#"{"n":9007199254740992}"#),
        (r#"{"n":5e-324}"#, r#"{"n":0.0}"#),
        (r#"{"n":1.0}"#, r#"{"n":1.00}"#),
        (r#"{"a":1,"b":[2,{"c":null}]}"#, r#"{"b":[2,{"c":null}],"a":1}"#),
        (r#"{"a":1}"#, r#"{"a":1,"unknown":null}"#),
        (r#"{"a":[1,2]}"#, r#"{"a":[2,1]}"#),
    ];
    for (a, b) in pairs {
        let (x, y) = (with_payload(a), with_payload(b));
        let same_bytes = encode(&x).unwrap() == encode(&y).unwrap();
        let change = Record::Unsigned(x.clone()).change_to(&Record::Unsigned(y.clone()));
        assert_eq!(change == CopyChange::Same, same_bytes, "{a} vs {b}");
        assert_eq!(change, if same_bytes { CopyChange::Same } else { CopyChange::Body }, "{a} vs {b}");
    }
    let differ = |a: &str, b: &str| encode(&with_payload(a)).unwrap() != encode(&with_payload(b)).unwrap();
    assert!(differ(r#"{"n":1}"#, r#"{"n":1.0}"#) && differ(r#"{"n":0.0}"#, r#"{"n":-0.0}"#));

    let body = with_payload(r#"{"n":0.0}"#);
    let signed = test_record(body.clone(), false);
    let refreshed = test_record(body.clone(), true);
    let unsigned = Record::Unsigned(body.clone());
    assert_eq!(signed.change_to(&signed.clone()), CopyChange::Same);
    assert_eq!(signed.change_to(&refreshed), CopyChange::Evidence, "a receipt refresh alone");
    assert_eq!(unsigned.change_to(&signed), CopyChange::Evidence, "a receipt gained");
    assert_eq!(signed.change_to(&unsigned), CopyChange::Evidence, "a receipt lost");
    let negative = test_record(with_payload(r#"{"n":-0.0}"#), true);
    let negative_same_receipt = test_record(with_payload(r#"{"n":-0.0}"#), false);
    assert_eq!(signed, negative_same_receipt, "why: the derived == misses the signed zero");
    assert_eq!(signed.change_to(&negative_same_receipt), CopyChange::Body);
    assert_eq!(signed.change_to(&negative), CopyChange::Body, "a body change wins over a receipt change");
    let mut stamped = signed.clone();
    stamped.set_local_seq(Some(7));
    assert_eq!(signed.change_to(&stamped), CopyChange::Body, "the local seq is part of the copy");
}
