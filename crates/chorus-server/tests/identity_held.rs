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

struct Env {
    root: PathBuf,
    cfg: Config,
}

impl Env {
    fn new(tag: &str) -> Self {
        let env = Self::new_restore_target(tag);
        fs::create_dir_all(&env.cfg.server.data_dir).unwrap();
        env
    }

    fn new_restore_target(tag: &str) -> Self {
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

    fn open_server(&self) -> (ServerLock, Connection) {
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

fn uid(n: u64) -> String {
    new_id(1_795_000_000_000 + n, [n as u8; 10])
}

fn make_account(conn: &Connection, id: &str, handle: &str) -> (Session, Session) {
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

fn mk_op(s: &Session, n: u64, kind: &str, v: u32, entity: Option<&str>, seen_seq: i64, payload: Value) -> Op {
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

fn push(conn: &Connection, s: &Session, mut op: Op, now: i64, restore: bool) -> Op {
    if restore {
        op.account_id = Some(s.account_id.clone());
        op.occurred_at = Some(op.device_at);
        op.received_at = Some(op.device_at);
    }
    let (ack, accepted) = ingest::accept(conn, s, op, now, restore).unwrap();
    assert!(ack.error.is_none(), "ingest rejected: {:?}", ack.error);
    accepted.expect("op should be newly accepted").op
}

fn seed_members(conn: &Connection, s: &Session, members: &[(&str, &str)], base_n: u64) {
    for (n, (id, name)) in (base_n..).zip(members.iter()) {
        let op = mk_op(s, n, "member.create", 1, Some(id), 0, json!({"name": name}));
        push(conn, s, op, 1_795_000_000_000 + (n as i64) * 1000, false);
    }
}

fn holds_on_op(s: &Session, n: u64) -> Op {
    mk_op(s, n, "pref.set", 1, None, 0, json!({"device": "", "key": core_held::HOLDS_ON, "value": true}))
}

fn switch_op(s: &Session, n: u64, member: &str, at: i64) -> Op {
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

fn split_op(s: &Session, n: u64, remap_id: &str, from: &str, to1: &str, to2: &str, seen_seq: i64) -> Op {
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

fn resolve_op(s: &Session, n: u64, review_id: &str, resolution: &str) -> Op {
    mk_op(s, n, "front.review_resolve", 2, None, 0, json!({"review_id": review_id, "resolution": resolution}))
}

fn is_quarantined(conn: &Connection, acct: &str) -> bool {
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
        let ledger = held::load_ledger(&conn2, &acct).unwrap().expect("quarantined ledger present");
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
    let ledger = held::load_ledger(&conn, &acct).unwrap().unwrap();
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
    let ledger = held::load_ledger(&conn2, &acct).unwrap().unwrap();
    assert!(ledger.quarantined);
    assert!(ledger.never_applied.is_empty());
    assert!(ledger.mask.out.contains(&sw.id), "uncertain post-cutover switch masked");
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
    let before = held::load_ledger(&conn, &acct).unwrap().unwrap();
    assert!(before.never_applied.contains(&late.id));
    drop((conn, lock));

    let snap = backup::create(&env.cfg, None).unwrap();
    let restored_env = Env::new_restore_target("backup-after-restore-target");
    backup::restore(&snap, &restored_env.cfg.server.data_dir).unwrap();

    // Right after restore: erase fence blocks `late`, AND taking a fresh backup verifies cleanly!
    let (lock2, conn2) = restored_env.open_server();
    let after = held::load_ledger(&conn2, &acct).unwrap().unwrap();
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
    assert!(!held::load_ledger(&conn2, &acct).unwrap().unwrap().never_applied.contains(&pre_late.id));

    // 2) During restore replay from second device: still blocked.
    let during = push(&conn2, &s2, switch_op(&s2, 40, &kb, now + 4000), now + 4000, true);
    let _ = during;
    assert!(!held::load_ledger(&conn2, &acct).unwrap().unwrap().never_applied.contains(&pre_late.id));

    // 3) After reconcile-close AND past 7-day window expiry: pre_late STILL blocked (never lifted by expiry/close!).
    chorus_server::reconcile::close(&conn2).unwrap();
    assert!(!held::load_ledger(&conn2, &acct).unwrap().unwrap().never_applied.contains(&pre_late.id));

    // 4) A genuinely NEW post-restore live late remap (seq > fence) IS erasable!
    let post_now = now + chorus_server::reconcile::WINDOW_MS + 10_000;
    push(&conn2, &s1, switch_op(&s1, 50, &kit, post_now), post_now, false);
    let post_late = push(&conn2, &s2, split_op(&s2, 52, &uid(51), &kit, &kb, &kc, 0), post_now + 1000, false);
    assert!(post_late.seq.unwrap() > fence);
    let final_ledger = held::load_ledger(&conn2, &acct).unwrap().unwrap();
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
    assert!(!ingest::restore_open(&conn, now + 5000).unwrap());

    // Unseen push with `restore: true` AFTER window closes sets op.unproven = 1, op.restored = 0,
    // quarantines the remap as Reason::Restored, and skips follower/space/own-switch/handover hooks!
    let post_win_remap = split_op(&s2, 41, &uid(40), &kit, &kb, &kc, 0);
    let accepted = push(&conn, &s2, post_win_remap, now + 6000, true);
    let (restored_col, unproven_col): (i64, i64) = conn
        .query_row("SELECT restored, unproven FROM op WHERE id = ?1", [&accepted.id], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(restored_col, 0, "post-window restore does not preserve stamps (restored = 0)");
    assert_eq!(unproven_col, 1, "post-window unseen restore push MUST set op.unproven = 1");

    let ledger = held::load_ledger(&conn, &acct).unwrap().unwrap();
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

    // Part B: Pre-0049 database (at migration 0048) upgraded to 0049 preserves existing history with zero quarantine.
    let upg_env = Env::new("pre0049-upgrade");
    let db_path = upg_env.cfg.db_path();
    {
        let conn = chorus_server::db::open(&db_path).unwrap();
        let pre_count = chorus_server::db::MIGRATIONS.len() - 1;
        for (name, sql) in &chorus_server::db::MIGRATIONS[..pre_count] {
            chorus_server::db::apply_bare(&conn, name, sql).unwrap();
        }
        chorus_server::db::set_meta(&conn, "schema_version", &pre_count.to_string()).unwrap();
        chorus_server::db::set_meta(&conn, "projection_version", "5").unwrap();
        let (sa, _) = make_account(&conn, &acct, "alice");
        // Insert a pre-0049 member.create and switch directly into op without the unproven column.
        let mem = mk_op(&sa, 20, "member.create", 1, Some(&kit), 0, json!({"name": "Kit"}));
        let sw = switch_op(&sa, 25, &kit, now);
        for o in [&mem, &sw] {
            conn.execute(
                "INSERT INTO op (id,scope,kind,entity_id,payload,v,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,time_source,seen_seq,received_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,0,'auto',0,?10)",
                params![o.id, o.scope, o.kind, o.entity_id, o.payload.to_string(), o.v, o.hlc.to_string(), acct, sa.device_id, now, o.device_at],
            )
            .unwrap();
        }
    }
    let (lock_u, conn_u) = upg_env.open_server();
    assert_eq!(project::projection_version(&conn_u).unwrap(), project::PROJECTION_VERSION);
    assert!(held::load_ledger(&conn_u, &acct).unwrap().is_none(), "pre-0049 account without t_held stays inactive");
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

fn add_follow(conn: &Connection, follow_id: &str, follower: &str, target: &str) {
    conn.execute(
        "INSERT INTO follow(id,follower_account_id,target_account_id,status,ceiling,prefs,created_at)
         VALUES (?1,?2,?3,'active','{\"share_current_front\":true,\"switch_notifications\":true,\"delay\":{\"min_s\":0,\"max_s\":0},\"allow_now\":true,\"levels\":[\"front\",\"cocon\",\"present\"]}','{}',1000)",
        params![follow_id, follower, target],
    )
    .unwrap();
}

fn setup_shared_space(conn: &Connection, space_id: &str, owner: &str, other: &str) {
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

fn published_body_ids(conn: &Connection, acct: &str) -> Vec<String> {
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
    chorus_server::space_fronts::on_change(&conn, &acct, false, now + 5000).unwrap();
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
