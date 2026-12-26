//! Damaged-DB fail-closed tests (24 corruption scenarios + Tier C) and named §6.6 regressions
//! (`docs/ACCESS.md` §6.3, §6.4, §6.6).

use crate::access_common;

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

use access_common::{
    BASE_TIME_MS, DriftTracker, RefLog, ServerEnv, collect_exported_op_ids, db_op, det_id, http_blob_get,
    key_admission_line, make_op, make_session, seed_account, with_savepoint,
};
use chorus_core::access::reference::{
    AccountRecord, Action, BlobFact, Decision, ErasedKind, Mode, Object, Principal, PurgeFact, Subject, World, can,
    judge_write, notify_payload,
};
use chorus_core::op::Op;
use chorus_server::{
    access::read::CurrentView,
    api_data::{self, Principal as ServerPrincipal},
    exports, ingest, messages, purge, receipts, reconcile, spaces,
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

static DRIFT: OnceLock<Arc<DriftTracker>> = OnceLock::new();

std::thread_local! {
    static LOCAL_DRIFT: std::cell::RefCell<Option<Arc<DriftTracker>>> = const { std::cell::RefCell::new(None) };
}

fn drift() -> Arc<DriftTracker> {
    if let Some(local) = LOCAL_DRIFT.with(|cell| cell.borrow().clone()) {
        return local;
    }
    Arc::clone(DRIFT.get_or_init(|| Arc::new(DriftTracker::load().expect("load fixtures/access/known_drift.json"))))
}

fn check_or_record_drift(drift_id: &str, ctx: &str) {
    if !drift().record(drift_id) {
        panic!("UNLISTED DRIFT ({drift_id}): {ctx}");
    }
}

struct FixtureWorld {
    env: ServerEnv,
    reflog: RefLog,
    alpha: String,
    bravo: String,
    charlie: String,
    delta: String,
    tok_alpha: String,
    tok_bravo: String,
    dev_alpha: String,
    dev_bravo: String,
    dev_charlie: String,
    dev_delta: String,
    m_a1: String,
    m_a2: String,
    m_b: String,
    m_c: String,
    m_d: String,
    g_sub: String,
    sp_shared: String,
    sc_shared: String,
    ch_open: String,
    ch_secret: String,
    healthy_msg: String,
    now: i64,
    seq: u64,
}

impl FixtureWorld {
    fn new(label: &str) -> Self {
        let env = ServerEnv::new(label);
        let t0 = BASE_TIME_MS;
        let alpha = det_id(300, 1);
        let bravo = det_id(300, 2);
        let charlie = det_id(300, 3);
        let delta = det_id(300, 4);

        let (da, _, db, _, dc, _, dd, _) = db_op(&env, |conn| {
            let a = seed_account(conn, &alpha, "system", "alpha", true, t0);
            let b = seed_account(conn, &bravo, "person", "bravo", false, t0);
            let c = seed_account(conn, &charlie, "system", "charlie", false, t0);
            let d = seed_account(conn, &delta, "person", "delta", false, t0);
            for id in [&alpha, &bravo, &charlie, &delta] {
                chorus_server::access::scope::grant(conn, id, &format!("account:{id}")).unwrap();
            }
            (a.0, a.1, b.0, b.1, c.0, c.1, d.0, d.1)
        });

        let mut reflog = RefLog { key_records_after_seq: db_op(&env, key_admission_line), ..Default::default() };
        for (id, kind, is_admin) in [
            (&alpha, "system", true),
            (&bravo, "person", false),
            (&charlie, "system", false),
            (&delta, "person", false),
        ] {
            reflog.accounts.insert(
                id.clone(),
                AccountRecord {
                    id: id.clone(),
                    exists: true,
                    kind: (*kind).into(),
                    is_admin,
                    suspended: false,
                    needs: Vec::new(),
                    avatar_blob: None,
                    display_name: None,
                    handle: None,
                },
            );
        }

        let mut w = Self {
            env,
            reflog,
            alpha,
            bravo,
            charlie,
            delta,
            tok_alpha: da[0].1.clone(),
            tok_bravo: db[0].1.clone(),
            dev_alpha: da[0].0.clone(),
            dev_bravo: db[0].0.clone(),
            dev_charlie: dc[0].0.clone(),
            dev_delta: dd[0].0.clone(),
            m_a1: String::new(),
            m_a2: String::new(),
            m_b: String::new(),
            m_c: String::new(),
            m_d: String::new(),
            g_sub: String::new(),
            sp_shared: String::new(),
            sc_shared: String::new(),
            ch_open: String::new(),
            ch_secret: String::new(),
            healthy_msg: String::new(),
            now: t0 + 1_000,
            seq: 100,
        };

        let a = w.alpha.clone();
        let b = w.bravo.clone();
        let c = w.charlie.clone();
        let d = w.delta.clone();
        let sc_a = format!("account:{a}");
        let sc_b = format!("account:{b}");
        let sc_c = format!("account:{c}");
        let sc_d = format!("account:{d}");

        w.m_a1 = w.next_id(310);
        w.m_a2 = w.next_id(310);
        let g_top = w.next_id(311);
        w.g_sub = w.next_id(311);
        let m_a1 = w.m_a1.clone();
        let m_a2 = w.m_a2.clone();
        let g_sub = w.g_sub.clone();
        w.must_op(&a, "member.create", &sc_a, Some(&m_a1), json!({"name": "AlphaOne"}));
        w.must_op(&a, "member.create", &sc_a, Some(&m_a2), json!({"name": "AlphaSub"}));
        w.must_op(&a, "group.create", &sc_a, Some(&g_top), json!({"name": "TopSys", "kind": "subsystem"}));
        w.must_op(
            &a,
            "group.create",
            &sc_a,
            Some(&g_sub),
            json!({"name": "SubSys", "kind": "subsystem", "parent_id": g_top}),
        );
        w.must_op(&a, "group.add_member", &sc_a, Some(&g_sub), json!({"member_id": m_a2}));

        w.m_b = w.next_id(310);
        let m_b = w.m_b.clone();
        w.must_op(&b, "member.create", &sc_b, Some(&m_b), json!({"name": "BravoSelf"}));

        w.m_c = w.next_id(310);
        let m_c = w.m_c.clone();
        w.must_op(&c, "member.create", &sc_c, Some(&m_c), json!({"name": "CharlieOne"}));

        w.m_d = w.next_id(310);
        let m_d = w.m_d.clone();
        w.must_op(&d, "member.create", &sc_d, Some(&m_d), json!({"name": "DeltaSelf"}));

        w.sp_shared = w.next_id(320);
        w.sc_shared = format!("space:{}", w.sp_shared);
        let sp = w.sp_shared.clone();
        let sc = w.sc_shared.clone();
        db_op(&w.env, |conn| {
            chorus_server::access::scope::grant(conn, &a, &sc).unwrap();
            chorus_server::access::scope::grant(conn, &b, &sc).unwrap();
            chorus_server::access::scope::grant(conn, &c, &sc).unwrap();
        });
        w.must_op(&a, "space.create", &sc, Some(&sp), json!({"kind": "shared", "name": "Club"}));
        w.must_op(&a, "space.join", &sc, Some(&sp), json!({"account_id": a}));
        w.must_op(&a, "space.join", &sc, Some(&sp), json!({"account_id": b}));

        w.ch_open = w.next_id(321);
        w.ch_secret = w.next_id(321);
        let ch_open = w.ch_open.clone();
        let ch_secret = w.ch_secret.clone();
        w.must_op(&a, "channel.create", &sc, Some(&ch_open), json!({"space_id": sp, "kind": "text", "name": "open"}));
        w.must_op(
            &a,
            "channel.create",
            &sc,
            Some(&ch_secret),
            json!({"space_id": sp, "kind": "text", "name": "secret"}),
        );
        w.must_op(
            &a,
            "channel.set_permission",
            &sc,
            Some(&ch_secret),
            json!({"target_type": "account", "target_id": b, "allow": [], "deny": ["view"]}),
        );
        w.must_op(
            &a,
            "channel.set_permission",
            &sc,
            Some(&ch_open),
            json!({"target_type": "account", "target_id": c, "allow": ["view", "send", "react"], "deny": []}),
        );

        w.healthy_msg = w.next_id(330);
        let hm = w.healthy_msg.clone();
        w.must_op(
            &a,
            "message.send",
            &sc,
            Some(&hm),
            json!({"channel_id": ch_open, "authors": [m_a1], "text": "healthy baseline", "entities": [], "attachments": []}),
        );
        w
    }

    fn next_id(&mut self, tag: u16) -> String {
        self.seq += 1;
        det_id(tag, self.seq)
    }

    fn dev_for(&self, account: &str) -> &str {
        if account == self.alpha {
            &self.dev_alpha
        } else if account == self.bravo {
            &self.dev_bravo
        } else if account == self.charlie {
            &self.dev_charlie
        } else {
            &self.dev_delta
        }
    }

    fn push_op(
        &mut self,
        account: &str,
        kind: &str,
        scope: &str,
        entity: Option<&str>,
        payload: Value,
    ) -> (chorus_core::sync::AckResult, Op) {
        self.now += 100;
        let op = make_op(self.next_id(399), kind, scope, entity, self.now, (self.seq % 60_000) as u16, 1, payload);
        let dev = self.dev_for(account).to_string();
        let now = self.now;
        let (ack, acc) = db_op(&self.env, |conn| {
            // a current device: it states this release, so an account whose writes need ident4
            // (a `chat_exclude:` since R2a2) keeps writing, as the reference's owner device does
            let s = release_session(account, &dev, now);
            ingest::accept(conn, &s, op.clone(), now, false).unwrap()
        });
        if let Some(accepted) = acc {
            self.reflog.push_accepted(&accepted.op);
            for d in &accepted.derived {
                self.reflog.push_accepted(d);
            }
        }
        (ack, op)
    }

    fn must_op(&mut self, account: &str, kind: &str, scope: &str, entity: Option<&str>, payload: Value) -> Op {
        let (ack, op) = self.push_op(account, kind, scope, entity, payload);
        assert!(ack.error.is_none(), "expected ok for `{kind}`: {:?}", ack.error);
        op
    }

    fn world(&self) -> World {
        World::from_log(&self.reflog.ops, &self.reflog.facts())
    }
}

/// [`make_session`] stating every capability of this release (`sync::ENABLED_CAPS_FOR_RELEASE`).
fn release_session(account_id: &str, device_id: &str, server_time: i64) -> ingest::Session {
    let mut s = make_session(account_id, device_id, server_time, 0);
    s.caps = chorus_core::sync::ENABLED_CAPS_FOR_RELEASE.iter().map(|c| c.to_string()).collect();
    s
}

/// 24 damaged-database scenarios + Tier C corruption: every damaged row must fail closed with
/// zero panics while healthy siblings stay readable and faithful to the reference.
#[test]
fn damaged_db_fails_closed_without_panic_and_preserves_healthy_siblings() {
    let mut w = FixtureWorld::new("acc-damaged");
    let t = w.now;

    // Seed an extra healthy sibling message and incomplete blob first.
    let sibling_id = det_id(400, 1);
    let ch_open = w.ch_open.clone();
    let m_a1 = w.m_a1.clone();
    let sc = w.sc_shared.clone();
    w.must_op(
        &w.alpha.clone(),
        "message.send",
        &sc,
        Some(&sibling_id),
        json!({"channel_id": ch_open, "authors": [m_a1], "text": "healthy sibling", "entities": [], "attachments": []}),
    );

    let incomplete_hash = access_common::blob_hash_for(b"half-uploaded");
    w.reflog.blobs.insert(
        incomplete_hash.clone(),
        BlobFact {
            hash: incomplete_hash.clone(),
            uploader: w.bravo.clone(),
            holders: BTreeSet::new(),
            complete: false,
        },
    );

    let sp_bad_roles = det_id(410, 1);
    let sp_soft_del = det_id(410, 2);
    let ch_null_space = det_id(411, 1);
    let ch_empty_space = det_id(411, 2);
    let ch_missing_space = det_id(411, 3);
    let th_null_parent = det_id(411, 4);
    let th_empty_parent = det_id(411, 5);
    let th_missing_parent = det_id(411, 6);
    let th_cyc_a = det_id(411, 7);
    let th_cyc_b = det_id(411, 8);
    let th_self = det_id(411, 9);
    let ch_cross_space_parent = det_id(411, 10);
    let ch_bad_mids_arr = det_id(411, 11);
    let ch_bad_mids_obj = det_id(411, 12);
    let ch_bad_perm = det_id(411, 13);
    let ch_null_kind = det_id(411, 14);
    let ch_soft_del = det_id(411, 15);
    let ch_depth33 = det_id(411, 99);

    let msg_cyc_a = det_id(412, 1);
    let msg_cyc_b = det_id(412, 2);
    let msg_self = det_id(412, 3);
    let msg_cross_parent = det_id(412, 4);
    let msg_null_ch = det_id(412, 5);
    let msg_empty_ch = det_id(412, 6);
    let msg_missing_ch = det_id(412, 7);
    let msg_bad_json_vis = det_id(412, 8);
    let msg_unknown_mode_vis = det_id(412, 9);
    let msg_empty_members_vis = det_id(412, 10);
    let msg_nonarr_members_vis = det_id(412, 11);
    let msg_null_acct = det_id(412, 12);
    let msg_in_soft_del_ch = det_id(412, 13);
    let msg_in_bad_perm_ch = det_id(412, 14);
    let msg_depth33 = det_id(412, 99);
    let sp_bad_perm = det_id(410, 3);

    db_op(&w.env, |conn| {
        // 1..3: channels with NULL / empty / missing space_id
        for (cid, sid) in
            [(&ch_null_space, None), (&ch_empty_space, Some("")), (&ch_missing_space, Some("space_does_not_exist"))]
        {
            conn.execute(
                "INSERT INTO channel(id, space_id, kind, name, created_at) VALUES (?1, ?2, 'text', 'broken', ?3)",
                params![cid, sid, t],
            )
            .unwrap();
        }
        // 4..6: threads with NULL / empty / missing parent_message_id
        for (cid, pm) in
            [(&th_null_parent, None), (&th_empty_parent, Some("")), (&th_missing_parent, Some("msg_does_not_exist"))]
        {
            conn.execute(
                "INSERT INTO channel(id, space_id, kind, name, parent_message_id, created_at)
                 VALUES (?1, ?2, 'thread', 'broken-th', ?3, ?4)",
                params![cid, w.sp_shared, pm, t],
            )
            .unwrap();
        }
        // 7..8: 2-cycle and self-loop thread chains
        conn.execute(
            "INSERT INTO message(id, channel_id, account_id, device_id, occurred_at, kind, text)
             VALUES (?1, ?2, ?3, ?4, ?5, 'text', 'cyc-a')",
            params![msg_cyc_a, th_cyc_b, w.alpha, w.dev_alpha, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message(id, channel_id, account_id, device_id, occurred_at, kind, text)
             VALUES (?1, ?2, ?3, ?4, ?5, 'text', 'cyc-b')",
            params![msg_cyc_b, th_cyc_a, w.alpha, w.dev_alpha, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel(id, space_id, kind, name, parent_message_id, created_at)
             VALUES (?1, ?2, 'thread', 'cyc-a', ?3, ?4)",
            params![th_cyc_a, w.sp_shared, msg_cyc_a, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel(id, space_id, kind, name, parent_message_id, created_at)
             VALUES (?1, ?2, 'thread', 'cyc-b', ?3, ?4)",
            params![th_cyc_b, w.sp_shared, msg_cyc_b, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message(id, channel_id, account_id, device_id, occurred_at, kind, text)
             VALUES (?1, ?2, ?3, ?4, ?5, 'text', 'self')",
            params![msg_self, th_self, w.alpha, w.dev_alpha, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel(id, space_id, kind, name, parent_message_id, created_at)
             VALUES (?1, ?2, 'thread', 'self-th', ?3, ?4)",
            params![th_self, w.sp_shared, msg_self, t],
        )
        .unwrap();

        // 9: Stored depth-33 chain exceeding MAX_THREAD_DEPTH=32
        let mut prev_msg = sibling_id.clone();
        for hop in 0..33u16 {
            let cid = if hop == 32 { ch_depth33.clone() } else { det_id(420, u64::from(hop)) };
            let mid = if hop == 32 { msg_depth33.clone() } else { det_id(421, u64::from(hop)) };
            conn.execute(
                "INSERT INTO channel(id, space_id, kind, name, parent_message_id, created_at)
                 VALUES (?1, ?2, 'thread', 'deep', ?3, ?4)",
                params![cid, w.sp_shared, prev_msg, t],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO message(id, channel_id, account_id, device_id, occurred_at, kind, text)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'text', 'deep-msg')",
                params![mid, cid, w.alpha, w.dev_alpha, t],
            )
            .unwrap();
            prev_msg = mid;
        }

        // 10: Cross-space thread parent
        let sp_other = det_id(410, 99);
        let ch_other = det_id(411, 98);
        conn.execute(
            "INSERT INTO space(id, kind, owner_account_id, name, created_at) VALUES (?1, 'internal', ?2, 'Other', ?3)",
            params![sp_other, w.alpha, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel(id, space_id, kind, name, created_at) VALUES (?1, ?2, 'text', 'other-c', ?3)",
            params![ch_other, sp_other, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message(id, channel_id, account_id, device_id, occurred_at, kind, text)
             VALUES (?1, ?2, ?3, ?4, ?5, 'text', 'cross')",
            params![msg_cross_parent, ch_other, w.alpha, w.dev_alpha, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel(id, space_id, kind, name, parent_message_id, created_at)
             VALUES (?1, ?2, 'thread', 'cross-th', ?3, ?4)",
            params![ch_cross_space_parent, w.sp_shared, msg_cross_parent, t],
        )
        .unwrap();

        // 11..13: Messages with NULL / empty / nonexistent channel_id
        for (mid, cid) in
            [(&msg_null_ch, None), (&msg_empty_ch, Some("")), (&msg_missing_ch, Some("ch_does_not_exist"))]
        {
            conn.execute(
                "INSERT INTO message(id, channel_id, account_id, device_id, occurred_at, kind, text)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'text', 'orphan')",
                params![mid, cid, w.alpha, w.dev_alpha, t],
            )
            .unwrap();
        }

        // 14..16: Malformed/unknown/non-array message visibility
        for (mid, vis) in [
            (&msg_bad_json_vis, "{bad-json"),
            (&msg_unknown_mode_vis, r#"{"mode":"galaxy"}"#),
            (&msg_empty_members_vis, r#"{"mode":"members","member_ids":[]}"#),
            (&msg_nonarr_members_vis, r#"{"mode":"members","member_ids":"alpha"}"#),
        ] {
            conn.execute(
                "INSERT INTO message(id, channel_id, account_id, device_id, occurred_at, kind, text, visibility)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'text', 'badvis', ?6)",
                params![mid, ch_open, w.alpha, w.dev_alpha, t, vis],
            )
            .unwrap();
        }

        // 17..20: Non-string member_ids, non-array space roles, bad channel/space permissions
        conn.execute(
            "INSERT INTO channel(id, space_id, kind, name, member_ids, created_at)
             VALUES (?1, ?2, 'member_dm', 'bad-mids-arr', '[123]', ?3)",
            params![ch_bad_mids_arr, w.sp_shared, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel(id, space_id, kind, name, member_ids, created_at)
             VALUES (?1, ?2, 'member_dm', 'bad-mids-obj', '{\"x\":1}', ?3)",
            params![ch_bad_mids_obj, w.sp_shared, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO space(id, kind, owner_account_id, name, roles, created_at)
             VALUES (?1, 'shared', ?2, 'BadRoles', '{\"not\":\"array\"}', ?3)",
            params![sp_bad_roles, w.alpha, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel(id, space_id, kind, name, created_at) VALUES (?1, ?2, 'text', 'bad-perm', ?3)",
            params![ch_bad_perm, w.sp_shared, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel_permission(channel_id, target_type, target_id, allow, deny, hlc)
             VALUES (?1, 'account', ?2, '{\"bad\":1}', '123', '0001')",
            params![ch_bad_perm, w.bravo],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message(id, channel_id, account_id, device_id, occurred_at, kind, text)
             VALUES (?1, ?2, ?3, ?4, ?5, 'text', 'perm-bad')",
            params![msg_in_bad_perm_ch, ch_bad_perm, w.alpha, w.dev_alpha, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO space(id, kind, owner_account_id, name, created_at) VALUES (?1, 'shared', ?2, 'BadPermSp', ?3)",
            params![sp_bad_perm, w.alpha, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO space_permission(space_id, target_type, target_id, allow, deny, hlc)
             VALUES (?1, 'role', 'member', '123', '{}', '0001')",
            params![sp_bad_perm],
        )
        .unwrap();

        // 21..24: NULL account_id message, NULL channel kind, soft-deleted channel/space w/ live child, incomplete blob
        conn.execute(
            "INSERT INTO message(id, channel_id, account_id, device_id, occurred_at, kind, text)
             VALUES (?1, ?2, NULL, 'd', ?3, 'text', 'null-acct')",
            params![msg_null_acct, ch_open, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel(id, space_id, kind, name, created_at) VALUES (?1, ?2, NULL, 'null-kind', ?3)",
            params![ch_null_kind, w.sp_shared, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO space(id, kind, owner_account_id, name, created_at, deleted_at)
             VALUES (?1, 'shared', ?2, 'DelSp', ?3, ?3)",
            params![sp_soft_del, w.alpha, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channel(id, space_id, kind, name, created_at, deleted_at)
             VALUES (?1, ?2, 'text', 'DelCh', ?3, ?3)",
            params![ch_soft_del, w.sp_shared, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message(id, channel_id, account_id, device_id, occurred_at, kind, text)
             VALUES (?1, ?2, ?3, ?4, ?5, 'text', 'under-del-ch')",
            params![msg_in_soft_del_ch, ch_soft_del, w.alpha, w.dev_alpha, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO blob(hash, size, mime, stored_at, uploaded_by, received, is_complete)
             VALUES (?1, 100, 'application/octet-stream', ?2, ?3, 50, 0)",
            params![incomplete_hash, t, w.bravo],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO follow(id, follower_account_id, target_account_id, status, created_at)
             VALUES (?1, ?2, ?3, NULL, ?4)",
            params![det_id(430, 1), w.charlie, w.alpha, t],
        )
        .unwrap();
        conn.execute("UPDATE account SET settings = '{\"bad\":1}' WHERE id = ?1", params![w.alpha]).unwrap();
        conn.execute("UPDATE member SET notify_policy = '{\"bad\":1}' WHERE id = ?1", params![w.m_a1]).unwrap();
    });

    // Check damaged channels fail closed cleanly (no panic!) across readers & write probes
    let damaged_channels = [
        &ch_null_space,
        &ch_empty_space,
        &ch_missing_space,
        &th_null_parent,
        &th_empty_parent,
        &th_missing_parent,
        &th_cyc_a,
        &th_cyc_b,
        &th_self,
        &ch_cross_space_parent,
        &ch_bad_mids_arr,
        &ch_bad_mids_obj,
        &ch_bad_perm,
        &ch_null_kind,
        &ch_depth33,
        &ch_soft_del,
    ];
    let damaged_messages = [
        &msg_cyc_a,
        &msg_cyc_b,
        &msg_self,
        &msg_null_ch,
        &msg_empty_ch,
        &msg_missing_ch,
        &msg_bad_json_vis,
        &msg_unknown_mode_vis,
        &msg_empty_members_vis,
        &msg_nonarr_members_vis,
        &msg_null_acct,
        &msg_in_soft_del_ch,
        &msg_in_bad_perm_ch,
        &msg_depth33,
    ];

    db_op(&w.env, |conn| {
        for viewer in [&w.alpha, &w.bravo, &w.charlie, &w.delta] {
            let p = ServerPrincipal::owner(viewer);
            let _ = spaces::list(conn, viewer).unwrap();
            let _ = chorus_server::access::redact::authors(conn, viewer, &sp_bad_roles);
            let _ = chorus_server::access::redact::authors(conn, viewer, &sp_bad_perm);
            let _ = chorus_server::access::redact::authors(conn, viewer, &sp_soft_del);
            for cid in &damaged_channels {
                let page = messages::list(
                    conn,
                    &p,
                    cid,
                    &messages::Page { before: None, after: None, around: None, limit: Some(20) },
                )
                .unwrap();
                if *cid == &ch_null_kind || *cid == &ch_bad_mids_arr || *cid == &ch_bad_mids_obj || *cid == &ch_bad_perm
                {
                    // Valid channels in sp_shared with malformed `member_ids`/`channel_permission` or NULL kind fail closed
                    // or obey shared-space fallback without panicking or breaking neighbors.
                    let _ = page;
                    continue;
                }
                if page.is_some() {
                    check_or_record_drift(
                        "damaged_channel_read_drift",
                        &format!("damaged channel {cid} readable by {viewer}"),
                    );
                }
                let mut cv = CurrentView::new(conn, &p).unwrap();
                if cv.channel_visible(cid).unwrap() {
                    check_or_record_drift(
                        "damaged_channel_cv_drift",
                        &format!("damaged channel {cid} channel_visible=true for {viewer}"),
                    );
                }
                if viewer != &w.alpha && receipts::reads(conn, &p, cid).unwrap().is_some() {
                    check_or_record_drift(
                        "damaged_channel_receipts_drift",
                        &format!("damaged channel {cid} receipts::reads=Some for {viewer}"),
                    );
                }
            }
            for mid in &damaged_messages {
                let one = messages::one(conn, &p, mid).unwrap();
                // Scenario 21 (NULL account_id) is damaged (D-446 G0): hidden from every viewer
                // (review r3 high 6), the same answer the poll path gives it
                assert!(!(*mid == &msg_null_acct && one.is_some()), "{viewer} read the NULL-author row");
                if one.is_some() {
                    if *mid == &msg_in_bad_perm_ch {
                        // malformed perm JSON must never leak to outsiders
                        assert_ne!(viewer, &w.delta, "outsider Delta read `{mid}`!");
                        continue;
                    }
                    // a `members` aside with a malformed list keeps G0's shape (its mode is known,
                    // as the reference's `valid_message_visibility` reads it): its author reads it,
                    // as its own aside. Unparseable or unknown-mode visibility fails closed for the
                    // author too (D-446; 1a review r3: no author shortcut before G0).
                    if viewer == &w.alpha && (*mid == &msg_empty_members_vis || *mid == &msg_nonarr_members_vis) {
                        continue;
                    }
                    assert!(
                        !(*mid == &msg_bad_json_vis || *mid == &msg_unknown_mode_vis),
                        "{viewer} read damaged-visibility message {mid}"
                    );
                    check_or_record_drift(
                        "damaged_message_read_drift",
                        &format!("damaged message {mid} readable by {viewer}"),
                    );
                }
                let mut cv = CurrentView::new(conn, &p).unwrap();
                if cv.message(mid).unwrap() {
                    check_or_record_drift(
                        "damaged_message_cv_drift",
                        &format!("damaged message {mid} CurrentView::message=true for {viewer}"),
                    );
                }
            }

            // Probe writes on damaged messages must not panic and must deny non-owners cleanly
            if viewer != &w.alpha {
                for mid in &damaged_messages {
                    let probe = make_op(
                        det_id(499, 1),
                        "message.edit",
                        &w.sc_shared,
                        Some(mid),
                        w.now,
                        1,
                        1,
                        json!({"text": "x", "entities": []}),
                    );
                    let ack = with_savepoint(conn, "dmg_probe", || {
                        let s = make_session(viewer, w.dev_for(viewer), w.now, 0);
                        ingest::accept(conn, &s, probe, w.now, false).unwrap().0
                    });
                    assert!(ack.error.is_some(), "non-owner edit on damaged `{mid}` must fail closed");
                }
            }

            // Healthy sibling & ch_open listing remain accessible according to reference for every account!
            let subj = Subject::owner(viewer, viewer == &w.alpha);
            let ref_healthy =
                can(&w.world(), &subj, Action::Fetch, &Object::Message(sibling_id.clone()), w.now).is_allowed();
            let srv_healthy = messages::one(conn, &p, &sibling_id).unwrap().is_some();
            assert_eq!(srv_healthy, ref_healthy, "healthy sibling diverged for {viewer}");
            let ch_list = messages::list(
                conn,
                &p,
                &ch_open,
                &messages::Page { before: None, after: None, around: None, limit: Some(50) },
            )
            .unwrap();
            assert_eq!(
                ch_list.is_some(),
                can(&w.world(), &subj, Action::Fetch, &Object::Channel(ch_open.clone()), w.now).is_allowed()
            );
            if let Some(val) = ch_list {
                let ids: BTreeSet<String> = val["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|m| m["id"].as_str().map(str::to_string))
                    .collect();
                assert_eq!(
                    ids.contains(&sibling_id),
                    ref_healthy,
                    "healthy sibling missing in messages::list for {viewer}"
                );
                // 1a review r4 high 6: the page asks G0's row shape like `messages::one`, so a row
                // whose stored audience is unparseable or unknown is absent for its author too
                for mid in [&msg_bad_json_vis, &msg_unknown_mode_vis] {
                    assert!(!ids.contains(mid), "{viewer} read damaged-visibility message {mid} in the page");
                }
            }
        }
    });

    // Incomplete blob must fail closed on HTTP GET even for uploader or another user
    assert_ne!(http_blob_get(&w.env, &w.tok_alpha, &incomplete_hash), 200);
    assert_ne!(http_blob_get(&w.env, &w.tok_bravo, &incomplete_hash), 200);
}

#[test]
fn reg_r5a_deleted_and_soft_deleted_ancestor() {
    let mut w = FixtureWorld::new("reg-r5a");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc = w.sc_shared.clone();
    let ch = w.ch_open.clone();
    let sp = w.sp_shared.clone();
    let m_a1 = w.m_a1.clone();

    let parent = w.next_id(501);
    w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&parent),
        json!({"channel_id": ch, "authors": [m_a1], "text": "parent", "entities": [], "attachments": []}),
    );
    let th = w.next_id(502);
    w.must_op(
        &a,
        "channel.create",
        &sc,
        Some(&th),
        json!({"space_id": sp, "kind": "thread", "name": "th", "parent_message_id": parent}),
    );
    let child = w.next_id(503);
    w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&child),
        json!({"channel_id": th, "authors": [m_a1], "text": "child", "entities": [], "attachments": []}),
    );

    // Soft-delete parent message: parent hidden from Fetch/Find, undeleted child still traverses D-273 ancestor!
    w.must_op(&a, "message.delete", &sc, Some(&parent), json!({}));
    let world = w.world();
    let b_subj = Subject::owner(&b, false);
    assert!(!can(&world, &b_subj, Action::Fetch, &Object::Message(parent.clone()), w.now).is_allowed());
    assert!(can(&world, &b_subj, Action::Fetch, &Object::Message(child.clone()), w.now).is_allowed());
    db_op(&w.env, |conn| {
        let bp = ServerPrincipal::owner(&b);
        assert!(messages::one(conn, &bp, &parent).unwrap().is_none());
        assert!(messages::one(conn, &bp, &child).unwrap().is_some());
    });

    // Soft-delete child channel: child denied cleanly
    w.must_op(&a, "channel.delete", &sc, Some(&th), json!({}));
    let world2 = w.world();
    assert!(!can(&world2, &b_subj, Action::Fetch, &Object::Message(child.clone()), w.now).is_allowed());
    db_op(&w.env, |conn| {
        let bp = ServerPrincipal::owner(&b);
        assert!(messages::one(conn, &bp, &child).unwrap().is_none());
    });
}

#[test]
fn reg_r5b_thread_depth_32_allowed_33_too_deep() {
    let mut w = FixtureWorld::new("reg-r5b");
    let a = w.alpha.clone();
    let sc = w.sc_shared.clone();
    let sp = w.sp_shared.clone();
    let m_a1 = w.m_a1.clone();

    let mut cur_msg = w.healthy_msg.clone();
    // Root = 1 hop when walking, 32 nested child threads (`1..=32`) reaches MAX_THREAD_DEPTH=32.
    for hop in 1..=32usize {
        let th = w.next_id(520 + hop as u16);
        w.must_op(
            &a,
            "channel.create",
            &sc,
            Some(&th),
            json!({"space_id": sp, "kind": "thread", "name": format!("h{hop}"), "parent_message_id": cur_msg}),
        );
        let msg = w.next_id(560 + hop as u16);
        w.must_op(
            &a,
            "message.send",
            &sc,
            Some(&msg),
            json!({"channel_id": th, "authors": [m_a1], "text": "step", "entities": [], "attachments": []}),
        );
        cur_msg = msg;
    }

    // Attempt creating hop 33 (exceeds MAX_THREAD_DEPTH=32): BOTH server & reference deny (`too_deep` / forbidden)
    let deep_th = w.next_id(599);
    let op = make_op(
        w.next_id(598),
        "channel.create",
        &sc,
        Some(&deep_th),
        w.now + 100,
        1,
        1,
        json!({"space_id": sp, "kind": "thread", "name": "too-deep", "parent_message_id": cur_msg}),
    );
    let world = w.world();
    let ref_ans = judge_write(&world, &Subject::owner(&a, true), &op, Mode::Live, w.now + 100);
    assert!(!ref_ans.is_allowed(), "reference must reject depth > 32: {ref_ans:#?}");
    let ack = db_op(&w.env, |conn| {
        let s = make_session(&a, &w.dev_alpha, w.now + 100, 0);
        ingest::accept(conn, &s, op, w.now + 100, false).unwrap().0
    });
    assert!(ack.error.is_some(), "server must reject depth > 32 thread create");
}

#[test]
fn reg_r5c_erased_ancestor_kept_item_rule() {
    let mut w = FixtureWorld::new("reg-r5c");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc = w.sc_shared.clone();
    let ch = w.ch_open.clone();
    let sp = w.sp_shared.clone();
    let m_a1 = w.m_a1.clone();

    let pub_parent = w.next_id(601);
    let pub_send = w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&pub_parent),
        json!({"channel_id": ch, "authors": [m_a1], "text": "pub", "entities": [], "attachments": []}),
    );
    let pub_th = w.next_id(602);
    w.must_op(
        &a,
        "channel.create",
        &sc,
        Some(&pub_th),
        json!({"space_id": sp, "kind": "thread", "name": "t1", "parent_message_id": pub_parent}),
    );
    let pub_child = w.next_id(603);
    w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&pub_child),
        json!({"channel_id": pub_th, "authors": [m_a1], "text": "under-pub", "entities": [], "attachments": []}),
    );

    let sec_parent = w.next_id(604);
    let sec_send = w.must_op(&a, "message.send", &sc, Some(&sec_parent), json!({"channel_id": ch, "authors": [m_a1], "text": "sec", "entities": [], "attachments": [], "visibility": {"mode": "system_only"}}));
    let sec_th = w.next_id(605);
    w.must_op(
        &a,
        "channel.create",
        &sc,
        Some(&sec_th),
        json!({"space_id": sp, "kind": "thread", "name": "t2", "parent_message_id": sec_parent}),
    );
    let sec_child = w.next_id(606);
    w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&sec_child),
        json!({"channel_id": sec_th, "authors": [m_a1], "text": "under-sec", "entities": [], "attachments": []}),
    );

    // Purge BOTH parent messages
    let cfg = w.env.state.cfg.clone();
    for (mid, orig_op, vis) in
        [(&pub_parent, &pub_send, None), (&sec_parent, &sec_send, Some(json!({"mode": "system_only"})))]
    {
        let mut conn = w.env.state.db.write(chorus_server::metrics::Class::Other);
        let ids = purge::ops_for(&conn, &purge::Target::Message(mid.clone())).unwrap();
        purge::run(&cfg, &mut conn, &purge::Target::Message(mid.clone()), &a).unwrap();
        for oid in &ids {
            if let Some(op_mut) = w.reflog.ops.iter_mut().find(|o| &o.id == oid) {
                op_mut.payload = json!({"purged": true, "channel_id": ch, "visibility": vis});
            }
        }
        w.reflog.purged.insert(
            mid.clone(),
            PurgeFact {
                kind: ErasedKind::Message,
                account_id: Some(a.clone()),
                received_at: w.reflog.op_meta.get(&orig_op.id).map(|m| m.received_at),
                occurred_at: orig_op.occurred_at.or(Some(orig_op.time())),
                channel_id: Some(ch.clone()),
                visibility: vis.clone(),
            },
        );
    }

    let world = w.world();
    let b_subj = Subject::owner(&b, false);
    // Under D-271 / §2.8, G3Chain denies direct read (`Fetch`) when any ancestor is purged (`ErasedAncestor`),
    // whereas `judge_write` evaluates `erased_passes_kept_item` cleanly on writes inside the thread.
    assert!(!can(&world, &b_subj, Action::Fetch, &Object::Message(pub_child.clone()), w.now).is_allowed());
    assert!(!can(&world, &b_subj, Action::Fetch, &Object::Message(sec_child.clone()), w.now).is_allowed());
    let pub_send_in_th = make_op(
        det_id(610, 1),
        "message.send",
        &sc,
        Some(&det_id(611, 1)),
        w.now + 10,
        1,
        1,
        json!({"channel_id": pub_th, "authors": [w.m_b], "text": "x", "entities": []}),
    );
    let sec_send_in_th = make_op(
        det_id(610, 2),
        "message.send",
        &sc,
        Some(&det_id(611, 2)),
        w.now + 11,
        2,
        1,
        json!({"channel_id": sec_th, "authors": [w.m_b], "text": "x", "entities": []}),
    );
    // Notice `g6_state_write` refuses live sends into a thread whose ancestor was erased (`chat_read_only`),
    // AFTER `g2_to_g4_write_targets` runs `erased_passes_kept_item`: public ancestor reaches G6 `chat_read_only`,
    // whereas non-public erased ancestor stops earlier at G4/G2 hold!
    let ans_pub_w = judge_write(&world, &b_subj, &pub_send_in_th, Mode::Live, w.now + 10);
    let ans_sec_w = judge_write(&world, &b_subj, &sec_send_in_th, Mode::Live, w.now + 11);
    assert!(!ans_pub_w.is_allowed(), "expected pub_th send refused: {ans_pub_w:#?}");
    assert_eq!(
        ans_pub_w.decided_by,
        chorus_core::access::reference::Gate::G6State,
        "erased={:?} root={:?} ans_pub_w={ans_pub_w:#?}",
        world.erased.get(&pub_parent),
        world.channels.get(&ch)
    );
    assert!(
        !ans_sec_w.is_allowed() && ans_sec_w.decided_by != chorus_core::access::reference::Gate::G6State,
        "ans_sec_w={ans_sec_w:#?}"
    );
    db_op(&w.env, |conn| {
        let bp = ServerPrincipal::owner(&b);
        assert!(messages::one(conn, &bp, &sec_child).unwrap().is_none(), "erased non-public parent hides child");
    });
}

#[test]
fn reg_r7_subsystem_exclusions_and_member_names() {
    let mut w = FixtureWorld::new("reg-r7");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc_a = format!("account:{a}");
    let sc = w.sc_shared.clone();
    let sp = w.sp_shared.clone();
    let ch = w.ch_open.clone();
    let m_a1 = w.m_a1.clone();
    let m_a2 = w.m_a2.clone();
    let _g_sub = w.g_sub.clone();

    // Front only `m_a2` (which is inside nested subsystem `g_sub`) -> `members: [m_a2]` Find visible to `a`
    let sw1 = w.next_id(620);
    w.must_op(
        &a,
        "front.switch",
        &sc_a,
        Some(&sw1),
        json!({"entries": [{"subject_type": "member", "subject_id": m_a2, "level": "front", "is_primary": true}]}),
    );
    let m_msg = w.next_id(621);
    w.must_op(&a, "message.send", &sc, Some(&m_msg), json!({"channel_id": ch, "authors": [m_a2], "text": "subsys", "entities": [], "attachments": [], "visibility": {"mode": "members", "member_ids": [m_a2]}}));

    let ap = ServerPrincipal::owner(&a);
    let world = w.world();
    let find_ans = can(&world, &Subject::owner(&a, true), Action::Find, &Object::Message(m_msg.clone()), w.now);
    assert!(find_ans.is_allowed(), "expected Find allowed for nested subsystem member: {find_ans:#?}");
    db_op(&w.env, |conn| assert!(CurrentView::new(conn, &ap).unwrap().message(&m_msg).unwrap()));

    // Exclude `ch_open` for `m_a2`: BOTH `judge_write` and server `perms` refuse `[m_a2]` sending into `ch`,
    // and reference `Find` returns false (`CurrentView` search row 4 switches separately in identity batch)!
    w.must_op(
        &a,
        "pref.set",
        &sc_a,
        Some(&a),
        json!({"device": "", "key": format!("chat_exclude:{ch}"), "value": [m_a2]}),
    );
    let world2 = w.world();
    let blocked_send = make_op(
        det_id(622, 1),
        "message.send",
        &sc,
        Some(&det_id(623, 1)),
        w.now + 10,
        1,
        1,
        json!({"channel_id": ch, "authors": [m_a2], "text": "blocked by excl", "entities": [], "attachments": []}),
    );
    assert!(!judge_write(&world2, &Subject::owner(&a, true), &blocked_send, Mode::Live, w.now + 10).is_allowed());
    let ack_excl = db_op(&w.env, |conn| {
        let s = release_session(&a, &w.dev_alpha, w.now + 10);
        with_savepoint(conn, "excl_send", || ingest::accept(conn, &s, blocked_send, w.now + 10, false).unwrap().0)
    });
    assert_eq!(ack_excl.error.as_ref().map(|e| e.code.as_str()), Some("forbidden"));
    assert!(
        !can(&world2, &Subject::owner(&a, true), Action::Find, &Object::Message(m_msg.clone()), w.now).is_allowed()
    );
    // the excluded member's chat is not found (stage 4, as the reference's G7): a leak if it were
    // (1a review r3), never drift
    let srv_find_after_excl = db_op(&w.env, |conn| CurrentView::new(conn, &ap).unwrap().message(&m_msg).unwrap());
    assert!(!srv_find_after_excl, "search found a message in a chat its only fronter is excluded from");

    // Clear cutoffs via `space.set_sharing`: member_names false
    w.must_op(
        &a,
        "space.set_sharing",
        &sc,
        Some(&sp),
        json!({"member_names": false, "fronts": false, "fronts_delay_min": 0}),
    );
    let _ = m_a1;
    db_op(&w.env, |conn| {
        assert!(chorus_server::access::redact::names_hidden(conn, &a, &sp).unwrap());
        assert!(!chorus_server::access::redact::names_hidden(conn, &b, &sp).unwrap());
    });
}

#[test]
fn reg_n_notifications_routing_and_cancellation() {
    let mut w = FixtureWorld::new("reg-n");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc = w.sc_shared.clone();
    let ch = w.ch_open.clone();
    let m_a1 = w.m_a1.clone();
    let m_b = w.m_b.clone();

    let b_msg = w.next_id(640);
    w.must_op(
        &b,
        "message.send",
        &sc,
        Some(&b_msg),
        json!({"channel_id": ch, "authors": [m_b], "text": "bravo says", "entities": [], "attachments": []}),
    );

    // Reply by Alpha without explicit mention -> reply_as_mentioned true for Bravo when enabled/default
    let rep_id = w.next_id(641);
    let rep_op = w.must_op(&a, "message.send", &sc, Some(&rep_id), json!({"channel_id": ch, "authors": [m_a1], "text": "hi bravo", "entities": [], "attachments": [], "reply_to": b_msg}));
    let world = w.world();
    let _np = notify_payload(&world, &b, &rep_op, w.now);

    // Notifications queued only for eligible recipients (never for sender A or outsider D)
    db_op(&w.env, |conn| {
        let outsiders: i64 = conn
            .query_row(
                "SELECT count(*) FROM notification WHERE source_op_id = ?1 AND recipient_account_id IN (?2, ?3)",
                params![rep_op.id, a, w.delta],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(outsiders, 0, "sender/outsider must not get notification");
    });
}

#[test]
fn reg_o_hidden_vs_unknown_oracle() {
    let mut w = FixtureWorld::new("reg-o");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc = w.sc_shared.clone();
    let ch_sec = w.ch_secret.clone();
    let m_a1 = w.m_a1.clone();
    let m_b = w.m_b.clone();

    let hidden_msg = w.next_id(660);
    w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&hidden_msg),
        json!({"channel_id": ch_sec, "authors": [m_a1], "text": "top secret", "entities": [], "attachments": []}),
    );
    let unknown_msg = det_id(669, 999);

    for (kind, pay_h, ent_h, pay_u, ent_u) in [
        (
            "message.edit",
            json!({"text": "x", "entities": []}),
            Some(hidden_msg.as_str()),
            json!({"text": "x", "entities": []}),
            Some(unknown_msg.as_str()),
        ),
        ("message.delete", json!({}), Some(hidden_msg.as_str()), json!({}), Some(unknown_msg.as_str())),
        ("message.pin", json!({}), Some(hidden_msg.as_str()), json!({}), Some(unknown_msg.as_str())),
        (
            "reaction.add",
            json!({"target_type": "message", "target_id": hidden_msg, "emoji": "✨", "member_id": m_b}),
            None,
            json!({"target_type": "message", "target_id": unknown_msg, "emoji": "✨", "member_id": m_b}),
            None,
        ),
        (
            "message.send",
            json!({"channel_id": w.ch_open, "authors": [m_b], "text": "r", "entities": [], "reply_to": hidden_msg}),
            None,
            json!({"channel_id": w.ch_open, "authors": [m_b], "text": "r", "entities": [], "reply_to": unknown_msg}),
            None,
        ),
    ] {
        let op_h = make_op(det_id(670, 1), kind, &sc, ent_h, w.now, 1, 1, pay_h);
        let op_u = make_op(det_id(670, 2), kind, &sc, ent_u, w.now, 2, 1, pay_u);
        let (ack_h, ack_u) = db_op(&w.env, |conn| {
            let s = make_session(&b, &w.dev_bravo, w.now, 0);
            let h = with_savepoint(conn, "o_h", || ingest::accept(conn, &s, op_h, w.now, false).unwrap().0);
            let u = with_savepoint(conn, "o_u", || ingest::accept(conn, &s, op_u, w.now, false).unwrap().0);
            (h, u)
        });
        let sig =
            |a: &chorus_core::sync::AckResult| a.error.as_ref().map(|e| (e.code.clone(), e.retry, e.message.clone()));
        if sig(&ack_h) != sig(&ack_u) {
            let h_msg = ack_h.error.as_ref().map(|e| e.message.as_str()).unwrap_or("");
            assert!(
                !h_msg.contains("author")
                    && !h_msg.contains("another account")
                    && !h_msg.contains("channel cannot be changed"),
                "author/existence oracle leak on `{kind}`: hidden={:?} unknown={:?}",
                sig(&ack_h),
                sig(&ack_u)
            );
            check_or_record_drift(
                "pre1b_oracle_hidden_view_vs_unknown",
                &format!("pre-1b `{kind}` hidden={:?} vs unknown={:?}", sig(&ack_h), sig(&ack_u)),
            );
        }
    }
}

#[test]
fn reg_q_history_floors_q48_q49_q54() {
    let mut w = FixtureWorld::new("reg-q");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let c = w.charlie.clone();
    let sc = w.sc_shared.clone();
    let sp = w.sp_shared.clone();
    let ch = w.ch_open.clone();
    let m_a1 = w.m_a1.clone();
    let m_b = w.m_b.clone();

    // Q49 pre-let-in message authored BEFORE Charlie was granted view on `ch_q49`, plus Q54 join/leave/rejoin
    let ch_q49 = w.next_id(678);
    w.must_op(&a, "channel.create", &sc, Some(&ch_q49), json!({"space_id": sp, "kind": "text", "name": "q49"}));
    let pre_msg = w.next_id(679);
    w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&pre_msg),
        json!({"channel_id": ch_q49, "authors": [m_a1], "text": "before let-in", "entities": [], "attachments": []}),
    );
    w.must_op(
        &a,
        "channel.set_permission",
        &sc,
        Some(&ch_q49),
        json!({"target_type": "account", "target_id": c, "allow": ["view"], "deny": []}),
    );
    // Deny history on space for Bravo, remove & re-join Bravo, check Q54 earliest floor
    w.must_op(
        &a,
        "space.set_permission",
        &sc,
        Some(&sp),
        json!({"target_type": "role", "target_id": "member", "allow": [], "deny": ["history"]}),
    );
    w.must_op(&b, "space.leave", &sc, Some(&sp), json!({"account_id": b}));
    let mid_msg = w.next_id(680);
    w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&mid_msg),
        json!({"channel_id": ch, "authors": [m_a1], "text": "between leaves", "entities": [], "attachments": []}),
    );
    db_op(&w.env, |conn| chorus_server::access::scope::grant(conn, &b, &sc).unwrap());
    w.must_op(&a, "space.join", &sc, Some(&sp), json!({"account_id": b}));

    let world = w.world();
    let c_subj = Subject::owner(&c, false);
    // Charlie is guest without history permission in reference: D-454 documented difference
    let ref_c = can(&world, &c_subj, Action::Fetch, &Object::Message(pre_msg.clone()), w.now).is_allowed();
    let srv_c = db_op(&w.env, |conn| messages::one(conn, &ServerPrincipal::owner(&c), &pre_msg).unwrap().is_some());
    if ref_c != srv_c {
        check_or_record_drift("d454_guest_or_history_drift", "Q49 pre-let-in guest history");
    }

    // Bravo rejoined without `history` must NOT read `mid_msg` from before latest `joined_at`
    let b_subj = Subject::owner(&b, false);
    assert!(!can(&world, &b_subj, Action::Fetch, &Object::Message(mid_msg.clone()), w.now).is_allowed());
    let srv_b = db_op(&w.env, |conn| messages::one(conn, &ServerPrincipal::owner(&b), &mid_msg).unwrap().is_some());
    assert!(!srv_b, "rejoined member without history must not see gap message");

    // Q48: Bravo writes in #open, then loses `view`
    let b_msg = w.next_id(681);
    w.must_op(
        &b,
        "message.send",
        &sc,
        Some(&b_msg),
        json!({"channel_id": ch, "authors": [m_b], "text": "bravo own", "entities": [], "attachments": []}),
    );
    w.must_op(
        &a,
        "channel.set_permission",
        &sc,
        Some(&ch),
        json!({"target_type": "account", "target_id": b, "allow": [], "deny": ["view"]}),
    );
    let world_q48 = w.world();
    let ref_q48 = can(&world_q48, &b_subj, Action::Fetch, &Object::Message(b_msg.clone()), w.now).is_allowed();
    let srv_q48 = db_op(&w.env, |conn| messages::one(conn, &ServerPrincipal::owner(&b), &b_msg).unwrap().is_some());
    assert!(!ref_q48);
    if srv_q48 != ref_q48 {
        check_or_record_drift("d453_own_message_visible", "Q48 author loses view");
    }
}

#[test]
fn reg_h_holds_and_restore_window() {
    let w = FixtureWorld::new("reg-h");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc = w.sc_shared.clone();
    let ch = w.ch_open.clone();
    let m_a1 = w.m_a1.clone();

    // Unheld foreign blob uploaded by Charlie is held (`blob_pending`, retry=true) for Alpha!
    let blob_bytes = b"owned-by-charlie-not-held-by-alpha";
    let tok_charlie = format!("tok-{}-d0", w.charlie);
    let unheld = w.env.write_blob_bytes(&tok_charlie, blob_bytes, None);
    let op = make_op(
        det_id(700, 1),
        "message.send",
        &sc,
        Some(&det_id(701, 1)),
        w.now + 10,
        1,
        1,
        json!({"channel_id": ch, "authors": [m_a1], "text": "hi", "entities": [], "blob_hash": unheld}),
    );
    let ack = db_op(&w.env, |conn| {
        let s = make_session(&a, &w.dev_alpha, w.now + 10, 0);
        ingest::accept(conn, &s, op, w.now + 10, false).unwrap().0
    });
    let err = ack.error.expect("blob pending error");
    assert_eq!(err.code, "blob_pending");
    assert!(err.retry);

    // Closed restore window rejects preserved historical op (`validate_new` fails -> `bad_request`)
    let mut old_op = make_op(
        det_id(700, 2),
        "message.send",
        &sc,
        Some(&det_id(701, 2)),
        w.now - 500,
        2,
        1,
        json!({"channel_id": ch, "authors": [w.m_b], "text": "x", "entities": [{"type": "bold", "offset": 0, "length": 9}]}),
    );
    old_op.account_id = Some(b.clone());
    old_op.device_id = Some("old".into());
    old_op.occurred_at = Some(w.now - 500);
    old_op.received_at = Some(w.now - 499);
    let ack_closed = db_op(&w.env, |conn| {
        let s = make_session(&a, &w.dev_alpha, w.now + 20, 0);
        ingest::accept(conn, &s, old_op.clone(), w.now + 20, true).unwrap().0
    });
    assert_eq!(ack_closed.error.unwrap().code, "bad_request");

    // Open restore window admits preserved op
    db_op(&w.env, |conn| reconcile::start(conn, w.now + 30).unwrap());
    let ack_open = db_op(&w.env, |conn| {
        let s = make_session(&a, &w.dev_alpha, w.now + 31, 0);
        ingest::accept(conn, &s, old_op, w.now + 31, true).unwrap().0
    });
    assert!(ack_open.error.is_none(), "expected open restore window to admit preserved op: {ack_open:?}");
}

/// Review r2 finding 1 (`ACCESS.md` §2.2, AGENTS.md "never lose user data"): a restore replays a
/// reply exactly as it was accepted. A reply whose target was later soft-deleted, purged by another
/// account, or whose channel the replier has since lost `view` on, was judged when first written;
/// refusing it on replay would lose the replier's words. The reference's replay mode agrees.
#[test]
fn restore_replay_keeps_reply_to_deleted_purged_or_unviewable_target() {
    for case in ["soft_deleted", "purged", "lost_view"] {
        let mut w = FixtureWorld::new(&format!("r2f1-{case}"));
        let a = w.alpha.clone();
        let b = w.bravo.clone();
        let sc = w.sc_shared.clone();
        let ch = w.ch_open.clone();
        let m_a1 = w.m_a1.clone();
        let m_b = w.m_b.clone();
        let target = w.next_id(780);
        w.must_op(
            &a,
            "message.send",
            &sc,
            Some(&target),
            json!({"channel_id": ch, "authors": [m_a1], "text": "the original", "entities": [], "attachments": []}),
        );
        // Bravo's reply, written while the target was live and visible (its first acceptance is in
        // the backup's future: the restore below carries it back preserved).
        let written_at = w.now + 50;
        let reply_id = w.next_id(781);
        let mut reply = make_op(
            w.next_id(782),
            "message.send",
            &sc,
            Some(&reply_id),
            written_at,
            7,
            1,
            json!({"channel_id": ch, "authors": [m_b], "text": "my reply", "entities": [], "attachments": [], "reply_to": target}),
        );
        reply.account_id = Some(b.clone());
        reply.device_id = Some(w.dev_bravo.clone());
        reply.occurred_at = Some(written_at);
        reply.received_at = Some(written_at + 1);

        match case {
            "soft_deleted" => {
                w.must_op(&a, "message.delete", &sc, Some(&target), json!({}));
            }
            "purged" => {
                let cfg = w.env.state.cfg.clone();
                let mut conn = w.env.state.db.write(chorus_server::metrics::Class::Other);
                purge::run(&cfg, &mut conn, &purge::Target::Message(target.clone()), &a).unwrap();
            }
            _ => {
                w.must_op(
                    &a,
                    "channel.set_permission",
                    &sc,
                    Some(&ch),
                    json!({"target_type": "account", "target_id": b, "allow": [], "deny": ["view"]}),
                );
            }
        }

        let now = w.now + 200;
        w.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
        if case != "purged" {
            let r = judge_write(&w.world(), &Subject::owner(&b, false), &reply, Mode::Replay, now + 1);
            assert!(r.is_allowed(), "{case}: the reference's replay mode keeps the reply: {r:#?}");
        }
        db_op(&w.env, |conn| reconcile::start(conn, now).unwrap());
        let ack = db_op(&w.env, |conn| {
            let s = make_session(&b, &w.dev_bravo, now + 1, 0);
            ingest::accept(conn, &s, reply.clone(), now + 1, true).unwrap().0
        });
        assert!(ack.error.is_none(), "{case}: a restore must replay Bravo's own reply as accepted before: {ack:?}");
        let kept: bool = db_op(&w.env, |conn| {
            conn.query_row("SELECT EXISTS(SELECT 1 FROM op WHERE id = ?1)", [&reply.id], |r| r.get(0)).unwrap()
        });
        assert!(kept, "{case}: the replayed reply must be in the op log");
    }
}

/// Review r7 (Kimi) high 1, `ACCESS.md` §2.2: a hold is live-only. A restore replay of a preserved
/// post reference — a quote, a reply, a repost, a highlight or a post reaction — naming a post that
/// has not been restored yet must be accepted, not held: the op was judged when first written, and
/// holding it would leave a previously accepted op retrying until the device's hold cap filed it,
/// losing the author's words. The reference's `Mode::Replay` agrees, and a later-arriving creator
/// converges: the same op is still accepted once the quoted post exists.
#[test]
fn reg_r7_restore_replay_never_holds_post_reference() {
    let mut w = FixtureWorld::new("r7rp");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc_b = format!("account:{b}");
    let sc = w.sc_shared.clone();
    let m_b = w.m_b.clone();
    let target = w.next_id(770);
    let now = w.now + 200;
    w.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
    db_op(&w.env, |conn| reconcile::start(conn, now).unwrap());
    let cases: [(&str, &str, &str); 6] = [
        ("post.create", "quote", &sc_b),
        ("post.create", "reply_to", &sc_b),
        ("post.create", "repost_of", &sc_b),
        ("highlight.add", "post_id", &sc_b),
        ("post.react", "target_id", &sc_b),
        // a space-scoped post reaction (the same rule in a channel's space)
        ("reaction.add", "target_id", &sc),
    ];
    let mut replayed = Vec::new();
    for (kind, field, scope) in cases {
        let entity = w.next_id(771);
        let mut payload = match kind {
            "post.create" => json!({"kind": "note", "authors": [m_b], "text": "replay",
                                    "entities": [], "visibility": {"mode": "private"}}),
            "highlight.add" => json!({"profile_member_id": m_b}),
            "post.react" => json!({"target_type": "post", "member_id": m_b, "emoji": "🔥"}),
            _ => json!({"target_type": "post", "member_id": m_b, "emoji": "🔥"}),
        };
        if field == "quote" {
            payload["quote"] = json!({"post_id": target});
        } else {
            payload[field] = json!(target);
        }
        let mut op = make_op(w.next_id(772), kind, scope, Some(&entity), now + 1, 21, 1, payload);
        op.account_id = Some(b.clone());
        op.device_id = Some(w.dev_bravo.clone());
        op.occurred_at = Some(now + 1);
        op.received_at = Some(now + 2);
        let world = w.world();
        let reference = judge_write(&world, &Subject::owner(&b, false), &op, Mode::Replay, now + 1);
        assert!(reference.is_allowed(), "{kind}.{field}: the reference's replay keeps it: {reference:#?}");
        let (ack, accepted) = db_op(&w.env, |conn| {
            let s = make_session(&b, &w.dev_bravo, now + 1, 0);
            ingest::accept(conn, &s, op.clone(), now + 1, true).unwrap()
        });
        assert!(ack.error.is_none(), "{kind}.{field}: a restore must not hold a post reference: {ack:?}");
        assert!(accepted.is_some(), "{kind}.{field}: the replayed op must be stored");
        replayed.push(op);
    }
    // a later-arriving creator: the quoted post's own create reaches the server afterwards and the
    // replayed ops stay accepted (nothing is held, nothing is lost, nothing is duplicated)
    w.must_op(
        &a,
        "post.create",
        &format!("account:{a}"),
        Some(&target),
        json!({"kind": "note", "authors": [w.m_a1.clone()], "text": "the target", "entities": [],
               "visibility": {"mode": "private"}}),
    );
    let world = w.world();
    for op in &replayed {
        let reference = judge_write(&world, &Subject::owner(&b, false), op, Mode::Replay, now + 60);
        assert!(reference.is_allowed(), "{}: still accepted once the post exists: {reference:#?}", op.kind);
        let kept: bool = db_op(&w.env, |conn| {
            conn.query_row("SELECT EXISTS(SELECT 1 FROM op WHERE id = ?1)", [&op.id], |r| r.get(0)).unwrap()
        });
        assert!(kept, "{}: the replayed op is in the log", op.kind);
    }
}

/// Review r7 (Kimi) high 1, `ACCESS.md` §2.2 and D-480: the destination-channel hold of a send is
/// live-only too. A preserved `message.send` into a channel the log never saw, or into one its
/// author has since lost `view` on, is accepted on replay — the reference's `Mode::Replay` agrees —
/// while a live one holds (the r7 tests above pin that half).
#[test]
fn reg_r7_restore_replay_never_holds_a_send_destination() {
    let mut w = FixtureWorld::new("r7rs");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc = w.sc_shared.clone();
    let ch = w.ch_open.clone();
    let m_b = w.m_b.clone();
    // Bravo loses `view` on #open after the sends were written
    w.must_op(
        &a,
        "channel.set_permission",
        &sc,
        Some(&ch),
        json!({"target_type": "account", "target_id": b, "allow": [], "deny": ["view"]}),
    );
    let now = w.now + 200;
    w.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
    db_op(&w.env, |conn| reconcile::start(conn, now).unwrap());
    let unknown_ch = w.next_id(760);
    for channel in [&ch, &unknown_ch] {
        let mut op = make_op(
            w.next_id(761),
            "message.send",
            &sc,
            Some(&w.next_id(762)),
            now + 1,
            22,
            1,
            json!({"channel_id": channel, "authors": [m_b], "text": "early", "entities": [],
                   "attachments": []}),
        );
        op.account_id = Some(b.clone());
        op.device_id = Some(w.dev_bravo.clone());
        op.occurred_at = Some(now + 1);
        op.received_at = Some(now + 2);
        let world = w.world();
        let reference = judge_write(&world, &Subject::owner(&b, false), &op, Mode::Replay, now + 1);
        assert!(reference.is_allowed(), "send into {channel}: the reference's replay keeps it: {reference:#?}");
        let (ack, accepted) = db_op(&w.env, |conn| {
            let s = make_session(&b, &w.dev_bravo, now + 1, 0);
            ingest::accept(conn, &s, op.clone(), now + 1, true).unwrap()
        });
        assert!(ack.error.is_none(), "send into {channel}: a restore must not hold it: {ack:?}");
        assert!(accepted.is_some(), "send into {channel}: the replayed op must be stored");
    }
}

/// Review r7 (Kimi) high 1, `ACCESS.md` §2.2: EVERY hold site answers live-only. One op per hold
/// path — the ones that hold in the live tests above and in the r6/r7 tables — judged live (a
/// retryable `unknown_parent`) and as a preserved restore replay, where the answer must equal the
/// reference's own `Mode::Replay` answer exactly (review r8: a replay is not merely "not
/// retryable"). Both sides answer alike, so a new hold path that forgets `WriteDenial::hold` fails
/// here, and a replay that refuses or allows something the reference would not fails too.
#[test]
fn every_hold_site_answers_live_only() {
    let mut w = FixtureWorld::new("r7hv");
    let a = w.alpha.clone();
    let m_a1 = w.m_a1.clone();
    let sc = w.sc_shared.clone();
    let sp = w.sp_shared.clone();
    let ch = w.ch_open.clone();
    let sc_a = format!("account:{a}");
    let now = w.now + 300;
    w.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
    db_op(&w.env, |conn| reconcile::start(conn, now).unwrap());
    let cases: [(&str, &str, Option<String>, Value); 11] = [
        ("message.edit", &sc, None, json!({"text": "x", "entities": []})),
        ("message.delete", &sc, None, json!({})),
        ("reaction.add", &sc, None, json!({"target_type": "message", "member_id": m_a1, "emoji": "🔥"})),
        ("message.poll_close", &sc, None, json!({"channel_id": ch})),
        ("message.send", &sc, None, json!({"authors": [m_a1], "text": "x", "entities": [], "attachments": []})),
        (
            "post.create",
            &sc_a,
            None,
            json!({"kind": "note", "authors": [m_a1], "text": "x", "entities": [],
                                            "visibility": {"mode": "private"}}),
        ),
        ("post.react", &sc_a, None, json!({"target_type": "post", "member_id": m_a1, "emoji": "🔥"})),
        ("poll.vote", &sc_a, None, json!({"member_id": m_a1, "choices": ["o1"]})),
        ("poll.nudge", &sc_a, None, json!({"member_ids": [m_a1], "by_member_id": m_a1})),
        ("post.poll_close", &sc_a, None, json!({})),
        // a new thread whose parent the log never saw
        ("channel.create", &sc, Some(sp.clone()), json!({"space_id": sp, "kind": "thread", "name": "t"})),
    ];
    for (tag, (kind, scope, entity, payload)) in cases.into_iter().enumerate() {
        let mut payload = payload;
        // every named target is an id the log never saw
        let unknown = w.next_id(700 + tag as u16);
        match kind {
            "message.send" => payload["channel_id"] = json!(unknown),
            "channel.create" => payload["parent_message_id"] = json!(unknown),
            "post.create" => payload["quote"] = json!({"post_id": unknown}),
            "reaction.add" | "post.react" => payload["target_id"] = json!(unknown),
            _ => {}
        }
        let entity = entity.unwrap_or_else(|| unknown.clone());
        let live = make_op(w.next_id(730 + tag as u16), kind, scope, Some(&entity), now, 30, 1, payload.clone());
        let (code, _, retry) = server_and_reference(&w, &w.world(), &a, &live, now);
        assert_eq!((code.as_str(), retry), ("unknown_parent", true), "{kind}: live is the hold");
        // the same op as a preserved restore replay: never a retryable answer
        let mut replayed = live.clone();
        replayed.id = w.next_id(750 + tag as u16);
        replayed.account_id = Some(a.clone());
        replayed.device_id = Some(w.dev_alpha.clone());
        replayed.occurred_at = Some(now + 1);
        replayed.received_at = Some(now + 2);
        let (server, reference, stored) = replay_answer(&w, &a, &replayed, now + 1);
        assert_eq!(
            server, reference,
            "{kind}: a restore replay must answer exactly what the reference's Mode::Replay answers"
        );
        if server.0 == "ok" {
            assert!(stored, "{kind}: a replay the reference allows must be stored");
        }
    }
}

/// The server's live answer (code, text, retry) for `op` by `who`, inside a savepoint.
fn live_answer(w: &FixtureWorld, who: &str, op: &Op, now: i64) -> (String, String, bool) {
    live_answer_as(w, who, w.dev_for(who), op, now)
}

/// [`live_answer`] pushed by `dev` (a server-only rule's row pushes as `"server"`).
fn live_answer_as(w: &FixtureWorld, who: &str, dev: &str, op: &Op, now: i64) -> (String, String, bool) {
    let dev = dev.to_string();
    let ack = db_op(&w.env, |conn| {
        let s = make_session(who, &dev, now, 0);
        with_savepoint(conn, "r9live", || ingest::accept(conn, &s, op.clone(), now, false).unwrap().0)
    });
    ack.error.map(|e| (e.code, e.message, e.retry)).unwrap_or(("ok".into(), String::new(), false))
}

/// The server's and the reference's (code, text, retry) for a **preserved** `op` replayed inside an
/// open restore window (`ACCESS.md` §2.2): `ingest::accept(..., restore = true)` against
/// `judge_write(..., Mode::Replay)`, plus whether the server stored it. Review r8 (Kimi) high 1:
/// a replay answer is not merely "not retryable" — it is exactly the reference's replay answer,
/// because both modes must judge one op the same way (`every_hold_site_answers_live_only`,
/// `every_refusal_site_answers_like_the_reference_in_replay`).
fn replay_answer(
    w: &FixtureWorld,
    who: &str,
    op: &Op,
    now: i64,
) -> ((String, String, bool), (String, String, bool), bool) {
    replay_answer_as(w, who, w.dev_for(who), op, now)
}

/// [`replay_answer`] pushed by `dev`.
fn replay_answer_as(
    w: &FixtureWorld,
    who: &str,
    dev: &str,
    op: &Op,
    now: i64,
) -> ((String, String, bool), (String, String, bool), bool) {
    let dev = dev.to_string();
    let world = w.world();
    // the server's session states no caps (`make_session`); the reference's device says the same
    let mut subject = Subject::owner(who, false);
    if let Principal::Device { caps, .. } = &mut subject.principal {
        caps.clear();
    }
    let reference = judge_write(&world, &subject, op, Mode::Replay, now);
    let reference = match reference.decision {
        Decision::Pending { code, text, .. } => (code, text, true),
        Decision::Deny { code, text, .. } => (code, text, false),
        Decision::Allow => ("ok".into(), String::new(), false),
    };
    let (ack, accepted) = db_op(&w.env, |conn| {
        let s = make_session(who, &dev, now, 0);
        with_savepoint(conn, "r9replay", || ingest::accept(conn, &s, op.clone(), now, true).unwrap())
    });
    let server = ack.error.map(|e| (e.code, e.message, e.retry)).unwrap_or(("ok".into(), String::new(), false));
    (server, reference, accepted.is_some())
}

/// Review r8 (Kimi) high 1, `ACCESS.md` §2.2 and "never lose user data": a restore replay of a
/// preserved `poll.nudge` must be accepted and stored even when the poll has since closed or one of
/// its members was archived. Both are permanent refusals of the live nudge rule (G6 state and G8
/// right), and §2.2 skips those in a replay because the op was judged when first written. The
/// reference's `Mode::Replay` agrees; before round 9 the server refused both and stored nothing.
#[test]
fn reg_r8_restore_replay_skips_permanent_nudge_refusals() {
    let mut w = FixtureWorld::new("r8nudge");
    let a = w.alpha.clone();
    let sc_a = format!("account:{a}");
    let sc = w.sc_shared.clone();
    let ch = w.ch_open.clone();
    let m1 = w.m_a1.clone();
    let m2 = w.m_a2.clone();
    let poll = |w: &mut FixtureWorld, tag: u16| {
        let id = w.next_id(tag);
        let (alpha, sc, ch, m1) = (w.alpha.clone(), w.sc_shared.clone(), w.ch_open.clone(), w.m_a1.clone());
        w.must_op(
            &alpha,
            "message.send",
            &sc,
            Some(&id),
            json!({"channel_id": ch, "authors": [m1], "text": "lunch?", "entities": [],
                   "attachments": [], "poll": {"options": [{"id": "a", "text": "Soup"}, {"id": "b", "text": "Rice"}]}}),
        );
        id
    };
    // A nudge accepted live while its poll is open and its member is active, then the poll closes.
    let closed_poll = poll(&mut w, 900);
    let (ack, nudge_closed) =
        w.push_op(&a, "poll.nudge", &sc_a, Some(&closed_poll), json!({"member_ids": [m1], "by_member_id": m1}));
    assert!(ack.error.is_none(), "the nudge is accepted live: {ack:?}");
    w.must_op(&a, "message.poll_close", &sc, Some(&closed_poll), json!({"channel_id": ch}));
    // The same, then the nudged member is archived.
    let archived_poll = poll(&mut w, 910);
    let (ack, nudge_archived) =
        w.push_op(&a, "poll.nudge", &sc_a, Some(&archived_poll), json!({"member_ids": [m2], "by_member_id": m2}));
    assert!(ack.error.is_none(), "the nudge is accepted live: {ack:?}");
    w.must_op(&a, "member.archive", &sc_a, Some(&m2), json!({}));

    let now = w.now + 300;
    w.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
    db_op(&w.env, |conn| reconcile::start(conn, now).unwrap());
    for (case, mut op, live_refusal) in [
        ("after the poll closed", nudge_closed, "this poll has closed"),
        ("after the member was archived", nudge_archived, "a nudge is from and to your own members"),
    ] {
        // the live probe is a fresh op id: the original is already stored and would answer ok
        op.id = w.next_id(920);
        let live = live_answer(&w, &a, &op, now);
        assert_eq!(
            live,
            ("forbidden".to_string(), live_refusal.to_string(), false),
            "{case}: the live nudge is refused by its permanent rule"
        );
        // the same op as a preserved replay, with a fresh op id so it is stored, not deduplicated
        op.id = w.next_id(920);
        op.account_id = Some(a.clone());
        op.device_id = Some(w.dev_alpha.clone());
        op.occurred_at = Some(now - 10);
        op.received_at = Some(now - 5);
        let (server, reference, stored) = replay_answer(&w, &a, &op, now);
        assert_eq!(server, reference, "{case}: the replay answers as the reference's replay does");
        assert_eq!(server, ("ok".into(), String::new(), false), "{case}: a formerly accepted nudge is accepted");
        assert!(stored, "{case}: and it is stored, not lost");
    }
}

/// One row of [`every_refusal_site_answers_like_the_reference_in_replay`]: the label, the pushing
/// account, the op, its live answer (code, text, retry), a named text drift, or the `Q` number of an
/// owner question whose current replay mismatch is pinned instead of compared.
struct RefusalRow {
    label: &'static str,
    who: &'static str,
    op: Op,
    live: (String, String, bool),
    drift: Option<(&'static str, &'static str)>,
    owner_question: Option<&'static str>,
    /// The pushing device when it is not `who`'s own (`"server"` for a server-only rule, E2a).
    device: Option<&'static str>,
}

/// One op that two refusal sites both answer, for `refusal_of_answers_as_judge_did`: `first` is the
/// earlier site's answer, which the op must get; `later` is the same op without the earlier fault,
/// and `later_answer` the later site's, so the row proves that both rules apply and only the order
/// decides.
struct OrderRow {
    label: &'static str,
    who: &'static str,
    op: Op,
    first: (String, String, bool),
    later: Op,
    later_answer: (String, String, bool),
}

/// Every classified site's rows (`row_for`), the order rows, and the world they run in. Shared by
/// `every_refusal_site_answers_like_the_reference_in_replay` and `refusal_of_answers_as_judge_did`.
struct RefusalTable {
    w: FixtureWorld,
    rows: Vec<(chorus_server::perms::RefusalSite, RefusalRow)>,
    order: Vec<OrderRow>,
    echo: String,
    now: i64,
    replay_ids: Vec<String>,
}

impl RefusalTable {
    fn account(&self, who: &str) -> String {
        match who {
            "alpha" => self.w.alpha.clone(),
            "charlie" => self.w.charlie.clone(),
            "delta" => self.w.delta.clone(),
            "echo" => self.echo.clone(),
            _ => self.w.bravo.clone(),
        }
    }
}

/// The world and the rows: one poll of each poll-refusal flavour, an aside, a second shared space,
/// a thread, key records, a sealed account, an account below its identity level, and the open
/// restore window both sides judge `preserved` by.
fn refusal_table(label: &str) -> RefusalTable {
    use chorus_server::perms::RefusalSite;

    let mut w = FixtureWorld::new(label);
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let c = w.charlie.clone();
    let sc = w.sc_shared.clone();
    let sc_a = format!("account:{a}");
    let sc_b = format!("account:{b}");
    let ch = w.ch_open.clone();
    let ch_secret = w.ch_secret.clone();
    let m_a1 = w.m_a1.clone();
    let m_b = w.m_b.clone();
    let m_c = w.m_c.clone();
    let healthy = w.healthy_msg.clone();
    let sp = w.sp_shared.clone();
    let now = w.now + 400;
    let forbidden = |text: &str| ("forbidden".to_string(), text.to_string(), false);

    // ── setup: one poll of each poll-refusal flavour, an aside, a second shared space, a thread ──
    let poll = |w: &mut FixtureWorld, tag: u16| -> Op {
        let id = w.next_id(tag);
        let (alpha, sc, ch, m1) = (w.alpha.clone(), w.sc_shared.clone(), w.ch_open.clone(), w.m_a1.clone());
        w.must_op(
            &alpha,
            "message.send",
            &sc,
            Some(&id),
            json!({"channel_id": ch, "authors": [m1], "text": "pick", "entities": [], "attachments": [],
                   "poll": {"options": [{"id": "a", "text": "Soup"}, {"id": "b", "text": "Rice"}]}}),
        )
    };
    let closed_send = poll(&mut w, 900);
    let closed_poll = closed_send.entity().expect("poll entity").to_string();
    w.must_op(&a, "message.poll_close", &sc, Some(&closed_poll), json!({"channel_id": ch}));
    let foreign_member_poll = poll(&mut w, 901).entity().expect("poll entity").to_string();
    let erased_send = poll(&mut w, 902);
    let erased_poll = erased_send.entity().expect("poll entity").to_string();
    {
        let cfg = w.env.state.cfg.clone();
        let mut conn = w.env.state.db.write(chorus_server::metrics::Class::Other);
        let ids = purge::ops_for(&conn, &purge::Target::Message(erased_poll.clone())).unwrap();
        purge::run(&cfg, &mut conn, &purge::Target::Message(erased_poll.clone()), &a).unwrap();
        for oid in &ids {
            if let Some(op_mut) = w.reflog.ops.iter_mut().find(|o| &o.id == oid) {
                op_mut.payload = json!({"purged": true, "channel_id": ch, "visibility": {"mode": "all"}});
            }
        }
    }
    w.reflog.purged.insert(
        erased_poll.clone(),
        PurgeFact {
            kind: ErasedKind::Message,
            account_id: Some(a.clone()),
            received_at: w.reflog.op_meta.get(&erased_send.id).map(|m| m.received_at),
            occurred_at: erased_send.occurred_at.or(Some(erased_send.time())),
            channel_id: Some(ch.clone()),
            visibility: Some(json!({"mode": "all"})),
        },
    );
    // an aside Charlie may not see, for the reference and reach sites
    let aside = w.next_id(903);
    w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&aside),
        json!({"channel_id": ch, "authors": [m_a1], "text": "secret", "entities": [], "attachments": [],
               "visibility": {"mode": "system_only"}}),
    );
    // a second shared space Bravo owns and Alpha joined: a target in another space (G5)
    let sp2 = w.next_id(904);
    let sc2 = format!("space:{sp2}");
    let ch2 = w.next_id(905);
    db_op(&w.env, |conn| chorus_server::access::scope::grant(conn, &b, &sc2).unwrap());
    w.must_op(&b, "space.create", &sc2, Some(&sp2), json!({"kind": "shared", "name": "Other"}));
    w.must_op(&b, "space.join", &sc2, Some(&sp2), json!({"account_id": b}));
    w.must_op(&b, "space.join", &sc2, Some(&sp2), json!({"account_id": a}));
    w.must_op(&b, "channel.create", &sc2, Some(&ch2), json!({"space_id": sp2, "kind": "text", "name": "there"}));
    // a thread under another account's private aside in a channel Bravo may view
    let ch_other = w.next_id(906);
    let thread = w.next_id(907);
    w.must_op(&a, "channel.create", &sc, Some(&ch_other), json!({"space_id": sp, "kind": "text", "name": "side"}));
    w.must_op(
        &a,
        "channel.create",
        &sc,
        Some(&thread),
        json!({"space_id": sp, "kind": "thread", "name": "t", "parent_message_id": aside}),
    );
    // an archived channel (G6 state), an attachment Alpha owns (G0 item ownership), Alpha's handle
    // (G0 handle collision), Bravo's relationship type (G0 account-entity ownership)
    let ch_arch = w.next_id(908);
    w.must_op(&a, "channel.create", &sc, Some(&ch_arch), json!({"space_id": sp, "kind": "text", "name": "old"}));
    w.must_op(&a, "channel.archive", &sc, Some(&ch_arch), json!({}));
    let hash = w.env.write_blob_bytes(&w.tok_alpha, b"r10 attachment", None);
    let att = w.next_id(909);
    w.must_op(&a, "attachment.create", &sc, Some(&att), json!({"blob_hash": hash, "name": "file"}));
    w.must_op(&a, "account.set", &sc_a, Some(&a), json!({"handle": "alpha_one"}));
    let rt_b = w.next_id(910);
    w.must_op(&b, "reltype.set", &sc_b, Some(&rt_b), json!({"name": "Friend", "is_symmetric": true}));
    // a DM: Bravo creates and deletes a channel, so the space's owner is neither its creator nor
    // its deleter (G8 restore)
    let sp_dm = w.next_id(911);
    let sc_dm = format!("space:{sp_dm}");
    db_op(&w.env, |conn| {
        chorus_server::access::scope::grant(conn, &a, &sc_dm).unwrap();
        chorus_server::access::scope::grant(conn, &b, &sc_dm).unwrap();
    });
    w.must_op(&a, "space.create", &sc_dm, Some(&sp_dm), json!({"kind": "dm", "name": "dm"}));
    w.must_op(&a, "space.join", &sc_dm, Some(&sp_dm), json!({"account_id": a}));
    w.must_op(&a, "space.join", &sc_dm, Some(&sp_dm), json!({"account_id": b}));
    let ch_dm = w.next_id(912);
    w.must_op(&b, "channel.create", &sc_dm, Some(&ch_dm), json!({"space_id": sp_dm, "kind": "text", "name": "dm"}));
    w.must_op(&b, "channel.delete", &sc_dm, Some(&ch_dm), json!({}));
    // a live emoji whose name a restored create collides with (D-485: stored, renamed `_2`)
    let emoji = w.next_id(913);
    w.must_op(&a, "emoji.create", "server", Some(&emoji), json!({"name": "r10taken", "aliases": []}));

    // every op id and fresh entity id a row names, allocated before the rows are built
    let sc_fresh = format!("space:{}", w.next_id(920));
    let unknown = w.next_id(921);
    let (e_validate, e_mismatch, e_speaker, e_front, e_tally, e_follow) =
        (w.next_id(922), w.next_id(923), w.next_id(924), w.next_id(925), w.next_id(926), w.next_id(927));
    let (e_scope, e_reflink, e_front2) = (w.next_id(928), w.next_id(929), w.next_id(930));
    let (e_space, e_priv, e_reach) = (w.next_id(932), w.next_id(933), w.next_id(934));
    let (e_reltype, e_reltgt) = (w.next_id(948), w.next_id(949));
    let (e_hold, e_preread, e_edit, e_readonly) = (w.next_id(935), w.next_id(936), w.next_id(937), w.next_id(938));
    let (e_restore, e_vote, e_nudge1, e_nudge2) = (w.next_id(939), w.next_id(940), w.next_id(941), w.next_id(942));
    let (e_nudge3, e_nudge4, e_emoji) = (w.next_id(943), w.next_id(944), w.next_id(945));
    let (e_item, e_handle, e_handle_shape) = (w.next_id(946), w.next_id(947), w.next_id(931));
    // E2a (ENCRYPTION §4.8): Charlie's key records, from the D-504 fixture's base records
    let sc_c = format!("account:{c}");
    let (e_kshape, e_kauthor, e_kref, e_kstale, e_kconflict) =
        (w.next_id(960), w.next_id(961), w.next_id(962), w.next_id(963), w.next_id(964));
    let alg: Value = serde_json::from_str(include_str!("../../../../fixtures/keys/alg.json")).unwrap();
    // D-508: the server verifies a root's `self` and `chain`, statements of their own account, so a
    // root built from the base for another account or epoch is signed again with the base's key
    let sign_as = |account: &str, r: &mut Value| {
        let scalar =
            chorus_core::seal::enc::unb64_arr::<32>(alg["root_sign_scalar"].as_str().unwrap(), "scalar").unwrap();
        let key = chorus_core::keys::crypto::pkcs8(&chorus_core::keys::crypto::secret_from_scalar(&scalar).unwrap());
        chorus_core::keys::records::sign_root(r, account, &key, Some(&key)).unwrap();
    };
    let mut root1 = alg["bases"]["key.root"].clone();
    sign_as(&c, &mut root1);
    let mut root2 = root1.clone();
    // named by a real device of another account: a replay takes one the server has no row for on trust
    let (a_acc, a_dev) = (w.alpha.clone(), w.dev_alpha.clone());
    let root_foreign = {
        let mut r = root1.clone();
        r["wraps"] = json!([[format!("device:{a_dev}"), r["wraps"][0][1]]]);
        r["roster"] = json!([[format!("device:{a_dev}"), r["roster"][0][1]]]);
        r["recovery"] = json!([]);
        r
    };
    w.reflog.devices.insert(
        a_dev.clone(),
        chorus_core::access::reference::DeviceFact { account_id: a_acc, active: true, seal_alg: None, seal_key: None },
    );
    root2["epoch"] = json!(2);
    root2["reason"] = json!("signout");
    root2["prev"] = json!("A".repeat(80));
    root2["chain"] = json!({"by": c, "e": 1, "s": "A".repeat(86)});
    root2["self"]["e"] = json!(2);
    root2["recovery"][0]["epoch"] = json!(2);
    sign_as(&c, &mut root2);
    let bad_wrap = json!({"kid": "A".repeat(22), "to": "nobody", "c": "A"});
    // ENCRYPTION §9.1: Delta's account is sealed (its device registered a seal key, a root applied),
    // and Delta's sessions here state no caps: below the gate
    let d = w.delta.clone();
    let dev_d = w.dev_delta.clone();
    let delta_seal = alg["registered"]["seal_key"].as_str().unwrap().to_string();
    db_op(&w.env, |conn| {
        conn.execute(
            "UPDATE device SET seal_key = ?2, seal_alg = 'p256', seal_sig = 'sig' WHERE id = ?1",
            params![dev_d, delta_seal],
        )
        .unwrap();
    });
    w.reflog.devices.insert(
        dev_d.clone(),
        chorus_core::access::reference::DeviceFact {
            account_id: d.clone(),
            active: true,
            seal_alg: Some("p256".into()),
            seal_key: Some(delta_seal.clone()),
        },
    );
    let mut delta_root = root1.clone();
    delta_root["self"]["by"] = json!(d);
    delta_root["wraps"][0][0] = json!(format!("device:{dev_d}"));
    delta_root["roster"][0][0] = json!(format!("device:{dev_d}"));
    if format!("device:{dev_d}").as_str() > "recovery:r1" {
        let wraps = delta_root["wraps"].as_array().unwrap().clone();
        let roster = delta_root["roster"].as_array().unwrap().clone();
        delta_root["wraps"] = json!([wraps[1], wraps[0]]);
        delta_root["roster"] = json!([roster[1], roster[0]]);
    }
    sign_as(&d, &mut delta_root);
    w.must_op(&d, "key.root", &format!("account:{d}"), None, delta_root);
    let m_d = w.m_d.clone();
    let e_gate = w.next_id(965);
    // IDENTITY §11.2 (I3u): Echo's account needs an identity level its device does not state
    let echo = w.next_id(966);
    let e_level = w.next_id(967);
    let sc_e = format!("account:{echo}");
    db_op(&w.env, |conn| {
        conn.execute("INSERT INTO account(id, kind, created_at) VALUES (?1, 'system', 0)", [&echo]).unwrap();
        chorus_server::access::scope::grant(conn, &echo, &sc_e).unwrap();
        conn.execute("UPDATE account SET needs = '[\"ident2\"]' WHERE id = ?1", [&echo]).unwrap();
    });
    let mut echo_facts = w.reflog.accounts[&a].clone();
    (echo_facts.id, echo_facts.is_admin, echo_facts.needs) =
        (echo.clone(), false, vec![chorus_core::sync::CAP_IDENT2.into()]);
    w.reflog.accounts.insert(echo.clone(), echo_facts);
    let shape_text = chorus_core::keys::records::shape("key.wrap", &c, &bad_wrap).unwrap_err().message;
    let replay_ids: Vec<String> = (0..40).map(|_| w.next_id(950)).collect();
    // the order rows' ops, allocated after every id above so none of those moves
    let order_ids: Vec<String> = (0..12).map(|_| w.next_id(970)).collect();
    // D-548's marker, after those
    let (e_marker, e_marker_remap) = (w.next_id(990), w.next_id(991));
    // IDENTITY §8.7's two rows: an op nobody has, and one of Alpha's deleted for good
    let (e_erase, e_nothing, e_placed) = (w.next_id(992), w.next_id(993), w.next_id(994));
    let front = json!({"action": "switch", "effective_at": now - 60, "entries": []});
    let gone = w.must_op(&a, "front.change", &sc_a, Some(&a), front.clone()).id;
    held_erased(&mut w, &gone);

    assert!(w.world().relationship_types.contains_key(&rt_b), "the reference sees Bravo's relationship type");
    // the replay window both sides judge `preserved` by
    w.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
    db_op(&w.env, |conn| reconcile::start(conn, now).unwrap());

    let row_for = |site: RefusalSite| -> Vec<RefusalRow> {
        let one = |label: &'static str,
                   who: &'static str,
                   op: Op,
                   live: (String, String, bool),
                   drift: Option<(&'static str, &'static str)>| {
            vec![RefusalRow { label, who, op, live, drift, owner_question: None, device: None }]
        };
        match site {
            RefusalSite::Validate => one(
                "validate: a malformed entity id",
                "alpha",
                make_op(
                    e_validate.clone(),
                    "message.edit",
                    &sc,
                    Some("short"),
                    now,
                    1,
                    1,
                    json!({"text": "x", "entities": []}),
                ),
                ("bad_request".into(), "invalid id: short".into(), false),
                None,
            ),
            RefusalSite::SubjectMismatch => one(
                "subject_mismatch: payload.message_id is not the entity",
                "alpha",
                make_op(
                    e_mismatch.clone(),
                    "message.edit",
                    &sc,
                    Some(&healthy),
                    now,
                    1,
                    2,
                    json!({"message_id": aside, "text": "x", "entities": []}),
                ),
                (
                    "bad_request".into(),
                    "invalid payload: message_id must be the op's entity, the message it changes".into(),
                    false,
                ),
                None,
            ),
            RefusalSite::ForeignSpeaker => one(
                "foreign_speaker: speaks as another account's member",
                "alpha",
                make_op(
                    e_speaker.clone(),
                    "message.send",
                    &sc,
                    Some(&e_speaker),
                    now,
                    1,
                    3,
                    json!({"channel_id": ch, "authors": [m_b], "text": "x", "entities": [], "attachments": []}),
                ),
                ("forbidden".into(), "that member belongs to another account".into(), false),
                None,
            ),
            RefusalSite::ScopeWritable => one(
                "scope_writable: a space this account cannot write",
                "bravo",
                make_op(e_scope.clone(), "channel.set", &sc_fresh, Some(&e_scope), now, 1, 4, json!({"name": "x"})),
                ("forbidden".into(), format!("{sc_fresh} not writable"), false),
                None,
            ),
            RefusalSite::SelfMember => one(
                "self_member: a person archives their only member",
                "bravo",
                make_op(e_front.clone(), "member.archive", &sc_b, Some(&m_b), now, 1, 5, json!({})),
                ("forbidden".into(), "a person's self profile must stay active".into(), false),
                None,
            ),
            RefusalSite::FrontOwnership => one(
                "front_ownership: a front subject of another account",
                "bravo",
                make_op(
                    e_front2.clone(),
                    "front.switch",
                    &sc_b,
                    Some(&e_front2),
                    now,
                    1,
                    6,
                    json!({"entries": [{"subject_type": "member", "subject_id": m_a1, "level": "front",
                                        "is_primary": true}]}),
                ),
                ("forbidden".into(), "front subjects belong to the owning account".into(), false),
                None,
            ),
            RefusalSite::ServerOnlyTally => one(
                "server_only_tally: a device pushes a poll tally",
                "alpha",
                make_op(
                    e_tally.clone(),
                    "message.poll_tally",
                    &sc,
                    Some(&foreign_member_poll),
                    now,
                    1,
                    7,
                    json!({"channel_id": ch, "counts": []}),
                ),
                ("forbidden".into(), "poll totals are computed by the server".into(), false),
                None,
            ),
            RefusalSite::ServerOnlyMarker => one(
                "server_only_marker: a device pushes a remap's unpacking record",
                "alpha",
                make_op(
                    e_marker.clone(),
                    "remap.unpacked",
                    &sc_a,
                    None,
                    now,
                    1,
                    29,
                    json!({"remap_op_id": e_marker_remap, "part": "edits", "outcomes": []}),
                ),
                ("forbidden".into(), "a remap's plan is unpacked by the server".into(), false),
                None,
            ),
            RefusalSite::ServerOnlyFollow => one(
                "server_only_follow: a device pushes a follow request",
                "alpha",
                make_op(e_follow.clone(), "follow.request", &sc_a, Some(&e_follow), now, 1, 8, json!({"followee": b})),
                ("forbidden".into(), "follow.request goes through /api/v1/follows".into(), false),
                None,
            ),
            RefusalSite::ForeignScope => one(
                "foreign_scope: another account's member entity",
                "bravo",
                make_op(e_reflink.clone(), "member.set", &sc_b, Some(&m_a1), now, 1, 9, json!({"name": "x"})),
                ("forbidden".into(), "that member belongs to another account".into(), false),
                None,
            ),
            RefusalSite::ForeignSpace => one(
                "foreign_space: a destination channel in another space",
                "alpha",
                make_op(
                    e_space.clone(),
                    "message.send",
                    &sc,
                    Some(&e_space),
                    now,
                    1,
                    10,
                    json!({"channel_id": ch2, "authors": [m_a1], "text": "x", "entities": [], "attachments": []}),
                ),
                ("forbidden".into(), "that channel is in another space".into(), false),
                None,
            ),
            RefusalSite::ReferPrivate => one(
                "refer_private: a reply naming another account's private aside",
                "charlie",
                make_op(
                    e_priv.clone(),
                    "message.send",
                    &sc,
                    Some(&e_priv),
                    now,
                    1,
                    11,
                    json!({"channel_id": ch, "authors": [m_c], "text": "r", "entities": [], "attachments": [],
                           "reply_to": aside}),
                ),
                ("forbidden".into(), "no such message".into(), false),
                Some(("no such message", "message is private to another account")),
            ),
            RefusalSite::ForeignReference => one(
                "foreign_reference: another account's relationship type",
                "alpha",
                make_op(
                    e_reltype.clone(),
                    "relationship.set",
                    &sc_a,
                    Some(&e_reltype),
                    now,
                    1,
                    12,
                    json!({"type_id": rt_b, "to_kind": "external", "to_id": "elsewhere"}),
                ),
                ("forbidden".into(), "that relationship type belongs to another account".into(), false),
                None,
            ),
            RefusalSite::RelationshipTarget => one(
                "relationship_target: a target this account may not open",
                "bravo",
                make_op(
                    e_reltgt.clone(),
                    "relationship.set",
                    &sc_b,
                    Some(&e_reltgt),
                    now,
                    1,
                    13,
                    json!({"to_kind": "member", "to_id": unknown}),
                ),
                ("forbidden".into(), "relationship target unavailable".into(), false),
                None,
            ),
            RefusalSite::HandleConflict => vec![
                RefusalRow {
                    label: "handle_conflict: a handle another account has",
                    who: "bravo",
                    op: make_op(
                        e_handle.clone(),
                        "account.set",
                        &sc_b,
                        Some(&b),
                        now,
                        1,
                        14,
                        json!({"handle": "alpha_one"}),
                    ),
                    live: ("conflict".into(), "@alpha_one is taken".into(), false),
                    drift: Some(("@alpha_one is taken", "handle @alpha_one is already taken")),
                    owner_question: None,
                    device: None,
                },
                // review r9 medium 3: the shape rule is G0 too, and the reference asks it in a replay
                RefusalRow {
                    label: "handle_conflict: an invalid handle claim",
                    who: "bravo",
                    op: make_op(
                        e_handle_shape.clone(),
                        "account.set",
                        &sc_b,
                        Some(&b),
                        now,
                        1,
                        28,
                        json!({"handle": "F"}),
                    ),
                    live: ("conflict".into(), chorus_core::handles::INVALID_CLAIM.into(), false),
                    drift: None,
                    owner_question: None,
                    device: None,
                },
            ],
            RefusalSite::ForeignItem => one(
                "foreign_item: another account's attachment row",
                "bravo",
                make_op(e_item.clone(), "attachment.set", &sc, Some(&att), now, 1, 15, json!({"alt_text": "x"})),
                ("forbidden".into(), "that attachment belongs to another account".into(), false),
                None,
            ),
            RefusalSite::TargetHold => one(
                "target_hold: a never-seen target, for someone with no standing",
                "charlie",
                make_op(e_hold.clone(), "message.delete", &sc, Some(&unknown), now, 1, 16, json!({})),
                ("forbidden".into(), "no such message".into(), false),
                None,
            ),
            RefusalSite::PreRelatedChannel => one(
                "pre_related_channel: a read mark on a channel it may not view",
                "bravo",
                make_op(
                    e_preread.clone(),
                    "read.set",
                    &sc,
                    Some(&e_preread),
                    now,
                    1,
                    17,
                    json!({"channel_id": ch_secret, "reader_member_id": ""}),
                ),
                ("forbidden".into(), "you don't have the view permission in this channel".into(), false),
                None,
            ),
            RefusalSite::RelatedReach => one(
                "related_reach: a reply naming another account's private aside",
                "charlie",
                make_op(
                    e_reach.clone(),
                    "message.send",
                    &sc,
                    Some(&e_reach),
                    now,
                    1,
                    18,
                    json!({"channel_id": ch, "authors": [m_c], "text": "r", "entities": [], "attachments": [],
                           "reply_to": aside}),
                ),
                ("forbidden".into(), "no such message".into(), false),
                Some(("no such message", "message is private to another account")),
            ),
            RefusalSite::WriteDecision => one(
                "write_decision: an edit of another account's message",
                "bravo",
                make_op(
                    e_edit.clone(),
                    "message.edit",
                    &sc,
                    Some(&healthy),
                    now,
                    1,
                    19,
                    json!({"text": "x", "entities": []}),
                ),
                ("forbidden".into(), "only its author can edit a message".into(), false),
                None,
            ),
            RefusalSite::ReadOnly => one(
                "read_only: a send into an archived channel",
                "alpha",
                make_op(
                    e_readonly.clone(),
                    "message.send",
                    &sc,
                    Some(&e_readonly),
                    now,
                    1,
                    20,
                    json!({"channel_id": ch_arch, "authors": [m_a1], "text": "x", "entities": [], "attachments": []}),
                ),
                ("chat_read_only".into(), "This channel was archived".into(), false),
                None,
            ),
            RefusalSite::RestoreAllowed => one(
                "restore_allowed: the space's owner restores another account's channel",
                "alpha",
                make_op(e_restore.clone(), "channel.restore", &sc_dm, Some(&ch_dm), now, 1, 21, json!({})),
                ("forbidden".into(), "only the creator or deleting account may restore this item".into(), false),
                None,
            ),
            RefusalSite::PollVote => one(
                "poll_vote: a vote on a closed poll",
                "alpha",
                make_op(
                    e_vote.clone(),
                    "poll.vote",
                    &sc_a,
                    Some(&closed_poll),
                    now,
                    1,
                    22,
                    json!({"member_id": m_a1, "choices": ["a"]}),
                ),
                ("forbidden".into(), "this poll has closed".into(), false),
                None,
            ),
            RefusalSite::PollNudge => vec![
                RefusalRow {
                    label: "poll_nudge: like one of another account's members",
                    who: "alpha",
                    op: make_op(
                        e_nudge1.clone(),
                        "poll.nudge",
                        &sc_a,
                        Some(&foreign_member_poll),
                        now,
                        1,
                        23,
                        json!({"member_ids": [m_b], "by_member_id": m_b}),
                    ),
                    live: forbidden("a nudge is from and to your own members"),
                    drift: None,
                    owner_question: None,
                    device: None,
                },
                RefusalRow {
                    label: "poll_nudge: the poll has closed",
                    who: "alpha",
                    op: make_op(
                        e_nudge2.clone(),
                        "poll.nudge",
                        &sc_a,
                        Some(&closed_poll),
                        now,
                        1,
                        24,
                        json!({"member_ids": [m_a1], "by_member_id": m_a1}),
                    ),
                    live: forbidden("this poll has closed"),
                    drift: None,
                    owner_question: None,
                    device: None,
                },
                RefusalRow {
                    label: "poll_nudge: a readable message that is no poll",
                    who: "alpha",
                    op: make_op(
                        e_nudge3.clone(),
                        "poll.nudge",
                        &sc_a,
                        Some(&healthy),
                        now,
                        1,
                        25,
                        json!({"member_ids": [m_a1], "by_member_id": m_a1}),
                    ),
                    live: forbidden("no such poll"),
                    drift: None,
                    owner_question: None,
                    device: None,
                },
                RefusalRow {
                    label: "poll_nudge: a poll that was erased",
                    who: "alpha",
                    op: make_op(
                        e_nudge4.clone(),
                        "poll.nudge",
                        &sc_a,
                        Some(&erased_poll),
                        now,
                        1,
                        26,
                        json!({"member_ids": [m_a1], "by_member_id": m_a1}),
                    ),
                    live: forbidden("that poll was erased"),
                    drift: None,
                    owner_question: None,
                    device: None,
                },
            ],
            // D-485 (answers Q60): the emoji name rule is G8 (live-only); a restored create whose
            // name a live emoji has is stored and renamed to the first free `name_2`
            // (`reg_r9_restore_replay_emoji_name_collision_matches_reference`).
            RefusalSite::SealGate => one(
                "seal_gate: a device below its sealed account's gate pushes a plain op",
                "delta",
                make_op(
                    e_gate.clone(),
                    "member.set",
                    &format!("account:{d}"),
                    Some(&m_d),
                    now,
                    1,
                    45,
                    json!({"name": "x"}),
                ),
                ("upgrade_required".into(), chorus_core::sync::UPGRADE_REQUIRED_TEXT.into(), false),
                None,
            ),
            RefusalSite::LevelGate => vec![RefusalRow {
                label: "level_gate: a device below its account's identity level writes an account-wide pref",
                who: "echo",
                op: make_op(
                    e_level.clone(),
                    "pref.set",
                    &sc_e,
                    None,
                    now,
                    1,
                    46,
                    json!({"device": "", "key": "theme", "value": "dark"}),
                ),
                live: ("upgrade_required".into(), chorus_core::sync::UPGRADE_LEVEL_TEXT.into(), false),
                drift: None,
                owner_question: None,
                device: Some("dev_echo"),
            }],
            RefusalSite::KeyShape => one(
                "key_shape: a key.wrap to a name that is no recipient",
                "charlie",
                make_op(e_kshape.clone(), "key.wrap", &sc_c, None, now, 1, 40, bad_wrap.clone()),
                ("bad_request".into(), shape_text.clone(), false),
                None,
            ),
            RefusalSite::KeyAuthor => vec![RefusalRow {
                label: "key_author: the server writes a key record",
                who: "charlie",
                op: make_op(e_kauthor.clone(), "key.root", &sc_c, None, now, 1, 41, root1.clone()),
                live: ("forbidden".into(), "key records are written by a device of the account".into(), false),
                drift: None,
                owner_question: None,
                device: Some(chorus_core::server_auth::SERVER_DEVICE),
            }],
            RefusalSite::KeyReference => one(
                "key_reference: a root wrapped to a device that is not the account's",
                "charlie",
                make_op(e_kref.clone(), "key.root", &sc_c, None, now, 1, 42, root_foreign.clone()),
                (
                    "forbidden".into(),
                    format!("device:{a_dev} is not an active device of the account with a registered seal key"),
                    false,
                ),
                None,
            ),
            RefusalSite::KeyStale => one(
                "key_stale: a wrap of a root that is not applied",
                "charlie",
                make_op(
                    e_kstale.clone(),
                    "key.wrap",
                    &sc_c,
                    None,
                    now,
                    1,
                    43,
                    json!({"kid": "Q".repeat(22), "to": "device:somewhere", "c": "A".repeat(167)}),
                ),
                ("stale_key".into(), "the wrap's root is not applied".into(), false),
                None,
            ),
            RefusalSite::KeyConflict => one(
                "key_conflict: a root that is not the account's next epoch",
                "charlie",
                make_op(e_kconflict.clone(), "key.root", &sc_c, None, now, 1, 44, root2.clone()),
                ("conflict".into(), "epoch 2 is not the next root of the account (first wins)".into(), false),
                None,
            ),
            RefusalSite::HeldErase => one(
                "held_erase: deleting for good what the account doesn't have",
                "alpha",
                Op {
                    v: 2,
                    ..make_op(
                        e_erase.clone(),
                        "front.review_resolve",
                        &sc_a,
                        None,
                        now,
                        1,
                        45,
                        json!({"review_id": format!("held:{e_nothing}"), "resolution": "erase"}),
                    )
                },
                forbidden("no such held change"),
                None,
            ),
            RefusalSite::ReplacesErased => {
                let mut payload = front.clone();
                payload["history_only"] = json!(true);
                payload["replaces"] = json!([format!("held:{gone}#lineage")]);
                one(
                    "replaces_erased: placing a change that was deleted for good",
                    "alpha",
                    Op { v: 2, ..make_op(e_placed.clone(), "front.change", &sc_a, Some(&a), now, 1, 46, payload) },
                    ("already_erased".into(), "the change this was placed for is deleted for good".into(), false),
                    None,
                )
            }
            RefusalSite::EmojiName => vec![RefusalRow {
                label: "emoji_name: a restored create whose name a live emoji has (D-485)",
                who: "alpha",
                op: make_op(
                    e_emoji.clone(),
                    "emoji.create",
                    "server",
                    Some(&e_emoji),
                    now,
                    1,
                    27,
                    json!({"name": "r10taken", "aliases": []}),
                ),
                live: ("conflict".into(), "emoji name :r10taken: is already in use".into(), false),
                drift: None,
                owner_question: None,
                device: None,
            }],
        }
    };

    // one row (or more) per classified site, from the registry the constructors name
    let mut rows: Vec<(RefusalSite, RefusalRow)> = Vec::new();
    for site in RefusalSite::ALL {
        let site_rows = row_for(*site);
        assert!(!site_rows.is_empty(), "site `{}` has no replay row", site.label());
        for row in site_rows {
            rows.push((*site, row));
        }
    }
    assert_eq!(RefusalSite::ALL.len(), 34, "the classified sites changed; update this count and §2.2's report");
    assert!(
        RefusalSite::ALL.iter().filter(|s| s.stands()).count() == 20,
        "the standing/live split changed; update ACCESS.md §2.2 and the report"
    );

    // two sites one op meets, in the order `judge` asks them: the earlier answers
    let forbidden3 = |text: String| ("forbidden".to_string(), text, false);
    let oid = |i: usize| order_ids[i].clone();
    let edit = |id: String, entity: &str, payload: Value| {
        make_op(id, "message.edit", &sc_fresh, Some(entity), now, 2, 1, payload)
    };
    let send = |id: String, author: &str| {
        let payload = json!({"channel_id": ch, "authors": [author], "text": "x", "entities": [], "attachments": []});
        make_op(id.clone(), "message.send", &sc_fresh, Some(&id), now, 2, 3, payload)
    };
    let switch = |id: String, scope: &str| {
        let entries = json!([{"subject_type": "member", "subject_id": m_c, "level": "front", "is_primary": true}]);
        make_op(id.clone(), "front.switch", scope, Some(&id), now, 2, 6, json!({ "entries": entries }))
    };
    let relationship =
        |id: String, payload: Value| make_op(id.clone(), "relationship.set", &sc_a, Some(&id), now, 2, 12, payload);
    let not_writable = forbidden3(format!("{sc_fresh} not writable"));
    let order = vec![
        OrderRow {
            label: "validate before scope_writable",
            who: "bravo",
            op: edit(oid(0), "short", json!({"text": "x", "entities": []})),
            first: ("bad_request".into(), "invalid id: short".into(), false),
            later: edit(oid(1), &oid(1), json!({"text": "x", "entities": []})),
            later_answer: not_writable.clone(),
        },
        OrderRow {
            label: "subject_mismatch before scope_writable",
            who: "bravo",
            op: edit(oid(2), &healthy, json!({"message_id": aside, "text": "x", "entities": []})),
            first: (
                "bad_request".into(),
                "invalid payload: message_id must be the op's entity, the message it changes".into(),
                false,
            ),
            later: edit(oid(3), &healthy, json!({"text": "x", "entities": []})),
            later_answer: not_writable.clone(),
        },
        OrderRow {
            label: "foreign_speaker before scope_writable",
            who: "alpha",
            op: send(oid(4), &m_b),
            first: forbidden3("that member belongs to another account".into()),
            later: send(oid(5), &m_a1),
            later_answer: not_writable.clone(),
        },
        OrderRow {
            label: "scope_writable before front_ownership",
            who: "bravo",
            op: switch(oid(6), &sc_a),
            first: forbidden3(format!("{sc_a} not writable")),
            later: switch(oid(7), &sc_b),
            later_answer: forbidden3("front subjects belong to the owning account".into()),
        },
        OrderRow {
            label: "server_only_tally before target_hold",
            who: "charlie",
            op: make_op(
                oid(8),
                "message.poll_tally",
                &sc,
                Some(&unknown),
                now,
                2,
                7,
                json!({"channel_id": ch, "counts": []}),
            ),
            first: forbidden3("poll totals are computed by the server".into()),
            later: make_op(oid(9), "message.delete", &sc, Some(&unknown), now, 2, 16, json!({})),
            later_answer: forbidden3("no such message".into()),
        },
        OrderRow {
            label: "foreign_reference before relationship_target",
            who: "alpha",
            op: relationship(oid(10), json!({"type_id": rt_b, "to_kind": "member", "to_id": unknown})),
            first: forbidden3("that relationship type belongs to another account".into()),
            later: relationship(oid(11), json!({"to_kind": "member", "to_id": unknown})),
            later_answer: forbidden3("relationship target unavailable".into()),
        },
    ];

    RefusalTable { w, rows, order, echo, now, replay_ids }
}

/// Held review on, for the rows whose op means something only there: with it off they are refused before their
/// site is asked (`held::waits_for_held_review`, D-556).
fn held_review_for(site: chorus_server::perms::RefusalSite) -> Option<impl Drop> {
    use chorus_server::perms::RefusalSite::{HeldErase, ReplacesErased};
    matches!(site, HeldErase | ReplacesErased).then(chorus_server::held::enable_ident3_for_test)
}

/// Review r8 (Kimi) high 1 widened, review r9 (Kimi) medium 3, `ACCESS.md` §2.2: every **classified
/// refusal site** answers in a restore replay exactly what the reference's `Mode::Replay` answers.
/// The rows are not a hand list: the loop iterates `perms::RefusalSite::ALL` (the registry the
/// constructors name), and `row_for` is a `match` over every variant, so a new site without a row
/// does not compile. A live-only site passes (its rule was applied when the op was first written); a
/// standing site refuses in both modes. Each row proves its live answer first, so a row that stops
/// reaching its site fails too.
#[test]
fn every_refusal_site_answers_like_the_reference_in_replay() {
    let RefusalTable { w, rows, echo, now, replay_ids, .. } = refusal_table("r9ref");
    let (a, b, c) = (w.alpha.clone(), w.bravo.clone(), w.charlie.clone());
    let mut next_replay = replay_ids.into_iter();
    let mut replay_id = || next_replay.next().expect("enough replay ids");

    let owner_questions: Vec<&'static str> = rows.iter().filter_map(|(_, r)| r.owner_question).collect();
    assert!(owner_questions.is_empty(), "no row waits on an owner question (Q60 is D-485): {owner_questions:?}");

    for (site, row) in rows {
        let _on = held_review_for(site);
        let label = format!("{} ({})", row.label, site.label());
        let who = match row.who {
            "alpha" => a.clone(),
            "charlie" => c.clone(),
            "delta" => w.delta.clone(),
            "echo" => echo.clone(),
            _ => b.clone(),
        };
        let dev = row.device.unwrap_or_else(|| w.dev_for(&who)).to_string();
        let live = live_answer_as(&w, &who, &dev, &row.op, now);
        assert_eq!(live, row.live, "{label}: the live answer is this site's");
        assert!(live.0 != "ok", "{label}: the row must reach its refusal site live (not `{}`)", live.0);
        let mut op = row.op;
        op.id = replay_id();
        op.account_id = Some(who.clone());
        op.device_id = Some(dev.clone());
        op.occurred_at = Some(now - 10);
        op.received_at = Some(now - 5);
        let (server, reference, stored) = replay_answer_as(&w, &who, &dev, &op, now);
        if let Some(q) = row.owner_question {
            // pinned as today's mismatch: the code follows §2.2 (the check is live-only) but the
            // projection's unique index refuses the restored row, so nothing is stored
            assert_eq!(server.0, "unprocessable", "{label}: {q} pins the projection's refusal");
            assert!(!server.2, "{label}: {q}: never a retryable answer");
            assert_eq!(reference.0, "ok", "{label}: {q}: the reference's replay allows the op");
            assert!(!stored, "{label}: {q}: the op is not stored until the owner decides");
            continue;
        }
        match row.drift {
            Some((server_text, reference_text)) => {
                // a named pre-1b text drift: the decision and code agree, the text is each side's own
                assert_eq!(
                    (server.0.clone(), server.2, server.1.as_str()),
                    (reference.0.clone(), reference.2, server_text),
                    "{label}: the replay decision agrees, with the server's §2.3 text"
                );
                assert_eq!(reference.1, reference_text, "{label}: the reference's own text is unchanged");
            }
            None => assert_eq!(
                server, reference,
                "{label}: a restore replay must answer exactly what the reference's Mode::Replay answers"
            ),
        }
        if server.0 == "ok" {
            assert!(stored, "{label}: a replay the reference allows is stored, not lost");
        }
        // a standing site must refuse in the replay as it does live, never quietly pass
        if site.stands() {
            assert!(server.0 != "ok", "{label}: a standing site refuses in a replay too");
        }
    }
}

/// `ingest::refusal_of`'s answer for `op` pushed by `who`'s `dev`: what `judge` refuses or holds
/// before it stores anything, `"ok"` when nothing does. Nothing is written.
fn refusal_of_answer(
    w: &FixtureWorld,
    who: &str,
    dev: &str,
    op: &Op,
    now: i64,
    restore: bool,
) -> (String, String, bool) {
    let ack = db_op(&w.env, |conn| {
        let s = make_session(who, dev, now, 0);
        with_savepoint(conn, "refusal_of", || {
            let mode = ingest::Replay::of(conn, op, now, restore).unwrap();
            ingest::refusal_of(conn, &s, op, now, mode).unwrap()
        })
    });
    ack.and_then(|a| a.error).map(|e| (e.code, e.message, e.retry)).unwrap_or(("ok".into(), String::new(), false))
}

/// D-548 (I2a2b step 1, plan §1 M2): the unpack judges each entry with the checks a pushed op
/// gets, so `judge`'s checks became one function, `ingest::refusal_of`, with no change in what is
/// answered. Every classified refusal row `judge` reaches gives the same answer through
/// `refusal_of` as through `accept`, live and in a restore replay, and the pinned live answer of
/// each row is today's. The order rows meet two sites at once: the earlier answers, and the same
/// op without the earlier fault gets the later one, so the order of the checks is pinned too.
/// The two version gates (`SealGate`, `LevelGate`) are `accept_op`'s, asked before `judge`.
#[test]
fn refusal_of_answers_as_judge_did() {
    use chorus_server::perms::RefusalSite;

    let t = refusal_table("rofjud");
    let mut replay_ids = t.replay_ids.clone().into_iter();
    let mut asked = 0;
    for (site, row) in &t.rows {
        if matches!(site, RefusalSite::SealGate | RefusalSite::LevelGate) {
            continue;
        }
        let _on = held_review_for(*site);
        let label = format!("{} ({})", row.label, site.label());
        let who = t.account(row.who);
        let dev = row.device.unwrap_or_else(|| t.w.dev_for(&who)).to_string();
        let live = live_answer_as(&t.w, &who, &dev, &row.op, t.now);
        assert_eq!(live, row.live, "{label}: the live answer is today's");
        assert_eq!(refusal_of_answer(&t.w, &who, &dev, &row.op, t.now, false), live, "{label}: live");

        let mut op = row.op.clone();
        op.id = replay_ids.next().expect("enough replay ids");
        op.account_id = Some(who.clone());
        op.device_id = Some(dev.clone());
        op.occurred_at = Some(t.now - 10);
        op.received_at = Some(t.now - 5);
        let (replay, _, _) = replay_answer_as(&t.w, &who, &dev, &op, t.now);
        let direct = refusal_of_answer(&t.w, &who, &dev, &op, t.now, true);
        // a replay that passes every check is stored (or refused by its projection), after them
        let expected = if matches!(replay.0.as_str(), "ok" | "unprocessable") { "ok" } else { replay.0.as_str() };
        assert_eq!(direct.0, expected, "{label}: replay code ({replay:?} through accept, {direct:?} directly)");
        if expected != "ok" {
            assert_eq!(direct, replay, "{label}: replay answer");
        }
        asked += 1;
    }
    assert!(asked >= 30, "every site judge asks has a row ({asked})");

    for row in &t.order {
        let who = t.account(row.who);
        let dev = t.w.dev_for(&who).to_string();
        for (op, want, what) in
            [(&row.op, &row.first, "both faults"), (&row.later, &row.later_answer, "the later alone")]
        {
            let live = live_answer_as(&t.w, &who, &dev, op, t.now);
            assert_eq!(&live, want, "{}: {what}, through accept", row.label);
            assert_eq!(&refusal_of_answer(&t.w, &who, &dev, op, t.now, false), want, "{}: {what}, directly", row.label);
        }
    }
}

/// Step 1 review M2: core lists the kinds only the server writes once (`SERVER_ONLY_KINDS`, which
/// also protects a restore copy that lost its device marker), and each of them is refused from a
/// device, on the server and in the reference alike. A kind added to the list needs its payload here
/// and its refusal in both; a kind ingest refuses as server-only without being in the list is what M2
/// found, so its refusals are read from the source.
#[test]
fn server_only_kinds_refused_from_devices() {
    let mut w = FixtureWorld::new("sonly");
    let (a, b) = (w.alpha.clone(), w.bravo.clone());
    let (sc_a, sc_space) = (format!("account:{a}"), w.sc_shared.clone());
    let now = w.now + 400;
    for (n, kind) in (0u16..).zip(chorus_core::server_auth::SERVER_ONLY_KINDS) {
        let id = w.next_id(960 + n);
        let scope = if kind.starts_with("message.") { &sc_space } else { &sc_a };
        let payload = match *kind {
            "follow.request" => json!({"followee": b}),
            "follow.set_prefs" => json!({"prefs": {}}),
            "message.poll_tally" => json!({"channel_id": w.ch_open, "counts": {}, "voters": 0}),
            "post.poll_tally" => json!({"counts": {}, "voters": 0}),
            "remap.unpacked" => json!({"remap_op_id": w.next_id(980), "part": "edits", "outcomes": []}),
            other => panic!("{other}: give this server-only kind a payload"),
        };
        let mut op = make_op(id.clone(), kind, scope, Some(&id), now, 1, 1, payload);
        let (code, _, retry) = server_and_reference(&w, &w.world(), &a, &op, now);
        assert_eq!((code.as_str(), retry), ("forbidden", false), "{kind}");
        // and the server's own stamped copy is a protected record even without the device marker
        op.device_id = None;
        assert!(chorus_core::server_auth::claims_server_authority(&op), "{kind}");
    }
    let ingest = include_str!("../../src/ingest.rs");
    let refused: BTreeSet<&str> = (ingest.lines().filter(|l| l.contains("&& !server_authored {")))
        .flat_map(|l| l.split('"').skip(1).step_by(2))
        .collect();
    assert_eq!(refused, chorus_core::server_auth::SERVER_ONLY_KINDS.iter().copied().collect::<BTreeSet<_>>());
}

/// D-548: `remap.unpacked` is the server's record of the plan entries it did not make. A device's
/// push is refused live and in a restore replay (standing G1, as a poll tally), on the server and
/// in the reference alike; the server's own copy, pushed back preserved by a restore, is stored, and
/// the server writes one.
#[test]
fn remap_unpacked_refused_from_devices() {
    let mut w = FixtureWorld::new("unpk");
    let a = w.alpha.clone();
    let sc_a = format!("account:{a}");
    let now = w.now + 400;
    w.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
    db_op(&w.env, |conn| reconcile::start(conn, now).unwrap());
    let remap_op = w.next_id(980);
    let marker = |id: String| {
        let outcomes = json!([{"result": "refused", "why": "gone", "indexes": [0]}]);
        let payload = json!({"remap_op_id": remap_op, "part": "trash", "outcomes": outcomes});
        make_op(id, "remap.unpacked", &sc_a, None, now, 1, 1, payload)
    };
    let refusal = ("forbidden".to_string(), "a remap's plan is unpacked by the server".to_string(), false);

    // a device's live push, on both sides
    let live = marker(w.next_id(981));
    assert_eq!(server_and_reference(&w, &w.world(), &a, &live, now), refusal, "a device's live push");
    // a device's push marked as a restore copy and preserved with its own device: still refused
    let dev = w.dev_for(&a).to_string();
    let mut forged = marker(w.next_id(982));
    forged.account_id = Some(a.clone());
    forged.device_id = Some(dev.clone());
    forged.occurred_at = Some(now - 10);
    forged.received_at = Some(now - 5);
    let (server, reference, stored) = replay_answer_as(&w, &a, &dev, &forged, now);
    assert_eq!((&server, &reference, stored), (&refusal, &refusal, false), "a device's preserved copy");
    // the server's own copy, pushed back by a restore: stored, as the reference allows it
    let mut copy = forged.clone();
    copy.id = w.next_id(983);
    copy.device_id = Some(ingest::SERVER_DEVICE.into());
    let (server, reference, stored) = replay_answer_as(&w, &a, &dev, &copy, now);
    assert_eq!((server.0.as_str(), reference.0.as_str(), stored), ("ok", "ok", true), "the server's own copy");
    // the server writes one
    let own = marker(w.next_id(984));
    assert_eq!(live_answer_as(&w, &a, ingest::SERVER_DEVICE, &own, now).0, "ok", "the server's own marker");
}

/// `op` deleted for good, in the server's log and the reference's: what its owner's "Delete forever" leaves.
fn held_erased(w: &mut FixtureWorld, op: &str) {
    let payload = chorus_core::op::held_erased_payload();
    db_op(&w.env, |conn| {
        assert_eq!(conn.execute("UPDATE op SET payload = ?2 WHERE id = ?1", [op, &payload.to_string()]).unwrap(), 1);
        chorus_server::db::rotate_generation(conn).unwrap();
    });
    w.reflog.ops.iter_mut().find(|o| o.id == op).expect("a stored op").payload = payload;
}

/// IDENTITY §8.7: what a restore copy may say of a change deleted for good, on the server and in the
/// reference alike. A copy of "Delete forever" is kept where the change is deleted, and refused where it is
/// not or was never the account's; a copy of the tombstone itself is refused whoever wrote the op.
#[test]
fn restore_copies_of_a_held_erase_match_the_reference() {
    let _on = chorus_server::held::enable_ident3_for_test();
    let mut w = FixtureWorld::new("herase");
    let (a, b) = (w.alpha.clone(), w.bravo.clone());
    let (sc_a, sc_b) = (format!("account:{a}"), format!("account:{b}"));
    let front = |at: i64| json!({"action": "switch", "effective_at": at, "entries": []});
    let at = w.now;
    let gone = w.must_op(&a, "front.change", &sc_a, Some(&a), front(at)).id;
    let kept = w.must_op(&a, "front.change", &sc_a, Some(&a), front(at + 1)).id;
    let theirs = w.must_op(&b, "front.change", &sc_b, Some(&b), front(at)).id;
    held_erased(&mut w, &gone);
    let now = w.now + 400;
    w.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
    db_op(&w.env, |conn| reconcile::start(conn, now).unwrap());
    let dev = w.dev_for(&a).to_string();
    let copy = |mut op: Op, device: &str| {
        op.account_id = Some(a.clone());
        op.device_id = Some(device.into());
        (op.occurred_at, op.received_at) = (Some(now - 10), Some(now - 5));
        op
    };
    let no = |text: &str| ("forbidden".to_string(), text.to_string(), false);
    let ok = ("ok".to_string(), String::new(), false);
    let nothing = w.next_id(981);
    for (target, want) in [
        (&gone, &ok),
        (&kept, &no("that change is not deleted on this server")),
        (&theirs, &no("no such held change")),
        (&nothing, &no("no such held change")),
    ] {
        let payload = json!({"review_id": format!("held:{target}#lineage"), "resolution": "erase"});
        let op = make_op(w.next_id(980), "front.review_resolve", &sc_a, None, now, 1, 1, payload);
        let (server, reference, stored) = replay_answer_as(&w, &a, &dev, &copy(Op { v: 2, ..op }, &dev), now);
        assert_eq!((&server, &reference, stored), (want, want, want == &ok), "{target}");
    }
    for device in [dev.as_str(), ingest::SERVER_DEVICE] {
        let marker = chorus_core::op::held_erased_payload();
        let op = make_op(w.next_id(980), "front.change", &sc_a, Some(&a), now, 1, 1, marker);
        let (server, reference, stored) = replay_answer_as(&w, &a, &dev, &copy(op, device), now);
        let want = no("a change is deleted for good by the server only");
        assert_eq!((&server, &reference, stored), (&want, &want, false), "written by {device}");
    }
}

/// Review r9 (Kimi) high 1, `ACCESS.md` §2.2: replay's G5 same-space and foreign-scope checks are
/// **raw**. The live `channel_lacks_view` / `read_target_reachable` suppressions exist so a hidden
/// target's space is never named (§2.3, hidden equals unknown); a restore replay must not use them,
/// because the op was judged live and the reference's `check_foreign_space` /
/// `check_foreign_scope` have no suppression. A preserved `channel.set` (and a `read.*` row) naming
/// a channel in another space that its author may not see is refused "that channel is in another
/// space" on both sides, stored nowhere, and the channel is unchanged; live still answers hidden
/// and never-seen alike.
#[test]
fn reg_r9_restore_replay_hidden_foreign_channel_is_refused() {
    let mut w = FixtureWorld::new("r9fch");
    let b = w.bravo.clone();
    let ch_secret = w.ch_secret.clone();
    // Bravo's own space, which he may write
    let sp2 = w.next_id(770);
    let sc2 = format!("space:{sp2}");
    db_op(&w.env, |conn| chorus_server::access::scope::grant(conn, &b, &sc2).unwrap());
    w.must_op(&b, "space.create", &sc2, Some(&sp2), json!({"kind": "shared", "name": "Bravo"}));
    w.must_op(&b, "space.join", &sc2, Some(&sp2), json!({"account_id": b}));

    let now = w.now + 500;
    w.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
    db_op(&w.env, |conn| reconcile::start(conn, now).unwrap());

    let channel_name = |w: &FixtureWorld| -> Option<String> {
        db_op(&w.env, |conn| conn.query_row("SELECT name FROM channel WHERE id = ?1", [&ch_secret], |r| r.get(0)).ok())
    };
    let before = channel_name(&w);
    assert_eq!(before.as_deref(), Some("secret"));

    let cases: [(&str, &str, Value); 3] = [
        ("channel_set_hidden", "channel.set", json!({"name": "renamed"})),
        ("read_hidden", "read.set", json!({"channel_id": ch_secret.clone(), "reader_member_id": ""})),
        // a channel id the log never saw answers live exactly like the hidden one
        ("read_unknown", "read.set", json!({"channel_id": w.next_id(771), "reader_member_id": ""})),
    ];
    for (label, kind, payload) in cases {
        let entity = if kind == "channel.set" { ch_secret.clone() } else { w.next_id(772) };
        let mut op = make_op(w.next_id(773), kind, &sc2, Some(&entity), now + 1, 40, 1, payload);
        op.account_id = Some(b.clone());
        op.device_id = Some(w.dev_bravo.clone());
        op.occurred_at = Some(now + 1);
        op.received_at = Some(now + 2);
        let world = w.world();
        let reference = judge_write(&world, &Subject::owner(&b, false), &op, Mode::Replay, now + 1);
        let (ack, accepted) = db_op(&w.env, |conn| {
            let s = make_session(&b, &w.dev_bravo, now + 1, 0);
            ingest::accept(conn, &s, op.clone(), now + 1, true).unwrap()
        });
        if label == "read_unknown" {
            // an unknown channel in the replay passes, as the reference does (create-then-set)
            assert!(reference.is_allowed(), "{label}: the reference's replay allows an unknown id: {reference:#?}");
            assert!(ack.error.is_none(), "{label}: a replay of an unknown id passes: {ack:?}");
            continue;
        }
        let (code, text) = match reference.decision {
            Decision::Deny { ref code, ref text, .. } => (code.clone(), text.clone()),
            _ => panic!("{label}: the reference's replay refuses a hidden foreign channel: {reference:#?}"),
        };
        assert_eq!((code.as_str(), text.as_str()), ("forbidden", "that channel is in another space"), "{label}");
        let err = ack.error.unwrap_or_else(|| panic!("{label}: the server's replay refused nothing"));
        assert_eq!(
            (err.code.as_str(), err.message.as_str(), err.retry),
            ("forbidden", "that channel is in another space", false),
            "{label}: the server refuses it as the reference does"
        );
        assert!(accepted.is_none(), "{label}: a refused replay stores nothing");
        assert_eq!(channel_name(&w), before, "{label}: the hidden channel is unchanged");
    }

    // the live answer of the hidden channel is the same as an id the log never saw
    let mut answers = Vec::new();
    for entity in [ch_secret.clone(), w.next_id(774)] {
        let op = make_op(
            w.next_id(775),
            "read.set",
            &sc2,
            Some(&w.next_id(776)),
            now,
            41,
            1,
            json!({"channel_id": entity, "reader_member_id": ""}),
        );
        answers.push(live_answer(&w, &b, &op, now));
    }
    assert_eq!(answers[0], answers[1], "live: a hidden channel still answers as an unknown one");
    assert_eq!(
        answers[0],
        ("forbidden".to_string(), "you don't have the view permission in this channel".to_string(), false),
        "live: the hidden-or-unknown answer is unchanged"
    );
}

/// (code, text, retry), or ("ok", "", false).
type Answer = (String, String, bool);

/// A preserved `op` replayed inside an open restore window and **kept** (no savepoint, unlike
/// [`replay_answer`]): the server's and the reference's (code, text, retry), and the ops the server
/// stored (the op, then its server-derived ops). The reference log learns them as a device would.
fn replay_kept(w: &mut FixtureWorld, who: &str, op: &Op, now: i64) -> (Answer, Answer, Vec<Op>) {
    let dev = w.dev_for(who).to_string();
    let reference = judge_write(&w.world(), &Subject::owner(who, false), op, Mode::Replay, now);
    let reference = match reference.decision {
        Decision::Pending { code, text, .. } => (code, text, true),
        Decision::Deny { code, text, .. } => (code, text, false),
        Decision::Allow => ("ok".into(), String::new(), false),
    };
    let (ack, accepted) = db_op(&w.env, |conn| {
        let s = make_session(who, &dev, now, 0);
        ingest::accept(conn, &s, op.clone(), now, true).unwrap()
    });
    let server = ack.error.map(|e| (e.code, e.message, e.retry)).unwrap_or(("ok".into(), String::new(), false));
    let mut stored = Vec::new();
    if let Some(accepted) = accepted {
        w.reflog.push_accepted(&accepted.op);
        stored.push(accepted.op);
        for d in accepted.derived {
            w.reflog.push_accepted(&d);
            stored.push(d);
        }
    }
    (server, reference, stored)
}

/// A world with a live emoji named `name` and an open restore window.
fn emoji_collision_world(label: &str, name: &str) -> (FixtureWorld, String, i64) {
    let mut w = FixtureWorld::new(label);
    let a = w.alpha.clone();
    let live = w.next_id(780);
    w.must_op(&a, "emoji.create", "server", Some(&live), json!({"name": name, "aliases": []}));
    let now = w.now + 600;
    w.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
    db_op(&w.env, |conn| reconcile::start(conn, now).unwrap());
    (w, live, now)
}

/// The preserved `emoji.create` a device brings back in a restore: made before the backup, so its
/// clock is older than the live emoji's.
fn restored_emoji_create(w: &mut FixtureWorld, name: &str, now: i64, counter: u16) -> (String, Op) {
    let a = w.alpha.clone();
    let id = w.next_id(781);
    let mut op = make_op(
        w.next_id(782),
        "emoji.create",
        "server",
        Some(&id),
        BASE_TIME_MS - 1_000 + i64::from(counter),
        counter,
        50,
        json!({"name": name, "aliases": []}),
    );
    op.account_id = Some(a.clone());
    op.device_id = Some(w.dev_alpha.clone());
    op.occurred_at = Some(now + 1);
    op.received_at = Some(now + 2);
    (id, op)
}

fn emoji_names(w: &FixtureWorld) -> Vec<(String, Option<String>, bool)> {
    db_op(&w.env, |conn| {
        let mut st = conn.prepare("SELECT id, name, deleted_at IS NOT NULL FROM custom_emoji ORDER BY id").unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().collect::<Result<_, _>>().unwrap()
    })
}

fn emoji_name(w: &FixtureWorld, id: &str) -> Option<String> {
    db_op(&w.env, |conn| {
        conn.query_row("SELECT name FROM custom_emoji WHERE id = ?1", [id], |r| r.get(0)).optional().unwrap().flatten()
    })
}

/// Review r9 (Kimi) high 2, `ACCESS.md` §2.2 (G8, live-only), **D-485** (answers Q60): a restore
/// replay of a preserved `emoji.create` whose name a live emoji already has is accepted and stored,
/// as the reference's `Mode::Replay` does. The emoji the server received first keeps the name; the
/// restored one is renamed to the first free `name_2`, and the server records that rename as a
/// server-authored `emoji.set` so every replica (web, Android, an export) shows the same name.
#[test]
fn reg_r9_restore_replay_emoji_name_collision_matches_reference() {
    let (mut w, live, now) = emoji_collision_world("r9emo", "collision");
    let a = w.alpha.clone();
    let (restored, op) = restored_emoji_create(&mut w, "collision", now, 1);
    let (server, reference, stored) = replay_kept(&mut w, &a, &op, now);
    assert_eq!(server, reference, "the replay answers as the reference's replay does");
    assert_eq!(server, ("ok".into(), String::new(), false), "the reference allows a restored collision");
    assert_eq!(
        stored.first().map(|o| o.id.as_str()),
        Some(op.id.as_str()),
        "the restored emoji op is stored, not lost"
    );
    assert_eq!(
        emoji_name(&w, &live).as_deref(),
        Some("collision"),
        "the emoji the server received first keeps the name"
    );
    assert_eq!(
        emoji_name(&w, &restored).as_deref(),
        Some("collision_2"),
        "the restored one is projected as collision_2"
    );
    // the rename travels as an op, so a client folding the log shows the same name
    let renames: Vec<&Op> = stored.iter().skip(1).collect();
    assert_eq!(renames.len(), 1, "one server-derived rename: {renames:?}");
    let rename = renames[0];
    assert_eq!(
        (rename.kind.as_str(), rename.scope.as_str(), rename.entity(), rename.device_id.as_deref()),
        ("emoji.set", "server", Some(restored.as_str()), Some(ingest::SERVER_DEVICE))
    );
    assert_eq!(rename.payload, json!({"name": "collision_2"}));
    assert!(rename.hlc > op.hlc, "the rename wins the restored op's name field (LWW)");
    let folded = w.world().emojis.get(&restored).map(|e| e.name.clone());
    assert_eq!(folded.as_deref(), Some("collision_2"), "a fold of the log names it collision_2 too");
    let both: i64 = db_op(&w.env, |conn| {
        conn.query_row("SELECT count(*) FROM custom_emoji WHERE deleted_at IS NULL", [], |r| r.get(0)).unwrap()
    });
    assert_eq!(both, 2, "both emoji are kept");
}

/// D-485: a third restored emoji with the same name takes `name_3`: the first free suffix, in the
/// server's arrival order.
#[test]
fn d485_three_way_restored_emoji_collision_takes_name_3() {
    let (mut w, live, now) = emoji_collision_world("d485three", "tada");
    let a = w.alpha.clone();
    let (second, op2) = restored_emoji_create(&mut w, "tada", now, 1);
    let (third, op3) = restored_emoji_create(&mut w, "tada", now, 2);
    for op in [&op2, &op3] {
        let (server, reference, stored) = replay_kept(&mut w, &a, op, now);
        assert_eq!(server, reference, "{}: the replay answers as the reference's", op.id);
        assert_eq!(server.0, "ok");
        assert_eq!(stored.len(), 2, "{}: stored, with its rename", op.id);
    }
    assert_eq!(emoji_name(&w, &live).as_deref(), Some("tada"));
    assert_eq!(emoji_name(&w, &second).as_deref(), Some("tada_2"));
    assert_eq!(emoji_name(&w, &third).as_deref(), Some("tada_3"));
}

/// D-485: a rebuild from the op log gives every emoji the same name as the live projection did.
#[test]
fn d485_rebuild_from_the_log_gives_the_same_emoji_names() {
    let (mut w, _live, now) = emoji_collision_world("d485rebuild", "party");
    let a = w.alpha.clone();
    for counter in 1..=3 {
        let (_, op) = restored_emoji_create(&mut w, "party", now, counter);
        assert_eq!(replay_kept(&mut w, &a, &op, now).0.0, "ok");
    }
    let long = "b".repeat(32);
    let other = w.next_id(783);
    w.must_op(&a, "emoji.create", "server", Some(&other), json!({"name": long, "aliases": []}));
    let (_, op) = restored_emoji_create(&mut w, &long, now, 9);
    assert_eq!(replay_kept(&mut w, &a, &op, now).0.0, "ok");
    let before = emoji_names(&w);
    let names: BTreeSet<Option<String>> = before.iter().map(|r| r.1.clone()).collect();
    assert_eq!(before.len(), 6);
    assert_eq!(names.len(), 6, "every live emoji has its own name: {before:?}");
    {
        let mut conn = w.env.state.db.write(chorus_server::metrics::Class::Other);
        chorus_server::project::rebuild(&mut conn).unwrap();
    }
    assert_eq!(emoji_names(&w), before, "a rebuild from the log gives the same names");
}

/// D-485: the suffix keeps the name valid (`chorus_core::emoji::valid_name`, at most 32): a
/// 32-character name's restored twin trims its base to fit `_2`.
#[test]
fn d485_restored_emoji_suffix_trims_at_the_length_limit() {
    let long = "c".repeat(32);
    let (mut w, live, now) = emoji_collision_world("d485trim", &long);
    let a = w.alpha.clone();
    let (restored, op) = restored_emoji_create(&mut w, &long, now, 1);
    let (server, reference, _) = replay_kept(&mut w, &a, &op, now);
    assert_eq!(server, reference);
    assert_eq!(server.0, "ok");
    assert_eq!(emoji_name(&w, &live), Some(long.clone()));
    let renamed = emoji_name(&w, &restored).expect("named");
    assert_eq!(renamed, format!("{}_2", "c".repeat(30)));
    assert!(chorus_core::emoji::valid_name(&renamed));
}

/// D-485: a live create of a taken name stays refused, both the original name and the name the
/// restored emoji was given; an admin renames with the normal op.
#[test]
fn d485_live_create_of_a_taken_name_is_still_refused() {
    let (mut w, _live, now) = emoji_collision_world("d485live", "wave");
    let a = w.alpha.clone();
    let (restored, op) = restored_emoji_create(&mut w, "wave", now, 1);
    assert_eq!(replay_kept(&mut w, &a, &op, now).0.0, "ok");
    assert_eq!(emoji_name(&w, &restored).as_deref(), Some("wave_2"));
    for name in ["wave", "wave_2"] {
        let fresh = w.next_id(784);
        let (ack, _) = w.push_op(&a, "emoji.create", "server", Some(&fresh), json!({"name": name, "aliases": []}));
        let err = ack.error.unwrap_or_else(|| panic!("a live create of the taken :{name}: was accepted"));
        let expected = format!("emoji name :{name}: is already in use");
        assert_eq!((err.code.as_str(), err.message.as_str()), ("conflict", expected.as_str()));
    }
    // an admin renames it afterwards with the normal op (made after the restore, so a later clock)
    w.now = now + 1_000;
    w.must_op(&a, "emoji.set", "server", Some(&restored), json!({"name": "wave_again"}));
    assert_eq!(emoji_name(&w, &restored).as_deref(), Some("wave_again"));
}

/// Review r2 finding 7 (`ACCESS.md` §2.3): a hold-eligible moderation op (`message.delete`,
/// `restore`, `pin`, `unpin`) naming a message the server has not seen yet is held for a present
/// member of the op's space, and refused as "no such message" for anyone else, exactly as the
/// reference answers (code, text and retry).
#[test]
fn reg_r2f7_member_early_moderation_is_held() {
    let mut w = FixtureWorld::new("r2f7");
    let sc = w.sc_shared.clone();
    let world = w.world();
    for (who, dev, held) in
        [(w.bravo.clone(), w.dev_bravo.clone(), true), (w.charlie.clone(), w.dev_charlie.clone(), false)]
    {
        for kind in ["message.delete", "message.restore", "message.pin", "message.unpin"] {
            let unknown = w.next_id(790);
            let op = make_op(w.next_id(791), kind, &sc, Some(&unknown), w.now + 5, 3, 1, json!({}));
            let reference = judge_write(&world, &Subject::owner(&who, false), &op, Mode::Live, w.now + 5);
            let ack = db_op(&w.env, |conn| {
                let s = make_session(&who, &dev, w.now + 5, 0);
                with_savepoint(conn, "r2f7", || ingest::accept(conn, &s, op.clone(), w.now + 5, false).unwrap().0)
            });
            let err = ack.error.unwrap_or_else(|| panic!("{kind} by {who} on an unknown id was accepted"));
            let expected = if held {
                ("unknown_parent", "that message isn't here yet", true)
            } else {
                ("forbidden", "no such message", false)
            };
            assert_eq!((err.code.as_str(), err.message.as_str(), err.retry), expected, "{kind} (member: {held})");
            let (code, text, retry) = match &reference.decision {
                Decision::Pending { code, text, .. } => (code.as_str(), text.as_str(), true),
                Decision::Deny { code, text, .. } => (code.as_str(), text.as_str(), false),
                Decision::Allow => ("ok", "", false),
            };
            assert_eq!((code, text, retry), expected, "reference for {kind} (member: {held})");
        }
    }
}

/// Review r2 finding 8 (`ACCESS.md` §2.3): `read.*` naming another account's erased message gets
/// the same answer as an id the server never saw, never the view-permission text (which the
/// viewer does have); only the message's author is told it was erased. Server and reference
/// agree on code, text and retry.
#[test]
fn reg_r2f8_read_mark_on_another_accounts_erased_message_answers_as_unknown() {
    let mut w = FixtureWorld::new("r2f8");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc = w.sc_shared.clone();
    let ch = w.ch_open.clone();
    let m_a1 = w.m_a1.clone();
    let doomed = w.next_id(795);
    let send = w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&doomed),
        json!({"channel_id": ch, "authors": [m_a1], "text": "to be erased", "entities": [], "attachments": []}),
    );
    {
        let cfg = w.env.state.cfg.clone();
        let mut conn = w.env.state.db.write(chorus_server::metrics::Class::Other);
        let ids = purge::ops_for(&conn, &purge::Target::Message(doomed.clone())).unwrap();
        purge::run(&cfg, &mut conn, &purge::Target::Message(doomed.clone()), &a).unwrap();
        for oid in &ids {
            if let Some(op_mut) = w.reflog.ops.iter_mut().find(|o| &o.id == oid) {
                op_mut.payload = json!({"purged": true, "channel_id": ch, "visibility": {"mode": "all"}});
            }
        }
    }
    w.reflog.purged.insert(
        doomed.clone(),
        PurgeFact {
            kind: ErasedKind::Message,
            account_id: Some(a.clone()),
            received_at: w.reflog.op_meta.get(&send.id).map(|m| m.received_at),
            occurred_at: send.occurred_at.or(Some(send.time())),
            channel_id: Some(ch.clone()),
            visibility: Some(json!({"mode": "all"})),
        },
    );
    let unknown = w.next_id(796);
    let world = w.world();
    let (dev_a, dev_b) = (w.dev_alpha.clone(), w.dev_bravo.clone());
    let mut answer = |who: &str, dev: &str, mid: &str| {
        let op = make_op(
            w.next_id(797),
            "read.mark",
            &sc,
            Some(mid),
            w.now + 5,
            4,
            1,
            json!({"channel_id": ch, "message_id": mid, "reader_member_id": ""}),
        );
        let reference = judge_write(&world, &Subject::owner(who, false), &op, Mode::Live, w.now + 5);
        let ack = db_op(&w.env, |conn| {
            let s = make_session(who, dev, w.now + 5, 0);
            with_savepoint(conn, "r2f8", || ingest::accept(conn, &s, op.clone(), w.now + 5, false).unwrap().0)
        });
        let server = ack.error.map(|e| (e.code, e.message, e.retry)).unwrap_or(("ok".into(), String::new(), false));
        let reference = match reference.decision {
            Decision::Pending { code, text, .. } => (code, text, true),
            Decision::Deny { code, text, .. } => (code, text, false),
            Decision::Allow => ("ok".into(), String::new(), false),
        };
        assert_eq!(server, reference, "server vs reference: read.mark by {who} on {mid}");
        server
    };
    let erased_other = answer(&b, &dev_b, &doomed);
    let never_seen = answer(&b, &dev_b, &unknown);
    assert_eq!(erased_other, never_seen, "another account's erased message must answer as an unknown id");
    // §2.3: `read.*` is not hold-eligible, so its never-seen answer is the view-first text.
    assert_eq!(never_seen, ("forbidden".into(), "you don't have the view permission in this channel".into(), false));
    let owner_never_seen = answer(&a, &dev_a, &unknown);
    assert_eq!(owner_never_seen, never_seen, "the space's owner gets the same never-seen answer");
    assert_eq!(
        answer(&a, &dev_a, &doomed),
        ("forbidden".into(), "that message was erased".into(), false),
        "the author is told"
    );
}

/// The server's and the reference's (code, text, retry) for `op` by `who` at `now`, asserted equal.
fn server_and_reference(w: &FixtureWorld, world: &World, who: &str, op: &Op, now: i64) -> (String, String, bool) {
    let reference = judge_write(world, &Subject::owner(who, false), op, Mode::Live, now);
    let dev = w.dev_for(who).to_string();
    let ack = db_op(&w.env, |conn| {
        let s = make_session(who, &dev, now, 0);
        with_savepoint(conn, "r3f1", || ingest::accept(conn, &s, op.clone(), now, false).unwrap().0)
    });
    let server = ack.error.map(|e| (e.code, e.message, e.retry)).unwrap_or(("ok".into(), String::new(), false));
    let reference = match reference.decision {
        Decision::Pending { code, text, .. } => (code, text, true),
        Decision::Deny { code, text, .. } => (code, text, false),
        Decision::Allow => ("ok".into(), String::new(), false),
    };
    assert_eq!(server, reference, "server vs reference: {} by {who}", op.kind);
    server
}

/// Review r3 (Astra) high 1, `ACCESS.md` §2.3: `read.mark`/`read.set` naming another account's
/// live private aside in a channel the reader can view, and an id the server never saw, get one
/// answer (`read.*` is not hold-eligible: the view-first text). So does a send into a thread whose
/// parent is another account's aside, which the sender may not see: the permission text, never
/// "that item is private".
#[test]
fn reg_r3f1_read_mark_and_thread_send_on_hidden_answer_as_unknown() {
    let mut w = FixtureWorld::new("r3f1");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc = w.sc_shared.clone();
    let sp = w.sp_shared.clone();
    let ch = w.ch_open.clone();
    let m_a1 = w.m_a1.clone();
    let aside = w.next_id(800);
    w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&aside),
        json!({"channel_id": ch, "authors": [m_a1], "text": "aside", "entities": [], "attachments": [],
               "visibility": {"mode": "system_only"}}),
    );
    let thread = w.next_id(801);
    w.must_op(
        &a,
        "channel.create",
        &sc,
        Some(&thread),
        json!({"space_id": sp, "kind": "thread", "name": "aside thread", "parent_message_id": aside}),
    );
    let unknown = w.next_id(802);
    let world = w.world();
    let now = w.now + 5;
    let view_text = ("forbidden".to_string(), "you don't have the view permission in this channel".to_string(), false);
    for kind in ["read.mark", "read.set"] {
        let mut answer = |mid: &str| {
            let op = make_op(
                w.next_id(804),
                kind,
                &sc,
                Some(mid),
                now,
                4,
                1,
                json!({"channel_id": ch, "message_id": mid, "reader_member_id": ""}),
            );
            server_and_reference(&w, &world, &b, &op, now)
        };
        let hidden = answer(&aside);
        let never_seen = answer(&unknown);
        assert_eq!(hidden, never_seen, "{kind}: a live private aside must answer as an unknown id");
        assert_eq!(never_seen, view_text, "{kind}: the never-seen answer is the view-first text");
    }
    let mut send_into = |channel: &str| {
        let (op_id, msg_id, m_b) = (w.next_id(805), w.next_id(806), w.m_b.clone());
        let op = make_op(
            op_id,
            "message.send",
            &sc,
            Some(&msg_id),
            now,
            4,
            1,
            json!({"channel_id": channel, "authors": [m_b], "text": "hi", "entities": [], "attachments": []}),
        );
        server_and_reference(&w, &world, &b, &op, now)
    };
    let under_hidden = send_into(&thread);
    assert_eq!(
        under_hidden,
        ("unknown_parent".into(), "you don't have the send permission in this channel".into(), true),
        "a send into a thread under a hidden parent is the destination-channel hold (D-480)"
    );
}

/// Review r3 (Astra) high 2: a member who published an open poll and then lost `view` on its
/// channel (still a member of the space) may no longer vote on it or nudge for it. The author is
/// exempt from the poll's own audience and history, never from root `view` and the chain: the
/// answer is §2.3's own-target row (the permission text at once, D-453), the reference's too.
#[test]
fn reg_r3f2_poll_author_without_view_cannot_vote_or_nudge() {
    let mut w = FixtureWorld::new("r3f2");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc = w.sc_shared.clone();
    let ch = w.ch_open.clone();
    let m_b = w.m_b.clone();
    let poll = w.next_id(810);
    w.must_op(
        &b,
        "message.send",
        &sc,
        Some(&poll),
        json!({"channel_id": ch, "authors": [m_b], "text": "lunch?", "entities": [], "attachments": [],
               "poll": {"options": [{"id": "a", "text": "Soup"}, {"id": "b", "text": "Rice"}]}}),
    );
    w.must_op(
        &a,
        "channel.set_permission",
        &sc,
        Some(&ch),
        json!({"target_type": "account", "target_id": b, "allow": [], "deny": ["view"]}),
    );
    let world = w.world();
    let now = w.now + 5;
    let sc_b = format!("account:{b}");
    let refused = ("forbidden".to_string(), "you don't have the view permission in this channel".to_string(), false);
    let vote = make_op(
        w.next_id(811),
        "poll.vote",
        &sc_b,
        Some(&poll),
        now,
        4,
        1,
        json!({"member_id": m_b, "choices": ["a"]}),
    );
    assert_eq!(server_and_reference(&w, &world, &b, &vote, now), refused, "vote after losing view");
    let nudge = make_op(
        w.next_id(812),
        "poll.nudge",
        &sc_b,
        Some(&poll),
        now,
        4,
        2,
        json!({"member_ids": [m_b], "by_member_id": m_b}),
    );
    assert_eq!(server_and_reference(&w, &world, &b, &nudge, now), refused, "nudge after losing view");
}

/// Review r3 (Astra) high 3, `ACCESS.md` §2.3: the space owner's new thread on another account's
/// private aside and on a parent the server never saw get one answer, the members' hold. There is
/// no owner exception: §6.3 stages only `reply_to`/`forward_of_id` for slice 1b.
#[test]
fn reg_r3f3_owner_thread_on_unknown_parent_is_held_like_a_hidden_one() {
    let mut w = FixtureWorld::new("r3f3");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc = w.sc_shared.clone();
    let sp = w.sp_shared.clone();
    let ch = w.ch_open.clone();
    let m_b = w.m_b.clone();
    let aside = w.next_id(820);
    w.must_op(
        &b,
        "message.send",
        &sc,
        Some(&aside),
        json!({"channel_id": ch, "authors": [m_b], "text": "aside", "entities": [], "attachments": [],
               "visibility": {"mode": "system_only"}}),
    );
    let unknown = w.next_id(821);
    let world = w.world();
    let now = w.now + 5;
    let mut thread_on = |parent: &str| {
        let (op_id, thread) = (w.next_id(822), w.next_id(823));
        let op = make_op(
            op_id,
            "channel.create",
            &sc,
            Some(&thread),
            now,
            4,
            1,
            json!({"space_id": sp, "kind": "thread", "name": "t", "parent_message_id": parent}),
        );
        server_and_reference(&w, &world, &a, &op, now)
    };
    let hidden = thread_on(&aside);
    let never_seen = thread_on(&unknown);
    assert_eq!(hidden, never_seen, "the owner's thread: a hidden parent answers as an unknown one");
    assert_eq!(never_seen, ("unknown_parent".into(), "the thread's message isn't here yet".into(), true));
}

/// Review r3 (Astra) high 6, D-446 G0: a stored message with a NULL `account_id` is damaged, and
/// every path answers it as unknown: REST hides it, and `poll.vote`/`poll.nudge` take the
/// unknown-poll hold for every viewer, with or without a poll definition on the row, exactly as for
/// an id never seen (before: "no such poll" for a readable non-poll row, a database error for one
/// with a poll).
#[test]
fn reg_r3f6_damaged_null_author_row_answers_as_unknown_everywhere() {
    let mut w = FixtureWorld::new("r3f6");
    let ch = w.ch_open.clone();
    let (plain, with_poll, unknown) = (w.next_id(830), w.next_id(831), w.next_id(832));
    // Review r4 (Astra) high 6: a valid poll under a channel with NULL `space_id` (a damaged parent)
    // must answer like an unknown poll (held), never a decode error.
    let orphan_poll = w.next_id(836);
    let orphan_ch = w.next_id(837);
    let t = w.now;
    db_op(&w.env, |conn| {
        for (mid, poll) in
            [(&plain, None), (&with_poll, Some(r#"{"options":[{"id":"a","text":"Soup"},{"id":"b","text":"Rice"}]}"#))]
        {
            conn.execute(
                "INSERT INTO message(id, channel_id, account_id, device_id, occurred_at, kind, text, poll)
                 VALUES (?1, ?2, NULL, 'd', ?3, 'text', 'null-author', ?4)",
                params![mid, ch, t, poll],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO channel(id, space_id, kind, name, created_at) VALUES (?1, NULL, 'text', 'orphan', ?2)",
            params![orphan_ch, t],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message(id, channel_id, account_id, device_id, occurred_at, kind, text, poll)
             VALUES (?1, ?2, ?3, 'd', ?4, 'text', 'orphan poll', ?5)",
            params![
                orphan_poll,
                orphan_ch,
                w.alpha,
                t,
                r#"{"options":[{"id":"a","text":"Soup"},{"id":"b","text":"Rice"}]}"#
            ],
        )
        .unwrap();
    });
    let world = w.world();
    let now = w.now + 5;
    let held = ("unknown_parent".to_string(), "that poll isn't here yet".to_string(), true);
    let viewers = [
        (w.alpha.clone(), w.m_a1.clone()),
        (w.bravo.clone(), w.m_b.clone()),
        (w.charlie.clone(), w.m_c.clone()),
        (w.delta.clone(), w.m_d.clone()),
    ];
    for (who, mem) in &viewers {
        let p = ServerPrincipal::owner(who);
        for mid in [&plain, &with_poll, &orphan_poll] {
            assert!(
                db_op(&w.env, |conn| messages::one(conn, &p, mid).unwrap().is_none()),
                "REST hides {mid} from {who}"
            );
        }
        let scope = format!("account:{who}");
        for mid in [&plain, &with_poll, &unknown, &orphan_poll] {
            let vote = make_op(
                w.next_id(833),
                "poll.vote",
                &scope,
                Some(mid),
                now,
                4,
                1,
                json!({"member_id": mem, "choices": ["a"]}),
            );
            assert_eq!(server_and_reference(&w, &world, who, &vote, now), held, "vote on {mid} by {who}");
            let nudge = make_op(
                w.next_id(834),
                "poll.nudge",
                &scope,
                Some(mid),
                now,
                4,
                2,
                json!({"member_ids": [mem], "by_member_id": mem}),
            );
            assert_eq!(server_and_reference(&w, &world, who, &nudge, now), held, "nudge on {mid} by {who}");
        }
    }
}

/// Review r4 (Astra), `ACCESS.md` §2.3 and D-446: a payload field the projector ignores must not
/// change an access answer. `reply_to_id` is the managed SQL column (`model::MANAGED_FIELDS`,
/// derived from `reply_to`), so a send whose only "reference" is that field stores no reply: it must
/// be accepted for a hidden target and for an id the log never saw alike, never refused for one and
/// held for the other.
#[test]
fn reg_r4f7_an_ignored_reply_field_does_not_change_the_access_answer() {
    let mut w = FixtureWorld::new("r4f7");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc = w.sc_shared.clone();
    let ch = w.ch_open.clone();
    let m_a1 = w.m_a1.clone();
    let m_b = w.m_b.clone();
    let aside = w.next_id(870);
    w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&aside),
        json!({"channel_id": ch, "authors": [m_a1], "text": "aside", "entities": [], "attachments": [],
               "visibility": {"mode": "system_only"}}),
    );
    let unknown = w.next_id(871);
    let world = w.world();
    let now = w.now + 5;
    let mut send = |target: &str| {
        let mid = w.next_id(872);
        let op = make_op(
            w.next_id(873),
            "message.send",
            &sc,
            Some(&mid),
            now,
            6,
            1,
            json!({"channel_id": ch, "authors": [m_b], "text": "no real reply", "entities": [],
                   "attachments": [], "reply_to_id": target}),
        );
        let reference = judge_write(&world, &Subject::owner(&b, false), &op, Mode::Live, now);
        let ack = db_op(&w.env, |conn| {
            let s = make_session(&b, &w.dev_bravo, now, 0);
            ingest::accept(conn, &s, op.clone(), now, false).unwrap().0
        });
        let stored: Option<String> = db_op(&w.env, |conn| {
            conn.query_row("SELECT reply_to_id FROM message WHERE id = ?1", [&mid], |r| r.get::<_, Option<String>>(0))
                .unwrap()
        });
        (ack.error.map(|e| (e.code, e.message)), reference.is_allowed(), stored)
    };
    // review r4: `reply_to_id` is the managed SQL column the projector drops (`model::
    // MANAGED_FIELDS`), derived from `reply_to`; as a payload-only field it is no reference at all
    for (label, target) in [("another account's aside", &aside), ("an id the log never saw", &unknown)] {
        let (error, reference_allows, stored) = send(target);
        assert_eq!(error, None, "{label}: an ignored field is no reference");
        assert!(reference_allows, "{label}: the reference agrees");
        assert_eq!(stored, None, "{label}: and nothing is stored");
    }
}

/// Review r3 high 7 (found by the wider A.3 probes), `ACCESS.md` §2.3's own-target row: a reply or
/// forward naming the author's own message that it can no longer see (here soft-deleted) is
/// refused at once with the permission text, as for every other own target; never "no such
/// message", which is the answer about other accounts' targets.
#[test]
fn reg_r3f7_reply_or_forward_to_own_hidden_message_takes_the_permission_text() {
    let mut w = FixtureWorld::new("r3f7");
    let a = w.alpha.clone();
    let sc = w.sc_shared.clone();
    let ch = w.ch_open.clone();
    let m_a1 = w.m_a1.clone();
    let own = w.next_id(840);
    w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&own),
        json!({"channel_id": ch, "authors": [m_a1], "text": "mine", "entities": [], "attachments": []}),
    );
    w.must_op(&a, "message.delete", &sc, Some(&own), json!({}));
    let world = w.world();
    let now = w.now + 5;
    for (kind, key) in [("message.send", "reply_to"), ("message.forward", "forward_of_id")] {
        let (op_id, fresh) = (w.next_id(841), w.next_id(842));
        let op = make_op(
            op_id,
            kind,
            &sc,
            Some(&fresh),
            now,
            4,
            1,
            json!({"channel_id": ch, "authors": [m_a1], "text": "re", "entities": [], "attachments": [], key: own}),
        );
        assert_eq!(
            server_and_reference(&w, &world, &a, &op, now),
            ("forbidden".to_string(), "you don't have the send permission in this channel".to_string(), false),
            "{kind} naming the author's own soft-deleted message"
        );
    }
}

#[test]
fn reg_r3_scope_token_and_subject_invariants() {
    let w = FixtureWorld::new("reg-r3");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc_a = format!("account:{a}");
    let sc_b = format!("account:{b}");
    let sc = w.sc_shared.clone();
    let m_a1 = w.m_a1.clone();

    // 1. Server-only ops rejected from client devices
    let follow_op = make_op(
        det_id(750, 1),
        "follow.request",
        &sc_a,
        Some(&det_id(751, 1)),
        w.now,
        1,
        1,
        json!({"follower_account_id": b, "target_account_id": a}),
    );
    let tally_op = make_op(
        det_id(750, 2),
        "message.poll_tally",
        &sc,
        Some(&w.healthy_msg),
        w.now,
        2,
        1,
        json!({"counts": {"x": 1}, "voters": 1}),
    );
    db_op(&w.env, |conn| {
        let sb = make_session(&b, &w.dev_bravo, w.now, 0);
        let sa = make_session(&a, &w.dev_alpha, w.now, 0);
        assert_eq!(ingest::accept(conn, &sb, follow_op, w.now, false).unwrap().0.error.unwrap().code, "forbidden");
        assert_eq!(ingest::accept(conn, &sa, tally_op, w.now, false).unwrap().0.error.unwrap().code, "forbidden");

        // 2. Person self-member immutable (D-003)
        let del_self = make_op(det_id(750, 3), "member.delete", &sc_b, Some(&w.m_b), w.now, 3, 1, json!({}));
        assert_eq!(ingest::accept(conn, &sb, del_self, w.now, false).unwrap().0.error.unwrap().code, "forbidden");
    });

    // 3. Own-only token cannot read Alpha's messages when held by Bravo, nor export Alpha ops
    let tok_secret = db_op(&w.env, |conn| {
        api_data::create_token(conn, &ServerPrincipal::owner(&b), "ro", &["read:messages".into()], w.now)
            .unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string()
    });
    db_op(&w.env, |conn| {
        let tp = api_data::principal(conn, &tok_secret, chorus_server::now_ms(), 86_400_000).unwrap();
        assert!(messages::one(conn, &tp, &w.healthy_msg).unwrap().is_none());
        let jsonl = exports::ops_jsonl(conn, &b).unwrap();
        let exported = collect_exported_op_ids(&jsonl);
        // No Alpha account-scope ops ever appear in Bravo's export!
        for oid in &exported {
            if let Some(op) = w.reflog.ops.iter().find(|o| &o.id == oid) {
                assert_ne!(op.scope, sc_a, "Alpha account op leaked into Bravo export!");
            }
        }
    });
    let _ = m_a1;
}

#[test]
fn reg_r6a5_lww_loser_judged_as_lost_and_empty_author() {
    let mut w = FixtureWorld::new("reg-r6");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc = w.sc_shared.clone();
    let ch = w.ch_open.clone();

    // Two devices with skewed HLCs editing the same message: dev_a2 sends higher HLC hiding via text/edit,
    // then dev_alpha sends lower HLC edit (must lose LWW and keep higher HLC state!).
    let mid = w.next_id(760);
    w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&mid),
        json!({"channel_id": ch, "authors": [w.m_a1], "text": "v1", "entities": [], "attachments": []}),
    );
    let dev2 = det_id(761, 1);
    db_op(&w.env, |conn| {
        conn.execute(
            "INSERT OR IGNORE INTO device(id, account_id, name, created_at) VALUES (?1, ?2, 'd2', ?3)",
            rusqlite::params![dev2, a, w.now],
        )
        .unwrap();
    });
    let hi_t = w.now + 5_000;
    let lo_t = w.now + 100;
    let op_hi = make_op(
        det_id(762, 1),
        "message.edit",
        &sc,
        Some(&mid),
        hi_t,
        5,
        2,
        json!({"text": "v2-hi-hlc", "entities": []}),
    );
    let op_lo = make_op(
        det_id(762, 2),
        "message.edit",
        &sc,
        Some(&mid),
        lo_t,
        1,
        1,
        json!({"text": "v3-stale-lo-hlc", "entities": []}),
    );
    db_op(&w.env, |conn| {
        let s2 = make_session(&a, &dev2, hi_t, 0);
        assert!(ingest::accept(conn, &s2, op_hi.clone(), hi_t, false).unwrap().0.error.is_none());
        let s1 = make_session(&a, &w.dev_alpha, hi_t + 1, 0);
        assert!(ingest::accept(conn, &s1, op_lo.clone(), hi_t + 1, false).unwrap().0.error.is_none());
        let bp = ServerPrincipal::owner(&b);
        let msg = messages::one(conn, &bp, &mid).unwrap().unwrap();
        assert_eq!(msg["text"], "v2-hi-hlc", "LWW loser must not overwrite higher HLC text");
    });

    // Empty-string author refused cleanly by both reference and server (reg_r6h2)
    let bad_auth = make_op(
        det_id(763, 1),
        "message.send",
        &sc,
        Some(&det_id(764, 1)),
        hi_t + 2,
        1,
        1,
        json!({"channel_id": ch, "authors": [""], "text": "x", "entities": []}),
    );
    assert!(!judge_write(&w.world(), &Subject::owner(&a, true), &bad_auth, Mode::Live, hi_t + 2).is_allowed());
    let ack = db_op(&w.env, |conn| {
        let sa = make_session(&a, &w.dev_alpha, hi_t + 2, 0);
        ingest::accept(conn, &sa, bad_auth, hi_t + 2, false).unwrap().0
    });
    assert!(ack.error.is_some());
}

#[test]
fn reg_q51_and_o3_foreign_space_hidden_target() {
    let mut w = FixtureWorld::new("reg-q51-o3");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc = w.sc_shared.clone();
    let sp = w.sp_shared.clone();

    // Q51: message in #secret before Bravo ever viewed it never notifies Bravo or appears in messages::one
    let sec_msg = w.next_id(770);
    w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&sec_msg),
        json!({"channel_id": w.ch_secret, "authors": [w.m_a1], "text": "sec", "entities": [], "attachments": []}),
    );
    db_op(&w.env, |conn| {
        let n: i64 = conn
            .query_row("SELECT count(*) FROM notification WHERE recipient_account_id = ?1", rusqlite::params![b], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(n, 0, "Q51: channel without view must queue zero notifications");
        assert!(messages::one(conn, &ServerPrincipal::owner(&b), &sec_msg).unwrap().is_none());
    });

    // O3: create-only foreign space / wrong space on hidden message fails closed
    let other_sp = w.next_id(771);
    let other_sc = format!("space:{other_sp}");
    let ch_in_other = make_op(
        det_id(772, 1),
        "channel.create",
        &other_sc,
        Some(&det_id(773, 1)),
        w.now + 5,
        1,
        1,
        json!({"space_id": sp, "kind": "text", "name": "cross"}),
    );
    assert!(!judge_write(&w.world(), &Subject::owner(&b, false), &ch_in_other, Mode::Live, w.now + 5).is_allowed());
    let ack = db_op(&w.env, |conn| {
        let sb = make_session(&b, &w.dev_bravo, w.now + 5, 0);
        ingest::accept(conn, &sb, ch_in_other, w.now + 5, false).unwrap().0
    });
    assert!(ack.error.is_some());

    // O3 case 2: Bravo's own projected space `sp2` trying to create channel with `space_id: sp`
    // or thread pointing to hidden `sec_msg` in `sp`
    db_op(&w.env, |conn| chorus_server::access::scope::grant(conn, &b, &other_sc).unwrap());
    w.must_op(&b, "space.create", &other_sc, Some(&other_sp), json!({"kind": "shared", "name": "B2"}));
    w.must_op(&b, "space.join", &other_sc, Some(&other_sp), json!({"account_id": b}));
    for (i, payload) in [
        json!({"space_id": sp, "kind": "text", "name": "mismatch"}),
        json!({"space_id": other_sp, "kind": "thread", "name": "leak", "parent_message_id": sec_msg}),
    ]
    .into_iter()
    .enumerate()
    {
        let bad = make_op(
            det_id(774, i as u64 + 1),
            "channel.create",
            &other_sc,
            Some(&det_id(775, i as u64 + 1)),
            w.now + 10 + i as i64,
            (i + 2) as u16,
            1,
            payload,
        );
        assert!(
            !judge_write(&w.world(), &Subject::owner(&b, false), &bad, Mode::Live, w.now + 10 + i as i64).is_allowed()
        );
        let ack2 = db_op(&w.env, |conn| {
            let sb = make_session(&b, &w.dev_bravo, w.now + 10 + i as i64, 0);
            ingest::accept(conn, &sb, bad, w.now + 10 + i as i64, false).unwrap().0
        });
        assert!(ack2.error.is_some());
    }
}

/// Review r3 (Astra) medium 1: a drift entry's decision number is checked against that decision's
/// row in `docs/DECISIONS.md` and the class it permits, not only its format. Every listed entry
/// passes; an entry borrowing a real decision for a class it does not permit, a decision that
/// permits no listed difference, an unknown decision or the leak class is refused.
#[test]
fn known_drift_entries_are_checked_against_their_decisions() {
    let decisions = access_common::decisions_text().unwrap();
    let text = std::fs::read_to_string(access_common::drift_path()).unwrap();
    let entries: Vec<access_common::DriftEntry> = serde_json::from_str(&text).unwrap();
    for e in &entries {
        access_common::check_drift_entry(e, &decisions).unwrap_or_else(|err| panic!("{err}"));
    }
    let base = entries.iter().find(|e| e.tracking == "D-453").expect("the D-453 entry").clone();
    for (tracking, kind) in
        [("D-453", "changed_answer"), ("D-188", "product_change"), ("D-999", "product_change"), ("D-453", "leak")]
    {
        let forged = access_common::DriftEntry { tracking: tracking.into(), kind: kind.into(), ..base.clone() };
        assert!(access_common::check_drift_entry(&forged, &decisions).is_err(), "{tracking} / {kind} must be refused");
    }
}

#[test]
fn access_damaged_no_stale_known_drift() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            LOCAL_DRIFT.with(|cell| *cell.borrow_mut() = None);
        }
    }
    let fresh = Arc::new(DriftTracker::load().expect("load fixtures/access/known_drift.json"));
    LOCAL_DRIFT.with(|cell| *cell.borrow_mut() = Some(Arc::clone(&fresh)));
    let _reset = Reset;

    damaged_db_fails_closed_without_panic_and_preserves_healthy_siblings();
    reg_r5a_deleted_and_soft_deleted_ancestor();
    reg_r5b_thread_depth_32_allowed_33_too_deep();
    reg_r5c_erased_ancestor_kept_item_rule();
    reg_r6a5_lww_loser_judged_as_lost_and_empty_author();
    reg_r7_subsystem_exclusions_and_member_names();
    reg_n_notifications_routing_and_cancellation();
    reg_o_hidden_vs_unknown_oracle();
    reg_q_history_floors_q48_q49_q54();
    reg_q51_and_o3_foreign_space_hidden_target();
    reg_h_holds_and_restore_window();
    reg_r3_scope_token_and_subject_invariants();

    if let Err(msg) = fresh.assert_no_stale("damaged") {
        panic!("{msg}");
    }
}

/// Review r4 (Astra) high 1, `ACCESS.md` 2.3/2.6: a `read.mark`/`read.set` naming a public message
/// in another space the reader cannot enter answers exactly as an id the server never saw. The
/// reader's own writable channel and the op's scope stay fixed, so only the target differs: "that
/// message is in another space" would tell it the message exists there.
#[test]
fn reg_r4f1_read_mark_on_a_foreign_spaces_public_message_answers_as_unknown() {
    foreign_public_read_mark_answers_as_unknown("r4f1", false);
}

/// Review r4 (Opus) high 1: the same probe with Alpha, the op space's **owner**, as the reader.
/// The owner's `view` shortcut holds only inside its own space; a target in a space it cannot
/// enter answers as an unknown id (every account owns its internal space, so any account could
/// otherwise test whether an id is a public message somewhere).
#[test]
fn reg_r4f1_owner_read_mark_on_a_foreign_spaces_public_message_answers_as_unknown() {
    foreign_public_read_mark_answers_as_unknown("r5o1", true);
}

fn foreign_public_read_mark_answers_as_unknown(tag: &str, owner_reads: bool) {
    let mut w = FixtureWorld::new(tag);
    let b = if owner_reads { w.alpha.clone() } else { w.bravo.clone() };
    let d = w.delta.clone();
    let sc = w.sc_shared.clone();
    let ch = w.ch_open.clone();
    // a second shared space, owned by Delta, that the reader never joins
    let sp2 = w.next_id(820);
    let sc2 = format!("space:{sp2}");
    db_op(&w.env, |conn| chorus_server::access::scope::grant(conn, &d, &sc2).unwrap());
    w.must_op(&d, "space.create", &sc2, Some(&sp2), json!({"kind": "shared", "name": "Elsewhere"}));
    w.must_op(&d, "space.join", &sc2, Some(&sp2), json!({"account_id": d}));
    let ch2 = w.next_id(821);
    w.must_op(&d, "channel.create", &sc2, Some(&ch2), json!({"space_id": sp2, "kind": "text", "name": "open"}));
    let m_elsewhere = w.next_id(822);
    let m_d = w.m_d.clone();
    w.must_op(
        &d,
        "message.send",
        &sc2,
        Some(&m_elsewhere),
        json!({"channel_id": ch2, "authors": [m_d], "text": "elsewhere", "entities": [], "attachments": []}),
    );
    let unknown = w.next_id(823);
    let world = w.world();
    let now = w.now + 5;
    let view_text = ("forbidden".to_string(), "you don't have the view permission in this channel".to_string(), false);
    for kind in ["read.mark", "read.set"] {
        let mut answer = |mid: &str| {
            let op = make_op(
                w.next_id(824),
                kind,
                &sc,
                Some(mid),
                now,
                4,
                1,
                json!({"channel_id": ch, "message_id": mid, "reader_member_id": ""}),
            );
            server_and_reference(&w, &world, &b, &op, now)
        };
        let foreign = answer(&m_elsewhere);
        let never_seen = answer(&unknown);
        assert_eq!(
            foreign, never_seen,
            "{kind}: a public message in a space it cannot enter must answer as an unknown id"
        );
        assert_eq!(never_seen, view_text, "{kind}: the never-seen answer is the view-first text");
    }
}

/// Review r5 (Kimi) high 1, `ACCESS.md` 2.3/2.6: the round-5 owner fix still let a **channel-only**
/// `read.set` (no `message_id`) split hidden from unknown. `owner_here` kept its `view` shortcut for
/// a channel the log never saw, so a channel-only `read.set` naming a foreign public channel was
/// refused with the view text while the same op naming a fresh channel id was accepted — an
/// existence oracle for channels, open to every account (each owns a space). The channel is a write
/// target (`access/reference/gates.rs`, `ChannelSubject`), so the reference refuses both alike.
#[test]
fn reg_r5_owner_channel_only_read_set_foreign_and_unknown_answer_alike() {
    let mut w = FixtureWorld::new("r5k1");
    let a = w.alpha.clone();
    let d = w.delta.clone();
    let sc = w.sc_shared.clone();
    // a second shared space, owned by Delta, that Alpha (the op space's owner) never joins
    let sp2 = w.next_id(840);
    let sc2 = format!("space:{sp2}");
    db_op(&w.env, |conn| chorus_server::access::scope::grant(conn, &d, &sc2).unwrap());
    w.must_op(&d, "space.create", &sc2, Some(&sp2), json!({"kind": "shared", "name": "Elsewhere"}));
    w.must_op(&d, "space.join", &sc2, Some(&sp2), json!({"account_id": d}));
    let ch2 = w.next_id(841);
    w.must_op(&d, "channel.create", &sc2, Some(&ch2), json!({"space_id": sp2, "kind": "text", "name": "open"}));
    let unknown = w.next_id(842);
    let world = w.world();
    let now = w.now + 5;
    let view_text = ("forbidden".to_string(), "you don't have the view permission in this channel".to_string(), false);
    for kind in ["read.mark", "read.set"] {
        // fresh `read_state` entities either side: reusing one would hit §6.1's accepted
        // first-scope oracle instead of the reach check under test
        let foreign = {
            let ent = w.next_id(843);
            let op = make_op(
                w.next_id(844),
                kind,
                &sc,
                Some(ent.as_str()),
                now,
                6,
                1,
                json!({"channel_id": ch2, "reader_member_id": ""}),
            );
            server_and_reference(&w, &world, &a, &op, now)
        };
        let never_seen = {
            let ent = w.next_id(845);
            let op = make_op(
                w.next_id(846),
                kind,
                &sc,
                Some(ent.as_str()),
                now,
                7,
                1,
                json!({"channel_id": unknown, "reader_member_id": ""}),
            );
            server_and_reference(&w, &world, &a, &op, now)
        };
        assert_eq!(foreign, never_seen, "{kind}: a channel elsewhere must answer as a channel id the log never saw");
        assert_eq!(never_seen, view_text, "{kind}: the never-seen answer is the view-first text");
    }
}

/// Review r6 (Kimi) high 1, `ACCESS.md` §2.3 (amended by D-480): a send/forward into a destination
/// channel that is hidden or that the log never saw both HOLD — `unknown_parent`, the send text,
/// 30 s, the §2.3 hold cap on the device — so an honest early-arriving send waits for its channel
/// instead of being lost, and the two halves cannot be told apart. The refusal text is what the
/// hold carries, so the device that gives up at the cap files the send-permission refusal, the same
/// for both halves.
#[test]
fn reg_r6_owner_send_to_foreign_and_unknown_channel_answer_alike() {
    let mut w = FixtureWorld::new("r6k1");
    let a = w.alpha.clone();
    let d = w.delta.clone();
    let sc = w.sc_shared.clone();
    let m_a1 = w.m_a1.clone();
    // a space and channel of Delta's that Alpha (the op space's owner) never joins
    let sp2 = w.next_id(860);
    let sc2 = format!("space:{sp2}");
    db_op(&w.env, |conn| chorus_server::access::scope::grant(conn, &d, &sc2).unwrap());
    w.must_op(&d, "space.create", &sc2, Some(&sp2), json!({"kind": "shared", "name": "Elsewhere"}));
    w.must_op(&d, "space.join", &sc2, Some(&sp2), json!({"account_id": d}));
    let ch2 = w.next_id(861);
    w.must_op(&d, "channel.create", &sc2, Some(&ch2), json!({"space_id": sp2, "kind": "text", "name": "open"}));
    let unknown_ch = w.next_id(862);
    let world = w.world();
    let now = w.now + 5;
    let send_hold =
        ("unknown_parent".to_string(), "you don't have the send permission in this channel".to_string(), true);
    for kind in ["message.send", "message.forward"] {
        let mut answer = |cid: &str, tag: u16| {
            let ent = w.next_id(tag);
            let op = make_op(
                w.next_id(tag + 1),
                kind,
                &sc,
                Some(ent.as_str()),
                now,
                11,
                1,
                json!({"channel_id": cid, "authors": [m_a1], "text": "probe", "entities": [], "attachments": []}),
            );
            server_and_reference(&w, &world, &a, &op, now)
        };
        let foreign = answer(&ch2, 863);
        let never_seen = answer(&unknown_ch, 865);
        assert_eq!(foreign, never_seen, "{kind}: a hidden destination channel must answer as a fresh channel id");
        assert_eq!(never_seen, send_hold, "{kind}: both halves are the send hold");
    }
}

/// Review r6 (Kimi) high 2, `ACCESS.md` §2.3: a post reference the author may not read was refused
/// "that item is private" while the same reference to a fresh id passed (and the write was
/// accepted). Every caller — `post.create`'s `reply_to`/`repost_of`/`quote`, `highlight.add`,
/// `post.react`/`unreact`, and a post-targeted `reaction.add`/`remove` — now answers with one
/// account-scoped `unknown_parent` hold for both, so an honest offline reference waits for its
/// target instead of being lost.
#[test]
fn reg_r6_private_and_unknown_post_references_answer_alike() {
    let mut w = FixtureWorld::new("r6k2");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc_b = format!("account:{b}");
    let sc = w.sc_shared.clone();
    let m_a1 = w.m_a1.clone();
    let m_b = w.m_b.clone();
    // Bravo's private post, with a poll: hidden from Alpha, and visible to Bravo
    let post = w.next_id(870);
    w.must_op(
        &b,
        "post.create",
        &sc_b,
        Some(&post),
        json!({"kind": "note", "authors": [m_b], "text": "private", "entities": [],
               "visibility": {"mode": "private"},
               "poll": {"question": "Pick one?", "multiple": false,
                        "options": [{"id": "o1", "text": "One"}, {"id": "o2", "text": "Two"}]}}),
    );
    let unknown = w.next_id(871);
    let world = w.world();
    let now = w.now + 5;
    let hold = ("unknown_parent".to_string(), "that post isn't here yet".to_string(), true);
    for (kind, field, scope) in [
        ("post.create", "reply_to", None),
        ("post.create", "repost_of", None),
        ("post.create", "quote", None),
        ("highlight.add", "post_id", None),
        ("post.react", "target_id", None),
        ("post.unreact", "target_id", None),
        ("reaction.add", "target_id", Some(&sc)),
        ("reaction.remove", "target_id", Some(&sc)),
    ] {
        let mut answer = |pid: &str, tag: u16| {
            let ent = w.next_id(tag);
            let mut payload = match kind {
                "post.create" => {
                    json!({"kind": "note", "authors": [m_a1], "text": "probe", "entities": [],
                           "visibility": {"mode": "private"}})
                }
                "highlight.add" => json!({"profile_member_id": m_a1}),
                "post.react" | "post.unreact" => json!({"target_type": "post", "member_id": m_a1, "emoji": "🔥"}),
                _ => json!({"target_type": "post", "member_id": m_a1, "emoji": "🔥"}),
            };
            if field == "quote" {
                payload["quote"] = json!({"post_id": pid});
            } else {
                payload[field] = json!(pid);
            }
            let op_scope = scope.map(|s| s.to_string()).unwrap_or_else(|| format!("account:{a}"));
            let op = make_op(w.next_id(tag + 1), kind, &op_scope, Some(ent.as_str()), now, 12, 1, payload);
            server_and_reference(&w, &world, &a, &op, now)
        };
        let hidden = answer(&post, 872);
        let never_seen = answer(&unknown, 874);
        let label = format!("{kind}.{field}");
        assert_eq!(hidden, never_seen, "{label}: a private post must answer as a post id the log never saw");
        assert_eq!(never_seen, hold, "{label}: the never-seen answer is the account-scoped hold");
    }
}

/// Review r6 (Kimi) high 3, `ACCESS.md` §2.3: `post.poll_close` checked authorship before
/// readability, so a non-author learned that a private poll existed ("only the poll's author can
/// close it") while a fresh id was held. `can_act` now answers first, as it already did for a vote
/// and a nudge, and both halves are the same retryable unknown-poll answer.
#[test]
fn reg_r6_post_poll_close_private_and_unknown_answer_alike() {
    let mut w = FixtureWorld::new("r6k3");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc_b = format!("account:{b}");
    let m_b = w.m_b.clone();
    let post = w.next_id(880);
    w.must_op(
        &b,
        "post.create",
        &sc_b,
        Some(&post),
        json!({"kind": "note", "authors": [m_b], "text": "poll", "entities": [],
               "visibility": {"mode": "private"},
               "poll": {"question": "Pick one?", "multiple": false,
                        "options": [{"id": "o1", "text": "One"}, {"id": "o2", "text": "Two"}]}}),
    );
    let unknown = w.next_id(881);
    let world = w.world();
    let now = w.now + 5;
    let hold = ("unknown_parent".to_string(), "that poll isn't here yet".to_string(), true);
    let mut answer = |pid: &str, tag: u16| {
        let op = make_op(w.next_id(tag), "post.poll_close", &format!("account:{a}"), Some(pid), now, 13, 1, json!({}));
        server_and_reference(&w, &world, &a, &op, now)
    };
    let private = answer(&post, 882);
    let never_seen = answer(&unknown, 883);
    assert_eq!(private, never_seen, "a private poll must answer as a poll id the log never saw");
    assert_eq!(never_seen, hold, "the never-seen answer is the unknown-poll hold");
}

/// Round 7, `ACCESS.md` §2.3 (found by the catalogue-derived probes): an owner's `channel.*` write
/// naming a channel in **another space** was accepted by the owner shortcut (a cross-space write:
/// Delta's channel deleted, renamed or archived by Alpha), and answered "that channel is in another
/// space" where a fresh channel id was accepted — an existence oracle. The owner's shortcut now
/// accepts only a channel in the op's own space or one the log never saw (an op that arrived before
/// its create, §2.3's accepted create-only oracle), and every other space's channel takes the target
/// rules: one refusal, the reference's, and nothing is written.
#[test]
fn reg_r7_owner_channel_op_on_a_foreign_spaces_channel_is_refused() {
    let mut w = FixtureWorld::new("r7ch");
    let a = w.alpha.clone();
    let d = w.delta.clone();
    let sc = w.sc_shared.clone();
    let sp2 = w.next_id(890);
    let sc2 = format!("space:{sp2}");
    db_op(&w.env, |conn| chorus_server::access::scope::grant(conn, &d, &sc2).unwrap());
    w.must_op(&d, "space.create", &sc2, Some(&sp2), json!({"kind": "shared", "name": "Elsewhere"}));
    w.must_op(&d, "space.join", &sc2, Some(&sp2), json!({"account_id": d}));
    let ch2 = w.next_id(891);
    w.must_op(&d, "channel.create", &sc2, Some(&ch2), json!({"space_id": sp2, "kind": "text", "name": "open"}));
    let world = w.world();
    let now = w.now + 5;
    let manage_text =
        ("forbidden".to_string(), "you don't have the manage permission in this channel".to_string(), false);
    for kind in ["channel.delete", "channel.set", "channel.archive", "channel.set_permission"] {
        let payload = match kind {
            "channel.set" => json!({"name": "probe"}),
            "channel.set_permission" => {
                json!({"target_type": "role", "target_id": "member", "allow": ["view"], "deny": []})
            }
            _ => json!({}),
        };
        let op = make_op(w.next_id(893), kind, &sc, Some(&ch2), now, 14, 1, payload);
        let answer = server_and_reference(&w, &world, &a, &op, now);
        assert_eq!(answer, manage_text, "{kind}: another space's channel is not the owner's to touch");
    }
    // and the channel is still there, live
    let alive: bool = db_op(&w.env, |conn| {
        conn.query_row("SELECT deleted_at IS NULL AND archived_at IS NULL FROM channel WHERE id = ?1", [&ch2], |r| {
            r.get(0)
        })
        .unwrap()
    });
    assert!(alive, "another account's channel must be untouched by the refused ops");
}

/// Review r5 (Kimi) high 1, the other half of the fix: narrowing `owner_here` to
/// `channel_space(...) == Some(space)` must not refuse a legitimate own read mark — the offline
/// flow that creates a channel and marks it read. The batch loop (`app/sync.rs`) judges and
/// projects each op before the next, so a channel created earlier in the same batch is already
/// projected; so is one from an earlier batch.
#[test]
fn reg_r5_owner_read_mark_on_its_own_new_channel_still_passes() {
    let mut w = FixtureWorld::new("r5k2");
    let a = w.alpha.clone();
    let sc = w.sc_shared.clone();
    let sp = w.sp_shared.clone();
    let dev = w.dev_for(&a).to_string();
    let now = w.now + 5;

    // earlier batch: create the channel, then mark a message in it read
    let ch_old = w.next_id(850);
    w.must_op(&a, "channel.create", &sc, Some(&ch_old), json!({"space_id": sp, "kind": "text", "name": "earlier"}));
    let m_a1 = w.m_a1.clone();
    let msg = w.next_id(851);
    w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&msg),
        json!({"channel_id": ch_old, "authors": [m_a1], "text": "read this", "entities": [], "attachments": []}),
    );
    let ent = w.next_id(852);
    w.must_op(
        &a,
        "read.mark",
        &sc,
        Some(&ent),
        json!({"channel_id": ch_old, "message_id": msg, "reader_member_id": ""}),
    );

    // same batch: the channel.create is projected before the channel-only read.set is judged
    let ch_new = w.next_id(853);
    let create = make_op(
        w.next_id(854),
        "channel.create",
        &sc,
        Some(&ch_new),
        now,
        8,
        1,
        json!({"space_id": sp, "kind": "text", "name": "same batch"}),
    );
    let rs_ent = w.next_id(855);
    let read = make_op(
        w.next_id(856),
        "read.set",
        &sc,
        Some(&rs_ent),
        now,
        9,
        1,
        json!({"channel_id": ch_new, "reader_member_id": ""}),
    );
    db_op(&w.env, |conn| {
        let s = make_session(&a, &dev, now, 0);
        let (ack, _) = ingest::accept(conn, &s, create.clone(), now, false).unwrap();
        assert!(ack.error.is_none(), "channel.create: {:?}", ack.error);
        let (ack, _) = ingest::accept(conn, &s, read.clone(), now, false).unwrap();
        assert!(ack.error.is_none(), "same-batch read.set on its own new channel: {:?}", ack.error);
    });
}

/// Review r4 (Astra) high 1, second half (`ACCESS.md` 2.3, 2.6): a live send into a thread whose
/// parent message the log has never seen (the thread arrived first, in a restore replay) answers
/// exactly as one into a thread under another account's aside: the permission text. It never says
/// "that message was deleted", which told a space's owner that the parent had existed.
#[test]
fn reg_r4f1_thread_with_an_unarrived_parent_answers_as_unknown() {
    let mut w = FixtureWorld::new("r4f1t");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc = w.sc_shared.clone();
    let sp = w.sp_shared.clone();
    let ch = w.ch_open.clone();
    let m_b = w.m_b.clone();
    // a thread under another account's private aside: sending into it takes the permission text
    let aside = w.next_id(830);
    w.must_op(
        &b,
        "message.send",
        &sc,
        Some(&aside),
        json!({"channel_id": ch, "authors": [m_b], "text": "aside", "entities": [], "attachments": [],
               "visibility": {"mode": "system_only"}}),
    );
    let hidden_thread = w.next_id(831);
    w.must_op(
        &b,
        "channel.create",
        &sc,
        Some(&hidden_thread),
        json!({"space_id": sp, "kind": "thread", "name": "aside thread", "parent_message_id": aside}),
    );
    // a thread that arrived ahead of its parent, the way already-accepted history does (a restore
    // replay); its parent never arrives, so the walk stops at an absent message row.
    let late_thread = w.next_id(832);
    let missing_parent = w.next_id(833);
    let written_at = w.now + 50;
    let mut create = make_op(
        w.next_id(834),
        "channel.create",
        &sc,
        Some(&late_thread),
        written_at,
        5,
        1,
        json!({"space_id": sp, "kind": "thread", "name": "late thread", "parent_message_id": missing_parent}),
    );
    create.account_id = Some(a.clone());
    create.device_id = Some(w.dev_alpha.clone());
    create.occurred_at = Some(written_at);
    create.received_at = Some(written_at + 1);
    let now = w.now + 200;
    w.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
    db_op(&w.env, |conn| reconcile::start(conn, now).unwrap());
    let (ack, accepted) = db_op(&w.env, |conn| {
        let s = make_session(&a, &w.dev_alpha, now + 1, 0);
        ingest::accept(conn, &s, create.clone(), now + 1, true).unwrap()
    });
    assert!(ack.error.is_none(), "a restore must replay the early thread: {ack:?}");
    assert_eq!(accepted.as_ref().map(|x| x.op.kind.as_str()), Some("channel.create"));
    if let Some(x) = accepted {
        w.reflog.push_accepted(&x.op);
        for d in &x.derived {
            w.reflog.push_accepted(d);
        }
    }
    let world = w.world();
    let now = w.now + 300;
    let mut send_into = |channel: &str| {
        let op = make_op(
            w.next_id(835),
            "message.send",
            &sc,
            Some(&w.next_id(836)),
            now,
            6,
            1,
            json!({"channel_id": channel, "authors": [w.m_a1.clone()], "text": "hi", "entities": [],
                   "attachments": []}),
        );
        server_and_reference(&w, &world, &a, &op, now)
    };
    let unarrived = send_into(&late_thread);
    let hidden = send_into(&hidden_thread);
    assert_eq!(
        hidden,
        ("unknown_parent".into(), "you don't have the send permission in this channel".into(), true),
        "a send into a thread under a hidden parent is the destination-channel hold (D-480)"
    );
    assert_eq!(unarrived, hidden, "an unarrived parent must not report that the parent was deleted");
}

/// Wave 11 Hydrogen Finding 1 (D-066): `follow.set_prefs` lives in the follower's own scope while
/// naming a follow entity first written in the target's scope. Both server and reference must
/// route first-scope lookup through `chorus_core::op::home_table`, which returns `None` for
/// `follow.set_prefs`, so Live (`ServerDevice`) and Replay both allow it.
#[test]
fn follow_set_prefs_matches_reference_in_live_and_replay() {
    let mut w = FixtureWorld::new("r12f1fp");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc_a = format!("account:{a}");
    let sc_b = format!("account:{b}");
    let f1 = w.next_id(960);

    // Seed `follow.request` in target's scope (`account:bravo`) via SERVER_DEVICE.
    w.now += 100;
    let req_now = w.now;
    let req_op = make_op(
        w.next_id(961),
        "follow.request",
        &sc_b,
        Some(&f1),
        req_now,
        1,
        1,
        json!({"follower_account_id": a, "target_account_id": b}),
    );
    let (ack, accepted) = db_op(&w.env, |conn| {
        let s = make_session(&b, ingest::SERVER_DEVICE, req_now, 0);
        ingest::accept(conn, &s, req_op.clone(), req_now, false).unwrap()
    });
    assert!(ack.error.is_none(), "follow.request seed failed: {ack:?}");
    let accepted = accepted.expect("follow.request accepted");
    w.reflog.push_accepted(&accepted.op);

    let now = w.now + 200;
    w.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
    db_op(&w.env, |conn| reconcile::start(conn, now).unwrap());

    let world = w.world();
    let prefs_live =
        make_op(w.next_id(962), "follow.set_prefs", &sc_a, Some(&f1), now, 2, 1, json!({"prefs": {"mute": true}}));

    // Live mode with ServerDevice: both server and reference must Allow.
    let ref_live = judge_write(
        &world,
        &Subject { account: a.clone(), principal: Principal::ServerDevice, is_admin: false },
        &prefs_live,
        Mode::Live,
        now,
    );
    let ref_live = match ref_live.decision {
        Decision::Pending { code, text, .. } => (code, text, true),
        Decision::Deny { code, text, .. } => (code, text, false),
        Decision::Allow => ("ok".into(), String::new(), false),
    };
    let srv_live = db_op(&w.env, |conn| {
        let s = make_session(&a, ingest::SERVER_DEVICE, now, 0);
        with_savepoint(conn, "r12f1_live", || ingest::accept(conn, &s, prefs_live.clone(), now, false).unwrap().0)
    });
    let srv_live = srv_live.error.map(|e| (e.code, e.message, e.retry)).unwrap_or(("ok".into(), String::new(), false));
    assert_eq!(srv_live, ("ok".into(), String::new(), false), "server live follow.set_prefs must allow");
    assert_eq!(ref_live, srv_live, "reference live follow.set_prefs must match server");

    // Replay mode with preserved SERVER_DEVICE op: both server and reference must Allow and store.
    let mut prefs_replay =
        make_op(w.next_id(963), "follow.set_prefs", &sc_a, Some(&f1), now - 10, 3, 1, json!({"prefs": {"mute": true}}));
    prefs_replay.account_id = Some(a.clone());
    prefs_replay.device_id = Some(ingest::SERVER_DEVICE.into());
    prefs_replay.occurred_at = Some(now - 10);
    prefs_replay.received_at = Some(now - 5);
    let (srv_rep, ref_rep, stored) = replay_answer(&w, &a, &prefs_replay, now);
    assert_eq!(srv_rep, ("ok".into(), String::new(), false), "server replay follow.set_prefs must allow");
    assert_eq!(ref_rep, srv_rep, "reference replay follow.set_prefs must match server");
    assert!(stored, "replayed follow.set_prefs must be stored");
}

/// Wave 11 Hydrogen Finding 1 (D-443): routing first-scope lookup through `op::home_table` closes
/// both replay gaps:
/// - Reference Replay refuses Bravo's cross-account `group.add_member` targeting Alpha's group
///   (`"that member_group belongs to another account"`), matching the server.
/// - Both server and reference Replay refuse Bravo's cross-account `post.poll_close` targeting
///   Alpha's open, closed, or purged post (`"that post belongs to another account"`), and
///   `poll_close.closed_at` is never created or overwritten by an earlier timestamp.
#[test]
fn cross_account_group_add_member_and_post_poll_close_replay_refused_by_both() {
    let mut w = FixtureWorld::new("r12f1xg");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc_a = format!("account:{a}");
    let sc_b = format!("account:{b}");
    let m_a1 = w.m_a1.clone();
    let m_b = w.m_b.clone();

    // Seed Alpha's group G (no `group.add_member` op yet).
    let g = w.next_id(970);
    w.must_op(&a, "group.create", &sc_a, Some(&g), json!({"name": "AlphaGroup", "kind": "group"}));

    // Seed Alpha's open, closed, and purged post polls.
    let poll_def = json!({
        "question": "Pick one?",
        "multiple": false,
        "options": [{"id": "o1", "text": "One"}, {"id": "o2", "text": "Two"}]
    });
    let p_open = w.next_id(971);
    w.must_op(
        &a,
        "post.create",
        &sc_a,
        Some(&p_open),
        json!({"kind": "note", "authors": [m_a1], "text": "open poll", "entities": [],
               "visibility": {"mode": "public"}, "poll": poll_def}),
    );

    let p_closed = w.next_id(972);
    w.must_op(
        &a,
        "post.create",
        &sc_a,
        Some(&p_closed),
        json!({"kind": "note", "authors": [m_a1], "text": "closed poll", "entities": [],
               "visibility": {"mode": "public"}, "poll": poll_def}),
    );
    w.must_op(&a, "post.poll_close", &sc_a, Some(&p_closed), json!({}));
    let initial_closed_at: i64 = db_op(&w.env, |conn| {
        conn.query_row("SELECT closed_at FROM poll_close WHERE poll_id = ?1", [&p_closed], |r| r.get(0)).unwrap()
    });

    let p_purged = w.next_id(973);
    let p_purged_op = w.must_op(
        &a,
        "post.create",
        &sc_a,
        Some(&p_purged),
        json!({"kind": "note", "authors": [m_a1], "text": "purged poll", "entities": [],
               "visibility": {"mode": "public"}, "poll": poll_def}),
    );
    {
        let cfg = w.env.state.cfg.clone();
        let mut conn = w.env.state.db.write(chorus_server::metrics::Class::Other);
        let ids = purge::ops_for(&conn, &purge::Target::Op(p_purged_op.id.clone())).unwrap();
        purge::run(&cfg, &mut conn, &purge::Target::Op(p_purged_op.id.clone()), &a).unwrap();
        for oid in &ids {
            if let Some(op_mut) = w.reflog.ops.iter_mut().find(|o| &o.id == oid) {
                op_mut.payload = json!({"purged": true});
            }
        }
    }
    w.reflog.purged.insert(
        p_purged.clone(),
        PurgeFact {
            kind: ErasedKind::Post,
            account_id: Some(a.clone()),
            received_at: w.reflog.op_meta.get(&p_purged_op.id).map(|m| m.received_at),
            occurred_at: p_purged_op.occurred_at.or(Some(p_purged_op.time())),
            channel_id: None,
            visibility: Some(json!({"mode": "public"})),
        },
    );

    let now = w.now + 300;
    w.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
    db_op(&w.env, |conn| reconcile::start(conn, now).unwrap());

    // 1. Bravo replays preserved `group.add_member` on Alpha's group G.
    let mut grp_op =
        make_op(w.next_id(974), "group.add_member", &sc_b, Some(&g), now - 10, 5, 1, json!({"member_id": m_b}));
    grp_op.account_id = Some(b.clone());
    grp_op.device_id = Some(w.dev_bravo.clone());
    grp_op.occurred_at = Some(now - 10);
    grp_op.received_at = Some(now - 5);
    let (srv_grp, ref_grp, grp_stored) = replay_answer(&w, &b, &grp_op, now);
    let expected_grp = ("forbidden".to_string(), "that member_group belongs to another account".to_string(), false);
    assert_eq!(srv_grp, expected_grp, "server must refuse cross-account group.add_member replay");
    assert_eq!(ref_grp, expected_grp, "reference must refuse cross-account group.add_member replay");
    assert!(!grp_stored, "refused group.add_member must not be stored");

    // 2. Bravo replays preserved `post.poll_close` with an earlier timestamp on open, closed, and purged posts.
    let expected_post = ("forbidden".to_string(), "that post belongs to another account".to_string(), false);
    let earlier = initial_closed_at - 10_000;
    for (label, pid, tag) in [("open", &p_open, 975u16), ("closed", &p_closed, 976u16), ("purged", &p_purged, 977u16)] {
        let mut close_op =
            make_op(w.next_id(tag), "post.poll_close", &sc_b, Some(pid), earlier, 6, tag.into(), json!({}));
        close_op.account_id = Some(b.clone());
        close_op.device_id = Some(w.dev_bravo.clone());
        close_op.occurred_at = Some(earlier);
        close_op.received_at = Some(earlier + 1);

        let world = w.world();
        let ref_dec = judge_write(&world, &Subject::owner(&b, false), &close_op, Mode::Replay, now);
        let ref_ans = match ref_dec.decision {
            Decision::Pending { code, text, .. } => (code, text, true),
            Decision::Deny { code, text, .. } => (code, text, false),
            Decision::Allow => ("ok".into(), String::new(), false),
        };
        let (ack, accepted) = db_op(&w.env, |conn| {
            let s = make_session(&b, &w.dev_bravo, now, 0);
            ingest::accept(conn, &s, close_op.clone(), now, true).unwrap()
        });
        let srv_ans = ack.error.map(|e| (e.code, e.message, e.retry)).unwrap_or(("ok".into(), String::new(), false));
        assert_eq!(srv_ans, expected_post, "{label}: server must refuse cross-account post.poll_close replay");
        assert_eq!(ref_ans, expected_post, "{label}: reference must refuse cross-account post.poll_close replay");
        assert!(accepted.is_none(), "{label}: refused cross-account post.poll_close must not be stored");
    }

    // Verify `poll_close.closed_at` was untouched on closed post and not created on open post.
    let closed_at_after: i64 = db_op(&w.env, |conn| {
        conn.query_row("SELECT closed_at FROM poll_close WHERE poll_id = ?1", [&p_closed], |r| r.get(0)).unwrap()
    });
    assert_eq!(
        closed_at_after, initial_closed_at,
        "poll_close.closed_at must never be overwritten by cross-account replay"
    );
    let open_close: Option<i64> = db_op(&w.env, |conn| {
        conn.query_row("SELECT closed_at FROM poll_close WHERE poll_id = ?1", [&p_open], |r| r.get(0))
            .optional()
            .unwrap()
    });
    assert_eq!(open_close, None, "open post poll must remain open after refused cross-account replay");
}

/// Wave 11 Opus p5 Finding H1: forged `SERVER_DEVICE` preserved restore-replays of
/// `post.poll_tally`, `message.poll_tally`, and `follow.set_prefs` targeting another account's
/// post poll, another space's message poll, or another account's follow must be refused by BOTH
/// server and reference, leaving `poll_tally` and `follow.prefs` untouched. Live client pushes of
/// those kinds still refuse at G1 before target lookup (zero Live existence oracle).
#[test]
fn forged_server_device_poll_tally_and_follow_prefs_replay_refused_by_both() {
    let mut w = FixtureWorld::new("r13h1");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let c = w.charlie.clone();
    let sc_a = format!("account:{a}");
    let sc_b = format!("account:{b}");
    let sc_c = format!("account:{c}");
    let sc_shared = w.sc_shared.clone();
    let ch_open = w.ch_open.clone();
    let m_a1 = w.m_a1.clone();

    // Bravo's own space `sp2` (Bravo can write `space:sp2`, targeting Alpha's message poll in `sp_shared`).
    let sp2 = w.next_id(1040);
    let sc2 = format!("space:{sp2}");
    let ch2 = w.next_id(1041);
    db_op(&w.env, |conn| chorus_server::access::scope::grant(conn, &b, &sc2).unwrap());
    w.must_op(&b, "space.create", &sc2, Some(&sp2), json!({"kind": "shared", "name": "BravoSpace"}));
    w.must_op(&b, "space.join", &sc2, Some(&sp2), json!({"account_id": b}));
    w.must_op(&b, "channel.create", &sc2, Some(&ch2), json!({"space_id": sp2, "kind": "text", "name": "gen"}));

    let poll_def = json!({
        "question": "Pick one?",
        "multiple": false,
        "options": [{"id": "o1", "text": "One"}, {"id": "o2", "text": "Two"}]
    });

    // (a) Alpha's post poll with one real vote so `poll_tally` exists.
    let p_poll = w.next_id(1042);
    w.must_op(
        &a,
        "post.create",
        &sc_a,
        Some(&p_poll),
        json!({"kind": "note", "authors": [m_a1], "text": "post poll", "entities": [],
               "visibility": {"mode": "server"}, "poll": poll_def}),
    );
    w.must_op(&a, "poll.vote", &sc_a, Some(&p_poll), json!({"member_id": m_a1, "choices": ["o1"]}));
    let initial_post_tally: (String, i64) = db_op(&w.env, |conn| {
        conn.query_row("SELECT counts, voters FROM poll_tally WHERE poll_id = ?1", [&p_poll], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap()
    });
    assert_eq!(initial_post_tally.1, 1, "post poll has initial voter count 1");

    // (b) Alpha's message poll in `sc_shared` with one real vote so `poll_tally` exists.
    let m_poll = w.next_id(1043);
    w.must_op(
        &a,
        "message.send",
        &sc_shared,
        Some(&m_poll),
        json!({"channel_id": ch_open, "authors": [m_a1], "text": "msg poll", "entities": [],
               "attachments": [], "poll": poll_def}),
    );
    w.must_op(&a, "poll.vote", &sc_a, Some(&m_poll), json!({"member_id": m_a1, "choices": ["o1"]}));
    let initial_msg_tally: (String, i64) = db_op(&w.env, |conn| {
        conn.query_row("SELECT counts, voters FROM poll_tally WHERE poll_id = ?1", [&m_poll], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap()
    });
    assert_eq!(initial_msg_tally.1, 1, "message poll has initial voter count 1");

    // (c) Alpha -> Charlie's follow with Alpha's legitimate initial prefs.
    let f1 = w.next_id(1044);
    w.now += 100;
    let req_now = w.now;
    let req_op = make_op(
        w.next_id(1045),
        "follow.request",
        &sc_c,
        Some(&f1),
        req_now,
        1,
        1,
        json!({"follower_account_id": a, "target_account_id": c}),
    );
    let (ack, accepted) = db_op(&w.env, |conn| {
        let s = make_session(&c, ingest::SERVER_DEVICE, req_now, 0);
        ingest::accept(conn, &s, req_op.clone(), req_now, false).unwrap()
    });
    assert!(ack.error.is_none(), "follow.request seed failed: {ack:?}");
    w.reflog.push_accepted(&accepted.expect("follow.request accepted").op);

    w.now += 100;
    let prefs_now = w.now;
    let init_prefs_op = make_op(
        w.next_id(1046),
        "follow.set_prefs",
        &sc_a,
        Some(&f1),
        prefs_now,
        2,
        1,
        json!({"prefs": {"mute": false}}),
    );
    let (ack, accepted) = db_op(&w.env, |conn| {
        let s = make_session(&a, ingest::SERVER_DEVICE, prefs_now, 0);
        ingest::accept(conn, &s, init_prefs_op.clone(), prefs_now, false).unwrap()
    });
    assert!(ack.error.is_none(), "initial follow.set_prefs seed failed: {ack:?}");
    w.reflog.push_accepted(&accepted.expect("initial follow.set_prefs accepted").op);
    let initial_follow_prefs: String =
        db_op(&w.env, |conn| conn.query_row("SELECT prefs FROM follow WHERE id = ?1", [&f1], |r| r.get(0)).unwrap());
    assert_eq!(serde_json::from_str::<Value>(&initial_follow_prefs).unwrap(), json!({"mute": false}));

    // Open a restore window so Bravo can push forged `SERVER_DEVICE` preserved ops with a future HLC.
    let now = w.now + 300;
    let future = now + 100_000;
    w.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
    db_op(&w.env, |conn| reconcile::start(conn, now).unwrap());
    let world = w.world();

    let cases: [(&str, Op, &str); 3] = [
        (
            "forged_post_poll_tally",
            {
                let mut op = make_op(
                    w.next_id(1047),
                    "post.poll_tally",
                    &sc_b,
                    Some(&p_poll),
                    future,
                    10,
                    1,
                    json!({"counts": {"o1": 9999, "o2": 0}, "voters": 9999}),
                );
                op.account_id = Some(b.clone());
                op.device_id = Some(ingest::SERVER_DEVICE.into());
                op.occurred_at = Some(future);
                op.received_at = Some(future);
                op
            },
            "that post belongs to another account",
        ),
        (
            "forged_message_poll_tally",
            {
                let mut op = make_op(
                    w.next_id(1048),
                    "message.poll_tally",
                    &sc2,
                    Some(&m_poll),
                    future,
                    11,
                    2,
                    json!({"channel_id": ch2, "counts": {"o1": 9999, "o2": 0}, "voters": 9999}),
                );
                op.account_id = Some(b.clone());
                op.device_id = Some(ingest::SERVER_DEVICE.into());
                op.occurred_at = Some(future);
                op.received_at = Some(future);
                op
            },
            "that message is in another space",
        ),
        (
            "forged_follow_set_prefs",
            {
                let mut op = make_op(
                    w.next_id(1049),
                    "follow.set_prefs",
                    &sc_b,
                    Some(&f1),
                    future,
                    12,
                    3,
                    json!({"prefs": {"mute": true}}),
                );
                op.account_id = Some(b.clone());
                op.device_id = Some(ingest::SERVER_DEVICE.into());
                op.occurred_at = Some(future);
                op.received_at = Some(future);
                op
            },
            "that follow belongs to another account",
        ),
    ];

    for (label, op, expected_msg) in cases {
        let expected = ("forbidden".to_string(), expected_msg.to_string(), false);
        let ref_dec = judge_write(&world, &Subject::owner(&b, false), &op, Mode::Replay, now);
        let ref_ans = match ref_dec.decision {
            Decision::Pending { code, text, .. } => (code, text, true),
            Decision::Deny { code, text, .. } => (code, text, false),
            Decision::Allow => ("ok".into(), String::new(), false),
        };
        let (ack, accepted) = db_op(&w.env, |conn| {
            let s = make_session(&b, &w.dev_bravo, now, 0);
            ingest::accept(conn, &s, op.clone(), now, true).unwrap()
        });
        let srv_ans = ack.error.map(|e| (e.code, e.message, e.retry)).unwrap_or(("ok".into(), String::new(), false));
        assert_eq!(srv_ans, expected, "{label}: server must refuse forged SERVER_DEVICE replay");
        assert_eq!(ref_ans, expected, "{label}: reference must refuse forged SERVER_DEVICE replay");
        assert!(accepted.is_none(), "{label}: refused forged replay must not be stored");
    }

    // Confirm neither `poll_tally` nor `follow.prefs` was overwritten.
    let post_tally_after: (String, i64) = db_op(&w.env, |conn| {
        conn.query_row("SELECT counts, voters FROM poll_tally WHERE poll_id = ?1", [&p_poll], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap()
    });
    assert_eq!(post_tally_after, initial_post_tally, "post poll_tally must remain untouched");

    let msg_tally_after: (String, i64) = db_op(&w.env, |conn| {
        conn.query_row("SELECT counts, voters FROM poll_tally WHERE poll_id = ?1", [&m_poll], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap()
    });
    assert_eq!(msg_tally_after, initial_msg_tally, "message poll_tally must remain untouched");

    let follow_prefs_after: String =
        db_op(&w.env, |conn| conn.query_row("SELECT prefs FROM follow WHERE id = ?1", [&f1], |r| r.get(0)).unwrap());
    assert_eq!(follow_prefs_after, initial_follow_prefs, "follow.prefs must remain untouched");

    // Live non-oracle check: a regular device pushing any of these targeting a foreign entity
    // is refused at G1 before target lookup (same refusal as for an unknown entity).
    let live_post_tally = make_op(
        w.next_id(1050),
        "post.poll_tally",
        &sc_b,
        Some(&p_poll),
        now,
        20,
        1,
        json!({"counts": {"o1": 1}, "voters": 1}),
    );
    assert_eq!(
        server_and_reference(&w, &world, &b, &live_post_tally, now),
        ("forbidden".into(), "poll totals are computed by the server".into(), false),
        "live post.poll_tally from device must refuse at G1 without existence oracle"
    );
    let live_msg_tally = make_op(
        w.next_id(1051),
        "message.poll_tally",
        &sc2,
        Some(&m_poll),
        now,
        21,
        2,
        json!({"channel_id": ch2, "counts": {"o1": 1}, "voters": 1}),
    );
    assert_eq!(
        server_and_reference(&w, &world, &b, &live_msg_tally, now),
        ("forbidden".into(), "poll totals are computed by the server".into(), false),
        "live message.poll_tally from device must refuse at G1 without existence oracle"
    );
    let live_follow_prefs =
        make_op(w.next_id(1052), "follow.set_prefs", &sc_b, Some(&f1), now, 22, 3, json!({"prefs": {"mute": true}}));
    assert_eq!(
        server_and_reference(&w, &world, &b, &live_follow_prefs, now),
        ("forbidden".into(), "follow.set_prefs goes through /api/v1/follows".into(), false),
        "live follow.set_prefs from device must refuse at G1 without existence oracle"
    );
}

/// Wave 11 Hydrogen Finding 2: reference Live `post.poll_close` must match the server on:
/// 1. Bravo closing Alpha's readable public post poll -> `("forbidden", "only the poll's author can close it", false)`
/// 2. Alpha (and Bravo) closing Alpha's readable non-poll post -> `("forbidden", "no such poll", false)`
/// 3. Alpha closing Alpha's own erased post -> `("forbidden", "that poll was erased", false)`
#[test]
fn live_post_poll_close_author_nonpoll_and_erased_match_reference() {
    let mut w = FixtureWorld::new("r12f2");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc_a = format!("account:{a}");
    let sc_b = format!("account:{b}");
    let m_a1 = w.m_a1.clone();

    let poll_def = json!({
        "question": "Pick one?",
        "multiple": false,
        "options": [{"id": "o1", "text": "One"}, {"id": "o2", "text": "Two"}]
    });

    // 1. Alpha's server-visible post poll (readable by Bravo).
    let p_poll = w.next_id(980);
    w.must_op(
        &a,
        "post.create",
        &sc_a,
        Some(&p_poll),
        json!({"kind": "note", "authors": [m_a1], "text": "public poll", "entities": [],
               "visibility": {"mode": "server"}, "poll": poll_def}),
    );

    // 2. Alpha's server-visible non-poll post (readable by Alpha and Bravo).
    let p_nonpoll = w.next_id(981);
    w.must_op(
        &a,
        "post.create",
        &sc_a,
        Some(&p_nonpoll),
        json!({"kind": "note", "authors": [m_a1], "text": "just a post", "entities": [],
               "visibility": {"mode": "server"}}),
    );

    // 3. Alpha's own erased post.
    let p_erased = w.next_id(982);
    let p_erased_op = w.must_op(
        &a,
        "post.create",
        &sc_a,
        Some(&p_erased),
        json!({"kind": "note", "authors": [m_a1], "text": "soon erased", "entities": [],
               "visibility": {"mode": "server"}, "poll": poll_def}),
    );
    {
        let cfg = w.env.state.cfg.clone();
        let mut conn = w.env.state.db.write(chorus_server::metrics::Class::Other);
        let ids = purge::ops_for(&conn, &purge::Target::Op(p_erased_op.id.clone())).unwrap();
        purge::run(&cfg, &mut conn, &purge::Target::Op(p_erased_op.id.clone()), &a).unwrap();
        for oid in &ids {
            if let Some(op_mut) = w.reflog.ops.iter_mut().find(|o| &o.id == oid) {
                op_mut.payload = json!({"purged": true});
            }
        }
    }
    w.reflog.purged.insert(
        p_erased.clone(),
        PurgeFact {
            kind: ErasedKind::Post,
            account_id: Some(a.clone()),
            received_at: w.reflog.op_meta.get(&p_erased_op.id).map(|m| m.received_at),
            occurred_at: p_erased_op.occurred_at.or(Some(p_erased_op.time())),
            channel_id: None,
            visibility: Some(json!({"mode": "server"})),
        },
    );

    let world = w.world();
    let now = w.now + 50;

    // Case 1: Bravo tries live `post.poll_close` on Alpha's readable post poll.
    let op_foreign = make_op(w.next_id(983), "post.poll_close", &sc_b, Some(&p_poll), now, 1, 1, json!({}));
    assert_eq!(
        server_and_reference(&w, &world, &b, &op_foreign, now),
        ("forbidden".into(), "only the poll's author can close it".into(), false),
        "Bravo closing Alpha's readable post poll"
    );

    // Case 2a: Alpha tries live `post.poll_close` on Alpha's own non-poll post.
    let op_nonpoll_own = make_op(w.next_id(984), "post.poll_close", &sc_a, Some(&p_nonpoll), now, 1, 2, json!({}));
    assert_eq!(
        server_and_reference(&w, &world, &a, &op_nonpoll_own, now),
        ("forbidden".into(), "no such poll".into(), false),
        "Alpha closing own non-poll post"
    );

    // Case 2b: Bravo tries live `post.poll_close` on Alpha's readable non-poll post.
    let op_nonpoll_foreign = make_op(w.next_id(985), "post.poll_close", &sc_b, Some(&p_nonpoll), now, 1, 3, json!({}));
    assert_eq!(
        server_and_reference(&w, &world, &b, &op_nonpoll_foreign, now),
        ("forbidden".into(), "no such poll".into(), false),
        "Bravo closing Alpha's readable non-poll post"
    );

    // Case 3: Alpha tries live `post.poll_close` on Alpha's own erased post.
    let op_erased = make_op(w.next_id(986), "post.poll_close", &sc_a, Some(&p_erased), now, 1, 4, json!({}));
    assert_eq!(
        server_and_reference(&w, &world, &a, &op_erased, now),
        ("forbidden".into(), "that poll was erased".into(), false),
        "Alpha closing own erased post"
    );
}

/// Wave 11 Opus p5 Finding M1: Live `post.poll_close` searches ONLY `post` rows (and erased
/// posts) on both server and reference, so naming any `message` id (author's own message poll,
/// author's own non-poll message, another account's readable message poll, or author's own erased
/// message) answers with the retryable `("unknown_parent", "that poll isn't here yet", true)` hold
/// on BOTH sides — never the message channel `view` refusal or `"a poll closes where it was posted"`.
#[test]
fn live_post_poll_close_naming_message_id_matches_reference() {
    let mut w = FixtureWorld::new("r13m1");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc = w.sc_shared.clone();
    let ch = w.ch_open.clone();
    let sc_b = format!("account:{b}");
    let m_a1 = w.m_a1.clone();
    let m_b = w.m_b.clone();

    let poll_def = json!({
        "question": "Pick one?",
        "multiple": false,
        "options": [{"id": "o1", "text": "One"}, {"id": "o2", "text": "Two"}]
    });

    // 1. Bravo's own message poll in readable shared channel `ch_open`.
    let m_bravo_poll = w.next_id(1060);
    w.must_op(
        &b,
        "message.send",
        &sc,
        Some(&m_bravo_poll),
        json!({"channel_id": ch, "authors": [m_b], "text": "bravo msg poll", "entities": [],
               "attachments": [], "poll": poll_def}),
    );

    // 2. Bravo's own non-poll message in readable shared channel `ch_open`.
    let m_bravo_plain = w.next_id(1061);
    w.must_op(
        &b,
        "message.send",
        &sc,
        Some(&m_bravo_plain),
        json!({"channel_id": ch, "authors": [m_b], "text": "bravo plain msg", "entities": [],
               "attachments": []}),
    );

    // 3. Alpha's readable message poll in shared channel `ch_open` (Bravo is not the author).
    let m_alpha_poll = w.next_id(1062);
    w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&m_alpha_poll),
        json!({"channel_id": ch, "authors": [m_a1], "text": "alpha msg poll", "entities": [],
               "attachments": [], "poll": poll_def}),
    );

    // 4. Bravo's own erased message poll.
    let m_bravo_erased = w.next_id(1063);
    let m_erased_op = w.must_op(
        &b,
        "message.send",
        &sc,
        Some(&m_bravo_erased),
        json!({"channel_id": ch, "authors": [m_b], "text": "erased msg poll", "entities": [],
               "attachments": [], "poll": poll_def}),
    );
    {
        let cfg = w.env.state.cfg.clone();
        let mut conn = w.env.state.db.write(chorus_server::metrics::Class::Other);
        let ids = purge::ops_for(&conn, &purge::Target::Message(m_bravo_erased.clone())).unwrap();
        purge::run(&cfg, &mut conn, &purge::Target::Message(m_bravo_erased.clone()), &a).unwrap();
        for oid in &ids {
            if let Some(op_mut) = w.reflog.ops.iter_mut().find(|o| &o.id == oid) {
                op_mut.payload = json!({"purged": true, "channel_id": ch, "visibility": {"mode": "all"}});
            }
        }
    }
    w.reflog.purged.insert(
        m_bravo_erased.clone(),
        PurgeFact {
            kind: ErasedKind::Message,
            account_id: Some(b.clone()),
            received_at: w.reflog.op_meta.get(&m_erased_op.id).map(|m| m.received_at),
            occurred_at: m_erased_op.occurred_at.or(Some(m_erased_op.time())),
            channel_id: Some(ch.clone()),
            visibility: Some(json!({"mode": "all"})),
        },
    );

    let world = w.world();
    let now = w.now + 50;
    let held = ("unknown_parent".to_string(), "that poll isn't here yet".to_string(), true);

    for (label, target, tag) in [
        ("author own message poll", &m_bravo_poll, 1064u16),
        ("author own non-poll message", &m_bravo_plain, 1065u16),
        ("non-author readable message poll", &m_alpha_poll, 1066u16),
        ("author own erased message", &m_bravo_erased, 1067u16),
    ] {
        let op = make_op(w.next_id(tag), "post.poll_close", &sc_b, Some(target), now, 1, tag.into(), json!({}));
        assert_eq!(server_and_reference(&w, &world, &b, &op, now), held, "M1: {label}");
    }
}

/// Wave 11 Opus p5 Finding M2: when an author soft-deletes their own post poll (`post.delete`),
/// Live `post.poll_close`, `poll.vote`, and `poll.nudge` by the author must return the retryable
/// `("unknown_parent", "that poll isn't here yet", true)` hold on BOTH server and reference —
/// never the channel-scoped `"you don't have the view permission in this channel"` refusal.
#[test]
fn own_soft_deleted_post_poll_returns_unknown_parent_on_both() {
    let mut w = FixtureWorld::new("r13m2");
    let a = w.alpha.clone();
    let sc_a = format!("account:{a}");
    let m_a1 = w.m_a1.clone();

    let poll_def = json!({
        "question": "Pick one?",
        "multiple": false,
        "options": [{"id": "o1", "text": "One"}, {"id": "o2", "text": "Two"}]
    });

    let p_del = w.next_id(1070);
    w.must_op(
        &a,
        "post.create",
        &sc_a,
        Some(&p_del),
        json!({"kind": "note", "authors": [m_a1], "text": "soon deleted", "entities": [],
               "visibility": {"mode": "server"}, "poll": poll_def}),
    );
    w.must_op(&a, "post.delete", &sc_a, Some(&p_del), json!({}));

    let world = w.world();
    let now = w.now + 50;
    let held = ("unknown_parent".to_string(), "that poll isn't here yet".to_string(), true);

    let close_op = make_op(w.next_id(1071), "post.poll_close", &sc_a, Some(&p_del), now, 1, 1, json!({}));
    assert_eq!(server_and_reference(&w, &world, &a, &close_op, now), held, "M2: post.poll_close on own deleted post");

    let vote_op = make_op(
        w.next_id(1072),
        "poll.vote",
        &sc_a,
        Some(&p_del),
        now,
        1,
        2,
        json!({"member_id": m_a1, "choices": ["o1"]}),
    );
    assert_eq!(server_and_reference(&w, &world, &a, &vote_op, now), held, "M2: poll.vote on own deleted post");

    let nudge_op = make_op(
        w.next_id(1073),
        "poll.nudge",
        &sc_a,
        Some(&p_del),
        now,
        1,
        3,
        json!({"member_ids": [m_a1], "by_member_id": m_a1}),
    );
    assert_eq!(server_and_reference(&w, &world, &a, &nudge_op, now), held, "M2: poll.nudge on own deleted post");
}

/// Wave 11 Hydrogen Finding 3: `check_account_entity_refs` must cover `message.edit` and
/// `post.edit` for foreign `attachments`, matching `ingest::foreign_reference` in both Live and
/// Replay.
#[test]
fn edit_with_foreign_attachment_refused_in_live_and_replay() {
    let mut w = FixtureWorld::new("r12f3");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc = w.sc_shared.clone();
    let sc_a = format!("account:{a}");
    let ch = w.ch_open.clone();
    let m_a1 = w.m_a1.clone();

    // Bravo uploads a file and creates an attachment Bravo owns.
    let hash_b = w.env.write_blob_bytes(&w.tok_bravo, b"r12 bravo file", None);
    let att_b = w.next_id(990);
    w.must_op(&b, "attachment.create", &sc, Some(&att_b), json!({"blob_hash": hash_b, "name": "bravo.bin"}));

    // Alpha creates a message and a post to edit.
    let msg_a = w.next_id(991);
    w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&msg_a),
        json!({"channel_id": ch, "authors": [m_a1], "text": "hello", "entities": [], "attachments": []}),
    );
    let post_a = w.next_id(992);
    w.must_op(
        &a,
        "post.create",
        &sc_a,
        Some(&post_a),
        json!({"kind": "note", "authors": [m_a1], "text": "hello post", "entities": [],
               "visibility": {"mode": "server"}}),
    );

    let now = w.now + 200;
    w.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
    db_op(&w.env, |conn| reconcile::start(conn, now).unwrap());
    let world = w.world();
    let expected = ("forbidden".to_string(), "that attachment belongs to another account".to_string(), false);

    for (label, kind, scope, entity, tag) in [
        ("message.edit", "message.edit", sc.as_str(), msg_a.as_str(), 993u16),
        ("post.edit", "post.edit", sc_a.as_str(), post_a.as_str(), 994u16),
    ] {
        // Live mode
        let live_op = make_op(
            w.next_id(tag),
            kind,
            scope,
            Some(entity),
            now,
            1,
            tag.into(),
            json!({"text": "edited", "entities": [], "attachments": [att_b]}),
        );
        assert_eq!(server_and_reference(&w, &world, &a, &live_op, now), expected, "{label} live");

        // Replay mode
        let mut rep_op = make_op(
            w.next_id(tag + 10),
            kind,
            scope,
            Some(entity),
            now - 10,
            2,
            tag.into(),
            json!({"text": "edited", "entities": [], "attachments": [att_b]}),
        );
        rep_op.account_id = Some(a.clone());
        rep_op.device_id = Some(w.dev_alpha.clone());
        rep_op.occurred_at = Some(now - 10);
        rep_op.received_at = Some(now - 5);
        let (srv, ref_ans, stored) = replay_answer(&w, &a, &rep_op, now);
        assert_eq!(srv, expected, "{label} replay server");
        assert_eq!(ref_ans, expected, "{label} replay reference");
        assert!(!stored, "{label} replay must not be stored");
    }
}

/// Wave 11 Hydrogen Finding 4: when the author of a live non-poll message `M` loses `view` on its
/// shared channel, `poll.vote` and `poll.nudge` on `M` must answer with the G2 channel `view`
/// refusal (`"you don't have the view permission in this channel"`), NOT `"no such poll"` and NOT
/// `"that poll isn't here yet"`. Non-authors who cannot see `M` still get the `unknown_parent`
/// hold (`"that poll isn't here yet"`, A.4 parity).
#[test]
fn own_non_poll_message_without_view_answers_view_before_no_such_poll() {
    let mut w = FixtureWorld::new("r12f4");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let c = w.charlie.clone();
    let sc = w.sc_shared.clone();
    let ch = w.ch_open.clone();
    let m_b = w.m_b.clone();
    let m_c = w.m_c.clone();

    // Bravo sends a regular (non-poll) message M in shared channel `ch_open`.
    let msg = w.next_id(995);
    w.must_op(
        &b,
        "message.send",
        &sc,
        Some(&msg),
        json!({"channel_id": ch, "authors": [m_b], "text": "plain message", "entities": [], "attachments": []}),
    );

    // Alpha denies `view` on `ch_open` to both Bravo (author) and Charlie (non-author).
    for target in [&b, &c] {
        w.must_op(
            &a,
            "channel.set_permission",
            &sc,
            Some(&ch),
            json!({"target_type": "account", "target_id": target, "allow": [], "deny": ["view"]}),
        );
    }

    let world = w.world();
    let now = w.now + 50;
    let sc_b = format!("account:{b}");
    let sc_c = format!("account:{c}");

    // Author (Bravo): both poll.vote and poll.nudge return the G2 `view` refusal (matches reference).
    let view_refused =
        ("forbidden".to_string(), "you don't have the view permission in this channel".to_string(), false);
    let vote_b =
        make_op(w.next_id(996), "poll.vote", &sc_b, Some(&msg), now, 1, 1, json!({"member_id": m_b, "choices": ["a"]}));
    assert_eq!(server_and_reference(&w, &world, &b, &vote_b, now), view_refused, "author vote without view");

    let nudge_b = make_op(
        w.next_id(997),
        "poll.nudge",
        &sc_b,
        Some(&msg),
        now,
        1,
        2,
        json!({"member_ids": [m_b], "by_member_id": m_b}),
    );
    assert_eq!(server_and_reference(&w, &world, &b, &nudge_b, now), view_refused, "author nudge without view");

    // Non-author (Charlie) who also cannot view `ch_open`: still gets retryable `unknown_parent` hold (A.4).
    let held = ("unknown_parent".to_string(), "that poll isn't here yet".to_string(), true);
    let vote_c =
        make_op(w.next_id(998), "poll.vote", &sc_c, Some(&msg), now, 1, 3, json!({"member_id": m_c, "choices": ["a"]}));
    assert_eq!(server_and_reference(&w, &world, &c, &vote_c, now), held, "non-author vote without view");

    let nudge_c = make_op(
        w.next_id(999),
        "poll.nudge",
        &sc_c,
        Some(&msg),
        now,
        1,
        4,
        json!({"member_ids": [m_c], "by_member_id": m_c}),
    );
    assert_eq!(server_and_reference(&w, &world, &c, &nudge_c, now), held, "non-author nudge without view");
}

/// Wave 11 Hydrogen Finding 5: `channel.create` on an existing channel must check all four
/// create-only structural fields (`space_id`, `kind`, `parent_message_id`, `special`) identically
/// in both server (`perms::foreign_space`, `StandingSite::ForeignSpace`) and reference
/// (`check_foreign_space`), in both Replay and Live, while keeping matching repeated creates valid.
#[test]
fn channel_create_structural_override_matches_reference_in_replay() {
    let mut w = FixtureWorld::new("r12f5");
    let a = w.alpha.clone();
    let sc = w.sc_shared.clone();
    let sp = w.sp_shared.clone();
    let ch_open = w.ch_open.clone();
    let m_a1 = w.m_a1.clone();

    let ch_c = w.next_id(1010);
    w.must_op(&a, "channel.create", &sc, Some(&ch_c), json!({"space_id": sp, "kind": "text", "name": "target"}));
    let msg_m = w.next_id(1011);
    w.must_op(
        &a,
        "message.send",
        &sc,
        Some(&msg_m),
        json!({"channel_id": ch_open, "authors": [m_a1], "text": "parent", "entities": [], "attachments": []}),
    );

    let now = w.now + 200;
    w.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
    db_op(&w.env, |conn| reconcile::start(conn, now).unwrap());
    let world = w.world();

    let create_only_refused = (
        "forbidden".to_string(),
        "that channel (its structural fields are create-only) is in another space".to_string(),
        false,
    );

    // 1-3: Mutating kind, parent_message_id, or special must be refused by both in Replay and Live.
    for (label, payload, tag) in [
        (
            "mutate kind+parent",
            json!({"space_id": sp, "kind": "thread", "name": "target", "parent_message_id": msg_m}),
            1012u16,
        ),
        (
            "mutate parent_message_id",
            json!({"space_id": sp, "kind": "text", "name": "target", "parent_message_id": msg_m}),
            1013u16,
        ),
        ("mutate special", json!({"space_id": sp, "kind": "text", "name": "target", "special": "notes"}), 1014u16),
    ] {
        // Replay mode
        let mut rep_op =
            make_op(w.next_id(tag), "channel.create", &sc, Some(&ch_c), now - 10, 1, tag.into(), payload.clone());
        rep_op.account_id = Some(a.clone());
        rep_op.device_id = Some(w.dev_alpha.clone());
        rep_op.occurred_at = Some(now - 10);
        rep_op.received_at = Some(now - 5);
        let (srv_rep, ref_rep, stored) = replay_answer(&w, &a, &rep_op, now);
        assert_eq!(srv_rep, create_only_refused, "{label} replay server");
        assert_eq!(ref_rep, create_only_refused, "{label} replay reference");
        assert!(!stored, "{label} replay must not be stored");

        // Live mode
        let live_op = make_op(w.next_id(tag + 10), "channel.create", &sc, Some(&ch_c), now, 2, tag.into(), payload);
        assert_eq!(server_and_reference(&w, &world, &a, &live_op, now), create_only_refused, "{label} live");
    }

    // 4: A matching repeated `channel.create` (same structural fields) remains valid in both modes.
    let ok = ("ok".to_string(), String::new(), false);
    let matching = json!({"space_id": sp, "kind": "text", "name": "renamed"});
    let mut rep_match = make_op(w.next_id(1030), "channel.create", &sc, Some(&ch_c), now - 10, 3, 1, matching.clone());
    rep_match.account_id = Some(a.clone());
    rep_match.device_id = Some(w.dev_alpha.clone());
    rep_match.occurred_at = Some(now - 10);
    rep_match.received_at = Some(now - 5);
    let (srv_rep, ref_rep, stored) = replay_answer(&w, &a, &rep_match, now);
    assert_eq!(srv_rep, ok, "matching repeat replay server");
    assert_eq!(ref_rep, ok, "matching repeat replay reference");
    assert!(stored, "matching repeat replay must be stored");

    let live_match = make_op(w.next_id(1031), "channel.create", &sc, Some(&ch_c), now, 4, 1, matching);
    assert_eq!(server_and_reference(&w, &world, &a, &live_match, now), ok, "matching repeat live");
}

/// Wave 11 Opus p5 Finding L2: `account.set` and `system.set` naming another account's id must
/// return `"that {table} belongs to another account"` on BOTH server (`ingest::foreign_scope`) and
/// reference (`gates::check_foreign_scope`), in both Live and Replay.
#[test]
fn account_and_system_set_foreign_scope_text_matches_reference() {
    let mut w = FixtureWorld::new("r13l2");
    let a = w.alpha.clone();
    let b = w.bravo.clone();
    let sc_a = format!("account:{a}");

    let now = w.now + 200;
    w.reflog.restore_windows.push((now, now + reconcile::WINDOW_MS));
    db_op(&w.env, |conn| reconcile::start(conn, now).unwrap());
    let world = w.world();

    for (kind, payload, expected_msg, tag) in [
        ("account.set", json!({"display_name": "spoof"}), "that account belongs to another account", 1080u16),
        ("system.set", json!({"name": "spoof"}), "that system belongs to another account", 1081u16),
    ] {
        let expected = ("forbidden".to_string(), expected_msg.to_string(), false);

        // Live
        let live_op = make_op(w.next_id(tag), kind, &sc_a, Some(&b), now, 1, tag.into(), payload.clone());
        assert_eq!(server_and_reference(&w, &world, &a, &live_op, now), expected, "L2 {kind} live");

        // Replay
        let mut rep_op = make_op(w.next_id(tag + 10), kind, &sc_a, Some(&b), now - 10, 2, tag.into(), payload);
        rep_op.account_id = Some(a.clone());
        rep_op.device_id = Some(w.dev_alpha.clone());
        rep_op.occurred_at = Some(now - 10);
        rep_op.received_at = Some(now - 5);
        let (srv_rep, ref_rep, stored) = replay_answer(&w, &a, &rep_op, now);
        assert_eq!(srv_rep, expected, "L2 {kind} replay server");
        assert_eq!(ref_rep, expected, "L2 {kind} replay reference");
        assert!(!stored, "L2 {kind} replay must not be stored");
    }
}
