//! Round 7 systemic invariant matrices (Groups A–F).
//!
//! Each group has one table-driven regression matrix that enumerates all of its sites/paths so a
//! new site that skips the shared invariant fails a test.

mod common;

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::sync::Digest;
use chorus_core::time::{ClockSample, TimeSource};
use chorus_server::{digests, ingest, oplog, perms, reconcile, visibility};
use common::identity::{NOW, World};
use serde_json::{Value, json};

fn make_op(
    id: String,
    kind: &str,
    scope: &str,
    entity: Option<&str>,
    at: i64,
    node: u32,
    payload: Value,
) -> Op {
    Op {
        id,
        kind: kind.into(),
        v: 1,
        scope: scope.into(),
        entity_id: entity.map(str::to_string),
        hlc: Hlc::new(at as u64, 0, node),
        device_at: at,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload,
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
    }
}

fn session(account: &str, at: i64) -> ingest::Session {
    ingest::Session {
        account_id: account.into(),
        device_id: "phone".into(),
        sample: ClockSample { server_time: at, mono: None, boot_id: None, offset_ms: 0 },
    }
}

/// Group A: ONE core function answers "which message is this op about?" across validation,
/// restore-window ingest, permissions/foreign-space, related-write aside checks, sync visibility,
/// backfill, and both digest paths.
#[test]
fn group_a_op_subject_matrix() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let kai = w.member(&alice, "Kai");
    let pat = w.member(&bob, "Pat");

    let space = w.space(&alice, "shared", "Shared");
    w.join(&alice, &space, &bob);
    // Give Bob `manage` on the open room (like a moderator, Astra 8) and deny `view` on `#secret`.
    let scope = format!("space:{space}");
    let open = w.channel(&alice, &space, "text", "open", json!({}));
    let secret = w.channel(&alice, &space, "text", "secret", json!({}));
    w.op(
        &alice,
        "channel.set_permission",
        &scope,
        &open,
        json!({"target_type": "account", "target_id": bob, "allow": ["view", "send", "pin", "manage"], "deny": []}),
    );
    w.op(
        &alice,
        "channel.set_permission",
        &scope,
        &secret,
        json!({"target_type": "account", "target_id": bob, "allow": [], "deny": ["view"]}),
    );

    // Another space for cross-space `target_id` spoofing checks.
    let other_space = w.space(&alice, "shared", "Other");
    w.join(&alice, &other_space, &bob);
    let other_room = w.channel(&alice, &other_space, "text", "elsewhere", json!({}));
    let other_msg = w.say(&alice, &other_space, &other_room, &[&kai], "in other space");

    let pub_msg = w.say(&alice, &space, &open, &[&kai], "public words");
    let poll_def = json!({"question": "Lunch?", "multiple": false, "options": [{"id": "a", "text": "Soup"}, {"id": "b", "text": "Tea"}]});
    let at = w.at();
    let aside_poll = w.say_at(
        &alice,
        &space,
        &open,
        &[&kai],
        "private aside poll",
        at,
        json!({"visibility": {"mode": "system_only"}, "poll": poll_def}),
    );
    let secret_msg = w.say(&alice, &space, &secret, &[&kai], "secret channel words");

    // 1. Live writes and unpreserved restore-window writes must reject mismatched `message_id` or `target_id`.
    let restore_at = w.at();
    reconcile::start(&w.c, restore_at).unwrap();
    let mismatch_cases: &[(&str, &str, Value)] = &[
        ("message.edit", "message_id", json!({"message_id": pub_msg, "text": "spoof", "entities": []})),
        ("message.edit", "target_id", json!({"target_id": pub_msg, "text": "spoof", "entities": []})),
        ("message.delete", "message_id", json!({"message_id": pub_msg})),
        ("message.delete", "target_id", json!({"target_id": pub_msg})),
        ("message.restore", "message_id", json!({"message_id": pub_msg})),
        ("message.restore", "target_id", json!({"target_id": pub_msg})),
        ("message.pin", "message_id", json!({"message_id": pub_msg})),
        ("message.pin", "target_id", json!({"target_id": pub_msg})),
        ("message.unpin", "message_id", json!({"message_id": pub_msg})),
        ("message.unpin", "target_id", json!({"target_id": pub_msg})),
        ("message.poll_close", "message_id", json!({"channel_id": open, "message_id": pub_msg})),
        ("message.poll_close", "target_id", json!({"channel_id": open, "target_id": pub_msg})),
    ];
    for restore_flag in [false, true] {
        for (kind, field, payload) in mismatch_cases {
            let t = w.at();
            let op = make_op(w.id(), kind, &scope, Some(&aside_poll), t, 10, payload.clone());
            let (ack, accepted) = ingest::accept(&w.c, &session(&alice, t), op, t, restore_flag).unwrap();
            assert!(accepted.is_none(), "restore={restore_flag} {kind} mismatched {field} must be rejected");
            let err = ack.error.expect("error ack");
            assert_eq!(err.code, "bad_request", "restore={restore_flag} {kind} mismatched {field}: {err:?}");
        }
    }
    // `post.poll_close` with mismatched `message_id` or `post_id` is also rejected.
    let post_id = w.id();
    let post_scope = format!("account:{alice}");
    w.op(&alice, "post.create", &post_scope, &post_id, json!({"authors": [kai], "text": "post poll", "poll": poll_def}));
    for (field, payload) in [
        ("message_id", json!({"message_id": pub_msg})),
        ("post_id", json!({"post_id": pub_msg})),
    ] {
        let (code, _) = w.refusal(&alice, "post.poll_close", &post_scope, &post_id, payload);
        assert_eq!(code, "bad_request", "post.poll_close mismatched {field}");
    }

    // 2. Direct related-write & foreign-space checks (Astra 8): a moderator cannot pass aside or
    //    foreign-space checks by setting `target_id = pub_msg` on a message mutation whose entity
    //    is Alice's private aside or another space's message.
    for kind in ["message.delete", "message.pin", "message.unpin", "message.restore", "message.edit"] {
        let t = w.at();
        let aside_attack = make_op(
            w.id(),
            kind,
            &scope,
            Some(&aside_poll),
            t,
            11,
            json!({"target_id": pub_msg, "text": "mod hijack", "entities": []}),
        );
        assert!(
            !visibility::related_write_allowed(&w.c, &bob, &aside_attack).unwrap(),
            "{kind} with target_id=pub_msg on Alice's aside must be denied by related_write_allowed"
        );
        let (ack, accepted) = ingest::accept(&w.c, &session(&bob, t), aside_attack, t, false).unwrap();
        assert!(accepted.is_none(), "moderator {kind} on Alice's aside must be refused: {ack:?}");

        let foreign_attack = make_op(
            w.id(),
            kind,
            &scope,
            Some(&other_msg),
            t,
            12,
            json!({"target_id": pub_msg, "text": "cross-space", "entities": []}),
        );
        let denied = perms::write_denied(&w.c, &bob, &foreign_attack).unwrap();
        assert!(
            denied.as_deref().is_some_and(|why| why.contains("another space")),
            "{kind} with entity in other space and target_id=pub_msg must fail foreign_space: {denied:?}"
        );
    }
    let aside_deleted: Option<i64> =
        w.c.query_row("SELECT deleted_at FROM message WHERE id = ?1", [&aside_poll], |r| r.get(0)).unwrap();
    assert!(aside_deleted.is_none(), "Alice's private aside must remain undeleted");

    // 3. Stored historical mismatched ops (Astra 1, Hydrogen 1): pre-fix ops already in `op`
    //    with `entity_id` pointing at a hidden message (secret channel OR private aside) and
    //    `payload.message_id = pub_msg` must NOT leak to Bob via `op_visible_to`, backfill,
    //    reference digest, or cached/incremental digest.
    let baseline_ref = visibility::visible_digest(&w.c, &bob, &scope).unwrap();
    let baseline_cached = digests::digest_in(&w.c, &bob, &scope, None).unwrap();
    assert_eq!(baseline_cached, baseline_ref);

    let historical_targets = [("secret_channel", secret_msg.as_str()), ("private_aside", aside_poll.as_str())];
    let historical_kinds: &[(&str, Value)] = &[
        ("message.edit", json!({"message_id": pub_msg, "text": "SECRET LEAKED", "entities": []})),
        ("message.delete", json!({"message_id": pub_msg})),
        ("message.restore", json!({"message_id": pub_msg})),
        ("message.pin", json!({"message_id": pub_msg})),
        ("message.unpin", json!({"message_id": pub_msg})),
        ("message.poll_close", json!({"channel_id": open, "message_id": pub_msg})),
    ];
    for (label, hidden_id) in historical_targets {
        for (kind, payload) in historical_kinds {
            let t = w.at();
            let mut op = make_op(w.id(), kind, &scope, Some(hidden_id), t, 20, payload.clone());
            op.account_id = Some(alice.clone());
            op.device_id = Some("old-phone".into());
            op.occurred_at = Some(t);
            op.received_at = Some(t);
            let seq = oplog::insert(&w.c, &op, false, false).unwrap();
            op.seq = Some(seq);
            chorus_server::project::after_insert(&w.c, &op).unwrap();

            assert!(
                !visibility::op_visible_to(&w.c, &bob, &op).unwrap(),
                "historical {kind} on {label} with payload.message_id=pub_msg must stay hidden from Bob"
            );
            assert!(
                visibility::op_visible_to(&w.c, &alice, &op).unwrap(),
                "control: Alice still sees her own historical {kind}"
            );
        }
    }

    // Both digest paths for Bob must stay identical to the baseline (zero contribution from hidden ops).
    let after_ref = visibility::visible_digest(&w.c, &bob, &scope).unwrap();
    let after_cached = digests::digest_in(&w.c, &bob, &scope, None).unwrap();
    assert_eq!(after_ref, baseline_ref, "reference digest must not include historical mismatched ops on hidden messages");
    assert_eq!(after_cached, baseline_ref, "cached/incremental digest must match reference and exclude hidden ops");

    // Backfill for a fresh public send referencing nothing hidden must still not surface hidden ops.
    let late_id = w.id();
    let late_send = w.op(&alice, "message.send", &scope, &late_id, json!({"channel_id": open, "authors": [kai], "text": "hi"}));
    let backfilled = visibility::backfill_for_public_send(&w.c, &late_send).unwrap();
    for b in backfilled {
        if b.entity() == Some(secret_msg.as_str()) || b.entity() == Some(aside_poll.as_str()) {
            assert!(!visibility::op_visible_to(&w.c, &bob, &b).unwrap(), "backfill leaked hidden op {}", b.kind);
        }
    }

    // Control: a genuine matching edit on `pub_msg` IS visible to Bob and enters both digests.
    let control_edit = w.op(
        &alice,
        "message.edit",
        &scope,
        &pub_msg,
        json!({"message_id": pub_msg, "text": "public edited", "entities": []}),
    );
    assert!(visibility::op_visible_to(&w.c, &bob, &control_edit).unwrap(), "control: matching edit on pub_msg visible");
    let mut expected_control = Digest::default();
    let all_ops = oplog::scope_after(&w.c, &scope, 0, 1000).unwrap();
    for o in &all_ops {
        if visibility::op_visible_to(&w.c, &bob, o).unwrap() {
            expected_control.add(&o.id);
        }
    }
    assert_eq!(visibility::visible_digest(&w.c, &bob, &scope).unwrap(), expected_control);
    assert_eq!(digests::digest_in(&w.c, &bob, &scope, None).unwrap(), expected_control);
    let _ = (NOW, pat, new_id);
}
