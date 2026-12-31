//! I2a2a server tests (`F:/DunBuild/revisit-scratch/i2a2a-evidence-design.md`, v4 FINAL, D-544).

use std::fs;
use std::path::PathBuf;

use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::identity::held as core_held;
use chorus_core::op::Op;
use chorus_core::time::ClockSample;
use chorus_server::config::Config;
use chorus_server::ingest::Session;
use chorus_server::server_lock::ServerLock;
use chorus_server::{backup, held, ingest, project, purge};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

pub(crate) struct Env {
    pub(crate) root: PathBuf,
    pub(crate) cfg: Config,
}

impl Env {
    pub(crate) fn new(tag: &str) -> Self {
        let env = Self::new_restore_target(tag);
        fs::create_dir_all(&env.cfg.server.data_dir).unwrap();
        env
    }

    pub(crate) fn new_restore_target(tag: &str) -> Self {
        let root =
            PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("i2a2a-{tag}-{:016x}", rand::random::<u64>()));
        let data = root.join("data");
        let backups = root.join("backups");
        fs::create_dir_all(&backups).unwrap();
        let mut cfg = Config::default();
        cfg.server.data_dir = data;
        cfg.backup.dir = Some(backups);
        Self { root, cfg }
    }

    pub(crate) fn open_server(&self) -> (ServerLock, Connection) {
        let lock = ServerLock::hold(&self.cfg).unwrap();
        let conn = chorus_server::open_for_server(&self.cfg, &lock).unwrap();
        (lock, conn)
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

pub(crate) fn uid(n: u64) -> String {
    new_id(1_795_000_000_000 + n, [n as u8; 10])
}

pub(crate) fn make_account(conn: &Connection, id: &str, handle: &str) -> (Session, Session) {
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?2,1000)", params![id, handle])
        .unwrap();
    conn.execute("INSERT INTO scope_access(account_id,scope) VALUES (?1,?2)", params![id, format!("account:{id}")])
        .unwrap();
    let d1 = format!("dev1-{handle}");
    let d2 = format!("dev2-{handle}");
    for (idx, d) in [&d1, &d2].iter().enumerate() {
        conn.execute(
            "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at,last_seen_at)
             VALUES (?1,?2,?3,'d','web','pk',1000,1000)",
            params![d, id, format!("{handle}-{idx}")],
        )
        .unwrap();
    }
    let sample = ClockSample { server_time: 1_795_000_000_000, mono: None, boot_id: None, offset_ms: 0 };
    let caps = vec![
        chorus_core::sync::CAP_IDENT2.into(),
        chorus_core::sync::CAP_IDENT3.into(),
        chorus_core::sync::CAP_IDENT4.into(),
    ];
    let s1 = Session { account_id: id.into(), device_id: d1, sample: sample.clone(), caps: caps.clone() };
    let s2 = Session { account_id: id.into(), device_id: d2, sample, caps };
    (s1, s2)
}

pub(crate) fn mk_op(
    s: &Session,
    n: u64,
    kind: &str,
    v: u32,
    entity: Option<&str>,
    seen_seq: i64,
    payload: Value,
) -> Op {
    serde_json::from_value(json!({
        "id": uid(n),
        "kind": kind,
        "v": v,
        "scope": format!("account:{}", s.account_id),
        "entity_id": entity,
        "hlc": Hlc::new(1_795_000_000_000 + n * 1000, 0, 1),
        "device_at": 1_795_000_000_000 + n * 1000,
        "seen_seq": seen_seq,
        "device_id": s.device_id,
        "payload": payload,
    }))
    .unwrap()
}

pub(crate) fn push(conn: &Connection, s: &Session, mut op: Op, now: i64, restore: bool) -> Op {
    if restore {
        op.account_id = Some(s.account_id.clone());
        op.occurred_at = Some(op.device_at);
        op.received_at = Some(op.device_at);
    }
    let (ack, accepted) = ingest::accept(conn, s, op, now, restore).unwrap();
    assert!(ack.error.is_none(), "ingest rejected: {:?}", ack.error);
    accepted.expect("op should be newly accepted").op
}

pub(crate) fn seed_members(conn: &Connection, s: &Session, members: &[(&str, &str)], base_n: u64) {
    for (n, (id, name)) in (base_n..).zip(members.iter()) {
        let op = mk_op(s, n, "member.create", 1, Some(id), 0, json!({"name": name}));
        push(conn, s, op, 1_795_000_000_000 + (n as i64) * 1000, false);
    }
}

pub(crate) fn holds_on_op(s: &Session, n: u64) -> Op {
    mk_op(s, n, "pref.set", 1, None, 0, json!({"device": "", "key": core_held::HOLDS_ON, "value": true}))
}

pub(crate) fn switch_op(s: &Session, n: u64, member: &str, at: i64) -> Op {
    mk_op(
        s,
        n,
        "front.change",
        1,
        Some(&s.account_id),
        0,
        json!({
            "action": "switch",
            "effective_at": at,
            "entries": [{"subject_type": "member", "subject_id": member, "layer_id": "front"}],
        }),
    )
}

pub(crate) fn split_op(s: &Session, n: u64, remap_id: &str, from: &str, to1: &str, to2: &str, seen_seq: i64) -> Op {
    mk_op(
        s,
        n,
        "remap.create",
        1,
        Some(remap_id),
        seen_seq,
        json!({
            "effective_at": 1_795_000_000_000i64,
            "scope": "partial",
            "entries": [{
                "id": "e1",
                "from": [from],
                "to": [to1, to2],
                "mode": "recreated",
                "past": "heirs",
            }],
        }),
    )
}

pub(crate) fn resolve_op(s: &Session, n: u64, review_id: &str, resolution: &str) -> Op {
    mk_op(s, n, "front.review_resolve", 2, None, 0, json!({"review_id": review_id, "resolution": resolution}))
}

pub(crate) fn is_quarantined(conn: &Connection, acct: &str) -> bool {
    conn.query_row("SELECT quarantined FROM identity_ledger_checkpoint WHERE account_id = ?1", [acct], |r| {
        r.get::<_, i64>(0)
    })
    .map(|q| q != 0)
    .unwrap_or(false)
}

fn stored_hash(conn: &Connection, acct: &str) -> String {
    conn.query_row("SELECT integrity_hash FROM identity_ledger_checkpoint WHERE account_id = ?1", [acct], |r| r.get(0))
        .unwrap()
}

// ─── Step 2a named tests ─────────────────────────────────────────────────────

#[test]
fn verify_rebuild_replays_restored_activation_remap_confirmed_apply_and_rebackup() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("verify-restored-apply");
    let (lock, conn) = env.open_server();
    let acct = uid(1);
    let (s1, s2) = make_account(&conn, &acct, "alice");
    let (kit, kb, kc) = (uid(10), uid(11), uid(12));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);

    // Open restore window so restore: true ops set restored = 1.
    let now = 1_795_000_100_000i64;
    chorus_server::reconcile::start(&conn, now).unwrap();

    let on = push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, true);
    let rm_id = uid(31);
    let remap = push(&conn, &s2, split_op(&s2, 32, &rm_id, &kit, &kb, &kc, 0), now + 2000, true);
    let restored_item = core_held::item_id(&remap.id, &core_held::Part::Restored);

    // Confirm apply via live write.
    let _apply = push(&conn, &s1, resolve_op(&s1, 33, &restored_item, "apply"), now + 3000, false);

    assert!(!is_quarantined(&conn, &acct));
    let t_unproven: i64 = conn
        .query_row("SELECT t_held_unproven FROM identity_ledger_checkpoint WHERE account_id = ?1", [&acct], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(t_unproven, 1);
    let _ = on;
    drop((conn, lock));

    // Backup & verify_rebuild succeeds (replays from empty pins using stored restored/unproven flags).
    let snap1 = backup::create(&env.cfg, None).unwrap();
    backup::check_restorable(&snap1, &env.root).unwrap();

    // Re-backup also verifies cleanly.
    let snap2 = backup::create(&env.cfg, None).unwrap();
    backup::check_restorable(&snap2, &env.root).unwrap();
}

#[test]
fn verify_rebuild_skips_replay_on_rules_version_upgrade_for_opaque_op() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("verify-rules-upgrade");
    let (lock, conn) = env.open_server();
    let acct = uid(1);
    let (s1, s2) = make_account(&conn, &acct, "alice");
    let (kit, kb, kc) = (uid(10), uid(11), uid(12));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
    let now = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
    push(&conn, &s1, switch_op(&s1, 31, &kit, now + 2000), now + 2000, false);
    let rm_id = uid(32);
    push(&conn, &s2, split_op(&s2, 33, &rm_id, &kit, &kb, &kc, 0), now + 3000, false);

    // Simulate a checkpoint written under an older rules version (0 != HELD_RULES_VERSION) with
    // a legitimately differing old verdict (e.g. an extra pinned item) and matching integrity_hash.
    conn.execute("UPDATE identity_ledger_checkpoint SET rules = 0 WHERE account_id = ?1", [&acct]).unwrap();
    let resign = held::compute_integrity_hash_for_test(&conn, &acct).unwrap();
    conn.execute(
        "UPDATE identity_ledger_checkpoint SET integrity_hash = ?1 WHERE account_id = ?2",
        params![resign, &acct],
    )
    .unwrap();

    // Appending a new live write MUST NOT raise checkpoint.rules (L2).
    push(&conn, &s1, switch_op(&s1, 34, &kb, now + 4000), now + 4000, false);
    let rules_after: i64 = conn
        .query_row("SELECT rules FROM identity_ledger_checkpoint WHERE account_id = ?1", [&acct], |r| r.get(0))
        .unwrap();
    assert_eq!(rules_after, 0, "checkpoint.rules must never be raised by later appends");
    drop((conn, lock));

    // Backup verify_rebuild checks integrity_hash (valid) and skips replay because rules != HELD_RULES_VERSION.
    let snap = backup::create(&env.cfg, None).unwrap();
    backup::check_restorable(&snap, &env.root).unwrap();
}

#[test]
fn verify_rebuild_catches_tampered_t_held_missing_item_flipped_applied_and_win() {
    let _g = held::enable_ident3_for_test();
    for mode in ["t_held", "missing_item", "flipped_applied", "tampered_win"] {
        let env = Env::new(&format!("verify-tamper-{mode}"));
        let (lock, conn) = env.open_server();
        let acct = uid(1);
        let (s1, s2) = make_account(&conn, &acct, "alice");
        let (kit, kb, kc) = (uid(10), uid(11), uid(12));
        seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
        let now = 1_795_000_100_000i64;
        push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
        push(&conn, &s1, switch_op(&s1, 31, &kit, now + 2000), now + 2000, false);
        let rm_id = uid(32);
        let remap = push(&conn, &s2, split_op(&s2, 33, &rm_id, &kit, &kb, &kc, 0), now + 3000, false);
        let item = core_held::item_id(&remap.id, &core_held::Part::Whole);
        push(&conn, &s1, resolve_op(&s1, 34, &item, "discard"), now + 4000, false);

        // Tamper the stored DB AND re-sign integrity_hash (so only verify_rebuild replay catches it!).
        match mode {
            "t_held" => {
                conn.execute(
                    "UPDATE identity_ledger_checkpoint SET t_held = t_held + 1 WHERE account_id = ?1",
                    [&acct],
                )
                .unwrap();
            }
            "missing_item" => {
                conn.execute("DELETE FROM front_held WHERE account_id = ?1 AND op_id = ?2", params![&acct, &remap.id])
                    .unwrap();
            }
            "flipped_applied" => {
                conn.execute(
                    "UPDATE front_held SET applied = 1 - applied WHERE account_id = ?1 AND op_id = ?2",
                    params![&acct, &remap.id],
                )
                .unwrap();
            }
            "tampered_win" => {
                conn.execute("DELETE FROM identity_ledger_win WHERE account_id = ?1", [&acct]).unwrap();
            }
            _ => unreachable!(),
        }
        let resigned = held::compute_integrity_hash_for_test(&conn, &acct).unwrap();
        conn.execute(
            "UPDATE identity_ledger_checkpoint SET integrity_hash = ?1 WHERE account_id = ?2",
            params![resigned, &acct],
        )
        .unwrap();
        drop((conn, lock));

        // Backup creation itself runs verify_rebuild and must fail closed on the unmarked tampered account!
        let err = backup::create(&env.cfg, None).expect_err(&format!("tamper mode {mode} must fail verify_rebuild"));
        let msg = format!("{err:#}");
        assert!(
            msg.contains("mismatch") || msg.contains("held") || msg.contains("verify"),
            "unexpected error for {mode}: {msg}"
        );
    }
}

#[test]
fn current_version_reopen_read_append_catches_deleted_pin_and_missing_checkpoint() {
    let _g = held::enable_ident3_for_test();
    for mode in ["deleted_pin", "missing_checkpoint"] {
        let env = Env::new(&format!("reopen-{mode}"));
        let (lock, conn) = env.open_server();
        let acct = uid(1);
        let (s1, s2) = make_account(&conn, &acct, "alice");
        let (kit, kb, kc) = (uid(10), uid(11), uid(12));
        seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
        let now = 1_795_000_100_000i64;
        push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
        push(&conn, &s1, switch_op(&s1, 31, &kit, now + 2000), now + 2000, false);
        let rm_id = uid(32);
        push(&conn, &s2, split_op(&s2, 33, &rm_id, &kit, &kb, &kc, 0), now + 3000, false);
        let old_hash = stored_hash(&conn, &acct);

        // Corrupt while PROJECTION_VERSION already matches (no rebuild on reopen!).
        match mode {
            "deleted_pin" => {
                conn.execute("DELETE FROM front_held WHERE account_id = ?1", [&acct]).unwrap();
            }
            "missing_checkpoint" => {
                conn.execute("DELETE FROM identity_ledger_checkpoint WHERE account_id = ?1", [&acct]).unwrap();
            }
            _ => unreachable!(),
        }
        drop((conn, lock));

        // Reopen at current PROJECTION_VERSION: open_for_server must catch it BEFORE reads or writes!
        let (lock2, conn2) = env.open_server();
        assert!(is_quarantined(&conn2, &acct), "{mode}: serving open must quarantine the account");
        if mode == "deleted_pin" {
            assert_eq!(stored_hash(&conn2, &acct), old_hash, "must keep old hash, never re-sign");
        }
        // Subsequent read and live append must keep quarantined = 1.
        let ledger = held::load_whole_ledger(&conn2, &acct).unwrap().expect("quarantined ledger present");
        assert!(ledger.quarantined);
        assert!(ledger.never_applied.is_empty());
        push(&conn2, &s1, switch_op(&s1, 35, &kb, now + 5000), now + 5000, false);
        assert!(is_quarantined(&conn2, &acct), "{mode}: append must stay quarantined");
        drop((conn2, lock2));
    }
}

#[test]
fn valid_pin_purge_and_missing_pin_x_purge_y_same_account_reopen() {
    let _g = held::enable_ident3_for_test();
    // Part A: valid pin X is purged -> stays valid, hash advances cleanly, reopen is NOT quarantined.
    {
        let env = Env::new("purge-valid-pin");
        let (lock, mut conn) = env.open_server();
        let acct = uid(1);
        let (s1, s2) = make_account(&conn, &acct, "alice");
        let (kit, kb, kc) = (uid(10), uid(11), uid(12));
        seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
        let now = 1_795_000_100_000i64;
        push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
        push(&conn, &s1, switch_op(&s1, 31, &kit, now + 2000), now + 2000, false);
        let rx = push(&conn, &s2, split_op(&s2, 33, &uid(32), &kit, &kb, &kc, 0), now + 3000, false);
        let ry = push(&conn, &s2, split_op(&s2, 35, &uid(34), &kit, &kb, &kc, 0), now + 4000, false);
        purge::run(&env.cfg, &mut conn, &purge::Target::Op(rx.id.clone()), "test").unwrap();
        assert!(!is_quarantined(&conn, &acct));
        let surviving: Vec<String> = conn
            .prepare("SELECT op_id FROM front_held WHERE account_id = ?1")
            .unwrap()
            .query_map([&acct], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(surviving, vec![ry.id]);
        drop((conn, lock));

        let (lock2, conn2) = env.open_server();
        assert!(!is_quarantined(&conn2, &acct), "reopen after valid pin purge must stay clean");
        drop((conn2, lock2));
    }

    // Part B: pin X is missing (tampered!), then purge runs on Y in the SAME account -> pre-purge
    // validation against untouched snapshot catches missing X, quarantines account, and never re-signs!
    {
        let env = Env::new("purge-missing-x-purge-y");
        let (lock, mut conn) = env.open_server();
        let acct = uid(1);
        let (s1, s2) = make_account(&conn, &acct, "alice");
        let (kit, kb, kc) = (uid(10), uid(11), uid(12));
        seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
        let now = 1_795_000_100_000i64;
        push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
        push(&conn, &s1, switch_op(&s1, 31, &kit, now + 2000), now + 2000, false);
        let rx = push(&conn, &s2, split_op(&s2, 33, &uid(32), &kit, &kb, &kc, 0), now + 3000, false);
        let ry = push(&conn, &s2, split_op(&s2, 35, &uid(34), &kit, &kb, &kc, 0), now + 4000, false);
        let hash_before = stored_hash(&conn, &acct);

        // Tamper: delete X's pin without updating hash.
        conn.execute("DELETE FROM front_held WHERE account_id = ?1 AND op_id = ?2", params![&acct, &rx.id]).unwrap();

        // Purge Y in the same account.
        purge::run(&env.cfg, &mut conn, &purge::Target::Op(ry.id.clone()), "test").unwrap();
        assert!(is_quarantined(&conn, &acct), "pre-purge validation must catch missing X and quarantine");
        assert_eq!(stored_hash(&conn, &acct), hash_before, "purge must never re-sign corrupt evidence");
        drop((conn, lock));

        let (lock2, conn2) = env.open_server();
        assert!(is_quarantined(&conn2, &acct), "quarantine must remain sticky across reopen");
        drop((conn2, lock2));
    }
}

#[test]
fn flag_only_unproven_tamper_with_no_pin_caught_before_policy_refresh_and_pull() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("flag-only-tamper");
    let (lock, conn) = env.open_server();
    let acct = uid(1);
    let (s1, _s2) = make_account(&conn, &acct, "alice");
    let kit = uid(10);
    seed_members(&conn, &s1, &[(&kit, "Kit")], 20);
    let now = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
    let sw = push(&conn, &s1, switch_op(&s1, 31, &kit, now + 2000), now + 2000, false);

    // Zero pins in front_held, yet integrity_hash binds (seq, id, restored, unproven).
    let pin_count: i64 =
        conn.query_row("SELECT count(*) FROM front_held WHERE account_id = ?1", [&acct], |r| r.get(0)).unwrap();
    assert_eq!(pin_count, 0);

    // Tamper only op.unproven from 0 -> 1 on sw!
    conn.execute("UPDATE op SET unproven = 1 WHERE id = ?1", [&sw.id]).unwrap();

    // Validation (used on reopen, before policy refresh, and before pull) catches flag-only tamper!
    let quarantined = held::validate_account(&conn, &acct).unwrap();
    assert!(quarantined, "flag-only unproven tamper with no pin must quarantine account");
    assert!(is_quarantined(&conn, &acct));
    let ledger = held::load_whole_ledger(&conn, &acct).unwrap().unwrap();
    assert!(ledger.quarantined);
    assert!(ledger.never_applied.is_empty());
    drop((conn, lock));
}

#[test]
fn live_write_never_resigns_corrupt_evidence_and_backup_still_verifies_other_accounts() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("live-write-no-resign");
    let (lock, conn) = env.open_server();
    let acct_a = uid(1);
    let acct_b = uid(2);
    let (sa1, sa2) = make_account(&conn, &acct_a, "alice");
    let (sb1, sb2) = make_account(&conn, &acct_b, "bob");
    let (kit, kb, kc) = (uid(10), uid(11), uid(12));
    let (moss, mb, mc) = (uid(13), uid(14), uid(15));
    seed_members(&conn, &sa1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
    seed_members(&conn, &sb1, &[(&moss, "Moss"), (&mb, "Mb"), (&mc, "Mc")], 30);

    let now = 1_795_000_100_000i64;
    push(&conn, &sa1, holds_on_op(&sa1, 40), now + 1000, false);
    push(&conn, &sa1, switch_op(&sa1, 41, &kit, now + 2000), now + 2000, false);
    push(&conn, &sa2, split_op(&sa2, 43, &uid(42), &kit, &kb, &kc, 0), now + 3000, false);

    push(&conn, &sb1, holds_on_op(&sb1, 50), now + 1000, false);
    push(&conn, &sb1, switch_op(&sb1, 51, &moss, now + 2000), now + 2000, false);
    push(&conn, &sb2, split_op(&sb2, 53, &uid(52), &moss, &mb, &mc, 0), now + 3000, false);

    // Corrupt account A's pin, trigger validation on a live write to A.
    let old_hash_a = stored_hash(&conn, &acct_a);
    conn.execute("UPDATE front_held SET detail = '[\"tampered\"]' WHERE account_id = ?1", [&acct_a]).unwrap();
    push(&conn, &sa1, switch_op(&sa1, 60, &kb, now + 5000), now + 5000, false);

    assert!(is_quarantined(&conn, &acct_a), "live write must quarantine corrupt account A");
    assert_eq!(stored_hash(&conn, &acct_a), old_hash_a, "live write must NEVER re-sign corrupt evidence");
    assert!(!is_quarantined(&conn, &acct_b), "unrelated account B stays healthy");
    drop((conn, lock));

    // Backup & verify_rebuild succeeds despite A being already quarantined, keeping A quarantined
    // and certifying healthy account B (verified.json written!).
    let snap = backup::create(&env.cfg, None).unwrap();
    backup::check_restorable(&snap, &env.root).unwrap();
    assert!(snap.join("verified.json").exists(), "unrelated healthy accounts still get verified.json");
}

#[test]
fn corrupt_or_missing_pin_quarantines_account_sticky_and_masks_uncertain_contributions() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("sticky-quarantine-mask");
    let (lock, conn) = env.open_server();
    let acct = uid(1);
    let (s1, s2) = make_account(&conn, &acct, "alice");
    let (kit, kb, kc) = (uid(10), uid(11), uid(12));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
    let now = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
    let sw = push(&conn, &s1, switch_op(&s1, 31, &kit, now + 2000), now + 2000, false);
    let rm_id = uid(32);
    let remap = push(&conn, &s2, split_op(&s2, 33, &rm_id, &kit, &kb, &kc, 0), now + 3000, false);

    // Delete the pin -> reopen quarantines sticky and masks ALL uncertain post-cutover contributions!
    conn.execute("DELETE FROM front_held WHERE account_id = ?1", [&acct]).unwrap();
    drop((conn, lock));

    let (lock2, mut conn2) = env.open_server();
    assert!(is_quarantined(&conn2, &acct));
    let ledger = held::load_whole_ledger(&conn2, &acct).unwrap().unwrap();
    assert!(ledger.quarantined);
    assert!(ledger.never_applied.is_empty());
    // D-546: owner still sees own front history privately, while followers/spaces see nothing
    // uncertain and uncertain remaps stay excluded from lineage.
    assert!(!ledger.mask.out.contains(&sw.id), "D-546: owner keeps seeing own front history during quarantine");
    assert!(ledger.pub_without_unproven.out.contains(&sw.id), "D-546: uncertain switch withheld from publication");
    assert!(published_body_ids(&conn2, &acct).is_empty(), "D-546: followers/spaces see nothing during quarantine");
    assert!(ledger.mask.out.contains(&remap.id), "uncertain remap masked");
    assert!(ledger.remap_out.contains(&rm_id), "uncertain remap excluded from lineage");

    // Sticky across rebuild!
    project::rebuild(&mut conn2).unwrap();
    assert!(is_quarantined(&conn2, &acct), "quarantine must be sticky across rebuild");
    drop((conn2, lock2));
}

#[test]
fn single_op_purge_keeps_checkpoint_and_unrelated_pins_across_rebuild_swap() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("single-op-purge-swap");
    let (lock, mut conn) = env.open_server();
    let acct1 = uid(1);
    let acct2 = uid(2);
    let (s1a, s1b) = make_account(&conn, &acct1, "alice");
    let (s2a, s2b) = make_account(&conn, &acct2, "bob");
    let (kit, kb, kc) = (uid(10), uid(11), uid(12));
    let (moss, mb, mc) = (uid(13), uid(14), uid(15));
    seed_members(&conn, &s1a, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
    seed_members(&conn, &s2a, &[(&moss, "Moss"), (&mb, "Mb"), (&mc, "Mc")], 30);

    let now = 1_795_000_100_000i64;
    push(&conn, &s1a, holds_on_op(&s1a, 40), now + 1000, false);
    push(&conn, &s1a, switch_op(&s1a, 41, &kit, now + 2000), now + 2000, false);
    let rm1 = push(&conn, &s1b, split_op(&s1b, 43, &uid(42), &kit, &kb, &kc, 0), now + 3000, false);
    let rm2 = push(&conn, &s1b, split_op(&s1b, 45, &uid(44), &kit, &kb, &kc, 0), now + 4000, false);

    push(&conn, &s2a, holds_on_op(&s2a, 50), now + 1000, false);
    push(&conn, &s2a, switch_op(&s2a, 51, &moss, now + 2000), now + 2000, false);
    let rm3 = push(&conn, &s2b, split_op(&s2b, 53, &uid(52), &moss, &mb, &mc, 0), now + 3000, false);

    let t_before: i64 = conn
        .query_row("SELECT t_held FROM identity_ledger_checkpoint WHERE account_id = ?1", [&acct1], |r| r.get(0))
        .unwrap();

    // Purge only rm1!
    purge::run(&env.cfg, &mut conn, &purge::Target::Op(rm1.id.clone()), "test").unwrap();

    // Checkpoint for acct1 MUST remain with same t_held; rm2 and acct2's rm3 MUST remain!
    let t_after: i64 = conn
        .query_row("SELECT t_held FROM identity_ledger_checkpoint WHERE account_id = ?1", [&acct1], |r| r.get(0))
        .unwrap();
    assert_eq!(t_after, t_before, "single-op purge must never clear identity_ledger_checkpoint");
    let pins1: Vec<String> = conn
        .prepare("SELECT op_id FROM front_held WHERE account_id = ?1 ORDER BY op_id")
        .unwrap()
        .query_map([&acct1], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(pins1, vec![rm2.id.clone()]);
    let pins2: Vec<String> = conn
        .prepare("SELECT op_id FROM front_held WHERE account_id = ?1 ORDER BY op_id")
        .unwrap()
        .query_map([&acct2], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(pins2, vec![rm3.id.clone()]);
    drop((conn, lock));

    // Across rebuild_swap, checkpoint and unrelated pins survive cleanly!
    project::rebuild_swap(&env.cfg.db_path()).unwrap();
    let (lock2, conn2) = env.open_server();
    assert!(!is_quarantined(&conn2, &acct1));
    assert!(!is_quarantined(&conn2, &acct2));
    let t_swap: i64 = conn2
        .query_row("SELECT t_held FROM identity_ledger_checkpoint WHERE account_id = ?1", [&acct1], |r| r.get(0))
        .unwrap();
    assert_eq!(t_swap, t_before);
    let pins1_swap: Vec<String> = conn2
        .prepare("SELECT op_id FROM front_held WHERE account_id = ?1 ORDER BY op_id")
        .unwrap()
        .query_map([&acct1], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(pins1_swap, vec![rm2.id]);
    let pins2_swap: Vec<String> = conn2
        .prepare("SELECT op_id FROM front_held WHERE account_id = ?1 ORDER BY op_id")
        .unwrap()
        .query_map([&acct2], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(pins2_swap, vec![rm3.id]);
    drop((conn2, lock2));
}

// ─── Step 2b named tests ─────────────────────────────────────────────────────

#[test]
fn backup_verifies_right_after_restore_with_an_erasable_item() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("backup-after-restore-erasable");
    let (lock, conn) = env.open_server();
    let acct = uid(1);
    let (s1, s2) = make_account(&conn, &acct, "alice");
    let (kit, kb, kc) = (uid(10), uid(11), uid(12));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
    let now = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
    push(&conn, &s1, switch_op(&s1, 31, &kit, now + 2000), now + 2000, false);
    let late = push(&conn, &s2, split_op(&s2, 33, &uid(32), &kit, &kb, &kc, 0), now + 3000, false);

    // Before backup: `late` is erasable (never_applied).
    let before = held::load_whole_ledger(&conn, &acct).unwrap().unwrap();
    assert!(before.never_applied.contains(&late.id));
    drop((conn, lock));

    let snap = backup::create(&env.cfg, None).unwrap();
    let restored_env = Env::new_restore_target("backup-after-restore-target");
    backup::restore(&snap, &restored_env.cfg.server.data_dir).unwrap();

    // Right after restore: erase fence blocks `late`, AND taking a fresh backup verifies cleanly!
    let (lock2, conn2) = restored_env.open_server();
    let after = held::load_whole_ledger(&conn2, &acct).unwrap().unwrap();
    assert!(!after.never_applied.contains(&late.id), "restore erase fence must block pre-restore erasable item");
    drop((conn2, lock2));

    let post_restore_snap = backup::create(&restored_env.cfg, None).unwrap();
    backup::check_restorable(&post_restore_snap, &restored_env.root).unwrap();
}

#[test]
fn restore_sets_erase_fence_blocks_second_device_before_during_after_replay_and_past_expiry() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("restore-fence-lifecycle");
    let (lock, conn) = env.open_server();
    let acct = uid(1);
    let (s1, s2) = make_account(&conn, &acct, "alice");
    let (kit, kb, kc) = (uid(10), uid(11), uid(12));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
    let now = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
    push(&conn, &s1, switch_op(&s1, 31, &kit, now + 2000), now + 2000, false);
    let pre_late = push(&conn, &s2, split_op(&s2, 33, &uid(32), &kit, &kb, &kc, 0), now + 3000, false);
    let pre_max_seq = pre_late.seq.unwrap();
    drop((conn, lock));

    let snap = backup::create(&env.cfg, None).unwrap();
    let restored_env = Env::new_restore_target("restore-fence-target");
    backup::restore(&snap, &restored_env.cfg.server.data_dir).unwrap();

    let (lock2, conn2) = restored_env.open_server();
    let fence = held::erase_fence_seq(&conn2).unwrap();
    assert!(fence >= pre_max_seq, "restore must set held_erase_fence_seq >= max(seq) before serving");

    // 1) Before any replay: pre_late is blocked.
    assert!(!held::load_whole_ledger(&conn2, &acct).unwrap().unwrap().never_applied.contains(&pre_late.id));

    // 2) During restore replay from second device: still blocked.
    let during = push(&conn2, &s2, switch_op(&s2, 40, &kb, now + 4000), now + 4000, true);
    let _ = during;
    assert!(!held::load_whole_ledger(&conn2, &acct).unwrap().unwrap().never_applied.contains(&pre_late.id));

    // 3) After reconcile-close AND past 7-day window expiry: pre_late STILL blocked (never lifted by expiry/close!).
    chorus_server::reconcile::close(&conn2).unwrap();
    assert!(!held::load_whole_ledger(&conn2, &acct).unwrap().unwrap().never_applied.contains(&pre_late.id));

    // 4) A genuinely NEW post-restore live late remap (seq > fence) IS erasable!
    let post_now = now + chorus_server::reconcile::WINDOW_MS + 10_000;
    push(&conn2, &s1, switch_op(&s1, 50, &kit, post_now), post_now, false);
    let post_late = push(&conn2, &s2, split_op(&s2, 52, &uid(51), &kit, &kb, &kc, 0), post_now + 1000, false);
    assert!(post_late.seq.unwrap() > fence);
    let final_ledger = held::load_whole_ledger(&conn2, &acct).unwrap().unwrap();
    assert!(!final_ledger.never_applied.contains(&pre_late.id), "pre-restore item stays blocked forever");
    assert!(final_ledger.never_applied.contains(&post_late.id), "post-restore live candidate is erasable");
    drop((conn2, lock2));
}

#[test]
fn post_window_restore_push_sets_unproven_and_duplicate_retry_keeps_pins() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("post-window-unproven");
    let (lock, conn) = env.open_server();
    let acct = uid(1);
    let (s1, s2) = make_account(&conn, &acct, "alice");
    let (kit, kb, kc) = (uid(10), uid(11), uid(12));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
    let now = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
    push(&conn, &s1, switch_op(&s1, 31, &kit, now + 2000), now + 2000, false);
    // Live late remap -> proven pin (`late`).
    let proven_late = push(&conn, &s2, split_op(&s2, 33, &uid(32), &kit, &kb, &kc, 0), now + 3000, false);
    let hash_before_retry = stored_hash(&conn, &acct);

    // Duplicate retry with `restore: true` hits oplog::by_id first and NEVER alters op.unproven or existing pins!
    let (ack_dup, new_dup) = ingest::accept(&conn, &s2, proven_late.clone(), now + 4000, true).unwrap();
    assert!(ack_dup.error.is_none());
    assert!(new_dup.is_none());
    let dup_unproven: i64 =
        conn.query_row("SELECT unproven FROM op WHERE id = ?1", [&proven_late.id], |r| r.get(0)).unwrap();
    assert_eq!(dup_unproven, 0, "duplicate retry with restore:true must never set op.unproven");
    assert_eq!(stored_hash(&conn, &acct), hash_before_retry, "duplicate retry must not alter pins/hash");

    // Ensure restore window is CLOSED.
    chorus_server::reconcile::close(&conn).unwrap();
    assert!(!chorus_server::reconcile::open(&conn, now + 5000).unwrap());

    // Unseen push with `restore: true` AFTER window closes sets op.unproven = 1, op.restored = 0,
    // quarantines the remap as Reason::Restored, and skips follower/space/own-switch/handover hooks!
    let post_win_remap = split_op(&s2, 41, &uid(40), &kit, &kb, &kc, 0);
    let accepted = push(&conn, &s2, post_win_remap, now + 6000, true);
    let (restored_col, unproven_col): (i64, i64) = conn
        .query_row("SELECT restored, unproven FROM op WHERE id = ?1", [&accepted.id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(restored_col, 0, "post-window restore does not preserve stamps (restored = 0)");
    assert_eq!(unproven_col, 1, "post-window unseen restore push MUST set op.unproven = 1");

    let ledger = held::load_whole_ledger(&conn, &acct).unwrap().unwrap();
    assert!(
        ledger.items.iter().any(|i| i.op_id == accepted.id && i.reason == core_held::Reason::Restored && !i.at_ingest),
        "post-window unproven remap must wait as Reason::Restored"
    );
    assert!(!ledger.never_applied.contains(&accepted.id));

    // Post-window unproven switch skips own-switch notification hook (no notification queued).
    let notif_before: i64 = conn.query_row("SELECT count(*) FROM notification", [], |r| r.get(0)).unwrap();
    let _post_win_sw = push(&conn, &s2, switch_op(&s2, 42, &kb, now + 7000), now + 7000, true);
    let notif_after: i64 = conn.query_row("SELECT count(*) FROM notification", [], |r| r.get(0)).unwrap();
    assert_eq!(notif_after, notif_before, "post-window unproven switch must skip own-switch/follower hooks");
    drop((conn, lock));
}

#[test]
fn import_and_restore_without_t_held_and_pre0049_upgrade_preserve_history() {
    let _g = held::enable_ident3_for_test();
    // Part A: Import an account WITHOUT t_held -> ops have unproven = 1, zero quarantine, history preserved!
    let src_env = Env::new("import-no-theld-src");
    let (lock_s, conn_s) = src_env.open_server();
    let acct = uid(1);
    let (s1, _s2) = make_account(&conn_s, &acct, "alice");
    let (kit, kb, kc) = (uid(10), uid(11), uid(12));
    seed_members(&conn_s, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
    let now = 1_795_000_100_000i64;
    let rm = push(&conn_s, &s1, split_op(&s1, 31, &uid(30), &kit, &kb, &kc, 0), now + 1000, false);
    let _sw = push(&conn_s, &s1, switch_op(&s1, 32, &kb, now + 2000), now + 2000, false);

    chorus_server::export_job::build(&src_env.cfg, &conn_s, "job1", &acct, now + 3000, &mut |_| true).unwrap();
    let zip = chorus_server::export_job::dir(&src_env.cfg).join("job1.zip");
    drop((conn_s, lock_s));

    let dst_env = Env::new("import-no-theld-dst");
    let (lock_d, mut conn_d) = dst_env.open_server();
    chorus_server::import::import_account(&dst_env.cfg, &mut conn_d, &zip, &Default::default(), now + 4000).unwrap();
    let unp_count: i64 = conn_d
        .query_row("SELECT count(*) FROM op WHERE scope = ?1 AND unproven = 1", [format!("account:{acct}")], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(unp_count > 0, "import_account must mark imported ops unproven = 1");
    assert!(held::load_ledger(&conn_d, &acct).unwrap().is_none(), "no t_held -> zero quarantine");
    let lineage = chorus_server::remap::load(&conn_d, &acct).unwrap();
    assert_eq!(lineage.remaps.len(), 1);
    assert_eq!(lineage.remaps[0].id, rm.entity().unwrap());
    drop((conn_d, lock_d));

    // Part B (Opus L3): Pre-0049 database (at migration 0048) upgraded to 0049 preserves existing
    // front history for an inactive account AND handles an account with a `holds_on` that has no
    // checkpoint cleanly via repair.
    let upg_env = Env::new("pre0049-upgrade");
    let db_path = upg_env.cfg.db_path();
    let acct_holds = uid(2);
    let (moss, fern) = (uid(15), uid(16));
    let earlier = now - 3_600_000;
    {
        let conn = chorus_server::db::open(&db_path).unwrap();
        let held = |(name, _): &(&str, &str)| *name == "0049_identity_held";
        let pre_count = chorus_server::db::MIGRATIONS.iter().position(held).unwrap();
        for (name, sql) in &chorus_server::db::MIGRATIONS[..pre_count] {
            chorus_server::db::apply_bare(&conn, name, sql).unwrap();
        }
        chorus_server::db::set_meta(&conn, "schema_version", &pre_count.to_string()).unwrap();
        chorus_server::db::set_meta(&conn, "projection_version", "5").unwrap();
        // held review began here: a turn-on without its checkpoint is damage. (Without the key the start would
        // refuse the data, D-558: `storage/held_begin.rs`.)
        chorus_server::db::set_meta(&conn, held::ACTIVATED_SEQ, "0").unwrap();
        let (sa, _) = make_account(&conn, &acct, "alice");
        let (sb, _) = make_account(&conn, &acct_holds, "bob");
        // Inactive account: member.create + switch.
        let mem = mk_op(&sa, 20, "member.create", 1, Some(&kit), 0, json!({"name": "Kit"}));
        let past = switch_op(&sa, 24, &kb, earlier);
        let sw = switch_op(&sa, 25, &kit, now);
        // Active-holds account: member.create + holds_on + switch (written pre-0049 without checkpoint).
        let mem_b = mk_op(&sb, 30, "member.create", 1, Some(&moss), 0, json!({"name": "Moss"}));
        let past_b = switch_op(&sb, 29, &fern, earlier);
        let on_b = holds_on_op(&sb, 31);
        let sw_b = switch_op(&sb, 32, &moss, now + 1000);
        for (a, dev, o) in [
            (&acct, &sa.device_id, &mem),
            (&acct, &sa.device_id, &past),
            (&acct, &sa.device_id, &sw),
            (&acct_holds, &sb.device_id, &mem_b),
            (&acct_holds, &sb.device_id, &past_b),
            (&acct_holds, &sb.device_id, &on_b),
            (&acct_holds, &sb.device_id, &sw_b),
        ] {
            conn.execute(
                "INSERT INTO op (id,scope,kind,entity_id,payload,v,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,time_source,seen_seq,received_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,0,'auto',0,?10)",
                params![o.id, o.scope, o.kind, o.entity_id, o.payload.to_string(), o.v, o.hlc.to_string(), a, dev, now, o.device_at],
            )
            .unwrap();
        }
    }
    // who fronted, from when, until when: the switch before last is part of what must survive
    let timeline = |c: &Connection, a: &str| -> Vec<(String, i64, Option<i64>)> {
        let p = chorus_server::api_data::Principal::owner(a);
        let mut rows: Vec<_> = chorus_server::api_fronts::intervals(c, &p, &Default::default()).unwrap()["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r["subject_id"].as_str().unwrap().into(), r["start_at"].as_i64().unwrap(), r["end_at"].as_i64()))
            .collect();
        rows.sort_by_key(|r: &(String, i64, Option<i64>)| r.1);
        rows
    };
    let kept_a = vec![(kb.clone(), earlier, Some(now)), (kit.clone(), now, None)];
    let kept_b = vec![(fern.clone(), earlier, Some(now + 1000)), (moss.clone(), now + 1000, None)];
    let (lock_u, conn_u) = upg_env.open_server();
    assert_eq!(timeline(&conn_u, &acct), kept_a, "Opus L3: the whole history of an account without holds");
    assert_eq!(timeline(&conn_u, &acct_holds), kept_b, "Opus L3: the whole own history while quarantined");
    assert_eq!(project::projection_version(&conn_u).unwrap(), project::PROJECTION_VERSION);
    assert!(held::load_ledger(&conn_u, &acct).unwrap().is_none(), "pre-0049 account without t_held stays inactive");
    assert_eq!(own_body_ids(&conn_u, &acct), vec![kit.clone()], "Opus L3: pre-0049 inactive front history preserved");
    assert_eq!(published_body_ids(&conn_u, &acct), vec![kit], "Opus L3: pre-0049 inactive publication preserved");
    // Account with pre-0049 holds_on (without its checkpoint) fails closed on publication while
    // preserving owner's front history (D-546), and repair restores full active checkpoint + publication.
    assert!(is_quarantined(&conn_u, &acct_holds), "uncheckpointed holds_on fails closed until repair");
    assert_eq!(own_body_ids(&conn_u, &acct_holds), vec![moss.clone()], "Opus L3 / D-546: owner history preserved");
    assert!(
        published_body_ids(&conn_u, &acct_holds).is_empty(),
        "uncheckpointed holds_on hides publication until repair"
    );
    let rep = held::repair_account(&conn_u, &acct_holds).unwrap();
    assert!(rep.repaired);
    assert!(!is_quarantined(&conn_u, &acct_holds));
    assert_eq!(own_body_ids(&conn_u, &acct_holds), vec![moss.clone()]);
    assert_eq!(published_body_ids(&conn_u, &acct_holds), vec![moss]);
    assert_eq!(timeline(&conn_u, &acct_holds), kept_b, "repair keeps the history");
    let ops: i64 = conn_u.query_row("SELECT count(*) FROM op WHERE kind LIKE 'front.%'", [], |r| r.get(0)).unwrap();
    assert_eq!(ops, 4, "nothing is dropped from the log");
    let unproven_default: i64 = conn_u.query_row("SELECT sum(unproven) FROM op", [], |r| r.get(0)).unwrap();
    assert_eq!(unproven_default, 0, "pre-0049 ops default to unproven = 0");
    drop((conn_u, lock_u));
}

#[test]
fn restoring_the_same_backup_twice_reconciles_equal_maxima_and_rejects_old_evidence() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("double-restore-src");
    let (lock, conn) = env.open_server();
    let acct = uid(1);
    let (s1, _s2) = make_account(&conn, &acct, "alice");
    let kit = uid(10);
    seed_members(&conn, &s1, &[(&kit, "Kit")], 20);
    let now = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
    push(&conn, &s1, switch_op(&s1, 31, &kit, now + 2000), now + 2000, false);
    let scope = format!("account:{acct}");
    let max_seq = chorus_server::oplog::max_seq(&conn, &scope).unwrap();
    drop((conn, lock));

    let snap = backup::create(&env.cfg, None).unwrap();

    // Restore #1 and Restore #2 from the EXACT SAME backup!
    let r1 = Env::new_restore_target("double-restore-1");
    let r2 = Env::new_restore_target("double-restore-2");
    backup::restore(&snap, &r1.cfg.server.data_dir).unwrap();
    backup::restore(&snap, &r2.cfg.server.data_dir).unwrap();

    let (l1, c1) = r1.open_server();
    let (l2, c2) = r2.open_server();
    let epoch1 = chorus_server::db::meta(&c1, "epoch").unwrap().unwrap();
    let branch1 = chorus_server::backup::branch(&c1).unwrap();
    let epoch2 = chorus_server::db::meta(&c2, "epoch").unwrap().unwrap();
    let branch2 = chorus_server::backup::branch(&c2).unwrap();

    assert_eq!(epoch1, format!("2-{branch1}"), "epoch must embed restored.branch (L1)");
    assert_eq!(epoch2, format!("2-{branch2}"), "epoch must embed restored.branch (L1)");
    assert_ne!(epoch1, epoch2, "restoring the same backup twice MUST produce distinct unique epochs");

    // A client at equal maxima (cursor == max_seq) carrying epoch1 connects to restore #2 (epoch2):
    // must reconcile because epoch1 != epoch2 even though cursor == max_seq!
    let scopes = vec![scope.clone()];
    let cursors = std::collections::BTreeMap::from([(scope.clone(), max_seq)]);
    let max_seqs = std::collections::BTreeMap::from([(scope, max_seq)]);
    assert!(
        chorus_server::app::should_reconcile(Some(&epoch1), &epoch2, &scopes, &cursors, &max_seqs),
        "double restore with equal maxima must force reconcile"
    );
    assert!(
        !chorus_server::app::should_reconcile(Some(&epoch2), &epoch2, &scopes, &cursors, &max_seqs),
        "matching epoch and cursor <= max_seq does not reconcile"
    );
    drop((c1, l1, c2, l2));
}

#[test]
fn fresh_client_without_epoch_and_zero_cursor_does_not_reconcile_while_positive_cursor_does() {
    let scope = format!("account:{}", uid(1));
    let scopes = vec![scope.clone()];
    let max_seqs = std::collections::BTreeMap::from([(scope.clone(), 50)]);

    // Brand-new client: epoch = None, empty cursors or cursor 0 -> does NOT reconcile.
    let empty_cursors = std::collections::BTreeMap::new();
    let zero_cursors = std::collections::BTreeMap::from([(scope.clone(), 0)]);
    assert!(!chorus_server::app::should_reconcile(None, "2-abcd", &scopes, &empty_cursors, &max_seqs));
    assert!(!chorus_server::app::should_reconcile(None, "2-abcd", &scopes, &zero_cursors, &max_seqs));

    // Unbound client with positive cursor on a retained scope (even <= max_seq): MUST reconcile!
    let pos_cursors = std::collections::BTreeMap::from([(scope.clone(), 10)]);
    assert!(chorus_server::app::should_reconcile(None, "2-abcd", &scopes, &pos_cursors, &max_seqs));

    // Existing cursor-above-maximum check still fires even with matching epoch!
    let past_cursors = std::collections::BTreeMap::from([(scope, 51)]);
    assert!(chorus_server::app::should_reconcile(Some("2-abcd"), "2-abcd", &scopes, &past_cursors, &max_seqs));
}

// ─── Step 3 named tests ──────────────────────────────────────────────────────

pub(crate) fn add_follow(conn: &Connection, follow_id: &str, follower: &str, target: &str) {
    conn.execute(
        "INSERT INTO follow(id,follower_account_id,target_account_id,status,ceiling,prefs,created_at)
         VALUES (?1,?2,?3,'active','{\"share_current_front\":true,\"switch_notifications\":true,\"delay\":{\"min_s\":0,\"max_s\":0},\"allow_now\":true,\"levels\":[\"front\",\"cocon\",\"present\"]}','{}',1000)",
        params![follow_id, follower, target],
    )
    .unwrap();
}

pub(crate) fn setup_shared_space(conn: &Connection, space_id: &str, owner: &str, other: &str) {
    conn.execute(
        "INSERT INTO space(id,kind,owner_account_id,name,created_at) VALUES (?1,'shared',?2,'S',1000)",
        params![space_id, owner],
    )
    .unwrap();
    for a in [owner, other] {
        conn.execute(
            "INSERT INTO space_member(space_id,account_id,role,joined_hlc) VALUES (?1,?2,'member','0000000001000-0000-dev')",
            params![space_id, a],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO space_sharing(space_id,account_id,fronts,fronts_delay_min) VALUES (?1,?2,1,0)",
        params![space_id, owner],
    )
    .unwrap();
}

pub(crate) fn published_body_ids(conn: &Connection, acct: &str) -> Vec<String> {
    let cur = chorus_server::fronts::current(conn, acct).unwrap();
    chorus_server::notifier::front_presence(conn, acct, cur.as_ref(), "")
        .unwrap()
        .into_iter()
        .map(|p| p.subject_id)
        .collect()
}

#[test]
fn publication_safe_fold_excludes_unconfirmed_adds_corrections_sharing_change_and_release() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("pub-safe-adds-corr");
    let (lock, conn) = env.open_server();
    let acct = uid(1);
    let follower = uid(2);
    let (s1, s2) = make_account(&conn, &acct, "alice");
    let _ = make_account(&conn, &follower, "bob");
    add_follow(&conn, &uid(3), &follower, &acct);
    let (kit, rin, moss) = (uid(10), uid(11), uid(12));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&rin, "Rin"), (&moss, "Moss")], 20);
    let now = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
    push(&conn, &s1, switch_op(&s1, 31, &kit, now + 2000), now + 2000, false);
    assert_eq!(published_body_ids(&conn, &acct), vec![kit.clone()]);

    // Unproven add of Rin -> own view shows [Kit, Rin], publication view keeps ONLY [Kit]!
    let add_rin = mk_op(
        &s2,
        32,
        "front.change",
        1,
        Some(&acct),
        0,
        json!({
            "action": "add",
            "effective_at": now + 3000,
            "entry": {"subject_type": "member", "subject_id": rin, "layer_id": "front"},
        }),
    );
    push(&conn, &s2, add_rin, now + 3000, true);
    assert_eq!(published_body_ids(&conn, &acct), vec![kit.clone()], "unproven add must not publish Rin");

    // Sharing policy refresh must NOT leak unproven Rin into follower_front_view!
    chorus_server::notifier::on_policy_change(&conn, &acct, now + 4000).unwrap();
    chorus_server::notifier::process_due(&conn, now + 100_000).unwrap();
    let view = chorus_server::notifier::follower_view(&conn, &follower, &acct)
        .unwrap()
        .map(|v| v.to_string())
        .unwrap_or_default();
    assert!(!view.contains(&rin), "policy refresh must not leak unproven Rin: {view}");

    // Unproven amend changing Kit -> Moss: fold (a) has [Kit], fold (b) has [Moss]; intersection empty!
    let target_id: String = conn
        .query_row("SELECT id FROM op WHERE kind = 'front.change' ORDER BY seq ASC LIMIT 1", [], |r| r.get(0))
        .unwrap();
    let amend = mk_op(
        &s2,
        33,
        "front.change",
        1,
        Some(&acct),
        0,
        json!({
            "action": "amend",
            "target_op_id": target_id,
            "entries": [{"subject_type": "member", "subject_id": moss, "layer_id": "front"}],
        }),
    );
    push(&conn, &s2, amend, now + 5000, true);
    assert!(published_body_ids(&conn, &acct).is_empty(), "unproven amend hides disagreement without revealing Moss");
    drop((conn, lock));
}

#[test]
fn restored_retract_or_end_never_republishes_the_old_front_server() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("pub-retract-end");
    let (lock, conn) = env.open_server();
    let acct = uid(1);
    let (s1, s2) = make_account(&conn, &acct, "alice");
    let (kit, moss) = (uid(10), uid(11));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&moss, "Moss")], 20);
    let now = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
    push(&conn, &s1, switch_op(&s1, 31, &kit, now + 2000), now + 2000, false);
    let s2_op = push(&conn, &s1, switch_op(&s1, 32, &moss, now + 3000), now + 3000, false);
    assert_eq!(published_body_ids(&conn, &acct), vec![moss.clone()]);

    // Unproven retract of s2_op -> fold (a) = [moss], fold (b) = [kit]; published = []!
    let retract =
        mk_op(&s2, 33, "front.change", 1, Some(&acct), 0, json!({"action": "retract", "target_op_id": s2_op.id}));
    push(&conn, &s2, retract, now + 4000, true);
    assert!(published_body_ids(&conn, &acct).is_empty(), "restored retract must never republish old front Kit");
    drop((conn, lock));
}

#[test]
fn restored_discard_of_a_proven_applied_switch_is_withheld_from_followers_server() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("pub-discard-proven");
    let (lock, conn) = env.open_server();
    let acct = uid(1);
    let (s1, s2) = make_account(&conn, &acct, "alice");
    let (kit, moss) = (uid(10), uid(11));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&moss, "Moss")], 20);
    let now = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
    push(&conn, &s1, switch_op(&s1, 31, &kit, now + 2000), now + 2000, false);
    let s2_op = push(&conn, &s1, switch_op(&s1, 32, &moss, now + 3000), now + 3000, false);
    assert_eq!(published_body_ids(&conn, &acct), vec![moss.clone()]);

    // Post-backup unproven discard naming proven applied s2_op.
    let disc = resolve_op(&s2, 33, &core_held::item_id(&s2_op.id, &core_held::Part::Whole), "discard");
    push(&conn, &s2, disc, now + 4000, true);
    assert!(
        published_body_ids(&conn, &acct).is_empty(),
        "unproven discard of proven applied switch must withhold it without republishing Kit"
    );
    drop((conn, lock));
}

#[test]
fn live_switch_naming_a_restored_member_publishes_it_server() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("pub-live-switch-restored");
    let (lock, conn) = env.open_server();
    let acct = uid(1);
    let (s1, s2) = make_account(&conn, &acct, "alice");
    let (kit, rin) = (uid(10), uid(11));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&rin, "Rin")], 20);
    let now = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
    push(&conn, &s1, switch_op(&s1, 31, &kit, now + 2000), now + 2000, false);
    // Unproven switch to Rin: own view shows Rin, publication view is empty!
    push(&conn, &s2, switch_op(&s2, 32, &rin, now + 3000), now + 3000, true);
    assert!(published_body_ids(&conn, &acct).is_empty());
    let own_cur = chorus_server::fronts::current(&conn, &acct).unwrap().unwrap();
    assert_eq!(own_cur.resolved[&acct].notifications[0].subject_id, rin);

    // Later LIVE switch naming Rin publishes Rin on its own authority!
    push(&conn, &s1, switch_op(&s1, 33, &rin, now + 4000), now + 4000, false);
    assert_eq!(published_body_ids(&conn, &acct), vec![rin]);
    drop((conn, lock));
}

#[test]
fn section_8_4_follower_surfaces_table_matrix() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("sec84-matrix");
    let (lock, conn) = env.open_server();
    let acct = uid(1);
    let follower = uid(2);
    let space_id = uid(3);
    let (s1, s2) = make_account(&conn, &acct, "alice");
    let _ = make_account(&conn, &follower, "bob");
    add_follow(&conn, &uid(4), &follower, &acct);
    setup_shared_space(&conn, &space_id, &acct, &follower);

    let (kit, kb, kc, rin) = (uid(10), uid(11), uid(12), uid(13));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc"), (&rin, "Rin")], 20);
    let now = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
    // Proven split of Kit -> Kb, Kc
    push(&conn, &s1, split_op(&s1, 31, &uid(31), &kit, &kb, &kc, 0), now + 2000, false);
    // Held lineage switch naming Kit (must be hidden from ALL surfaces!)
    let held_sw = push(&conn, &s1, switch_op(&s1, 32, &kit, now + 3000), now + 3000, false);
    // Unproven restored switch naming Rin (must be hidden from follower/space surfaces!)
    let _restored_sw = push(&conn, &s2, switch_op(&s2, 33, &rin, now + 4000), now + 4000, true);

    chorus_server::notifier::on_policy_change(&conn, &acct, now + 5000).unwrap();
    chorus_server::space_fronts::on_change(&conn, &acct, &Default::default(), now + 5000).unwrap();
    chorus_server::notifier::process_due(&conn, now + 200_000).unwrap();
    chorus_server::space_fronts::process_due(&conn, now + 200_000).unwrap();

    // 1. notifier::front_presence (publication choke point)
    assert!(published_body_ids(&conn, &acct).is_empty());
    // 2. follower_front_view via notifier::follower_view
    let fv = chorus_server::notifier::follower_view(&conn, &follower, &acct)
        .unwrap()
        .map(|v| v.to_string())
        .unwrap_or_default();
    assert!(!fv.contains(&kit) && !fv.contains(&rin), "follower_front_view leaked: {fv}");
    // 3. shared feeds via notifier::revealed_fronts
    let rev = chorus_server::notifier::revealed_fronts(&conn, &follower, &acct).unwrap();
    assert!(rev.is_empty(), "revealed_fronts leaked: {rev:?}");
    // 4. space_front_view via space_fronts::list
    let sf = chorus_server::space_fronts::list(&conn, &follower, &space_id).unwrap().to_string();
    assert!(!sf.contains(&kit) && !sf.contains(&rin), "space_front_view leaked: {sf}");
    // 5. fronts::purpose_members leaves out held_sw (Kit), keeps own Rin
    let pm = chorus_server::fronts::purpose_members(&conn, &acct, &space_id, "mentions", now + 5000).unwrap().unwrap();
    assert!(!pm.contains(&kit), "purpose_members leaked held Kit: {pm:?}");
    // 6. handover::body_intervals leaves out held_sw (Kit)
    let hi = chorus_server::handover::body_intervals(&conn, &acct, 0).unwrap();
    assert!(!hi.iter().any(|i| i.subject_id == kit), "handover::body_intervals leaked held Kit: {hi:?}");
    // 7. access::identity::present_pool leaves out held_sw (Kit)
    let pp = chorus_server::access::identity::present_pool(&conn, &acct, &space_id, "mentions", now + 5000).unwrap();
    if let chorus_server::access::identity::PurposePool::Current(entries) = pp {
        assert!(!entries.iter().any(|e| e.member == kit), "present_pool leaked held Kit");
    }
    // 8. ACTUAL feeds::items caller (Astra M7): posts authored by held Kit and unproven Rin must
    //    NOT match `fronting:yes` for the follower!
    for (n, mid) in [(90u64, &kit), (91u64, &rin)] {
        let post_id = uid(n);
        push(
            &conn,
            &s1,
            mk_op(
                &s1,
                n,
                "post.create",
                1,
                Some(&post_id),
                0,
                json!({
                    "text": format!("hello from {mid}"),
                    "authors": [mid],
                    "visibility": {"mode": "followers"},
                }),
            ),
            now + 6000 + (n as i64),
            false,
        );
    }
    let feed_id = uid(99);
    let ast = serde_json::to_string(&chorus_core::feed::parse("fronting:yes").unwrap()).unwrap();
    conn.execute(
        "INSERT INTO feed(id,account_id,name,query,query_ast) VALUES (?1,?2,'F','fronting:yes',?3)",
        params![feed_id, follower, ast],
    )
    .unwrap();
    let follower_principal = chorus_server::api_data::Principal::owner(&follower);
    let feed_items =
        chorus_server::feeds::items(&conn, &follower_principal, &feed_id, &chorus_server::feeds::ItemsQuery::default())
            .unwrap()
            .unwrap();
    assert!(
        feed_items["items"].as_array().unwrap().is_empty(),
        "feeds::items leaked held/unproven front via fronting:yes: {feed_items}"
    );

    // 9. ACTUAL access::blob::can_read caller (Astra M7): avatars of held Kit and unproven Rin are DENIED!
    let (kit_avatar, rin_avatar) = ("aa".repeat(32), "bb".repeat(32));
    for (hash, mid) in [(&kit_avatar, &kit), (&rin_avatar, &rin)] {
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete) VALUES (?1,16,'image/png',1000,?2,16,1)",
            params![hash, acct],
        )
        .unwrap();
        conn.execute("UPDATE member SET avatar_blob = ?1 WHERE id = ?2", params![hash, mid]).unwrap();
        assert!(
            !chorus_server::access::blob::can_read(&conn, &follower, hash, &acct).unwrap(),
            "access::blob::can_read leaked avatar of held/unproven member {mid}"
        );
    }

    // 10. ACTUAL activity::legacy_mentions_raw caller (Astra M7): held Kit is not in mention targets!
    let mentions = chorus_server::activity::legacy_mentions_raw(&conn, &acct, &space_id, now + 5000).unwrap();
    assert!(!mentions.contains(&kit), "activity::legacy_mentions_raw leaked held Kit: {mentions:?}");
    let _ = held_sw;
    drop((conn, lock));
}

#[test]
fn unproven_remap_reverse_sql_and_reference_preserve_proven_winner() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("unproven-reverse-sql-ref");
    let (lock, conn) = env.open_server();
    let acct = uid(1);
    let (s1, s2) = make_account(&conn, &acct, "alice");
    let (kit, kb, kc) = (uid(10), uid(11), uid(12));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
    let now = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
    let rm_id = uid(31);
    push(&conn, &s1, split_op(&s1, 31, &rm_id, &kit, &kb, &kc, 0), now + 2000, false);
    // Proven reversal: reversed = true (HLC n=32)
    let prov_rev = push(
        &conn,
        &s1,
        mk_op(&s1, 32, "remap.reverse", 1, Some(&rm_id), 0, json!({"reversed": true})),
        now + 3000,
        false,
    );
    // Unproven un-reversal: reversed = false (higher HLC n=33!)
    let unp_unrev = push(
        &conn,
        &s2,
        mk_op(&s2, 33, "remap.reverse", 1, Some(&rm_id), 0, json!({"reversed": false})),
        now + 4000,
        true,
    );

    // SQL `remap.reversed_op` AND `remap::load` BOTH keep the proven winner (reversed = true)!
    let sql_rev_op: Option<String> =
        conn.query_row("SELECT reversed_op FROM remap WHERE id = ?1", [&rm_id], |r| r.get(0)).unwrap();
    assert_eq!(sql_rev_op.as_deref(), Some(prov_rev.id.as_str()), "SQL remap.reversed_op must keep proven winner");
    let loaded = chorus_server::remap::load(&conn, &acct).unwrap();
    assert!(loaded.remaps[0].reversed, "remap::load must keep proven reversed=true");

    // Reference `World::from_log_with_evidence` agrees!
    let all_ops = chorus_server::oplog::scope_after(&conn, &format!("account:{acct}"), 0, 10_000).unwrap();
    let mut facts = chorus_core::access::reference::Facts::default();
    facts.accounts.insert(
        acct.clone(),
        chorus_core::access::reference::AccountRecord {
            id: acct.clone(),
            kind: "person".into(),
            exists: true,
            ..Default::default()
        },
    );
    let held_in = chorus_core::access::reference::HeldInputs {
        ident3_enabled: true,
        unproven: [unp_unrev.id.clone()].into_iter().collect(),
        ..Default::default()
    };
    let world = chorus_core::access::reference::World::from_log_with_evidence(&all_ops, &facts, &held_in);
    assert!(
        world.identity_configs[&acct].lineage.remaps[0].reversed,
        "World::from_log_with_evidence must preserve proven reversed=true winner"
    );

    // Entering `apply` activates unp_unrev -> SQL and remap::load flip to reversed = false!
    let item = core_held::item_id(&unp_unrev.id, &core_held::Part::Restored);
    push(&conn, &s1, resolve_op(&s1, 34, &item, "apply"), now + 5000, false);
    assert!(!chorus_server::remap::load(&conn, &acct).unwrap().remaps[0].reversed);
    let sql_rev_at_apply: Option<i64> =
        conn.query_row("SELECT reversed_at FROM remap WHERE id = ?1", [&rm_id], |r| r.get(0)).unwrap();
    assert!(sql_rev_at_apply.is_none(), "entering apply clears reversed_at");

    // Leaving `apply` (discard) reverts SQL and remap::load back to proven winner (reversed = true)!
    push(&conn, &s1, resolve_op(&s1, 35, &item, "discard"), now + 6000, false);
    assert!(chorus_server::remap::load(&conn, &acct).unwrap().remaps[0].reversed);
    let sql_rev_op_after: Option<String> =
        conn.query_row("SELECT reversed_op FROM remap WHERE id = ?1", [&rm_id], |r| r.get(0)).unwrap();
    assert_eq!(sql_rev_op_after.as_deref(), Some(prov_rev.id.as_str()), "leaving apply restores proven winner in SQL");
    drop((conn, lock));
}

#[test]
fn released_cause_timing_noop_space_status_idempotence() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("released-cause-hooks");
    let (lock, conn) = env.open_server();
    let acct = uid(1);
    let follower = uid(2);
    let space_id = uid(3);
    let (s1, _s2) = make_account(&conn, &acct, "alice");
    let _ = make_account(&conn, &follower, "bob");
    add_follow(&conn, &uid(4), &follower, &acct);
    setup_shared_space(&conn, &space_id, &acct, &follower);
    let (kit, kb, kc) = (uid(10), uid(11), uid(12));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
    let now = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), now + 1000, false);
    push(&conn, &s1, split_op(&s1, 31, &uid(31), &kit, &kb, &kc, 0), now + 2000, false);

    // Silent switch naming Kit -> held #lineage at ingest -> fires ZERO follower/space/own notifications!
    let silent_sw = mk_op(
        &s1,
        32,
        "front.change",
        1,
        Some(&acct),
        0,
        json!({
            "action": "switch",
            "effective_at": now + 3000,
            "notify": "silent",
            "entries": [{"subject_type": "member", "subject_id": kit, "layer_id": "front"}],
        }),
    );
    let held_sw = push(&conn, &s1, silent_sw, now + 3000, false);
    let lineage_item = core_held::item_id(&held_sw.id, &core_held::Part::Lineage);
    let notif_count =
        |c: &Connection| -> i64 { c.query_row("SELECT count(*) FROM notification", [], |r| r.get(0)).unwrap() };
    assert_eq!(notif_count(&conn), 0, "held switch must queue no notifications");

    // Unselected replacement carrying `replaces`: must fire ZERO hooks on its own!
    let rep = mk_op(
        &s1,
        33,
        "front.change",
        2,
        Some(&acct),
        0,
        json!({
            "action": "switch",
            "history_only": true,
            "effective_at": now + 3000,
            "entries": [{"subject_type": "member", "subject_id": kb, "layer_id": "front"}],
            "replaces": [lineage_item],
        }),
    );
    let rep_op = push(&conn, &s1, rep, now + 4000, false);
    assert_eq!(notif_count(&conn), 0, "unselected replacement must fire no hooks");
    let sf_before: Option<String> = conn
        .query_row(
            "SELECT pending FROM space_front_view WHERE space_id = ?1 AND account_id = ?2",
            params![space_id, acct],
            |r| r.get(0),
        )
        .unwrap_or(None);
    assert!(sf_before.is_none(), "unselected replacement must not queue space_front_view");

    // No-op / hold resolution fires ZERO hooks!
    push(&conn, &s1, resolve_op(&s1, 34, &lineage_item, "hold"), now + 5000, false);
    assert_eq!(notif_count(&conn), 0, "hold resolution is a no-op and fires no hooks");

    // Placing via `replaced` releases the silent switch at acceptance_time = now + 60_000:
    // - space status is scheduled from resolution acceptance (now + 60_000 + settle), NOT target's old time (now + 3000)!
    // - follower notification retains target's `silent` constraint (no push/ping notification)!
    let accept_at = now + 60_000;
    let mut place = resolve_op(&s1, 35, &lineage_item, "replaced");
    place.payload["by"] = json!([rep_op.id]);
    let place_op = push(&conn, &s1, place.clone(), accept_at, false);

    let space_due: i64 = conn
        .query_row(
            "SELECT due_at FROM space_front_view WHERE space_id = ?1 AND account_id = ?2",
            params![space_id, acct],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        space_due >= accept_at + chorus_core::notify::DEFAULT_SETTLE_MS,
        "space status must schedule from resolution acceptance ({accept_at}), got {space_due}"
    );
    // Duplicate retry of the resolution is idempotent (no duplicate notifications or space due reset).
    let (ack_dup, new_dup) = ingest::accept(&conn, &s1, place_op, accept_at + 5000, false).unwrap();
    assert!(ack_dup.error.is_none() && new_dup.is_none());
    let space_due_after: i64 = conn
        .query_row(
            "SELECT due_at FROM space_front_view WHERE space_id = ?1 AND account_id = ?2",
            params![space_id, acct],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(space_due_after, space_due, "duplicate resolution retry must be idempotent");
    drop((conn, lock));
}

// ─── Round 2 review tests (D-546, Opus H1/H2/M3, Astra H4/H5/M9) ─────────────

pub(crate) fn own_body_ids(conn: &Connection, acct: &str) -> Vec<String> {
    chorus_server::fronts::current(conn, acct)
        .unwrap()
        .and_then(|c| c.resolved.get(acct).map(|f| f.notifications.iter().map(|e| e.subject_id.clone()).collect()))
        .unwrap_or_default()
}

#[test]
fn d546_unrelated_purged_pref_and_pre0049_tombstone_do_not_quarantine_and_repair_clears_quarantine() {
    let env = Env::new("d546-pref-repair");
    let acct = uid(1);
    let now = 1_795_000_100_000i64;
    let (kit, rin) = (uid(10), uid(11));

    // Phase 1: cap OFF — purge an unrelated pref ("theme") + plant a pre-0049 bare pref tombstone.
    {
        let _off = held::disable_ident3_for_test();
        let (_l, mut conn) = env.open_server();
        let (s1, _) = make_account(&conn, &acct, "alice");
        seed_members(&conn, &s1, &[(&kit, "Kit"), (&rin, "Rin")], 20);
        let theme = push(
            &conn,
            &s1,
            mk_op(&s1, 25, "pref.set", 1, None, 0, json!({"device": "", "key": "theme", "value": "dark"})),
            now,
            false,
        );
        let pre0049 = push(
            &conn,
            &s1,
            mk_op(&s1, 26, "pref.set", 1, None, 0, json!({"device": "", "key": "density", "value": "cozy"})),
            now + 500,
            false,
        );
        push(&conn, &s1, switch_op(&s1, 31, &kit, now + 2000), now + 2000, false);
        purge::run(&env.cfg, &mut conn, &purge::Target::Op(theme.id.clone()), "d546-theme").unwrap();
        let tomb: String = conn.query_row("SELECT payload FROM op WHERE id = ?1", [&theme.id], |r| r.get(0)).unwrap();
        let tomb_v: Value = serde_json::from_str(&tomb).unwrap();
        assert_eq!(tomb_v["purged"], json!(true));
        assert_eq!(tomb_v["key"], json!("theme"), "D-546: pref.set tombstone keeps key name only");
        assert!(tomb_v.get("value").is_none(), "D-546: pref.set tombstone strips value");
        // Simulate a real pre-0049 purge (projected `pref` row erased, bare tombstone without `key`).
        purge::run(&env.cfg, &mut conn, &purge::Target::Op(pre0049.id.clone()), "d546-pre0049").unwrap();
        conn.execute("UPDATE op SET payload = '{\"purged\":true}' WHERE id = ?1", [&pre0049.id]).unwrap();
    }

    // Phase 2: cap ON — neither the purged "theme" pref nor the bare pre-0049 tombstone quarantines!
    let _g = held::enable_ident3_for_test();
    {
        let (_l, conn) = env.open_server();
        assert!(!is_quarantined(&conn, &acct), "D-546: unrelated/pre-0049 purged prefs must not quarantine");
        assert!(held::load_ledger(&conn, &acct).unwrap().is_none(), "a read finds held review simply off");
        assert_eq!(own_body_ids(&conn, &acct), vec![kit.clone()]);

        // Now enable holds_on, switch to Kit, and corrupt checkpoint to trigger quarantine.
        let s1 = Session {
            account_id: acct.clone(),
            device_id: "dev1-alice".into(),
            sample: ClockSample { server_time: now, mono: None, boot_id: None, offset_ms: 0 },
            caps: vec![
                chorus_core::sync::CAP_IDENT2.into(),
                chorus_core::sync::CAP_IDENT3.into(),
                chorus_core::sync::CAP_IDENT4.into(),
            ],
        };
        push(&conn, &s1, holds_on_op(&s1, 35), now + 3000, false);
        assert!(!is_quarantined(&conn, &acct), "the first turn-on is not taken for a lost one");
        conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash = 'corrupt' WHERE account_id = ?1", [&acct])
            .unwrap();
        // Record a new live switch while corrupt -> quarantines sticky, owner still sees it privately,
        // followers/spaces see nothing uncertain!
        push(&conn, &s1, switch_op(&s1, 40, &rin, now + 4000), now + 4000, false);
        assert!(is_quarantined(&conn, &acct));
        assert_eq!(own_body_ids(&conn, &acct), vec![rin.clone()], "D-546: owner still sees new private switches");
        assert!(published_body_ids(&conn, &acct).is_empty(), "D-546: followers/spaces see nothing uncertain");
    }

    // Phase 3: offline operator repair (`held::repair_account`) clears quarantine, raises erase fence,
    // restores publication, and makes subsequent backup verification succeed.
    {
        let conn = chorus_server::open_for_cli(&env.cfg).unwrap();
        let report = held::repair_account(&conn, &acct).unwrap();
        assert!(report.repaired);
        assert!(report.fence_seq > 0);
        assert!(!is_quarantined(&conn, &acct), "repair clears quarantine");
        assert_eq!(own_body_ids(&conn, &acct), vec![rin.clone()]);
        assert_eq!(published_body_ids(&conn, &acct), vec![rin.clone()]);
        // Idempotent second call is a no-op.
        let second = held::repair_account(&conn, &acct).unwrap();
        assert!(!second.repaired);
    }
    let snap = backup::create(&env.cfg, None).unwrap();
    backup::check_restorable(&snap, &env.root).unwrap();
}

#[test]
fn apply_late_remap_then_backup_verifies_cleanly() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("h1-late-remap-backup");
    let acct = uid(1);
    let (kit, kb, kc) = (uid(10), uid(11), uid(12));
    let now = 1_795_000_100_000i64;
    {
        let (_l, conn) = env.open_server();
        let (s1, s2) = make_account(&conn, &acct, "alice");
        seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
        push(&conn, &s1, holds_on_op(&s1, 30), now, false);
        let sw = push(&conn, &s1, switch_op(&s1, 31, &kit, now + 1000), now + 1000, false);
        let rm = push(&conn, &s2, split_op(&s2, 32, &uid(50), &kit, &kb, &kc, 0), now + 2000, false);
        push(
            &conn,
            &s1,
            resolve_op(&s1, 33, &core_held::item_id(&rm.id, &core_held::Part::Whole), "apply"),
            now + 3000,
            false,
        );
        let applied: i64 =
            conn.query_row("SELECT applied FROM front_held WHERE op_id = ?1", [&sw.id], |r| r.get(0)).unwrap();
        assert_eq!(applied, 1, "Opus H1: switch that folded before late remap must keep applied = 1");
        held::verify_for_backup(&conn, &conn).unwrap();
    }
    let snap = backup::create(&env.cfg, None).unwrap();
    backup::check_restorable(&snap, &env.root).unwrap();
}

#[test]
fn turn_on_holds_then_backup_verifies_cleanly() {
    let _g = held::enable_ident3_for_test();
    for later_switch in [false, true] {
        let env = Env::new(&format!("h2-turnon-{later_switch}"));
        let acct = uid(1);
        let kit = uid(10);
        let now = 1_795_000_100_000i64;
        {
            let (_l, conn) = env.open_server();
            let (s1, _) = make_account(&conn, &acct, "alice");
            seed_members(&conn, &s1, &[(&kit, "Kit")], 20);
            push(&conn, &s1, switch_op(&s1, 31, &kit, now), now, false);
            push(&conn, &s1, holds_on_op(&s1, 32), now + 1000, false);
            if later_switch {
                push(&conn, &s1, switch_op(&s1, 33, &kit, now + 5000), now + 5000, false);
            }
        }
        let snap = backup::create(&env.cfg, None).unwrap();
        backup::check_restorable(&snap, &env.root).unwrap();
    }
}

#[test]
fn import_with_holds_on_matches_rebuild_and_backup() {
    let _g = held::enable_ident3_for_test();
    let src = Env::new("h2-h4-import-src");
    let acct = uid(1);
    let (kit, kb, kc, rin) = (uid(10), uid(11), uid(12), uid(13));
    let now = 1_795_000_100_000i64;
    let zip = {
        let (_l, conn) = src.open_server();
        let (s1, _) = make_account(&conn, &acct, "alice");
        seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc"), (&rin, "Rin")], 20);
        push(&conn, &s1, switch_op(&s1, 31, &kb, now + 500), now + 500, false);
        push(&conn, &s1, holds_on_op(&s1, 32), now + 1000, false);
        push(&conn, &s1, switch_op(&s1, 33, &rin, now + 2000), now + 2000, false);
        chorus_server::export_job::build(&src.cfg, &conn, "job1", &acct, now + 3000, &mut |_| true).unwrap();
        chorus_server::export_job::dir(&src.cfg).join("job1.zip")
    };

    let dst = Env::new("h2-h4-import-dst");
    {
        let (_l, mut conn) = dst.open_server();
        chorus_server::import::import_account(&dst.cfg, &mut conn, &zip, &Default::default(), now + 4000).unwrap();
        assert!(!is_quarantined(&conn, &acct), "Astra H4: import must never commit a temporary quarantine");
        assert_eq!(own_body_ids(&conn, &acct), vec![rin.clone()], "own view keeps imported front history");
        assert!(
            published_body_ids(&conn, &acct).is_empty(),
            "imported unproven switch stays private until live switch"
        );

        let before_cache: String = conn
            .query_row(
                "SELECT projection || '|' || append_guard FROM front_system_cache WHERE account_id = ?1",
                [&acct],
                |r| r.get(0),
            )
            .unwrap();
        project::rebuild(&mut conn).unwrap();
        let after_cache: String = conn
            .query_row(
                "SELECT projection || '|' || append_guard FROM front_system_cache WHERE account_id = ?1",
                [&acct],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(before_cache, after_cache, "Opus H2 / Astra H4: imported projections must match rebuild");
    }
    let snap = backup::create(&dst.cfg, None).unwrap();
    backup::check_restorable(&snap, &dst.root).unwrap();
}

#[test]
fn repeated_activation_during_quarantine_exposes_nothing() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("astra-h5-repeated-act");
    let acct = uid(1);
    let follower = uid(2);
    let (kit, kb, kc, rin) = (uid(10), uid(11), uid(12), uid(13));
    let now = 1_795_000_100_000i64;
    let rm_id = uid(40);
    {
        let (_l, conn) = env.open_server();
        let (s1, s2) = make_account(&conn, &acct, "alice");
        let _ = make_account(&conn, &follower, "bob");
        add_follow(&conn, &uid(4), &follower, &acct);
        seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc"), (&rin, "Rin")], 20);
        // Restored activation -> remap + reversal + switch -> repeated live activation!
        push(&conn, &s2, holds_on_op(&s2, 30), now + 1000, true);
        push(&conn, &s2, split_op(&s2, 31, &rm_id, &kit, &kb, &kc, 0), now + 2000, true);
        push(
            &conn,
            &s2,
            mk_op(&s2, 32, "remap.reverse", 1, Some(&rm_id), 0, json!({"reversed": true})),
            now + 3000,
            true,
        );
        push(&conn, &s1, switch_op(&s1, 33, &kit, now + 4000), now + 4000, false);
        // a live split of someone else: nothing but the untrusted first activation makes it uncertain
        push(&conn, &s1, split_op(&s1, 35, &uid(41), &rin, &kb, &kc, 0), now + 4500, false);
        assert_eq!(chorus_server::remap::load(&conn, &acct).unwrap().remaps.len(), 1, "the live split applies");
        push(&conn, &s1, holds_on_op(&s1, 34), now + 5000, false);
        // Lose checkpoint!
        conn.execute("DELETE FROM identity_ledger_checkpoint WHERE account_id = ?1", [&acct]).unwrap();
    }
    let (_l, conn) = env.open_server();
    assert!(is_quarantined(&conn, &acct), "missing checkpoint quarantines account");
    let lineage = chorus_server::remap::load(&conn, &acct).unwrap();
    assert!(lineage.remaps.is_empty(), "Astra H5: repeated live activation must not expose uncertain remap");
    assert!(published_body_ids(&conn, &acct).is_empty(), "Astra H5: followers see nothing uncertain during quarantine");
    assert_eq!(own_body_ids(&conn, &acct), vec![kit], "D-546: owner keeps seeing own front history");
}

#[test]
fn incremental_vs_replay_randomized_fuzz() {
    let _g = held::enable_ident3_for_test();
    for seed in 1u64..=60 {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut r = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 11) % n
        };
        let env = Env::new(&format!("fuzz-{seed}"));
        let (_l, mut conn) = env.open_server();
        let acct = uid(1);
        let (s1, s2) = make_account(&conn, &acct, "alice");
        let ms: Vec<String> = (10..15).map(uid).collect();
        let pairs: Vec<(&str, &str)> = ms.iter().map(|m| (m.as_str(), "M")).collect();
        seed_members(&conn, &s1, &pairs, 20);
        let base = 1_795_000_100_000i64;
        let (mut fronts, mut remaps): (Vec<String>, Vec<String>) = Default::default();
        let mut items: Vec<String> = Vec::new();
        let on_at = r(4);
        for i in 0..14u64 {
            let n = 100 + (i * 7 + r(5));
            let now = base + (i as i64) * 5000;
            let restore = r(3) == 0;
            let s = if r(2) == 0 { &s1 } else { &s2 };
            let mut op = if i == on_at {
                holds_on_op(s, n)
            } else {
                match r(10) {
                    0..=2 => switch_op(s, n, &ms[r(5) as usize], now - (r(4) as i64) * 4000),
                    3 | 4 => {
                        let a = r(5) as usize;
                        split_op(s, n, &uid(1000 + i), &ms[a], &ms[(a + 1) % 5], &ms[(a + 2) % 5], r(40) as i64)
                    }
                    5 if !remaps.is_empty() => mk_op(
                        s,
                        n,
                        "remap.reverse",
                        1,
                        Some(&remaps[r(remaps.len() as u64) as usize]),
                        0,
                        json!({"reversed": r(3) != 0}),
                    ),
                    6 if !fronts.is_empty() => mk_op(
                        s,
                        n,
                        "front.change",
                        1,
                        Some(&acct),
                        0,
                        json!({
                            "action": if r(3) == 0 { "unretract" } else { "retract" },
                            "target_op_id": fronts[r(fronts.len() as u64) as usize],
                        }),
                    ),
                    _ if !items.is_empty() => resolve_op(
                        s,
                        n,
                        &items[r(items.len() as u64) as usize],
                        ["apply", "discard", "hold"][r(3) as usize],
                    ),
                    _ => switch_op(s, n, &ms[r(5) as usize], now),
                }
            };
            op.hlc = Hlc::new(1_795_000_000_000 + r(200) * 1000, r(3) as u16, 1);
            op.id = new_id(1_795_000_000_000 + n, [i as u8 + 1; 10]);
            if restore {
                op.account_id = Some(acct.clone());
                op.occurred_at = Some(op.device_at);
                op.received_at = Some(op.device_at);
            }
            let id = op.id.clone();
            let kind = op.kind.clone();
            let ent = op.entity_id.clone();
            let Ok((_, Some(_))) = ingest::accept(&conn, s, op, now, restore) else { continue };
            if kind == "front.change" {
                fronts.push(id.clone());
            }
            if kind == "remap.create" {
                remaps.push(ent.unwrap());
            }
            if kind == "front.change" || kind.starts_with("remap.") {
                for p in [core_held::Part::Whole, core_held::Part::Lineage, core_held::Part::Restored] {
                    items.push(core_held::item_id(&id, &p));
                }
            }
        }
        assert!(!is_quarantined(&conn, &acct), "seed {seed}: unexpected live quarantine");
        held::verify_for_backup(&conn, &conn)
            .unwrap_or_else(|e| panic!("seed {seed}: verify_for_backup mismatch: {e}"));
        let snap = |c: &Connection| -> (String, String, Vec<String>) {
            let held_rows: String = c
                .prepare("SELECT item_id || ':' || applied || ':' || coalesce(resolution,'') FROM front_held ORDER BY item_id")
                .unwrap()
                .query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect::<Vec<_>>()
                .join(",");
            let cache: String = c
                .query_row(
                    "SELECT coalesce(projection || '|' || append_guard, '') FROM front_system_cache WHERE account_id = ?1",
                    [&acct],
                    |r| r.get(0),
                )
                .unwrap_or_default();
            (held_rows, cache, own_body_ids(c, &acct))
        };
        let before = snap(&conn);
        project::rebuild(&mut conn).unwrap();
        let after = snap(&conn);
        assert_eq!(before, after, "seed {seed}: live state must match rebuild");
        if let Ok(victim) = conn.query_row::<String, _, _>(
            "SELECT id FROM op WHERE kind LIKE 'front.%' OR kind LIKE 'remap.%' ORDER BY substr(hlc, 8) LIMIT 1",
            [],
            |r| r.get(0),
        ) {
            purge::run(&env.cfg, &mut conn, &purge::Target::Op(victim.clone()), "fuzz-purge").unwrap();
            assert!(!is_quarantined(&conn, &acct), "seed {seed}: unexpected quarantine after purging {victim}");
            held::verify_for_backup(&conn, &conn)
                .unwrap_or_else(|e| panic!("seed {seed}: verify_for_backup after purge {victim}: {e}"));
        }
    }
}

// ─── Round 2 review tests (Privacy: Opus H3/H4/M1/L1, Astra H1/H2/H3; Cap-off: M2/M4/Astra M6) ──

#[test]
fn live_amend_placed_delivery_live_discard_and_restored_discard_privacy() {
    let _g = held::enable_ident3_for_test();
    // Part 1 (Opus H3): live amend Kit -> Rin with holds ON updates follower view (never leaves stale Kit).
    {
        let env = Env::new("r2-live-amend");
        let (_l, conn) = env.open_server();
        let (acct, follower) = (uid(1), uid(2));
        let (s1, _) = make_account(&conn, &acct, "alice");
        let _ = make_account(&conn, &follower, "bob");
        add_follow(&conn, &uid(4), &follower, &acct);
        let (kit, rin) = (uid(10), uid(11));
        seed_members(&conn, &s1, &[(&kit, "Kit"), (&rin, "Rin")], 20);
        let t = 1_795_000_100_000i64;
        push(&conn, &s1, holds_on_op(&s1, 30), t, false);
        let sw = push(&conn, &s1, switch_op(&s1, 31, &kit, t), t, false);
        chorus_server::notifier::process_due(&conn, t + 500_000).unwrap();
        let before_fv = chorus_server::notifier::follower_view(&conn, &follower, &acct).unwrap().unwrap().to_string();
        assert!(before_fv.contains(&kit), "precondition: follower sees Kit");

        let amend = mk_op(
            &s1,
            33,
            "front.change",
            1,
            Some(&acct),
            0,
            json!({
                "action": "amend",
                "target_op_id": sw.id,
                "entries": [{"subject_type": "member", "subject_id": rin, "layer_id": "front"}],
            }),
        );
        push(&conn, &s1, amend, t + 600_000, false);
        chorus_server::notifier::process_due(&conn, t + 9_000_000).unwrap();
        let after_fv = chorus_server::notifier::follower_view(&conn, &follower, &acct).unwrap().unwrap().to_string();
        assert!(
            !after_fv.contains(&kit),
            "Opus H3: live amend Kit->Rin must not leave stale Kit in follower view: {after_fv}"
        );
    }

    // Part 2 (Opus H3/H4/M1 + Astra H3): placed switch reaches followers (direct Body + followed
    // named front) AND space; live discard withdraws from both without pinging; restored discard
    // withdraws from both without republishing old front.
    for restored_discard in [false, true] {
        let env = Env::new(&format!("r2-placed-discard-{restored_discard}"));
        let (_l, conn) = env.open_server();
        let (acct, follower, space_id) = (uid(1), uid(2), uid(3));
        let fid = uid(5);
        let (s1, s2) = make_account(&conn, &acct, "alice");
        let _ = make_account(&conn, &follower, "bob");
        // Follow grants Body + named front `fid` that follows Body.
        conn.execute(
            "INSERT INTO follow(id,follower_account_id,target_account_id,status,ceiling,prefs,created_at)
             VALUES (?1,?2,?3,'active',?4,'{}',1000)",
            params![
                uid(4),
                follower,
                acct,
                json!({
                    "share_current_front": true,
                    "switch_notifications": true,
                    "delay": {"min_s": 0, "max_s": 0},
                    "allow_now": true,
                    "levels": ["front", "cocon", "present"],
                    "fronts": [fid],
                })
                .to_string(),
            ],
        )
        .unwrap();
        setup_shared_space(&conn, &space_id, &acct, &follower);
        let (kit, kb, kc, rin) = (uid(10), uid(11), uid(12), uid(13));
        seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc"), (&rin, "Rin")], 20);
        let mut t = 1_795_000_100_000i64;
        push(&conn, &s1, holds_on_op(&s1, 30), t, false);
        push(
            &conn,
            &s1,
            mk_op(
                &s1,
                31,
                "front.define",
                1,
                Some(&fid),
                0,
                json!({"name": "Mirror", "follow_source": acct, "notification_layers": ["front"]}),
            ),
            t,
            false,
        );
        push(&conn, &s1, switch_op(&s1, 32, &rin, t), t, false);
        t += 500_000;
        chorus_server::notifier::process_due(&conn, t).unwrap();
        chorus_server::space_fronts::process_due(&conn, t).unwrap();

        t += 100_000;
        push(&conn, &s1, split_op(&s1, 33, &uid(33), &kit, &kb, &kc, 0), t, false);
        let held_sw = push(&conn, &s1, switch_op(&s1, 34, &kit, t), t, false);
        let item = core_held::item_id(&held_sw.id, &core_held::Part::Lineage);
        let rep = push(
            &conn,
            &s1,
            mk_op(
                &s1,
                35,
                "front.change",
                2,
                Some(&acct),
                0,
                json!({
                    "action": "switch",
                    "history_only": true,
                    "effective_at": t,
                    "entries": [{"subject_type": "member", "subject_id": kb, "layer_id": "front"}],
                    "replaces": [item],
                }),
            ),
            t + 2000,
            false,
        );
        let mut place = resolve_op(&s1, 36, &item, "replaced");
        place.payload["by"] = json!([rep.id]);
        push(&conn, &s1, place, t + 2000, false);

        let queued_before_due: i64 = conn
            .query_row(
                "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND delivered_at IS NULL AND cancelled_at IS NULL",
                [&follower],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            queued_before_due >= 2,
            "Opus H3 / Astra H3: placed switch must queue notifications for Body and followed front, got {queued_before_due}"
        );

        t += 1_000_000;
        chorus_server::notifier::process_due(&conn, t).unwrap();
        chorus_server::space_fronts::process_due(&conn, t).unwrap();
        let fv_body = chorus_server::notifier::follower_view(&conn, &follower, &acct).unwrap().unwrap().to_string();
        let sf = chorus_server::space_fronts::list(&conn, &follower, &space_id).unwrap().to_string();
        assert!(fv_body.contains(&kb), "Opus H3: follower must see placed Kb: {fv_body}");
        assert!(sf.contains(&kb), "space must see placed Kb: {sf}");
        let mirror_entries: String = conn
            .query_row(
                "SELECT entries FROM follower_front_view WHERE follower_account_id = ?1 AND target_account_id = ?2 AND front_id = ?3",
                params![follower, acct, fid],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            mirror_entries.contains(&kb),
            "Astra H3: followed named front must also receive placed Kb: {mirror_entries}"
        );

        // Now discard the placed switch (live vs restored)!
        let disc_sess = if restored_discard { &s2 } else { &s1 };
        push(&conn, disc_sess, resolve_op(disc_sess, 40, &item, "discard"), t + 1000, restored_discard);
        t += 1_000_000;
        chorus_server::notifier::process_due(&conn, t).unwrap();
        chorus_server::space_fronts::process_due(&conn, t).unwrap();
        let fv_after = chorus_server::notifier::follower_view(&conn, &follower, &acct).unwrap().unwrap().to_string();
        let sf_after = chorus_server::space_fronts::list(&conn, &follower, &space_id).unwrap().to_string();
        assert!(
            !fv_after.contains(&kb),
            "Opus H4/M1 (restored={restored_discard}): follower must withdraw Kb: {fv_after}"
        );
        assert!(
            !sf_after.contains(&kb),
            "Opus H4/M1 (restored={restored_discard}): space must withdraw Kb: {sf_after}"
        );
        if restored_discard {
            assert!(!fv_after.contains(&rin), "Opus M1: restored discard must not republish old front Rin: {fv_after}");
            assert!(
                !sf_after.contains(&rin),
                "Opus M1: restored discard must not republish old front Rin in space: {sf_after}"
            );
        }
    }
}

#[test]
fn queued_reveal_cancelled_by_restored_retract_discard_or_quarantine() {
    let _g = held::enable_ident3_for_test();
    for mode in ["retract", "discard", "quarantine"] {
        let env = Env::new(&format!("astra-h1-{mode}"));
        let (_l, conn) = env.open_server();
        let (acct, follower, space_id) = (uid(1), uid(2), uid(3));
        let (s1, s2) = make_account(&conn, &acct, "alice");
        let _ = make_account(&conn, &follower, "bob");
        // Follow with 10-minute delay so the switch sits pending in BOTH queues.
        conn.execute(
            "INSERT INTO follow(id,follower_account_id,target_account_id,status,ceiling,prefs,created_at)
             VALUES (?1,?2,?3,'active','{\"share_current_front\":true,\"switch_notifications\":true,\"delay\":{\"min_s\":600,\"max_s\":600},\"allow_now\":false,\"levels\":[\"front\"]}','{}',1000)",
            params![uid(4), follower, acct],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO space(id,kind,owner_account_id,name,created_at) VALUES (?1,'shared','S',?2,1000)",
            params![space_id, acct],
        )
        .unwrap();
        for a in [&acct, &follower] {
            conn.execute(
                "INSERT INTO space_member(space_id,account_id,role,joined_hlc) VALUES (?1,?2,'member','0000000001000-0000-dev')",
                params![space_id, a],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO space_sharing(space_id,account_id,fronts,fronts_delay_min) VALUES (?1,?2,1,10)",
            params![space_id, acct],
        )
        .unwrap();

        let kit = uid(10);
        seed_members(&conn, &s1, &[(&kit, "Kit")], 20);
        let t = 1_795_000_100_000i64;
        push(&conn, &s1, holds_on_op(&s1, 30), t, false);
        let sw = push(&conn, &s1, switch_op(&s1, 31, &kit, t + 1000), t + 1000, false);

        // Positive assertion: BOTH queues have pending Kit before the restriction!
        let pend_notif: i64 = conn
            .query_row(
                "SELECT count(*) FROM notification WHERE recipient_account_id = ?1 AND delivered_at IS NULL AND cancelled_at IS NULL",
                [&follower],
                |r| r.get(0),
            )
            .unwrap();
        let pend_space: Option<String> = conn
            .query_row(
                "SELECT pending FROM space_front_view WHERE space_id = ?1 AND account_id = ?2",
                params![space_id, acct],
                |r| r.get(0),
            )
            .unwrap();
        assert!(pend_notif > 0, "{mode}: precondition failed, expected pending notification");
        assert!(
            pend_space.as_deref().unwrap_or("").contains(&kit),
            "{mode}: precondition failed, expected pending space view"
        );

        // Trigger the restriction BEFORE due_at!
        match mode {
            "retract" => {
                let ret = mk_op(
                    &s2,
                    32,
                    "front.change",
                    1,
                    Some(&acct),
                    0,
                    json!({"action": "retract", "target_op_id": sw.id}),
                );
                push(&conn, &s2, ret, t + 5000, true);
            }
            "discard" => {
                let disc = resolve_op(&s2, 32, &core_held::item_id(&sw.id, &core_held::Part::Whole), "discard");
                push(&conn, &s2, disc, t + 5000, true);
            }
            "quarantine" => {
                conn.execute(
                    "UPDATE identity_ledger_checkpoint SET integrity_hash = 'corrupt' WHERE account_id = ?1",
                    [&acct],
                )
                .unwrap();
                assert!(held::validate_account(&conn, &acct).unwrap());
            }
            _ => unreachable!(),
        }

        // Advance past due_at and run both delivery processors!
        chorus_server::notifier::process_due(&conn, t + 3_600_000).unwrap();
        chorus_server::space_fronts::process_due(&conn, t + 3_600_000).unwrap();
        let fv = chorus_server::notifier::follower_view(&conn, &follower, &acct)
            .unwrap()
            .map(|v| v.to_string())
            .unwrap_or_default();
        let sf = chorus_server::space_fronts::list(&conn, &follower, &space_id).unwrap().to_string();
        assert!(!fv.contains(&kit), "Astra H1 ({mode}): queued reveal leaked Kit to follower: {fv}");
        assert!(!sf.contains(&kit), "Astra H1 ({mode}): queued reveal leaked Kit to space: {sf}");
    }
}

#[test]
fn restored_front_rename_does_not_leak_to_notification_or_follower_view() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("astra-h2-rename");
    let (_l, conn) = env.open_server();
    let (acct, follower) = (uid(1), uid(2));
    let fid = uid(5);
    let (s1, s2) = make_account(&conn, &acct, "alice");
    let _ = make_account(&conn, &follower, "bob");
    conn.execute(
        "INSERT INTO follow(id,follower_account_id,target_account_id,status,ceiling,prefs,created_at)
         VALUES (?1,?2,?3,'active',?4,'{}',1000)",
        params![
            uid(4),
            follower,
            acct,
            json!({
                "share_current_front": true,
                "switch_notifications": true,
                "delay": {"min_s": 0, "max_s": 0},
                "allow_now": true,
                "levels": ["front"],
                "fronts": [fid],
            })
            .to_string(),
        ],
    )
    .unwrap();
    let kit = uid(10);
    seed_members(&conn, &s1, &[(&kit, "Kit")], 20);
    let t = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), t, false);
    push(
        &conn,
        &s1,
        mk_op(&s1, 31, "front.define", 1, Some(&fid), 0, json!({"name": "Work", "notification_layers": ["front"]})),
        t + 1000,
        false,
    );
    // Restored (unproven) rename of the granted front!
    push(&conn, &s2, mk_op(&s2, 32, "front.define", 1, Some(&fid), 0, json!({"name": "SecretName"})), t + 2000, true);
    // Live switch on `fid` — presence agrees on Kit, but front name disagrees!
    push(
        &conn,
        &s1,
        mk_op(
            &s1,
            33,
            "front.change",
            1,
            Some(&fid),
            0,
            json!({
                "action": "switch",
                "effective_at": t + 3000,
                "entries": [{"subject_type": "member", "subject_id": kit, "layer_id": "front"}],
            }),
        ),
        t + 3000,
        false,
    );
    chorus_server::notifier::process_due(&conn, t + 500_000).unwrap();

    let notifs: Vec<String> = conn
        .prepare("SELECT payload FROM notification WHERE recipient_account_id = ?1")
        .unwrap()
        .query_map([&follower], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for p in &notifs {
        assert!(!p.contains("SecretName"), "Astra H2: unproven front rename leaked into notification payload: {p}");
    }
    let fv_row: Option<String> = conn
        .query_row(
            "SELECT coalesce(front_name, '') FROM follower_front_view WHERE follower_account_id = ?1 AND target_account_id = ?2 AND front_id = ?3",
            params![follower, acct, fid],
            |r| r.get(0),
        )
        .unwrap_or(None);
    assert!(
        !fv_row.as_deref().unwrap_or("").contains("SecretName"),
        "Astra H2: unproven front rename leaked into follower_front_view: {fv_row:?}"
    );
    assert_eq!(fv_row.as_deref().unwrap_or(""), "", "Opus L1/Astra H2: disagreeing front name must be withheld");
}

#[test]
fn cap_off_post_window_restore_end_of_front_clears_follower_and_space() {
    // as in the release before held review
    let _off = held::disable_ident3_for_test();
    let env = Env::new("m2-cap-off-restore");
    let (_l, conn) = env.open_server();
    let (acct, follower, space_id) = (uid(1), uid(2), uid(3));
    let (s1, _) = make_account(&conn, &acct, "alice");
    let _ = make_account(&conn, &follower, "bob");
    add_follow(&conn, &uid(4), &follower, &acct);
    setup_shared_space(&conn, &space_id, &acct, &follower);
    let kit = uid(10);
    seed_members(&conn, &s1, &[(&kit, "Kit")], 20);
    let t = 1_795_000_100_000i64;
    push(&conn, &s1, switch_op(&s1, 31, &kit, t), t, false);
    chorus_server::notifier::process_due(&conn, t + 500_000).unwrap();
    chorus_server::space_fronts::process_due(&conn, t + 500_000).unwrap();
    assert!(
        chorus_server::notifier::follower_view(&conn, &follower, &acct).unwrap().unwrap().to_string().contains(&kit)
    );
    assert!(chorus_server::space_fronts::list(&conn, &follower, &space_id).unwrap().to_string().contains(&kit));

    // Post-window `restore: true` empty switch (end of front) with CAP_IDENT3 OFF:
    let mut end = switch_op(&s1, 40, &kit, t + 600_000);
    end.payload["entries"] = json!([]);
    let end_op = push(&conn, &s1, end, t + 600_000, true);
    let unp: i64 = conn.query_row("SELECT unproven FROM op WHERE id = ?1", [&end_op.id], |r| r.get(0)).unwrap();
    assert_eq!(unp, 1, "unproven provenance is still recorded with cap off");

    chorus_server::notifier::process_due(&conn, t + 9_000_000).unwrap();
    chorus_server::space_fronts::process_due(&conn, t + 9_000_000).unwrap();
    let fv = chorus_server::notifier::follower_view(&conn, &follower, &acct).unwrap().unwrap().to_string();
    let sf = chorus_server::space_fronts::list(&conn, &follower, &space_id).unwrap().to_string();
    assert!(
        !fv.contains(&kit),
        "Opus M2/Astra M6: with cap off, post-window restore end-of-front must clear follower view: {fv}"
    );
    assert!(
        !sf.contains(&kit),
        "Opus M2/Astra M6: with cap off, post-window restore end-of-front must clear space view: {sf}"
    );
}

#[test]
fn holds_on_refused_while_cap_off() {
    // as in the release before held review
    let _off = held::disable_ident3_for_test();
    let env = Env::new("m4-holds-on-refused");
    let (_l, conn) = env.open_server();
    let acct = uid(1);
    let (s1, _) = make_account(&conn, &acct, "alice");
    let t = 1_795_000_100_000i64;
    let (ack, accepted) = ingest::accept(&conn, &s1, holds_on_op(&s1, 30), t, false).unwrap();
    assert!(accepted.is_none(), "Opus M4: holds_on must be refused while CAP_IDENT3 is off");
    assert!(ack.error.is_some(), "expected refusal error for holds_on while cap off");
}

/// Step 1 review L1: while held review is off, on the server or for the account (step 2 review L1),
/// nothing would unpack a remap's plan, so the header is refused where the turn-on is, with the code a
/// device keeps the op for; a plain remap is as before. A restore puts back what was accepted once, but not
/// where the server has it off: none was accepted there (D-556).
#[test]
fn remap_with_a_plan_refused_until_held_review_is_on() {
    let _off = held::disable_ident3_for_test();
    let env = Env::new("plan-refused-cap-off");
    let (_l, conn) = env.open_server();
    let acct = uid(1);
    let (s1, _) = make_account(&conn, &acct, "alice");
    let (kit, kb, kc) = (uid(10), uid(11), uid(12));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
    let now = 1_795_000_100_000i64;
    let header = |n: u64| {
        let mut o = split_op(&s1, n, &uid(n + 100), &kit, &kb, &kc, 0);
        o.v = 2;
        o.payload["plan"] = json!({"edits": [], "trash": []});
        o
    };
    let rows = || conn.query_row("SELECT count(*) FROM remap", [], |r| r.get::<_, i64>(0)).unwrap();
    let (ack, accepted) = ingest::accept(&conn, &s1, header(31), now, false).unwrap();
    let error = ack.error.expect("refused");
    assert_eq!((error.code.as_str(), error.retry), (chorus_core::sync::UPGRADE_REQUIRED, false));
    assert!(accepted.is_none());
    assert_eq!(rows(), 0, "nothing is projected from it");
    push(&conn, &s1, split_op(&s1, 32, &uid(132), &kit, &kb, &kc, 0), now, false);
    chorus_server::reconcile::start(&conn, now).unwrap();
    let copy = |n: u64| {
        let mut o = header(n);
        (o.account_id, o.occurred_at, o.received_at) = (Some(acct.clone()), Some(o.device_at), Some(o.device_at));
        o
    };
    let (ack, accepted) = ingest::accept(&conn, &s1, copy(33), now, true).unwrap();
    let error = ack.error.expect("a restore copy waits too (D-556)");
    assert_eq!((error.code.as_str(), error.retry), (chorus_core::sync::UPGRADE_REQUIRED, false));
    assert!(accepted.is_none());
    assert_eq!(rows(), 1, "the plain remap");
    drop(conn);
    // where held review runs, the account's own turn-on comes first
    let _g = held::enable_ident3_for_test();
    let conn = chorus_server::db::open(&env.cfg.db_path()).unwrap();
    push(&conn, &s1, header(33), now, true);
    let (ack, accepted) = ingest::accept(&conn, &s1, header(34), now, false).unwrap();
    let error = ack.error.expect("refused before the turn-on");
    assert_eq!((error.code.as_str(), error.retry), (chorus_core::sync::UPGRADE_REQUIRED, false));
    assert!(accepted.is_none());
    push(&conn, &s1, split_op(&s1, 35, &uid(135), &kit, &kb, &kc, 0), now, false);
    let batch = conn.unchecked_transaction().unwrap();
    push(&batch, &s1, holds_on_op(&s1, 36), now, false);
    let h = push(&batch, &s1, header(34), now, false);
    batch.commit().unwrap();
    let records = "SELECT count(*) FROM op WHERE kind = 'remap.unpacked' AND payload ->> 'remap_op_id' = ?1";
    let n: i64 = conn.query_row(records, [&h.id], |r| r.get(0)).unwrap();
    assert_eq!(n, 2, "behind the turn-on in one batch it is taken, and unpacked");
}

#[test]
fn opaque_future_version_reversal_cannot_win_over_proven_reversal() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("astra-m7-opaque-reverse");
    let (_l, mut conn) = env.open_server();
    let acct = uid(1);
    let (s1, _) = make_account(&conn, &acct, "alice");
    let (kit, kb, kc) = (uid(10), uid(11), uid(12));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
    let now = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), now, false);
    let rm_id = uid(31);
    push(&conn, &s1, split_op(&s1, 31, &rm_id, &kit, &kb, &kc, 0), now + 1000, false);

    // Equal-HLC tie-break: two v1 reversals with identical HLC — lower op_id must win via winning_reversal!
    let tie_hlc = Hlc::new(1_795_000_200_000, 0, 1);
    let mut rev_high = mk_op(&s1, 32, "remap.reverse", 1, Some(&rm_id), 0, json!({"reversed": false}));
    rev_high.id = "0192f8c2-0000-7000-8000-0000000000ff".into();
    rev_high.hlc = tie_hlc;
    let mut rev_low = mk_op(&s1, 33, "remap.reverse", 1, Some(&rm_id), 0, json!({"reversed": true}));
    rev_low.id = "0192f8c2-0000-7000-8000-000000000001".into();
    rev_low.hlc = tie_hlc;
    push(&conn, &s1, rev_high, now + 2000, false);
    push(&conn, &s1, rev_low.clone(), now + 2500, false);
    assert!(chorus_server::remap::load(&conn, &acct).unwrap().remaps[0].reversed, "lower op_id wins equal-HLC tie");

    // Store an opaque future-version (`v = 2`) reversal with HIGHER HLC claiming `reversed: false`!
    let mut opaque_v2 = mk_op(&s1, 34, "remap.reverse", 2, Some(&rm_id), 0, json!({"reversed": false}));
    opaque_v2.hlc = Hlc::new(1_795_000_999_000, 0, 1);
    opaque_v2.account_id = Some(acct.clone());
    opaque_v2.occurred_at = Some(now + 3000);
    opaque_v2.received_at = Some(now + 3000);
    chorus_server::oplog::insert(&conn, &opaque_v2, false, false).unwrap();

    // Neither `recompute_reversals` nor full `project::rebuild` may let the opaque v2 op win!
    chorus_server::remap::recompute_reversals(&conn, &acct, &Default::default()).unwrap();
    let winner_after_recompute: Option<String> =
        conn.query_row("SELECT reversed_op FROM remap WHERE id = ?1", [&rm_id], |r| r.get(0)).unwrap();
    assert_eq!(
        winner_after_recompute.as_deref(),
        Some(rev_low.id.as_str()),
        "Astra M7: opaque v2 reversal must not win"
    );
    assert!(chorus_server::remap::load(&conn, &acct).unwrap().remaps[0].reversed);

    project::rebuild(&mut conn).unwrap();
    let winner_after_rebuild: Option<String> =
        conn.query_row("SELECT reversed_op FROM remap WHERE id = ?1", [&rm_id], |r| r.get(0)).unwrap();
    assert_eq!(winner_after_rebuild.as_deref(), Some(rev_low.id.as_str()), "Astra M7: rebuild keeps proven v1 winner");
}

/// The frontier leaves out what the checkpoint has judged, so it must hold an op the ledger has not
/// seen (everything past `through_seq`). Ingest never leaves one; a caller that stores an op by itself
/// would.
#[test]
fn an_op_stored_past_the_checkpoint_is_judged_not_skipped() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("past-the-checkpoint");
    let (_lock, conn) = env.open_server();
    let acct = uid(1);
    let (s1, s2) = make_account(&conn, &acct, "alice");
    let (kit, kb, kc) = (uid(10), uid(11), uid(12));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc")], 20);
    let now = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), now, false);
    push(&conn, &s1, switch_op(&s1, 31, &kit, now + 1000), now + 1000, false);
    assert!(held::load_ledger(&conn, &acct).unwrap().unwrap().mask.out.is_empty());
    // a second device splits Kit without having seen the switch: it needs a look
    let mut late = split_op(&s2, 32, &uid(40), &kit, &kb, &kc, 0);
    late.account_id = Some(acct.clone());
    late.occurred_at = Some(now + 2000);
    late.received_at = Some(now + 2000);
    chorus_server::oplog::insert(&conn, &late, false, false).unwrap();
    let ops = chorus_server::oplog::scope_after(&conn, &format!("account:{acct}"), 0, 1000).unwrap();
    let whole = core_held::fold(&acct, &ops, &core_held::Evidence::default());
    let ledger = held::load_ledger(&conn, &acct).unwrap().unwrap();
    assert!(!ledger.items.is_empty(), "the late split must be judged");
    assert_eq!(ledger.items, whole.items);
}

/// I2a2a S1: with items, resolved items and a remap, the ledger folds its frontier. Only a remap, or a
/// decision that lets a held remap apply, reads the whole log; a switch, an undo, an edit, a decision
/// about a switch, and every read, do not.
#[test]
fn only_a_remap_reads_the_whole_log_for_the_ledger() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("whole-loads");
    let (_lock, conn) = env.open_server();
    let acct = uid(1);
    let (s1, s2) = make_account(&conn, &acct, "alice");
    let (kit, kb, kc, rin) = (uid(10), uid(11), uid(12), uid(13));
    seed_members(&conn, &s1, &[(&kit, "Kit"), (&kb, "Kb"), (&kc, "Kc"), (&rin, "Rin")], 20);
    let now = 1_795_000_100_000i64;
    push(&conn, &s1, holds_on_op(&s1, 30), now, false);
    let built = held::publication_builds_for_test();
    for i in 0..20 {
        push(&conn, &s1, switch_op(&s1, 40 + i, if i % 2 == 0 { &kit } else { &rin }, now + i as i64), now, false);
    }
    let entries = json!([{"subject_type": "member", "subject_id": &rin, "level": "front"}]);
    let mut legacy = mk_op(&s1, 60, "front.switch", 1, Some(&acct), 0, json!({"entries": entries}));
    legacy.device_at = now + 20;
    push(&conn, &s1, legacy, now + 20, false);
    chorus_server::notifier::front_presence(&conn, &acct, None, "").unwrap();
    assert_eq!(held::publication_builds_for_test(), built, "a switch and a read append to the publication row");
    let loads = |what: &str, want: u64, f: &mut dyn FnMut()| {
        let before = held::whole_loads_for_test();
        f();
        assert_eq!(held::whole_loads_for_test() - before, want, "whole-log loads for {what}");
    };
    // a split Kit's other device has not seen: held late, so the account has an item
    let late = split_op(&s2, 70, &uid(80), &kit, &kb, &kc, 0);
    loads("a remap", 1, &mut || drop(push(&conn, &s2, late.clone(), now + 1000, false)));
    let item = held::load_ledger(&conn, &acct).unwrap().unwrap().items[0].item_id.clone();
    // applying it lets a held remap apply: the switches naming Kit since the turn-on are read again
    loads("a decision that applies a remap", 1, &mut || {
        drop(push(&conn, &s1, resolve_op(&s1, 71, &item, "apply"), now + 2000, false))
    });
    let held_switches: Vec<String> = held::load_ledger(&conn, &acct)
        .unwrap()
        .unwrap()
        .items
        .iter()
        .filter(|i| i.reason == core_held::Reason::Lineage)
        .map(|i| i.item_id.clone())
        .collect();
    assert!(!held_switches.is_empty(), "the split holds the switches naming Kit");

    let switch = push(&conn, &s1, switch_op(&s1, 72, &rin, now + 3000), now + 3000, false);
    loads("a switch", 0, &mut || drop(push(&conn, &s1, switch_op(&s1, 73, &rin, now + 4000), now + 4000, false)));
    loads("a switch naming a split member", 0, &mut || {
        drop(push(&conn, &s1, switch_op(&s1, 74, &kit, now + 5000), now + 5000, false))
    });
    let undo =
        mk_op(&s1, 75, "front.change", 1, Some(&acct), 0, json!({"action": "retract", "target_op_id": switch.id}));
    loads("an undo", 0, &mut || drop(push(&conn, &s1, undo.clone(), now + 6000, false)));
    let entries = json!([{"subject_type": "member", "subject_id": kb, "layer_id": "front"}]);
    let edit = mk_op(
        &s1,
        76,
        "front.change",
        1,
        Some(&acct),
        0,
        json!({"action": "amend", "target_op_id": switch.id, "entries": entries}),
    );
    loads("an edit", 0, &mut || drop(push(&conn, &s1, edit.clone(), now + 7000, false)));
    loads("a decision about a switch", 0, &mut || {
        drop(push(&conn, &s1, resolve_op(&s1, 77, &held_switches[0], "discard"), now + 8000, false))
    });
    loads("a read", 0, &mut || {
        let cur = chorus_server::fronts::current(&conn, &acct).unwrap();
        chorus_server::notifier::front_presence(&conn, &acct, cur.as_ref(), "").unwrap();
        chorus_server::remap::load(&conn, &acct).unwrap();
        held::load_ledger(&conn, &acct).unwrap();
    });
    loads("a second remap", 1, &mut || {
        drop(push(&conn, &s1, split_op(&s1, 78, &uid(81), &rin, &kb, &kc, i64::MAX), now + 9000, false))
    });
    // and the answer is the whole fold's
    let ledger = held::load_ledger(&conn, &acct).unwrap().unwrap();
    let whole = held::load_whole_ledger(&conn, &acct).unwrap().unwrap();
    assert_eq!((&ledger.items, &ledger.mask, ledger.through), (&whole.items, &whole.mask, whole.through));
}

/// §13 hot-path release bench (Opus L2, Astra M8; I2a2a S1): one live switch through ingest, and one
/// read of everything a switch screen asks (own front, publication, lineage), after a long history.
///
/// Each limited row is also measured with the cap off, on the same account: what it pays before held
/// review. The accounts the frontier (S1) is for are held to at most 1 ms over that per switch and per
/// read, and must stay flat from 1,000 to 10,000 switches: `inactive`, `clean`, `remap` (a split applied), `item` (one
/// held late split), `resolved` (the same, applied) and `follower` (an item, a follower and a space).
/// Their split is of a member who fronted once. `bigitem` splits one who fronted half the history: its
/// item names every switch the split rewrites, so it costs what that list costs, and has no limit.
/// The publication cache (S2) holds two more rows to the same limits: `legacy` (only `front.switch`,
/// no named front) and `restored` (one restored switch, so the two publication folds differ). Measured
/// without a limit: `restored100` and `restored1000` (each restored switch is in the frontier until S3),
/// `imported`, and `quarantined`, which stays slow by design; so is `items` (1,000 held switches), which
/// grows with the items. `push500` is one push of 500 restored switches, in total.
///
/// Run with: `cargo test -p chorus-server --profile gate --test identity
/// identity_held::held_hot_path_long_history_budget -- --exact --ignored --nocapture`
#[test]
#[ignore = "release-mode §13 held hot-path budget"]
fn held_hot_path_long_history_budget() {
    let base = 1_795_000_000_000i64;
    // switch p50, read p50, switch p95, read p95, ledger p50 (µs), and how often the 100 rounds folded the
    // whole history, for the ledger or for the publication row
    let measure = |kind: &str, history: u64, cap: bool| -> [u128; 6] {
        let _g = held::set_ident3_for_test(cap);
        let env = Env::new(&format!("bench-{history}-{kind}-{cap}"));
        let (_l, conn) = env.open_server();
        let acct = uid(1);
        let (s1, s2) = make_account(&conn, &acct, "alice");
        let (kit, rin, kb, kc, ash) = (uid(10), uid(11), uid(12), uid(13), uid(14));
        seed_members(&conn, &s1, &[(&kit, "Kit"), (&rin, "Rin"), (&kb, "Kb"), (&kc, "Kc"), (&ash, "Ash")], 20);
        let legacy = |s: &Session, n: u64, m: &str, t: i64| {
            let e = json!([{"subject_type": "member", "subject_id": m, "level": "front"}]);
            let mut o = mk_op(s, n, "front.switch", 1, Some(&acct), 0, json!({"entries": e}));
            o.device_at = t;
            o
        };
        let next = |s: &Session, n: u64, m: &str, t: i64| {
            if kind == "legacy" { legacy(s, n, m, t) } else { switch_op(s, n, m, t) }
        };
        let imported = kind == "imported";
        {
            let tx = conn.unchecked_transaction().unwrap();
            for i in 0..history {
                let t = base + (i as i64) * 1000;
                let mut o = next(&s1, 100 + i, if i % 2 == 0 { &kit } else { &rin }, t);
                o.account_id = Some(acct.clone());
                o.occurred_at = Some(t);
                o.received_at = Some(t);
                chorus_server::oplog::insert_with_unproven(&tx, &o, false, false, imported).unwrap();
            }
            if imported {
                let mut on = holds_on_op(&s1, 20_000);
                on.account_id = Some(acct.clone());
                on.occurred_at = Some(base);
                on.received_at = Some(base);
                chorus_server::oplog::insert_with_unproven(&tx, &on, false, false, true).unwrap();
            }
            tx.commit().unwrap();
        }
        // what a server that took these ops one by one has: the own front and the legacy timeline
        chorus_server::fronts::rebuild_account(&conn, &acct).unwrap();
        project::account_front(&conn, &format!("account:{acct}")).unwrap();
        let t = base + 20_000_000;
        if imported {
            held::fold_after_import(&conn, &acct).unwrap();
        } else if cap && kind != "inactive" {
            push(&conn, &s1, holds_on_op(&s1, 20_000), t, false);
        }
        // a split the phone made before it saw a switch of the member it splits: Ash, who fronted once,
        // or (`bigitem`) Kit, who fronted every other switch of the history
        let late_split = |n: u64| {
            let m = if kind == "bigitem" { &kit } else { &ash };
            push(&conn, &s1, switch_op(&s1, n, m, t + 1000), t + 1000, false);
            push(&conn, &s2, split_op(&s2, n + 1, &uid(40), m, &kb, &kc, 0), t + 2000, false);
            let l = held::load_ledger(&conn, &acct).unwrap();
            assert_eq!(l.as_ref().is_some_and(|l| !l.items.is_empty()), cap);
            l.and_then(|l| l.items.first().map(|i| i.item_id.clone()))
        };
        let restore = |count: u64, from: u64| {
            for i in 0..count {
                let m = if i % 2 == 0 { &kit } else { &rin };
                push(&conn, &s1, switch_op(&s1, from + i, m, t + 1000 + i as i64), t + 1000, true);
            }
        };
        match kind {
            "remap" => {
                push(&conn, &s1, split_op(&s1, 20_001, &uid(40), &kb, &kit, &kc, i64::MAX), t + 1000, false);
                assert!(held::load_ledger(&conn, &acct).unwrap().is_none_or(|l| l.items.is_empty()));
            }
            "item" | "bigitem" => drop(late_split(20_001)),
            "follower" => {
                let follower = uid(2);
                let _ = make_account(&conn, &follower, "bob");
                add_follow(&conn, &uid(4), &follower, &acct);
                setup_shared_space(&conn, &uid(3), &acct, &follower);
                drop(late_split(20_001));
            }
            "resolved" => {
                if let Some(item) = late_split(20_001) {
                    push(&conn, &s1, resolve_op(&s1, 20_003, &item, "apply"), t + 3000, false);
                }
            }
            "items" => {
                // a split of Kit that applies: every later switch naming Kit waits for a placement
                push(&conn, &s1, split_op(&s1, 20_001, &uid(40), &kit, &kb, &kc, i64::MAX), t + 1000, false);
                for i in 0..1000 {
                    push(&conn, &s1, switch_op(&s1, 21_000 + i, &kit, t + 2000 + i as i64), t + 2000, false);
                }
                assert_eq!(held::load_ledger(&conn, &acct).unwrap().unwrap().items.len(), 1000);
            }
            "restored" => restore(1, 20_001),
            "restored100" => restore(100, 20_001),
            "restored1000" => restore(1000, 20_001),
            "quarantined" => {
                conn.execute("UPDATE identity_ledger_checkpoint SET quarantined = 1", []).unwrap();
                assert!(held::load_ledger(&conn, &acct).unwrap().unwrap().quarantined);
            }
            "push500" => {
                let st = std::time::Instant::now();
                restore(500, 20_001);
                return [st.elapsed().as_micros(), 0, 0, 0, 0, 0];
            }
            _ => {}
        }

        let mut us = [Vec::new(), Vec::new(), Vec::new()];
        let folds = || held::whole_loads_for_test() + held::publication_builds_for_test();
        let whole = folds();
        for i in 0..100u64 {
            let t = base + 30_000_000 + (i as i64) * 1000;
            let op = next(&s1, 30_000 + i, if i % 2 == 0 { &kit } else { &rin }, t);
            let st = std::time::Instant::now();
            push(&conn, &s1, op, t, false);
            us[0].push(st.elapsed().as_micros());

            let st = std::time::Instant::now();
            let cur = chorus_server::fronts::current(&conn, &acct).unwrap();
            let _ = chorus_server::notifier::front_presence(&conn, &acct, cur.as_ref(), "").unwrap();
            let _ = chorus_server::remap::load(&conn, &acct).unwrap();
            us[1].push(st.elapsed().as_micros());

            let st = std::time::Instant::now();
            let _ = held::load_ledger(&conn, &acct).unwrap();
            us[2].push(st.elapsed().as_micros());
        }
        us.iter_mut().for_each(|v| v.sort_unstable());
        let [sw, rd, led] = &us;
        let whole = u128::from(folds() - whole);
        [sw[50], rd[50], sw[95], rd[95], led[50], whole]
    };
    let only: Option<String> = std::env::var("HELD_BENCH_ONLY").ok();
    let mut p50 = std::collections::BTreeMap::new();
    let limited = ["inactive", "clean", "remap", "item", "resolved", "follower", "legacy", "restored"];
    let unlimited = ["bigitem", "restored100", "restored1000", "imported", "items", "quarantined"];
    let mut over = Vec::new();
    for kind in limited.into_iter().chain(unlimited).chain(["push500"]) {
        if only.as_deref().is_some_and(|o| !o.split(',').any(|k| k == kind)) {
            continue;
        }
        let limit = limited.contains(&kind);
        let sizes: &[u64] = if limit { &[1_000, 10_000] } else { &[10_000] };
        for &history in sizes {
            // the same account with held review off: what it paid before held review
            for cap in if limit { [false, true].as_slice() } else { &[true] } {
                let [sw, rd, sw95, rd95, led, whole] = measure(kind, history, *cap);
                if kind == "push500" {
                    println!(
                        "§13 {history:>6} switches, {kind:<12} one push of 500 restored switches: {}ms",
                        sw / 1000
                    );
                    continue;
                }
                let name = if *cap { kind.to_string() } else { format!("{kind} (off)") };
                println!(
                    "§13 {history:>6} switches, {name:<18} switch p50={sw:>7}us p95={sw95:>7}us | read p50={rd:>7}us p95={rd95:>7}us | ledger p50={led:>7}us | whole folds {whole}"
                );
                // time alone cannot show one on a slow row (`legacy`): it is within the noise
                if limit && whole > 0 {
                    over.push(format!("{name}: {whole} whole folds in 100 rounds at {history} switches"));
                }
                p50.insert((kind, history, *cap), [sw, rd]);
            }
        }
        if !limit {
            continue;
        }
        for (what, i) in [("switch", 0), ("read", 1)] {
            let (cost, off) = (p50[&(kind, 10_000, true)][i], p50[&(kind, 10_000, false)][i]);
            let (small, small_off) = (p50[&(kind, 1_000, true)][i], p50[&(kind, 1_000, false)][i]);
            // two databases differ by a few per cent run to run: below a 1 ms limit for a 1 ms switch,
            // above it for a `legacy` switch, which writes its timeline's daily rows (24 ms at 10,000
            // switches with held review off too)
            let noise = off / 10;
            if cost > off + 1000 + noise {
                over.push(format!("{kind}: a {what} took {cost}us, against {off}us with held review off"));
            }
            // flat: what held review adds does not grow with the history (10 % more, plus noise)
            let (added, added_small) = (cost.saturating_sub(off), small.saturating_sub(small_off));
            if added > added_small + small / 10 + 300 + noise {
                over.push(format!(
                    "{kind}: a {what} took {cost}us ({off}us off) at 10,000 switches and {small}us ({small_off}us off) at 1,000"
                ));
            }
        }
    }
    assert!(over.is_empty(), "{}", over.join("\n"));
}

/// M4 of the step 4 review: what held evidence costs per live switch and per catch-up page, on the
/// server (reading the snapshot a push owes, and its bytes per device) and on a device (native: the
/// evidence frames, the `Ops` frame and the projection delta), after a long history. `item` holds
/// one late split, `items` 1,000 held switches.
///
/// Run with: `cargo test -p chorus-server --profile gate --test identity
/// identity_held::held_evidence_device_budget -- --exact --ignored --nocapture`
#[test]
#[ignore = "release-mode held evidence budget (device and fan-out)"]
fn held_evidence_device_budget() {
    use chorus_core::replica::Replica;
    use chorus_core::sync::{Digest, Frame};
    let base = 1_795_000_000_000i64;
    let epoch = "E";
    // device per live switch p50 and p95, device per 100-op page, server read p50 (µs), bytes per device
    let measure = |kind: &str, history: u64| -> [u128; 5] {
        let _g = held::enable_ident3_for_test();
        let env = Env::new(&format!("devbench-{history}-{kind}"));
        let (_l, conn) = env.open_server();
        let acct = uid(1);
        let scope = format!("account:{acct}");
        let (s1, s2) = make_account(&conn, &acct, "alice");
        let (kit, rin, kb, kc, ash) = (uid(10), uid(11), uid(12), uid(13), uid(14));
        seed_members(&conn, &s1, &[(&kit, "Kit"), (&rin, "Rin"), (&kb, "Kb"), (&kc, "Kc"), (&ash, "Ash")], 20);
        {
            let tx = conn.unchecked_transaction().unwrap();
            for i in 0..history {
                let t = base + (i as i64) * 1000;
                let mut o = switch_op(&s1, 100 + i, if i % 2 == 0 { &kit } else { &rin }, t);
                o.account_id = Some(acct.clone());
                o.occurred_at = Some(t);
                o.received_at = Some(t);
                chorus_server::oplog::insert_with_unproven(&tx, &o, false, false, false).unwrap();
            }
            tx.commit().unwrap();
        }
        chorus_server::fronts::rebuild_account(&conn, &acct).unwrap();
        project::account_front(&conn, &scope).unwrap();
        let t = base + 20_000_000;
        push(&conn, &s1, holds_on_op(&s1, 20_000), t, false);
        match kind {
            "item" => {
                push(&conn, &s1, switch_op(&s1, 20_001, &ash, t + 1000), t + 1000, false);
                push(&conn, &s2, split_op(&s2, 20_002, &uid(40), &ash, &kb, &kc, 0), t + 2000, false);
            }
            "items" => {
                push(&conn, &s1, split_op(&s1, 20_001, &uid(40), &kit, &kb, &kc, i64::MAX), t + 1000, false);
                for i in 0..1000 {
                    push(&conn, &s1, switch_op(&s1, 21_000 + i, &kit, t + 2000 + i as i64), t + 2000, false);
                }
            }
            _ => {}
        }
        let budget = held::evidence::budget(128 * 1024);
        let chunks = |conn: &Connection| held::evidence::chunks(conn, &acct, epoch, budget).unwrap();
        let welcome = Frame::Welcome {
            server_time: 0,
            epoch: epoch.into(),
            account_id: acct.clone(),
            offset_ms: 0,
            scopes: vec![scope.clone()],
            max_seq: Default::default(),
            reconcile: false,
            core_min: String::new(),
            read_only: None,
            enabled_caps: vec![chorus_core::sync::CAP_IDENT3.into()],
            access: Default::default(),
        };
        let all = |conn: &Connection| chorus_server::oplog::scope_after(conn, &scope, 0, usize::MAX).unwrap();
        let caught = |ops: &[Op]| Frame::Caught {
            scope: scope.clone(),
            to: ops.last().and_then(|o| o.seq).unwrap_or(0),
            digest: Digest::of(ops.iter().map(|o| o.id.as_str())),
        };
        // a device that caught up: the Welcome's snapshot, the log in pages, the handoff snapshot
        let mut dev = Replica::new("tab", 3);
        dev.set_caps(vec![chorus_core::sync::CAP_IDENT3.into()]);
        dev.on_frame(welcome.clone(), 0);
        for f in chunks(&conn) {
            dev.on_frame(f, 0);
        }
        let log = all(&conn);
        for page in log.chunks(1000) {
            let to = page.last().and_then(|o| o.seq).unwrap();
            dev.on_frame(Frame::Ops { scope: scope.clone(), ops: page.to_vec(), to }, 0);
        }
        dev.on_frame(caught(&log), 0);
        let _ = dev.projection_delta();
        assert!(dev.held_view().is_some(), "held review is on");

        // what the socket's held slot writes (`Queue::held`): the head only while the lists stay
        let mut written =
            chorus_core::identity::held_wire::lists_id(&held::evidence::snapshot(&conn, &acct, epoch).unwrap());
        let (mut live, mut reads, mut bytes) = (Vec::new(), Vec::new(), Vec::new());
        for i in 0..40u64 {
            let at = base + 30_000_000 + (i as i64) * 1000;
            let op = push(&conn, &s1, switch_op(&s1, 30_000 + i, if i % 2 == 0 { &kit } else { &rin }, at), at, false);
            let st = std::time::Instant::now();
            let snap = held::evidence::snapshot(&conn, &acct, epoch).unwrap();
            let (lists, full, advance) = held::evidence::package(&snap, budget);
            reads.push(st.elapsed().as_micros());
            let frames = if lists == written { vec![advance] } else { full };
            written = lists;
            bytes.push(frames.iter().map(|f| serde_json::to_string(f).unwrap().len()).sum::<usize>());
            let to = op.seq.unwrap();
            let st = std::time::Instant::now();
            for f in frames {
                dev.on_frame(f, 0);
            }
            dev.on_frame(Frame::Ops { scope: scope.clone(), ops: vec![op], to }, 0);
            let _ = dev.projection_delta();
            live.push(st.elapsed().as_micros());
        }
        // a reconnect after 100 switches: the Welcome's snapshot, one page, the handoff snapshot
        let from = all(&conn).last().and_then(|o| o.seq).unwrap();
        for i in 0..100u64 {
            let at = base + 40_000_000 + (i as i64) * 1000;
            push(&conn, &s1, switch_op(&s1, 40_000 + i, if i % 2 == 0 { &kit } else { &rin }, at), at, false);
        }
        let st = std::time::Instant::now();
        dev.on_frame(welcome.clone(), 0);
        for f in chunks(&conn) {
            dev.on_frame(f, 0);
        }
        let page = chorus_server::oplog::scope_after(&conn, &scope, from, 1000).unwrap();
        let to = page.last().and_then(|o| o.seq).unwrap();
        dev.on_frame(Frame::Ops { scope: scope.clone(), ops: page, to }, 0);
        let _ = dev.projection_delta();
        for f in chunks(&conn) {
            dev.on_frame(f, 0);
        }
        dev.on_frame(caught(&all(&conn)), 0);
        let _ = dev.projection_delta();
        let paged = st.elapsed().as_micros();
        live.sort_unstable();
        reads.sort_unstable();
        bytes.sort_unstable();
        [live[20], live[38], paged, reads[20], bytes[20] as u128]
    };
    let only: Option<String> = std::env::var("HELD_BENCH_ONLY").ok();
    let mut over = Vec::new();
    for kind in ["item", "items"] {
        if only.as_deref().is_some_and(|o| !o.split(',').any(|k| k == kind)) {
            continue;
        }
        for history in [1_000u64, 10_000] {
            let [sw, sw95, page, read, bytes] = measure(kind, history);
            // the limit: an ordinary live switch of an account with one held item, at 10,000 switches,
            // costs a device at most 5 ms native, and its evidence travels as the head alone
            if kind == "item" && history == 10_000 && sw > 5_000 {
                over.push(format!("a live switch cost the device {sw}us at {history} switches"));
            }
            if kind == "item" && bytes > 1024 {
                over.push(format!("a switch that moved no list sent {bytes} bytes of evidence"));
            }
            println!(
                "held evidence {history:>6} switches, {kind:<6} device live switch p50={sw:>7}us p95={sw95:>7}us | reconnect + 100-op page {page:>8}us | server snapshot read p50={read:>6}us, {bytes:>7} bytes per device p50"
            );
        }
    }
    assert!(over.is_empty(), "{}", over.join("\n"));
}

/// `front_publication_cache` holds front and layer names (I2a2a S2): the backup check compares it
/// with a rebuild and refuses a row that answers otherwise, the export makes it as a rebuild does,
/// and a purge of the op that gave a name takes the name out of the row and the file.
#[test]
fn the_publication_row_is_checked_exported_and_purged_like_its_ops() {
    let _g = held::enable_ident3_for_test();
    let env = Env::new("publication-row");
    let (acct, front, kit) = (uid(1), uid(5), uid(10));
    let name = "Zqxpubname";
    let row = |conn: &Connection| held::table_text_for_test(conn, "front_publication_cache").unwrap();
    let define = {
        let (lock, conn) = env.open_server();
        let (s1, _) = make_account(&conn, &acct, "alice");
        seed_members(&conn, &s1, &[(&kit, "Kit")], 20);
        let now = 1_795_000_100_000i64;
        push(&conn, &s1, holds_on_op(&s1, 30), now, false);
        let define =
            push(&conn, &s1, mk_op(&s1, 31, "front.define", 1, Some(&front), 0, json!({"name": name})), now, false);
        let mut switch = switch_op(&s1, 32, &kit, now + 2000);
        switch.entity_id = Some(front.clone());
        push(&conn, &s1, switch, now + 2000, false);
        assert!(row(&conn).contains(name), "the row names the front");
        assert!(held::publication_row_is_current_for_test(&conn, &acct).unwrap());

        // the export's copy makes the same row from the account's ops and ledger
        let work = env.root.join("export");
        let bytes = chorus_server::exports::sqlite_copy(&conn, &acct, &work).unwrap();
        let copy = work.join("copy.sqlite");
        fs::write(&copy, bytes).unwrap();
        assert_eq!(row(&Connection::open(&copy).unwrap()), row(&conn), "the export's row");
        drop((conn, lock));
        define
    };
    // a row the rebuild agrees with passes the backup check and the restore's
    let snap = backup::create(&env.cfg, None).unwrap();
    backup::check_restorable(&snap, &env.root).unwrap();
    // a row that answers otherwise, though it looks current, stops the backup
    {
        let (lock, conn) = env.open_server();
        conn.execute(
            "UPDATE front_publication_cache SET without_unproven = replace(without_unproven, ?1, 'Zqxother')",
            [name],
        )
        .unwrap();
        assert!(held::publication_row_is_current_for_test(&conn, &acct).unwrap());
        drop((conn, lock));
        let err = backup::create(&env.cfg, None).expect_err("a stale row passed the backup check");
        assert!(format!("{err:#}").contains("front_publication_cache"), "{err:#}");
    }
    // the purge rebuilds the row without the name, and scrubs the file
    let (lock, mut conn) = env.open_server();
    purge::run(&env.cfg, &mut conn, &purge::Target::Op(define.id.clone()), "test").unwrap();
    let after = row(&conn);
    assert!(!after.is_empty() && !after.contains(name) && !after.contains("Zqxother"), "{after}");
    assert!(held::publication_row_is_current_for_test(&conn, &acct).unwrap());
    drop((conn, lock));
    let file = fs::read(env.cfg.db_path()).unwrap();
    assert!(!file.windows(name.len()).any(|w| w == name.as_bytes()), "the name is still in the database file");
}

/// I2a2c step 8 (M1, the plan's M3): "Delete forever" under the write lock on a long log, with 200 changes
/// waiting. `cargo test --release -p chorus-server --test identity -- held_erase_long_history --ignored
/// --nocapture`. A push with an erase that nothing else refuses reads the account's log once, before the lock:
/// that time grows with the log. What is done under the lock, the evidence that goes out with every switch, and
/// a switch after all of it must not. `HELD_ERASE_SWITCHES=10000` runs that length alone.
#[test]
#[ignore = "release-mode held erase cost"]
fn held_erase_long_history_budget() {
    let base = 1_795_000_000_000i64;
    let ms = |t: std::time::Duration| t.as_micros() as f64 / 1000.0;
    let both = |[before, under]: [std::time::Duration; 2]| format!("{:.1} + {:.1}", ms(before), ms(under));
    let mut flat = Vec::new();
    let only: Option<u64> = std::env::var("HELD_ERASE_SWITCHES").ok().and_then(|n| n.parse().ok());
    for history in [1_000u64, 10_000, 100_000].into_iter().filter(|n| only.is_none_or(|only| only == *n)) {
        let _g = held::enable_ident3_for_test();
        let env = Env::new(&format!("bench-erase-{history}"));
        let (_l, conn) = env.open_server();
        let acct = uid(1);
        let (s1, _) = make_account(&conn, &acct, "alice");
        let [kit, rin, kb, kc] = [10, 11, 12, 13].map(uid);
        seed_members(&conn, &s1, &[(&kit, "Kit"), (&rin, "Rin"), (&kb, "Kb"), (&kc, "Kc")], 20);
        let mut plain = Vec::new();
        {
            let tx = conn.unchecked_transaction().unwrap();
            for i in 0..history {
                let t = base + (i as i64) * 1000;
                let mut o = switch_op(&s1, 100 + i, &rin, t);
                o.account_id = Some(acct.clone());
                o.occurred_at = Some(t);
                o.received_at = Some(t);
                chorus_server::oplog::insert_with_unproven(&tx, &o, false, false, false).unwrap();
                plain.push(o.id);
            }
            tx.commit().unwrap();
        }
        chorus_server::fronts::rebuild_account(&conn, &acct).unwrap();
        project::account_front(&conn, &format!("account:{acct}")).unwrap();
        let t = base + 200_000_000;
        push(&conn, &s1, holds_on_op(&s1, 200_000), t, false);
        push(&conn, &s1, split_op(&s1, 200_001, &uid(40), &kit, &kb, &kc, i64::MAX), t, false);
        let waiting: Vec<String> =
            (0..200).map(|i| push(&conn, &s1, switch_op(&s1, 200_100 + i, &kit, t + 1000), t, false).id).collect();
        // one op names the last 50, which only the whole log says
        let named = &waiting[150..];
        let mut placed = switch_op(&s1, 250_000, &kb, t + 1000);
        placed.v = 2;
        placed.payload["history_only"] = true.into();
        placed.payload["replaces"] =
            named.iter().map(|op| core_held::item_id(op, &core_held::Part::Lineage)).collect::<Vec<_>>().into();
        push(&conn, &s1, placed, t, false);

        let mut n = 300_000;
        let mut erase = |op: &str, part: &core_held::Part| {
            n += 1;
            resolve_op(&s1, n, &core_held::item_id(op, part), "erase")
        };
        // as the server's push does: what the log says first, then the whole batch in one transaction. The time
        // before the lock, and under it
        let batch = |ops: Vec<Op>, code: Option<&str>, ahead: bool| {
            let reader = chorus_server::exports::read_snapshot(&env.cfg.db_path()).unwrap();
            let started = std::time::Instant::now();
            let erases = match ahead {
                true => ingest::PushErases::read_ahead(&reader, &acct, &ops).unwrap(),
                false => Default::default(),
            };
            let before = started.elapsed();
            drop(reader);
            let started = std::time::Instant::now();
            conn.execute_batch("BEGIN IMMEDIATE").unwrap();
            for o in ops {
                let push = ingest::InPush { erases: &erases, unit: None };
                let (r, _) = ingest::accept_uncounted(&conn, &s1, o, t + 5000, false, push).unwrap();
                assert_eq!(r.error.map(|e| e.code).as_deref(), code);
            }
            conn.execute_batch("COMMIT").unwrap();
            [before, started.elapsed()]
        };
        let evidence = || {
            let started = std::time::Instant::now();
            let s = held::evidence::snapshot(&conn, &acct, "e").unwrap();
            (started.elapsed(), s.erased.len())
        };
        let (before, _) = evidence();
        let lineage = core_held::Part::Lineage;
        // what one push may ask for
        let most = ingest::MAX_ERASES;
        let one = batch(vec![erase(&waiting[0], &lineage)], None, true);
        let (after, erased) = evidence();
        assert_eq!(erased, 1);
        let full = batch(waiting[1..=most].iter().map(|op| erase(op, &lineage)).collect(), None, true);
        let moved = batch(waiting[51..51 + most].iter().map(|op| erase(op, &lineage)).collect(), None, false);
        let named_one = batch(vec![erase(&named[0], &lineage)], Some("forbidden"), true);
        let named_full =
            batch(named.iter().take(most).map(|op| erase(op, &lineage)).collect(), Some("forbidden"), true);
        let refused = batch(
            plain.iter().take(most).map(|op| erase(op, &core_held::Part::Whole)).collect(),
            Some(core_held::ALREADY_APPLIED),
            true,
        );
        let started = std::time::Instant::now();
        push(&conn, &s1, switch_op(&s1, 400_000, &rin, t + 9000), t + 9000, false);
        let switch = started.elapsed();
        let started = std::time::Instant::now();
        chorus_server::purge::finish_held_erases(&env.cfg, &conn).unwrap();
        println!(
            "{history} switches, 200 waiting: evidence {:.1} ms, after an erase {:.1}; a switch after {:.1}; log and \
             files of them all {:.1}\n  before the lock + under it: one erase {}; {most} in a push {}; the same if the \
             log moved meanwhile {}; one refused by the whole log {}; {most} of them {}; {most} refused before that {}",
            ms(before),
            ms(after),
            ms(switch),
            ms(started.elapsed()),
            both(one),
            both(full),
            both(moved),
            both(named_one),
            both(named_full),
            both(refused),
        );
        let each = |push: [std::time::Duration; 2]| ms(push[1]) / most as f64;
        flat.push([ms(after), each(refused), each(full), each(named_full)]);
    }
    let [small, .., long] = &flat[..] else { return };
    let names = ["evidence", "a refused erase", "an erase under the lock", "one refused by the whole log"];
    for (name, (s, l)) in names.into_iter().zip(small.iter().zip(long)) {
        assert!(*l < s * 5.0 + 5.0, "{name} grows with the log: {s:.2} ms at 1,000, {l:.2} at 100,000");
    }
}
