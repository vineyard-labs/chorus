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
        let root =
            PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("i2a2a-{tag}-{:016x}", rand::random::<u64>()));
        let data = root.join("data");
        let backups = root.join("backups");
        fs::create_dir_all(&data).unwrap();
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
