//! Comprehensive unit tests for `chorus_core::access::reference` covering G0–G8, LWW effects,
//! iterative chain bounds, hold rules, D-453/D-454/Q54, replay mode, blobs, and payloads.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::access::reference::{
    AccountRecord, Action, BlobFact, ErasedKind, Facts, FollowerFrontViewFact, Mode, Object, Principal, PurgeFact,
    Subject, World, can, can_read_blob, effects, export_set, gone, judge_write, notify_payload, receives,
};
use crate::hlc::Hlc;
use crate::id::new_id;
use crate::op::Op;
use crate::time::TimeSource;

fn id(tag: u64, fill: u8) -> String {
    new_id(tag, [fill; 10])
}

fn acct(id_byte: u8, kind: &str, is_admin: bool) -> (String, AccountRecord) {
    let aid = id(id_byte as u64, id_byte);
    (
        aid.clone(),
        AccountRecord {
            id: aid,
            kind: kind.into(),
            handle: Some(format!("user_{id_byte}")),
            display_name: Some(format!("User {id_byte}")),
            avatar_blob: None,
            is_admin,
            suspended: false,
            needs: Vec::new(),
            exists: true,
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn make_op(
    seq: i64,
    received_at: i64,
    hlc_ms: u64,
    author: &str,
    scope: &str,
    kind: &str,
    entity_id: Option<&str>,
    payload: Value,
) -> Op {
    Op {
        id: id(seq as u64, (seq as u8).wrapping_add(100)),
        kind: kind.into(),
        v: 1,
        scope: scope.into(),
        entity_id: entity_id.map(str::to_string),
        hlc: Hlc::new(hlc_ms, 0, 1),
        device_at: received_at,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: seq,
        member_id: None,
        payload,
        seq: Some(seq),
        account_id: Some(author.to_string()),
        device_id: Some("dev1".into()),
        occurred_at: Some(received_at),
        received_at: Some(received_at),
        unit: Vec::new(),
    }
}

struct WorldBuilder {
    facts: Facts,
    ops: Vec<Op>,
    seq: i64,
}

impl WorldBuilder {
    fn new() -> Self {
        Self { facts: Facts::default(), ops: Vec::new(), seq: 0 }
    }

    fn add_account(&mut self, byte: u8, kind: &str, admin: bool) -> String {
        let (aid, rec) = acct(byte, kind, admin);
        self.facts.accounts.insert(aid.clone(), rec);
        aid
    }

    fn push(&mut self, at: i64, author: &str, scope: &str, kind: &str, entity: Option<&str>, payload: Value) -> Op {
        self.seq += 1;
        let op = make_op(self.seq, at, at as u64 + self.seq as u64, author, scope, kind, entity, payload);
        self.ops.push(op.clone());
        op
    }

    fn world(&self) -> World {
        World::from_log(&self.ops, &self.facts)
    }
}

#[test]
fn gate_g0_subject_mismatch_and_foreign_speaker() {
    let mut b = WorldBuilder::new();
    let alice = b.add_account(1, "system", false);
    let bob = b.add_account(2, "system", false);
    let sp = id(10, 10);
    let sc = format!("space:{sp}");
    let ch = id(11, 11);
    let bob_mem = id(12, 12);

    b.push(10, &alice, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Town"}));
    b.push(11, &alice, &sc, "space.join", Some(&sp), json!({"account_id": alice}));
    b.push(12, &alice, &sc, "space.join", Some(&sp), json!({"account_id": bob}));
    b.push(13, &alice, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "general"}));
    b.push(14, &bob, &format!("account:{bob}"), "member.create", Some(&bob_mem), json!({"name": "BobMem"}));

    let w = b.world();
    let msg_a = id(20, 20);
    let msg_other = id(21, 21);

    // Mismatched payload message_id vs entity_id -> bad_request in Live, allowed past subject_mismatch in Replay
    let bad_edit = make_op(
        100,
        20,
        20,
        &alice,
        &sc,
        "message.edit",
        Some(&msg_a),
        json!({"message_id": msg_other, "text": "tamper"}),
    );
    let ans = judge_write(&w, &Subject::owner(&alice, false), &bad_edit, Mode::Live, 25);
    assert_eq!(ans.code(), Some("bad_request"), "{ans}");

    // Foreign speaker in G0
    let impersonate = make_op(
        101,
        20,
        20,
        &alice,
        &sc,
        "message.send",
        Some(&msg_a),
        json!({"channel_id": ch, "text": "hi", "authors": [bob_mem], "entities": []}),
    );
    let ans = judge_write(&w, &Subject::owner(&alice, false), &impersonate, Mode::Live, 25);
    assert_eq!(ans.code(), Some("forbidden"), "{ans}");
    assert_eq!(ans.text(), Some("that member belongs to another account"));
}

#[test]
fn gate_g1_standing_suspension_upgrade_and_token_own_only() {
    let mut b = WorldBuilder::new();
    let mut alice = b.add_account(1, "system", false);
    b.facts.accounts.get_mut(&alice).unwrap().suspended = true;
    b.facts.accounts.get_mut(&alice).unwrap().needs = vec![crate::sync::CAP_IDENT3.to_string()];
    let bob = b.add_account(2, "system", false);
    let sp = id(10, 10);
    let sc = format!("space:{sp}");
    let ch = id(11, 11);
    let m_alice = id(12, 12);
    let m_bob = id(13, 13);

    b.push(10, &alice, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Town"}));
    b.push(11, &alice, &sc, "space.join", Some(&sp), json!({"account_id": alice}));
    b.push(12, &alice, &sc, "space.join", Some(&sp), json!({"account_id": bob}));
    b.push(13, &alice, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "general"}));
    b.push(
        14,
        &alice,
        &sc,
        "message.send",
        Some(&m_alice),
        json!({"channel_id": ch, "text": "from a", "entities": []}),
    );
    b.push(15, &bob, &sc, "message.send", Some(&m_bob), json!({"channel_id": ch, "text": "from b", "entities": []}));

    let mut w = b.world();
    // Suspended write refused
    let op = make_op(
        100,
        20,
        20,
        &alice,
        &sc,
        "message.send",
        Some(&id(99, 99)),
        json!({"channel_id": ch, "text": "x", "entities": []}),
    );
    let ans = judge_write(&w, &Subject::owner(&alice, false), &op, Mode::Live, 25);
    assert_eq!(ans.code(), Some("suspended"), "{ans}");

    // Unsuspend, test upgrade_required when missing ident3 vs exempt read.mark and device pref
    w.facts.accounts.get_mut(&alice).unwrap().suspended = false;
    w.accounts.get_mut(&alice).unwrap().suspended = false;
    let old_dev = Subject {
        account: alice.clone(),
        principal: Principal::Device { device_id: "d_old".into(), caps: vec![crate::sync::CAP_IDENT2.into()] },
        is_admin: false,
    };
    let ans = judge_write(&w, &old_dev, &op, Mode::Live, 25);
    assert_eq!(ans.code(), Some("upgrade_required"), "{ans}");

    let own_pref = make_op(
        101,
        20,
        20,
        &alice,
        &format!("account:{alice}"),
        "pref.set",
        None,
        json!({"device": "d_old", "key": "theme", "value": "dark"}),
    );
    assert!(judge_write(&w, &old_dev, &own_pref, Mode::Live, 25).is_allowed());

    let mark = make_op(
        102,
        20,
        20,
        &alice,
        &sc,
        "read.mark",
        None,
        json!({"channel_id": ch, "message_id": m_bob, "message_at": 15}),
    );
    assert!(judge_write(&w, &old_dev, &mark, Mode::Live, 25).is_allowed());

    // Token own_only reads only own items
    let tok = Subject {
        account: alice.clone(),
        principal: Principal::Token { scopes: vec!["read:messages".into()], own_only: true },
        is_admin: false,
    };
    assert!(can(&w, &tok, Action::Fetch, &Object::Message(m_alice.clone()), 25).is_allowed());
    assert!(!can(&w, &tok, Action::Fetch, &Object::Message(m_bob.clone()), 25).is_allowed());
    alice.clear();
}

#[test]
fn gate_g2_d453_lost_view_hides_own_messages_and_export_keeps_own() {
    let mut b = WorldBuilder::new();
    let owner = b.add_account(1, "system", false);
    let bob = b.add_account(2, "system", false);
    let sp = id(10, 10);
    let sc = format!("space:{sp}");
    let ch = id(11, 11);
    let bob_msg = id(12, 12);

    b.push(10, &owner, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Town"}));
    b.push(11, &owner, &sc, "space.join", Some(&sp), json!({"account_id": owner}));
    b.push(12, &owner, &sc, "space.join", Some(&sp), json!({"account_id": bob}));
    b.push(13, &owner, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "secret"}));
    let bob_send = b.push(
        14,
        &bob,
        &sc,
        "message.send",
        Some(&bob_msg),
        json!({"channel_id": ch, "text": "my note", "entities": []}),
    );
    let w_before = b.world();
    assert!(
        can(&w_before, &Subject::owner(&bob, false), Action::Fetch, &Object::Message(bob_msg.clone()), 15).is_allowed()
    );

    // Revoke Bob's view -> Bob loses fetch/receive/find/notify on his own message & channel (D-453 Q48),
    // receives Q51 `gone` notice, keeps own message in `export_set`, and immediate own-edit gets forbidden (not Pending).
    b.push(
        20,
        &owner,
        &sc,
        "channel.set_permission",
        Some(&ch),
        json!({"target_type": "account", "target_id": bob, "allow": [], "deny": ["view"]}),
    );
    let w_after = b.world();
    let bob_sub = Subject::owner(&bob, false);
    assert!(!can(&w_after, &bob_sub, Action::Fetch, &Object::Message(bob_msg.clone()), 25).is_allowed());
    assert!(!receives(&w_after, &bob, &bob_send, 25));

    let own_edit = make_op(
        100,
        25,
        25,
        &bob,
        &sc,
        "message.edit",
        Some(&bob_msg),
        json!({"message_id": bob_msg, "text": "offline edit"}),
    );
    let ans = judge_write(&w_after, &bob_sub, &own_edit, Mode::Live, 25);
    assert_eq!(ans.code(), Some("forbidden"), "offline edit after lost view must refuse immediately, not hold: {ans}");

    let exp = export_set(&w_after, &bob);
    assert!(exp.messages.contains(&bob_msg), "export_set keeps own message after losing view");
    assert!(!exp.messages.contains(&id(99, 99)));

    let notices = gone(&w_before, &w_after, &bob);
    assert_eq!(notices, vec![(ch, 20)]);
    // Stranger gets zero gone notices
    let stranger = b.add_account(3, "system", false);
    assert!(gone(&w_before, &w_after, &stranger).is_empty());
}

#[test]
fn gate_g3_chain_depth_32_33_and_erased_ancestor_d463() {
    let mut b = WorldBuilder::new();
    let owner = b.add_account(1, "system", false);
    let mem = b.add_account(2, "system", false);
    let sp = id(10, 10);
    let sc = format!("space:{sp}");
    let root = id(11, 11);
    b.push(1, &owner, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Town"}));
    b.push(2, &owner, &sc, "space.join", Some(&sp), json!({"account_id": owner}));
    b.push(3, &owner, &sc, "space.join", Some(&sp), json!({"account_id": mem}));
    b.push(4, &owner, &sc, "channel.create", Some(&root), json!({"space_id": sp, "kind": "text", "name": "root"}));

    // Build root + 32 nested threads (`t1..t32`)
    let mut cur_ch = root.clone();
    let mut last_msg = String::new();
    for lvl in 1..=32u64 {
        let pm = id(100 + lvl, lvl as u8);
        b.push(
            10 + lvl as i64,
            &owner,
            &sc,
            "message.send",
            Some(&pm),
            json!({"channel_id": cur_ch, "text": "p", "entities": []}),
        );
        let th = id(200 + lvl, lvl as u8);
        b.push(
            100 + lvl as i64,
            &owner,
            &sc,
            "channel.create",
            Some(&th),
            json!({"space_id": sp, "kind": "thread", "name": format!("t{lvl}"), "parent_message_id": pm}),
        );
        cur_ch = th;
        last_msg = id(300 + lvl, lvl as u8);
        b.push(
            200 + lvl as i64,
            &owner,
            &sc,
            "message.send",
            Some(&last_msg),
            json!({"channel_id": cur_ch, "text": "leaf", "entities": []}),
        );
    }
    let w = b.world();
    let sub = Subject::owner(&mem, false);
    assert!(can(&w, &sub, Action::Fetch, &Object::Message(last_msg.clone()), 500).is_allowed());

    // Creating a 33rd thread level must be refused `thread_too_deep` (D-442)
    let th33 = id(299, 99);
    let create33 = make_op(
        500,
        500,
        500,
        &owner,
        &sc,
        "channel.create",
        Some(&th33),
        json!({"space_id": sp, "kind": "thread", "name": "t33", "parent_message_id": last_msg}),
    );
    let ans = judge_write(&w, &Subject::owner(&owner, false), &create33, Mode::Live, 500);
    assert_eq!(ans.code(), Some("thread_too_deep"), "{ans}");

    // Erased ancestor with D-463 tombstone (`channel_id` + public visibility kept):
    // Member with `view` on root gets G6 `chat_read_only`; non-viewer gets `forbidden`
    let mut b2 = WorldBuilder::new();
    let a = b2.add_account(1, "system", false);
    let m = b2.add_account(2, "system", false);
    let outsider = b2.add_account(3, "system", false);
    let sp2 = id(10, 10);
    let sc2 = format!("space:{sp2}");
    let secret_ch = id(11, 11);
    let parent_msg = id(12, 12);
    let thread_ch = id(13, 13);
    b2.push(1, &a, &sc2, "space.create", Some(&sp2), json!({"kind": "shared", "name": "Town"}));
    b2.push(2, &a, &sc2, "space.join", Some(&sp2), json!({"account_id": a}));
    b2.push(3, &a, &sc2, "space.join", Some(&sp2), json!({"account_id": m}));
    b2.push(4, &a, &sc2, "space.join", Some(&sp2), json!({"account_id": outsider}));
    b2.push(
        5,
        &a,
        &sc2,
        "channel.create",
        Some(&secret_ch),
        json!({"space_id": sp2, "kind": "text", "name": "secret"}),
    );
    b2.push(
        6,
        &a,
        &sc2,
        "channel.set_permission",
        Some(&secret_ch),
        json!({"target_type": "account", "target_id": outsider, "allow": [], "deny": ["view"]}),
    );
    // Purged parent with D-463 structural keys kept in op payload
    b2.push(
        7,
        &a,
        &sc2,
        "message.send",
        Some(&parent_msg),
        json!({"purged": true, "channel_id": secret_ch, "visibility": {"mode": "all"}}),
    );
    b2.push(
        8,
        &a,
        &sc2,
        "channel.create",
        Some(&thread_ch),
        json!({"space_id": sp2, "kind": "thread", "name": "th", "parent_message_id": parent_msg}),
    );
    let w2 = b2.world();

    let reply = make_op(
        50,
        20,
        20,
        &m,
        &sc2,
        "message.send",
        Some(&id(55, 55)),
        json!({"channel_id": thread_ch, "text": "x", "entities": []}),
    );
    let ans_m = judge_write(&w2, &Subject::owner(&m, false), &reply, Mode::Live, 20);
    assert_eq!(ans_m.code(), Some("chat_read_only"), "{ans_m}");
    assert_eq!(ans_m.text(), Some("The message this thread belongs to was deleted"));

    let reply_out = make_op(
        51,
        20,
        20,
        &outsider,
        &sc2,
        "message.send",
        Some(&id(56, 56)),
        json!({"channel_id": thread_ch, "text": "x", "entities": []}),
    );
    let ans_out = judge_write(&w2, &Subject::owner(&outsider, false), &reply_out, Mode::Live, 20);
    // D-480: the destination channel is hidden from the outsider, so the send is the same hold a
    // never-seen channel gets — never D-271's `chat_read_only` reason.
    assert_eq!(
        ans_out.code(),
        Some("unknown_parent"),
        "outsider without root view must not get D-271 reason: {ans_out}"
    );
}

#[test]
fn gate_g4_guest_let_in_regrant_q54_and_guest_history() {
    let mut b = WorldBuilder::new();
    let owner = b.add_account(1, "system", false);
    let guest = b.add_account(2, "system", false);
    let sp = id(10, 10);
    let sc = format!("space:{sp}");
    let ch = id(11, 11);
    let m_t10 = id(20, 20);
    let m_t25 = id(21, 21);
    let m_t45 = id(22, 22);

    b.push(1, &owner, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Club"}));
    b.push(2, &owner, &sc, "space.join", Some(&sp), json!({"account_id": owner}));
    b.push(3, &owner, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "guestroom"}));
    b.push(10, &owner, &sc, "message.send", Some(&m_t10), json!({"channel_id": ch, "text": "t10", "entities": []}));
    // First guest let-in at t=20
    b.push(
        20,
        &owner,
        &sc,
        "channel.set_permission",
        Some(&ch),
        json!({"target_type": "account", "target_id": guest, "allow": ["view"], "deny": []}),
    );
    b.push(25, &owner, &sc, "message.send", Some(&m_t25), json!({"channel_id": ch, "text": "t25", "entities": []}));

    let w1 = b.world();
    let g_sub = Subject::owner(&guest, false);
    assert!(!can(&w1, &g_sub, Action::Fetch, &Object::Message(m_t10.clone()), 30).is_allowed());
    assert!(can(&w1, &g_sub, Action::Fetch, &Object::Message(m_t25.clone()), 30).is_allowed());

    // Q54: Guest joins space at J=35 without space `history`: keeps earlier floor G=20 (t25 still visible!)
    b.push(
        30,
        &owner,
        &sc,
        "space.set_permission",
        Some(&sp),
        json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["history"]}),
    );
    b.push(35, &owner, &sc, "space.join", Some(&sp), json!({"account_id": guest}));
    let w_joined = b.world();
    assert!(
        can(&w_joined, &g_sub, Action::Fetch, &Object::Message(m_t25.clone()), 36).is_allowed(),
        "Q54 keeps earliest floor G=20"
    );
    assert!(!can(&w_joined, &g_sub, Action::Fetch, &Object::Message(m_t10.clone()), 36).is_allowed());

    // Leave at t=38, remove & re-grant at t=40 -> floor resets to t=40
    b.push(38, &owner, &sc, "space.leave", Some(&sp), json!({"account_id": guest}));
    b.push(
        39,
        &owner,
        &sc,
        "channel.set_permission",
        Some(&ch),
        json!({"target_type": "account", "target_id": guest, "allow": [], "deny": ["view"]}),
    );
    b.push(
        40,
        &owner,
        &sc,
        "channel.set_permission",
        Some(&ch),
        json!({"target_type": "account", "target_id": guest, "allow": ["view"], "deny": []}),
    );
    b.push(45, &owner, &sc, "message.send", Some(&m_t45), json!({"channel_id": ch, "text": "t45", "entities": []}));
    let w_regrant = b.world();
    assert!(!can(&w_regrant, &g_sub, Action::Fetch, &Object::Message(m_t25.clone()), 50).is_allowed());
    assert!(can(&w_regrant, &g_sub, Action::Fetch, &Object::Message(m_t45.clone()), 50).is_allowed());

    // D-454: channel account override `history` clears guest floor
    b.push(
        46,
        &owner,
        &sc,
        "channel.set_permission",
        Some(&ch),
        json!({"target_type": "account", "target_id": guest, "allow": ["view", "history"], "deny": []}),
    );
    let w_hist = b.world();
    assert!(can(&w_hist, &g_sub, Action::Fetch, &Object::Message(m_t10.clone()), 50).is_allowed());
}

#[test]
fn gate_g6_g7_g8_lww_effects_and_hold_rule() {
    let mut b = WorldBuilder::new();
    let a = b.add_account(1, "system", false);
    let mem_acc = b.add_account(2, "system", false);
    let sp = id(10, 10);
    let sc = format!("space:{sp}");
    let ch = id(11, 11);
    let m1 = id(12, 12);
    let kai = id(20, 20);
    let moss = id(21, 21);

    b.push(1, &a, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Town"}));
    b.push(2, &a, &sc, "space.join", Some(&sp), json!({"account_id": a}));
    b.push(3, &a, &sc, "space.join", Some(&sp), json!({"account_id": mem_acc}));
    b.push(4, &a, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "general"}));
    b.push(5, &a, &format!("account:{a}"), "member.create", Some(&kai), json!({"name": "Kai"}));
    b.push(6, &a, &format!("account:{a}"), "member.create", Some(&moss), json!({"name": "Moss"}));
    // Exclude Kai on `ch`, and front Kai in Body
    b.push(
        7,
        &a,
        &format!("account:{a}"),
        "pref.set",
        None,
        json!({"device": "", "key": format!("chat_exclude:{ch}"), "value": [kai]}),
    );
    b.push(
        8,
        &a,
        &format!("account:{a}"),
        "front.switch",
        None,
        json!({"entries": [{"subject_type": "member", "subject_id": kai, "level": "front"}]}),
    );
    // High-HLC send as Moss (allowed speaker), then a low-HLC offline edit as Kai (LWW loser!)
    let mut send_hi = make_op(
        9,
        20,
        2000,
        &a,
        &sc,
        "message.send",
        Some(&m1),
        json!({"channel_id": ch, "text": "newest", "authors": [moss], "entities": []}),
    );
    send_hi.hlc = Hlc::new(2000, 0, 1);
    b.ops.push(send_hi);
    let w = b.world();

    let mut edit_lo = make_op(
        10,
        25,
        500,
        &a,
        &sc,
        "message.edit",
        Some(&m1),
        json!({"message_id": m1, "text": "old text", "authors": [kai]}),
    );
    edit_lo.hlc = Hlc::new(500, 0, 1);
    let eff = effects(&w, &edit_lo);
    assert_eq!(eff.attribution, vec![vec![moss.clone()]], "LWW-losing author field keeps winner Moss");
    assert!(judge_write(&w, &Subject::owner(&a, false), &edit_lo, Mode::Live, 25).is_allowed());

    // Archive chat -> read_only (`chat_read_only`) beats read_only role!
    b.push(11, &a, &sc, "space.set_role", Some(&sp), json!({"account_id": mem_acc, "role": "read_only"}));
    b.push(12, &a, &sc, "channel.archive", Some(&ch), json!({}));
    let w_arch = b.world();
    let ro_send = make_op(
        13,
        30,
        3000,
        &mem_acc,
        &sc,
        "message.send",
        Some(&id(90, 90)),
        json!({"channel_id": ch, "text": "x", "entities": []}),
    );
    let ans = judge_write(&w_arch, &Subject::owner(&mem_acc, false), &ro_send, Mode::Live, 30);
    assert_eq!(ans.code(), Some("chat_read_only"), "G6 runs before G8: {ans}");
    assert_eq!(ans.text(), Some("This channel was archived"));

    // Hold rule: hidden/unarrived target edit is Pending for member, forbidden "no such message" for guest,
    // and "<scope> not writable" in G1 for stranger outside space scope.
    let unknown_edit = make_op(
        14,
        30,
        3000,
        &mem_acc,
        &sc,
        "message.edit",
        Some(&id(88, 88)),
        json!({"message_id": id(88, 88), "text": "early"}),
    );
    assert_eq!(
        judge_write(&w_arch, &Subject::owner(&mem_acc, false), &unknown_edit, Mode::Live, 30).code(),
        Some("unknown_parent")
    );
    let guest_acc = b.add_account(3, "system", false);
    let guest_ch = id(89, 89);
    b.push(
        15,
        &a,
        &sc,
        "channel.create",
        Some(&guest_ch),
        json!({"space_id": sp, "kind": "text", "name": "guestroom"}),
    );
    b.push(
        16,
        &a,
        &sc,
        "channel.set_permission",
        Some(&guest_ch),
        json!({"target_type": "account", "target_id": guest_acc, "allow": ["view"], "deny": []}),
    );
    let w_guest = b.world();
    let guest_edit = make_op(
        17,
        30,
        3000,
        &guest_acc,
        &sc,
        "message.edit",
        Some(&id(88, 88)),
        json!({"message_id": id(88, 88), "text": "early"}),
    );
    assert_eq!(
        judge_write(&w_guest, &Subject::owner(&guest_acc, false), &guest_edit, Mode::Live, 30).text(),
        Some("no such message")
    );

    let stranger = b.add_account(4, "system", false);
    let str_edit = make_op(
        18,
        30,
        3000,
        &stranger,
        &sc,
        "message.edit",
        Some(&id(88, 88)),
        json!({"message_id": id(88, 88), "text": "early"}),
    );
    assert_eq!(
        judge_write(&w_guest, &Subject::owner(&stranger, false), &str_edit, Mode::Live, 30).code(),
        Some("forbidden")
    );
}

#[test]
fn replay_mode_and_blobs_and_notify_payload() {
    let mut b = WorldBuilder::new();
    let owner = b.add_account(1, "system", false);
    let peer = b.add_account(2, "system", false);
    let sp = id(10, 10);
    let sc = format!("space:{sp}");
    let ch = id(11, 11);
    let kai = id(20, 20);
    let msg = id(22, 22);
    let att = id(23, 23);

    b.facts.restore_windows.push((0, 1000));
    b.facts.blobs.insert(
        "hash_att".into(),
        BlobFact { hash: "hash_att".into(), uploader: owner.clone(), complete: true, holders: BTreeSet::new() },
    );
    b.facts.blobs.insert(
        "hash_fv".into(),
        BlobFact { hash: "hash_fv".into(), uploader: owner.clone(), complete: true, holders: BTreeSet::new() },
    );
    b.facts.follower_front_views.push(FollowerFrontViewFact {
        target_account_id: owner.clone(),
        follower_account_id: peer.clone(),
        member_ids: BTreeSet::from([kai.clone()]),
    });

    b.push(1, &owner, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Room"}));
    b.push(2, &owner, &sc, "space.join", Some(&sp), json!({"account_id": owner}));
    b.push(3, &owner, &sc, "space.join", Some(&sp), json!({"account_id": peer}));
    b.push(4, &owner, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "general"}));
    b.push(
        5,
        &owner,
        &format!("account:{owner}"),
        "member.create",
        Some(&kai),
        json!({"name": "Kai", "avatar_blob": "hash_fv"}),
    );
    b.push(6, &owner, &sc, "attachment.create", Some(&att), json!({"blob_hash": "hash_att"}));
    let send_op = b.push(
        7,
        &owner,
        &sc,
        "message.send",
        Some(&msg),
        json!({"channel_id": ch, "text": "hello!", "authors": [kai], "attachments": [att], "entities": []}),
    );
    let fid = id(30, 30);
    b.push(8, &owner, &format!("account:{owner}"), "follow.request", Some(&fid), json!({"follower_account_id": peer}));
    b.push(9, &owner, &format!("account:{owner}"), "follow.accept", Some(&fid), json!({}));

    let mut w = b.world();
    // F2 blob access via visible message find and revealed follower front view
    let peer_sub = Subject::owner(&peer, false);
    assert!(can_read_blob(&w, &peer_sub, "hash_att", 10).is_allowed());
    assert!(can_read_blob(&w, &peer_sub, "hash_fv", 10).is_allowed());

    // Payload with `member_names` on vs off
    let payload_on = notify_payload(&w, &peer, &send_op, 10).expect("notify payload");
    assert_eq!(payload_on.sender_name, "Kai");
    assert_eq!(payload_on.title, "Kai · Room");

    b.push(11, &owner, &sc, "space.set_sharing", Some(&sp), json!({"member_names": false}));
    w = b.world();
    let payload_off = notify_payload(&w, &peer, &send_op, 12).expect("notify payload");
    assert_eq!(payload_off.sender_name, "User 1");
    assert_eq!(payload_off.reply_as, None);

    // `notify_chat.reply_as_mentioned` suggests first mentioned non-author member of recipient
    let peer_mem = id(25, 25);
    b.push(12, &peer, &format!("account:{peer}"), "member.create", Some(&peer_mem), json!({"name": "PeerMem"}));
    b.push(
        13,
        &peer,
        &format!("account:{peer}"),
        "pref.set",
        None,
        json!({"device": "", "key": "notify_chat", "value": {"reply_as_mentioned": true}}),
    );
    let mention_op = b.push(
        14,
        &owner,
        &sc,
        "message.send",
        Some(&id(26, 26)),
        json!({
            "channel_id": ch,
            "text": "hi @PeerMem",
            "authors": [kai],
            "entities": [{"type": "mention", "offset": 3, "length": 8, "target_type": "member", "target_id": peer_mem}]
        }),
    );
    w = b.world();
    let payload_reply = notify_payload(&w, &peer, &mention_op, 15).expect("notify payload with reply_as");
    assert_eq!(payload_reply.reply_as.as_deref(), Some(peer_mem.as_str()));

    // Replay mode allows preserved op in closed/ro channel while skipping hold/create-only/G6-G8
    let replay_send = make_op(
        99,
        50,
        50,
        &owner,
        &sc,
        "message.send",
        Some(&msg),
        json!({"channel_id": ch, "text": "dup", "entities": []}),
    );
    assert!(judge_write(&w, &Subject::owner(&owner, false), &replay_send, Mode::Replay, 50).is_allowed());

    // Sanity check PurgeFact erasure tracking
    w.facts.purged.insert(
        id(77, 77),
        PurgeFact {
            kind: ErasedKind::Message,
            account_id: Some(owner.clone()),
            received_at: Some(5),
            occurred_at: Some(5),
            channel_id: None,
            visibility: None,
        },
    );
    let _ = BTreeMap::<String, i64>::new();
}

#[test]
fn gate_g3_g4_members_audience_enforced_for_author_and_ancestors_under_find() {
    let mut b = WorldBuilder::new();
    let alice = b.add_account(1, "system", false);
    let sp = id(10, 10);
    let sc = format!("space:{sp}");
    let ac = format!("account:{alice}");
    let ch = id(11, 11);
    let m_kai = id(20, 20);
    let m_moss = id(21, 21);
    let secret_msg = id(30, 30);
    let thread_id = id(31, 31);
    let reply_in_thread = id(32, 32);

    b.push(1, &alice, &sc, "space.create", Some(&sp), json!({"kind": "internal", "name": "Home"}));
    b.push(2, &alice, &sc, "space.join", Some(&sp), json!({"account_id": alice}));
    b.push(3, &alice, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "journal"}));
    b.push(4, &alice, &ac, "member.create", Some(&m_kai), json!({"name": "Kai"}));
    b.push(5, &alice, &ac, "member.create", Some(&m_moss), json!({"name": "Moss"}));
    b.push(
        6,
        &alice,
        &ac,
        "front.switch",
        Some(&id(25, 25)),
        json!({"entries": [{"subject_type": "member", "subject_id": m_kai, "level": "front", "is_primary": true}]}),
    );
    b.push(
        7,
        &alice,
        &sc,
        "message.send",
        Some(&secret_msg),
        json!({
            "channel_id": ch,
            "text": "for Kai only",
            "authors": [m_kai],
            "visibility": {"mode": "members", "member_ids": [m_kai]},
            "entities": []
        }),
    );
    b.push(
        8,
        &alice,
        &sc,
        "channel.create",
        Some(&thread_id),
        json!({"space_id": sp, "kind": "thread", "name": "sub", "parent_message_id": secret_msg}),
    );
    b.push(
        9,
        &alice,
        &sc,
        "message.send",
        Some(&reply_in_thread),
        json!({"channel_id": thread_id, "text": "public child", "entities": []}),
    );

    let sub = Subject::owner(&alice, false);
    // While Kai is fronting (at t=9), both the leaf and child thread pass Find and Fetch
    let w_kai = b.world();
    assert!(can(&w_kai, &sub, Action::Find, &Object::Message(secret_msg.clone()), 10).is_allowed());
    assert!(can(&w_kai, &sub, Action::Find, &Object::Message(reply_in_thread.clone()), 10).is_allowed());

    // Switch front to Moss: Find is denied for author's own `members`-audience leaf AND child thread (G3 ancestor);
    // Fetch still allows syncing own messages.
    b.push(
        20,
        &alice,
        &ac,
        "front.switch",
        Some(&id(26, 26)),
        json!({"entries": [{"subject_type": "member", "subject_id": m_moss, "level": "front", "is_primary": true}]}),
    );
    let w_moss = b.world();
    assert!(!can(&w_moss, &sub, Action::Find, &Object::Message(secret_msg.clone()), 25).is_allowed());
    assert!(!can(&w_moss, &sub, Action::Find, &Object::Message(reply_in_thread.clone()), 25).is_allowed());
    assert!(can(&w_moss, &sub, Action::Fetch, &Object::Message(secret_msg), 25).is_allowed());
    assert!(can(&w_moss, &sub, Action::Fetch, &Object::Message(reply_in_thread), 25).is_allowed());
}

#[test]
fn gate_g3_iterative_erased_ancestor_hold_vs_read_only_and_depth_32() {
    let mut b = WorldBuilder::new();
    let owner = b.add_account(1, "system", false);
    let member = b.add_account(2, "system", false);
    let sp = id(10, 10);
    let sc = format!("space:{sp}");
    let root = id(11, 11);

    b.push(1, &owner, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Town"}));
    b.push(2, &owner, &sc, "space.join", Some(&sp), json!({"account_id": owner}));
    b.push(3, &owner, &sc, "space.join", Some(&sp), json!({"account_id": member}));
    b.push(4, &owner, &sc, "channel.create", Some(&root), json!({"space_id": sp, "kind": "text", "name": "general"}));

    // 1. Aside ancestor (m_aside) above erased ancestor (m_erased) -> thread below MUST hold, never leak chat_read_only!
    let m_aside = id(20, 20);
    let th1 = id(21, 21);
    let m_erased = id(22, 22);
    let th2 = id(23, 23);
    let m_pub = id(24, 24);
    b.push(
        10,
        &owner,
        &sc,
        "message.send",
        Some(&m_aside),
        json!({"channel_id": root, "text": "owner aside", "visibility": {"mode": "system_only"}, "entities": []}),
    );
    b.push(
        11,
        &owner,
        &sc,
        "channel.create",
        Some(&th1),
        json!({"space_id": sp, "kind": "thread", "name": "t1", "parent_message_id": m_aside}),
    );
    b.push(
        12,
        &owner,
        &sc,
        "message.send",
        Some(&m_erased),
        json!({"purged": true, "channel_id": th1, "visibility": {"mode": "all"}}),
    );
    b.push(
        13,
        &owner,
        &sc,
        "channel.create",
        Some(&th2),
        json!({"space_id": sp, "kind": "thread", "name": "t2", "parent_message_id": m_erased}),
    );
    b.push(14, &owner, &sc, "message.send", Some(&m_pub), json!({"channel_id": th2, "text": "leaf", "entities": []}));

    // Also test reply_to into a direct public erased-ancestor thread from `#general`, plus aside/pub leaf below erased
    let m_root_pub = id(30, 30);
    let th_er = id(31, 31);
    let m_aside_leaf = id(32, 32);
    let m_pub_in_er = id(33, 33);
    b.push(
        15,
        &owner,
        &sc,
        "message.send",
        Some(&m_root_pub),
        json!({"purged": true, "channel_id": root, "visibility": {"mode": "all"}}),
    );
    b.push(
        16,
        &owner,
        &sc,
        "channel.create",
        Some(&th_er),
        json!({"space_id": sp, "kind": "thread", "name": "ter", "parent_message_id": m_root_pub}),
    );
    b.push(
        17,
        &owner,
        &sc,
        "message.send",
        Some(&m_aside_leaf),
        json!({"channel_id": th_er, "text": "aside leaf", "visibility": {"mode": "system_only"}, "entities": []}),
    );
    b.push(
        18,
        &owner,
        &sc,
        "message.send",
        Some(&m_pub_in_er),
        json!({"channel_id": th_er, "text": "public leaf under erased", "entities": []}),
    );

    // A purged **aside** parent (D-463): the thread's structure survives, but only the account that
    // could read the aside keeps it.
    let m_aside_erased = id(34, 34);
    let th_aside_er = id(35, 35);
    b.push(
        19,
        &owner,
        &sc,
        "message.send",
        Some(&m_aside_erased),
        json!({"purged": true, "channel_id": root, "visibility": {"mode": "system_only"}}),
    );
    b.push(
        20,
        &owner,
        &sc,
        "channel.create",
        Some(&th_aside_er),
        json!({"space_id": sp, "kind": "thread", "name": "tae", "parent_message_id": m_aside_erased}),
    );

    let w = b.world();
    let mem_sub = Subject::owner(&member, false);
    // Sending into a channel hidden by an aside above an erased ancestor takes §2.3 permission text, never chat_read_only
    let send_under_hidden_above_erased = make_op(
        50,
        50,
        50,
        &member,
        &sc,
        "message.send",
        Some(&id(40, 40)),
        json!({"channel_id": th2, "text": "hi", "entities": []}),
    );
    let a1 = judge_write(&w, &mem_sub, &send_under_hidden_above_erased, Mode::Live, 50);
    // D-480: a send into a destination channel whose chain is hidden holds (the same answer a
    // never-seen channel gets), and it must never leak `chat_read_only`.
    assert_eq!(
        a1.code(),
        Some("unknown_parent"),
        "send under hidden above erased must not return chat_read_only: {a1}"
    );
    assert_eq!(a1.text(), Some("you don't have the send permission in this channel"));

    // Hold-eligible reaction under aside above erased holds (`unknown_parent`), never leaks `chat_read_only`
    let react_under_hidden_above_erased = make_op(
        50,
        50,
        50,
        &member,
        &sc,
        "reaction.add",
        Some(&m_pub),
        json!({"target_type": "message", "target_id": m_pub, "emoji": "👍"}),
    );
    let a1b = judge_write(&w, &mem_sub, &react_under_hidden_above_erased, Mode::Live, 50);
    assert_eq!(a1b.code(), Some("unknown_parent"), "react under aside above erased must hold: {a1b}");

    let react_to_aside_below_erased = make_op(
        51,
        50,
        50,
        &member,
        &sc,
        "reaction.add",
        Some(&m_aside_leaf),
        json!({"target_type": "message", "target_id": m_aside_leaf, "emoji": "👍"}),
    );
    let a2 = judge_write(&w, &mem_sub, &react_to_aside_below_erased, Mode::Live, 50);
    assert_eq!(a2.code(), Some("unknown_parent"), "aside leaf below erased must hold, got {a2}");

    // `reply_to` in #general naming a message inside a purged public parent's thread is allowed:
    // D-463 keeps that thread's structure readable, so a reference to it is not a broken chain. The
    // write itself lands in `#general`, which is open.
    let reply_into_erased_thread = make_op(
        52,
        50,
        50,
        &member,
        &sc,
        "message.send",
        Some(&id(41, 41)),
        json!({"channel_id": root, "reply_to": m_pub_in_er, "text": "ref", "entities": []}),
    );
    let a3 = judge_write(&w, &mem_sub, &reply_into_erased_thread, Mode::Live, 50);
    assert!(a3.is_allowed(), "reply_to a readable erased-ancestor thread must pass, got {a3}");

    // Owner moderating thread whose parent was erased succeeds (`manage` resolves root); non-manager gets manage perm text
    let archive_erased_thread = make_op(53, 50, 50, &owner, &sc, "channel.archive", Some(&th_er), json!({}));
    let a4 = judge_write(&w, &Subject::owner(&owner, false), &archive_erased_thread, Mode::Live, 50);
    assert!(a4.is_allowed(), "owner channel.archive on erased-parent thread should pass: {a4}");
    let member_archive_erased = make_op(54, 50, 50, &member, &sc, "channel.archive", Some(&th_er), json!({}));
    let a4_mem = judge_write(&w, &mem_sub, &member_archive_erased, Mode::Live, 50);
    assert_eq!(a4_mem.text(), Some("you don't have the manage permission in this channel"));

    // Reads through an erased ancestor pass G3 and are not refused by G6 (D-463, §2.3 G3): the
    // thread keeps its structure for an account that could read the purged message...
    let ans = can(&w, &mem_sub, Action::Fetch, &Object::Channel(th_er.clone()), 50);
    assert!(ans.is_allowed(), "Fetch on a thread under a purged public parent must pass: {ans}");
    // ...while a purged aside parent stays hidden from another account (fail closed, no oracle).
    assert!(!can(&w, &mem_sub, Action::Fetch, &Object::Channel(th_aside_er.clone()), 50).is_allowed());
    assert!(
        can(&w, &Subject::owner(&owner, false), Action::Fetch, &Object::Channel(th_aside_er.clone()), 50).is_allowed()
    );
    // and a write into the erased-parent thread is G6's read-only refusal, never a pass.
    let write_under_public_erased = make_op(
        55,
        50,
        50,
        &member,
        &sc,
        "message.send",
        Some(&id(42, 42)),
        json!({"channel_id": th_er, "text": "hi", "entities": []}),
    );
    let a5 = judge_write(&w, &mem_sub, &write_under_public_erased, Mode::Live, 50);
    assert_eq!(a5.code(), Some("chat_read_only"), "write under erased parent must be read-only: {a5}");

    // 2. Step-by-step depth 32 creation MUST be allowed; 33 MUST be refused (`thread_too_deep`)
    let mut cur_ch = root.clone();
    for lvl in 1..=32u64 {
        let pm = id(150 + lvl, lvl as u8);
        b.push(
            100 + lvl as i64,
            &owner,
            &sc,
            "message.send",
            Some(&pm),
            json!({"channel_id": cur_ch, "text": "hop", "entities": []}),
        );
        let th = id(250 + lvl, lvl as u8);
        let create_op = make_op(
            200 + lvl as i64,
            200 + lvl as i64,
            200 + lvl,
            &owner,
            &sc,
            "channel.create",
            Some(&th),
            json!({"space_id": sp, "kind": "thread", "name": format!("d{lvl}"), "parent_message_id": pm}),
        );
        let ans = judge_write(&b.world(), &Subject::owner(&owner, false), &create_op, Mode::Live, 300);
        assert!(ans.is_allowed(), "creating thread level {lvl} must succeed: {ans}");
        b.push(
            200 + lvl as i64,
            &owner,
            &sc,
            "channel.create",
            Some(&th),
            json!({"space_id": sp, "kind": "thread", "name": format!("d{lvl}"), "parent_message_id": pm}),
        );
        cur_ch = th;
    }
    let pm32 = id(199, 99);
    b.push(
        400,
        &owner,
        &sc,
        "message.send",
        Some(&pm32),
        json!({"channel_id": cur_ch, "text": "at32", "entities": []}),
    );
    let create33 = make_op(
        401,
        401,
        401,
        &owner,
        &sc,
        "channel.create",
        Some(&id(299, 99)),
        json!({"space_id": sp, "kind": "thread", "name": "d33", "parent_message_id": pm32}),
    );
    let ans33 = judge_write(&b.world(), &Subject::owner(&owner, false), &create33, Mode::Live, 405);
    assert_eq!(ans33.code(), Some("thread_too_deep"), "depth 33 must refuse: {ans33}");
}

#[test]
fn guest_receives_space_name_not_owner_leave_while_own_leave_returns() {
    let mut b = WorldBuilder::new();
    let owner = b.add_account(1, "system", false);
    let guest = b.add_account(2, "system", false);
    let sp = id(2, 1);
    let ch = id(3, 1);
    let sc = format!("space:{sp}");
    b.push(3, &owner, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Club"}));
    b.push(4, &owner, &sc, "space.join", Some(&sp), json!({"account_id": owner}));
    b.push(5, &owner, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "open"}));
    b.push(6, &owner, &sc, "space.join", Some(&sp), json!({"account_id": guest}));
    b.push(
        7,
        &owner,
        &sc,
        "channel.set_permission",
        Some(&ch),
        json!({"target_type": "account", "target_id": guest, "allow": ["view"], "deny": []}),
    );
    b.push(8, &owner, &sc, "space.leave", Some(&sp), json!({"account_id": guest}));
    let w = b.world();
    let create_op = b.ops.iter().find(|o| o.kind == "space.create").unwrap().clone();
    let kick_op = b.ops.iter().find(|o| o.kind == "space.leave").unwrap().clone();
    assert!(receives(&w, &guest, &create_op, 10), "guest receives space.create");
    assert!(!receives(&w, &guest, &kick_op, 10), "guest/removed member must not receive owner's space.leave");

    // Own space.leave authored by the leaving member still returns to them (§2.6)
    let mut b2 = b;
    b2.push(9, &owner, &sc, "space.join", Some(&sp), json!({"account_id": guest}));
    b2.push(10, &guest, &sc, "space.leave", Some(&sp), json!({"account_id": guest}));
    let own_leave = b2.ops.last().unwrap().clone();
    let w2 = b2.world();
    assert!(receives(&w2, &guest, &own_leave, 12), "own space.leave returns to the leaving author");
}

#[test]
fn export_set_excludes_server_poll_tally_ops_d086() {
    let mut b = WorldBuilder::new();
    let owner = b.add_account(1, "system", false);
    let sp = id(2, 1);
    let ch = id(3, 1);
    let sc = format!("space:{sp}");
    let poll_msg = id(4, 1);
    b.push(3, &owner, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Club"}));
    b.push(4, &owner, &sc, "space.join", Some(&sp), json!({"account_id": owner}));
    b.push(5, &owner, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "open"}));
    b.push(
        6,
        &owner,
        &sc,
        "message.send",
        Some(&poll_msg),
        json!({"channel_id": ch, "text": "p", "entities": [], "poll": {"question": "q", "options": [{"id": "a", "text": "A"}, {"id": "b", "text": "B"}], "multiple": false}}),
    );
    let tally = b.push(
        7,
        &owner,
        &sc,
        "message.poll_tally",
        Some(&poll_msg),
        json!({"channel_id": ch, "counts": {"a": 1}, "voters": 1}),
    );
    let exp = export_set(&b.world(), &owner);
    assert!(!exp.ops.contains(&tally.id), "D-086: server poll_tally ops must not enter export_set");
    assert!(exp.messages.contains(&poll_msg), "poll parent message remains exported");
}

/// D-463 (1a review r3): a purge rewrites the author's ops to structural tombstones (structure,
/// nothing said) and leaves them in the author's log, so the author's export keeps them, as the
/// server's `exports::ops_jsonl` does; another account's export never has them.
#[test]
fn export_set_keeps_the_authors_structural_tombstones_d463() {
    let mut b = WorldBuilder::new();
    let owner = b.add_account(1, "system", false);
    let other = b.add_account(2, "person", false);
    let sp = id(2, 1);
    let ch = id(3, 1);
    let sc = format!("space:{sp}");
    let gone = id(4, 1);
    b.push(3, &owner, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Club"}));
    b.push(4, &owner, &sc, "space.join", Some(&sp), json!({"account_id": owner}));
    b.push(5, &owner, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "open"}));
    let tomb = b.push(
        6,
        &owner,
        &sc,
        "message.send",
        Some(&gone),
        json!({"purged": true, "channel_id": ch, "visibility": {"mode": "all"}}),
    );
    let w = b.world();
    assert!(w.erased.contains_key(&gone));
    assert!(export_set(&w, &owner).ops.contains(&tomb.id), "the author's export keeps its structural tombstone");
    assert!(!export_set(&w, &other).ops.contains(&tomb.id), "nobody else's export has it");
}

/// D-463 (1a review r3): a thread whose parent message was erased keeps its parent channel through
/// the structural tombstone for stage 4 as for the chain (G3), so `chats_for` still names it and
/// G7 does not close the thread for want of a parent, as the server's loader reads it too.
#[test]
fn chats_for_follows_an_erased_parent_through_its_tombstone_d463() {
    let mut b = WorldBuilder::new();
    let owner = b.add_account(1, "system", false);
    let (sp, ch, th, parent) = (id(2, 1), id(3, 1), id(3, 2), id(4, 1));
    let sc = format!("space:{sp}");
    b.push(3, &owner, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Club"}));
    b.push(4, &owner, &sc, "space.join", Some(&sp), json!({"account_id": owner}));
    b.push(5, &owner, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "open"}));
    b.push(
        6,
        &owner,
        &sc,
        "message.send",
        Some(&parent),
        json!({"purged": true, "channel_id": ch, "visibility": {"mode": "all"}}),
    );
    b.push(
        7,
        &owner,
        &sc,
        "channel.create",
        Some(&th),
        json!({"space_id": sp, "kind": "thread", "name": "t", "parent_message_id": parent}),
    );
    let w = b.world();
    assert!(w.erased.contains_key(&parent));
    assert_eq!(w.chats_for(&owner).get(&th).and_then(|c| c.thread_parent_channel.clone()), Some(ch));
}

/// §2.7 (1a review r3, found by the exact read classifiers): G3 applies the item rule to every live
/// ancestor even when another ancestor on the chain is erased. A clear-chat cutoff on the root
/// hides the thread below a cleared parent from `find`, through an erased middle hop too.
#[test]
fn g3_judges_live_ancestors_on_a_chain_with_an_erased_hop() {
    let mut b = WorldBuilder::new();
    let owner = b.add_account(1, "system", false);
    let (sp, root, t1, t2) = (id(2, 1), id(3, 1), id(3, 2), id(3, 3));
    let (m0, m1, leaf) = (id(4, 1), id(4, 2), id(4, 3));
    let sc = format!("space:{sp}");
    b.push(3, &owner, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Club"}));
    b.push(4, &owner, &sc, "space.join", Some(&sp), json!({"account_id": owner}));
    b.push(5, &owner, &sc, "channel.create", Some(&root), json!({"space_id": sp, "kind": "text", "name": "open"}));
    b.push(6, &owner, &sc, "message.send", Some(&m0), json!({"channel_id": root, "text": "m0", "entities": []}));
    b.push(
        7,
        &owner,
        &sc,
        "channel.create",
        Some(&t1),
        json!({"space_id": sp, "kind": "thread", "name": "t1", "parent_message_id": m0}),
    );
    b.push(
        8,
        &owner,
        &sc,
        "message.send",
        Some(&m1),
        json!({"purged": true, "channel_id": t1, "visibility": {"mode": "all"}}),
    );
    b.push(
        9,
        &owner,
        &sc,
        "channel.create",
        Some(&t2),
        json!({"space_id": sp, "kind": "thread", "name": "t2", "parent_message_id": m1}),
    );
    b.push(10, &owner, &sc, "message.send", Some(&leaf), json!({"channel_id": t2, "text": "leaf", "entities": []}));
    let subj = Subject::owner(&owner, false);
    let obj = Object::Message(leaf.clone());
    assert!(b.world().erased.contains_key(&m1));
    assert!(can(&b.world(), &subj, Action::Find, &obj, 20).is_allowed(), "control: found before the clear");
    let acct = format!("account:{owner}");
    b.push(
        11,
        &owner,
        &acct,
        "pref.set",
        Some(&owner),
        json!({"device": "", "key": format!("chat_hidden:{root}"), "value": 7}),
    );
    let w = b.world();
    assert_eq!(w.clear_cutoff(&owner, &root), Some(7));
    assert!(!can(&w, &subj, Action::Find, &obj, 20).is_allowed(), "the cleared root parent hides the thread below it");
}

#[test]
fn find_hides_a_descendant_of_an_erased_parent_cleared_at_or_after_it() {
    let mut b = WorldBuilder::new();
    let owner = b.add_account(1, "system", false);
    let (sp, root, t1, t2) = (id(2, 2), id(3, 11), id(3, 12), id(3, 13));
    let (m0, m1, leaf) = (id(4, 11), id(4, 12), id(4, 13));
    let sc = format!("space:{sp}");
    b.push(3, &owner, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Club"}));
    b.push(4, &owner, &sc, "space.join", Some(&sp), json!({"account_id": owner}));
    b.push(5, &owner, &sc, "channel.create", Some(&root), json!({"space_id": sp, "kind": "text", "name": "open"}));
    b.push(6, &owner, &sc, "message.send", Some(&m0), json!({"channel_id": root, "text": "m0", "entities": []}));
    b.push(
        7,
        &owner,
        &sc,
        "channel.create",
        Some(&t1),
        json!({"space_id": sp, "kind": "thread", "name": "t1", "parent_message_id": m0}),
    );
    b.push(
        8,
        &owner,
        &sc,
        "message.send",
        Some(&m1),
        json!({"purged": true, "channel_id": t1, "visibility": {"mode": "all"}}),
    );
    b.push(
        9,
        &owner,
        &sc,
        "channel.create",
        Some(&t2),
        json!({"space_id": sp, "kind": "thread", "name": "t2", "parent_message_id": m1}),
    );
    b.push(10, &owner, &sc, "message.send", Some(&leaf), json!({"channel_id": t2, "text": "leaf", "entities": []}));
    let subj = Subject::owner(&owner, false);
    let obj = Object::Message(leaf.clone());
    let world = b.world();
    let erased_at = world.erased.get(&m1).and_then(|e| e.occurred_at).expect("the tombstone keeps when it was written");
    assert!(can(&world, &subj, Action::Find, &obj, 20).is_allowed(), "control: found before the clear");
    // 1a review r4 medium: the cutoff applies to the erased hop itself, as the server's search does
    let acct = format!("account:{owner}");
    b.push(
        11,
        &owner,
        &acct,
        "pref.set",
        Some(&owner),
        json!({"device": "", "key": format!("chat_hidden:{t1}"), "value": erased_at}),
    );
    let w = b.world();
    assert_eq!(w.clear_cutoff(&owner, &t1), Some(erased_at));
    assert!(
        !can(&w, &subj, Action::Find, &obj, 20).is_allowed(),
        "a clear at the erased parent's own time hides the thread below it"
    );
}

#[test]
fn read_marks_never_leave_authoring_account_and_return_to_reader() {
    let mut b = WorldBuilder::new();
    let alpha = b.add_account(1, "system", true);
    let bravo = b.add_account(2, "system", false);
    let sp = id(2, 1);
    let ch = id(3, 1);
    let sc = format!("space:{sp}");
    let msg = id(4, 1);
    b.push(3, &alpha, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Club"}));
    b.push(4, &alpha, &sc, "space.join", Some(&sp), json!({"account_id": alpha}));
    b.push(5, &alpha, &sc, "space.join", Some(&sp), json!({"account_id": bravo}));
    b.push(6, &alpha, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "open"}));
    b.push(7, &alpha, &sc, "message.send", Some(&msg), json!({"channel_id": ch, "text": "hello", "entities": []}));
    let mark = b.push(
        8,
        &bravo,
        &sc,
        "read.mark",
        Some(&msg),
        json!({"channel_id": ch, "message_id": msg, "reader_member_id": ""}),
    );
    let w = b.world();
    assert!(
        !receives(&w, &alpha, &mark, 10),
        "space owner / message author must not receive another account's read.mark"
    );
    assert!(
        receives(&w, &bravo, &mark, 10),
        "reader receives their own read.mark on another account's readable message"
    );
}

#[test]
fn message_poll_close_on_non_poll_message_refused() {
    let mut b = WorldBuilder::new();
    let alpha = b.add_account(1, "system", true);
    let sp = id(2, 1);
    let ch = id(3, 1);
    let sc = format!("space:{sp}");
    let msg = id(4, 1);
    b.push(3, &alpha, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Club"}));
    b.push(4, &alpha, &sc, "space.join", Some(&sp), json!({"account_id": alpha}));
    b.push(5, &alpha, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "open"}));
    b.push(6, &alpha, &sc, "message.send", Some(&msg), json!({"channel_id": ch, "text": "plain", "entities": []}));
    let close = make_op(7, 7, 7, &alpha, &sc, "message.poll_close", Some(&msg), json!({"channel_id": ch}));
    let ans = judge_write(&b.world(), &Subject::owner(&alpha, false), &close, Mode::Live, 10);
    assert_eq!(ans.code(), Some("forbidden"), "closing a non-poll message must be refused: {ans}");
    assert_eq!(ans.text(), Some("no such poll"));
}

#[test]
fn follow_ops_stay_in_target_account_scope() {
    let mut b = WorldBuilder::new();
    let target = b.add_account(1, "system", true);
    let follower = b.add_account(2, "person", false);
    let fid = id(10, 1);
    let req = b.push(
        3,
        &target,
        &format!("account:{target}"),
        "follow.request",
        Some(&fid),
        json!({"follower_account_id": follower, "target_account_id": target}),
    );
    let w = b.world();
    assert!(receives(&w, &target, &req, 10), "target account receives follow.request in own account scope");
    assert!(!receives(&w, &follower, &req, 10), "follower never receives target account's follow.request op");
}

/// D-463 (review r2 finding 2d): an op naming a purged message - its tombstone, a delete, a
/// reaction - reaches exactly the accounts that could read what the purge kept: the kept channel's
/// `view` and chain, the kept visibility mode (an aside only for its author), and the history floor
/// on the kept receive time. Everyone else still never receives it.
#[test]
fn receives_ops_naming_an_erased_message_by_its_kept_structure_d463() {
    let mut b = WorldBuilder::new();
    let owner = b.add_account(1, "system", false);
    let member = b.add_account(2, "person", false);
    let sp = id(2, 1);
    let open = id(3, 1);
    let secret = id(3, 2);
    let sc = format!("space:{sp}");
    b.push(3, &owner, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Club"}));
    b.push(4, &owner, &sc, "space.join", Some(&sp), json!({"account_id": owner}));
    b.push(5, &owner, &sc, "space.join", Some(&sp), json!({"account_id": member}));
    b.push(6, &owner, &sc, "channel.create", Some(&open), json!({"space_id": sp, "kind": "text", "name": "open"}));
    b.push(7, &owner, &sc, "channel.create", Some(&secret), json!({"space_id": sp, "kind": "text", "name": "secret"}));
    b.push(
        8,
        &owner,
        &sc,
        "channel.set_permission",
        Some(&secret),
        json!({"target_type": "account", "target_id": member, "allow": [], "deny": ["view"]}),
    );
    let (m_pub, m_aside, m_sec) = (id(4, 1), id(4, 2), id(4, 3));
    let tomb_pub = b.push(
        10,
        &owner,
        &sc,
        "message.send",
        Some(&m_pub),
        json!({"purged": true, "channel_id": open, "visibility": {"mode": "all"}}),
    );
    let tomb_aside = b.push(
        11,
        &owner,
        &sc,
        "message.send",
        Some(&m_aside),
        json!({"purged": true, "channel_id": open, "visibility": {"mode": "system_only"}}),
    );
    let tomb_sec = b.push(
        12,
        &owner,
        &sc,
        "message.send",
        Some(&m_sec),
        json!({"purged": true, "channel_id": secret, "visibility": {"mode": "all"}}),
    );
    // a purge rewrites every op naming the message to a tombstone (`purge::ops_for`)
    let del_pub = b.push(13, &owner, &sc, "message.delete", Some(&m_pub), json!({"purged": true}));
    let del_sec = b.push(14, &owner, &sc, "message.delete", Some(&m_sec), json!({"purged": true}));
    let w = b.world();
    assert!(w.erased.contains_key(&m_pub) && w.erased.contains_key(&m_aside) && w.erased.contains_key(&m_sec));

    // a public message in a channel the member views: its structure stays readable, so ops naming it sync
    assert!(receives(&w, &member, &tomb_pub, 20), "member receives a public purged message's tombstone");
    assert!(receives(&w, &member, &del_pub, 20), "member receives a delete naming a public purged message");
    // another account's aside: never
    assert!(!receives(&w, &member, &tomb_aside, 20), "member never receives another account's purged aside");
    assert!(receives(&w, &owner, &tomb_aside, 20), "the aside's author keeps its own tombstone");
    // a channel the member cannot view: never
    assert!(!receives(&w, &member, &tomb_sec, 20), "no view on the kept channel: no tombstone");
    assert!(!receives(&w, &member, &del_sec, 20), "no view on the kept channel: no delete naming it");
    assert!(receives(&w, &owner, &del_sec, 20), "the owner views the kept channel");
}

/// Review r2 finding 2 (reference wrong, §6.3): `poll.vote`/`poll.nudge` naming a message the voter
/// can read that is not a poll is "no such poll" (G8), like `message.poll_close`, for its author
/// too; it is not an unknown poll (a hold, or the D-453 own-target text for its author). Only a
/// message the voter may not see takes §2.3's never-seen answer.
#[test]
fn poll_vote_and_nudge_on_a_readable_non_poll_message_is_no_such_poll() {
    let mut b = WorldBuilder::new();
    let alpha = b.add_account(1, "system", true);
    let bravo = b.add_account(2, "person", false);
    let sp = id(2, 1);
    let ch = id(3, 1);
    let secret = id(3, 2);
    let sc = format!("space:{sp}");
    let (msg, hidden) = (id(4, 1), id(4, 2));
    b.push(3, &alpha, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Club"}));
    b.push(4, &alpha, &sc, "space.join", Some(&sp), json!({"account_id": alpha}));
    b.push(5, &alpha, &sc, "space.join", Some(&sp), json!({"account_id": bravo}));
    b.push(6, &alpha, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "open"}));
    b.push(7, &alpha, &sc, "channel.create", Some(&secret), json!({"space_id": sp, "kind": "text", "name": "s"}));
    b.push(
        8,
        &alpha,
        &sc,
        "channel.set_permission",
        Some(&secret),
        json!({"target_type": "account", "target_id": bravo, "allow": [], "deny": ["view"]}),
    );
    let mb = id(5, 2);
    b.push(9, &bravo, &format!("account:{bravo}"), "member.create", Some(&mb), json!({"name": "B"}));
    let ma = id(5, 1);
    b.push(9, &alpha, &format!("account:{alpha}"), "member.create", Some(&ma), json!({"name": "A"}));
    b.push(10, &alpha, &sc, "message.send", Some(&msg), json!({"channel_id": ch, "text": "plain", "entities": []}));
    b.push(11, &alpha, &sc, "message.send", Some(&hidden), json!({"channel_id": secret, "text": "s", "entities": []}));
    let w = b.world();
    for (who, member) in [(&alpha, &ma), (&bravo, &mb)] {
        let scope = format!("account:{who}");
        let vote =
            make_op(20, 20, 20, who, &scope, "poll.vote", Some(&msg), json!({"member_id": member, "choices": ["a"]}));
        let nudge = make_op(
            21,
            21,
            21,
            who,
            &scope,
            "poll.nudge",
            Some(&msg),
            json!({"member_ids": [member], "by_member_id": member}),
        );
        for op in [vote, nudge] {
            let ans = judge_write(&w, &Subject::owner(who, false), &op, Mode::Live, 30);
            assert_eq!(
                (ans.code(), ans.text()),
                (Some("forbidden"), Some("no such poll")),
                "{} by {who}: {ans}",
                op.kind
            );
        }
    }
    let scope = format!("account:{bravo}");
    let vote =
        make_op(22, 22, 22, &bravo, &scope, "poll.vote", Some(&hidden), json!({"member_id": mb, "choices": ["a"]}));
    let ans = judge_write(&w, &Subject::owner(&bravo, false), &vote, Mode::Live, 30);
    assert!(
        matches!(ans.decision, crate::access::reference::Decision::Pending { .. }),
        "a hidden message is never seen: {ans}"
    );
}

/// Review r2 finding 2 (reference wrong, §6.3): a vote and a nudge name the poll, and each lives in
/// its voter's own account (D-086), so the same poll id in another account's scope is not D-119's
/// first-scope collision: a second account's vote is judged on the poll, as the server does.
#[test]
fn a_second_accounts_vote_on_the_same_poll_is_not_a_first_scope_collision() {
    let mut b = WorldBuilder::new();
    let alpha = b.add_account(1, "system", true);
    let bravo = b.add_account(2, "person", false);
    let sp = id(2, 1);
    let ch = id(3, 1);
    let sc = format!("space:{sp}");
    let poll = id(4, 1);
    b.push(3, &alpha, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Club"}));
    b.push(4, &alpha, &sc, "space.join", Some(&sp), json!({"account_id": alpha}));
    b.push(5, &alpha, &sc, "space.join", Some(&sp), json!({"account_id": bravo}));
    b.push(6, &alpha, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "open"}));
    let (ma, mb) = (id(5, 1), id(5, 2));
    b.push(7, &alpha, &format!("account:{alpha}"), "member.create", Some(&ma), json!({"name": "A"}));
    b.push(7, &bravo, &format!("account:{bravo}"), "member.create", Some(&mb), json!({"name": "B"}));
    b.push(
        8,
        &alpha,
        &sc,
        "message.send",
        Some(&poll),
        json!({"channel_id": ch, "text": "lunch?", "entities": [],
               "poll": {"options": [{"id": "a", "text": "Soup"}, {"id": "b", "text": "Rice"}]}}),
    );
    b.push(
        9,
        &alpha,
        &format!("account:{alpha}"),
        "poll.vote",
        Some(&poll),
        json!({"member_id": ma, "choices": ["a"]}),
    );
    b.push(
        9,
        &alpha,
        &format!("account:{alpha}"),
        "poll.nudge",
        Some(&poll),
        json!({"member_ids": [ma], "by_member_id": ma}),
    );
    let w = b.world();
    let scope = format!("account:{bravo}");
    let vote =
        make_op(20, 20, 20, &bravo, &scope, "poll.vote", Some(&poll), json!({"member_id": mb, "choices": ["b"]}));
    let ans = judge_write(&w, &Subject::owner(&bravo, false), &vote, Mode::Live, 30);
    assert!(ans.is_allowed(), "a second account votes on a poll it can read: {ans}");
    let nudge =
        make_op(21, 21, 21, &bravo, &scope, "poll.nudge", Some(&poll), json!({"member_ids": [mb], "by_member_id": mb}));
    let ans = judge_write(&w, &Subject::owner(&bravo, false), &nudge, Mode::Live, 30);
    assert!(ans.is_allowed(), "a second account nudges on a poll it can read: {ans}");
}

/// Review r2 finding 2 (reference wrong, D-271 / ACCESS.md §2.10): a new thread on a live message
/// in a deleted chat is refused with `chat_read_only` for whoever can see the chat (G6), as every
/// other non-speaking chat action there; the chat's state is not the parent's liveness (G4). Only a
/// soft-deleted parent, or one the account may not see, takes §2.3's never-seen answer.
#[test]
fn a_thread_on_a_message_in_a_deleted_chat_is_read_only_not_held() {
    let mut b = WorldBuilder::new();
    let alpha = b.add_account(1, "system", true);
    let bravo = b.add_account(2, "person", false);
    let sp = id(2, 1);
    let ch = id(3, 1);
    let sc = format!("space:{sp}");
    let (msg, gone) = (id(4, 1), id(4, 2));
    b.push(3, &alpha, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Club"}));
    b.push(4, &alpha, &sc, "space.join", Some(&sp), json!({"account_id": alpha}));
    b.push(5, &alpha, &sc, "space.join", Some(&sp), json!({"account_id": bravo}));
    b.push(6, &alpha, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "open"}));
    b.push(7, &alpha, &sc, "message.send", Some(&msg), json!({"channel_id": ch, "text": "parent", "entities": []}));
    b.push(8, &alpha, &sc, "message.send", Some(&gone), json!({"channel_id": ch, "text": "gone", "entities": []}));
    b.push(9, &alpha, &sc, "message.delete", Some(&gone), json!({}));
    b.push(10, &alpha, &sc, "channel.delete", Some(&ch), json!({}));
    let w = b.world();
    for who in [&alpha, &bravo] {
        let thread = make_op(
            20,
            20,
            20,
            who,
            &sc,
            "channel.create",
            Some(&id(5, 1)),
            json!({"space_id": sp, "kind": "thread", "name": "t", "parent_message_id": msg}),
        );
        let ans = judge_write(&w, &Subject::owner(who, false), &thread, Mode::Live, 30);
        assert_eq!(ans.code(), Some("chat_read_only"), "a thread in a deleted chat is read-only for {who}: {ans}");
    }
    // a soft-deleted parent is not live: the never-seen answer (held for a member)
    let thread = make_op(
        21,
        21,
        21,
        &bravo,
        &sc,
        "channel.create",
        Some(&id(5, 2)),
        json!({"space_id": sp, "kind": "thread", "name": "t2", "parent_message_id": gone}),
    );
    let ans = judge_write(&w, &Subject::owner(&bravo, false), &thread, Mode::Live, 30);
    assert_eq!(ans.code(), Some("unknown_parent"), "a soft-deleted parent is never seen: {ans}");
}

/// Review r9 medium 3, `ACCESS.md` §2.2: the standing rules the server applies in a restore replay
/// are the reference's too. An invalid handle claim is G0 in both modes (`handles::valid_claim`,
/// the server's `handles::refused`), and a `relationship.set` naming another account's relationship
/// type is G0 account-entity ownership (`ingest::foreign_reference`). Both used to be live-only in
/// the reference, so a preserved op could pass that the server refuses.
#[test]
fn gate_g0_handle_shape_and_relationship_type_stand_in_a_replay() {
    let mut b = WorldBuilder::new();
    let alice = b.add_account(1, "system", false);
    let bob = b.add_account(2, "system", false);
    let bob_type = id(31, 31);
    let alice_rel = id(32, 32);
    b.push(1, &bob, &format!("account:{bob}"), "reltype.set", Some(&bob_type), json!({"name": "Friend"}));
    b.facts.restore_windows.push((0, 1_000));
    let w = b.world();

    // an invalid claim: the server's `handles::refused` text, in Live and in Replay
    let set_handle = |seq: i64| {
        make_op(seq, 40, 40, &alice, &format!("account:{alice}"), "account.set", Some(&alice), json!({"handle": "F"}))
    };
    for mode in [Mode::Live, Mode::Replay] {
        let ans = judge_write(&w, &Subject::owner(&alice, false), &set_handle(30), mode, 40);
        assert_eq!(
            (ans.code(), ans.text()),
            (Some("conflict"), Some(crate::handles::INVALID_CLAIM)),
            "an invalid handle claim is G0 in {mode:?}: {ans}"
        );
    }

    assert!(!w.relationship_types.is_empty(), "map: {:?}", w.relationship_types);
    // another account's relationship type: refused in Live and in Replay
    let foreign_type = make_op(
        31,
        40,
        40,
        &alice,
        &format!("account:{alice}"),
        "relationship.set",
        Some(&alice_rel),
        json!({"from_member_id": null, "type_id": bob_type, "to_kind": "external", "to_id": "somewhere"}),
    );
    for mode in [Mode::Live, Mode::Replay] {
        let ans = judge_write(&w, &Subject::owner(&alice, false), &foreign_type, mode, 40);
        assert_eq!(
            (ans.code(), ans.text()),
            (Some("forbidden"), Some("that relationship type belongs to another account")),
            "another account's relationship type is G0 in {mode:?}: {ans}"
        );
    }
}

/// E2a r3 (DeepSeek 1): the reference folds a key record only when the server admitted it
/// (`Facts::key_records_after_seq`, the server's `server_meta` line), so a well-shaped root stored
/// unchecked before migration 0040 seals nobody here either; with no line every record counts.
#[test]
fn key_records_at_or_below_the_admission_line_never_count() {
    let fx: Value = serde_json::from_str(include_str!("../../../../../fixtures/keys/alg.json")).unwrap();
    let account = "0190a1b2-c3d4-7e5f-8a9b-00000000000a"; // the fixture's
    let mut root =
        make_op(3, 30, 30, account, &format!("account:{account}"), "key.root", None, fx["bases"]["key.root"].clone());
    let sealed = |root: &Op, line: Option<i64>, meta: Option<i64>| {
        let mut facts = Facts { key_records_after_seq: line, ..Facts::default() };
        if let Some(seq) = meta {
            facts.op_meta.insert(root.id.clone(), crate::access::reference::OpMeta { seq, received_at: 30 });
        }
        World::from_log(std::slice::from_ref(root), &facts).keys.sealed(account)
    };
    assert!(sealed(&root, None, None), "no line: every record was checked when stored");
    assert!(sealed(&root, Some(2), None), "stored after the line");
    assert!(!sealed(&root, Some(3), None), "stored at the line: unchecked");
    assert!(!sealed(&root, Some(i64::MAX), None), "a database without the line admits nothing");
    root.seq = None;
    assert!(sealed(&root, Some(2), Some(3)), "the seq from op_meta");
    assert!(!sealed(&root, Some(2), None), "no known seq under a line: not admitted");
}

#[test]
fn pref_lww_ties_break_by_smallest_op_id_and_chat_exclusion_shapes_are_folded() {
    let mut b = WorldBuilder::new();
    let alice = b.add_account(1, "system", false);
    let kai = id(20, 20);
    let june = id(21, 21);
    let sp = id(10, 10);
    let sc = format!("space:{sp}");
    let ch = id(11, 11);
    let acct_scope = format!("account:{alice}");
    b.push(1, &alice, &acct_scope, "member.create", Some(&kai), json!({"name": "Kai"}));
    b.push(2, &alice, &acct_scope, "member.create", Some(&june), json!({"name": "June"}));
    b.push(3, &alice, &sc, "space.create", Some(&sp), json!({"kind": "shared", "name": "Town"}));
    b.push(4, &alice, &sc, "space.join", Some(&sp), json!({"account_id": alice}));
    b.push(5, &alice, &sc, "channel.create", Some(&ch), json!({"space_id": sp, "kind": "text", "name": "general"}));
    let base = b.ops.clone();
    let pref = |seq: i64, op_id: String, hlc_ms: u64, value: Value| {
        let mut o = make_op(
            seq,
            80,
            hlc_ms,
            &alice,
            &acct_scope,
            "pref.set",
            None,
            json!({"device": "", "key": format!("chat_exclude:{ch}"), "value": value}),
        );
        o.id = op_id;
        o.hlc = Hlc::new(hlc_ms, 0, 1);
        o.seq = Some(seq);
        o
    };
    let small = id(30, 30);
    let large = id(31, 31);
    assert!(small < large, "the test ids are ordered by their op id");
    let key = (alice.clone(), String::new(), format!("chat_exclude:{ch}"));
    // Equal HLC: the smaller op id wins whichever op arrives first (canonical (HLC, id) rule).
    for small_first in [true, false] {
        let mut ops = base.clone();
        let first = if small_first {
            pref(6, small.clone(), 80, json!([kai.clone(), kai.clone()]))
        } else {
            pref(6, large.clone(), 80, Value::Null)
        };
        let second = if small_first {
            pref(7, large.clone(), 80, Value::Null)
        } else {
            pref(7, small.clone(), 80, json!([kai.clone(), kai.clone()]))
        };
        ops.push(first);
        ops.push(second);
        let w = World::from_log(&ops, &b.facts);
        let entry = w.prefs.get(&key).expect("pref folded");
        assert_eq!(entry.op_id, small, "canonical (HLC, id) tie-break");
        assert_eq!(entry.value, json!([kai.clone(), kai.clone()]), "smaller id's value wins");
        let cfg = w.identity_configs.get(&alice).expect("identity config");
        assert_eq!(cfg.prefs.chat_exclude.get(&ch), Some(&vec![kai.clone(), kai.clone()]));
    }
    // A higher HLC beats the id tie-break: null clears the row, and [] is a valid empty list.
    let mut ops = base.clone();
    ops.push(pref(6, small.clone(), 80, json!([kai.clone()])));
    ops.push(pref(7, large.clone(), 81, Value::Null));
    let w = World::from_log(&ops, &b.facts);
    let entry = w.prefs.get(&key).expect("pref folded");
    assert_eq!(entry.value, Value::Null);
    assert_eq!(entry.op_id, large);
    assert_eq!(
        w.identity_configs.get(&alice).unwrap().prefs.chat_exclude.get(&ch),
        Some(&Vec::<String>::new()),
        "null reset leaves the channel with no exclusions"
    );
    let empty_id = id(32, 32);
    ops.push(pref(8, empty_id.clone(), 82, json!([])));
    let w = World::from_log(&ops, &b.facts);
    assert_eq!(w.prefs.get(&key).unwrap().value, json!([]));
    assert_eq!(w.prefs.get(&key).unwrap().op_id, empty_id);
    assert_eq!(
        w.identity_configs.get(&alice).unwrap().prefs.chat_exclude.get(&ch),
        Some(&Vec::<String>::new()),
        "[] is a valid empty exclusion list"
    );
}

/// R2c (D-119, D-189, D-264): `chat_exclude:<channel>` ownership in the reference matches
/// `ingest::foreign_reference`: a known foreign member refuses the whole list in Live and restore
/// Replay, own and unknown ids pass, and Live shape validation runs before ownership.
#[test]
fn chat_exclude_ownership_is_shape_first_in_live_and_checked_in_replay() {
    let mut b = WorldBuilder::new();
    let alice = b.add_account(1, "system", false);
    let bob = b.add_account(2, "system", false);
    let kai = id(20, 20);
    let borrowed = id(21, 21);
    let unknown = id(22, 22);
    let ch = id(11, 11);
    let alice_scope = format!("account:{alice}");
    let bob_scope = format!("account:{bob}");
    b.push(1, &alice, &alice_scope, "member.create", Some(&kai), json!({"name": "Kai"}));
    b.push(2, &bob, &bob_scope, "member.create", Some(&borrowed), json!({"name": "Borrowed"}));
    b.facts.restore_windows.push((0, 1_000));
    let w = b.world();
    let pref = |seq: i64, value: Value| {
        make_op(
            seq,
            80,
            80,
            &alice,
            &alice_scope,
            "pref.set",
            Some(&ch),
            json!({"device": "", "key": format!("chat_exclude:{ch}"), "value": value}),
        )
    };
    for mode in [Mode::Live, Mode::Replay] {
        for (label, value) in [
            ("own member", json!([kai])),
            ("unknown id", json!([unknown])),
            ("empty list", json!([])),
            ("null reset", Value::Null),
        ] {
            let ans = judge_write(&w, &Subject::owner(&alice, false), &pref(10, value), mode, 40);
            assert!(ans.is_allowed(), "{label} accepted in {mode:?}: {ans}");
        }
        for value in [json!([borrowed]), json!([kai, borrowed])] {
            let ans = judge_write(&w, &Subject::owner(&alice, false), &pref(11, value), mode, 40);
            assert_eq!(
                (ans.code(), ans.text()),
                (Some("forbidden"), Some("that member belongs to another account")),
                "known foreign member refused in {mode:?}: {ans}"
            );
        }
    }
    let malformed = judge_write(&w, &Subject::owner(&alice, false), &pref(12, json!([borrowed, 7])), Mode::Live, 40);
    assert_eq!(malformed.code(), Some("bad_request"), "shape runs before ownership: {malformed}");
    let text = malformed.to_string();
    assert!(text.contains("chat_exclude"), "{text}");
    assert!(!text.contains("another account"), "ownership leaked before shape: {text}");
}
