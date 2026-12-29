//! Round 7 systemic invariant matrices (Groups A–F).
//!
//! Each group has one table-driven regression matrix that enumerates all of its sites/paths so a
//! new site that skips the shared invariant fails a test.

use crate::common;
use chorus_core::identity::access::Kept;

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::sync::Digest;
use chorus_core::time::{ClockSample, TimeSource};
use chorus_server::{
    access::{
        read::CurrentView,
        write::{rules, target},
    },
    api_data::Principal,
    digests, ingest, messages, oplog, push, receipts, reconcile,
};
use common::identity::{NOW, World};
use serde_json::{Value, json};

fn make_op(id: String, kind: &str, scope: &str, entity: Option<&str>, at: i64, node: u32, payload: Value) -> Op {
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
        unit: Vec::new(),
    }
}

/// Store `o` as a restore replays it (ACCESS.md §2.2: holds are skipped on replay). Since §2.3 holds
/// a live early pin, delete or reaction on a message the server has not seen, a restore is how such
/// an op still reaches the log before its target.
fn replay(c: &rusqlite::Connection, account: &str, mut o: Op, at: i64) -> ingest::Accepted {
    chorus_server::reconcile::start(c, at).unwrap();
    o.account_id = Some(account.to_string());
    o.occurred_at = Some(at);
    let (ack, accepted) = ingest::accept(c, &session(account, at), o, at, true).unwrap();
    accepted.unwrap_or_else(|| panic!("a restore replays it: {ack:?}"))
}

fn session(account: &str, at: i64) -> ingest::Session {
    ingest::Session {
        // a current device: an account with a `chat_exclude:` needs ident4 since R2a2
        caps: chorus_core::sync::ENABLED_CAPS_FOR_RELEASE.iter().map(|c| c.to_string()).collect(),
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
    w.op(
        &alice,
        "post.create",
        &post_scope,
        &post_id,
        json!({"authors": [kai], "text": "post poll", "poll": poll_def}),
    );
    for (field, payload) in [("message_id", json!({"message_id": pub_msg})), ("post_id", json!({"post_id": pub_msg}))] {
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
            !target::related_write_refusal(&w.c, &bob, &aside_attack, false).unwrap().is_none(),
            "{kind} with target_id=pub_msg on Alice's aside must be refused by related_write_refusal"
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
        let denied = crate::common::identity::chat_rules(&w.c, &bob, &foreign_attack);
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
    let baseline_ref = chorus_server::access::read::visible_digest(&w.c, &bob, &scope).unwrap();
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
                !chorus_server::access::read::op_visible_to(&w.c, &bob, &op).unwrap(),
                "historical {kind} on {label} with payload.message_id=pub_msg must stay hidden from Bob"
            );
            assert!(
                chorus_server::access::read::op_visible_to(&w.c, &alice, &op).unwrap(),
                "control: Alice still sees her own historical {kind}"
            );
        }
    }

    // Both digest paths for Bob must stay identical to the baseline (zero contribution from hidden ops).
    let after_ref = chorus_server::access::read::visible_digest(&w.c, &bob, &scope).unwrap();
    let after_cached = digests::digest_in(&w.c, &bob, &scope, None).unwrap();
    assert_eq!(
        after_ref, baseline_ref,
        "reference digest must not include historical mismatched ops on hidden messages"
    );
    assert_eq!(after_cached, baseline_ref, "cached/incremental digest must match reference and exclude hidden ops");

    // Backfill for a fresh public send referencing nothing hidden must still not surface hidden ops.
    let late_id = w.id();
    let late_send =
        w.op(&alice, "message.send", &scope, &late_id, json!({"channel_id": open, "authors": [kai], "text": "hi"}));
    let backfilled = chorus_server::access::read::backfill_for_public_send(&w.c, &late_send).unwrap();
    for b in backfilled {
        if b.entity() == Some(secret_msg.as_str()) || b.entity() == Some(aside_poll.as_str()) {
            assert!(
                !chorus_server::access::read::op_visible_to(&w.c, &bob, &b).unwrap(),
                "backfill leaked hidden op {}",
                b.kind
            );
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
    assert!(
        chorus_server::access::read::op_visible_to(&w.c, &bob, &control_edit).unwrap(),
        "control: matching edit on pub_msg visible"
    );
    let mut expected_control = Digest::default();
    let all_ops = oplog::scope_after(&w.c, &scope, 0, 1000).unwrap();
    for o in &all_ops {
        if chorus_server::access::read::op_visible_to(&w.c, &bob, o).unwrap() {
            expected_control.add(&o.id);
        }
    }
    assert_eq!(chorus_server::access::read::visible_digest(&w.c, &bob, &scope).unwrap(), expected_control);
    assert_eq!(digests::digest_in(&w.c, &bob, &scope, None).unwrap(), expected_control);
    let _ = (NOW, pat, new_id);
}

/// Group B: ONE cycle-safe, unbounded-depth same-space ancestor walk applies channel `view`,
/// message audience (asides), and join history (D-133) at EVERY ancestor across sync, digests,
/// REST reads, related writes, notifications, polls, receipts, and search. Valid chains > 32 hops
/// remain accessible; cycles and cross-space hops fail closed.
#[test]
fn group_b_ancestor_walk_matrix() {
    let poll_def = json!({"question": "Deep?", "multiple": false, "options": [{"id": "a", "text": "Yes"}, {"id": "b", "text": "No"}]});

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
        let m0_extra =
            if case == "private_aside_ancestor" { json!({"visibility": {"mode": "system_only"}}) } else { json!({}) };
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
            w.op(
                &alice,
                "channel.create",
                &scope,
                &id,
                json!({"space_id": space, "kind": "thread", "name": "t3", "parent_message_id": m2}),
            )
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
        let m3_text = "@bob deep check";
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
            chorus_server::access::read::op_visible_to(&w.c, &bob, &m3_op).unwrap(),
            expect,
            "{case}: sync visibility of M3 send"
        );
        assert_eq!(
            chorus_server::access::read::op_visible_to(&w.c, &bob, &m3_edit).unwrap(),
            expect,
            "{case}: sync visibility of M3 edit"
        );
        assert_eq!(
            chorus_server::access::read::op_visible_to(&w.c, &bob, &t3_op).unwrap(),
            expect,
            "{case}: sync visibility of T3 channel.create"
        );

        // 2. Both digest paths agree and match visibility
        let ref_digest = chorus_server::access::read::visible_digest(&w.c, &bob, &scope).unwrap();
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
        let send_t3 = make_op(
            w.id(),
            "message.send",
            &scope,
            Some(&w.id()),
            t,
            30,
            json!({"channel_id": t3, "authors": [pat], "text": "reply"}),
        );
        let react_m3 = make_op(
            w.id(),
            "reaction.add",
            &scope,
            Some(&m3_id),
            t,
            31,
            json!({"target_type": "message", "target_id": m3_id, "member_id": pat, "emoji": "heart"}),
        );
        let thread_m3 = make_op(
            w.id(),
            "channel.create",
            &scope,
            Some(&w.id()),
            t,
            32,
            json!({"space_id": space, "kind": "thread", "name": "t4", "parent_message_id": m3_id}),
        );
        if !matches!(case, "root_view_denied" | "cycle_chain" | "cross_space_parent") {
            // `related_write_refusal` checks aside/history ancestry; root-permission denial,
            // cycles, and cross-space broken chains are refused by `rules::write_decision`
            // (preserving D-271 `chat_read_only` for broken chains, checked right below).
            assert_eq!(
                target::related_write_refusal(&w.c, &bob, &send_t3, false).unwrap().is_none(),
                expect,
                "{case}: related_write send"
            );
            assert_eq!(
                target::related_write_refusal(&w.c, &bob, &react_m3, false).unwrap().is_none(),
                expect,
                "{case}: related_write react"
            );
            assert_eq!(
                target::related_write_refusal(&w.c, &bob, &thread_m3, false).unwrap().is_none(),
                expect,
                "{case}: related_write thread"
            );
        }
        // Through ingest, ALL hidden cases refuse Bob's send in T3.
        if !expect {
            let (ack, accepted) = ingest::accept(&w.c, &session(&bob, t), send_t3, t, false).unwrap();
            assert!(accepted.is_none(), "{case}: ingest must refuse Bob sending into T3: {ack:?}");
        }

        // 5. Notifications queued for Bob on M3 (skipped for post-send DB corruption cases)
        if !matches!(case, "cycle_chain" | "cross_space_parent") {
            let queued: i64 = w
                .c
                .query_row("SELECT count(*) FROM notification WHERE recipient_account_id = ?1", [&bob], |r| r.get(0))
                .unwrap();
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
        let mut view = CurrentView::new(&w.c, &bob_p).unwrap();
        assert_eq!(view.channel_visible(&t3).unwrap(), expect, "{case}: search CurrentView channel_visible");
        assert_eq!(view.message(&m3_id).unwrap(), expect, "{case}: search CurrentView message");
    }

    // Deep acyclic chain at D-442 cap (32 hops): 32 nested threads must keep root permissions and
    // visibility, revoking root `view` must deny the 32nd thread too, and creating the 33rd thread
    // is refused with `thread_too_deep`.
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
    for depth in 1..=32 {
        cur_ch = w.channel(&alice, &space, "thread", &format!("t{depth}"), json!({"parent_message_id": cur_msg}));
        cur_msg = w.say(&alice, &space, &cur_ch, &[&kai], &format!("hop {depth}"));
    }
    let bob_p = Principal::owner(&bob);
    assert!(chorus_server::access::rights::can(&w.c, &bob, &cur_ch, "view").unwrap(), "32-hop thread keeps view");
    assert!(chorus_server::access::rights::can(&w.c, &bob, &cur_ch, "send").unwrap(), "32-hop thread keeps send");
    assert!(messages::one(&w.c, &bob_p, &cur_msg).unwrap().is_some(), "32-hop message readable via REST");
    let mut view = CurrentView::new(&w.c, &bob_p).unwrap();
    assert!(view.message(&cur_msg).unwrap(), "32-hop message readable via search");
    // Bob can send at depth 32
    let reply_id = w.id();
    w.op(&bob, "message.send", &scope, &reply_id, json!({"channel_id": cur_ch, "authors": [pat], "text": "deep ok"}));
    // Creating a 33rd level is refused under D-442
    let t33 = w.id();
    let (dcode, dwhy) = w.refusal(
        &alice,
        "channel.create",
        &scope,
        &t33,
        json!({"space_id": space, "kind": "thread", "name": "t33", "parent_message_id": cur_msg}),
    );
    assert_eq!(dcode, "thread_too_deep");
    assert_eq!(dwhy, "Threads can't nest deeper than 32 levels");
    // Revoking `view` on root denies depth 32 across perms, REST, and search
    w.op(
        &alice,
        "channel.set_permission",
        &scope,
        &root,
        json!({"target_type": "account", "target_id": bob, "allow": [], "deny": ["view"]}),
    );
    assert!(
        !chorus_server::access::rights::can(&w.c, &bob, &cur_ch, "view").unwrap(),
        "32-hop thread inherits root denial"
    );
    assert!(messages::one(&w.c, &bob_p, &cur_msg).unwrap().is_none(), "32-hop message hidden after root denial");
    let mut view2 = CurrentView::new(&w.c, &bob_p).unwrap();
    assert!(!view2.message(&cur_msg).unwrap(), "32-hop search hidden after root denial");
}

/// Group C: judge the RESULT (pure core fold) for speakers and read-only; hold early edits with
/// `unknown_parent`; bind repeat sends/forwards to their existing entity & channel; refuse
/// empty-string author IDs at validation and in attribution extraction.
#[test]
fn group_c_folded_speaker_and_repeat_send_matrix() {
    const EXCLUDED: &str = "this chat is closed to some of your members";
    const KEPT: &str = "this private chat is kept to some of your members";
    const READ_ONLY: &str = "chat_read_only";

    let stored_text = |w: &World, id: &str| -> String {
        w.c.query_row("SELECT text FROM message WHERE id = ?1", [id], |r| r.get(0)).unwrap()
    };
    let stored_authors = |w: &World, id: &str| -> Vec<String> {
        let mut st =
            w.c.prepare("SELECT member_id FROM message_author WHERE message_id = ?1 ORDER BY position").unwrap();
        st.query_map([id], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
    };
    let stored_seg_authors = |w: &World, id: &str| -> Vec<String> {
        let mut st =
            w.c.prepare("SELECT member_id FROM message_segment_author WHERE message_id = ?1 ORDER BY idx, position")
                .unwrap();
        st.query_map([id], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
    };

    // 1. Empty-string author IDs refused in validation AND in rules::write_decision (Hydrogen 2)
    {
        let mut w = World::new();
        let a = w.account("system", "a");
        let kai = w.member(&a, "Kai");
        let june = w.member(&a, "June");
        let space = w.space(&a, "shared", "Shared");
        let scope = format!("space:{space}");
        let room = w.channel(&a, &space, "text", "room", json!({}));
        let open = w.channel(&a, &space, "text", "open", json!({}));
        let existing = w.say(&a, &space, &room, &[&june], "ok");
        w.pref(&a, &format!("chat_exclude:{room}"), json!([kai]));

        for (kind, entity, payload) in [
            ("message.send", w.id(), json!({"channel_id": room, "authors": [""], "text": "x", "entities": []})),
            ("message.forward", w.id(), json!({"channel_id": room, "authors": [""], "text": "x", "entities": []})),
            (
                "message.send",
                w.id(),
                json!({"channel_id": room, "authors": [june], "text": "x", "entities": [], "segments": [{"offset": 0, "length": 1, "authors": [""]}]}),
            ),
            (
                "message.edit",
                existing.clone(),
                json!({"message_id": existing, "authors": [""], "text": "y", "entities": []}),
            ),
            (
                "message.edit",
                existing.clone(),
                json!({"message_id": existing, "authors": [june], "text": "y", "entities": [], "segments": [{"offset": 0, "length": 1, "authors": [""]}]}),
            ),
        ] {
            let (code, _) = w.refusal(&a, kind, &scope, &entity, payload.clone());
            assert_eq!(code, "bad_request", "{kind} empty-string author must be refused by validate_new");
            // An edit can't change a message's top-level `authors` (D-227, ENCRYPTION §3.3): the
            // projector keeps the creating op's, so an edit's `[""]` there names no speaker and only
            // validation refuses it. Everything the projector stores is judged below.
            let inert = kind == "message.edit" && payload.get("segments").is_none();
            // Defense-in-depth: even bypassing validate_new (e.g. restore path), perms refuses it as unattributed (D-272).
            let t = w.at();
            let raw = make_op(w.id(), kind, &scope, Some(&entity), t, 40, payload);
            let denied = crate::common::identity::chat_rules(&w.c, &a, &raw);
            if inert {
                assert_eq!(denied, None, "{kind}: the stored attribution stays June's (D-227)");
                continue;
            }
            assert!(
                denied.as_deref().is_some_and(|why| why.contains(EXCLUDED)),
                "{kind} empty-string author must be refused by rules::write_decision: {denied:?}"
            );
        }
        // Control: empty list `[]` still allowed in an open room; June allowed in excluded room.
        let id1 = w.id();
        w.op(&a, "message.send", &scope, &id1, json!({"channel_id": open, "authors": [], "text": "unattributed ok"}));
        let id2 = w.id();
        w.op(&a, "message.send", &scope, &id2, json!({"channel_id": room, "authors": [june], "text": "june ok"}));
    }

    // 2. Early `message.edit` before `message.send` is held with retryable `unknown_parent` (Astra 4, Hydrogen 5)
    for is_dm in [false, true] {
        let mut w = World::new();
        let a = w.account("system", "a");
        let b = w.account("person", "b");
        let kai = w.member(&a, "Kai");
        let june = w.member(&a, "June");
        let (space, chat, expected_text) = if is_dm {
            let (space, _) = common::identity::dm(&mut w, &a, &b);
            let chat = w.private_channel(&a, &space, "Kept", &[&june]);
            (space, chat, KEPT)
        } else {
            let space = w.space(&a, "shared", "Shared");
            w.join(&a, &space, &b);
            let chat = w.channel(&a, &space, "text", "room", json!({}));
            w.pref(&a, &format!("chat_exclude:{chat}"), json!([kai]));
            (space, chat, EXCLUDED)
        };
        let scope = format!("space:{space}");
        let msg_id = w.id();
        let t_send = w.at();
        let t_edit = t_send + 200;

        // Push early edit (HLC t_edit) BEFORE send arrives -> must be held (`unknown_parent`, retry=true).
        // It attributes its words to Kai through `segments`: an edit can't change the top-level
        // `authors` (D-227), but it does rewrite the segments.
        let early_edit = make_op(
            w.id(),
            "message.edit",
            &scope,
            Some(&msg_id),
            t_edit,
            41,
            json!({"message_id": msg_id, "text": "blocked", "entities": [],
                   "segments": [{"offset": 0, "length": 7, "authors": [kai]}]}),
        );
        let (ack, accepted) = ingest::accept(&w.c, &session(&a, t_edit), early_edit.clone(), t_edit, false).unwrap();
        assert!(accepted.is_none(), "is_dm={is_dm}: early edit must not be accepted before its send");
        let err = ack.error.expect("early edit error");
        assert_eq!(err.code, "unknown_parent", "is_dm={is_dm}: early edit must hold as unknown_parent: {err:?}");
        assert!(err.retry, "is_dm={is_dm}: early edit hold must be retryable");

        // Now send arrives (HLC t_send, allowed author June) -> accepted cleanly
        let send = make_op(
            w.id(),
            "message.send",
            &scope,
            Some(&msg_id),
            t_send,
            42,
            json!({"channel_id": chat, "authors": [june], "text": "ok", "entities": []}),
        );
        let (ack, accepted) = ingest::accept(&w.c, &session(&a, t_send), send, t_send, false).unwrap();
        assert!(ack.error.is_none() && accepted.is_some(), "send must succeed: {ack:?}");
        assert_eq!(stored_text(&w, &msg_id), "ok");
        assert_eq!(stored_authors(&w, &msg_id), vec![june.clone()]);

        // Retrying the held edit now hits the speaker policy and is permanently refused
        let (ack, accepted) = ingest::accept(&w.c, &session(&a, t_edit + 10), early_edit, t_edit + 10, false).unwrap();
        assert!(accepted.is_none());
        let err = ack.error.expect("refused after send");
        assert_eq!(err.code, "forbidden");
        assert!(err.message.contains(expected_text), "is_dm={is_dm}: {err:?}");
        assert_eq!(stored_text(&w, &msg_id), "ok");
        assert_eq!(stored_authors(&w, &msg_id), vec![june.clone()]);

        // Control: an early edit with permitted author June holds first, then succeeds after send
        let msg2 = w.id();
        let t2 = w.at();
        let ok_edit = make_op(
            w.id(),
            "message.edit",
            &scope,
            Some(&msg2),
            t2 + 200,
            43,
            json!({"message_id": msg2, "text": "edited ok", "authors": [june], "entities": []}),
        );
        let (ack, accepted) = ingest::accept(&w.c, &session(&a, t2 + 200), ok_edit.clone(), t2 + 200, false).unwrap();
        assert!(accepted.is_none() && ack.error.as_ref().is_some_and(|e| e.code == "unknown_parent" && e.retry));
        let send2 = make_op(
            w.id(),
            "message.send",
            &scope,
            Some(&msg2),
            t2,
            44,
            json!({"channel_id": chat, "authors": [june], "text": "initial", "entities": []}),
        );
        assert!(ingest::accept(&w.c, &session(&a, t2), send2, t2, false).unwrap().1.is_some());
        assert!(ingest::accept(&w.c, &session(&a, t2 + 210), ok_edit, t2 + 210, false).unwrap().1.is_some());
        assert_eq!(stored_text(&w, &msg2), "edited ok");
    }

    // 3. Field clocks LWW split & implicit segment regeneration (Astra 5)
    {
        let mut w = World::new();
        let a = w.account("system", "a");
        let kai = w.member(&a, "Kai");
        let june = w.member(&a, "June");
        let space = w.space(&a, "shared", "Shared");
        let scope = format!("space:{space}");
        let room = w.channel(&a, &space, "text", "room", json!({}));

        // 3a. Field-clock LWW split: text at T+100, authors/segments bumped to T+300, offline edit at T+200
        let t_base = w.at();
        let m1 = w.id();
        let send_m1 = make_op(
            w.id(),
            "message.send",
            &scope,
            Some(&m1),
            t_base + 100,
            50,
            json!({"channel_id": room, "authors": [kai], "text": "v1", "entities": []}),
        );
        assert!(ingest::accept(&w.c, &session(&a, t_base + 100), send_m1, t_base + 100, false).unwrap().1.is_some());
        // Edit at T+300 touches ONLY authors & segments (still Kai), leaving text's clock at T+100
        let edit_300 = make_op(
            w.id(),
            "message.edit",
            &scope,
            Some(&m1),
            t_base + 300,
            51,
            json!({"message_id": m1, "authors": [kai], "segments": [{"offset": 0, "length": 2, "authors": [kai]}]}),
        );
        assert!(ingest::accept(&w.c, &session(&a, t_base + 300), edit_300, t_base + 300, false).unwrap().1.is_some());

        // Now exclude Kai
        w.pref(&a, &format!("chat_exclude:{room}"), json!([kai]));

        // Intervening offline edit at T+200 proposes text="new words" (wins > T+100) and authors=[June] (loses < T+300)
        let edit_200 = make_op(
            w.id(),
            "message.edit",
            &scope,
            Some(&m1),
            t_base + 200,
            52,
            json!({
                "message_id": m1,
                "text": "new words",
                "entities": [],
                "authors": [june],
                "segments": [{"offset": 0, "length": 9, "authors": [june]}],
            }),
        );
        let (ack, accepted) = ingest::accept(&w.c, &session(&a, t_base + 350), edit_200, t_base + 350, false).unwrap();
        assert!(accepted.is_none(), "T+200 edit leaves new words under stored Kai (T+300) and must be refused");
        assert!(ack.error.as_ref().is_some_and(|e| e.message.contains(EXCLUDED)), "{ack:?}");
        assert_eq!(stored_text(&w, &m1), "v1");

        // An edit at T+400 wins text and segments, but the message's own `authors` stay Kai's: an
        // edit can't give a message to other authors (D-227, ENCRYPTION §3.3), so it is refused too.
        let edit_400 = make_op(
            w.id(),
            "message.edit",
            &scope,
            Some(&m1),
            t_base + 400,
            53,
            json!({
                "message_id": m1,
                "text": "clean",
                "entities": [],
                "authors": [june],
                "segments": [{"offset": 0, "length": 5, "authors": [june]}],
            }),
        );
        let (ack, accepted) = ingest::accept(&w.c, &session(&a, t_base + 400), edit_400, t_base + 400, false).unwrap();
        assert!(accepted.is_none(), "the stored Kai attribution stays: {ack:?}");
        assert!(ack.error.as_ref().is_some_and(|e| e.message.contains(EXCLUDED)), "{ack:?}");
        assert_eq!(stored_text(&w, &m1), "v1");
        assert_eq!(stored_authors(&w, &m1), vec![kai.clone()]);

        // 3b. An authors-only edit changes nothing stored (D-227), with or without explicit segments
        let room2 = w.channel(&a, &space, "text", "room2", json!({}));
        let m_implicit = w.say(&a, &space, &room2, &[&kai], "kai wrote");
        let m_explicit = {
            let id = w.id();
            w.op(
                &a,
                "message.send",
                &scope,
                &id,
                json!({
                    "channel_id": room2,
                    "authors": [kai],
                    "text": "kai seg",
                    "entities": [],
                    "segments": [{"offset": 0, "length": 7, "authors": [kai]}],
                }),
            );
            id
        };
        w.pref(&a, &format!("chat_exclude:{room2}"), json!([kai]));
        // Implicit segment: an edit's `authors` is not stored, so the implicit segment stays Kai's and
        // the edit is judged as Kai speaking in a chat closed to Kai -> refused, nothing changes
        let why =
            w.refused(&a, "message.edit", &scope, &m_implicit, json!({"message_id": m_implicit, "authors": [june]}));
        assert!(why.contains(EXCLUDED), "the implicit [Kai] segment stays: {why}");
        assert_eq!(stored_authors(&w, &m_implicit), vec![kai.clone()]);
        assert_eq!(stored_seg_authors(&w, &m_implicit), vec![kai.clone()]);
        // Explicit segment: changing only `authors` leaves explicit `[kai]` segment -> MUST BE REFUSED!
        let why =
            w.refused(&a, "message.edit", &scope, &m_explicit, json!({"message_id": m_explicit, "authors": [june]}));
        assert!(why.contains(EXCLUDED), "explicit [Kai] segment survives authors-only edit: {why}");
    }

    // 4. Repeated `message.send` / `message.forward` omitting or changing `channel_id` (Astra 6)
    {
        let mut w = World::new();
        let a = w.account("system", "a");
        let kai = w.member(&a, "Kai");
        let june = w.member(&a, "June");
        let space = w.space(&a, "shared", "Shared");
        let scope = format!("space:{space}");
        let archived_room = w.channel(&a, &space, "text", "archived_room", json!({}));
        let excl_room = w.channel(&a, &space, "text", "excl_room", json!({}));
        let open_room = w.channel(&a, &space, "text", "open_room", json!({}));

        let t1 = w.at();
        let m_arch = w.id();
        let orig_send = make_op(
            w.id(),
            "message.send",
            &scope,
            Some(&m_arch),
            t1,
            60,
            json!({"channel_id": archived_room, "authors": [june], "text": "original", "entities": []}),
        );
        assert!(ingest::accept(&w.c, &session(&a, t1), orig_send.clone(), t1, false).unwrap().1.is_some());
        let m_excl = w.say(&a, &space, &excl_room, &[&june], "stay clean");

        w.op(&a, "channel.archive", &scope, &archived_room, json!({}));
        w.pref(&a, &format!("chat_exclude:{excl_room}"), json!([kai]));

        // Exact op-id retry remains idempotent
        let (ack, dup) = ingest::accept(&w.c, &session(&a, t1 + 50), orig_send, t1 + 50, false).unwrap();
        assert!(ack.error.is_none() && dup.is_none(), "exact retry must stay idempotent");

        // Any distinct-op-id repeat send/forward on an existing message MUST be refused (Opus 4 / Hydrogen 1)
        for kind in ["message.send", "message.forward"] {
            let (code, why) =
                w.refusal(&a, kind, &scope, &m_arch, json!({"authors": [june], "text": "tampered", "entities": []}));
            assert!(
                code == "forbidden" || code == READ_ONLY,
                "repeat {kind} without channel_id into archived room: {code} {why}"
            );
            assert_eq!(stored_text(&w, &m_arch), "original");

            // Naming a different channel_id on an existing message -> refused
            let (code2, why2) = w.refusal(
                &a,
                kind,
                &scope,
                &m_arch,
                json!({"channel_id": open_room, "authors": [june], "text": "moved", "entities": []}),
            );
            assert!(code2 == "forbidden" || code2 == READ_ONLY, "repeat {kind} moving channel: {code2} {why2}");
            assert_eq!(stored_text(&w, &m_arch), "original");

            // Repeat send/forward without channel_id with excluded speaker in live excluded room -> refused
            let (code3, why3) =
                w.refusal(&a, kind, &scope, &m_excl, json!({"authors": [kai], "text": "sneak", "entities": []}));
            assert_eq!(code3, "forbidden", "repeat {kind} without channel_id in excluded room: {why3}");
            assert_eq!(stored_text(&w, &m_excl), "stay clean");
        }
    }
}

/// Opus 4 & Hydrogen 1: a distinct-op-id repeat `message.send` / `message.forward` targeting an
/// already-projected message is refused so (A) omitting `channel_id` cannot cause silent replica
/// divergence and (B) omitting `visibility` on a private aside cannot leak aside text as public
/// in sync, digests, or notifications. Exact op-id retries remain idempotent.
#[test]
fn a_distinct_repeat_send_cannot_change_an_existing_message() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let kai = w.member(&alice, "Kai");
    let space = w.space(&alice, "shared", "Shared");
    let scope = format!("space:{space}");
    w.join(&alice, &space, &bob);
    let open = w.channel(&alice, &space, "text", "open", json!({}));

    // Sequence A: public message M_pub; distinct repeat send/forward omitting `channel_id` -> refused
    let m_pub = w.say(&alice, &space, &open, &[&kai], "original public");
    for kind in ["message.send", "message.forward"] {
        let (code, why) =
            w.refusal(&alice, kind, &scope, &m_pub, json!({"authors": [kai], "text": "diverged", "entities": []}));
        assert_eq!(code, "forbidden", "repeat {kind} omitting channel_id must be refused: {why}");
        let stored: String = w.c.query_row("SELECT text FROM message WHERE id = ?1", [&m_pub], |r| r.get(0)).unwrap();
        assert_eq!(stored, "original public", "stored text must stay untouched");
    }

    // Sequence B: private aside M_aside; distinct repeat send/forward omitting `visibility` -> refused
    let t_aside = w.at();
    let m_aside =
        w.say_at(&alice, &space, &open, &[&kai], "secret 1", t_aside, json!({"visibility": {"mode": "system_only"}}));
    for kind in ["message.send", "message.forward"] {
        let (code, why) = w.refusal(
            &alice,
            kind,
            &scope,
            &m_aside,
            json!({
                "channel_id": open,
                "authors": [kai],
                "text": "@bob secret 2",
                "entities": [{"type": "mention", "offset": 0, "length": 4, "target_type": "account", "target_id": bob}],
            }),
        );
        assert_eq!(code, "forbidden", "repeat {kind} on private aside must be refused: {why}");
        let stored: String = w.c.query_row("SELECT text FROM message WHERE id = ?1", [&m_aside], |r| r.get(0)).unwrap();
        assert_eq!(stored, "secret 1", "aside text must stay untouched");
    }
    // Bob has 0 notifications and Bob's digests agree with visibility
    let notifs_bob: i64 =
        w.c.query_row("SELECT count(*) FROM notification WHERE recipient_account_id = ?1", [&bob], |r| r.get(0))
            .unwrap();
    assert_eq!(notifs_bob, 0, "repeat send on aside must queue 0 notifications for Bob");
    assert_eq!(
        digests::digest_in(&w.c, &bob, &scope, None).unwrap(),
        chorus_server::access::read::visible_digest(&w.c, &bob, &scope).unwrap()
    );
}

/// Group D: at delivery time (`activity::process_due`), EVERY notification kind rechecks full
/// current access to its source (Group B ancestor walk + `view` + `scope_access` + undeleted +
/// current `ChatPolicy`), re-filters `poll_nudge` recipients against current `Kept::Members`, and
/// refreshes/cancels `member_dm` title and `reply_as` when a kept chat changes.
#[test]
fn group_d_notification_delivery_recheck_matrix() {
    use p256::elliptic_curve::sec1::ToSec1Point;

    let attach_push = |w: &World, account: &str, device_id: &str, seed: u8| {
        w.c.execute(
            "INSERT INTO device (id, account_id, short_id, name, platform, public_key, created_at)
             VALUES (?1, ?2, ?3, 'Phone', 'android', 'k', 0)",
            rusqlite::params![device_id, account, format!("dev{seed:05}")],
        )
        .unwrap();
        let ua = p256::SecretKey::from_slice(&[seed; 32]).unwrap();
        let reg = push::Registration {
            endpoint: format!("https://ntfy.example/up{seed}?up=1"),
            p256dh: push::b64url(ua.public_key().to_sec1_point(false).as_bytes()),
            auth: push::b64url(&[seed; 16]),
        };
        push::register(&w.c, device_id, &reg).unwrap();
    };
    let notif_state = |w: &World, account: &str| -> (i64, i64, i64) {
        let pending: i64 = w.c.query_row(
            "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND delivered_at IS NULL AND cancelled_at IS NULL",
            [account],
            |r| r.get(0),
        ).unwrap();
        let delivered: i64 =
            w.c.query_row(
                "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND delivered_at IS NOT NULL",
                [account],
                |r| r.get(0),
            )
            .unwrap();
        let cancelled: i64 =
            w.c.query_row(
                "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND cancelled_at IS NOT NULL",
                [account],
                |r| r.get(0),
            )
            .unwrap();
        (pending, delivered, cancelled)
    };

    // 1. Access revocation between enqueue and delivery across nested threads (Astra 2)
    for revocation in [
        "root_view_revoked",
        "source_message_deleted",
        "root_channel_archived",
        "recipient_left_space",
        "history_denied_for_ancestor",
    ] {
        let mut w = World::new();
        let alice = w.account("system", "alice");
        let bob = w.account("person", "bob");
        let carol = w.account("person", "carol");
        let kai = w.member(&alice, "Kai");
        attach_push(&w, &bob, "bob-phone", 11);
        attach_push(&w, &carol, "carol-phone", 12);

        let space = w.space(&alice, "shared", "Shared");
        let scope = format!("space:{space}");
        let root = w.channel(&alice, &space, "text", "root", json!({}));
        let m0 = w.say(&alice, &space, &root, &[&kai], "m0");
        let t1 = w.channel(&alice, &space, "thread", "t1", json!({"parent_message_id": m0}));

        // Bob and Carol join AFTER m0 (so revoking `history` hides m0 and everything under t1)
        w.join(&alice, &space, &bob);
        w.join(&alice, &space, &carol);
        let m1 = w.say(&alice, &space, &t1, &[&kai], "m1");
        let t2 = w.channel(&alice, &space, "thread", "t2", json!({"parent_message_id": m1}));

        // Alice mentions both Bob and Carol in T2 -> 1 pending notification each
        let m2 = w.id();
        w.op(
            &alice,
            "message.send",
            &scope,
            &m2,
            json!({
                "channel_id": t2,
                "authors": [kai],
                "text": "@bob @carol secret body",
                "entities": [
                    {"type": "mention", "offset": 0, "length": 4, "target_type": "account", "target_id": bob},
                    {"type": "mention", "offset": 5, "length": 6, "target_type": "account", "target_id": carol},
                ],
            }),
        );
        assert_eq!(notif_state(&w, &bob), (1, 0, 0), "{revocation}: queued for Bob");
        assert_eq!(notif_state(&w, &carol), (1, 0, 0), "{revocation}: queued for Carol");

        // Mutate access between enqueue and delivery
        let carol_still_gets = match revocation {
            "root_view_revoked" => {
                w.op(
                    &alice,
                    "channel.set_permission",
                    &scope,
                    &root,
                    json!({"target_type": "account", "target_id": bob, "allow": [], "deny": ["view"]}),
                );
                true
            }
            "source_message_deleted" => {
                w.op(&alice, "message.delete", &scope, &m2, json!({}));
                false
            }
            "root_channel_archived" => {
                w.op(&alice, "channel.archive", &scope, &root, json!({}));
                false
            }
            "recipient_left_space" => {
                w.op(&bob, "space.leave", &scope, &space, json!({"account_id": bob}));
                true
            }
            "history_denied_for_ancestor" => {
                w.op(
                    &alice,
                    "space.set_permission",
                    &scope,
                    &space,
                    json!({"target_type": "account", "target_id": bob, "allow": [], "deny": ["history"]}),
                );
                true
            }
            _ => unreachable!(),
        };

        let out = w.due();
        assert_eq!(notif_state(&w, &bob), (0, 0, 1), "{revocation}: Bob's notification must be cancelled");
        let bob_pushes = out.pushes.iter().filter(|p| p.endpoint.contains("up11")).count();
        assert_eq!(bob_pushes, 0, "{revocation}: zero pushes for Bob");
        let carol_pushes = out.pushes.iter().filter(|p| p.endpoint.contains("up12")).count();
        if carol_still_gets {
            assert_eq!(notif_state(&w, &carol), (0, 1, 0), "{revocation}: control Carol delivered");
            assert_eq!(carol_pushes, 1, "{revocation}: control Carol gets 1 push");
        } else {
            assert_eq!(notif_state(&w, &carol), (0, 0, 1), "{revocation}: Carol also cancelled");
            assert_eq!(carol_pushes, 0, "{revocation}: zero pushes for Carol");
        }
    }

    // 2. Queued `poll_nudge` after kept chat changes (Astra 7)
    let poll_def = json!({"question": "Dinner?", "multiple": false, "options": [{"id": "a", "text": "Soup"}, {"id": "b", "text": "Tea"}]});
    for scenario in ["sole_removed", "partial_narrowed", "unchanged_control"] {
        let mut w = World::new();
        let a = w.account("system", "a");
        let b = w.account("person", "b");
        attach_push(&w, &a, "a-phone", 21);
        let (space, _) = common::identity::dm(&mut w, &a, &b);
        let scope = format!("space:{space}");
        let kai = w.member(&a, "Kai");
        let june = w.member(&a, "June");
        let initial_kept: Vec<&str> = if scenario == "partial_narrowed" { vec![&kai, &june] } else { vec![&kai] };
        let chat = w.private_channel(&a, &space, "Kept", &initial_kept);
        let t = w.at();
        let poll = w.say_at(&a, &space, &chat, &[&kai], "Dinner?", t, json!({"poll": poll_def}));

        let nudged_ids: Vec<&str> = if scenario == "partial_narrowed" { vec![&kai, &june] } else { vec![&kai] };
        w.op(&a, "poll.nudge", &format!("account:{a}"), &poll, json!({"member_ids": nudged_ids, "by_member_id": kai}));
        assert_eq!(notif_state(&w, &a), (1, 0, 0), "{scenario}: nudge queued");

        if scenario != "unchanged_control" {
            // Re-keep chat to [June] only (removing Kai!) before delivery
            w.op(&a, "channel.set", &scope, &chat, json!({"member_ids": [june]}));
        }
        let out = w.due();
        let pushes = out.pushes.iter().filter(|p| p.endpoint.contains("up21")).count();
        match scenario {
            "sole_removed" => {
                assert_eq!(notif_state(&w, &a), (0, 0, 1), "sole removed nudge recipient must cancel");
                assert_eq!(pushes, 0, "zero pushes when sole nudged member removed");
            }
            "partial_narrowed" => {
                assert_eq!(notif_state(&w, &a), (0, 1, 0), "remaining eligible member still delivers");
                assert_eq!(pushes, 1);
                let payload: String =
                    w.c.query_row(
                        "SELECT payload FROM notification WHERE recipient_account_id = ?1 AND kind = 'poll_nudge'",
                        [&a],
                        |r| r.get(0),
                    )
                    .unwrap();
                let v: Value = serde_json::from_str(&payload).unwrap();
                let title = v["title"].as_str().unwrap_or("");
                assert!(
                    title.contains("June") && !title.ends_with("Kai") && !title.contains("Kai and June"),
                    "narrowed nudge title must drop removed Kai: {title}"
                );
            }
            "unchanged_control" => {
                assert_eq!(notif_state(&w, &a), (0, 1, 0));
                assert_eq!(pushes, 1);
            }
            _ => unreachable!(),
        }
    }

    // 3. Ordinary `member_dm` notification after chat is re-kept (Astra 7: stale title & reply_as)
    for june_fronting in [false, true] {
        let mut w = World::new();
        let a = w.account("system", "a");
        let b = w.account("person", "b");
        attach_push(&w, &a, "a-phone", 31);
        let (space, _) = common::identity::dm(&mut w, &a, &b);
        let scope = format!("space:{space}");
        let kai = w.member(&a, "Kai");
        let june = w.member(&a, "June");
        let robin = w.member(&b, "Robin");
        let chat = w.private_channel(&a, &space, "Kept", &[&kai]);
        // Kai is fronting when Robin sends -> member_dm notification queued for Kai
        w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": kai, "level": "front"}]));
        w.say(&b, &space, &chat, &[&robin], "hey there");
        assert_eq!(notif_state(&w, &a), (1, 0, 0));

        // Before delivery, re-keep chat to [June]
        w.op(&a, "channel.set", &scope, &chat, json!({"member_ids": [june]}));
        if june_fronting {
            w.legacy_switch(&a, json!([{"subject_type": "member", "subject_id": june, "level": "front"}]));
        }
        let out = w.due();
        let pushes = out.pushes.iter().filter(|p| p.endpoint.contains("up31")).count();
        if !june_fronting {
            assert_eq!(notif_state(&w, &a), (0, 0, 1), "June not fronting: re-kept member_dm cancels");
            assert_eq!(pushes, 0);
        } else {
            assert_eq!(
                notif_state(&w, &a),
                (0, 1, 0),
                "June fronting: re-kept member_dm delivers with refreshed title/reply_as"
            );
            assert_eq!(pushes, 1);
            let payload: String =
                w.c.query_row(
                    "SELECT payload FROM notification WHERE recipient_account_id = ?1 AND kind = 'member_dm'",
                    [&a],
                    |r| r.get(0),
                )
                .unwrap();
            let v: Value = serde_json::from_str(&payload).unwrap();
            let title = v["title"].as_str().unwrap_or("");
            assert!(title.contains("for June") && !title.contains("for Kai"), "refreshed member_dm title: {title}");
            assert_eq!(v["reply_as"].as_str(), Some(june.as_str()), "refreshed member_dm reply_as: {v}");
        }
    }
}

/// Group E: refusal order never leaks hidden channel/aside state before visibility/view/ownership.
/// Ordered decision: not visible / private aside / not author -> `forbidden` first; only then
/// D-271 `chat_read_only` with its exact code and text.
#[test]
fn group_e_refusal_order_matrix() {
    const READ_ONLY: &str = "chat_read_only";

    for state in ["archived", "deleted", "deleted_space"] {
        let mut w = World::new();
        let alice = w.account("system", "alice");
        let bob = w.account("person", "bob");
        let guest = w.account("person", "guest");
        let kai = w.member(&alice, "Kai");
        let pat = w.member(&bob, "Pat");
        let gmem = w.member(&guest, "Guest");

        let space = w.space(&alice, "shared", "Shared");
        let scope = format!("space:{space}");
        w.join(&alice, &space, &bob);
        // Bob is read_only (has `view` on open, lacks `send`), and denied `view` on secret.
        w.op(&alice, "space.set_role", &scope, &space, json!({"account_id": bob, "role": "read_only"}));
        let open = w.channel(&alice, &space, "text", "open", json!({}));
        let secret = w.channel(&alice, &space, "text", "secret", json!({}));
        w.op(
            &alice,
            "channel.set_permission",
            &scope,
            &secret,
            json!({"target_type": "account", "target_id": bob, "allow": [], "deny": ["view"]}),
        );
        // Guest has `view` ONLY on `open` (not a member of `space`).
        w.op(
            &alice,
            "channel.set_permission",
            &scope,
            &open,
            json!({"target_type": "account", "target_id": guest, "allow": ["view"], "deny": []}),
        );

        let alice_open = w.say(&alice, &space, &open, &[&kai], "open msg");
        let alice_secret = w.say(&alice, &space, &secret, &[&kai], "secret msg");
        let t_aside_at = w.at();
        let aside = w.say_at(
            &alice,
            &space,
            &open,
            &[&kai],
            "private aside",
            t_aside_at,
            json!({"visibility": {"mode": "system_only"}}),
        );
        let aside_thread = w.channel(&alice, &space, "thread", "aside-t", json!({"parent_message_id": aside}));

        // Baseline refusal on LIVE `#secret` for Bob and Guest (must match closed `#secret` identically!)
        let live_id = w.id();
        let live_bob = w.refusal(
            &bob,
            "message.send",
            &scope,
            &live_id,
            json!({"channel_id": secret, "authors": [pat], "text": "probe", "entities": []}),
        );
        let live_id2 = w.id();
        let live_guest = w.refusal(
            &guest,
            "message.send",
            &scope,
            &live_id2,
            json!({"channel_id": secret, "authors": [gmem], "text": "probe", "entities": []}),
        );
        // ACCESS §2.3 (D-480): a send into a channel the author may not see is a hold carrying the
        // send text — the same for a hidden and a never-seen channel, still without leaking the
        // closed/archived state below.
        assert_eq!(live_bob.0, "unknown_parent");
        assert_eq!(live_guest.0, "unknown_parent");

        let expected_ro_text = match state {
            "archived" => {
                w.op(&alice, "channel.archive", &scope, &secret, json!({}));
                w.op(&alice, "channel.archive", &scope, &open, json!({}));
                "This channel was archived"
            }
            "deleted" => {
                w.op(&alice, "channel.delete", &scope, &secret, json!({}));
                w.op(&alice, "channel.delete", &scope, &open, json!({}));
                "This channel was deleted"
            }
            "deleted_space" => {
                w.op(&alice, "space.delete", &scope, &space, json!({}));
                "This space was deleted"
            }
            _ => unreachable!(),
        };

        // 1. Hidden `#secret`: Bob and Guest MUST get the exact same `forbidden` refusal as live (zero oracle)
        let id1 = w.id();
        let got_bob = w.refusal(
            &bob,
            "message.send",
            &scope,
            &id1,
            json!({"channel_id": secret, "authors": [pat], "text": "probe", "entities": []}),
        );
        assert_eq!(got_bob, live_bob, "{state}: hidden #secret must not leak read-only to member without view");
        let id2 = w.id();
        let got_guest = w.refusal(
            &guest,
            "message.send",
            &scope,
            &id2,
            json!({"channel_id": secret, "authors": [gmem], "text": "probe", "entities": []}),
        );
        assert_eq!(got_guest, live_guest, "{state}: hidden #secret must not leak read-only to guest");
        // Reaction on `alice_secret` takes §2.3's never-seen answer (held for a member, as for an
        // unknown id; review r2 finding 6), never `chat_read_only`
        let (rcode, rmsg) = w.refusal(
            &bob,
            "reaction.add",
            &scope,
            &alice_secret,
            json!({"target_type": "message", "target_id": alice_secret, "member_id": pat, "emoji": "heart"}),
        );
        assert_eq!(
            (rcode.as_str(), rmsg.as_str()),
            ("unknown_parent", "that message isn't here yet"),
            "{state}: reaction on hidden #secret is never seen"
        );

        // 2. Thread under Alice's private aside in `#open`: Bob MUST get §2.3's send answer, never
        // `chat_read_only`, with the text a never-seen ancestor gets (review r3 high 1), never
        // "that item is private". Since D-480 the answer is the destination-channel hold.
        let id3 = w.id();
        let (acode, amsg) = w.refusal(
            &bob,
            "message.send",
            &scope,
            &id3,
            json!({"channel_id": aside_thread, "authors": [pat], "text": "probe", "entities": []}),
        );
        assert_eq!(acode, "unknown_parent", "{state}: aside thread must hold before read_only: {amsg}");
        assert_eq!(amsg, "you don't have the send permission in this channel", "{state}: aside thread text");

        // 3. Bob editing Alice's message in closed `#open`: author check runs BEFORE read_only, agreeing across ingest & perms
        let (ecode, emsg) = w.refusal(
            &bob,
            "message.edit",
            &scope,
            &alice_open,
            json!({"message_id": alice_open, "text": "hijack", "entities": []}),
        );
        assert_eq!(
            (ecode.as_str(), emsg.as_str()),
            ("forbidden", "only its author can edit a message"),
            "{state}: ingest edit"
        );
        let t = w.at();
        let edit_op = make_op(
            w.id(),
            "message.edit",
            &scope,
            Some(&alice_open),
            t,
            70,
            json!({"message_id": alice_open, "text": "hijack", "entities": []}),
        );
        let pd = rules::write_decision(&w.c, &bob, &edit_op, t).unwrap().unwrap();
        assert_eq!(
            (pd.code, pd.message.as_str()),
            ("forbidden", "only its author can edit a message"),
            "{state}: perms edit"
        );

        // 4. Controls: authorized viewer Bob (even read_only role!) on `#open` gets D-271 `chat_read_only`;
        //    owner Alice editing her own message on `#open` gets D-271 `chat_read_only`.
        let id4 = w.id();
        let (ok_code, ok_msg) = w.refusal(
            &bob,
            "message.send",
            &scope,
            &id4,
            json!({"channel_id": open, "authors": [pat], "text": "late", "entities": []}),
        );
        assert_eq!(
            (ok_code.as_str(), ok_msg.as_str()),
            (READ_ONLY, expected_ro_text),
            "{state}: viewable #open -> chat_read_only"
        );
        let (own_code, own_msg) = w.refusal(
            &alice,
            "message.edit",
            &scope,
            &alice_open,
            json!({"message_id": alice_open, "text": "late edit", "entities": []}),
        );
        assert_eq!(
            (own_code.as_str(), own_msg.as_str()),
            (READ_ONLY, expected_ro_text),
            "{state}: owner edit -> chat_read_only"
        );
    }

    // 5. Guest of `#public` sending into a thread whose parent was physically erased -> the
    //    destination-channel hold (D-480; never `chat_read_only`), whereas a space member gets
    //    `chat_read_only` ("The message this thread belongs to was deleted").
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let guest = w.account("person", "guest");
    let kai = w.member(&alice, "Kai");
    let pat = w.member(&bob, "Pat");
    let gmem = w.member(&guest, "Guest");
    let space = w.space(&alice, "shared", "Shared");
    let scope = format!("space:{space}");
    w.join(&alice, &space, &bob);
    let open = w.channel(&alice, &space, "text", "open", json!({}));
    let other = w.channel(&alice, &space, "text", "other", json!({}));
    w.op(
        &alice,
        "channel.set_permission",
        &scope,
        &open,
        json!({"target_type": "account", "target_id": guest, "allow": ["view"], "deny": []}),
    );
    let parent = w.say(&alice, &space, &other, &[&kai], "parent");
    let thread = w.channel(&alice, &space, "thread", "t", json!({"parent_message_id": parent}));
    w.c.execute("DELETE FROM message WHERE id = ?1", [&parent]).unwrap();

    let gid = w.id();
    let (gcode, _) =
        w.refusal(&guest, "message.send", &scope, &gid, json!({"channel_id": thread, "authors": [gmem], "text": "x"}));
    assert_eq!(gcode, "unknown_parent", "guest without root channel must hold, not chat_read_only");
    let bid = w.id();
    let (bcode, bmsg) =
        w.refusal(&bob, "message.send", &scope, &bid, json!({"channel_id": thread, "authors": [pat], "text": "x"}));
    // A raw row delete keeps no D-463 tombstone, so this parent reads as never arrived: D-480's
    // destination-channel hold carrying §2.3's permission text, the same as for an unknown id
    // (review r4 high 1; a purge's tombstone keeps the `chat_read_only` reason, `group_f_..`).
    assert_eq!(
        (bcode.as_str(), bmsg.as_str()),
        ("unknown_parent", "you don't have the send permission in this channel")
    );
}

/// Opus 5: `"only its author can edit a message"`, `"a message's channel cannot be changed"`, and
/// `"that message belongs to another account"` / `"that message already exists"` MUST come AFTER
/// the channel `view` check so a non-viewer cannot use a known message id as an existence oracle.
#[test]
fn refusal_order_checks_view_before_edit_author_and_repeat_send() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let kai = w.member(&alice, "Kai");
    let pat = w.member(&bob, "Pat");
    let space = w.space(&alice, "shared", "Shared");
    let scope = format!("space:{space}");
    w.join(&alice, &space, &bob);
    let open = w.channel(&alice, &space, "text", "open", json!({}));
    let secret = w.channel(&alice, &space, "text", "secret", json!({}));

    let alice_secret = w.say(&alice, &space, &secret, &[&kai], "alice in secret");
    let bob_secret = w.say(&bob, &space, &secret, &[&pat], "bob before losing view");
    // Now deny `view` on `#secret` to Bob.
    w.op(
        &alice,
        "channel.set_permission",
        &scope,
        &secret,
        json!({"target_type": "account", "target_id": bob, "allow": [], "deny": ["view"]}),
    );

    // 1. Bob editing Alice's message in hidden `#secret` gets §2.3's never-seen answer (held, as an
    //    unknown id is for a member; review r2 finding 6), NOT the author oracle.
    let (ecode, emsg) = w.refusal(
        &bob,
        "message.edit",
        &scope,
        &alice_secret,
        json!({"message_id": alice_secret, "text": "probe", "entities": []}),
    );
    assert_eq!(
        (ecode.as_str(), emsg.as_str()),
        ("unknown_parent", "that message isn't here yet"),
        "hidden edit must not leak 'only its author can edit': got {emsg:?}"
    );

    // 2. Bob sending repeat `message.send` with Alice's hidden message id naming `#open` must get
    //    channel permission denial, NOT "belongs to another account" / "channel cannot be changed".
    let (scode1, smsg1) = w.refusal(
        &bob,
        "message.send",
        &scope,
        &alice_secret,
        json!({"channel_id": open, "authors": [pat], "text": "probe", "entities": []}),
    );
    assert_eq!(scode1, "forbidden");
    assert_eq!(
        smsg1, "you don't have the send permission in this channel",
        "hidden foreign repeat send must not leak existence: got {smsg1:?}"
    );

    // 3. Bob sending repeat `message.send` with his own hidden message id naming `#open` must get
    //    channel permission denial, NOT "channel cannot be changed" / "already exists".
    let (scode2, smsg2) = w.refusal(
        &bob,
        "message.send",
        &scope,
        &bob_secret,
        json!({"channel_id": open, "authors": [pat], "text": "probe", "entities": []}),
    );
    assert_eq!(scode2, "forbidden");
    assert_eq!(
        smsg2, "you don't have the send permission in this channel",
        "hidden own repeat send must not leak channel-change oracle: got {smsg2:?}"
    );
}

/// Opus 3 & Hydrogen 4: an offline `message.edit` (or `poll.vote` / `message.poll_close` /
/// `poll.nudge`) targeting a message that was physically purged via `purge::run` must be refused
/// permanently (`retry == false`), NEVER held forever with `unknown_parent`.
#[test]
fn an_edit_and_poll_to_a_purged_message_are_refused_not_held() {
    use chorus_server::{config, purge};

    let mut w = World::new();
    let alice = w.account("system", "alice");
    let kai = w.member(&alice, "Kai");
    let space = w.space(&alice, "shared", "Shared");
    let scope = format!("space:{space}");
    let room = w.channel(&alice, &space, "text", "room", json!({}));

    let poll_def = json!({
        "question": "Pick?",
        "multiple": false,
        "options": [{"id": "a", "text": "A"}, {"id": "b", "text": "B"}]
    });
    let m_id = w.id();
    w.op(
        &alice,
        "message.send",
        &scope,
        &m_id,
        json!({"channel_id": room, "authors": [kai], "text": "to purge", "entities": [], "poll": poll_def}),
    );

    let dir = std::env::temp_dir().join(format!("chorus-purge-r8-{}", w.id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut cfg = config::Config::default();
    cfg.server.data_dir = dir.clone();
    let purged = purge::run(&cfg, &mut w.c, &purge::Target::Message(m_id.clone()), "test").unwrap();
    assert!(!purged.is_empty(), "purge must rewrite M's op");

    let t = w.at();
    // 1. Offline message.edit on purged M -> permanent refusal (`retry == false`), NOT `unknown_parent`
    let edit = make_op(
        w.id(),
        "message.edit",
        &scope,
        Some(&m_id),
        t,
        80,
        json!({"message_id": m_id, "text": "offline edit", "entities": []}),
    );
    let (ack, accepted) = ingest::accept(&w.c, &session(&alice, t), edit, t, false).unwrap();
    assert!(accepted.is_none());
    let err = ack.error.expect("edit on purged message must be refused");
    assert!(!err.retry, "edit on purged message must NOT be held for retry: {err:?}");
    assert_ne!(err.code, "unknown_parent", "edit on purged message must not return unknown_parent: {err:?}");

    // 2. Offline poll.vote, message.poll_close, poll.nudge on purged M -> permanent refusal (`retry == false`)
    let vote = make_op(
        w.id(),
        "poll.vote",
        &format!("account:{alice}"),
        Some(&m_id),
        t + 1,
        81,
        json!({"member_id": kai, "choices": ["a"]}),
    );
    let err = ingest::accept(&w.c, &session(&alice, t + 1), vote, t + 1, false).unwrap().0.error.unwrap();
    assert!(!err.retry && err.code != "unknown_parent", "vote on purged poll must be permanent: {err:?}");

    let close = make_op(w.id(), "message.poll_close", &scope, Some(&m_id), t + 2, 82, json!({"channel_id": room}));
    let err = ingest::accept(&w.c, &session(&alice, t + 2), close, t + 2, false).unwrap().0.error.unwrap();
    assert!(!err.retry && err.code != "unknown_parent", "poll_close on purged poll must be permanent: {err:?}");

    let nudge = make_op(
        w.id(),
        "poll.nudge",
        &format!("account:{alice}"),
        Some(&m_id),
        t + 3,
        83,
        json!({"member_ids": [kai], "by_member_id": kai}),
    );
    let err = ingest::accept(&w.c, &session(&alice, t + 3), nudge, t + 3, false).unwrap().0.error.unwrap();
    assert!(!err.retry && err.code != "unknown_parent", "poll_nudge on purged poll must be permanent: {err:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// D3 r9 item 5 (r8 Opus 5): only the creating op in the log means "erased". An early
/// `message.pin` or `message.delete` on a message whose send is still held (slow mode, an upload)
/// puts its id in the log before the send (today through a restore replay: §2.3 holds it live); an
/// edit or a vote arriving then must still be held (`unknown_parent`, retry), not refused for good
/// as "erased".
#[test]
fn an_early_pin_or_delete_does_not_make_a_held_message_look_erased() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let kai = w.member(&alice, "Kai");
    let space = w.space(&alice, "shared", "Shared");
    let scope = format!("space:{space}");
    let _room = w.channel(&alice, &space, "text", "room", json!({}));

    // the pin reaches the server before the message it pins
    let pinned = w.id();
    let t = w.at();
    let pin = make_op(w.id(), "message.pin", &scope, Some(&pinned), t, 90, json!({"pinned": true}));
    replay(&w.c, &alice, pin, t);
    let edit = make_op(
        w.id(),
        "message.edit",
        &scope,
        Some(&pinned),
        t + 1,
        91,
        json!({"message_id": pinned, "text": "edited", "entities": []}),
    );
    let err = ingest::accept(&w.c, &session(&alice, t + 1), edit, t + 1, false).unwrap().0.error.expect("held");
    assert!(err.retry && err.code == "unknown_parent", "an edit behind an early pin must wait: {err:?}");

    // the delete reaches the server before the poll message it deletes
    let poll_msg = w.id();
    let delete = make_op(w.id(), "message.delete", &scope, Some(&poll_msg), t + 2, 92, json!({}));
    replay(&w.c, &alice, delete, t + 2);
    let vote = make_op(
        w.id(),
        "poll.vote",
        &format!("account:{alice}"),
        Some(&poll_msg),
        t + 3,
        93,
        json!({"member_id": kai, "choices": ["a"]}),
    );
    let err = ingest::accept(&w.c, &session(&alice, t + 3), vote, t + 3, false).unwrap().0.error.expect("held");
    assert!(err.retry, "a vote behind an early delete must wait for its poll: {err:?}");
}

/// Hydrogen 5: an owner's out-of-order `reaction.add` carrying `entity_id: None` and only
/// `payload.target_id = M1` (`target_type: "message"`) must be returned by
/// `chorus_server::access::read::backfill_for_public_send` when `M1`'s public `message.send` arrives.
#[test]
fn backfill_includes_earlier_owner_reaction_keyed_only_by_target_id() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let kai = w.member(&alice, "Kai");
    let space = w.space(&alice, "shared", "Shared");
    let scope = format!("space:{space}");
    w.join(&alice, &space, &bob);
    let room = w.channel(&alice, &space, "text", "room", json!({}));

    let m1 = w.id();
    let t1 = w.at();
    let react = make_op(
        w.id(),
        "reaction.add",
        &scope,
        None,
        t1,
        10,
        json!({"target_type": "message", "target_id": m1, "member_id": kai, "emoji": "💜"}),
    );
    // a live early reaction is held (ACCESS.md §2.3); a restore replays one ahead of its message
    let react_op = replay(&w.c, &alice, react, t1).op;
    assert!(!chorus_server::access::read::op_visible_to(&w.c, &bob, &react_op).unwrap(), "hidden before M1 arrives");

    let t2 = w.at();
    let send = make_op(
        w.id(),
        "message.send",
        &scope,
        Some(&m1),
        t2,
        11,
        json!({"channel_id": room, "authors": [kai], "text": "late message", "entities": []}),
    );
    let send_op = ingest::accept(&w.c, &session(&alice, t2), send, t2, false).unwrap().1.unwrap().op;

    assert!(chorus_server::access::read::op_visible_to(&w.c, &bob, &react_op).unwrap(), "visible once M1 arrives");
    let backfilled = chorus_server::access::read::backfill_for_public_send(&w.c, &send_op).unwrap();
    assert!(
        backfilled.iter().any(|op| op.id == react_op.id),
        "backfill_for_public_send must include earlier owner reaction keyed only by target_id"
    );
}

/// Group F: (1) per owner decision D-273 (2026-11-22), a soft-deleted thread parent (`message.delete`
/// setting `deleted_at`) leaves its threads OPEN across `read_only`, `identity_load`, notifications,
/// and `search_view`, while physical erasure closes them (`chat_read_only` / `Kept::Closed` /
/// `Speakers::Closed` / notification cancelled / hidden in search); (2) persisted pre-upgrade
/// `scope_digest` rows are never served under the new visibility rules and are recomputed cleanly
/// after upgrade.
#[test]
fn group_f_soft_delete_parent_and_digest_upgrade_matrix() {
    const SEND_DENIED: &str = "you don't have the send permission in this channel";
    const VIEW_DENIED: &str = "you don't have the view permission in this channel";
    const REACT_DENIED: &str = "you don't have the react permission in this channel";

    // 1. Soft delete leaves threads OPEN (D-273), while physical erasure closes them (D-271),
    //    in BOTH shared space (resolving + shortcut + hidden viewer) and DM space.
    for is_dm in [false, true] {
        let mut w = World::new();
        let a = w.account("system", "a");
        let b = w.account("person", "b");
        let kai = w.member(&a, "Kai");
        let june = w.member(&a, "June");
        let robin = w.member(&b, "Robin");
        let (space, root, hidden_account, hidden_member) = if is_dm {
            let (space, general) = common::identity::dm(&mut w, &a, &b);
            (space, general, None, None)
        } else {
            let space = w.space(&a, "shared", "Shared");
            let scope = format!("space:{space}");
            w.join(&a, &space, &b);
            let root = w.channel(&a, &space, "text", "root", json!({}));
            // `a` has an exclusion on `root` (resolving path); `b` has none (shortcut path).
            w.pref(&a, &format!("chat_exclude:{root}"), json!([kai]));
            // `c` is denied `view` on `root` (Group E interaction with soft-deleted parent).
            let c = w.account("person", "c");
            let cm = w.member(&c, "Cam");
            w.join(&a, &space, &c);
            w.op(
                &a,
                "channel.set_permission",
                &scope,
                &root,
                json!({"target_type": "account", "target_id": c, "allow": [], "deny": ["view"]}),
            );
            (space, root, Some(c), Some(cm))
        };
        let scope = format!("space:{space}");
        let m0 = w.say(&a, &space, &root, &[&june], "root parent");
        let t1 = w.channel(&a, &space, "thread", "t1", json!({"parent_message_id": m0}));
        let m1 = w.say(&a, &space, &t1, &[&june], "middle");
        let t2 = w.channel(&a, &space, "thread", "t2", json!({"parent_message_id": m1}));
        let m2_b = w.say(&b, &space, &t2, &[&robin], "reply before delete");
        // Queue a mention notification in T2 for `b` BEFORE soft-deleting M0
        let m_ping = w.id();
        w.op(
            &a,
            "message.send",
            &scope,
            &m_ping,
            json!({
                "channel_id": t2,
                "authors": [june],
                "text": "@b heads up",
                "entities": [{"type": "mention", "offset": 0, "length": 2, "target_type": "account", "target_id": b}],
            }),
        );

        // Normal soft delete of M0 (`deleted_at IS NOT NULL`; row stays in `message`)
        w.op(&a, "message.delete", &scope, &m0, json!({}));
        let deleted_at: Option<i64> =
            w.c.query_row("SELECT deleted_at FROM message WHERE id = ?1", [&m0], |r| r.get(0)).unwrap();
        assert!(deleted_at.is_some(), "is_dm={is_dm}: M0 must remain as a soft-deleted row");

        // D-273: threads under a soft-deleted parent remain OPEN for writes, policy, notifications, and search
        for (writer, member) in [(&a, &june), (&b, &robin)] {
            for ch in [&t1, &t2] {
                let id = w.id();
                w.op(
                    writer,
                    "message.send",
                    &scope,
                    &id,
                    json!({"channel_id": ch, "authors": [member], "text": "after soft delete", "entities": []}),
                );
            }
        }
        w.op(
            &b,
            "message.edit",
            &scope,
            &m2_b,
            json!({"message_id": m2_b, "text": "edited after soft delete", "authors": [robin], "entities": []}),
        );
        let react_id = w.id();
        w.op(
            &b,
            "reaction.add",
            &scope,
            &react_id,
            json!({"target_type": "message", "target_id": m2_b, "member_id": robin, "emoji": "heart"}),
        );

        let at = w.at();
        for ch in [&t1, &t2] {
            for acct in [&a, &b] {
                let pol = chorus_server::access::identity::policy(&w.c, acct, ch, at).unwrap();
                assert_ne!(pol.kept, Kept::Closed, "is_dm={is_dm}: kept stays open on soft-deleted parent");
                assert_ne!(
                    pol.speakers,
                    chorus_core::identity::access::Speakers::Closed,
                    "is_dm={is_dm}: speakers stays open on soft-deleted parent"
                );
            }
            if !is_dm {
                assert_eq!(
                    chorus_server::access::identity::policy(&w.c, &b, ch, at).unwrap(),
                    chorus_server::access::identity::resolved(&w.c, &b, at, ch).unwrap(),
                    "the shortcut must treat a soft-deleted parent as the full resolve does (open)"
                );
            }
        }

        // Search finds messages in T1 and T2 under soft-deleted M0, while M0 itself is hidden
        for acct in [&a, &b] {
            let p = Principal::owner(acct);
            let mut view = CurrentView::new(&w.c, &p).unwrap();
            assert!(!view.message(&m0).unwrap(), "is_dm={is_dm}: soft-deleted M0 itself stays hidden in search");
            assert!(view.message(&m1).unwrap(), "is_dm={is_dm}: M1 in T1 under soft-deleted M0 must be searchable");
            assert!(view.message(&m2_b).unwrap(), "is_dm={is_dm}: M2 in T2 under soft-deleted M0 must be searchable");
        }

        // Hidden viewer still cannot send (D-480's hold, the same answer a never-seen channel
        // gets) and cannot see T2 in search
        if let (Some(c), Some(cm)) = (hidden_account.as_deref(), hidden_member.as_deref()) {
            let cid = w.id();
            let (ccode, _) = w.refusal(
                c,
                "message.send",
                &scope,
                &cid,
                json!({"channel_id": t2, "authors": [cm], "text": "probe", "entities": []}),
            );
            assert_eq!(ccode, "unknown_parent", "denied viewer still holds on open thread");
            let pc = Principal::owner(c);
            let mut view_c = CurrentView::new(&w.c, &pc).unwrap();
            assert!(!view_c.message(&m2_b).unwrap(), "denied viewer cannot search T2 under soft-deleted M0");
        }

        // Queued notification in T2 is DELIVERED because soft-deleted M0 leaves T2 open
        let _ = w.due();
        let delivered_ping: i64 =
            w.c.query_row(
                "SELECT count(*) FROM notification
                 WHERE recipient_account_id = ?1
                   AND json_extract(payload, '$.message_id') = ?2
                   AND delivered_at IS NOT NULL",
                rusqlite::params![&b, &m_ping],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            delivered_ping, 1,
            "is_dm={is_dm}: queued T2 notification must deliver while M0 is only soft-deleted"
        );

        // Queue a second notification in T2, then physically ERASE M0 (purge) -> T1/T2 CLOSE (D-271)
        let m_ping2 = w.id();
        w.op(
            &a,
            "message.send",
            &scope,
            &m_ping2,
            json!({
                "channel_id": t2,
                "authors": [june],
                "text": "@b before purge",
                "entities": [{"type": "mention", "offset": 0, "length": 2, "target_type": "account", "target_id": b}],
            }),
        );
        // A raw row delete (no D-463 tombstone) is the never-arrived case for `read_only`: the send
        // is D-480's destination-channel hold, while a purge's tombstone keeps `chat_read_only`
        // (`reg_r4f1_thread_with_an_unarrived_parent_answers_as_unknown`, review r4 high 1).
        w.c.execute("DELETE FROM message WHERE id = ?1", [&m0]).unwrap();
        for (writer, member) in [(&a, &june), (&b, &robin)] {
            for ch in [&t1, &t2] {
                let id = w.id();
                let (code, why) = w.refusal(
                    writer,
                    "message.send",
                    &scope,
                    &id,
                    json!({"channel_id": ch, "authors": [member], "text": "after erase", "entities": []}),
                );
                assert_eq!(
                    (code.as_str(), why.as_str()),
                    ("unknown_parent", SEND_DENIED),
                    "is_dm={is_dm}: send after erase"
                );
            }
        }
        let (ecode, ewhy) = w.refusal(
            &b,
            "message.edit",
            &scope,
            &m2_b,
            json!({"message_id": m2_b, "text": "edited after erase", "authors": [robin], "entities": []}),
        );
        assert_eq!((ecode.as_str(), ewhy.as_str()), ("forbidden", VIEW_DENIED), "is_dm={is_dm}: edit after erase");
        let (rcode, rwhy) = w.refusal(
            &b,
            "reaction.add",
            &scope,
            &m2_b,
            json!({"target_type": "message", "target_id": m2_b, "member_id": robin, "emoji": "heart"}),
        );
        assert_eq!((rcode.as_str(), rwhy.as_str()), ("forbidden", REACT_DENIED), "is_dm={is_dm}: react after erase");

        let at2 = w.at();
        for ch in [&t1, &t2] {
            for acct in [&a, &b] {
                let pol = chorus_server::access::identity::policy(&w.c, acct, ch, at2).unwrap();
                assert_eq!(pol.kept, Kept::Closed, "is_dm={is_dm}: kept closed on erased parent");
                assert_eq!(
                    pol.speakers,
                    chorus_core::identity::access::Speakers::Closed,
                    "is_dm={is_dm}: speakers closed on erased parent"
                );
            }
            if !is_dm {
                assert_eq!(
                    chorus_server::access::identity::policy(&w.c, &b, ch, at2).unwrap(),
                    chorus_server::access::identity::resolved(&w.c, &b, at2, ch).unwrap(),
                    "the shortcut must treat an erased parent as the full resolve does (closed)"
                );
            }
        }
        for acct in [&a, &b] {
            let p = Principal::owner(acct);
            let mut view = CurrentView::new(&w.c, &p).unwrap();
            assert!(!view.message(&m1).unwrap(), "is_dm={is_dm}: erased M0 hides T1 in search");
            assert!(!view.message(&m2_b).unwrap(), "is_dm={is_dm}: erased M0 hides T2 in search");
        }
        let _ = w.due();
        let (delivered_ping2, cancelled_ping2): (i64, i64) =
            w.c.query_row(
                "SELECT count(delivered_at), count(cancelled_at) FROM notification
                 WHERE recipient_account_id = ?1
                   AND json_extract(payload, '$.message_id') = ?2",
                rusqlite::params![&b, &m_ping2],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            (delivered_ping2, cancelled_ping2),
            (0, 1),
            "is_dm={is_dm}: second T2 notification must be cancelled once M0 is erased"
        );
    }

    // 2. Persisted pre-upgrade `scope_digest` rows must never be served and must recompute (Astra 11)
    for old_meta in [None, Some("1"), Some("2")] {
        let mut w = World::new();
        let alice = w.account("system", "alice");
        let bob = w.account("person", "bob");
        let kai = w.member(&alice, "Kai");
        let space = w.space(&alice, "shared", "Shared");
        let scope = format!("space:{space}");
        w.join(&alice, &space, &bob);
        let root = w.channel(&alice, &space, "text", "root", json!({}));
        let t0 = w.at();
        let m0 = w.say_at(&alice, &space, &root, &[&kai], "aside", t0, json!({"visibility": {"mode": "system_only"}}));
        let t1 = w.channel(&alice, &space, "thread", "t1", json!({"parent_message_id": m0}));
        let m1 = w.say(&alice, &space, &t1, &[&kai], "m1");
        let t2 = w.channel(&alice, &space, "thread", "t2", json!({"parent_message_id": m1}));
        let _m2 = w.say(&alice, &space, &t2, &[&kai], "m2 nested under aside");

        let fresh = chorus_server::access::read::visible_digest(&w.c, &bob, &scope).unwrap();
        let max_seq = oplog::max_seq(&w.c, &scope).unwrap();

        // Simulate a pre-upgrade DB: stale `scope_digest` row at current `max_seq` + missing/old rule version
        w.c.execute("DELETE FROM server_meta WHERE key = 'digest_rule_version'", []).unwrap();
        if let Some(v) = old_meta {
            w.c.execute("INSERT INTO server_meta(key, value) VALUES ('digest_rule_version', ?1)", [v]).unwrap();
        }
        w.c.execute(
            "INSERT INTO scope_digest(scope, account_id, window_at, op_count, xor, at_seq)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(scope, account_id, window_at) DO UPDATE SET op_count=excluded.op_count, xor=excluded.xor, at_seq=excluded.at_seq",
            rusqlite::params![scope, bob, i64::MIN, (fresh.count + 5) as i64, [0xAAu8; 16], max_seq],
        ).unwrap();

        // Pre-upgrade cached row must be rejected by every digest reader
        assert!(
            digests::cached(&w.c, &bob, &scope).unwrap().is_none(),
            "old_meta={old_meta:?}: cached must reject stale digest"
        );
        let (seq_at, dig_at) = digests::digest_at(&w.c, &bob, &scope, None).unwrap();
        assert_eq!((seq_at, dig_at), (max_seq, fresh), "old_meta={old_meta:?}: digest_at must refold to fresh");
        let dig_in = digests::digest_in(&w.c, &bob, &scope, None).unwrap();
        assert_eq!(dig_in, fresh, "old_meta={old_meta:?}: digest_in must refold and store fresh");
        // Now the fresh digest IS cached under the current rule version
        assert_eq!(digests::cached(&w.c, &bob, &scope).unwrap(), Some(fresh));
    }
}

/// A cross-message reference (each of `op::REFERENCE_KEYS`: `reply_to`, `forward_of_id`) requires
/// a readable destination. `reply_to_id` is the managed SQL column the projector derives from
/// `reply_to`, so as a payload-only field it is ignored by the access rules (1a review r4;
/// `access_damaged::reg_r4f7_..` pins both values).
#[test]
fn forward_of_id_requires_channel_view() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let kai = w.member(&alice, "Kai");
    let pat = w.member(&bob, "Pat");

    let shared = w.space(&alice, "shared", "Shared");
    let scope = format!("space:{shared}");
    w.join(&alice, &shared, &bob);
    let open = w.channel(&alice, &shared, "text", "open", json!({}));
    let secret = w.channel(&alice, &shared, "text", "secret", json!({}));
    w.op(
        &alice,
        "channel.set_permission",
        &scope,
        &secret,
        json!({"target_type": "account", "target_id": bob, "allow": [], "deny": ["view"]}),
    );

    let internal = w.space(&alice, "internal", "Internal");
    let notes = w.channel(&alice, &internal, "text", "notes", json!({}));

    let pub_msg = w.say(&alice, &shared, &open, &[&kai], "public");
    let secret_msg = w.say(&alice, &shared, &secret, &[&kai], "secret");
    let internal_msg = w.say(&alice, &internal, &notes, &[&kai], "internal private");
    let at = w.at();
    let aside_msg =
        w.say_at(&alice, &shared, &open, &[&kai], "system aside", at, json!({"visibility": {"mode": "system_only"}}));
    let deleted_msg = w.say(&alice, &shared, &open, &[&kai], "deleted later");
    w.op(&alice, "message.delete", &scope, &deleted_msg, json!({"message_id": deleted_msg}));

    // the canonical reply field too (1a review r4 Opus nit 2: dropping `reply_to_id` left it out)
    for field in chorus_core::op::REFERENCE_KEYS {
        for (label, target) in [
            ("secret_channel", &secret_msg),
            ("internal_space", &internal_msg),
            ("system_aside", &aside_msg),
            ("soft_deleted", &deleted_msg),
        ] {
            let t = w.at();
            let op = make_op(
                w.id(),
                "message.send",
                &scope,
                Some(&w.id()),
                t,
                40,
                json!({
                    "channel_id": open,
                    "authors": [pat],
                    "text": format!("probe {field}"),
                    "entities": [],
                    field: target
                }),
            );
            assert!(
                !target::related_write_refusal(&w.c, &bob, &op, false).unwrap().is_none(),
                "{label} {field}: related_write_refusal must refuse hidden/cross-space/deleted target"
            );
            let (ack, accepted) = ingest::accept(&w.c, &session(&bob, t), op, t, false).unwrap();
            assert!(accepted.is_none(), "{label} {field}: ingest must reject: {ack:?}");
        }

        // Control: referencing a readable public message in #open stays allowed.
        {
            let t = w.at();
            let op = make_op(
                w.id(),
                "message.send",
                &scope,
                Some(&w.id()),
                t,
                41,
                json!({
                    "channel_id": open,
                    "authors": [pat],
                    "text": format!("ok {field}"),
                    "entities": [],
                    field: pub_msg
                }),
            );
            assert!(
                target::related_write_refusal(&w.c, &bob, &op, false).unwrap().is_none(),
                "control {field} allowed"
            );
        }
    }

    // Channel send/view denial must precede reply_to/forward_of_id checks and never emit an
    // "another account" ownership oracle when destination permission is absent.
    w.op(
        &alice,
        "channel.set_permission",
        &scope,
        &open,
        json!({"target_type": "account", "target_id": bob, "allow": [], "deny": ["send"]}),
    );
    let unknown_id = w.id();
    for target in [&secret_msg, &aside_msg, &unknown_id] {
        let t = w.at();
        let probe = make_op(
            w.id(),
            "message.send",
            &scope,
            Some(&w.id()),
            t,
            42,
            json!({
                "channel_id": open,
                "authors": [pat],
                "text": "probe",
                "entities": [],
                "reply_to": target
            }),
        );
        let (ack, accepted) = ingest::accept(&w.c, &session(&bob, t), probe, t, false).unwrap();
        assert!(accepted.is_none());
        assert_eq!(
            ack.error.as_ref().map(|e| e.message.as_str()),
            Some("you don't have the send permission in this channel"),
            "hidden/aside/unknown reply_to in send-denied channel must return identical channel refusal: {ack:?}"
        );
    }
}

/// Differential leak fix: a non-owner space member without `manage` must NOT be allowed to accept
/// `message.delete` / `message.restore` on an unseen or purged foreign message id.
#[test]
fn non_owner_cannot_delete_or_restore_unseen_or_purged_message() {
    use chorus_server::{config, purge};

    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let kai = w.member(&alice, "Kai");
    let space = w.space(&alice, "shared", "Shared");
    let scope = format!("space:{space}");
    w.join(&alice, &space, &bob);
    let open = w.channel(&alice, &space, "text", "open", json!({}));

    let doomed = w.say(&alice, &space, &open, &[&kai], "bye");
    let mut cfg = config::Config::default();
    let dir = std::env::temp_dir().join(format!("chorus-del-purge-{}", w.id()));
    std::fs::create_dir_all(&dir).unwrap();
    cfg.server.data_dir = dir.clone();
    purge::run(&cfg, &mut w.c, &purge::Target::Message(doomed.clone()), &alice).unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    let unseen = w.id();
    // Never accepted. Another account's erased message is never seen, and an id the server has not
    // seen yet is held for a present member: one answer for both (ACCESS.md §2.3; review r2
    // findings 6 and 7).
    for (target, code) in [(&doomed, "unknown_parent"), (&unseen, "unknown_parent")] {
        for kind in ["message.delete", "message.restore"] {
            let t = w.at();
            let op = make_op(w.id(), kind, &scope, Some(target), t, 45, json!({}));
            let (ack, accepted) = ingest::accept(&w.c, &session(&bob, t), op, t, false).unwrap();
            assert!(accepted.is_none(), "non-owner {kind} on {target} must be rejected: {ack:?}");
            assert_eq!(ack.error.as_ref().map(|e| e.code.as_str()), Some(code), "{kind} on {target}: {ack:?}");
        }
    }
}

/// Differential leak fix: `read.mark` / `read.set` must reject purged message targets (even for
/// the owner), hidden-channel `message_id`s paired with an open `channel_id`, and foreign-space
/// `message_id`s.
#[test]
fn read_mark_rejects_purged_hidden_and_foreign_message_targets() {
    use chorus_server::{config, purge};

    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let kai = w.member(&alice, "Kai");

    let space_a = w.space(&alice, "shared", "SpaceA");
    let scope_a = format!("space:{space_a}");
    w.join(&alice, &space_a, &bob);
    let open_a = w.channel(&alice, &space_a, "text", "open", json!({}));
    let secret_a = w.channel(&alice, &space_a, "text", "secret", json!({}));
    w.op(
        &alice,
        "channel.set_permission",
        &scope_a,
        &secret_a,
        json!({"target_type": "account", "target_id": bob, "allow": [], "deny": ["view"]}),
    );

    let space_b = w.space(&alice, "shared", "SpaceB");
    let chan_b = w.channel(&alice, &space_b, "text", "chanb", json!({}));

    let secret_msg = w.say(&alice, &space_a, &secret_a, &[&kai], "secret");
    let foreign_msg = w.say(&alice, &space_b, &chan_b, &[&kai], "foreign");
    let doomed_msg = w.say(&alice, &space_a, &open_a, &[&kai], "purged");

    let mut cfg = config::Config::default();
    let dir = std::env::temp_dir().join(format!("chorus-read-purge-{}", w.id()));
    std::fs::create_dir_all(&dir).unwrap();
    cfg.server.data_dir = dir.clone();
    purge::run(&cfg, &mut w.c, &purge::Target::Message(doomed_msg.clone()), &alice).unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    for (who, label, payload, expected_msg) in [
        (
            &bob,
            "hidden channel message_id with open channel_id",
            json!({"channel_id": open_a, "message_id": secret_msg, "reader_member_id": ""}),
            "you don't have the view permission in this channel",
        ),
        (
            &bob,
            "foreign space message_id with open channel_id",
            json!({"channel_id": open_a, "message_id": foreign_msg, "reader_member_id": ""}),
            // review r4 high 1: a target in a space it cannot enter answers as an unknown id, never
            // "that channel is in another space"
            "you don't have the view permission in this channel",
        ),
        (
            &bob,
            "purged message_id by non-author",
            json!({"channel_id": open_a, "message_id": doomed_msg, "reader_member_id": ""}),
            "you don't have the view permission in this channel",
        ),
        (
            &alice,
            "purged message_id by author/owner",
            json!({"channel_id": open_a, "message_id": doomed_msg, "reader_member_id": ""}),
            "that message was erased",
        ),
    ] {
        let t = w.at();
        let op = make_op(w.id(), "read.mark", &scope_a, Some(&doomed_msg), t, 46, payload);
        let (ack, accepted) = ingest::accept(&w.c, &session(who, t), op, t, false).unwrap();
        assert!(accepted.is_none(), "{label} must be rejected: {ack:?}");
        assert_eq!(ack.error.as_ref().map(|e| e.code.as_str()), Some("forbidden"), "{label}: {ack:?}");
        assert_eq!(ack.error.as_ref().map(|e| e.message.as_str()), Some(expected_msg), "{label}: {ack:?}");
    }
}

/// ACCESS.md §2.10 / F12: deleted chats (and deleted spaces / erased-parent threads) refuse
/// moderation, restore, pin/unpin, poll_close, and child thread creation with `chat_read_only`
/// (after `view` and G5 ownership checks), while archived chats still keep those non-speaking
/// actions allowed.
#[test]
fn deleted_chat_refuses_moderation_restore_pin_poll_close_and_keeps_archived_open() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let kai = w.member(&alice, "Kai");
    let space = w.space(&alice, "shared", "Space");
    let scope = format!("space:{space}");
    w.join(&alice, &space, &bob);

    let arch_ch = w.channel(&alice, &space, "text", "arch", json!({}));
    let del_ch = w.channel(&alice, &space, "text", "del", json!({}));
    let sec_del_ch = w.channel(&alice, &space, "text", "sec-del", json!({}));
    w.op(
        &alice,
        "channel.set_permission",
        &scope,
        &sec_del_ch,
        json!({"target_type": "account", "target_id": bob, "allow": [], "deny": ["view"]}),
    );

    let m_arch = w.say(&alice, &space, &arch_ch, &[&kai], "in arch");
    w.op(&alice, "message.delete", &scope, &m_arch, json!({}));
    let m_arch_pin = w.say(&alice, &space, &arch_ch, &[&kai], "pin in arch");
    let m_del = w.say(&alice, &space, &del_ch, &[&kai], "in del");
    let m_del_deleted = w.say(&alice, &space, &del_ch, &[&kai], "deleted before ch delete");
    w.op(&alice, "message.delete", &scope, &m_del_deleted, json!({}));
    let m_poll = w.id();
    w.op(
        &alice,
        "message.send",
        &scope,
        &m_poll,
        json!({
            "channel_id": del_ch,
            "authors": [kai],
            "text": "poll",
            "entities": [],
            "poll": {
                "question": "Q?",
                "options": [{"id": "a", "text": "A"}, {"id": "b", "text": "B"}],
                "multiple": false
            }
        }),
    );
    let m_sec = w.say(&alice, &space, &sec_del_ch, &[&kai], "hidden");

    w.op(&alice, "channel.archive", &scope, &arch_ch, json!({}));
    w.op(&alice, "channel.delete", &scope, &del_ch, json!({}));
    w.op(&alice, "channel.delete", &scope, &sec_del_ch, json!({}));

    // Archived chat keeps non-speaking pin & restore allowed
    let t = w.at();
    let pin_arch = make_op(w.id(), "message.pin", &scope, Some(&m_arch_pin), t, 1, json!({"pinned": true}));
    assert!(ingest::accept(&w.c, &session(&alice, t), pin_arch, t, false).unwrap().1.is_some());
    let t = w.at();
    let res_arch = make_op(w.id(), "message.restore", &scope, Some(&m_arch), t, 2, json!({}));
    assert!(ingest::accept(&w.c, &session(&alice, t), res_arch, t, false).unwrap().1.is_some());

    // Deleted chat refuses moderation, restore (F12: even before G8 restore!), pin, poll_close, and child thread
    for (label, kind, eid, payload) in [
        ("delete", "message.delete", m_del.as_str(), json!({})),
        ("restore", "message.restore", m_del_deleted.as_str(), json!({})),
        ("pin", "message.pin", m_del.as_str(), json!({"pinned": true})),
        ("poll_close", "message.poll_close", m_poll.as_str(), json!({"channel_id": del_ch})),
        (
            "thread",
            "channel.create",
            "unused-ch",
            json!({"space_id": space, "kind": "thread", "name": "t", "parent_message_id": m_del}),
        ),
    ] {
        let t = w.at();
        let ent = if kind == "channel.create" { w.id() } else { eid.to_string() };
        let op = make_op(w.id(), kind, &scope, Some(&ent), t, 3, payload);
        let (ack, accepted) = ingest::accept(&w.c, &session(&alice, t), op, t, false).unwrap();
        assert!(accepted.is_none(), "{label} in deleted chat must fail: {ack:?}");
        assert_eq!(ack.error.as_ref().map(|e| e.code.as_str()), Some("chat_read_only"), "{label}: {ack:?}");
        assert_eq!(
            ack.error.as_ref().map(|e| e.message.as_str()),
            Some("This channel was deleted"),
            "{label}: {ack:?}"
        );
    }

    // G5 before G6: non-author poll_close in deleted chat still returns poll_close author denial,
    // and non-viewer on hidden deleted channel gets `forbidden` (never leaks chat_read_only).
    let t = w.at();
    let bob_close = make_op(w.id(), "message.poll_close", &scope, Some(&m_poll), t, 4, json!({"channel_id": del_ch}));
    let (ack_bc, _) = ingest::accept(&w.c, &session(&bob, t), bob_close, t, false).unwrap();
    assert_eq!(ack_bc.error.as_ref().map(|e| e.code.as_str()), Some("forbidden"));
    assert_eq!(ack_bc.error.as_ref().map(|e| e.message.as_str()), Some("only the poll's author can close it"));

    let t = w.at();
    let bob_sec = make_op(w.id(), "message.delete", &scope, Some(&m_sec), t, 5, json!({}));
    let (ack_bs, _) = ingest::accept(&w.c, &session(&bob, t), bob_sec, t, false).unwrap();
    // §2.3's never-seen answer for a member (review r2 finding 6), never `chat_read_only`
    assert_eq!(ack_bs.error.as_ref().map(|e| e.code.as_str()), Some("unknown_parent"));
}

/// ACCESS.md §2.3 / §6.3: non-space-members (channel guests) cannot refer to an unknown/missing
/// `reply_to` or `forward_of_id` target (matches hidden targets: `forbidden`, `"no such message"`).
#[test]
fn guest_reply_or_forward_missing_message_refused() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let charlie = w.account("person", "charlie");
    let kai = w.member(&alice, "Kai");
    let cam = w.member(&charlie, "Cam");
    let space = w.space(&alice, "shared", "Space");
    let scope = format!("space:{space}");
    let open_ch = w.channel(&alice, &space, "text", "open", json!({}));
    let secret_ch = w.channel(&alice, &space, "text", "secret", json!({}));
    let secret_msg = w.say(&alice, &space, &secret_ch, &[&kai], "secret");
    let missing_msg = w.id();

    // Charlie is a channel guest on `open_ch` only (NOT a space_member of `space`)
    w.op(
        &alice,
        "channel.set_permission",
        &scope,
        &open_ch,
        json!({"target_type": "account", "target_id": charlie, "allow": ["view", "send"], "deny": []}),
    );

    for (label, key, target) in [
        ("guest reply_to hidden", "reply_to", secret_msg.as_str()),
        ("guest reply_to missing", "reply_to", missing_msg.as_str()),
        ("guest forward_of_id missing", "forward_of_id", missing_msg.as_str()),
    ] {
        let t = w.at();
        let mid = w.id();
        let op = make_op(
            w.id(),
            "message.send",
            &scope,
            Some(&mid),
            t,
            10,
            json!({"channel_id": open_ch, "authors": [cam], "text": "hi", "entities": [], key: target}),
        );
        let (ack, accepted) = ingest::accept(&w.c, &session(&charlie, t), op, t, false).unwrap();
        assert!(accepted.is_none(), "{label} must be denied: {ack:?}");
        assert_eq!(ack.error.as_ref().map(|e| e.code.as_str()), Some("forbidden"), "{label}");
        assert_eq!(ack.error.as_ref().map(|e| e.message.as_str()), Some("no such message"), "{label}");
    }
}

/// Creating a new thread whose `parent_message_id` is soft-deleted must be refused (only existing
/// threads keep open under D-273 when their parent is soft-deleted).
#[test]
fn cannot_create_thread_on_soft_deleted_message() {
    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let kai = w.member(&alice, "Kai");
    let space = w.space(&alice, "shared", "Space");
    let scope = format!("space:{space}");
    w.join(&alice, &space, &bob);
    let ch = w.channel(&alice, &space, "text", "open", json!({}));
    let msg = w.say(&alice, &space, &ch, &[&kai], "will delete");
    w.op(&alice, "message.delete", &scope, &msg, json!({}));

    for who in [&alice, &bob] {
        let t = w.at();
        let th_id = w.id();
        let op = make_op(
            w.id(),
            "channel.create",
            &scope,
            Some(&th_id),
            t,
            15,
            json!({"space_id": space, "kind": "thread", "name": "t", "parent_message_id": msg}),
        );
        let (ack, accepted) = ingest::accept(&w.c, &session(who, t), op, t, false).unwrap();
        assert!(accepted.is_none(), "thread create on soft-deleted parent must fail: {ack:?}");
    }
}

/// ACCESS.md §2.3: physically purged messages must be rejected even for the space owner/author across
/// `reaction.*`, `message.delete/restore/pin/unpin`, returning `"that message was erased"` for own
/// erased targets and `"no such message"` for another account's erased target.
#[test]
fn purged_message_refuses_owner_reaction_and_moderation_without_author_oracle() {
    use chorus_server::{config, purge};

    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let kai = w.member(&alice, "Kai");
    let pat = w.member(&bob, "Pat");
    let space = w.space(&alice, "shared", "Space");
    let scope = format!("space:{space}");
    w.join(&alice, &space, &bob);
    let ch = w.channel(&alice, &space, "text", "open", json!({}));

    let alice_msg = w.say(&alice, &space, &ch, &[&kai], "alice purged");
    let bob_msg = w.say(&bob, &space, &ch, &[&pat], "bob purged");

    let mut cfg = config::Config::default();
    let dir = std::env::temp_dir().join(format!("chorus-purge-react-{}", w.id()));
    std::fs::create_dir_all(&dir).unwrap();
    cfg.server.data_dir = dir.clone();
    purge::run(&cfg, &mut w.c, &purge::Target::Message(alice_msg.clone()), &alice).unwrap();
    purge::run(&cfg, &mut w.c, &purge::Target::Message(bob_msg.clone()), &bob).unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    // another account's erased message takes the never-seen row: for the space's owner, a hold
    // (ACCESS.md §2.3; review r2 finding 6)
    for (label, target, expected_code, expected_msg) in [
        ("own purged", alice_msg.as_str(), "forbidden", "that message was erased"),
        ("other purged", bob_msg.as_str(), "unknown_parent", "that message isn't here yet"),
    ] {
        for (kind, entity, payload) in [
            (
                "reaction.add",
                None,
                json!({"target_type": "message", "target_id": target, "member_id": kai, "emoji": "💜"}),
            ),
            ("message.delete", Some(target), json!({})),
            ("message.restore", Some(target), json!({})),
            ("message.pin", Some(target), json!({"pinned": true})),
            ("message.unpin", Some(target), json!({})),
        ] {
            let t = w.at();
            let op = make_op(w.id(), kind, &scope, entity, t, 20, payload);
            let (ack, accepted) = ingest::accept(&w.c, &session(&alice, t), op, t, false).unwrap();
            assert!(accepted.is_none(), "{label} {kind} must fail: {ack:?}");
            assert_eq!(ack.error.as_ref().map(|e| e.code.as_str()), Some(expected_code), "{label} {kind}");
            assert_eq!(ack.error.as_ref().map(|e| e.message.as_str()), Some(expected_msg), "{label} {kind}");
        }
    }

    // Own purged message referenced in reply_to / forward_of_id refuses with "that message was erased"
    for field in ["reply_to", "forward_of_id"] {
        let t = w.at();
        let mid = w.id();
        let op = make_op(
            w.id(),
            "message.send",
            &scope,
            Some(&mid),
            t,
            21,
            json!({"channel_id": ch, "authors": [kai], "text": "ref purged", "entities": [], field: alice_msg}),
        );
        let (ack, accepted) = ingest::accept(&w.c, &session(&alice, t), op, t, false).unwrap();
        assert!(accepted.is_none(), "reply/forward own purged ({field}) must fail: {ack:?}");
        assert_eq!(ack.error.as_ref().map(|e| e.code.as_str()), Some("forbidden"));
        assert_eq!(ack.error.as_ref().map(|e| e.message.as_str()), Some("that message was erased"));
    }
}

/// ACCESS.md §2.7 / §2.8: an own-only API token (`read:messages`, not `is_device()`) cannot
/// read its own account's message via `messages::one` when an ancestor message in the thread chain
/// was authored by another account, nor when channel `view` was revoked.
#[test]
fn token_own_only_messages_one_enforces_ancestor_ownership_and_view() {
    use chorus_server::{api_data, messages};

    let mut w = World::new();
    let alice = w.account("system", "alice");
    let bob = w.account("person", "bob");
    let kai = w.member(&alice, "Kai");
    let pat = w.member(&bob, "Pat");
    let space = w.space(&alice, "shared", "Space");
    w.join(&alice, &space, &bob);
    let ch = w.channel(&alice, &space, "text", "open", json!({}));

    let alice_root = w.say(&alice, &space, &ch, &[&kai], "alice root");
    let bob_thread = w.channel(&alice, &space, "thread", "sub", json!({"parent_message_id": alice_root}));
    let bob_reply = w.say(&bob, &space, &bob_thread, &[&pat], "bob own reply under alice root");

    let bob_own_parent = w.say(&bob, &space, &ch, &[&pat], "bob root");
    let bob_own_thread = w.channel(&bob, &space, "thread", "own-sub", json!({"parent_message_id": bob_own_parent}));
    let bob_own_chain_msg = w.say(&bob, &space, &bob_own_thread, &[&pat], "bob all own chain");

    let bob_owner = api_data::Principal::owner(&bob);
    let (t1, t2) = (w.at(), w.at());
    let tok_row = api_data::create_token(&w.c, &bob_owner, "ro", &["read:messages".into()], t1).unwrap();
    let tok_p = api_data::principal(&w.c, tok_row["token"].as_str().unwrap(), t2, 86_400_000).unwrap();

    // Owner session can fetch bob_reply (ch is viewable and alice_root is public), but own-only
    // token must NOT fetch bob_reply because ancestor `alice_root` was authored by alice.
    assert!(messages::one(&w.c, &bob_owner, &bob_reply).unwrap().is_some());
    assert!(messages::one(&w.c, &tok_p, &bob_reply).unwrap().is_none());
    assert!(messages::one(&w.c, &tok_p, &bob_own_chain_msg).unwrap().is_some());

    // Revoking `view` on `ch` hides own-chain message from the own-only token immediately.
    let scope = format!("space:{space}");
    w.op(
        &alice,
        "channel.set_permission",
        &scope,
        &ch,
        json!({"target_type": "account", "target_id": bob, "allow": [], "deny": ["view"]}),
    );
    assert!(messages::one(&w.c, &tok_p, &bob_own_chain_msg).unwrap().is_none());
}
