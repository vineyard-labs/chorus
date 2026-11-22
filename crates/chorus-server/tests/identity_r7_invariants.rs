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
use chorus_server::{api_data::Principal, digests, ingest, messages, oplog, perms, receipts, reconcile, search_view, visibility};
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

/// Group B: ONE cycle-safe, unbounded-depth same-space ancestor walk applies channel `view`,
/// message audience (asides), and join history (D-133) at EVERY ancestor across sync, digests,
/// REST reads, related writes, notifications, polls, receipts, and search. Valid chains > 32 hops
/// remain accessible; cycles and cross-space hops fail closed.
#[test]
fn group_b_ancestor_walk_matrix() {
    let poll_def =
        json!({"question": "Deep?", "multiple": false, "options": [{"id": "a", "text": "Yes"}, {"id": "b", "text": "No"}]});

    for case in [
        "private_aside_ancestor",
        "prejoin_history_ancestor",
        "root_view_denied",
        "cycle_chain",
        "cross_space_parent",
        "public_control",
    ] {
        let mut w = World::new();
        let alice = w.account("system", "alice");
        let bob = w.account("person", "bob");
        let kai = w.member(&alice, "Kai");
        let pat = w.member(&bob, "Pat");
        let space = w.space(&alice, "shared", "Shared");
        let scope = format!("space:{space}");
        let root = w.channel(&alice, &space, "text", "root", json!({}));

        if case == "prejoin_history_ancestor" {
            // Deny `history` on the space BEFORE Bob joins.
            w.op(
                &alice,
                "space.set_permission",
                &scope,
                &space,
                json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["history"]}),
            );
        } else {
            w.join(&alice, &space, &bob);
        }

        // M0 -> T1 -> M1 -> T2 -> M2 -> T3 -> M3 (3 nested threads deep)
        let m0_extra = if case == "private_aside_ancestor" {
            json!({"visibility": {"mode": "system_only"}})
        } else {
            json!({})
        };
        let t0 = w.at();
        let m0 = w.say_at(&alice, &space, &root, &[&kai], "m0 root", t0, m0_extra);
        let t1 = w.channel(&alice, &space, "thread", "t1", json!({"parent_message_id": m0}));

        if case == "prejoin_history_ancestor" {
            // Bob joins AFTER M0 and T1 exist, BEFORE M1..M3 are sent.
            w.join(&alice, &space, &bob);
        }

        let m1 = w.say(&alice, &space, &t1, &[&kai], "m1 public");
        let t2 = w.channel(&alice, &space, "thread", "t2", json!({"parent_message_id": m1}));
        let m2 = w.say(&alice, &space, &t2, &[&kai], "m2 public");
        let t3_op = {
            let id = w.id();
            w.op(&alice, "channel.create", &scope, &id, json!({"space_id": space, "kind": "thread", "name": "t3", "parent_message_id": m2}))
        };
        let t3 = t3_op.entity().unwrap().to_string();

        if case == "root_view_denied" {
            w.op(
                &alice,
                "channel.set_permission",
                &scope,
                &root,
                json!({"target_type": "account", "target_id": bob, "allow": [], "deny": ["view"]}),
            );
        }

        // M3 in T3 mentions Bob and carries a poll so notifications & polls are exercised too.
        let m3_id = w.id();
        let m3_text = format!("@bob deep check");
        let m3_op = w.op(
            &alice,
            "message.send",
            &scope,
            &m3_id,
            json!({
                "channel_id": t3,
                "authors": [kai],
                "text": m3_text,
                "entities": [{"type": "mention", "offset": 0, "length": 4, "target_type": "account", "target_id": bob}],
                "poll": poll_def,
            }),
        );
        let m3_edit = w.op(
            &alice,
            "message.edit",
            &scope,
            &m3_id,
            json!({"message_id": m3_id, "text": "@bob deep edited", "entities": []}),
        );

        if case == "cycle_chain" {
            w.c.execute("UPDATE channel SET parent_message_id = ?2 WHERE id = ?1", [&t1, &m3_id]).unwrap();
            digests::clear(&w.c).unwrap();
        } else if case == "cross_space_parent" {
            let other = w.space(&alice, "shared", "Other");
            let other_room = w.channel(&alice, &other, "text", "other", json!({}));
            let other_msg = w.say(&alice, &other, &other_room, &[&kai], "foreign");
            w.c.execute("UPDATE channel SET parent_message_id = ?2 WHERE id = ?1", [&t1, &other_msg]).unwrap();
            digests::clear(&w.c).unwrap();
        }

        let expect = case == "public_control";

        // 1. Sync visibility
        assert_eq!(
            visibility::op_visible_to(&w.c, &bob, &m3_op).unwrap(),
            expect,
            "{case}: sync visibility of M3 send"
        );
        assert_eq!(
            visibility::op_visible_to(&w.c, &bob, &m3_edit).unwrap(),
            expect,
            "{case}: sync visibility of M3 edit"
        );
        assert_eq!(
            visibility::op_visible_to(&w.c, &bob, &t3_op).unwrap(),
            expect,
            "{case}: sync visibility of T3 channel.create"
        );

        // 2. Both digest paths agree and match visibility
        let ref_digest = visibility::visible_digest(&w.c, &bob, &scope).unwrap();
        let cached_digest = digests::digest_in(&w.c, &bob, &scope, None).unwrap();
        assert_eq!(cached_digest, ref_digest, "{case}: cached digest matches reference");

        // 3. REST reads: channels, list, one, revisions
        let bob_p = Principal::owner(&bob);
        let chs = messages::channels(&w.c, &bob_p, &space).unwrap().unwrap();
        let has_t3 = chs["items"].as_array().unwrap().iter().any(|c| c["id"] == t3);
        assert_eq!(has_t3, expect, "{case}: GET /spaces/{{id}}/channels lists T3");
        let list = messages::list(&w.c, &bob_p, &t3, &messages::Page::default()).unwrap();
        assert_eq!(list.is_some(), expect, "{case}: GET /channels/{{T3}}/messages");
        let one = messages::one(&w.c, &bob_p, &m3_id).unwrap();
        assert_eq!(one.is_some(), expect, "{case}: GET /messages/{{M3}}");
        let revs = messages::revisions(&w.c, &bob_p, &m3_id).unwrap();
        assert_eq!(revs.is_some(), expect, "{case}: GET /messages/{{M3}}/revisions");

        // 4. Related writes (send in T3, react to M3, new thread under M3)
        let t = w.at();
        let send_t3 = make_op(w.id(), "message.send", &scope, Some(&w.id()), t, 30, json!({"channel_id": t3, "authors": [pat], "text": "reply"}));
        let react_m3 = make_op(w.id(), "reaction.add", &scope, Some(&m3_id), t, 31, json!({"target_type": "message", "target_id": m3_id, "member_id": pat, "emoji": "heart"}));
        let thread_m3 = make_op(w.id(), "channel.create", &scope, Some(&w.id()), t, 32, json!({"space_id": space, "kind": "thread", "name": "t4", "parent_message_id": m3_id}));
        if case != "root_view_denied" {
            // Note: `related_write_allowed` checks aside/history/cycle/cross-space ancestry;
            // `root_view_denied` is enforced by `perms::write_denied`.
            assert_eq!(visibility::related_write_allowed(&w.c, &bob, &send_t3).unwrap(), expect, "{case}: related_write send");
            assert_eq!(visibility::related_write_allowed(&w.c, &bob, &react_m3).unwrap(), expect, "{case}: related_write react");
            assert_eq!(visibility::related_write_allowed(&w.c, &bob, &thread_m3).unwrap(), expect, "{case}: related_write thread");
        }
        // Through ingest, ALL hidden cases refuse Bob's send in T3.
        if !expect {
            let (ack, accepted) = ingest::accept(&w.c, &session(&bob, t), send_t3, t, false).unwrap();
            assert!(accepted.is_none(), "{case}: ingest must refuse Bob sending into T3: {ack:?}");
        }

        // 5. Notifications queued for Bob on M3 (skipped for post-send DB corruption cases)
        if !matches!(case, "cycle_chain" | "cross_space_parent") {
            let queued: i64 = w.c.query_row(
                "SELECT count(*) FROM notification WHERE recipient_account_id = ?1",
                [&bob],
                |r| r.get(0),
            ).unwrap();
            assert_eq!(queued > 0, expect, "{case}: notification queued for Bob on M3 mention");
        }

        // 6. Poll vote on M3
        let vote_t = w.at();
        let vote = make_op(
            w.id(),
            "poll.vote",
            &format!("account:{bob}"),
            Some(&m3_id),
            vote_t,
            33,
            json!({"member_id": pat, "choices": ["a"]}),
        );
        let (_, accepted) = ingest::accept(&w.c, &session(&bob, vote_t), vote, vote_t, false).unwrap();
        assert_eq!(accepted.is_some(), expect, "{case}: poll vote on M3");

        // 7. Read receipts endpoint
        let reads = receipts::reads(&w.c, &bob_p, &t3).unwrap();
        assert_eq!(reads.is_some(), expect, "{case}: GET /channels/{{T3}}/reads");

        // 8. Search CurrentView
        let mut view = search_view::CurrentView::new(&w.c, &bob_p).unwrap();
        assert_eq!(view.channel_visible(&t3).unwrap(), expect, "{case}: search CurrentView channel_visible");
        assert_eq!(view.message(&m3_id).unwrap(), expect, "{case}: search CurrentView message");
    }

    // Deep acyclic chain > 32 hops (Astra 10): 35 nested threads must keep root permissions and
    // visibility, and revoking root `view` must deny the 35th thread too.
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let kai = w.member(&alice, "Kai");
    let pat = w.member(&bob, "Pat");
    let space = w.space(&alice, "shared", "Shared");
    let scope = format!("space:{space}");
    w.join(&alice, &space, &bob);
    let root = w.channel(&alice, &space, "text", "root", json!({}));
    let mut cur_ch = root.clone();
    let mut cur_msg = w.say(&alice, &space, &cur_ch, &[&kai], "hop 0");
    for depth in 1..=35 {
        cur_ch = w.channel(&alice, &space, "thread", &format!("t{depth}"), json!({"parent_message_id": cur_msg}));
        cur_msg = w.say(&alice, &space, &cur_ch, &[&kai], &format!("hop {depth}"));
    }
    let bob_p = Principal::owner(&bob);
    assert!(perms::can(&w.c, &bob, &cur_ch, "view").unwrap(), "35-hop thread keeps view");
    assert!(perms::can(&w.c, &bob, &cur_ch, "send").unwrap(), "35-hop thread keeps send");
    assert!(messages::one(&w.c, &bob_p, &cur_msg).unwrap().is_some(), "35-hop message readable via REST");
    let mut view = search_view::CurrentView::new(&w.c, &bob_p).unwrap();
    assert!(view.message(&cur_msg).unwrap(), "35-hop message readable via search");
    // Bob can send at depth 35
    let reply_id = w.id();
    w.op(&bob, "message.send", &scope, &reply_id, json!({"channel_id": cur_ch, "authors": [pat], "text": "deep ok"}));
    // Revoking `view` on root denies depth 35 across perms, REST, and search
    w.op(
        &alice,
        "channel.set_permission",
        &scope,
        &root,
        json!({"target_type": "account", "target_id": bob, "allow": [], "deny": ["view"]}),
    );
    assert!(!perms::can(&w.c, &bob, &cur_ch, "view").unwrap(), "35-hop thread inherits root denial");
    assert!(messages::one(&w.c, &bob_p, &cur_msg).unwrap().is_none(), "35-hop message hidden after root denial");
    let mut view2 = search_view::CurrentView::new(&w.c, &bob_p).unwrap();
    assert!(!view2.message(&cur_msg).unwrap(), "35-hop search hidden after root denial");
}
