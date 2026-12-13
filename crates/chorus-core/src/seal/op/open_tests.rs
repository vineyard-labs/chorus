use super::*;
use serde_json::json;

const KID: [u8; envelope::KID_LEN] = [0x33; 16];

fn parts<'a>(kind: &'a str, payload: &'a Value) -> OpParts<'a> {
    OpParts {
        kind,
        scope: Some("space:s1"),
        entity_id: Some("msg1"),
        account_id: Some("acc"),
        event_id: Some("op_1"),
        payload,
    }
}

/// A well-formed `k` envelope carrying a padded ciphertext for `plain` bytes: no cipher is
/// needed to read one, and §3.4's padded-size rule holds (`ciphertext − tag` is a Padmé size).
fn envelope(kid: [u8; envelope::KID_LEN], nonce: [u8; envelope::NONCE_LEN], plain: usize) -> Value {
    let ct = pad::padded_len(plain as u64) as usize + envelope::TAG_LEN;
    envelope::Envelope { nonce, ct: vec![0x7a; ct], sealer: envelope::Sealer::Key(kid) }.to_value()
}

fn message(text: Value, entities: Value) -> Value {
    json!({"channel_id":"ch1","authors":["m1"],"text":text,"entities":entities})
}

fn sealed_message() -> Value {
    message(envelope(KID, [1; 12], 32), envelope(KID, [2; 12], 32))
}

#[test]
fn a_newer_field_is_refilled_as_null_and_never_with_content() {
    // R7: a field whose envelope is a later version is "needs a newer Chorus", and the keyless
    // refill is a public entry point (`seal_op_open_finish`). A caller handing back a cached
    // plaintext for it would produce an op that looks opened, so the refill must be null.
    let payload = json!({"display_name": envelope(KID, [1; 12], 32), "name": json!({"$s": 2}),
        "visibility": {"mode": "friends"}});
    let nulls = vec![("display_name".to_string(), json!("Kai")), ("name".to_string(), Value::Null)];
    let finished = open_finish(parts("member.set", &payload), None, &nulls).unwrap();
    assert_eq!(finished["name"], Value::Null);
    assert_eq!(finished["display_name"], json!("Kai"));
    // the same list with content where the record said newer is the caller's error
    let filled = vec![("display_name".to_string(), json!("Kai")), ("name".to_string(), json!("cached Kai"))];
    let err = open_finish(parts("member.set", &payload), None, &filled).unwrap_err();
    assert!(err.contains("name") && err.contains("bad_input"), "{err}");
    // and through the reader that produces the refill: the later field arrives as null
    #[cfg(feature = "seal")]
    {
        let opened =
            open(parts("member.set", &payload), None, |_: KeyRule, _: Option<&'static str>, _: &[[u8; 16]]| {
                vec![[0x11; 32]]
            })
            .unwrap();
        assert_eq!(opened.newer, vec!["name".to_string()]);
        assert_eq!(opened.op["name"], Value::Null);
    }
}

#[test]
fn open_plan_names_every_sealed_path_with_its_key_ad_and_envelope() {
    let payload = sealed_message();
    let op = parts("message.send", &payload);
    let planned = open_plan(op, None);
    assert!(planned.failures.is_empty(), "{:?}", planned.failures);
    let paths: Vec<&str> = planned.slots.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(paths, vec!["entities", "text"]);
    let text = planned.slots.iter().find(|s| s.path == "text").unwrap();
    assert_eq!(text.rule, KeyRule::Space);
    assert_eq!(text.field, None);
    assert_eq!(text.kids, vec![KID]);
    assert_eq!(text.envelope, envelope(KID, [1; 12], 32));
    // the AD and bound values are the ones `plan` builds: one definition of §3.3's input. The
    // writer plans the plaintext, and AD does not depend on the value (§3.3), so the plaintext
    // op's plan is the same input the sealed one's opener names.
    let plain = message(json!("hi"), json!([]));
    let want = plan(parts("message.send", &plain), None).unwrap();
    let expected = want.iter().find(|s| s.path == "text").unwrap();
    assert_eq!(text.ad, expected.ad);
    assert_eq!(text.bound, expected.bound);
    assert_eq!(text.coordinates.path, expected.coordinates.path);
    // an audience rule names its field, so a caller resolves the key it seals with
    let member = json!({"display_name": envelope(KID, [3; 12], 32), "visibility": {"mode": "friends"}});
    let planned = open_plan(parts("member.set", &member), None);
    assert!(planned.failures.is_empty(), "{:?}", planned.failures);
    let name = planned.slots.iter().find(|s| s.path == "display_name").unwrap();
    assert_eq!(name.rule, KeyRule::Audience("visibility"));
    assert_eq!(name.field, Some("visibility"));
}

#[test]
fn open_plan_reports_structural_and_envelope_failures_sorted() {
    let payload = json!({"channel_id": {"$s": 1}, "authors": ["m1"],
        "text": "plain", "entities": {"$s": 1, "c": "AA"}});
    let planned = open_plan(parts("message.send", &payload), None);
    assert!(planned.slots.is_empty(), "{:?}", planned.slots);
    assert_eq!(
        planned.failures,
        vec![("channel_id".into(), "bad_envelope"), ("entities".into(), "bad_envelope"), ("text".into(), "must_seal"),]
    );
}

#[test]
fn open_plan_refuses_an_unclassifiable_payload_as_one_bad_input() {
    // an aliased path (a literal dot) is what `classify` refuses
    let aliased = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],
        "quote.text":"secret"});
    let planned = open_plan(parts("message.send", &aliased), None);
    assert!(planned.slots.is_empty());
    assert_eq!(planned.failures, vec![(String::new(), "bad_input")]);
    // a sealed path a null leaves absent is not a slot; every other one still is
    let nulls = message(envelope(KID, [1; 12], 32), envelope(KID, [2; 12], 32));
    let mut nulls = nulls;
    nulls["cw"] = Value::Null;
    let planned = open_plan(parts("message.send", &nulls), None);
    assert_eq!(planned.slots.len(), 2, "{:?}", planned.slots);
}

#[test]
fn open_finish_refills_every_path() {
    let payload = sealed_message();
    let finished = open_finish(
        parts("message.send", &payload),
        None,
        &[("entities".into(), json!([])), ("text".into(), json!("Morning, all."))],
    )
    .unwrap();
    assert_eq!(finished["text"], json!("Morning, all."));
    assert_eq!(finished["entities"], json!([]));
    assert_eq!(finished["channel_id"], json!("ch1"));
    assert_eq!(finished["authors"], json!(["m1"]));
}

#[test]
fn open_finish_refuses_a_slot_list_that_does_not_match() {
    let payload = sealed_message();
    let full = || vec![("entities".to_string(), json!([])), ("text".to_string(), json!("hi"))];
    assert!(open_finish(parts("message.send", &payload), None, &full()).is_ok());
    // one missing
    let short = vec![("text".to_string(), json!("hi"))];
    assert!(
        open_finish(parts("message.send", &payload), None, &short).unwrap_err().contains("do not match"),
        "{short:?}"
    );
    // one extra
    let mut extra = full();
    extra.push(("channel_id".to_string(), json!("ch1")));
    assert!(open_finish(parts("message.send", &payload), None, &extra).unwrap_err().contains("do not match"));
    // the same path twice
    let twice = vec![
        ("text".to_string(), json!("hi")),
        ("text".to_string(), json!("again")),
        ("entities".to_string(), json!([])),
    ];
    assert!(open_finish(parts("message.send", &payload), None, &twice).unwrap_err().contains("twice"));
}

#[test]
fn open_finish_refuses_a_payload_whose_sealed_values_are_not_envelopes() {
    let payload = sealed_message();
    let opened = [("entities".to_string(), json!([])), ("text".to_string(), json!("hi"))];
    // a plain value where an envelope belongs (§2.1)
    let mut plain = payload.clone();
    plain["text"] = json!("plain");
    assert!(open_finish(parts("message.send", &plain), None, &opened).unwrap_err().contains("must_seal"));
    // a malformed envelope
    let mut malformed = payload.clone();
    malformed["text"] = json!({"$s": 1});
    assert!(open_finish(parts("message.send", &malformed), None, &opened).unwrap_err().contains("bad_envelope"));
    // an envelope on a plain path (§3.1)
    let mut spoofed = payload.clone();
    spoofed["channel_id"] = payload["text"].clone();
    assert!(open_finish(parts("message.send", &spoofed), None, &opened).unwrap_err().contains("bad_envelope"));
    // an op that cannot be classified at all
    let aliased = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"quote.text":"x"});
    assert!(open_finish(parts("message.send", &aliased), None, &[]).is_err());
}

#[test]
fn an_open_slot_carries_the_creating_op_s_binding() {
    let created = json!({"channel_id":"ch1","authors":["m1"],"attachments":["a1"],"text":"hi","entities":[]});
    let creator = classes::Created { account_id: "acc_creator", payload: &created };
    let edit = json!({"message_id":"msg1","text": envelope(KID, [4; 12], 32),"entities": Value::Null});
    let op = parts("message.edit", &edit);
    let planned = open_plan(op, Some(creator));
    assert_eq!(planned.slots.len(), 1, "{:?}", planned.slots);
    // the slot's AD is the one `plan` binds with the creating op, not the edit's own account;
    // the writer's plan is over the plaintext edit, since a sealed value gets no slot (F1)
    let plain = json!({"message_id":"msg1","text":"hi","entities": Value::Null});
    let expected = plan(parts("message.edit", &plain), Some(creator)).unwrap();
    assert_eq!(expected.len(), 1, "{expected:?}");
    assert_eq!(planned.slots[0].ad, expected[0].ad);
    assert_eq!(planned.slots[0].bound, expected[0].bound);
}

/// `n` attachment ids of nine characters (`"att_00000"` is 11 bytes of canonical text), the first
/// lengthened by `extra` characters: the canonical list is `12n + 1 + extra` bytes.
fn attachment_ids(n: usize, extra: usize) -> Vec<Value> {
    (0..n)
        .map(|i| {
            let id = format!("att_{i:05}");
            json!(if i == 0 { format!("{id}{}", "0".repeat(extra)) } else { id })
        })
        .collect()
}

#[test]
fn a_sealed_field_whose_binding_breaks_the_lp_limit_is_refused_by_the_writer() {
    // laneB E1 r5 review finding 2: the per-value `lp` limit was answered by `ad::ad` alone, so a
    // retry whose already-sealed fields bind an over-long value planned and finished while every
    // reader failed those fields `too_long`. 5 461 ids are 65 533 bytes of canonical list.
    let sealed_with = |extra: usize| {
        json!({"channel_id":"ch1","authors":["m1"],"attachments": attachment_ids(5_461, extra),
               "text": envelope(KID, [1; 12], 32), "entities": envelope(KID, [2; 12], 32)})
    };
    // at the limit: one lp of exactly 65 535 bytes binds, and writer and reader agree
    let at_limit = sealed_with(2);
    assert_eq!(serde_json::to_string(&at_limit["attachments"]).unwrap().len(), 65_535);
    assert_eq!(plan(parts("message.send", &at_limit), None).unwrap().slots, Vec::new());
    let read = open_plan(parts("message.send", &at_limit), None);
    assert!(read.failures.is_empty() && read.slots.len() == 2, "{:?}", read.failures);
    // one byte past it: the reader fails both fields `too_long`, so the writer must refuse
    let past = sealed_with(3);
    assert_eq!(serde_json::to_string(&past["attachments"]).unwrap().len(), 65_536);
    let read = open_plan(parts("message.send", &past), None);
    assert_eq!(read.failures, vec![("entities".to_string(), "too_long"), ("text".to_string(), "too_long")]);
    let err = plan(parts("message.send", &past), None).unwrap_err();
    assert!(err.contains("too_long"), "{err}");

    // partly sealed: only the sealed quote item binds the long `authors`, and the plaintext
    // fields the writer would seal bind only the short shared values
    let authors: Vec<Value> = (0..7_000).map(|i| json!(format!("m_{i:05}"))).collect();
    let partly = json!({"channel_id":"ch1","authors":["m1"],"text":"hi","entities":[],"attachments":[],
        "quote":{"message_id":"q0","items":[{"message_id":"q0","authors":authors,"occurred_at":"1",
            "text": envelope(KID, [3; 12], 32), "entities": envelope(KID, [4; 12], 32)}]}});
    let read = open_plan(parts("message.send", &partly), None);
    assert!(read.failures.contains(&("quote.items.0.text".to_string(), "too_long")), "{:?}", read.failures);
    let err = plan(parts("message.send", &partly), None).unwrap_err();
    assert!(err.contains("quote.items.0") && err.contains("too_long"), "{err}");
}

#[test]
fn the_refill_measures_every_binding_a_writer_measures() {
    // The refill accepts the same sealed input and bindings as the opener. A sealed message
    // whose `attachments` list is one byte past the `lp` limit must still fail `too_long`.
    let sealed_with = |extra: usize| {
        json!({"channel_id":"ch1","authors":["m1"],"attachments": attachment_ids(5_461, extra),
               "text": envelope(KID, [1; 12], 32), "entities": envelope(KID, [2; 12], 32)})
    };
    let refill = [("entities".to_string(), json!([])), ("text".to_string(), json!("hi"))];
    let past = sealed_with(3);
    assert_eq!(serde_json::to_string(&past["attachments"]).unwrap().len(), 65_536);
    let err = open_finish(parts("message.send", &past), None, &refill).unwrap_err();
    assert!(err.contains("too_long"), "{err}");
    // the control at the limit refills, and the writer plans what it returns
    let at_limit = sealed_with(2);
    let record = open_finish(parts("message.send", &at_limit), None, &refill).unwrap();
    assert_eq!(record["text"], json!("hi"));
    assert!(plan(parts("message.send", &record), None).is_ok());

    // many sealed quote items over one long list bind more than the 8 MiB AD total (D-465): the
    // refill refuses the record as the opener does, and the same record with a short list refills
    let quoted = |ids: usize| {
        let items: Vec<Value> = (0..200)
            .map(|i| {
                json!({"message_id": format!("q{i}"), "authors": ["m1"], "occurred_at": "1",
                       "text": envelope(KID, [3; 12], 32), "entities": envelope(KID, [4; 12], 32)})
            })
            .collect();
        json!({"channel_id":"ch1","authors":["m1"],"attachments": attachment_ids(ids, 0),
               "text": envelope(KID, [1; 12], 32), "entities": envelope(KID, [2; 12], 32),
               "quote": {"message_id": "q0", "items": items}})
    };
    let opened = |payload: &Value| -> Vec<(String, Value)> {
        open_plan(parts("message.send", payload), None)
            .slots
            .iter()
            .map(|slot| {
                let value = if slot.path.ends_with("entities") { json!([]) } else { json!("x") };
                (slot.path.clone(), value)
            })
            .collect()
    };
    let small = quoted(3);
    let small_refill = opened(&small);
    assert_eq!(small_refill.len(), 402);
    let record = open_finish(parts("message.send", &small), None, &small_refill).unwrap();
    assert!(plan(parts("message.send", &record), None).is_ok());
    let hostile = quoted(5_000);
    assert_eq!(open_plan(parts("message.send", &hostile), None).failures, vec![(String::new(), "bad_input")]);
    let err = open_finish(parts("message.send", &hostile), None, &small_refill).unwrap_err();
    assert!(err.contains("associated data"), "{err}");
}

#[test]
fn finish_refuses_an_overdeep_replacement_at_its_slot() {
    let payload = json!({"channel_id": "ch1", "text": "a message"});
    let op = parts("message.send", &payload);
    let planned = plan(op, None).unwrap();
    let mut too_deep = Value::Null;
    for _ in 0..OP_DEPTH {
        too_deep = Value::Array(vec![too_deep]);
    }
    let error = finish(op, None, &planned.input, &[("text".into(), too_deep)]).unwrap_err();
    assert_eq!(error, "message.send: text: bad_input (the replacement envelope nests deeper than an envelope)");
}

#[test]
fn finish_refuses_null_in_planned_slots() {
    // laneB E1 r7 finding 1: `finish` must refuse `Value::Null` in any planned slot rather than
    // wiping the field to `null` (which `present` skips on `Reader::Sent`, returning a record
    // that erases plaintext or — on `feed.set` — that every reader refuses).
    let feed = json!({
        "name": "Therapy",
        "visibility": {"mode": "private"},
        "query_ast": {"op": "text", "value": "coping"},
    });
    let feed_op = parts("feed.set", &feed);
    let feed_planned = plan(feed_op, None).unwrap();
    let feed_paths: Vec<&str> = feed_planned.slots.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(feed_paths, vec!["name", "query_ast.value"]);
    let env_name = envelope(KID, [1; 12], 16);
    let env_word = envelope(KID, [2; 12], 16);
    // control: both slots sealed with valid envelopes
    let good_feed = finish(
        feed_op,
        None,
        &feed_planned.input,
        &[("name".into(), env_name.clone()), ("query_ast.value".into(), env_word.clone())],
    )
    .unwrap();
    assert!(check("feed.set", &good_feed).is_empty());
    // bug: null in `query_ast.value` must be refused by both `op::finish` and `api::seal_op_finish`
    let err = finish(
        feed_op,
        None,
        &feed_planned.input,
        &[("name".into(), env_name.clone()), ("query_ast.value".into(), Value::Null)],
    )
    .unwrap_err();
    assert!(err.contains("query_ast.value") && err.contains("must_seal"), "{err}");
    let feed_json = json!({
        "kind": "feed.set", "scope": "space:s1", "entity_id": "msg1",
        "account_id": "acc", "id": "op_1", "payload": feed,
    })
    .to_string();
    let feed_slots_json = json!({
        "input": crate::seal::enc::b64(&feed_planned.input),
        "slots": [
            {"path": "name", "envelope": env_name},
            {"path": "query_ast.value", "envelope": Value::Null},
        ],
    })
    .to_string();
    let api_err = crate::api::seal_op_finish(&feed_json, "", &feed_slots_json).unwrap_err();
    assert_eq!(api_err, "bad_input");

    // message.send: null in `text` must be refused rather than silently erasing plaintext
    let msg = json!({"channel_id": "ch1", "authors": ["m1"], "text": "hi", "entities": []});
    let msg_op = parts("message.send", &msg);
    let msg_planned = plan(msg_op, None).unwrap();
    let env_entities = envelope(KID, [3; 12], 16);
    let env_text = envelope(KID, [4; 12], 16);
    let good_msg = finish(
        msg_op,
        None,
        &msg_planned.input,
        &[("entities".into(), env_entities.clone()), ("text".into(), env_text)],
    )
    .unwrap();
    assert!(check("message.send", &good_msg).is_empty());
    let err = finish(
        msg_op,
        None,
        &msg_planned.input,
        &[("entities".into(), env_entities.clone()), ("text".into(), Value::Null)],
    )
    .unwrap_err();
    assert!(err.contains("text") && err.contains("must_seal"), "{err}");
    let msg_json = json!({
        "kind": "message.send", "scope": "space:s1", "entity_id": "msg1",
        "account_id": "acc", "id": "op_1", "payload": msg,
    })
    .to_string();
    let msg_slots_json = json!({
        "input": crate::seal::enc::b64(&msg_planned.input),
        "slots": [
            {"path": "entities", "envelope": env_entities},
            {"path": "text", "envelope": Value::Null},
        ],
    })
    .to_string();
    let api_err = crate::api::seal_op_finish(&msg_json, "", &msg_slots_json).unwrap_err();
    assert_eq!(api_err, "bad_input");
}

#[test]
fn finish_refuses_op_past_op_depth() {
    // laneB E1 r7 finding 3: `limits` must enforce `OP_DEPTH` (payload depth <= OP_DEPTH - 1,
    // and slot room `position + ENVELOPE_DEPTH <= OP_DEPTH`) so direct `finish` /
    // `api::seal_op_finish` cannot emit an op deeper than `OP_DEPTH` (135) that every JSON
    // reader refuses, and a too-deep payload is refused before `classes::classify`.
    let deep_feed = |nots: usize| -> (Value, String) {
        let mut node = json!({"op": "tag", "value": "deep"});
        for _ in 0..nots {
            node = json!({"op": "not", "arg": node});
        }
        let path = format!("query_ast.{}value", "arg.".repeat(nots));
        (json!({"name": "Deep", "visibility": {"mode": "private"}, "query_ast": node}), path)
    };
    let w_env = |nonce: [u8; 12]| -> Value {
        let ct = pad::padded_len(16) as usize + envelope::TAG_LEN;
        envelope::Envelope { nonce, ct: vec![0x7a; ct], sealer: envelope::Sealer::Wraps(vec![(KID, [0x42; 60])]) }
            .to_value()
    };
    let env_name = envelope(KID, [1; 12], 16);
    let env_deep = w_env([2; 12]);

    // 130 `not` nodes around `tag` -> plain op depth 133; adding a 3-container `w` envelope
    // reaches depth 136 > OP_DEPTH (135), so `plan`, `finish` and `api::seal_op_finish` refuse.
    let (too_deep, deep_path) = deep_feed(130);
    let deep_op = parts("feed.set", &too_deep);
    assert!(plan(deep_op, None).is_err());
    let input = plan_input(deep_op, None).unwrap();
    let slots = vec![("name".to_string(), env_name.clone()), (deep_path.clone(), env_deep.clone())];
    assert!(finish(deep_op, None, &input, &slots).is_err());
    let deep_op_json = json!({
        "kind": "feed.set", "scope": "space:s1", "entity_id": "msg1",
        "account_id": "acc", "id": "op_1", "payload": too_deep,
    })
    .to_string();
    let deep_slots_json = json!({
        "input": crate::seal::enc::b64(&input),
        "slots": [
            {"path": "name", "envelope": env_name},
            {"path": deep_path, "envelope": env_deep},
        ],
    })
    .to_string();
    assert_eq!(crate::api::seal_op_finish(&deep_op_json, "", &deep_slots_json).unwrap_err(), "bad_input");

    // An already-wrapped 130-`not` payload (payload container depth 135 > OP_DEPTH - 1) is
    // refused by `limits` BEFORE `classes::classify` runs.
    let mut wrapped_deep = json!({"op": "tag", "value": env_deep});
    for _ in 0..130 {
        wrapped_deep = json!({"op": "not", "arg": wrapped_deep});
    }
    let wrapped_deep_payload = json!({"name": env_name, "visibility": {"mode": "private"}, "query_ast": wrapped_deep});
    #[cfg(feature = "seal")]
    classes::tests_counter::reset();
    assert_eq!(check("feed.set", &wrapped_deep_payload), vec![(String::new(), "bad_input")]);
    #[cfg(feature = "seal")]
    assert_eq!(classes::tests_counter::get(), 0, "depth cap must refuse before classify");
    #[cfg(feature = "seal")]
    classes::tests_counter::reset();
    assert_eq!(open_plan(parts("feed.set", &wrapped_deep_payload), None).failures, vec![(String::new(), "bad_input")]);
    #[cfg(feature = "seal")]
    assert_eq!(classes::tests_counter::get(), 0, "open_plan depth cap must refuse before classify");

    // Control: 129 `not` nodes + 3-container `w` envelope has total op depth 135 == OP_DEPTH
    // and passes `plan`, `finish`, `api::seal_op_finish`, `check`, and `open_plan`.
    let (at_limit, ok_path) = deep_feed(129);
    let ok_op = parts("feed.set", &at_limit);
    let planned = plan(ok_op, None).unwrap();
    assert_eq!(planned.slots.len(), 2);
    let ok_slots = vec![("name".to_string(), env_name.clone()), (ok_path.clone(), env_deep.clone())];
    let finished = finish(ok_op, None, &planned.input, &ok_slots).unwrap();
    assert!(check("feed.set", &finished).is_empty(), "{:?}", check("feed.set", &finished));
    let opened = open_plan(parts("feed.set", &finished), None);
    assert!(opened.failures.is_empty(), "{:?}", opened.failures);
    assert_eq!(opened.slots.len(), 2);

    let ok_op_json = json!({
        "kind": "feed.set", "scope": "space:s1", "entity_id": "msg1",
        "account_id": "acc", "id": "op_1", "payload": at_limit,
    })
    .to_string();
    let ok_slots_json = json!({
        "input": crate::seal::enc::b64(&planned.input),
        "slots": [
            {"path": "name", "envelope": env_name},
            {"path": ok_path, "envelope": env_deep},
        ],
    })
    .to_string();
    let finished_json = crate::api::seal_op_finish(&ok_op_json, "", &ok_slots_json).unwrap();
    let checked: Value = serde_json::from_str(&crate::api::seal_op_check(&finished_json).unwrap()).unwrap();
    assert_eq!(checked["ok"], json!(true));
    let api_open: Value = serde_json::from_str(&crate::api::seal_op_open_plan(&finished_json, "").unwrap()).unwrap();
    assert_eq!(api_open["failures"], json!([]));
    assert_eq!(api_open["slots"].as_array().unwrap().len(), 2);
}

#[test]
fn open_finish_refuses_non_word_feed_operand() {
    // The opened-value check enforces the word type at a classified sealed feed operand,
    // including when a sibling comes back as a locked placeholder.
    let single_sealed = json!({
        "name": envelope(KID, [1; 12], 16),
        "visibility": {"mode": "private"},
        "query_ast": {"op": "text", "value": envelope(KID, [2; 12], 16)},
    });
    let op_single = parts("feed.set", &single_sealed);
    // control: string operand refills cleanly
    let ok =
        open_finish(op_single, None, &[("name".into(), json!("Therapy")), ("query_ast.value".into(), json!("coping"))])
            .unwrap();
    assert_eq!(ok["query_ast"]["value"], json!("coping"));
    // non-word operand (123) refused by `open_finish`
    assert!(
        open_finish(op_single, None, &[("name".into(), json!("Therapy")), ("query_ast.value".into(), json!(123))],)
            .is_err()
    );

    // `from.name` operand must also be a word
    let from_sealed = json!({
        "name": envelope(KID, [1; 12], 16),
        "visibility": {"mode": "private"},
        "query_ast": {"op": "from", "from": {"type": "name", "name": envelope(KID, [2; 12], 16)}},
    });
    assert!(
        open_finish(
            parts("feed.set", &from_sealed),
            None,
            &[("name".into(), json!("From")), ("query_ast.from.name".into(), json!(123))],
        )
        .is_err()
    );

    // mixed locked sibling (`null` refill) + valid word passes; `null` + non-word (123) fails
    let pair_sealed = json!({
        "name": envelope(KID, [1; 12], 16),
        "visibility": {"mode": "private"},
        "query_ast": {
            "op": "and",
            "args": [
                {"op": "text", "value": envelope(KID, [2; 12], 16)},
                {"op": "tag", "value": envelope(KID, [3; 12], 16)},
            ],
        },
    });
    let op_pair = parts("feed.set", &pair_sealed);
    let ok_locked = open_finish(
        op_pair,
        None,
        &[
            ("name".into(), json!("Therapy")),
            ("query_ast.args.0.value".into(), json!("coping")),
            ("query_ast.args.1.value".into(), Value::Null),
        ],
    )
    .unwrap();
    assert_eq!(ok_locked["query_ast"]["args"][0]["value"], json!("coping"));
    assert_eq!(ok_locked["query_ast"]["args"][1]["value"], Value::Null);
    assert!(
        open_finish(
            op_pair,
            None,
            &[
                ("name".into(), json!("Therapy")),
                ("query_ast.args.0.value".into(), json!(123)),
                ("query_ast.args.1.value".into(), Value::Null),
            ],
        )
        .is_err()
    );

    #[cfg(feature = "seal")]
    {
        let key = [0x11; 32];
        let other = [0x99; 32];
        let resolve = |_: KeyRule, _: Option<&'static str>, _: &[[u8; 16]]| vec![key];

        // single feed.set sealing 123 and sealing null
        let plain_single = json!({
            "name": "Therapy",
            "visibility": {"mode": "private"},
            "query_ast": {"op": "text", "value": "coping"},
        });
        let planned = plan(parts("feed.set", &plain_single), None).unwrap();
        for bad_bytes in [b"123".as_slice(), b"null".as_slice()] {
            let envs: Vec<(String, Value)> = planned
                .slots
                .iter()
                .enumerate()
                .map(|(i, slot)| {
                    let plain = if slot.path == "query_ast.value" { bad_bytes } else { &slot.canonical };
                    let env = cipher::seal_k(&key, &[i as u8 + 1; 12], &slot.ad, plain).unwrap();
                    (slot.path.clone(), env.to_value())
                })
                .collect();
            let sealed = finish(parts("feed.set", &plain_single), None, &planned.input, &envs).unwrap();
            assert_eq!(
                open(parts("feed.set", &sealed), None, resolve).unwrap_err(),
                vec![("query_ast.value".to_string(), "bad_input")],
                "plain {:?}",
                std::str::from_utf8(bad_bytes)
            );
        }

        // mixed feed.set with a locked sibling (`args.1.value` under `other`)
        let plain_pair = json!({
            "name": "Therapy",
            "visibility": {"mode": "private"},
            "query_ast": {
                "op": "and",
                "args": [
                    {"op": "text", "value": "coping"},
                    {"op": "tag", "value": "calm"},
                ],
            },
        });
        let planned = plan(parts("feed.set", &plain_pair), None).unwrap();
        // control: valid string beside locked sibling opens cleanly
        let control_envs: Vec<(String, Value)> = planned
            .slots
            .iter()
            .enumerate()
            .map(|(i, slot)| {
                let k = if slot.path == "query_ast.args.1.value" { &other } else { &key };
                let env = cipher::seal_k(k, &[i as u8 + 1; 12], &slot.ad, &slot.canonical).unwrap();
                (slot.path.clone(), env.to_value())
            })
            .collect();
        let control_sealed = finish(parts("feed.set", &plain_pair), None, &planned.input, &control_envs).unwrap();
        let opened = open(parts("feed.set", &control_sealed), None, resolve).unwrap();
        assert_eq!(opened.locked, vec!["query_ast.args.1.value".to_string()]);
        assert_eq!(opened.op["query_ast"]["args"][0]["value"], json!("coping"));
        assert_eq!(opened.op["query_ast"]["args"][1]["value"], Value::Null);

        // 123 or null beside locked sibling fails at `query_ast.args.0.value`
        for bad_bytes in [b"123".as_slice(), b"null".as_slice()] {
            let envs: Vec<(String, Value)> = planned
                .slots
                .iter()
                .enumerate()
                .map(|(i, slot)| {
                    let k = if slot.path == "query_ast.args.1.value" { &other } else { &key };
                    let plain = if slot.path == "query_ast.args.0.value" { bad_bytes } else { &slot.canonical };
                    let env = cipher::seal_k(k, &[i as u8 + 1; 12], &slot.ad, plain).unwrap();
                    (slot.path.clone(), env.to_value())
                })
                .collect();
            let sealed = finish(parts("feed.set", &plain_pair), None, &planned.input, &envs).unwrap();
            assert_eq!(
                open(parts("feed.set", &sealed), None, resolve).unwrap_err(),
                vec![("query_ast.args.0.value".to_string(), "bad_input")],
                "locked sibling with plain {:?}",
                std::str::from_utf8(bad_bytes)
            );
        }
    }
}

/// Strip `//` and nested `/* ... */` comments from Rust source while respecting strings,
/// raw strings, byte strings, and char literals so markers inside comments never trigger scans
/// and braces inside strings never desync item spans.
fn strip_rust_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut i = 0usize;
    while i < bytes.len() {
        // line comment
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // nested block comment
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            i += 2;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
            continue;
        }
        // raw string: r"...", r#"..."#, br"...", br#"..."#
        let raw_prefix = if bytes[i] == b'b' && i + 1 < bytes.len() && bytes[i + 1] == b'r' {
            Some(2usize)
        } else if bytes[i] == b'r' {
            Some(1usize)
        } else {
            None
        };
        if let Some(plen) = raw_prefix
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            let mut j = i + plen;
            while j < bytes.len() && bytes[j] == b'#' {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'"' {
                let hashes = j - (i + plen);
                let start = i;
                j += 1;
                while j < bytes.len() {
                    if bytes[j] == b'"'
                        && j + 1 + hashes <= bytes.len()
                        && bytes[j + 1..j + 1 + hashes].iter().all(|&b| b == b'#')
                    {
                        j += 1 + hashes;
                        break;
                    }
                    j += 1;
                }
                out.push_str(&source[start..j]);
                i = j;
                continue;
            }
        }
        // normal or byte string literal
        let str_start = if bytes[i] == b'"' {
            Some(i)
        } else if bytes[i] == b'b'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'"'
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            Some(i + 1)
        } else {
            None
        };
        if let Some(q) = str_start {
            let mut j = q + 1;
            while j < bytes.len() {
                if bytes[j] == b'\\' {
                    j = (j + 2).min(bytes.len());
                } else if bytes[j] == b'"' {
                    j += 1;
                    break;
                } else {
                    j += 1;
                }
            }
            out.push_str(&source[i..j]);
            i = j;
            continue;
        }
        // char or byte-char literal (distinguished from lifetime `'a`)
        if bytes[i] == b'\'' {
            let next = i + 1;
            if next < bytes.len() && bytes[next] == b'\\' {
                let mut j = next + 2;
                while j < bytes.len() && bytes[j] != b'\'' {
                    j += 1;
                }
                if j < bytes.len() {
                    j += 1;
                }
                out.push_str(&source[i..j]);
                i = j;
                continue;
            }
            if let Some(ch) = source[next..].chars().next() {
                let after = next + ch.len_utf8();
                if after < bytes.len() && bytes[after] == b'\'' {
                    out.push_str(&source[i..after + 1]);
                    i = after + 1;
                    continue;
                }
            }
        }
        let ch = source[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Skip past a string, raw string, or char literal starting at `i` in `text`, returning the
/// index just after it, or `None` if `i` does not start a literal.
fn skip_rust_literal(text: &str, i: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let raw_prefix = if bytes[i] == b'b' && i + 1 < bytes.len() && bytes[i + 1] == b'r' {
        Some(2usize)
    } else if bytes[i] == b'r' {
        Some(1usize)
    } else {
        None
    };
    if let Some(plen) = raw_prefix
        && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
    {
        let mut j = i + plen;
        while j < bytes.len() && bytes[j] == b'#' {
            j += 1;
        }
        if j < bytes.len() && bytes[j] == b'"' {
            let hashes = j - (i + plen);
            j += 1;
            while j < bytes.len() {
                if bytes[j] == b'"'
                    && j + 1 + hashes <= bytes.len()
                    && bytes[j + 1..j + 1 + hashes].iter().all(|&b| b == b'#')
                {
                    return Some(j + 1 + hashes);
                }
                j += 1;
            }
            return Some(bytes.len());
        }
    }
    if bytes[i] == b'"' {
        let mut j = i + 1;
        while j < bytes.len() {
            if bytes[j] == b'\\' {
                j = (j + 2).min(bytes.len());
            } else if bytes[j] == b'"' {
                return Some(j + 1);
            } else {
                j += 1;
            }
        }
        return Some(bytes.len());
    }
    if bytes[i] == b'\'' {
        let next = i + 1;
        if next < bytes.len() && bytes[next] == b'\\' {
            let mut j = next + 2;
            while j < bytes.len() && bytes[j] != b'\'' {
                j += 1;
            }
            return Some((j + 1).min(bytes.len()));
        }
        if let Some(ch) = text[next..].chars().next() {
            let after = next + ch.len_utf8();
            if after < bytes.len() && bytes[after] == b'\'' {
                return Some(after + 1);
            }
        }
    }
    None
}

/// Whether a `#[cfg(...)]` predicate references `test` as a standalone word.
fn is_test_cfg(attr: &str) -> bool {
    let bytes = attr.as_bytes();
    for (at, _) in attr.match_indices("test") {
        let before_ok = at == 0 || !(bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_');
        let end = at + 4;
        let after_ok = end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

/// A `.rs` file's production code: line endings normalised, comments stripped, and every
/// `#[cfg(test)]` / `#[cfg(all(test, ...))]` module, function, or statement removed cleanly.
fn production_source(source: &str) -> String {
    let no_comments = strip_rust_comments(&source.replace("\r\n", "\n"));
    let bytes = no_comments.as_bytes();
    let mut out = String::with_capacity(no_comments.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(end) = skip_rust_literal(&no_comments, i) {
            out.push_str(&no_comments[i..end]);
            i = end;
            continue;
        }
        if no_comments[i..].starts_with("#[cfg(") {
            // find closing `]` of the attribute
            let mut j = i + 2;
            let mut bdepth = 1usize;
            while j < bytes.len() && bdepth > 0 {
                if let Some(end) = skip_rust_literal(&no_comments, j) {
                    j = end;
                    continue;
                }
                match bytes[j] {
                    b'[' => bdepth += 1,
                    b']' => bdepth -= 1,
                    _ => {}
                }
                j += 1;
            }
            let attr = &no_comments[i..j];
            if is_test_cfg(attr) {
                // skip whitespace and any stacked attributes on the same test item
                let mut k = j;
                loop {
                    while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    if k + 1 < bytes.len() && bytes[k] == b'#' && bytes[k + 1] == b'[' {
                        k += 2;
                        let mut d = 1usize;
                        while k < bytes.len() && d > 0 {
                            if let Some(end) = skip_rust_literal(&no_comments, k) {
                                k = end;
                                continue;
                            }
                            match bytes[k] {
                                b'[' => d += 1,
                                b']' => d -= 1,
                                _ => {}
                            }
                            k += 1;
                        }
                    } else {
                        break;
                    }
                }
                // scan forward to either `;` (statement/use/decl) or `{ ... }` (mod/fn/block),
                // ignoring `;` inside `[T; N]` in function signatures
                let mut item_end = k;
                let mut sig_depth = 0usize;
                while item_end < bytes.len() {
                    if let Some(end) = skip_rust_literal(&no_comments, item_end) {
                        item_end = end;
                        continue;
                    }
                    match bytes[item_end] {
                        b'(' | b'[' => sig_depth += 1,
                        b')' | b']' => sig_depth = sig_depth.saturating_sub(1),
                        b';' if sig_depth == 0 => {
                            item_end += 1;
                            break;
                        }
                        b'{' if sig_depth == 0 => {
                            item_end += item_len(&no_comments[item_end..]);
                            break;
                        }
                        _ => {}
                    }
                    item_end += 1;
                }
                for b in &bytes[i..item_end] {
                    if *b == b'\n' {
                        out.push('\n');
                    }
                }
                i = item_end;
                continue;
            }
        }
        let ch = no_comments[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// The length of the item starting at `text`, through the brace that closes its first `{`,
/// ignoring braces inside string or char literals.
fn item_len(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    while i < bytes.len() {
        if let Some(end) = skip_rust_literal(text, i) {
            i = end;
            continue;
        }
        match bytes[i] {
            b'{' => depth += 1,
            b'}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    panic!("an unclosed item");
}

/// The length of the call starting at `text`, through the parenthesis that closes its first
/// `(`, ignoring parentheses inside string or char literals.
fn item_len_parens(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    while i < bytes.len() {
        if let Some(end) = skip_rust_literal(text, i) {
            i = end;
            continue;
        }
        match bytes[i] {
            b'(' => depth += 1,
            b')' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    panic!("an unclosed call");
}

/// The span of `fn name` (signature and body) in `text`.
fn fn_span(text: &str, name: &str) -> std::ops::Range<usize> {
    let start = [format!("fn {name}("), format!("fn {name}<")]
        .iter()
        .filter_map(|sig| text.find(sig.as_str()))
        .min()
        .unwrap_or_else(|| panic!("fn {name} is gone"));
    start..start + item_len(&text[start..])
}

/// All `(fn_name, span)` ranges of functions in `text`, in source order.
fn fn_spans(text: &str) -> Vec<(String, std::ops::Range<usize>)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    for (at, _) in text.match_indices("fn ") {
        if at > 0 && (bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_') {
            continue;
        }
        let rest = &text[at + 3..];
        let name_len = rest.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
        if name_len == 0 {
            continue;
        }
        let after = rest[name_len..].trim_start();
        if !(after.starts_with('(') || after.starts_with('<')) {
            continue;
        }
        // skip trait method signatures ending in `;` before `{`, ignoring `;` inside `[T; N]`
        let mut j = at + 3 + name_len;
        let mut sig_depth = 0usize;
        let mut has_body = false;
        while j < bytes.len() {
            if let Some(end) = skip_rust_literal(text, j) {
                j = end;
                continue;
            }
            match bytes[j] {
                b'(' | b'[' => sig_depth += 1,
                b')' | b']' => sig_depth = sig_depth.saturating_sub(1),
                b'{' if sig_depth == 0 => {
                    has_body = true;
                    break;
                }
                b';' if sig_depth == 0 => break,
                _ => {}
            }
            j += 1;
        }
        if has_body {
            let end = at + item_len(&text[at..]);
            spans.push((rest[..name_len].to_string(), at..end));
        }
    }
    spans
}

/// The innermost function enclosing byte offset `at` in `spans`, if any.
fn enclosing_fn(spans: &[(String, std::ops::Range<usize>)], at: usize) -> Option<&str> {
    spans.iter().filter(|(_, r)| r.contains(&at)).min_by_key(|(_, r)| r.len()).map(|(n, _)| n.as_str())
}

/// Every standalone `accept(...)` call in `text` (not `fn accept(` or `.accept(`) whose
/// enclosing `(rel_path, fn_name)` is not in `skip_allowed` and whose call text does not
/// explicitly pass `Bind::Measure(`.
fn unmeasured_accept_calls(rel_path: &str, text: &str, skip_allowed: &[(&str, &str)]) -> Vec<String> {
    let bytes = text.as_bytes();
    let spans = fn_spans(text);
    let mut offenders = Vec::new();
    for (at, _) in text.match_indices("accept(") {
        if at > 0 && (bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_' || bytes[at - 1] == b'.') {
            continue;
        }
        if text[..at].ends_with("fn ") {
            continue;
        }
        let call = &text[at..at + item_len_parens(&text[at..])];
        let function = enclosing_fn(&spans, at).unwrap_or_default();
        if !skip_allowed.contains(&(rel_path, function)) && !call.contains("Bind::Measure(") {
            offenders.push(format!("{rel_path}::{function}: {call}"));
        }
    }
    offenders
}

/// Collect all `.rs` files under `dirs` relative to workspace `root`, sorted by normalised path.
fn collect_rs_files(root: &std::path::Path, dirs: &[&str]) -> Vec<(String, String)> {
    fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<(String, String)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
            .map(|r| r.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                walk(root, &path, out);
            } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
                let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                let raw = std::fs::read_to_string(&path).unwrap();
                out.push((rel, raw));
            }
        }
    }
    let mut out = Vec::new();
    for d in dirs {
        walk(root, &root.join(d), &mut out);
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[test]
fn acceptance_and_limits_are_one_function_each() {
    // laneB E1 fix-r6 item 1, r7 finding 6 (D-443): walk every production `.rs` file across
    // `chorus-core`, `chorus-wasm`, and `chorus-ffi` (stripping `#[cfg(...test...)]` items and
    // comments). Every limit is `limits`'s, every state-to-answer decision is `accept`'s, and
    // every production `accept(` call outside `skip_allowed` explicitly passes `Bind::Measure(`.

    // Self-test: indirect `Bind::Skip` (e.g. via a local variable) is caught because every
    // non-exempt call must explicitly pass `Bind::Measure(`.
    assert!(
        !unmeasured_accept_calls(
            "op.rs",
            "fn sneak() { let b = Bind::Skip; accept(Reader::Writer, op, b, None); }",
            &[],
        )
        .is_empty(),
        "indirect Bind::Skip must be caught"
    );
    assert!(
        unmeasured_accept_calls("op.rs", "fn ok() { accept(Reader::Writer, op, Bind::Measure(created), None); }", &[],)
            .is_empty()
    );
    assert!(
        !production_source(
            "/* OP_DEPTH */ // OP_DEPTH\n#[cfg(test)]\nmod t { const X: usize = OP_DEPTH; }\n#[cfg(test)]\nfn f(_: &[u8; 32]) { let _ = OP_DEPTH; }\n"
        )
        .contains("OP_DEPTH")
    );

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let raw_files =
        collect_rs_files(&root, &["crates/chorus-core/src", "crates/chorus-wasm/src", "crates/chorus-ffi/src"]);
    assert!(raw_files.len() >= 30, "expected >= 30 Rust source files, found {}", raw_files.len());
    // A file its parent declares as `#[cfg(test)] mod x;` is test code, like an inline
    // `#[cfg(test)] mod tests { … }` that `production_source` strips (e.g. `server_auth/tests.rs`).
    let test_only = |rel: &str| -> bool {
        let Some((dir, file)) = rel.rsplit_once('/') else { return false };
        let name = file.trim_end_matches(".rs");
        let decls =
            [format!("#[cfg(test)]\nmod {name};"), format!("#[cfg(all(test, feature = \"seal\"))]\nmod {name};")];
        [format!("{dir}.rs"), format!("{dir}/mod.rs")].iter().any(|parent| {
            raw_files.iter().any(|(r, raw)| {
                if r != parent {
                    return false;
                }
                let norm = raw.replace("\r\n", "\n");
                decls.iter().any(|decl| norm.contains(decl))
            })
        })
    };
    let prod_files: Vec<(String, String)> = raw_files
        .iter()
        .filter(|(rel, _)| !test_only(rel))
        .map(|(rel, raw)| (rel.clone(), production_source(raw)))
        .collect();
    assert!(
        test_only("crates/chorus-core/src/server_auth/tests.rs")
            && test_only("crates/chorus-core/src/seal/op/tests.rs")
            && test_only("crates/chorus-core/src/seal/op/open_tests.rs")
            && !test_only("crates/chorus-core/src/seal/op.rs")
    );

    let op_rel = "crates/chorus-core/src/seal/op.rs";
    let op_raw = &raw_files.iter().find(|(r, _)| r == op_rel).expect("op.rs").1;
    let op_text = &prod_files.iter().find(|(r, _)| r == op_rel).expect("op.rs").1;
    assert!(
        prod_files.iter().any(|(r, _)| r == "crates/chorus-wasm/src/lib.rs")
            && prod_files.iter().any(|(r, _)| r == "crates/chorus-ffi/src/lib.rs")
            && prod_files.iter().any(|(r, _)| r == "crates/chorus-core/src/api.rs"),
        "cross-crate walk must cover core, wasm, and ffi"
    );
    // `check_classified` is test-only and must live inside `mod tests`, not production items
    let op_norm = op_raw.replace("\r\n", "\n");
    let op_before_tests = op_norm.split("#[cfg(all(test, feature = \"seal\"))]\nmod tests;").next().unwrap_or("");
    assert!(
        !op_before_tests.contains("fn check_classified("),
        "test-only `check_classified` must live inside `mod tests`"
    );
    // Finding 7: no accidental multi-space line-wrap gap in error reason
    assert!(!op_text.contains("since a writer  "), "collapse stray spaces in Reader::Plain error reason");
    // Merge-prep D-486: no stale `D-260` comments left in `crates/chorus-core/src/seal/`
    for (rel, raw) in &raw_files {
        if rel.starts_with("crates/chorus-core/src/seal/") && rel != op_rel && !test_only(rel) {
            assert!(!raw.contains("D-260"), "{rel} still references D-260 (should be D-486)");
        }
    }
    assert!(!op_before_tests.contains("D-260"), "{op_rel} still references D-260 (should be D-486)");

    let op_span = |name: &str| fn_span(op_text, name);
    let limits = op_span("limits");
    for marker in [
        "MAX_PAYLOAD_BYTES",
        "MAX_PLAN_AD_BYTES",
        "OP_DEPTH",
        "ENVELOPE_DEPTH",
        "OP_WRAPPER_DEPTH",
        "ad_len(",
        "u16::MAX",
        "65_535",
        "65535",
        "serde_json::to_vec(",
    ] {
        let mut stray = Vec::new();
        for (rel, text) in &prod_files {
            let spans = fn_spans(text);
            for (at, _) in text.match_indices(marker) {
                let line = text[..at].lines().last().unwrap_or_default().to_string() + marker;
                let trimmed = line.trim_start();
                let func = enclosing_fn(&spans, at).unwrap_or("");
                let ok = match (rel.as_str(), marker) {
                    (r, _) if r == op_rel && limits.contains(&at) => true,
                    (r, "MAX_PLAN_AD_BYTES") if r == op_rel && trimmed.starts_with("pub const MAX_PLAN_AD_BYTES") => {
                        true
                    }
                    (r, "OP_WRAPPER_DEPTH")
                        if r == op_rel
                            && (trimmed.starts_with("pub const OP_WRAPPER_DEPTH")
                                || trimmed.starts_with("pub const OP_DEPTH")) =>
                    {
                        true
                    }
                    (r, "OP_DEPTH") if r == op_rel && trimmed.starts_with("pub const OP_DEPTH") => true,
                    (r, "ENVELOPE_DEPTH") if r == op_rel && trimmed.starts_with("const ENVELOPE_DEPTH") => true,
                    ("crates/chorus-core/src/api.rs", "OP_WRAPPER_DEPTH" | "OP_DEPTH")
                        if matches!(func, "class_op" | "created_op")
                            || trimmed.starts_with("use crate::seal::op::OP_WRAPPER_DEPTH") =>
                    {
                        true
                    }
                    ("crates/chorus-core/src/op.rs", "MAX_PAYLOAD_BYTES")
                        if func == "validate_inner" || trimmed.starts_with("pub const MAX_PAYLOAD_BYTES") =>
                    {
                        true
                    }
                    ("crates/chorus-core/src/op.rs", "serde_json::to_vec(") if func == "validate_inner" => true,
                    // D-488/D-489's restore-receipt codec (integration, met at the E1 merge): its
                    // strict reader and canonical writer bound a server-authored op's payload by
                    // the same constant `op::validate` does. Not a sealing limit.
                    ("crates/chorus-core/src/server_auth.rs", "MAX_PAYLOAD_BYTES")
                        if matches!(func, "parse_payload" | "write_payload" | "write_value" | "write_count")
                            || trimmed.starts_with("use crate::op::{MAX_PAYLOAD_BYTES") =>
                    {
                        true
                    }
                    ("crates/chorus-core/src/server_auth/json.rs", "MAX_PAYLOAD_BYTES")
                        if func == "op_fields" || trimmed.starts_with("use super::{") =>
                    {
                        true
                    }
                    ("crates/chorus-core/src/front_effective.rs", "serde_json::to_vec(") if func == "fold_events" => {
                        true
                    }
                    ("crates/chorus-core/src/front_history.rs", "serde_json::to_vec(") if func == "interval_id" => true,
                    ("crates/chorus-core/src/seal/ad.rs", "ad_len(") if func == "ad" => true,
                    _ => false,
                };
                if !ok {
                    stray.push(format!("{rel}::{func}: {trimmed}"));
                }
            }
        }
        assert!(stray.is_empty(), "the limit `{marker}` is applied outside `limits`: {stray:?}");
    }
    for marker in ["MAX_PAYLOAD_BYTES", "MAX_PLAN_AD_BYTES", "OP_DEPTH", "ENVELOPE_DEPTH", "ad_len("] {
        assert!(op_text[limits.clone()].contains(marker), "`limits` does not apply `{marker}`");
    }

    // Acceptance decision markers across all production files.
    let op_allowed = [
        op_span("accept"),
        op_span("held"),
        limits,
        op_span("plain_envelopes"),
        op_span("envelope_form_problem"),
        op_span("file_key_problem"),
        op_span("plain_value_problem"),
        op_span("value_problem"),
        op_span("payload_limit"),
    ];
    for marker in [
        "held(",
        "Held::",
        "limits(",
        "plain_envelopes(",
        "envelope_form_problem(",
        "is_padded_len(",
        "file_key_problem(",
        "plain_value_problem(",
    ] {
        let mut stray = Vec::new();
        for (rel, text) in &prod_files {
            let bytes = text.as_bytes();
            let spans = fn_spans(text);
            for (at, _) in text.match_indices(marker) {
                // ignore method calls (`.held(`), identifier suffixes (`cancel_held(`), and
                // unrelated `fn held(` method definitions (e.g. `Replica::held`)
                if marker.ends_with('(')
                    && (text[..at].ends_with("fn ")
                        || (at > 0
                            && (bytes[at - 1].is_ascii_alphanumeric()
                                || bytes[at - 1] == b'_'
                                || bytes[at - 1] == b'.')))
                {
                    continue;
                }
                let func = enclosing_fn(&spans, at).unwrap_or("");
                let ok = match (rel.as_str(), marker) {
                    (r, _) if r == op_rel && op_allowed.iter().any(|r| r.contains(&at)) => true,
                    // Bound the borrowed envelope before finish clones it into the accepted payload.
                    (r, "limits(")
                        if r == op_rel
                            && func == "finish"
                            && text[at..].starts_with("limits(Limit::EnvelopeDepth(envelope))") =>
                    {
                        true
                    }
                    ("crates/chorus-core/src/seal/cipher.rs", "held(") if func == "open" => true,
                    ("crates/chorus-core/src/seal/pad.rs", "is_padded_len(") if func == "is_padded_len" => true,
                    ("crates/chorus-core/src/seal/file.rs", "is_padded_len(") if func == "parse" => true,
                    ("crates/chorus-core/src/api.rs", "is_padded_len(")
                    | ("crates/chorus-wasm/src/lib.rs", "is_padded_len(")
                    | ("crates/chorus-ffi/src/lib.rs", "is_padded_len(")
                        if func == "seal_is_padded_len" =>
                    {
                        true
                    }
                    _ => false,
                };
                if !ok {
                    let line = text[..at].lines().last().unwrap_or_default().trim_start();
                    stray.push(format!("{rel}::{func}: {line}{marker}"));
                }
            }
        }
        assert!(stray.is_empty(), "an acceptance decision (`{marker}`) is made outside `accept`: {stray:?}");
    }
    assert!(op_text[op_span("accept")].contains("file_key_problem("), "`accept` does not apply §3.6's file-key rule");
    for consumer in ["plan_from", "finish", "prepared_open", "open_finish", "check"] {
        assert!(op_text[op_span(consumer)].contains("accept("), "`{consumer}` does not ask `accept`");
    }
    // every production `accept(` call across all crates must explicitly pass `Bind::Measure(`,
    // except the server's keyless `check` which has no coordinates to measure with (r7 finding 6)
    let skip_allowed: &[(&str, &str)] = &[(op_rel, "check")];
    let mut unmeasured = Vec::new();
    for (rel, text) in &prod_files {
        unmeasured.extend(unmeasured_accept_calls(rel, text, skip_allowed));
    }
    assert!(unmeasured.is_empty(), "a writer exit or reader calls `accept` without `Bind::Measure(`: {unmeasured:?}");
    // both writer entries are `plan_from` with their input reader (fix-r6 item 3)
    for entry in ["plan", "reseal"] {
        assert!(op_text[op_span(entry)].contains("plan_from("), "`{entry}` does not go through `plan_from`");
    }
    // the AD builder asks the same per-value predicate the limits ask
    let ad_text = &prod_files.iter().find(|(r, _)| r == "crates/chorus-core/src/seal/ad.rs").expect("ad.rs").1;
    let ad_fn = fn_span(ad_text, "ad");
    assert!(ad_text[ad_fn].contains("ad_len("), "`ad::ad` builds without asking `ad_len`");
}
