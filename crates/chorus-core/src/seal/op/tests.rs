use super::*;
use serde_json::json;

const KEY: [u8; 32] = [0x11; 32];

fn parts<'a>(kind: &'a str, scope: &'a str, entity: Option<&'a str>, payload: &'a Value) -> OpParts<'a> {
    OpParts { kind, scope: Some(scope), entity_id: entity, account_id: Some("acc"), event_id: Some("op_1"), payload }
}

/// Seal every slot under one key, with nonces derived from the slot's position (§3.2: the
/// caller supplies them). The slot carries the value's canonical JSON text unpadded and
/// `cipher::seal_k` pads it once (§3.4), so the ciphertext covers exactly `slot.canonical`.
fn seal_all(slots: &[Slot]) -> Vec<(String, Value)> {
    slots
        .iter()
        .enumerate()
        .map(|(i, slot)| {
            let nonce = [i as u8 + 1; 12];
            let env = cipher::seal_k(&KEY, &nonce, &slot.ad, &slot.canonical).expect("a test key seals");
            (slot.path.clone(), env.to_value())
        })
        .collect()
}

fn resolve_all(_rule: KeyRule, _field: Option<&'static str>, _kids: &[[u8; 16]]) -> Vec<[u8; 32]> {
    vec![KEY]
}

/// A message with `n` quote items: 2n + 2 sealed fields, each sharing the same bound values.
fn quote_message(n: usize, attachments: Vec<Value>) -> Value {
    let items: Vec<Value> = (0..n)
        .map(|i| {
            json!({"message_id": format!("q{i}"), "authors": ["m1"], "occurred_at": "1",
                   "text": "x", "entities": []})
        })
        .collect();
    json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"attachments":attachments,
           "quote":{"message_id":"q0","items":items}})
}

/// A well-formed `k` envelope, as a sender's record carries one at a sealed path: only the
/// reader's per-field work matters here, not what it opens.
fn any_envelope() -> Value {
    json!({"$s":1,"c":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
           "k":super::super::enc::b64(&[0x33;16]),"n":"AAAAAAAAAAAAAAAA"})
}

/// `payload` with a well-formed envelope at every sealed path of a message: the shape a reader
/// meets once the sender has sealed the op, so `open_plan` resolves each field's coordinates and
/// bound values instead of stopping at `must_seal` (R10).
fn sealed_everywhere(payload: &Value) -> Value {
    let classified = classes::classify("message.send", payload).expect("a known kind");
    let mut sealed = payload.clone();
    for (path, _) in &classified.sealed {
        let segments = classified.segments(path).expect("a classified path");
        let index = IdIndex::new(&sealed);
        assert!(set(&mut sealed, segments, any_envelope(), &index));
    }
    sealed
}

#[test]
fn opening_classifies_the_payload_once_however_many_fields_it_has() {
    // A1: opening used to reclassify the whole payload for every sealed field, so N quote items
    // cost N complete classifications before the first tag was checked.
    let mut counts = Vec::new();
    for n in [2usize, 4, 8] {
        let payload = quote_message(n, Vec::new());
        classes::tests_counter::reset();
        let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &payload), None);
        assert_eq!(planned.failures.len(), 2 * n + 2, "{:?}", planned.failures);
        counts.push(classes::tests_counter::get());
    }
    assert_eq!(counts, vec![1, 1, 1], "one classification per op, not one per field");
    // R10: with valid envelopes at every sealed path the reader resolves each field's
    // coordinates and bound values, so a reader that classified the payload per field instead of
    // once is a count this fails; the plaintext case above never reaches those calls.
    let mut sealed_counts = Vec::new();
    for n in [2usize, 4, 8] {
        let sealed = sealed_everywhere(&quote_message(n, Vec::new()));
        classes::tests_counter::reset();
        let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &sealed), None);
        assert_eq!(planned.slots.len(), 2 * n + 2, "{:?}", planned.failures);
        sealed_counts.push(classes::tests_counter::get());
    }
    assert_eq!(sealed_counts, vec![1, 1, 1], "one classification through the read path too");
    // planning one record classifies it once too
    let payload = quote_message(8, Vec::new());
    classes::tests_counter::reset();
    assert!(plan(parts("message.send", "space:s1", Some("m1"), &payload), None).is_ok());
    assert_eq!(classes::tests_counter::get(), 1);
    // F3: resolving a path must not rescan an id-addressed array per field. `poll.options` is
    // id-addressed, so `n` options are `n` sealed paths through one array: the visits an `Id`
    // segment makes are linear in the payload (one per element as the index is built, one per
    // lookup), and a per-slot scan costs n × n.
    let mut visits = Vec::new();
    for n in [4usize, 8, 16] {
        let payload = poll_message(n);
        classes::tests_counter::reset();
        tests_counter::reset();
        let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &payload), None);
        assert_eq!(planned.failures.len(), n + 3, "{:?}", planned.failures);
        visits.push(tests_counter::id_visits());
        assert!(tests_counter::id_visits() <= 4 * n + 10, "{n} options: {} visits", tests_counter::id_visits());
    }
    assert!(visits[2] <= 2 * visits[1] && visits[1] <= 2 * visits[0], "linear, not squared: {visits:?}");
    // R5: the classifier's duplicate-id check is work on the same path, not only the resolution
    // after it. Scanning every earlier id is N(N−1)/2 comparisons; the sorted set the classifier
    // now keeps is about N log N, and the count is every comparison it makes.
    let mut compares = Vec::new();
    for n in [8usize, 16, 32, 64] {
        let payload = poll_message(n);
        classes::tests_counter::reset();
        assert!(plan(parts("message.send", "space:s1", Some("m1"), &payload), None).is_ok());
        let count = classes::tests_counter::id_comparisons();
        // every element is named at least once, and the set names it in O(log n) comparisons
        assert!(count + 1 >= n, "{n} options: {count} id comparisons is too few to have named them");
        assert!(count <= 12 * n, "{n} options: {count} id comparisons");
        compares.push(count);
    }
    // doubling the array at most triples the work; a quadratic scan would quadruple it
    for pair in compares.windows(2) {
        assert!(pair[1] <= 3 * pair[0], "not n log n: {compares:?}");
    }
}

/// A message with `n` poll options, each with a sealed `text`: `n` sealed paths through one
/// id-addressed array.
fn poll_message(n: usize) -> Value {
    let options: Vec<Value> = (0..n).map(|i| json!({"id": format!("o{i}"), "text": "x"})).collect();
    json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
           "poll":{"question":"q","multiple":false,"options":options}})
}

#[test]
fn an_op_past_the_payload_cap_is_refused_before_any_per_field_work() {
    // F3: 256 KiB is the payload size `op::validate` lets the server store, and the only bound a
    // hostile record was missing. The reader refuses a bigger op as one bad_input before it
    // classifies, resolves or builds anything, so its cost follows the size the server accepts.
    let over = json!({"channel_id":"ch1","authors":["m1"],
        "text":"x".repeat(crate::op::MAX_PAYLOAD_BYTES),"entities":[]});
    classes::tests_counter::reset();
    let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &over), None);
    assert!(planned.slots.is_empty());
    assert_eq!(planned.failures, vec![(String::new(), "bad_input")]);
    assert_eq!(classes::tests_counter::get(), 0, "the cap is checked before the first classification");
    let failures = open(parts("message.send", "space:s1", Some("m1"), &over), None, |_, _, _| {
        panic!("a terminal refusal must not ask for keys")
    })
    .unwrap_err();
    assert_eq!(failures, vec![(String::new(), "bad_input")]);
    assert_eq!(classes::tests_counter::get(), 0, "the public opener must not classify a terminal refusal");

    // the server's keyless check too: §8.3 refuses the record before any field is read, so `check`
    // asks `accept` directly rather than classifying first (laneB E1 r6 review finding 3)
    assert_eq!(check("message.send", &over), vec![(String::new(), "bad_input")]);
    assert_eq!(classes::tests_counter::get(), 0, "check refuses past the cap before it classifies");
    assert!(
        open_finish(parts("message.send", "space:s1", Some("m1"), &over), None, &[]).is_err(),
        "the refill boundary refuses it too"
    );

    // one well under the cap is still classified, so the cap is not off by a payload
    let under = json!({"channel_id":"ch1","authors":["m1"],
        "text":"x".repeat(crate::op::MAX_PAYLOAD_BYTES - 500),"entities":[]});
    let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &under), None);
    assert!(planned.failures.iter().all(|(_, code)| *code == "must_seal"), "{:?}", planned.failures);
}

#[test]
fn public_open_classifies_a_successful_record_once() {
    let plain = quote_message(4, Vec::new());
    let input = parts("message.send", "space:s1", Some("m1"), &plain);
    let planned = plan(input, None).unwrap();
    let sealed = finish(input, None, &planned.input, &seal_all(&planned)).unwrap();
    classes::tests_counter::reset();
    let opened = open(parts("message.send", "space:s1", Some("m1"), &sealed), None, resolve_all).unwrap();
    assert_eq!(opened.op, plain);
    assert_eq!(classes::tests_counter::get(), 1);
}

#[test]
fn copied_children_share_a_snapshot_binding_even_when_the_parent_is_invalid() {
    for valid in [true, false] {
        for rows in [1usize, 12] {
            let attachments: Vec<_> = (0..rows)
                .map(|i| json!({"id": format!("a{i}"), "filename": any_envelope(), "mime": any_envelope()}))
                .collect();
            let payload = json!({
                "channel_id": "ch1",
                "quote": {"items": [{
                    "message_id": "m0",
                    "authors": ["m".repeat(30_000)],
                    "occurred_at": if valid { json!(1) } else { json!(true) },
                    "text": any_envelope(),
                    "attachments": attachments,
                }]},
            });
            classes::tests_counter::take_copy_parents();
            let op = parts("message.send", "space:s1", Some("m1"), &payload);
            let read = open_plan(op, None);
            assert_eq!(classes::tests_counter::take_copy_parents(), 1, "{rows} copies, valid={valid}");
            let fields = 2 * rows + 1;
            assert_eq!(read.slots.len(), if valid { fields } else { 0 });
            assert_eq!(read.failures.len(), if valid { 0 } else { fields });
            if valid {
                let mut pending = payload.clone();
                pending["quote"]["items"][0]["text"] = json!("newly sealed");
                let retry = OpParts { payload: &pending, ..op };
                let planned = plan(retry, None).unwrap();
                assert_eq!(classes::tests_counter::take_copy_parents(), 1);
                assert!(finish(retry, None, &planned.input, &seal_all(&planned)).is_ok());
                assert_eq!(classes::tests_counter::take_copy_parents(), 1);
            }
        }
    }
}

#[test]
fn finish_preflights_both_payloads_before_digest_serialization() {
    let original = json!({"channel_id": "ch1", "authors": ["m1"]});
    let edited = json!({"message_id": "m1", "text": "new"});
    let creator = classes::Created { account_id: "acc", payload: &original };
    let op = parts("message.edit", "space:s1", Some("m1"), &edited);
    let planned = plan(op, Some(creator)).unwrap();
    assert_eq!(plan_input(op, Some(creator)).unwrap(), planned.input);
    let deep = (0..OP_DEPTH).fold(Value::Null, |value, _| Value::Array(vec![value]));
    let large = json!({"text": "x".repeat(crate::op::MAX_PAYLOAD_BYTES)});
    for rejected in [&deep, &large] {
        tests_counter::take_plan_digests();
        let changed_op = OpParts { payload: rejected, ..op };
        let changed_creator = classes::Created { payload: rejected, ..creator };
        for error in [
            finish(changed_op, Some(creator), &planned.input, &[]).unwrap_err(),
            finish(op, Some(changed_creator), &planned.input, &[]).unwrap_err(),
        ] {
            assert!(error.contains("payload"), "{error}");
        }
        assert_eq!(tests_counter::take_plan_digests(), 0);
    }
    assert!(finish(op, Some(creator), &planned.input, &seal_all(&planned)).is_ok());
    assert_eq!(tests_counter::take_plan_digests(), 1);
}

#[test]
fn a_rejected_bound_value_copies_none_of_the_shared_binding() {
    // R4: every field of a message binds the whole `attachments` list. A quote item whose
    // `occurred_at` is not a bound value (a bool) is refused per field, and copying the shared
    // list into each such field before the refusal is field-count × list-size work that no tag
    // ever follows. The extra bindings are validated first and the shared list is measured by
    // reference, so a refused field copies nothing.
    let long: Vec<Value> = (0..5_000).map(|i| json!(format!("att_{i:05}"))).collect();
    let items: Vec<Value> = (0..20)
        .map(|i| {
            json!({"message_id": format!("q{i}"), "authors": ["m1"], "occurred_at": true,
                   "text": "x", "entities": []})
        })
        .collect();
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "attachments":long,"quote":{"message_id":"q0","items":items}});
    // a sealed record: every sealed path holds a well-formed envelope, so the reader reaches the
    // bound values of each field instead of stopping at `must_seal`
    let sealed = sealed_everywhere(&payload);
    // one copy of the shared binding, as an accepting field's slot holds it: §3.3's order puts
    // the shared values first, so the leading run that is not a quote value is the whole list
    let accepting = quote_message(20, long.clone());
    let slots = plan(parts("message.send", "space:s1", Some("m1"), &accepting), None).unwrap();
    let common_bytes: usize = slots[0]
        .bound
        .iter()
        .take_while(|(name, _)| !name.starts_with("quote."))
        .map(|(name, value)| name.len() + value.len())
        .sum();
    assert!(common_bytes > 50_000, "the shared list is long: {common_bytes}");
    tests_counter::reset();
    let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &sealed), None);
    assert_eq!(planned.slots.len(), 2, "{:?}", planned.slots);
    assert_eq!(planned.failures.len(), 40, "{:?}", planned.failures);
    assert!(planned.failures.iter().all(|(_, code)| *code == "bad_input"), "{:?}", planned.failures);
    assert_eq!(
        tests_counter::copied_bytes(),
        2 * common_bytes,
        "only the two fields that accept the binding copy it, not the 40 refused ones"
    );
    // the same through the public opener: still two copies, and the failures are the plan's
    tests_counter::reset();
    let failures = open(parts("message.send", "space:s1", Some("m1"), &sealed), None, resolve_all).unwrap_err();
    assert_eq!(failures.len(), 40, "{failures:?}");
    assert_eq!(tests_counter::copied_bytes(), 2 * common_bytes);
    // a record whose quote values are all bound copies it for every field, so the counter is live
    tests_counter::reset();
    let slots = plan(parts("message.send", "space:s1", Some("m1"), &accepting), None).unwrap();
    assert_eq!(slots.len(), 42);
    assert_eq!(tests_counter::copied_bytes(), 42 * common_bytes);
}

#[test]
fn a_record_whose_associated_data_expands_past_the_cap_is_refused_before_it_is_built() {
    // A2: every field of a message binds the whole attachment list. 200 fields over a list of
    // 5 000 ids would build tens of megabytes of AD, so the plan is refused as one bad_input
    // from lengths alone; the same record with a short list plans normally.
    let long: Vec<Value> = (0..5_000).map(|i| json!(format!("att_{i:05}"))).collect();
    let hostile = quote_message(200, long);
    // a sealed record: every sealed path holds an envelope, as a hostile sender's would
    let classified = classes::classify("message.send", &hostile).unwrap();
    let envelope = json!({"$s":1,"c":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                          "k":super::super::enc::b64(&[0x33;16]),"n":"AAAAAAAAAAAAAAAA"});
    let mut sealed = hostile.clone();
    for (path, _) in &classified.sealed {
        let segments = classified.segments(path).unwrap();
        let index = IdIndex::new(&sealed);
        assert!(set(&mut sealed, segments, envelope.clone(), &index));
    }
    classes::tests_counter::reset();
    let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &sealed), None);
    assert!(planned.slots.is_empty(), "no slot is built past the cap");
    assert_eq!(planned.failures, vec![(String::new(), "bad_input")]);
    assert_eq!(classes::tests_counter::get(), 1);
    let err = plan(parts("message.send", "space:s1", Some("m1"), &hostile), None).unwrap_err();
    assert!(err.contains("associated data"), "{err}");

    let small = quote_message(2, (0..3).map(|i| json!(format!("att_{i}"))).collect());
    assert!(plan(parts("message.send", "space:s1", Some("m1"), &small), None).is_ok());
    let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &small), None);
    assert!(planned.failures.iter().all(|(_, code)| *code == "must_seal"), "{:?}", planned.failures);
}

/// The size of a payload as the server measures it (`op::validate`).
fn wire_len(payload: &Value) -> usize {
    serde_json::to_vec(payload).unwrap().len()
}

#[test]
fn a_writer_never_returns_a_record_past_the_payload_cap() {
    // laneB E1 r5 review finding 1: sealing grows a record (padding, tag, base64url, envelope),
    // and neither plan nor finish measured the result, so a 200 KB text planned and finished
    // into a record every reader refuses as one `bad_input` (§8.3, the 256 KiB `op::validate`
    // accepts). Plan now refuses from the smallest envelope each slot can become.
    let message = |len: usize| json!({"channel_id":"ch1","authors":["m1"],"text":"x".repeat(len),"entities":[]});
    let big = message(200_000);
    assert!(wire_len(&big) < crate::op::MAX_PAYLOAD_BYTES, "under the cap as plaintext");
    let err = plan(parts("message.send", "space:s1", Some("m1"), &big), None).map(|p| p.len()).unwrap_err();
    assert!(err.contains("bad_input") && err.contains("256 KiB"), "{err}");
    // the control: 150 KB plans, finishes within the cap and opens
    let small = message(150_000);
    let slots = plan(parts("message.send", "space:s1", Some("m1"), &small), None).unwrap();
    let sealed = finish(
        parts("message.send", "space:s1", Some("m1"), &small),
        None,
        &plan_input(parts("message.send", "space:s1", Some("m1"), &small), None).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    assert!(wire_len(&sealed) <= crate::op::MAX_PAYLOAD_BYTES);
    let opened = open(parts("message.send", "space:s1", Some("m1"), &sealed), None, resolve_all).unwrap();
    assert_eq!(opened.op, small);

    // finish measures exactly: a `w` envelope is larger than the `k` one plan counts, so a
    // display name whose `k` record just fits is refused once sealed for eighty audiences
    let member = |len: usize| json!({"display_name":"x".repeat(len),"visibility":{"mode":"friends"}});
    let fits = (180_000..200_000)
        .step_by(512)
        .filter(|len| plan(parts("member.set", "account:acc", Some("mem1"), &member(*len)), None).is_ok())
        .max()
        .expect("a display name that plans");
    let payload = member(fits);
    let slots = plan(parts("member.set", "account:acc", Some("mem1"), &payload), None).unwrap();
    let as_k = finish(
        parts("member.set", "account:acc", Some("mem1"), &payload),
        None,
        &plan_input(parts("member.set", "account:acc", Some("mem1"), &payload), None).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    assert!(wire_len(&as_k) <= crate::op::MAX_PAYLOAD_BYTES);
    let keys: Vec<[u8; 32]> = (0..80u8).map(|i| [i.wrapping_add(0x40); 32]).collect();
    let nonces: Vec<[u8; 12]> = (0..80u8).map(|i| [i; 12]).collect();
    let audiences: Vec<cipher::Audience<'_>> =
        keys.iter().zip(&nonces).map(|(key, wrap_nonce)| cipher::Audience { key, wrap_nonce }).collect();
    let wrapped: Vec<(String, Value)> = slots
        .iter()
        .map(|slot| {
            let env = cipher::seal_w(&KEY, &[9; 12], &audiences, &slot.ad, &slot.canonical).unwrap();
            (slot.path.clone(), env.to_value())
        })
        .collect();
    let err = finish(
        parts("member.set", "account:acc", Some("mem1"), &payload),
        None,
        &plan_input(parts("member.set", "account:acc", Some("mem1"), &payload), None).unwrap(),
        &wrapped,
    )
    .unwrap_err();
    assert!(err.contains("bad_input") && err.contains("256 KiB"), "{err}");
}

#[test]
fn finish_refuses_an_op_that_is_not_the_one_planned() {
    // laneB E1 r5 review finding 3: `finish` took no op parts, so a caller that planned
    // `attachments: ["a1"]` and added "a2" before finishing got a record whose every envelope
    // binds the old list; every reader fails it `open_failed`. The plan's digest is checked now.
    let planned = json!({"channel_id":"ch1","authors":["m1"],"attachments":["a1"],"text":"hi","entities":[]});
    let op = parts("message.send", "space:s1", Some("m1"), &planned);
    let slots = plan(op, None).unwrap();
    let envelopes = seal_all(&slots);
    let mut grown = planned.clone();
    grown["attachments"] = json!(["a1", "a2"]);
    let err =
        finish(parts("message.send", "space:s1", Some("m1"), &grown), None, &slots.input, &envelopes).unwrap_err();
    assert!(err.contains("not the one planned"), "{err}");
    // another row, another account or another creating op is another op too
    let moved = parts("message.send", "space:s1", Some("m2"), &planned);
    assert!(finish(moved, None, &slots.input, &envelopes).is_err());
    let other = OpParts { account_id: Some("acc_other"), ..op };
    assert!(finish(other, None, &slots.input, &envelopes).is_err());
    let creating = json!({"channel_id":"ch1","authors":["m1"],"text":"x","entities":[]});
    let creator = classes::Created { account_id: "acc", payload: &creating };
    assert!(finish(op, Some(creator), &slots.input, &envelopes).is_err());
    // the op that was planned finishes and opens
    let sealed = finish(op, None, &slots.input, &envelopes).unwrap();
    assert_eq!(open(parts("message.send", "space:s1", Some("m1"), &sealed), None, resolve_all).unwrap().op, planned);
}

#[test]
fn the_refill_never_returns_a_record_a_writer_refuses() {
    // laneB E1 fix-r6 item 2: the refill is a writer exit too. Its output is the plaintext
    // record a device plans again (a reseal starts from it), so an opened value that looks
    // sealed — which a plan reads as an envelope, not content — is refused, not returned.
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
    let slots = plan(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap();
    let op = parts("message.send", "space:s1", Some("m1"), &payload);
    let sealed = finish(op, None, &slots.input, &seal_all(&slots)).unwrap();
    let fine = vec![("entities".to_string(), json!([])), ("text".to_string(), json!("hi"))];
    assert_eq!(open_finish(parts("message.send", "space:s1", Some("m1"), &sealed), None, &fine).unwrap(), payload);
    for opened in [json!({"$s": 1}), json!({"$s": 2}), any_envelope()] {
        let refill = vec![("entities".to_string(), json!([])), ("text".to_string(), opened.clone())];
        assert!(
            open_finish(parts("message.send", "space:s1", Some("m1"), &sealed), None, &refill).is_err(),
            "{opened} was refilled"
        );
    }
}

#[test]
fn a_wrapped_field_binds_at_most_one_lp_of_ad() {
    // laneB E1 fix-r6 item 4, found by the property test: each wrap of a `w` envelope binds the
    // field's whole AD as `lp(context)` (§3.5), so a field whose AD passes 65 535 bytes (a bound
    // list just under one lp, plus the coordinates) can be sealed `k` but never `w`. A retry that
    // carried such a `w` envelope planned and finished, and every reader failed it `open_failed`.
    let message = |attachments: usize| {
        let list: Vec<Value> = (0..attachments).map(|i| json!(format!("att_{i:05}"))).collect();
        json!({"channel_id":"ch1","authors":["m1"],"attachments":list,"text":"hi","entities":[]})
    };
    let payload = message(5_461);
    let op = parts("message.send", "space:s1", Some("m1"), &payload);
    let slots = plan(op, None).unwrap();
    assert!(slots.iter().all(|s| s.ad.len() > usize::from(u16::MAX)), "the AD passes one lp");
    // a `k` seal finishes and opens
    let sealed = finish(op, None, &slots.input, &seal_all(&slots)).unwrap();
    assert!(open(parts("message.send", "space:s1", Some("m1"), &sealed), None, resolve_all).is_ok());
    // a `w` envelope there (sealed over no AD, since no honest one can exist) is refused by the
    // writer on a retry and by the opener
    let keys = [[0x70u8; 32], [0x71u8; 32]];
    let nonces = [[1u8; 12], [2u8; 12]];
    let audiences: Vec<cipher::Audience<'_>> =
        keys.iter().zip(&nonces).map(|(key, wrap_nonce)| cipher::Audience { key, wrap_nonce }).collect();
    let mut wrapped = sealed.clone();
    wrapped["text"] = cipher::seal_w(&KEY, &[9; 12], &audiences, &[], b"\"hi\"").unwrap().to_value();
    let retry = parts("message.send", "space:s1", Some("m1"), &wrapped);
    let err = plan(retry, None).unwrap_err();
    assert!(err.contains("text") && err.contains("too_long"), "{err}");
    assert_eq!(open_plan(retry, None).failures, vec![("text".to_string(), "too_long")]);
    // and so is a finish whose slot is such an envelope
    let w_slots: Vec<(String, Value)> = seal_all(&slots)
        .into_iter()
        .map(|(path, env)| if path == "text" { (path, wrapped["text"].clone()) } else { (path, env) })
        .collect();
    assert!(finish(op, None, &slots.input, &w_slots).unwrap_err().contains("too_long"));
}

#[test]
fn a_reseal_starts_from_plaintext() {
    // laneB E1 r5 review finding 4, fix-r6 item 3: a writer without keys cannot tell under which
    // epoch or binding an envelope already in a record was sealed, so `plan` keeps it as it
    // stands — right for a `must_seal` retry of fields this device sealed, wrong for §8.2's
    // `stale_key` retry, which would resend the stale envelopes. `reseal` is that retry's entry:
    // it refuses any envelope, so the device starts from plaintext.
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
    let op = parts("message.send", "space:s1", Some("m1"), &payload);
    let first = plan(op, None).unwrap();
    let sealed = finish(op, None, &first.input, &seal_all(&first)).unwrap();
    let sealed_op = parts("message.send", "space:s1", Some("m1"), &sealed);
    assert!(plan(sealed_op, None).unwrap().is_empty(), "plan keeps a well-formed envelope");
    let err = reseal(sealed_op, None).unwrap_err();
    assert!(err.contains("bad_input") && err.contains("a reseal starts from plaintext"), "{err}");
    // partly sealed: the envelope that is still there is named
    let mut partly = payload.clone();
    partly["text"] = sealed["text"].clone();
    let err = reseal(parts("message.send", "space:s1", Some("m1"), &partly), None).unwrap_err();
    assert!(err.contains("text") && err.contains("a reseal starts from plaintext"), "{err}");
    // a later version is no plaintext either
    let mut later = payload.clone();
    later["text"] = json!({"$s": 2});
    assert!(reseal(parts("message.send", "space:s1", Some("m1"), &later), None).is_err());
    // from plaintext it is a fresh plan: the same slots and digest, finished and opened
    let again = reseal(op, None).unwrap();
    assert_eq!(again, first);
    let resealed = finish(op, None, &again.input, &seal_all(&again)).unwrap();
    assert_eq!(open(sealed_op_of(&resealed), None, resolve_all).unwrap().op, payload);

    fn sealed_op_of(payload: &Value) -> OpParts<'_> {
        OpParts {
            kind: "message.send",
            scope: Some("space:s1"),
            entity_id: Some("m1"),
            account_id: Some("acc"),
            event_id: Some("op_1"),
            payload,
        }
    }
}

#[test]
fn a_locked_or_newer_field_does_not_hide_a_readable_sibling() {
    // §8.3: a missing key leaves the field locked and §3.1: a newer envelope shows so; neither
    // fails the record beside a field that opened (Astra A10)
    let payload = json!({"name":"Kai","display_name":"Kai",
        "field_visibility":{"name":{"mode":"private"}},"visibility":{"mode":"friends"}});
    let record = parts("member.set", "account:acc", Some("mem1"), &payload);
    let slots = plan(record, None).unwrap();
    let sealed = finish(record, None, &plan_input(record, None).unwrap(), &seal_all(&slots)).unwrap();
    let read = |_: KeyRule, field: Option<&'static str>, _: &[[u8; 16]]| -> Vec<[u8; 32]> {
        if field == Some("visibility") { vec![KEY] } else { Vec::new() }
    };
    // the friends-visible display name opens; the private name is locked
    let opened = open(parts("member.set", "account:acc", Some("mem1"), &sealed), None, read).unwrap();
    assert_eq!(opened.locked, vec!["name".to_string()]);
    assert_eq!(opened.newer, Vec::<String>::new());
    assert_eq!(opened.op["display_name"], json!("Kai"));
    assert_eq!(opened.op["name"], Value::Null);

    // the same record with the name's envelope at a later version: newer, not failed
    let mut later = sealed.clone();
    later["name"] = json!({"$s":2});
    let opened = open(parts("member.set", "account:acc", Some("mem1"), &later), None, resolve_all).unwrap();
    assert_eq!(opened.newer, vec!["name".to_string()]);
    assert_eq!(opened.locked, Vec::<String>::new());
    assert_eq!(opened.op["display_name"], json!("Kai"));
    assert_eq!(opened.op["name"], Value::Null);
}

#[test]
fn a_locked_or_newer_file_key_does_not_fail_the_record() {
    // §3.6 makes a sealed file key `b64(F)` for 32 bytes, but a field the reader cannot open is
    // still §8.3's *locked* (or §3.1's *newer*) one: its refill is null, and null is not a key of
    // the wrong length, so the profile's other parts still open (laneB E1 fix-r2 F1).
    let good_key = super::super::enc::b64(&[0x44; 32]);
    let payload = json!({"display_name":"Kai","banner_blob":"bn","banner_key":good_key.clone(),
        "field_visibility":{"banner":{"mode":"private"}},"visibility":{"mode":"friends"}});
    let slots = plan(parts("member.set", "account:acc", Some("mem1"), &payload), None).unwrap();
    let sealed = finish(
        parts("member.set", "account:acc", Some("mem1"), &payload),
        None,
        &plan_input(parts("member.set", "account:acc", Some("mem1"), &payload), None).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    let read = |_: KeyRule, field: Option<&'static str>, _: &[[u8; 16]]| -> Vec<[u8; 32]> {
        if field == Some("visibility") { vec![KEY] } else { Vec::new() }
    };
    let opened = open(parts("member.set", "account:acc", Some("mem1"), &sealed), None, read).unwrap();
    assert_eq!(opened.locked, vec!["banner_key".to_string()]);
    assert_eq!(opened.newer, Vec::<String>::new());
    assert_eq!(opened.op["banner_key"], Value::Null);
    assert_eq!(opened.op["display_name"], json!("Kai"));

    // the same for a file key whose envelope is a later version: `newer`, not bad_input
    let file = json!({"blob_hash":"h1","thumb_blob_hash":"h2","size":12,"filename":"a.txt",
        "file_key":good_key});
    let slots = plan(parts("attachment.create", "space:s1", Some("att1"), &file), None).unwrap();
    let mut later = finish(
        parts("attachment.create", "space:s1", Some("att1"), &file),
        None,
        &plan_input(parts("attachment.create", "space:s1", Some("att1"), &file), None).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    later["file_key"] = json!({"$s":2});
    let opened = open(parts("attachment.create", "space:s1", Some("att1"), &later), None, resolve_all).unwrap();
    assert_eq!(opened.newer, vec!["file_key".to_string()]);
    assert_eq!(opened.locked, Vec::<String>::new());
    assert_eq!(opened.op["file_key"], Value::Null);
    assert_eq!(opened.op["filename"], json!("a.txt"));
}

#[test]
fn a_card_is_never_a_multi_audience_envelope() {
    let kid = super::super::enc::b64(&[0x33; 16]);
    let ct = super::super::enc::b64(&[0u8; 48]);
    let nonce = super::super::enc::b64(&[0u8; 12]);
    let wrap = super::super::enc::b64(&[0u8; 60]);
    let k = json!({"$s":1,"c":ct.clone(),"k":kid.clone(),"n":nonce.clone()});
    let w = json!({"$s":1,"c":ct,"n":nonce,"w":[[kid, wrap]]});
    let payload = json!({"of_type":"member","of_id":"m1","card":k});
    assert!(check("card.set", &payload).is_empty(), "{:?}", check("card.set", &payload));
    let wrapped = json!({"of_type":"member","of_id":"m1","card":w.clone()});
    assert_eq!(check("card.set", &wrapped), vec![("card".to_string(), "bad_envelope")]);
    let planned = open_plan(parts("card.set", "account:acc", Some("c1"), &wrapped), None);
    assert_eq!(planned.failures, vec![("card".to_string(), "bad_envelope")]);
    // the writer's finish refuses it too
    let plain = json!({"of_type":"member","of_id":"m1","card":{"name":"Kai"}});
    let err = finish(
        parts("card.set", "account:acc", Some("c1"), &plain),
        None,
        &plan_input(parts("card.set", "account:acc", Some("c1"), &plain), None).unwrap(),
        &[("card".to_string(), w)],
    )
    .unwrap_err();
    assert!(err.contains("bad_envelope"), "{err}");
    // the retry path as well: planning the record as it stands names no slot (the card parses
    // as an envelope) and finishing it with that empty list used to give the card back
    // unchanged, though `check` and `open_plan` refuse it (laneB E1 fix-r5 finding 1)
    let err = plan(parts("card.set", "account:acc", Some("c1"), &wrapped), None).unwrap_err();
    assert!(err.contains("card") && err.contains("bad_envelope"), "{err}");
    let err = finish(
        parts("card.set", "account:acc", Some("c1"), &wrapped),
        None,
        &plan_input(parts("card.set", "account:acc", Some("c1"), &wrapped), None).unwrap(),
        &[],
    )
    .unwrap_err();
    assert!(err.contains("card") && err.contains("bad_envelope"), "{err}");
}

#[test]
fn a_file_key_must_decode_to_exactly_32_bytes() {
    // §3.6: the reader refuses a key that doesn't decode to 32 bytes. The writer is held to the
    // same rule, so it cannot seal one no reader will deliver (Astra A3).
    let good_key = super::super::enc::b64(&[0x44; 32]);
    let bad = json!({"blob_hash":"h1","thumb_blob_hash":null,"size":12,"filename":"a.txt","file_key":"Fh3k"});
    let err = plan(parts("attachment.create", "space:s1", Some("att1"), &bad), None).unwrap_err();
    assert!(err.contains("file_key"), "{err}");
    let good =
        json!({"blob_hash":"h1","thumb_blob_hash":null,"size":12,"filename":"a.txt","file_key":good_key.clone()});
    let slots = plan(parts("attachment.create", "space:s1", Some("att1"), &good), None).unwrap();
    let sealed = finish(
        parts("attachment.create", "space:s1", Some("att1"), &good),
        None,
        &plan_input(parts("attachment.create", "space:s1", Some("att1"), &good), None).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    // the refill is a reader boundary too: a caller cannot hand back a short key
    let short_key: Vec<(String, Value)> = slots
        .iter()
        .map(|s| {
            let value = if s.path == "file_key" { json!("Fh3k") } else { good[s.path.as_str()].clone() };
            (s.path.clone(), value)
        })
        .collect();
    let err = open_finish(parts("attachment.create", "space:s1", Some("att1"), &sealed), None, &short_key).unwrap_err();
    assert!(err.contains("file_key"), "{err}");

    // a card's avatar key is inside the card value: absent or null is a card with no avatar,
    // anything else must be b64(F) for 32 bytes
    let card = json!({"of_type":"member","of_id":"m1","card":{"name":"Kai","avatar_blob":"h","avatar_key":"Fh3k"}});
    let err = plan(parts("card.set", "account:acc", Some("c1"), &card), None).unwrap_err();
    assert!(err.contains("card"), "{err}");
    let no_avatar = json!({"of_type":"member","of_id":"m1","card":{"name":"Kai","avatar_blob":"h","avatar_key":null}});
    assert!(plan(parts("card.set", "account:acc", Some("c1"), &no_avatar), None).is_ok());
    assert!(!file_key_problem("file_key", &json!(good_key)));
    assert!(file_key_problem("card", &json!({"avatar_key":"Fh3k"})));
    assert!(!file_key_problem("card", &json!({"avatar_key":null})));
}

#[test]
fn finish_refuses_a_file_key_its_reader_rejects() {
    // laneB E1 r6 review finding 1: the file-key rule was a separate decision in `plan`, not part
    // of the reader's acceptance, so a caller that sealed a bad `avatar_key` itself and called
    // `finish` directly got back a record `open` refuses. §3.3's AD does not depend on the sealed
    // value, so the good record's plan gives exactly the slots such a caller would build.
    let with_key =
        |key: Value| json!({"display_name":"Kai","avatar_blob":"ab","avatar_key":key,"visibility":{"mode":"private"}});
    let bad = with_key(json!("x"));
    let op = parts("member.set", "account:acc", Some("mem1"), &bad);
    assert!(plan(op, None).unwrap_err().contains("avatar_key"), "plan refuses the key");
    let good = with_key(json!(super::super::enc::b64(&[0x44; 32])));
    let slots = plan(parts("member.set", "account:acc", Some("mem1"), &good), None).unwrap();
    assert!(slots.iter().any(|s| s.path == "avatar_key"), "{slots:?}");
    let envelopes: Vec<(String, Value)> = slots
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let canonical = if s.path == "avatar_key" { b"\"x\"".to_vec() } else { s.canonical.clone() };
            (s.path.clone(), cipher::seal_k(&KEY, &[i as u8 + 1; 12], &s.ad, &canonical).unwrap().to_value())
        })
        .collect();
    let err = finish(op, None, &plan_input(op, None).unwrap(), &envelopes).unwrap_err();
    assert!(err.contains("avatar_key") && err.contains("bad_input"), "{err}");
    // the same slots with the good key finish and open: only the key's value is refused
    let good_op = parts("member.set", "account:acc", Some("mem1"), &good);
    let sealed = finish(good_op, None, &slots.input, &seal_all(&slots)).unwrap();
    let opened = open(parts("member.set", "account:acc", Some("mem1"), &sealed), None, resolve_all).unwrap();
    assert_eq!(opened.op, good);
    // a reseal from plaintext is the writer too
    assert!(reseal(op, None).unwrap_err().contains("avatar_key"));
}

#[test]
fn a_partly_sealed_retry_is_budgeted_over_the_whole_record() {
    // laneB E1 fix-r5 finding 2: the budget is the one the reader will apply to the finished
    // record, so a retry counts the fields that already hold an envelope too. Before this, the
    // hostile record below planned one slot (its plaintext `text`) and finished into an op the
    // reader refuses with the op-level `bad_input`; the writer refuses it now, from lengths.
    let long: Vec<Value> = (0..5_000).map(|i| json!(format!("att_{i:05}"))).collect();
    let payload = quote_message(200, long);
    let classified = classes::classify("message.send", &payload).unwrap();
    let partially = |payload: &Value| {
        let mut out = payload.clone();
        for (path, _) in &classified.sealed {
            // every sealed path but the top-level plaintext `text`
            if path == "text" {
                continue;
            }
            let segments = classified.segments(path).unwrap();
            let index = IdIndex::new(&out);
            assert!(set(&mut out, segments, any_envelope(), &index));
        }
        out
    };
    let partly = partially(&payload);
    // the reader refuses the record as it stands, with the op-level `bad_input`
    let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &partly), None);
    assert!(planned.slots.is_empty(), "{:?}", planned.slots);
    assert_eq!(planned.failures, vec![(String::new(), "bad_input")]);
    // and so does the writer, from the same measurement over every current field
    let err = plan(parts("message.send", "space:s1", Some("m1"), &partly), None).unwrap_err();
    assert!(err.contains("associated data"), "{err}");
    // an entirely sealed retry is measured too, not accepted before any AD is counted
    let mut sealed = partly.clone();
    let text = classified.segments("text").unwrap();
    let index = IdIndex::new(&sealed);
    assert!(set(&mut sealed, text, any_envelope(), &index));
    let err = plan(parts("message.send", "space:s1", Some("m1"), &sealed), None).unwrap_err();
    assert!(err.contains("associated data"), "{err}");

    // the control: a small record under the cap retries exactly the plaintext field left
    let small = quote_message(2, (0..3).map(|i| json!(format!("att_{i}"))).collect());
    let classified = classes::classify("message.send", &small).unwrap();
    let mut partly = small.clone();
    for (path, _) in &classified.sealed {
        if path == "text" {
            continue;
        }
        let segments = classified.segments(path).unwrap();
        let index = IdIndex::new(&partly);
        assert!(set(&mut partly, segments, any_envelope(), &index));
    }
    let slots = plan(parts("message.send", "space:s1", Some("m1"), &partly), None).unwrap();
    assert_eq!(slots.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(), vec!["text"]);
    let finished = finish(
        parts("message.send", "space:s1", Some("m1"), &partly),
        None,
        &plan_input(parts("message.send", "space:s1", Some("m1"), &partly), None).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    assert!(check("message.send", &finished).is_empty(), "{:?}", check("message.send", &finished));
}

#[test]
fn a_retry_never_rewrites_a_field_of_a_later_version() {
    // laneB E1 fix-r5 finding 3: §3.1 makes a later `$s` "needs a newer Chorus", not the
    // caller's JSON. A retry used to seal `{"$s":2}` as content, so opening the v1 envelope
    // delivered the object and the marker was gone; the writer now refuses the record and
    // leaves the reader's answer alone.
    let mut payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
    payload["text"] = json!({"$s":2});
    let err = plan(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap_err();
    assert!(err.contains("text") && err.contains("bad_input"), "{err}");
    // the reader still shows the field as newer beside the plaintext sibling it cannot read
    let planned = open_plan(parts("message.send", "space:s1", Some("m1"), &payload), None);
    assert_eq!(planned.newer, vec![("text".to_string(), 2)]);
    assert!(planned.failures.iter().all(|(path, _)| path == "entities"), "{:?}", planned.failures);
    // finishing refuses it rather than writing over it, even with the slot list plan gives for
    // the plaintext fields
    let err = finish(
        parts("message.send", "space:s1", Some("m1"), &payload),
        None,
        &plan_input(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap(),
        &[("entities".to_string(), any_envelope())],
    )
    .unwrap_err();
    assert!(err.contains("text") && err.contains("bad_input"), "{err}");

    // the same at a file-key path, which the old retry failed in the plaintext key check
    let mut file = json!({"blob_hash":"h1","thumb_blob_hash":null,"size":12,
        "filename":"a.txt","file_key":super::super::enc::b64(&[0x44; 32])});
    file["file_key"] = json!({"$s":2});
    let err = plan(parts("attachment.create", "space:s1", Some("att1"), &file), None).unwrap_err();
    assert!(err.contains("file_key"), "{err}");
    let planned = open_plan(parts("attachment.create", "space:s1", Some("att1"), &file), None);
    assert_eq!(planned.newer, vec![("file_key".to_string(), 2)]);
}

#[test]
fn plan_finish_open_round_trip_a_message() {
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"Morning, all.","entities":[],
        "attachments":["a1"],"quote":{"message_id":"m0","offset":0,"length":7,"text":"Morning","entities":[]}});
    let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
    let paths: Vec<&str> = slots.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(paths, vec!["entities", "quote.entities", "quote.text", "text"]);
    assert!(slots[0].ad.starts_with(b"chorus-seal/1\0"));
    // the slot's plaintext is the canonical text itself, not a padded copy of it: `seal_k`
    // pads once, and the round trip below proves these bytes are the ones a caller seals
    assert_eq!(slots[0].canonical, b"[]");
    assert!(!pad::is_padded_len(slots[0].canonical.len() as u64));
    let sealed = finish(
        parts("message.send", "space:s1", Some("msg1"), &payload),
        None,
        &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    assert!(envelope::looks_sealed(&sealed["text"]));
    assert_eq!(sealed["channel_id"], json!("ch1"));
    assert!(check("message.send", &sealed).is_empty(), "{:?}", check("message.send", &sealed));
    let opened = open(parts("message.send", "space:s1", Some("msg1"), &sealed), None, resolve_all).unwrap().op;
    assert_eq!(opened, payload);
}

/// The value a slot carries is exactly what a caller hands the cipher: seal `slot.canonical`
/// with `cipher::seal_k`, put it back with `finish` and `open` reads the value again. A padded
/// slot would be padded a second time here and `open` would fail on every field.
#[test]
fn a_slot_seals_as_it_stands() {
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
    let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
    let text = slots.iter().find(|s| s.path == "text").unwrap();
    assert_eq!(text.canonical, br#""hi""#);
    let env = cipher::seal_k(&KEY, &[7; 12], &text.ad, &text.canonical).unwrap();
    // the ciphertext is one padded length over the canonical text (§3.4)
    assert!(pad::is_padded_len((env.ct.len() - envelope::TAG_LEN) as u64));
    assert_eq!(cipher::open(&env, cipher::held_in(&[KEY]), &text.ad).unwrap(), text.canonical);
    let sealed = finish(
        parts("message.send", "space:s1", Some("msg1"), &payload),
        None,
        &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    assert_eq!(open(parts("message.send", "space:s1", Some("msg1"), &sealed), None, resolve_all).unwrap().op, payload);
}

#[test]
fn a_null_sealed_value_stays_absent() {
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"cw":null});
    let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
    assert_eq!(slots.len(), 2, "{slots:?}");
    let sealed = finish(
        parts("message.send", "space:s1", Some("msg1"), &payload),
        None,
        &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    assert_eq!(sealed["cw"], Value::Null);
    assert!(check("message.send", &sealed).is_empty());
}

#[test]
fn finish_refuses_a_slot_list_that_does_not_match() {
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
    let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
    let mut sealed = seal_all(&slots);
    assert!(
        finish(
            parts("message.send", "space:s1", Some("msg1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
            &sealed
        )
        .is_ok()
    );
    // missing one, and one that is not a sealed path (same length, so its cost is one pass)
    let short = vec![sealed[0].clone()];
    let err = finish(
        parts("message.send", "space:s1", Some("msg1"), &payload),
        None,
        &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
        &short,
    )
    .unwrap_err();
    assert!(err.contains("do not match"), "{err}");
    // an envelope at a plain path
    sealed.push(("channel_id".into(), sealed[0].1.clone()));
    let err = finish(
        parts("message.send", "space:s1", Some("msg1"), &payload),
        None,
        &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
        &sealed,
    )
    .unwrap_err();
    assert!(err.contains("do not match"), "{err}");
    // the same path twice
    let twice = vec![sealed[0].clone(), sealed[0].clone()];
    assert!(
        finish(
            parts("message.send", "space:s1", Some("msg1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
            &twice
        )
        .unwrap_err()
        .contains("twice")
    );
    // not an envelope
    let not = vec![(slots[0].path.clone(), json!("plain"))];
    assert!(
        finish(
            parts("message.send", "space:s1", Some("msg1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
            &not
        )
        .is_err()
    );
}

#[test]
fn a_mismatched_slot_list_is_refused_in_one_pass() {
    // F4: a stale list that names one wrong path used to build its "missing"/"extra" answer by
    // scanning the other list for every path — quadratic in the field count before any refusal.
    // Both lists are sorted and duplicate-free here, so one comparison per position is enough;
    // the old scan never calls the counter, so the lower bound fails on it.
    let n = 200usize;
    let payload = poll_message(n);
    let slots = plan(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap();
    assert_eq!(slots.len(), n + 3);
    let sealed = seal_all(&slots);
    assert!(
        finish(
            parts("message.send", "space:s1", Some("m1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap(),
            &sealed
        )
        .is_ok()
    );
    // the same count of slots, one of them renamed: same length, so every position is compared
    let mut renamed = sealed.clone();
    renamed[0].0 = "not_a_sealed_path".into();
    tests_counter::reset();
    assert!(
        finish(
            parts("message.send", "space:s1", Some("m1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap(),
            &renamed
        )
        .unwrap_err()
        .contains("do not match")
    );
    let compares = tests_counter::path_compares();
    assert!(compares >= sealed.len(), "one comparison per position, not fewer: {compares}");
    assert!(compares <= 2 * sealed.len(), "{compares} path comparisons for {} paths", sealed.len());
    // a stale list missing one path answers at once: the lengths differ before any comparison
    let mut short = sealed.clone();
    short.pop();
    tests_counter::reset();
    assert!(
        finish(
            parts("message.send", "space:s1", Some("m1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap(),
            &short
        )
        .unwrap_err()
        .contains("do not match")
    );
    assert_eq!(tests_counter::path_compares(), 0, "a length difference needs no comparison");
    // the refill boundary is the same match over the reader's path list
    let sealed_payload = sealed_everywhere(&payload);
    let opened: Vec<(String, Value)> = open_plan(parts("message.send", "space:s1", Some("m1"), &sealed_payload), None)
        .slots
        .iter()
        .map(|slot| (slot.path.clone(), Value::Null))
        .collect();
    assert!(open_finish(parts("message.send", "space:s1", Some("m1"), &sealed_payload), None, &opened).is_ok());
    let mut stale = opened.clone();
    stale[0].0 = "not_a_sealed_path".into();
    tests_counter::reset();
    assert!(
        open_finish(parts("message.send", "space:s1", Some("m1"), &sealed_payload), None, &stale)
            .unwrap_err()
            .contains("do not match")
    );
    let compares = tests_counter::path_compares();
    assert!(compares >= opened.len(), "{compares}");
    assert!(compares <= 2 * opened.len(), "{compares} path comparisons for {} paths", opened.len());
}

#[test]
fn check_refuses_plain_sealed_and_unpadded() {
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
    // a plain op is not sealed at all
    let failures = check("message.send", &payload);
    assert_eq!(failures, vec![("entities".into(), "must_seal"), ("text".into(), "must_seal")]);
    // an envelope where a plain value belongs (§3.1)
    let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
    let mut sealed = finish(
        parts("message.send", "space:s1", Some("msg1"), &payload),
        None,
        &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    sealed["channel_id"] = sealed["text"].clone();
    assert_eq!(check("message.send", &sealed), vec![("channel_id".into(), "bad_envelope")]);
    // a ciphertext that is not a Padmé size (§3.4)
    let mut unpadded = finish(
        parts("message.send", "space:s1", Some("msg1"), &payload),
        None,
        &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    let mut ct = super::super::enc::unb64(unpadded["text"]["c"].as_str().unwrap(), "c").unwrap();
    ct.push(0);
    unpadded["text"]["c"] = json!(super::super::enc::b64(&ct));
    assert_eq!(check("message.send", &unpadded), vec![("text".into(), "bad_size")]);
    // a malformed envelope
    let mut bad = finish(
        parts("message.send", "space:s1", Some("msg1"), &payload),
        None,
        &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    bad["text"] = json!({"$s":1});
    assert_eq!(check("message.send", &bad), vec![("text".into(), "bad_envelope")]);
}

#[test]
fn open_reports_every_failing_path_and_changes_nothing() {
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
    let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
    let sealed = finish(
        parts("message.send", "space:s1", Some("msg1"), &payload),
        None,
        &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    // a wrong key: every path is locked, and the result is still readable with nulls in place
    let wrong = |_: KeyRule, _: Option<&'static str>, _: &[[u8; 16]]| vec![[0x22; 32]];
    let opened = open(parts("message.send", "space:s1", Some("msg1"), &sealed), None, wrong).unwrap();
    assert_eq!(opened.locked, vec!["entities".to_string(), "text".to_string()]);
    assert_eq!(opened.newer, Vec::<String>::new());
    assert_eq!(opened.op["entities"], Value::Null);
    assert_eq!(opened.op["text"], Value::Null);
    // a plain value in a sealed path (§2.1) and an envelope in a plain one (§3.1)
    let mut mixed = sealed.clone();
    mixed["text"] = json!("plain");
    mixed["channel_id"] = sealed["text"].clone();
    let failures = open(parts("message.send", "space:s1", Some("msg1"), &mixed), None, resolve_all).unwrap_err();
    // `entities` binds `channel_id`, and an object is no bound value (§3.4): refused as its AD is
    // built, before any cipher (it failed later as open_failed when core bound the object's
    // text, laneB F6)
    assert_eq!(
        failures,
        vec![("channel_id".into(), "bad_envelope"), ("entities".into(), "bad_input"), ("text".into(), "must_seal")]
    );
}

#[test]
fn several_audiences_open_with_any_held_key() {
    let payload = json!({"device":"","key":"member_status:m1","value":{"at":1,
        "audience":{"mode":"friends"},"sealed":"env"}});
    let slots = plan(parts("pref.set", "account:acc", None, &payload), None).unwrap();
    assert_eq!(slots.len(), 1);
    let a = [0x33u8; 32];
    let b = [0x44u8; 32];
    let audiences =
        [cipher::Audience { key: &a, wrap_nonce: &[7; 12] }, cipher::Audience { key: &b, wrap_nonce: &[8; 12] }];
    let env = cipher::seal_w(&[0x55; 32], &[9; 12], &audiences, &slots[0].ad, &slots[0].canonical).unwrap();
    let sealed = finish(
        parts("pref.set", "account:acc", None, &payload),
        None,
        &plan_input(parts("pref.set", "account:acc", None, &payload), None).unwrap(),
        &[(slots[0].path.clone(), env.to_value())],
    )
    .unwrap();
    assert!(check("pref.set", &sealed).is_empty());
    for key in [a, b] {
        let held = move |_: KeyRule, _: Option<&'static str>, _: &[[u8; 16]]| vec![key];
        let opened = open(parts("pref.set", "account:acc", None, &sealed), None, held).unwrap().op;
        assert_eq!(opened, payload);
    }
    let none = |_: KeyRule, _: Option<&'static str>, _: &[[u8; 16]]| Vec::new();
    let opened = open(parts("pref.set", "account:acc", None, &sealed), None, none).unwrap();
    assert_eq!(opened.locked, vec!["value.sealed".to_string()]);
    assert_eq!(opened.op["value"]["sealed"], Value::Null);
}

#[test]
fn an_edit_binds_the_creating_op() {
    let created = json!({"channel_id":"ch1","authors":["m1"],"attachments":["a1"],"text":"hi","entities":[]});
    let creator = classes::Created { account_id: "acc", payload: &created };
    let edit = json!({"message_id":"msg1","text":"hi!","entities":[]});
    let slots = plan(parts("message.edit", "space:s1", Some("msg1"), &edit), Some(creator)).unwrap();
    let bound: Vec<&str> = slots[0].bound.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(bound, vec!["account", "channel_id", "authors", "attachments"]);
    let sealed = finish(
        parts("message.edit", "space:s1", Some("msg1"), &edit),
        Some(creator),
        &plan_input(parts("message.edit", "space:s1", Some("msg1"), &edit), Some(creator)).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    // opened with the same created op
    let opened = open(parts("message.edit", "space:s1", Some("msg1"), &sealed), Some(creator), resolve_all).unwrap().op;
    assert_eq!(opened, edit);
    // without it the op cannot be opened at all: the creating op is required, not optional
    let failures = open(parts("message.edit", "space:s1", Some("msg1"), &sealed), None, resolve_all).unwrap_err();
    assert_eq!(failures, vec![("entities".into(), "bad_input"), ("text".into(), "bad_input")]);
}

/// §3.3: an edit's envelopes bind the account of the op that *created* the item, not the
/// editing op's. An edit by another account seals with the creator's binding and opens with it
/// again; binding the editor's account instead would leave the value unopenable.
#[test]
fn an_edit_by_another_account_keeps_the_creators_binding() {
    let created = json!({"channel_id":"ch1","authors":["m1"],"attachments":[],"text":"hi","entities":[]});
    let creator = classes::Created { account_id: "acc_creator", payload: &created };
    let edit = json!({"message_id":"msg1","text":"edited by the co-owner","entities":[]});
    let editor = parts("message.edit", "space:s1", Some("msg1"), &edit);
    let slots = plan(editor, Some(creator)).unwrap();
    assert_eq!(slots[0].bound[0], ("account".to_string(), "\"acc_creator\"".to_string()));
    let sealed = finish(editor, Some(creator), &plan_input(editor, Some(creator)).unwrap(), &seal_all(&slots)).unwrap();
    let sealed_parts = parts("message.edit", "space:s1", Some("msg1"), &sealed);
    let opened = open(sealed_parts, Some(creator), resolve_all).unwrap().op;
    assert_eq!(opened, edit);
    // the editor's own account is not the binding: opening with the edit's account as creator
    // fails
    let wrong = classes::Created { account_id: "acc", payload: &created };
    let failures = open(sealed_parts, Some(wrong), resolve_all).unwrap_err();
    assert_eq!(failures.len(), 2);
    assert!(failures.iter().all(|(_, code)| *code == "open_failed"), "{failures:?}");
}

/// §3.4's JSON domain at planning: a fraction, an integer outside ±(2^53 − 1) and nesting
/// past the limit have no canonical text every platform reproduces, so plan refuses them
/// rather than hand a caller bytes to seal. The check is `envelope::canonical_value`, the same
/// one `seal_seal`/`seal_seal_multi` apply.
#[test]
fn plan_refuses_a_plaintext_outside_the_json_domain() {
    let message = |text: Value| json!({"channel_id":"ch1","authors":["m1"],"text":text,"entities":[]});
    for bad in [json!(1.5), json!(9007199254740992i64), json!(-9007199254740992i64)] {
        let payload = message(bad.clone());
        let err = plan(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap_err();
        assert!(err.contains("bad_input"), "{bad}: {err}");
    }
    // the same number in a plain field is structure, not content: no slot, and no refusal
    let plain_float = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "quote":{"message_id":"m0","offset":1.5,"length":1,"text":"x","entities":[]}});
    assert!(plan(parts("message.send", "space:s1", Some("m1"), &plain_float), None).is_ok());
    // a value nested past the limit is refused too, and the limit is the constant b2 shares
    // (`envelope::MAX_DEPTH`), never a number copied into this test
    let limit = envelope::MAX_DEPTH;
    let mut deep = json!("x");
    for _ in 0..=limit {
        deep = json!([deep]);
    }
    let payload = message(deep);
    assert!(plan(parts("message.send", "space:s1", Some("m1"), &payload), None).is_err());
    // exactly the limit's containers below the leaf are inside it
    let mut ok = json!("x");
    for _ in 0..limit {
        ok = json!([ok]);
    }
    let payload = message(ok);
    assert!(plan(parts("message.send", "space:s1", Some("m1"), &payload), None).is_ok());
    // the largest integer that is still canonical is sealed
    let payload = message(json!(9007199254740991i64));
    let slots = plan(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap();
    let text = slots.iter().find(|s| s.path == "text").unwrap();
    assert_eq!(text.canonical, b"9007199254740991");
}

/// A key that aliases a sealed path (a literal dot) must never become a slot that cannot be
/// resolved and is silently dropped: the op is refused instead.
#[test]
fn an_aliased_sealed_path_is_refused_not_dropped() {
    let aliased = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "quote.text":"secret",
        "quote":{"message_id":"m0","offset":0,"length":1,"text":"x","entities":[]}});
    assert!(classes::classify("message.send", &aliased).is_err());
    assert!(plan(parts("message.send", "space:s1", Some("msg1"), &aliased), None).is_err());
    assert!(
        finish(
            parts("message.send", "space:s1", Some("msg1"), &aliased),
            None,
            &plan_input(parts("message.send", "space:s1", Some("msg1"), &aliased), None).unwrap(),
            &[]
        )
        .is_err()
    );
    assert_eq!(check("message.send", &aliased), vec![(String::new(), "bad_input")]);
    let failures = open(parts("message.send", "space:s1", Some("msg1"), &aliased), None, resolve_all).unwrap_err();
    assert_eq!(failures, vec![(String::new(), "bad_input")]);
    // the same alias nested inside a forward snapshot
    let snapshot = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "forward_of_id":"m0","forward_snapshot":[{"message_id":"m0","authors":[],"occurred_at":1,
        "text":"a","entities":[],"text.x":"secret"}]});
    assert!(plan(parts("message.forward", "space:s1", Some("msg2"), &snapshot), None).is_err());
}

/// [`check`] for a payload that is already classified: test-only helper for the regression
/// that hands [`accept`] a classification the payload does not match.
fn check_classified(kind: &str, classified: &classes::Classified, payload: &Value) -> Vec<(String, &'static str)> {
    let op = OpParts { kind, scope: None, entity_id: None, account_id: None, event_id: None, payload };
    server_failures(accept(Reader::Server, op, Bind::Skip, Some(classified), &mut classes::CopyBindings::default()))
}

/// A classified sealed path the payload cannot resolve is `bad_input` in `open` and `check`,
/// never a skip (a skip is how a sealed value would go out in the clear). `plan`, by contrast,
/// leaves out only a sealed path whose value is absent: a `null`.
#[test]
fn a_sealed_path_the_payload_cannot_resolve_is_refused_not_skipped() {
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
    // no `classify` can produce this today: it is what a future path-encoding mismatch would
    // look like, and it must fail closed
    let fabricated = classes::Classified::for_test(
        vec![("text".to_string(), vec![Segment::Key("missing".to_string())], KeyRule::Space)],
        Vec::new(),
    );
    assert!(present("message.send", &fabricated, &payload, &IdIndex::new(&payload)).is_err());
    assert_eq!(check_classified("message.send", &fabricated, &payload), vec![(String::new(), "bad_input")]);
    // `open` classifies the op itself, so an op `classify` refuses is one `bad_input` failure
    let aliased = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "quote.text":"secret"});
    let op_parts = parts("message.send", "space:s1", Some("msg1"), &aliased);
    assert_eq!(open(op_parts, None, resolve_all).unwrap_err(), vec![(String::new(), "bad_input")]);

    // plan drops only the absent value: `cw: null` makes no slot, and every other sealed path
    // still does
    let nulls = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"cw":null});
    let slots = plan(parts("message.send", "space:s1", Some("msg1"), &nulls), None).unwrap();
    let paths: Vec<&str> = slots.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(paths, vec!["entities", "text"]);
}

/// laneB E1 fix-r3 (found by `seal_op_props`) and fix-r4: an object that merely *looks* sealed
/// (an object with `$s`) at a file-key path was treated as an already-sealed value and exempted
/// from the file-key rule, so the plan sealed an object that every reader answers `bad_input`
/// for. Only a well-formed envelope is already sealed, and it now gets no slot at all: `plan`
/// and `finish` read the same rule ([`needs_sealing`]), so no caller is ever handed an envelope
/// to seal again — which opens to an object and fails the reader's file-key check.
#[test]
fn a_file_key_that_only_looks_sealed_is_refused_not_sealed() {
    let payload = json!({"avatar_key":{"$s":null,"text":false},"avatar_blob":[],
        "color":[[]],"member_ids":{"value":0,"w":0}});
    let err = plan(parts("channel.create", "space:s1", Some("ch1"), &payload), None).unwrap_err();
    assert!(err.contains("avatar_key"), "{err}");
    // a real envelope at that path is an already-sealed value: nothing to seal, and finishing
    // with the empty list gives the op back as it stands — a retry, not a second seal
    let sealed = json!({"avatar_key":any_envelope(),"avatar_blob":[],"color":[]});
    assert_eq!(plan(parts("channel.create", "space:s1", Some("ch1"), &sealed), None).unwrap().slots, Vec::new());
    assert_eq!(
        finish(
            parts("channel.create", "space:s1", Some("ch1"), &sealed),
            None,
            &plan_input(parts("channel.create", "space:s1", Some("ch1"), &sealed), None).unwrap(),
            &[]
        )
        .unwrap(),
        sealed
    );
    // the normal contract on the same case: the 32-byte key plans, seals, finishes and opens back
    let plain = json!({"avatar_key":super::super::enc::b64(&[0x44; 32]),"avatar_blob":[],"color":[]});
    let slots = plan(parts("channel.create", "space:s1", Some("ch1"), &plain), None).unwrap();
    assert_eq!(slots.len(), 1, "{slots:?}");
    assert_eq!(slots[0].path, "avatar_key");
    let finished = finish(
        parts("channel.create", "space:s1", Some("ch1"), &plain),
        None,
        &plan_input(parts("channel.create", "space:s1", Some("ch1"), &plain), None).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    let opened = open(parts("channel.create", "space:s1", Some("ch1"), &finished), None, resolve_all).unwrap();
    assert_eq!(opened.op, plain);
}

/// laneB E1 fix-r3 R1: an op with no sealed field has nothing to seal, so it is planned as the
/// empty slot list — even before ingest stamps its account. `message.delete` carries only its
/// documented `message_id` (`classes.rs`'s plain table), so a device could not submit an
/// ordinary delete through the sealing writer at all. The missing-account refusal still holds
/// the moment there is a sealed field to bind it with.
#[test]
fn a_local_op_with_nothing_to_seal_plans_as_an_empty_list() {
    let payload = json!({"message_id":"msg_1"});
    let local = OpParts {
        kind: "message.delete",
        scope: Some("space:s1"),
        entity_id: Some("msg_1"),
        account_id: None,
        event_id: Some("op_1"),
        payload: &payload,
    };
    assert_eq!(plan(local, None).unwrap().slots, Vec::new());
    // the same op after ingest stamped the account is still the empty plan
    let stamped = OpParts { account_id: Some("acc"), ..local };
    assert_eq!(plan(stamped, None).unwrap().slots, Vec::new());
    // the shared fixture is that same op on the wire
    let wire: Value =
        serde_json::from_str(include_str!("../../../../../fixtures/crypto/ops_plan_local_delete_empty.json")).unwrap();
    let op_json = wire["args"][0].as_str().unwrap();
    let o: Value = serde_json::from_str(op_json).unwrap();
    let payload = o["payload"].clone();
    let parts = OpParts {
        kind: "message.delete",
        scope: o["scope"].as_str(),
        entity_id: o["entity_id"].as_str(),
        account_id: o["account_id"].as_str(),
        event_id: None,
        payload: &payload,
    };
    assert_eq!(plan(parts, None).unwrap().slots, Vec::new());
    // an op that does have a sealed field still needs the account it binds
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
    let unsent = OpParts {
        kind: "message.send",
        scope: Some("space:s1"),
        entity_id: Some("m1"),
        account_id: None,
        event_id: Some("op_1"),
        payload: &payload,
    };
    assert!(plan(unsent, None).unwrap_err().contains("account"));
}

/// Astra b3-1: an op that binds its account can never be sealed without one. A local op carries
/// `account_id: None` until ingest stamps the session account (`replica.rs`), so planning it in
/// that state used to bind `"account": null` and the stamped op then opened under different
/// associated data. Planning must refuse a missing, null or empty account instead, and the
/// correctly attributed op must still open.
#[test]
fn local_create_binds_the_account_that_ingest_will_stamp() {
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
    for account in [None, Some("")] {
        let op = OpParts {
            kind: "message.send",
            scope: Some("space:s1"),
            entity_id: Some("m1"),
            account_id: account,
            event_id: Some("op_1"),
            payload: &payload,
        };
        let err = plan(op, None).unwrap_err();
        assert!(err.contains("account"), "{account:?}: {err}");
    }
    // with the account the device knows, the bound value is that account, and the same op opens
    // once ingest has stamped the same one
    let op = OpParts {
        kind: "message.send",
        scope: Some("space:s1"),
        entity_id: Some("m1"),
        account_id: Some("acc"),
        event_id: Some("op_1"),
        payload: &payload,
    };
    let slots = plan(op, None).unwrap();
    let text = slots.iter().find(|s| s.path == "text").unwrap();
    assert_eq!(text.bound[0], ("account".to_string(), "\"acc\"".to_string()));
    let sealed = finish(op, None, &plan_input(op, None).unwrap(), &seal_all(&slots)).unwrap();
    let opened = open(
        OpParts {
            kind: "message.send",
            scope: Some("space:s1"),
            entity_id: Some("m1"),
            account_id: Some("acc"),
            event_id: Some("op_1"),
            payload: &sealed,
        },
        None,
        resolve_all,
    )
    .unwrap();
    assert_eq!(opened.op, payload);
}

#[test]
fn member_profile_parts_use_their_existing_audiences() {
    // b3-r3 A3: the key is resolved from the member's authenticated profile state by
    // `classes::member_part_audience`, not assumed by the test. One audience, one key.
    fn key_of(audience: &Value) -> [u8; 32] {
        match audience["mode"].as_str() {
            Some("private") => [0x11; 32],
            Some("friends") => [0x22; 32],
            Some("followers") => [0x33; 32],
            Some("server") => [0x44; 32],
            other => panic!("no test key for {other:?}"),
        }
    }
    let cases = [
        // a missing override inherits the profile; an explicit narrower one wins
        (
            json!({"mode":"friends"}),
            json!({"birthday":{"mode":"private"}}),
            [("pronouns", "friends"), ("description", "friends"), ("birthday", "private")],
        ),
        // a null override is missing too
        (
            json!({"mode":"followers"}),
            json!({"pronouns":null,"description":{"mode":"friends"}}),
            [("pronouns", "followers"), ("description", "friends"), ("birthday", "followers")],
        ),
        // a profile narrower than a part's override still gates it: the part is sealed for the profile
        (
            json!({"mode":"friends"}),
            json!({"pronouns":{"mode":"server"},"birthday":{"mode":"followers"}}),
            [("pronouns", "friends"), ("description", "friends"), ("birthday", "friends")],
        ),
        // no override map at all
        (
            json!({"mode":"server"}),
            Value::Null,
            [("pronouns", "server"), ("description", "server"), ("birthday", "server")],
        ),
    ];
    for (visibility, field_visibility, want) in cases {
        let payload = json!({
            "pronouns":"they/them", "description":"Quiet mornings.", "description_entities":[],
            "birthday":"1990-01-01", "visibility":visibility, "field_visibility":field_visibility,
        });
        for (part, mode) in want {
            let audience = classes::member_part_audience(&payload, part);
            assert_eq!(audience["mode"], json!(mode), "{part} under {visibility} / {field_visibility}");
        }
        // the device's resolver: the authenticated profile state, here the payload itself
        let profile_key = |field: Option<&str>| {
            let part = field?.strip_prefix("field_visibility.")?;
            Some(key_of(&classes::member_part_audience(&payload, part)))
        };
        for kind in ["member.create", "member.set"] {
            let slots = plan(parts(kind, "account:acc", Some("mem_kai"), &payload), None).unwrap();
            assert_eq!(slots.len(), 4);
            let envelopes: Vec<_> = slots
                .iter()
                .enumerate()
                .map(|(index, slot)| {
                    if slot.path == "description_entities" {
                        assert_eq!(slot.rule, KeyRule::Audience("field_visibility.description"));
                    }
                    let key = profile_key(slot.rule.field()).unwrap_or_else(|| panic!("{kind}: {slot:?}"));
                    let envelope =
                        cipher::seal_k(&key, &[index as u8; 12], &slot.ad, &slot.canonical).expect("a test key seals");
                    (slot.path.clone(), envelope.to_value())
                })
                .collect();
            let sealed = finish(
                parts(kind, "account:acc", Some("mem_kai"), &payload),
                None,
                &plan_input(parts(kind, "account:acc", Some("mem_kai"), &payload), None).unwrap(),
                &envelopes,
            )
            .unwrap();
            let op = parts(kind, "account:acc", Some("mem_kai"), &sealed);
            let owner = open(op, None, |_, field, _| profile_key(field).into_iter().collect()).unwrap();
            assert_eq!(owner.op, payload);
            // a reader holding only the friends key opens exactly the parts resolved to friends
            let friends = key_of(&json!({"mode":"friends"}));
            let friend =
                open(op, None, |_, field, _| profile_key(field).filter(|k| *k == friends).into_iter().collect());
            let mut closed: Vec<String> = ["birthday", "description", "description_entities", "pronouns"]
                .into_iter()
                .filter(|path| {
                    let part = if *path == "description_entities" { "description" } else { path };
                    classes::member_part_audience(&payload, part)["mode"] != json!("friends")
                })
                .map(String::from)
                .collect();
            closed.sort();
            match friend {
                Ok(opened) => {
                    let mut got = opened.locked.clone();
                    got.sort();
                    assert_eq!(got, closed, "{kind}: locked fields");
                }
                Err(failures) => panic!("{kind}: a locked field failed the record: {failures:?}"),
            }
        }
    }
}

/// Astra b3-2: an edit whose creating op is not loaded yet must not be planned with the edit's
/// own payload and account. plan, bound and open all refuse it (`bad_input` in open), and the
/// same op planned and opened with the actual creator round-trips.
#[test]
fn editing_waits_for_creation_context() {
    let created = json!({"channel_id":"ch1","authors":["m1"],"attachments":["a1"],"text":"hi","entities":[]});
    let creator = classes::Created { account_id: "acc_creator", payload: &created };
    let edit = json!({"message_id":"msg1","text":"hi!","entities":[]});
    let op = parts("message.edit", "space:s1", Some("msg1"), &edit);
    // without the creator: planning, the bound values and opening all refuse
    assert!(plan(op, None).unwrap_err().contains("creating op"));
    assert!(classes::bound_values_opt("message.edit", Some("acc"), &edit, "text", None).is_err());
    let slots = plan(op, Some(creator)).unwrap();
    let sealed = finish(op, Some(creator), &plan_input(op, Some(creator)).unwrap(), &seal_all(&slots)).unwrap();
    let sealed_op = parts("message.edit", "space:s1", Some("msg1"), &sealed);
    assert_eq!(
        open(sealed_op, None, resolve_all).unwrap_err(),
        vec![("entities".into(), "bad_input"), ("text".into(), "bad_input")]
    );
    // with it, the same op opens
    assert_eq!(open(sealed_op, Some(creator), resolve_all).unwrap().op, edit);
}

/// Astra b3-8: poll and checklist ids are legal data and may hold `.` or `*` (poll.rs,
/// handover.rs accept them). They must be sealed in place — renaming one breaks votes and ticks —
/// so the wire path escapes those characters while the id itself is kept for lookup, and an id
/// without them keeps its exact path.
#[test]
fn seal_legacy_option_ids_without_renaming() {
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "poll":{"question":"q","multiple":false,"options":[
            {"id":"v1.a","text":"Yes"},{"id":"opt_b","text":"No"},{"id":"a*b","text":"Maybe"}]},
        "handover":{"deliver":true,"checklist":[
            {"id":"c.1","text":"keys"},{"id":"d*2","text":"lamp"}]}});
    let slots = plan(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap();
    let paths: Vec<&str> = slots.iter().map(|s| s.path.as_str()).collect();
    assert!(paths.contains(&"poll.options.v1%2Ea.text"), "{paths:?}");
    assert!(paths.contains(&"poll.options.opt_b.text"), "{paths:?}");
    assert!(paths.contains(&"poll.options.a%2Ab.text"), "{paths:?}");
    assert!(paths.contains(&"handover.checklist.c%2E1.text"), "{paths:?}");
    assert!(paths.contains(&"handover.checklist.d%2A2.text"), "{paths:?}");
    let sealed = finish(
        parts("message.send", "space:s1", Some("m1"), &payload),
        None,
        &plan_input(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    assert!(check("message.send", &sealed).is_empty(), "{:?}", check("message.send", &sealed));
    // the ids are untouched, so a vote or a tick still references the element
    let opened = open(parts("message.send", "space:s1", Some("m1"), &sealed), None, resolve_all).unwrap().op;
    assert_eq!(opened, payload);
    assert_eq!(opened["poll"]["options"][0]["id"], json!("v1.a"));
    assert_eq!(opened["handover"]["checklist"][1]["id"], json!("d*2"));
    // a vote's choices are plain ids, unchanged by the escaping
    let vote = json!({"member_id":"m1","choices":["v1.a","a*b"]});
    let c = classes::classify("poll.vote", &vote).unwrap();
    assert!(c.plain.contains(&"choices".to_string()), "{c:?}");
}

#[test]
fn paths_named_by_an_element_id_resolve() {
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "poll":{"options":[{"id":"a","text":"Soup"},{"id":"b","text":"Rice"}],"multiple":false}});
    let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
    let paths: Vec<&str> = slots.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(paths, vec!["entities", "poll.options.a.text", "poll.options.b.text", "text"]);
}

/// The reviewer's `quote.items` input: at this tip it is refused, not sealed and not left
/// plain — `quote.items.<i>.id` is not a path the tables give a class, so the element's id is
/// an unknown field (`classify` says so). The flaw the finding points at is live in the
/// id-addressed arrays, where an `id` is a legal field: see the tests below.
#[test]
fn an_unknown_id_on_a_quote_item_is_refused() {
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
    "quote":{"items":[
        {"message_id":"m0","authors":["m1"],"occurred_at":1,"text":"TOP SECRET","entities":[]},
        {"message_id":"m1","authors":["m2"],"occurred_at":2,"id":"0","text":"decoy","entities":[]}
    ]}});
    assert!(classes::classify("message.send", &payload).is_err());
    assert!(plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).is_err());
    assert_eq!(check("message.send", &payload), vec![(String::new(), "bad_input")]);
    // three elements of an index-addressed array round trip with no id at all
    let honest = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
    "quote":{"items":[
        {"message_id":"m0","authors":["m1"],"occurred_at":1,"text":"one","entities":[]},
        {"message_id":"m1","authors":["m1"],"occurred_at":2,"text":"two","entities":[]},
        {"message_id":"m2","authors":["m1"],"occurred_at":3,"text":"three","entities":[]}
    ]}});
    let slots = plan(parts("message.send", "space:s1", Some("msg1"), &honest), None).unwrap();
    let paths: Vec<&str> = slots.iter().map(|s| s.path.as_str()).collect();
    assert!(paths.contains(&"quote.items.2.text"), "{paths:?}");
    let sealed = finish(
        parts("message.send", "space:s1", Some("msg1"), &honest),
        None,
        &plan_input(parts("message.send", "space:s1", Some("msg1"), &honest), None).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    assert!(check("message.send", &sealed).is_empty());
    assert_eq!(open(parts("message.send", "space:s1", Some("msg1"), &sealed), None, resolve_all).unwrap().op, honest);
}

/// A path is resolved by the kind of segment it was built with: an `Id` never matches by
/// position and an `Index` never matches an element's `id` (§2.1).
#[test]
fn a_path_resolves_by_its_own_kind_of_segment_only() {
    let payload = json!([{"id":"0","text":"a"},{"text":"b"}]);
    let key = |k: &str| Segment::Key(k.to_string());
    let index = IdIndex::new(&payload);
    assert_eq!(at(&payload, &[Segment::Index(0), key("text")], &index), Some(&json!("a")));
    assert_eq!(at(&payload, &[Segment::Id("0".into()), key("text")], &index), Some(&json!("a")));
    assert_eq!(at(&payload, &[Segment::Index(1), key("text")], &index), Some(&json!("b")));
    // element 1 has no id "1", so an id-addressed path does not reach it
    assert_eq!(at(&payload, &[Segment::Id("1".into()), key("text")], &index), None);
    // and an index-addressed path does not reach an element by what its `id` says
    let other = json!([{"id":"1","text":"first"},{"text":"second"}]);
    let other_index = IdIndex::new(&other);
    assert_eq!(at(&other, &[Segment::Index(0), key("text")], &other_index), Some(&json!("first")));
    assert_eq!(at(&other, &[Segment::Id("1".into()), key("text")], &other_index), Some(&json!("first")));
    let mut root = payload.clone();
    let root_index = IdIndex::new(&root);
    assert!(set(&mut root, &[Segment::Index(1), key("text")], json!("B"), &root_index));
    assert!(set(&mut root, &[Segment::Id("0".into()), key("text")], json!("A"), &root_index));
    assert_eq!(root, json!([{"id":"0","text":"A"},{"text":"B"}]));
}

/// An id-addressed array names its elements by `id`: two elements with one id, or an element
/// with none, would give two values (or none) one name. The op is refused rather than sealed
/// twice, in planning, at ingest and when opening. Before the fix, an element without an id
/// took its index as its name, so a sibling whose `"id": "0"` matched it was sealed and checked
/// in its place and the attacker's plaintext went out in the clear.
#[test]
fn a_duplicate_or_missing_element_id_is_refused() {
    let message = |options: Value| {
        json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
            "poll":{"question":"q","multiple":false,"options":options}})
    };
    let twice = message(json!([{"id":"a","text":"Yes"},{"id":"a","text":"ATTACKER PLAINTEXT"}]));
    assert!(classes::classify("message.send", &twice).is_err());
    let err = plan(parts("message.send", "space:s1", Some("m1"), &twice), None).unwrap_err();
    assert!(err.contains("two elements with the id"), "{err}");
    assert_eq!(check("message.send", &twice), vec![(String::new(), "bad_input")]);
    let failures = open(parts("message.send", "space:s1", Some("m1"), &twice), None, resolve_all).unwrap_err();
    assert_eq!(failures, vec![(String::new(), "bad_input")]);

    let borrowed = message(json!([{"text":"Yes"},{"id":"0","text":"ATTACKER PLAINTEXT"}]));
    let err = plan(parts("message.send", "space:s1", Some("m1"), &borrowed), None).unwrap_err();
    assert!(err.contains("non-empty id"), "{err}");
    assert_eq!(check("message.send", &borrowed), vec![(String::new(), "bad_input")]);

    // the shape an attacker would hand the server: a sealed op whose second option carries the
    // first's id and plaintext of its own. check must never pass it.
    let honest = message(json!([{"id":"a","text":"Yes"},{"id":"b","text":"No"}]));
    let slots = plan(parts("message.send", "space:s1", Some("m1"), &honest), None).unwrap();
    let mut sealed = finish(
        parts("message.send", "space:s1", Some("m1"), &honest),
        None,
        &plan_input(parts("message.send", "space:s1", Some("m1"), &honest), None).unwrap(),
        &seal_all(&slots),
    )
    .unwrap();
    assert!(check("message.send", &sealed).is_empty());
    sealed["poll"]["options"][1]["id"] = json!("a");
    sealed["poll"]["options"][1]["text"] = json!("ATTACKER PLAINTEXT");
    assert!(!check("message.send", &sealed).is_empty(), "a duplicate id hid an unsealed value");

    // a checklist and a space's roles name their elements by id too
    let checklist = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "handover":{"deliver":true,"checklist":[{"id":"i1","text":"a"},{"id":"i1","text":"b"}]}});
    assert!(plan(parts("message.send", "space:s1", Some("m1"), &checklist), None).is_err());
    let roles = json!({"roles":[{"id":"r1","name":"A"},{"id":"r1","name":"B"}]});
    assert!(plan(parts("space.set_roles", "space:s1", Some("sp1"), &roles), None).is_err());
}

/// The small exhaustive case the shadow bug lived in: a 2- or 3-element `poll.options` whose
/// ids come from a set that includes the other elements' indices. Exactly the arrays with a
/// distinct non-empty id on every element are sealed, and those round trip.
#[test]
fn element_names_are_unambiguous_for_two_and_three_element_arrays() {
    use crate::map::Set as BTreeSet;
    const IDS: &[Option<&str>] = &[None, Some("0"), Some("1"), Some("2"), Some("a")];
    for n in 2..=3usize {
        let mut combos: Vec<Vec<Option<&str>>> = vec![Vec::new()];
        for _ in 0..n {
            combos = combos.iter().flat_map(|c| IDS.iter().map(move |id| [c.as_slice(), &[*id]].concat())).collect();
        }
        for ids in combos {
            let options: Vec<Value> = (0..n)
                .map(|i| {
                    let mut option = json!({"text": format!("option {i}")});
                    if let Some(id) = ids[i] {
                        option["id"] = json!(id);
                    }
                    option
                })
                .collect();
            let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
                "poll":{"question":"q","multiple":false,"options":options}});
            let distinct: BTreeSet<&str> = ids.iter().flatten().copied().collect();
            let named = ids.iter().all(Option::is_some) && distinct.len() == n;
            let planned = plan(parts("message.send", "space:s1", Some("m1"), &payload), None);
            match planned {
                Ok(slots) => {
                    assert!(named, "poll.options with ids {ids:?} was accepted");
                    let sealed = finish(
                        parts("message.send", "space:s1", Some("m1"), &payload),
                        None,
                        &plan_input(parts("message.send", "space:s1", Some("m1"), &payload), None).unwrap(),
                        &seal_all(&slots),
                    )
                    .unwrap();
                    assert!(check("message.send", &sealed).is_empty(), "{ids:?}");
                    let opened =
                        open(parts("message.send", "space:s1", Some("m1"), &sealed), None, resolve_all).unwrap().op;
                    assert_eq!(opened, payload, "{ids:?}");
                    for i in 0..n {
                        assert!(envelope::looks_sealed(&sealed["poll"]["options"][i]["text"]), "{ids:?}");
                    }
                }
                Err(e) => assert!(!named, "poll.options with ids {ids:?} was refused: {e}"),
            }
        }
    }
}

#[test]
fn open_reports_bad_input_when_decrypted_plaintext_is_not_valid_json() {
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
    let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
    let envelopes: Vec<(String, Value)> = slots
        .iter()
        .enumerate()
        .map(|(i, slot)| {
            let plain = if slot.path == "text" { b"{bad".as_slice() } else { &slot.canonical };
            let env = cipher::seal_k(&KEY, &[i as u8 + 1; 12], &slot.ad, plain).expect("a test key seals");
            (slot.path.clone(), env.to_value())
        })
        .collect();
    let sealed = finish(
        parts("message.send", "space:s1", Some("msg1"), &payload),
        None,
        &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
        &envelopes,
    )
    .unwrap();
    assert_eq!(
        open(parts("message.send", "space:s1", Some("msg1"), &sealed), None, resolve_all).unwrap_err(),
        vec![("text".into(), "bad_input")]
    );
}

#[test]
fn open_refuses_null_file_key() {
    // laneB E1 r7 finding 2: a sealed file_key, avatar_key or banner_key decrypting to `null`
    // must fail at its path with `bad_input` (ENCRYPTION.md §3.6), matching Web `openOp`.
    let good_key = super::super::enc::b64(&[0x44; 32]);
    let att = json!({
        "blob_hash": "h1", "thumb_blob_hash": null, "size": 12,
        "filename": "a.txt", "file_key": good_key,
    });
    let slots = plan(parts("attachment.create", "space:s1", Some("att1"), &att), None).unwrap();
    let envelopes: Vec<(String, Value)> = slots
        .iter()
        .enumerate()
        .map(|(i, slot)| {
            let plain = if slot.path == "file_key" { b"null".as_slice() } else { &slot.canonical };
            let env = cipher::seal_k(&KEY, &[i as u8 + 1; 12], &slot.ad, plain).unwrap();
            (slot.path.clone(), env.to_value())
        })
        .collect();
    let sealed = finish(
        parts("attachment.create", "space:s1", Some("att1"), &att),
        None,
        &plan_input(parts("attachment.create", "space:s1", Some("att1"), &att), None).unwrap(),
        &envelopes,
    )
    .unwrap();
    assert_eq!(
        open(parts("attachment.create", "space:s1", Some("att1"), &sealed), None, resolve_all).unwrap_err(),
        vec![("file_key".into(), "bad_input")]
    );

    // avatar_key and banner_key on member.set must likewise refuse decrypted `null`
    for field in ["avatar_key", "banner_key"] {
        let member = json!({
            "display_name": "Kai",
            field: good_key,
            "visibility": {"mode": "friends"},
        });
        let slots = plan(parts("member.set", "account:acc", Some("mem1"), &member), None).unwrap();
        let envelopes: Vec<(String, Value)> = slots
            .iter()
            .enumerate()
            .map(|(i, slot)| {
                let plain = if slot.path == field { b"null".as_slice() } else { &slot.canonical };
                let env = cipher::seal_k(&KEY, &[i as u8 + 1; 12], &slot.ad, plain).unwrap();
                (slot.path.clone(), env.to_value())
            })
            .collect();
        let sealed = finish(
            parts("member.set", "account:acc", Some("mem1"), &member),
            None,
            &plan_input(parts("member.set", "account:acc", Some("mem1"), &member), None).unwrap(),
            &envelopes,
        )
        .unwrap();
        assert_eq!(
            open(parts("member.set", "account:acc", Some("mem1"), &sealed), None, resolve_all).unwrap_err(),
            vec![(field.into(), "bad_input")],
            "field {field}"
        );
    }
}

#[test]
fn value_problem_matches_plain_reader_on_looks_sealed() {
    // laneB E1 r7 finding 5: `value_problem` (used by Web `openOp` via `seal_op_value_problem`)
    // and `op::open` must answer the exact same failure code when a decrypted plaintext looks
    // like an envelope (`{$s: 1}`, a valid v1 envelope, an unpadded envelope, `{$s: 2}`, or a
    // `w` envelope at `card`).
    let payload = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[]});
    let slots = plan(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap();
    let valid_v1 = cipher::seal_k(&KEY, &[9; 12], b"inner", br#""hi""#).unwrap().to_value();
    let unpadded = envelope::Envelope {
        nonce: [9; 12],
        ct: vec![0x7a; 17 + envelope::TAG_LEN],
        sealer: envelope::Sealer::Key([0x33; 16]),
    }
    .to_value();
    let cases: &[(&str, Value, &str)] = &[
        ("broken envelope", json!({"$s": 1}), "bad_envelope"),
        ("valid v1 envelope", valid_v1, "bad_input"),
        ("unpadded v1 envelope", unpadded, "bad_size"),
        ("newer version envelope", json!({"$s": 2}), "bad_input"),
    ];
    for (label, inner, want) in cases {
        assert_eq!(value_problem("text", inner), Some(*want), "{label}: value_problem");
        let plain_bytes = serde_json::to_vec(inner).unwrap();
        let envelopes: Vec<(String, Value)> = slots
            .iter()
            .enumerate()
            .map(|(i, slot)| {
                let plain = if slot.path == "text" { plain_bytes.as_slice() } else { &slot.canonical };
                let env = cipher::seal_k(&KEY, &[i as u8 + 1; 12], &slot.ad, plain).unwrap();
                (slot.path.clone(), env.to_value())
            })
            .collect();
        let sealed = finish(
            parts("message.send", "space:s1", Some("msg1"), &payload),
            None,
            &plan_input(parts("message.send", "space:s1", Some("msg1"), &payload), None).unwrap(),
            &envelopes,
        )
        .unwrap();
        assert_eq!(
            open(parts("message.send", "space:s1", Some("msg1"), &sealed), None, resolve_all).unwrap_err(),
            vec![("text".into(), *want)],
            "{label}: op::open"
        );
    }

    // a card path decrypting to a valid v1 `w` envelope violates KeyRule::Card -> `bad_envelope`
    let card_w = cipher::seal_w(
        &[0x55; 32],
        &[8; 12],
        &[cipher::Audience { key: &KEY, wrap_nonce: &[7; 12] }],
        b"inner",
        br#"{}"#,
    )
    .unwrap()
    .to_value();
    assert_eq!(value_problem("card", &card_w), Some("bad_envelope"));
    let card_payload = json!({"card": {"display_name": "Kai"}});
    let card_slots = plan(parts("card.set", "account:acc", Some("card1"), &card_payload), None).unwrap();
    let card_env =
        cipher::seal_k(&KEY, &[1; 12], &card_slots[0].ad, &serde_json::to_vec(&card_w).unwrap()).unwrap().to_value();
    let card_sealed = finish(
        parts("card.set", "account:acc", Some("card1"), &card_payload),
        None,
        &plan_input(parts("card.set", "account:acc", Some("card1"), &card_payload), None).unwrap(),
        &[("card".into(), card_env)],
    )
    .unwrap();
    assert_eq!(
        open(parts("card.set", "account:acc", Some("card1"), &card_sealed), None, resolve_all).unwrap_err(),
        vec![("card".into(), "bad_envelope")]
    );
}
