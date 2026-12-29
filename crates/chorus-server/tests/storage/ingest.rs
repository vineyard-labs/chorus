//! Op ingestion semantics (must match `chorus_core::sync::MemServer`, which the simulator checks).

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::time::{ClockSample, TimeSource};
use chorus_server::{auth, db, ingest, oplog};
use rusqlite::Connection;
use serde_json::{Value, json};

const NOW: i64 = 1_790_000_000_000;

fn setup() -> (Connection, String, String) {
    let mut c = db::open_memory().unwrap();
    db::migrate(&mut c).unwrap();
    let a = new_id(1, [1; 10]);
    let b = new_id(1, [2; 10]);
    for (id, admin) in [(&a, true), (&b, false)] {
        c.execute(
            "INSERT INTO account(id, kind, created_at, is_admin) VALUES (?1, 'system', 0, ?2)",
            rusqlite::params![id, admin],
        )
        .unwrap();
        chorus_server::access::scope::grant(&c, id, &format!("account:{id}")).unwrap();
    }
    (c, a, b)
}

fn session(account: &str, offset_ms: i64) -> ingest::Session {
    ingest::Session {
        caps: Vec::new(),
        account_id: account.into(),
        device_id: "dev".into(),
        sample: ClockSample { server_time: NOW, mono: None, boot_id: None, offset_ms },
    }
}

fn op(n: u8, kind: &str, scope: &str, payload: Value, device_at: i64) -> Op {
    Op {
        id: new_id(NOW as u64, [n; 10]),
        kind: kind.into(),
        v: 1,
        scope: scope.into(),
        entity_id: Some(new_id(NOW as u64, [n.wrapping_add(100); 10])),
        hlc: Hlc::new(device_at as u64, 0, 1),
        device_at,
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

#[test]
fn accepts_stamps_and_is_idempotent() {
    let (c, a, _) = setup();
    let s = session(&a, 10_000); // device clock 10 s behind
    let o = op(1, "member.create", &format!("account:{a}"), json!({"name": "Kai"}), NOW - 60_000);
    let (r1, new) = ingest::accept(&c, &s, o.clone(), NOW, false).unwrap();
    assert!(new.is_some());
    assert_eq!(r1.seq, Some(1));
    assert_eq!(r1.occurred_at, Some(NOW - 50_000), "offset applied");
    assert_eq!(r1.account_id.as_deref(), Some(a.as_str()));
    let (r2, again) = ingest::accept(&c, &s, o, NOW + 5, false).unwrap();
    assert!(again.is_none());
    assert_eq!(r2, r1, "duplicate returns the stored stamp");
    assert_eq!(oplog::count(&c).unwrap(), 1);
}

#[test]
fn person_self_cannot_be_archived_or_deleted_but_can_edit_and_write() {
    let (c, person, system) = setup();
    c.execute("UPDATE account SET kind='person' WHERE id=?1", [&person]).unwrap();
    let scope = format!("account:{person}");
    let create = op(71, "member.create", &scope, json!({"name":"Kai","is_self":true}), NOW);
    let id = create.entity_id.clone().unwrap();
    // Offline lifecycle ops can arrive before the self's creation.
    for (n, kind) in [(72, "member.archive"), (73, "member.delete")] {
        let mut attempt = op(n, kind, &scope, json!({}), NOW + 1);
        attempt.entity_id = Some(id.clone());
        let (ack, accepted) = ingest::accept(&c, &session(&person, 0), attempt, NOW + 1, false).unwrap();
        assert!(accepted.is_none());
        assert_eq!(ack.error.unwrap().code, "forbidden");
    }
    assert!(ingest::accept(&c, &session(&person, 0), create, NOW, false).unwrap().0.error.is_none());
    for (n, kind) in [(74, "member.archive"), (75, "member.delete")] {
        let mut attempt = op(n, kind, &scope, json!({}), NOW + 2);
        attempt.entity_id = Some(id.clone());
        assert_eq!(
            ingest::accept(&c, &session(&person, 0), attempt, NOW + 2, false).unwrap().0.error.unwrap().code,
            "forbidden"
        );
    }
    ingest::server_op(
        &c,
        &person,
        "member.set",
        &scope,
        Some(&id),
        json!({"name":"Still Kai","color":"#aabbcc"}),
        NOW + 3,
    )
    .unwrap();
    ingest::server_op(
        &c,
        &person,
        "post.create",
        &scope,
        Some(&new_id(2, [2; 10])),
        json!({"kind":"note","authors":[id],"text":"still writing","entities":[]}),
        NOW + 4,
    )
    .unwrap();
    let active: bool = c
        .query_row(
            "SELECT is_self AND archived_at IS NULL AND deleted_at IS NULL FROM member WHERE id=?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(active);
    // Systems keep normal member lifecycle controls.
    let scope = format!("account:{system}");
    let create = op(76, "member.create", &scope, json!({"name":"Rin"}), NOW);
    let id = create.entity_id.clone().unwrap();
    assert!(ingest::accept(&c, &session(&system, 0), create, NOW, false).unwrap().0.error.is_none());
    for (n, kind) in [(77, "member.archive"), (78, "member.delete")] {
        let mut attempt = op(n, kind, &scope, json!({}), NOW + 5);
        attempt.entity_id = Some(id.clone());
        assert!(ingest::accept(&c, &session(&system, 0), attempt, NOW + 5, false).unwrap().0.error.is_none());
    }
}

#[test]
fn rejects_invalid_and_forbidden() {
    let (c, a, b) = setup();
    let s = session(&a, 0);
    let bad = op(2, "member.set", &format!("account:{a}"), json!({"account_id": "evil"}), NOW);
    let (r, _) = ingest::accept(&c, &s, bad, NOW, false).unwrap();
    assert_eq!(r.error.unwrap().code, "bad_request");
    let foreign = op(3, "member.create", &format!("account:{b}"), json!({"name": "x"}), NOW);
    let (r, _) = ingest::accept(&c, &s, foreign, NOW, false).unwrap();
    assert_eq!(r.error.unwrap().code, "forbidden");
    assert_eq!(oplog::count(&c).unwrap(), 0);
}

/// D-119 + I-S2: an earlier foreign-scope `member.set` stored before the local `member.create`
/// arrives still owns the entity; the create is refused in the existing not-found/foreign wording
/// and nothing is stored.
#[test]
fn foreign_member_set_before_local_create_is_refused() {
    let (c, a, b) = setup();
    let entity = new_id(NOW as u64, [180; 10]);
    let foreign_id = new_id(NOW as u64, [181; 10]);
    c.execute(
        "INSERT INTO op(id, scope, kind, entity_id, payload, hlc, account_id, device_id,
                        occurred_at, device_at, tz_offset_min, received_at, status)
         VALUES (?1, ?2, 'member.set', ?3, '{}', '01a0c27d1e3f-0001-00000000', ?4, 'dev',
                 ?5, ?5, 0, ?5, 'applied')",
        rusqlite::params![foreign_id, format!("account:{b}"), &entity, &b, NOW],
    )
    .unwrap();
    let mut create = op(182, "member.create", &format!("account:{a}"), json!({"name": "Kai"}), NOW);
    create.entity_id = Some(entity);
    let (ack, accepted) = ingest::accept(&c, &session(&a, 0), create, NOW, false).unwrap();
    assert!(accepted.is_none());
    let err = ack.error.expect("the earlier foreign member.set owns the entity");
    assert_eq!(
        (err.code.as_str(), err.message.as_str(), err.retry),
        ("forbidden", "that member belongs to another account", false)
    );
    assert_eq!(oplog::count(&c).unwrap(), 1, "it left the seeded foreign op and stored nothing else");
}

#[test]
fn duplicate_live_emoji_names_are_rejected_without_losing_ops() {
    let (c, admin, other) = setup();
    let first = op(31, "emoji.create", "server", json!({"name":"ka_wave","blob_hash":"a".repeat(64)}), NOW);
    let first_id = first.entity_id.clone().unwrap();
    assert!(ingest::accept(&c, &session(&admin, 0), first, NOW, false).unwrap().0.error.is_none());
    let second = op(32, "emoji.create", "server", json!({"name":"ka_wave","blob_hash":"b".repeat(64)}), NOW + 1);
    let (rejected, _) = ingest::accept(&c, &session(&admin, 0), second.clone(), NOW + 1, false).unwrap();
    assert_eq!(rejected.error.unwrap().code, "conflict");
    assert_eq!(oplog::count(&c).unwrap(), 1);
    let mut retired = op(33, "emoji.delete", "server", json!({}), NOW + 2);
    retired.entity_id = Some(first_id.clone());
    assert!(ingest::accept(&c, &session(&admin, 0), retired, NOW + 2, false).unwrap().0.error.is_none());
    assert!(ingest::accept(&c, &session(&admin, 0), second, NOW + 3, false).unwrap().0.error.is_none());
    let mut restore = op(34, "emoji.restore", "server", json!({}), NOW + 4);
    restore.entity_id = Some(first_id);
    let (rejected, _) = ingest::accept(&c, &session(&admin, 0), restore, NOW + 4, false).unwrap();
    assert_eq!(rejected.error.unwrap().code, "conflict");
    let nonadmin = op(35, "emoji.create", "server", json!({"name":"other","blob_hash":"c".repeat(64)}), NOW + 5);
    let (rejected, _) = ingest::accept(&c, &session(&other, 0), nonadmin, NOW + 5, false).unwrap();
    assert_eq!(rejected.error.unwrap().code, "forbidden");
    assert_eq!(oplog::count(&c).unwrap(), 3);
}

#[test]
fn trash_restore_is_limited_to_creator_or_deleter() {
    let (c, a, b) = setup();
    let third = new_id(1, [3; 10]);
    c.execute("INSERT INTO account(id, kind, created_at) VALUES (?1, 'system', 0)", [&third]).unwrap();
    let space = new_id(1, [9; 10]);
    let shared = format!("space:{space}");
    c.execute("INSERT INTO space(id, kind, owner_account_id, created_at) VALUES (?1, 'shared', ?2, 0)", [&space, &b])
        .unwrap();
    c.execute("INSERT INTO channel(id, space_id, kind, root_channel_id, depth, created_at) VALUES ('c', ?1, 'text', 'c', 0, 0)", [
        &space,
    ])
    .unwrap();
    for account in [&a, &b, &third] {
        chorus_server::access::scope::grant(&c, account, &shared).unwrap();
        c.execute(
            "INSERT INTO space_member(space_id, account_id, role, joined_hlc) VALUES (?1, ?2, 'member', '1:0:1')",
            [&space, account],
        )
        .unwrap();
    }
    let created =
        op(20, "message.send", &shared, json!({"channel_id":"c","authors":[],"text":"hi","entities":[]}), NOW);
    let message_id = created.entity_id.clone().unwrap();
    assert!(ingest::accept(&c, &session(&a, 0), created, NOW, false).unwrap().0.error.is_none());
    let mut deleted = op(21, "message.delete", &shared, json!({}), NOW + 1);
    deleted.entity_id = Some(message_id.clone());
    assert!(ingest::accept(&c, &session(&b, 0), deleted, NOW + 1, false).unwrap().0.error.is_none());

    let restore = |n, account: &str| {
        let mut request = op(n, "message.restore", &shared, json!({}), NOW + i64::from(n));
        request.entity_id = Some(message_id.clone());
        ingest::accept(&c, &session(account, 0), request, NOW + i64::from(n), false).unwrap().0
    };
    assert_eq!(restore(22, &third).error.unwrap().code, "forbidden");
    assert!(restore(23, &b).error.is_none());
    assert!(restore(24, &a).error.is_none());
}

#[test]
fn server_scope_is_admin_only() {
    let (c, a, b) = setup();
    let emoji = |n| op(n, "emoji.create", "server", json!({"name": "kai_wave", "blob_hash": "x"}), NOW);
    let (r, _) = ingest::accept(&c, &session(&b, 0), emoji(4), NOW, false).unwrap();
    assert_eq!(r.error.unwrap().code, "forbidden");
    let (r, _) = ingest::accept(&c, &session(&a, 0), emoji(5), NOW, false).unwrap();
    assert!(r.error.is_none());
}

#[test]
fn restore_flag_cannot_bypass_new_write_validation_outside_the_window() {
    let (c, a, _) = setup();
    let shared = format!("space:{}", new_id(1, [9; 10]));
    chorus_server::access::scope::grant(&c, &a, &shared).unwrap();
    let mut old = op(
        81,
        "message.send",
        &shared,
        json!({"channel_id":"c","text":"hi","entities":[{"type":"bold","offset":0,"length":9}]}),
        NOW - 1000,
    );
    old.account_id = Some(a.clone());
    old.device_id = Some("old-phone".into());
    old.occurred_at = Some(NOW - 1000);
    old.received_at = Some(NOW - 999);
    assert!(chorus_core::op::validate(&old).is_ok());
    assert!(chorus_core::op::validate_new(&old).is_err());
    for expired in [false, true] {
        if expired {
            chorus_server::reconcile::start(&c, NOW - chorus_server::reconcile::WINDOW_MS - 1).unwrap();
        }
        let (ack, accepted) = ingest::accept(&c, &session(&a, 0), old.clone(), NOW, true).unwrap();
        let error = ack.error.unwrap();
        assert_eq!(error.code, "bad_request");
        assert!(!error.retry);
        assert!(accepted.is_none());
        assert!(oplog::by_id(&c, &old.id).unwrap().is_none());
    }
    // A real restore opens the window before devices reconcile old, already-confirmed history.
    chorus_server::reconcile::start(&c, NOW).unwrap();
    let (ack, accepted) = ingest::accept(&c, &session(&a, 0), old.clone(), NOW, true).unwrap();
    assert!(ack.error.is_none(), "{:?}", ack.error);
    assert!(accepted.is_some());
    assert_eq!(ack.device_id.as_deref(), Some("old-phone"));
    chorus_server::reconcile::close(&c).unwrap();
    // Known historical ids still return their stored stamp after closure, without a new write.
    assert_eq!(ingest::accept(&c, &session(&a, 0), old, NOW, true).unwrap().0, ack);
}

#[test]
fn restore_window_preserves_stamps_only_while_open() {
    let (c, a, b) = setup();
    chorus_server::access::scope::grant(&c, &a, "space:shared").ok();
    let shared = format!("space:{}", new_id(1, [9; 10]));
    for acct in [&a, &b] {
        chorus_server::access::scope::grant(&c, acct, &shared).unwrap();
    }
    // an op B wrote in an earlier epoch, re-pushed by A's device
    let mut o = op(
        6,
        "message.send",
        &shared,
        json!({"channel_id": "c", "authors": [], "text": "hi", "entities": []}),
        NOW - 1000,
    );
    o.account_id = Some(b.clone());
    o.device_id = Some("b-phone".into());
    o.occurred_at = Some(NOW - 999);
    o.received_at = Some(NOW - 998);
    // window closed: treated as a fresh op from the pusher
    let (r, _) = ingest::accept(&c, &session(&a, 0), o.clone(), NOW, true).unwrap();
    assert_eq!(r.account_id.as_deref(), Some(a.as_str()));
    // window open: authorship and times kept
    db::set_meta(&c, "restore_open", "1").unwrap();
    let mut o2 = o.clone();
    o2.id = new_id(NOW as u64, [7; 10]);
    let (r, _) = ingest::accept(&c, &session(&a, 0), o2, NOW, true).unwrap();
    assert_eq!(r.account_id.as_deref(), Some(b.as_str()));
    assert_eq!(r.occurred_at, Some(NOW - 999));
    let restored: bool = c.query_row("SELECT restored FROM op WHERE seq = ?1", [r.seq.unwrap()], |x| x.get(0)).unwrap();
    assert!(restored);
    // a window left open closes by itself (reconcile::WINDOW_MS): the pusher is the author again
    let mut o3 = o.clone();
    o3.id = new_id(NOW as u64, [8; 10]);
    let later = NOW + chorus_server::reconcile::WINDOW_MS + 1;
    let (r, _) = ingest::accept(&c, &session(&a, 0), o3, later, true).unwrap();
    assert_eq!(r.account_id.as_deref(), Some(a.as_str()));
}

/// D-553: the marker of a change deleted for good belongs to an account's own ledger ops. Pushed for
/// anything else, in the restore window too, it is refused: nothing was ever stored that way, so nothing
/// is lost, and a member of a space can't put one under somebody's message (step 6 review M1).
#[test]
fn a_held_erase_marker_is_refused_where_no_erase_reaches() {
    let (c, a, b) = setup();
    let shared = format!("space:{}", new_id(1, [9; 10]));
    for acct in [&a, &b] {
        chorus_server::access::scope::grant(&c, acct, &shared).unwrap();
    }
    let own = format!("account:{a}");
    let marked = chorus_core::op::held_erased_payload();
    let restored = |n: u8, kind: &str, v: u32, scope: &str, author: &str, payload: &Value| Op {
        v,
        account_id: Some(author.into()),
        device_id: Some("old-phone".into()),
        occurred_at: Some(NOW - 999),
        received_at: Some(NOW - 998),
        ..op(n, kind, scope, payload.clone(), NOW - 1000)
    };
    let push = |o: &Op| ingest::accept(&c, &session(&a, 0), o.clone(), NOW, true).unwrap().0;
    // the window closed: no device writes a tombstone at all
    let mine = restored(20, "front.switch", 1, &own, &a, &marked);
    assert_eq!(push(&mine).error.unwrap().code, "bad_request");
    chorus_server::reconcile::start(&c, NOW).unwrap();
    for (n, kind, v, scope, author) in [
        (21, "message.send", 1, shared.as_str(), b.as_str()),
        (22, "message.send", 1, &shared, &a),
        (23, "front.switch", 1, &shared, &a),
        (24, "member.set", 1, &own, &a),
        // a kind whose malformed later versions are kept opaque
        (25, "reltype.set", 2, &own, &a),
        (26, "pref.set", 1, &own, &a),
    ] {
        let o = restored(n, kind, v, scope, author, &marked);
        let error = push(&o).error.unwrap_or_else(|| panic!("{kind} in {scope}: stored"));
        assert_eq!((error.code.as_str(), error.retry), ("bad_request", false), "{kind} in {scope}");
        assert!(oplog::by_id(&c, &o.id).unwrap().is_none(), "{kind} in {scope}");
    }
    // the real op goes in after it, under the same id
    let text = json!({"channel_id": "c", "authors": [], "text": "hi", "entities": []});
    assert!(push(&restored(21, "message.send", 1, &shared, &b, &text)).error.is_none());
    // an operator's tombstone comes back as a copy; the marker doesn't on an own ledger op either: only an
    // admitted erase writes it (I2a2c step 7), until step 9 asks the server's own record about it
    assert!(push(&restored(27, "message.send", 1, &shared, &b, &json!({"purged": true}))).error.is_none());
    let error = push(&mine).error.expect("refused");
    assert_eq!((error.code.as_str(), error.retry), ("forbidden", false));
    assert!(oplog::by_id(&c, &mine.id).unwrap().is_none());
}

#[test]
fn enrolment_ops_are_readable_through_the_log() {
    let mut c = db::open_memory().unwrap();
    db::migrate(&mut c).unwrap();
    let code = auth::create_invite(&c, auth::InviteKind::System, None, "t", auth::INVITE_TTL_MS, 1, NOW).unwrap();
    use base64::Engine as _;
    use p256::pkcs8::EncodePublicKey;
    let sk = p256::ecdsa::SigningKey::from_slice(&[5; 32]).unwrap();
    let pk =
        base64::engine::general_purpose::STANDARD.encode(sk.verifying_key().to_public_key_der().unwrap().as_bytes());
    let e = auth::redeem(
        &mut c,
        &code,
        &auth::DeviceIn { name: "p".into(), platform: "android".into(), public_key: pk },
        Some(&auth::AccountIn { display_name: None, handle: None, kind: None }),
        NOW,
        1000,
    )
    .unwrap();
    let scopes = chorus_server::access::scope::scopes_of(&c, &e.account_id).unwrap();
    let space = scopes.iter().find(|s| s.starts_with("space:")).unwrap();
    // space, join, general, and Handover and Notes (D-132)
    assert_eq!(oplog::scope_after(&c, space, 0, 100).unwrap().len(), 5);
    assert_eq!(oplog::digest(&c, space).unwrap().count, 5);
}

/// An op in one space can't reach into another space the author is also in: not a message into
/// its channel, a channel created in it, a reaction or a pin on its messages, or a thread under
/// one of them — not even from the first space's owner, whom the channel rules let do anything.
#[test]
fn ops_stay_in_their_own_space() {
    let (c, a, b) = setup();
    let (x, y) = (new_id(2, [30; 10]), new_id(2, [31; 10]));
    let (sx, sy) = (format!("space:{x}"), format!("space:{y}"));
    let (cx, cy, my) = (new_id(2, [32; 10]), new_id(2, [33; 10]), new_id(2, [34; 10]));
    // a owns X; b owns Y and lets a in (spaces.rs grants the scope before the ops)
    chorus_server::access::scope::grant(&c, &a, &sx).unwrap();
    chorus_server::access::scope::grant(&c, &b, &sy).unwrap();
    chorus_server::access::scope::grant(&c, &a, &sy).unwrap();
    ingest::server_op(&c, &a, "space.create", &sx, Some(&x), json!({"kind": "shared", "name": "X"}), NOW).unwrap();
    ingest::server_op(&c, &a, "space.join", &sx, Some(&x), json!({"account_id": a}), NOW).unwrap();
    ingest::server_op(&c, &b, "space.create", &sy, Some(&y), json!({"kind": "shared", "name": "Y"}), NOW).unwrap();
    ingest::server_op(&c, &b, "space.join", &sy, Some(&y), json!({"account_id": b}), NOW).unwrap();
    ingest::server_op(&c, &b, "space.join", &sy, Some(&y), json!({"account_id": a}), NOW).unwrap();
    ingest::server_op(&c, &a, "channel.create", &sx, Some(&cx), json!({"space_id": x, "name": "x"}), NOW).unwrap();
    ingest::server_op(&c, &b, "channel.create", &sy, Some(&cy), json!({"space_id": y, "name": "y"}), NOW).unwrap();
    ingest::server_op(
        &c,
        &b,
        "message.send",
        &sy,
        Some(&my),
        json!({"channel_id": cy, "text": "hi", "authors": []}),
        NOW,
    )
    .unwrap();

    let s = session(&a, 0);
    let mut n = 60u8;
    let mut push = |scope: &str, kind: &str, entity: Option<String>, payload: Value| {
        n += 1;
        let mut o = op(n, kind, scope, payload, NOW);
        o.entity_id = entity.or(o.entity_id);
        let (r, _) = ingest::accept(&c, &s, o, NOW, false).unwrap();
        r.error.map(|e| e.message)
    };
    let refused = |r: Option<String>| r.is_some_and(|m| m.contains("in another space"));
    assert!(refused(push(&sx, "message.send", None, json!({"channel_id": cy, "text": "in", "authors": []}))));
    assert!(refused(push(&sx, "channel.create", None, json!({"space_id": y, "name": "planted"}))));
    assert!(refused(push(
        &sx,
        "channel.create",
        None,
        json!({"space_id": x, "name": "t", "kind": "thread", "parent_message_id": my})
    )));
    assert!(refused(push(
        &sx,
        "reaction.add",
        Some(my.clone()),
        json!({"target_type": "message", "target_id": my, "emoji": "👍", "member_id": a})
    )));
    assert!(refused(push(&sx, "message.pin", Some(my.clone()), json!({}))));
    assert!(refused(push(&sx, "channel.set", Some(cy.clone()), json!({"name": "renamed"}))));
    // the same ops in their own spaces are fine
    assert_eq!(push(&sx, "message.send", None, json!({"channel_id": cx, "text": "ok", "authors": []})), None);
    assert_eq!(push(&sy, "message.send", None, json!({"channel_id": cy, "text": "ok", "authors": []})), None);
    assert_eq!(
        push(
            &sy,
            "reaction.add",
            Some(my.clone()),
            json!({"target_type": "message", "target_id": my, "emoji": "👍", "member_id": a})
        ),
        None
    );
}

/// Nobody speaks as another account's member: message authors, segment authors, reactions and
/// the envelope's acting member must be the sender's own (or not known yet: created offline).
#[test]
fn nobody_speaks_as_another_accounts_member() {
    let (c, a, b) = setup();
    let y = new_id(2, [40; 10]);
    let sy = format!("space:{y}");
    let (cy, my) = (new_id(2, [41; 10]), new_id(2, [42; 10]));
    let (ka, kb) = (new_id(2, [43; 10]), new_id(2, [44; 10]));
    chorus_server::access::scope::grant(&c, &b, &sy).unwrap();
    chorus_server::access::scope::grant(&c, &a, &sy).unwrap();
    ingest::server_op(&c, &a, "member.create", &format!("account:{a}"), Some(&ka), json!({"name": "Kai"}), NOW)
        .unwrap();
    ingest::server_op(&c, &b, "member.create", &format!("account:{b}"), Some(&kb), json!({"name": "Bee"}), NOW)
        .unwrap();
    ingest::server_op(&c, &b, "space.create", &sy, Some(&y), json!({"kind": "shared", "name": "Y"}), NOW).unwrap();
    ingest::server_op(&c, &b, "space.join", &sy, Some(&y), json!({"account_id": b}), NOW).unwrap();
    ingest::server_op(&c, &b, "space.join", &sy, Some(&y), json!({"account_id": a}), NOW).unwrap();
    ingest::server_op(&c, &b, "channel.create", &sy, Some(&cy), json!({"space_id": y, "name": "y"}), NOW).unwrap();
    ingest::server_op(
        &c,
        &b,
        "message.send",
        &sy,
        Some(&my),
        json!({"channel_id": cy, "text": "hi", "authors": [kb]}),
        NOW,
    )
    .unwrap();

    let s = session(&a, 0);
    let mut n = 80u8;
    let mut push = |kind: &str, entity: Option<String>, member: Option<&str>, payload: Value| {
        n += 1;
        let mut o = op(n, kind, &sy, payload, NOW);
        o.entity_id = entity.or(o.entity_id);
        o.member_id = member.map(str::to_string);
        let (r, _) = ingest::accept(&c, &s, o, NOW, false).unwrap();
        r.error.map(|e| e.message)
    };
    let refused = |r: Option<String>| r.is_some_and(|m| m.contains("another account"));
    assert!(refused(push("message.send", None, None, json!({"channel_id": cy, "text": "as Bee", "authors": [kb]}))));
    assert!(refused(push(
        "message.send",
        None,
        None,
        json!({"channel_id": cy, "text": "ab", "authors": [ka], "segments": [{"offset": 0, "length": 1, "authors": [ka]}, {"offset": 1, "length": 1, "authors": [kb]}]})
    )));
    assert!(refused(push(
        "reaction.add",
        Some(my.clone()),
        None,
        json!({"target_type": "message", "target_id": my, "emoji": "👍", "member_id": kb})
    )));
    assert!(refused(push("message.send", None, Some(&kb), json!({"channel_id": cy, "text": "x", "authors": [ka]}))));
    // own members, and members the server hasn't seen yet, are fine
    assert_eq!(
        push("message.send", None, Some(&ka), json!({"channel_id": cy, "text": "as Kai", "authors": [ka]})),
        None
    );
    let offline = new_id(2, [45; 10]);
    assert_eq!(push("message.send", None, None, json!({"channel_id": cy, "text": "new", "authors": [offline]})), None);
    assert_eq!(
        push(
            "reaction.add",
            Some(my.clone()),
            None,
            json!({"target_type": "message", "target_id": my, "emoji": "👍", "member_id": ka})
        ),
        None
    );
}

/// D-167 finding 6, the server's half of the contract: an op that names a message, channel or
/// member the server has not seen is refused for good (`forbidden`, no retry). The server cannot
/// tell "not there yet" from "never there" — holding it would leave an op pending forever on a
/// device whose parent is gone (the chaos suite makes that concrete: a held op never drains when
/// the client's clock does not move). So the *client* keeps such an op behind the op that creates
/// what it names: `ClientEngine::pump` does not send an op naming the entity of an in-flight or
/// held op of the same device (`chorus-core/src/sync.rs`, D-167 finding 6), which is what stops a
/// reaction to a message held through a suspension from being refused. A dependent op sent early
/// is still refused, and accepted by the same id once the parent is here. ACCESS.md §2.3 later
/// made the hold-eligible kinds from a present member a bounded hold instead (`unknown_parent`, the
/// device's retry cap ends it): an own edit (D3 r7 Group C), a moderation op (delete, restore,
/// pin; review r2 finding 7) and a reaction (review r2 finding 6).
#[test]
fn a_dependent_op_sent_before_its_parent_is_refused_until_the_parent_arrives() {
    let (c, a, b) = setup();
    let y = new_id(2, [60; 10]);
    let sy = format!("space:{y}");
    let (cy, later_cy) = (new_id(2, [61; 10]), new_id(2, [62; 10]));
    for who in [&a, &b] {
        chorus_server::access::scope::grant(&c, who, &sy).unwrap();
    }
    // b owns the space, a is an ordinary member (its ops go through the permission rules)
    ingest::server_op(&c, &b, "space.create", &sy, Some(&y), json!({"kind": "shared", "name": "Y"}), NOW).unwrap();
    ingest::server_op(&c, &b, "space.join", &sy, Some(&y), json!({"account_id": b}), NOW).unwrap();
    ingest::server_op(&c, &b, "space.join", &sy, Some(&y), json!({"account_id": a}), NOW).unwrap();
    ingest::server_op(&c, &b, "channel.create", &sy, Some(&cy), json!({"space_id": y, "name": "y"}), NOW).unwrap();

    let s = session(&a, 0);
    let unknown_message = new_id(2, [63; 10]);
    // a reaction to and a pin on a message that has not arrived are held for a member (§2.3)
    {
        let mut o = op(
            90,
            "reaction.add",
            &sy,
            json!({"target_type": "message", "target_id": unknown_message, "emoji": "👍", "member_id": a}),
            NOW,
        );
        o.entity_id = Some(unknown_message.clone());
        let (r, new) = ingest::accept(&c, &s, o, NOW, false).unwrap();
        let e = r.error.expect("an early reaction is held");
        assert!(e.retry && e.code == "unknown_parent", "a member's early reaction waits for its message: {e:?}");
        assert!(new.is_none());
    }
    {
        let mut o = op(92, "message.pin", &sy, json!({}), NOW);
        o.entity_id = Some(unknown_message.clone());
        let (r, new) = ingest::accept(&c, &s, o, NOW, false).unwrap();
        let e = r.error.expect("an early pin is held");
        assert!(e.retry && e.code == "unknown_parent", "a member's early pin waits for its message: {e:?}");
        assert!(new.is_none());
    }
    // an own edit that arrives before its send is held until the send lands (D3 r7 Group C): the
    // client keeps it behind its send, and the same id is accepted once the parent is here
    {
        let mut o =
            op(91, "message.edit", &sy, json!({"message_id": unknown_message, "text": "edited", "entities": []}), NOW);
        o.entity_id = Some(unknown_message.clone());
        let (r, new) = ingest::accept(&c, &s, o, NOW, false).unwrap();
        let e = r.error.expect("an early edit is held");
        assert!(e.retry && e.code == "unknown_parent", "an early edit must wait for its send: {e:?}");
        assert!(new.is_none());
    }
    // and a send into a channel the server has not seen (made offline on the same device): since
    // D-480 it is the destination-channel hold — the text the device files at its hold cap — not a
    // refusal, so an honest early send waits for its channel instead of being lost.
    {
        let mut o = op(93, "message.send", &sy, json!({"channel_id": later_cy, "text": "first", "authors": []}), NOW);
        o.entity_id = Some(new_id(2, [64; 10]));
        let (r, new) = ingest::accept(&c, &s, o, NOW, false).unwrap();
        let e = r.error.expect("an early send is held");
        assert!(e.retry && e.code == "unknown_parent", "a send before its channel waits for it: {e:?}");
        assert_eq!(e.message, "you don't have the send permission in this channel");
        assert!(new.is_none());
    }

    // the parents arrive, and the same ops, sent again by id, are accepted — nothing is lost
    ingest::server_op(
        &c,
        &a,
        "message.send",
        &sy,
        Some(&unknown_message),
        json!({"channel_id": cy, "text": "parent", "authors": []}),
        NOW + 1,
    )
    .unwrap();
    ingest::server_op(&c, &b, "channel.create", &sy, Some(&later_cy), json!({"space_id": y, "name": "later"}), NOW + 1)
        .unwrap();
    for (n, kind, entity, payload) in [
        (
            90u8,
            "reaction.add",
            Some(unknown_message.clone()),
            json!({"target_type": "message", "target_id": unknown_message, "emoji": "👍", "member_id": a}),
        ),
        (92, "message.pin", Some(unknown_message.clone()), json!({})),
        (
            91,
            "message.edit",
            Some(unknown_message.clone()),
            json!({"message_id": unknown_message, "text": "edited", "entities": []}),
        ),
        (93, "message.send", None, json!({"channel_id": later_cy, "text": "first", "authors": []})),
    ] {
        let mut o = op(n, kind, &sy, payload, NOW);
        o.entity_id = entity.or(o.entity_id);
        let (r, new) = ingest::accept(&c, &s, o, NOW + 2, false).unwrap();
        assert!(r.error.is_none(), "{kind} must be accepted once its parent is here: {:?}", r.error);
        assert!(new.is_some(), "{kind} is stored on the retry");
    }
}

/// Moderators delete and pin other people's messages; nobody edits them, the space's owner
/// included (D-073).
#[test]
fn only_the_author_edits_a_message() {
    let (c, a, b) = setup();
    let y = new_id(2, [50; 10]);
    let sy = format!("space:{y}");
    let (cy, mb, ma) = (new_id(2, [51; 10]), new_id(2, [52; 10]), new_id(2, [53; 10]));
    chorus_server::access::scope::grant(&c, &a, &sy).unwrap();
    chorus_server::access::scope::grant(&c, &b, &sy).unwrap();
    // a owns the space; b is a member and writes a message
    ingest::server_op(&c, &a, "space.create", &sy, Some(&y), json!({"kind": "shared", "name": "Y"}), NOW).unwrap();
    ingest::server_op(&c, &a, "space.join", &sy, Some(&y), json!({"account_id": a}), NOW).unwrap();
    ingest::server_op(&c, &a, "space.join", &sy, Some(&y), json!({"account_id": b}), NOW).unwrap();
    ingest::server_op(&c, &a, "channel.create", &sy, Some(&cy), json!({"space_id": y, "name": "y"}), NOW).unwrap();
    ingest::server_op(
        &c,
        &b,
        "message.send",
        &sy,
        Some(&mb),
        json!({"channel_id": cy, "text": "b's words", "authors": []}),
        NOW,
    )
    .unwrap();
    ingest::server_op(
        &c,
        &a,
        "message.send",
        &sy,
        Some(&ma),
        json!({"channel_id": cy, "text": "a's words", "authors": []}),
        NOW,
    )
    .unwrap();
    let mut n = 90u8;
    let mut push = |who: &str, kind: &str, msg: &str, payload: Value| {
        n += 1;
        let mut o = op(n, kind, &sy, payload, NOW);
        o.entity_id = Some(msg.to_string());
        let (r, _) = ingest::accept(&c, &session(who, 0), o, NOW, false).unwrap();
        r.error.map(|e| e.message)
    };
    assert!(
        push(&a, "message.edit", &mb, json!({"message_id": mb, "text": "rewritten"}))
            .is_some_and(|m| m.contains("only its author"))
    );
    assert_eq!(push(&a, "message.pin", &mb, json!({})), None, "the owner still moderates");
    assert_eq!(push(&a, "message.delete", &mb, json!({})), None);
    assert_eq!(push(&b, "message.edit", &mb, json!({"message_id": mb, "text": "my fix"})), None);
    assert!(push(&b, "message.edit", &ma, json!({"message_id": ma, "text": "nope"})).is_some());
}

/// Another account can't change your attachment or overwrite your message by re-creating it.
#[test]
fn attachments_and_messages_stay_their_creators() {
    let (c, a, b) = setup();
    let y = new_id(2, [60; 10]);
    let sy = format!("space:{y}");
    let (cy, mb, att) = (new_id(2, [61; 10]), new_id(2, [62; 10]), new_id(2, [63; 10]));
    chorus_server::access::scope::grant(&c, &a, &sy).unwrap();
    chorus_server::access::scope::grant(&c, &b, &sy).unwrap();
    ingest::server_op(&c, &a, "space.create", &sy, Some(&y), json!({"kind": "shared", "name": "Y"}), NOW).unwrap();
    ingest::server_op(&c, &a, "space.join", &sy, Some(&y), json!({"account_id": a}), NOW).unwrap();
    ingest::server_op(&c, &a, "space.join", &sy, Some(&y), json!({"account_id": b}), NOW).unwrap();
    ingest::server_op(&c, &a, "channel.create", &sy, Some(&cy), json!({"space_id": y, "name": "y"}), NOW).unwrap();
    ingest::server_op(
        &c,
        &b,
        "attachment.create",
        &sy,
        Some(&att),
        json!({"blob_hash": "ab", "filename": "b.png", "mime": "image/png", "size": 1}),
        NOW,
    )
    .unwrap();
    ingest::server_op(
        &c,
        &b,
        "message.send",
        &sy,
        Some(&mb),
        json!({"channel_id": cy, "text": "b", "authors": [], "attachments": [att]}),
        NOW,
    )
    .unwrap();
    let mut n = 110u8;
    let mut push = |who: &str, kind: &str, entity: &str, payload: Value| {
        n += 1;
        let mut o = op(n, kind, &sy, payload, NOW);
        o.entity_id = Some(entity.to_string());
        let (r, _) = ingest::accept(&c, &session(who, 0), o, NOW, false).unwrap();
        r.error.map(|e| e.message)
    };
    let refused = |r: Option<String>| r.is_some_and(|m| m.contains("belongs to another account"));
    // a owns the space, and still can't
    assert!(refused(push(&a, "attachment.set", &att, json!({"alt_text": "something else"}))));
    assert!(refused(push(
        &a,
        "attachment.create",
        &att,
        json!({"blob_hash": "cd", "filename": "x", "mime": "image/png", "size": 1})
    )));
    assert!(refused(push(&a, "message.send", &mb, json!({"channel_id": cy, "text": "overwritten", "authors": []}))));
    assert_eq!(push(&b, "attachment.set", &att, json!({"alt_text": "a cat"})), None);
}

/// Slow mode (OPEN_QUESTIONS Q17 default): one message per account per channel every N seconds,
/// counted when the server receives it; the space's owner (who may `manage`) is exempt.
#[test]
fn slow_mode_counts_on_arrival_and_spares_managers() {
    let (c, a, b) = setup();
    let x = new_id(2, [40; 10]);
    let sx = format!("space:{x}");
    let ch = new_id(2, [41; 10]);
    for who in [&a, &b] {
        chorus_server::access::scope::grant(&c, who, &sx).unwrap();
    }
    ingest::server_op(&c, &a, "space.create", &sx, Some(&x), json!({"kind": "shared", "name": "X"}), NOW).unwrap();
    for who in [&a, &b] {
        ingest::server_op(&c, &a, "space.join", &sx, Some(&x), json!({"account_id": who}), NOW).unwrap();
    }
    ingest::server_op(&c, &a, "channel.create", &sx, Some(&ch), json!({"space_id": x, "name": "slow"}), NOW).unwrap();
    ingest::server_op(&c, &a, "channel.set", &sx, Some(&ch), json!({"settings": {"slow_mode_s": 30}}), NOW).unwrap();
    let mut n = 80u8;
    let mut send = |who: &str, written: i64, arrives: i64| {
        n += 1;
        let o = op(n, "message.send", &sx, json!({"channel_id": ch, "text": "hi", "authors": []}), written);
        let (r, _) = ingest::accept(&c, &session(who, 0), o, arrives, false).unwrap();
        r.error.map(|e| (e.code, e.message, e.retry, e.retry_after_ms))
    };
    assert_eq!(send(&b, NOW, NOW), None);
    let refused = send(&b, NOW + 10_000, NOW + 10_000).unwrap();
    assert_eq!(refused.0, "slow_mode");
    assert!(refused.1.contains("sending in 20 s"), "{}", refused.1);
    // written offline long ago, it still counts when it arrives
    let held = send(&b, NOW - 3_600_000, NOW + 15_000).unwrap();
    assert_eq!(held.0, "slow_mode");
    // held for later (D-076), not refused: the device re-sends it once the wait is over
    assert!(held.2, "retryable");
    assert!(held.3.is_some_and(|ms| ms > 0 && ms <= 15_000), "{:?}", held.3);
    assert_eq!(send(&b, NOW + 31_000, NOW + 31_000), None);
    // the owner may manage the channel: no limit
    assert_eq!(send(&a, NOW, NOW), None);
    assert_eq!(send(&a, NOW + 1, NOW + 1), None);
}

#[test]
fn handles_are_one_namespace_for_claims_and_accounts() {
    // D-126: a claim another member or account has is refused at ingest, and so is an account
    // handle a member has claimed; a member re-saving their own claims is fine
    let (c, a, b) = setup();
    c.execute("UPDATE account SET handle='stars' WHERE id=?1", [&a]).unwrap();
    let (sa, sb) = (format!("account:{a}"), format!("account:{b}"));
    let push = |n: u8, who: &str, scope: &str, kind: &str, payload: Value, entity: Option<&str>| {
        let mut o = op(n, kind, scope, payload, NOW + i64::from(n)); // later ops win the LWW clock
        if let Some(e) = entity {
            o.entity_id = Some(e.to_string());
        }
        ingest::accept(&c, &session(who, 0), o, NOW, false).unwrap().0.error.map(|e| (e.code, e.message))
    };
    let kai = op(1, "member.create", &sa, json!({}), NOW).entity_id.unwrap();
    assert_eq!(push(1, &a, &sa, "member.create", json!({"name": "Kai", "handles": ["kai"]}), None), None);
    assert_eq!(
        push(2, &a, &sa, "member.set", json!({"handles": ["kai", "kai_2"]}), Some(&kai)),
        None,
        "own claims again"
    );
    let taken = push(3, &b, &sb, "member.create", json!({"name": "Kai", "handles": ["kai_2"]}), None).unwrap();
    assert_eq!(taken, ("conflict".to_string(), "@kai_2 is taken".to_string()));
    let account = push(4, &b, &sb, "member.create", json!({"name": "S", "handles": ["stars"]}), None).unwrap();
    assert_eq!(account.0, "conflict", "an account's handle can't be claimed");
    assert_eq!(
        push(5, &a, &sa, "member.create", json!({"name": "S", "handles": ["stars"]}), None).unwrap().0,
        "conflict"
    );
    let renamed = push(6, &b, &sb, "account.set", json!({"handle": "kai"}), Some(&b)).unwrap();
    assert_eq!(renamed.0, "conflict", "nor can an account take a member's claim");
    assert_eq!(push(7, &b, &sb, "account.set", json!({"handle": "moons"}), Some(&b)), None);
    assert_eq!(
        push(8, &b, &sb, "member.create", json!({"name": "D", "handles": ["a.b"]}), None).unwrap().0,
        "bad_request"
    );
}

#[test]
fn a_deleted_members_claims_stay_reserved() {
    // D-146: deleting is a restorable tombstone (D-053), so a deleted member keeps their claims;
    // otherwise restoring them could leave two live members on one handle. Restoring them and
    // removing the claim frees it.
    let (c, a, b) = setup();
    let (sa, sb) = (format!("account:{a}"), format!("account:{b}"));
    let push = |n: u8, who: &str, scope: &str, kind: &str, payload: Value, entity: Option<&str>| {
        let mut o = op(n, kind, scope, payload, NOW + i64::from(n));
        if let Some(e) = entity {
            o.entity_id = Some(e.to_string());
        }
        ingest::accept(&c, &session(who, 0), o, NOW, false).unwrap().0.error.map(|e| (e.code, e.message))
    };
    let kai = op(1, "member.create", &sa, json!({}), NOW).entity_id.unwrap();
    assert_eq!(push(1, &a, &sa, "member.create", json!({"name": "Kai", "handles": ["kai"]}), None), None);
    assert_eq!(push(2, &a, &sa, "member.delete", json!({}), Some(&kai)), None);
    let refused = push(3, &b, &sb, "member.create", json!({"name": "Kai", "handles": ["kai"]}), None).unwrap();
    assert_eq!(refused, ("conflict".to_string(), "@kai is taken".to_string()), "reserved while deleted");
    let own = push(4, &a, &sa, "member.create", json!({"name": "Kai 2", "handles": ["kai"]}), None).unwrap();
    assert_eq!(own.0, "conflict", "within the account too");
    // restored, Kai still holds it alone; once Kai lets it go, it is free
    assert_eq!(push(5, &a, &sa, "member.restore", json!({}), Some(&kai)), None);
    assert_eq!(push(6, &a, &sa, "member.set", json!({"handles": []}), Some(&kai)), None);
    assert_eq!(push(7, &b, &sb, "member.create", json!({"name": "Kai", "handles": ["kai"]}), None), None);
}

#[test]
fn enrolment_writes_the_account_handle_into_the_log_once() {
    let (c, a, _) = setup();
    c.execute("UPDATE account SET handle='stars' WHERE id=?1", [&a]).unwrap();
    assert_eq!(chorus_server::handles::backfill_account_handles(&c, NOW).unwrap(), 1);
    assert_eq!(chorus_server::handles::backfill_account_handles(&c, NOW).unwrap(), 0, "once each");
    let payload: String = c
        .query_row("SELECT payload FROM op WHERE kind='account.set' AND scope=?1", [format!("account:{a}")], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(serde_json::from_str::<Value>(&payload).unwrap(), json!({"handle": "stars"}));
}

#[test]
fn preserved_restore_fills_missing_device_and_received_at() {
    let (c, a, b) = setup();
    let shared = format!("space:{}", new_id(1, [9; 10]));
    for acct in [&a, &b] {
        chorus_server::access::scope::grant(&c, acct, &shared).unwrap();
    }
    db::set_meta(&c, "restore_open", "1").unwrap();
    let mut o = op(
        9,
        "message.send",
        &shared,
        json!({"channel_id": "c", "authors": [], "text": "legacy", "entities": [{"type": "bold", "offset": 0, "length": 6}]}),
        NOW - 1000,
    );
    o.account_id = Some(b.clone());
    o.occurred_at = Some(NOW - 999);
    // device_id and received_at intentionally omitted (None)
    let (ack, accepted) = ingest::accept(&c, &session(&a, 0), o, NOW, true).unwrap();
    assert!(ack.error.is_none(), "expected preserved op without device_id to succeed: {ack:?}");
    let accepted = accepted.expect("op accepted");
    assert_eq!(accepted.op.account_id.as_deref(), Some(b.as_str()));
    assert_eq!(accepted.op.occurred_at, Some(NOW - 999));
    assert_eq!(accepted.op.device_id.as_deref(), Some("dev"));
    assert_eq!(accepted.op.received_at, Some(NOW));
}
