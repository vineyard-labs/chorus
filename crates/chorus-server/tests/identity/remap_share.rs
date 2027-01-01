//! I3x Round 1 (D-565, D-566, D-567; A2, A3, A4, A6 hooks, A10, A12):
//! the server-only remap sharing register, routes, refusal order, Stop-always-wins precondition,
//! ingest hooks (`store` and `store_unpacked`), purge, backup/restore, write bar, and off switch.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

use base64::Engine as _;
use chorus_core::hlc::Hlc;
use chorus_core::op::Op;
use chorus_core::time::ClockSample;
use chorus_server::app::Shared;
use chorus_server::config::Config;
use chorus_server::ingest::Session;
use chorus_server::remap::{self, share};
use chorus_server::{accounts, auth, backup, db, exports, ingest, project, purge};
use p256::pkcs8::EncodePublicKey as _;
use reqwest::StatusCode;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::identity_held::{make_account, mk_op, push, uid};
use crate::identity_held_effects::{T, reverse};
use crate::remap_unpack::{archive, header, held_header, resolve, system};

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("chorus-i3x-r1-{tag}-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn session(account_id: String, device_id: String) -> Session {
    let sample = ClockSample { server_time: T, mono: None, boot_id: None, offset_ms: 0 };
    let caps = vec![
        chorus_core::sync::CAP_IDENT2.into(),
        chorus_core::sync::CAP_IDENT3.into(),
        chorus_core::sync::CAP_IDENT4.into(),
    ];
    Session { account_id, device_id, sample, caps }
}

fn simple_remap(s: &Session, n: u64, id: &str, from: &str, to: &str, effective_at: i64) -> Op {
    mk_op(
        s,
        n,
        "remap.create",
        1,
        Some(id),
        0,
        json!({
            "effective_at": effective_at,
            "scope": "partial",
            "entries": [{
                "id": "e1",
                "from": [from],
                "to": [to],
                "mode": "replaced",
                "past": "heirs",
            }]
        }),
    )
}

fn bucket_op(s: &Session, n: u64, id: &str, name: &str) -> Op {
    mk_op(s, n, "bucket.set", 1, Some(id), 0, json!({"name": name}))
}

fn share_state(conn: &Connection, account: &str, remap_id: &str) -> Option<(String, String)> {
    conn.query_row(
        "SELECT state, revision FROM remap_share WHERE account_id = ?1 AND remap_id = ?2",
        params![account, remap_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .ok()
}

/// First failing test (i3x-r1.txt): a Share (PUT) sent before Stop (DELETE) arrives after it and
/// is refused with 409 `sharing_changed`, both from an absent row and from a live row.
#[test]
fn share_sent_before_stop_arrives_after_and_is_refused() {
    let _on = share::enable_for_test();
    let w = system("stop_wins");
    let rid = uid(100);
    push(&w.conn, &w.s1, simple_remap(&w.s1, 40, &rid, &w.kit, &w.kb, T - 1000), T, false);

    // Case 1: no row yet -> client reads `none:<branch>`, Stop arrives first, delayed Share loses.
    let list = share::list(&w.conn, &w.acct, T).unwrap();
    let item = list.items.iter().find(|i| i.remap_id == rid).unwrap();
    assert_eq!(item.state, "off");
    assert!(item.expect.starts_with("none:"));
    assert_eq!(item.readers, "none");
    let stale_expect = item.expect.clone();

    let stopped = share::stop(&w.conn, &w.acct, &rid, T + 1).unwrap();
    assert_eq!(stopped.state, "off");
    assert_ne!(stopped.expect, stale_expect, "Stop writes an off row with a fresh revision");

    let err = share::put(&w.conn, &w.acct, &rid, Some(&stale_expect), &json!({"mode": "friends"}), T + 2)
        .expect_err("delayed Share must be refused after Stop");
    match err {
        share::ShareError::Changed(present) => {
            assert_eq!(present.state, "off");
            assert_eq!(present.expect, stopped.expect);
        }
        other => panic!("expected Changed(off), got {other:?}"),
    }

    // Case 2: already live -> client reads rev1, Stop arrives first, delayed edit with rev1 loses.
    let live = share::put(&w.conn, &w.acct, &rid, Some(&stopped.expect), &json!({"mode": "friends"}), T + 3).unwrap();
    assert_eq!(live.state, "on");
    let stopped2 = share::stop(&w.conn, &w.acct, &rid, T + 4).unwrap();
    assert_eq!(stopped2.state, "off");
    assert_ne!(stopped2.expect, live.expect);
    let err2 = share::put(&w.conn, &w.acct, &rid, Some(&live.expect), &json!({"mode": "followers"}), T + 5)
        .expect_err("delayed edit must be refused after Stop");
    assert!(matches!(err2, share::ShareError::Changed(p) if p.state == "off" && p.expect == stopped2.expect));
}

/// Two restores of one backup: both turn every share off, clear all readers, and produce distinct
/// `expect` tokens (both for formerly-live shares and for never-shared remaps), without mutating
/// the live database during backup verification.
#[test]
fn two_restores_of_one_backup_clear_shares_and_diverge_revisions() {
    let _on = share::enable_for_test();
    let dir = TempDir::new("two_restores");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let mut cfg = Config::default();
    cfg.server.data_dir = data.clone();

    let mut conn = db::open(&cfg.db_path()).unwrap();
    db::migrate(&mut conn).unwrap();
    let acct = uid(1);
    let (s, _) = make_account(&conn, &acct, "stars");
    conn.execute("UPDATE account SET kind = 'system' WHERE id = ?1", [&acct]).unwrap();
    let (wren, ember, ash) = (uid(10), uid(11), uid(12));
    push(&conn, &s, mk_op(&s, 1, "member.create", 1, Some(&wren), 0, json!({"name": "Wren"})), T, false);
    push(&conn, &s, mk_op(&s, 2, "member.create", 1, Some(&ember), 0, json!({"name": "Ember"})), T, false);
    push(&conn, &s, mk_op(&s, 3, "member.create", 1, Some(&ash), 0, json!({"name": "Ash"})), T, false);
    let r_live = uid(20);
    let r_never = uid(21);
    push(&conn, &s, simple_remap(&s, 4, &r_live, &wren, &ember, T - 1000), T, false);
    push(&conn, &s, simple_remap(&s, 5, &r_never, &ember, &ash, T - 1000), T, false);

    let list0 = share::list(&conn, &acct, T).unwrap();
    let exp0 = list0.items.iter().find(|i| i.remap_id == r_live).unwrap().expect.clone();
    let live = share::put(&conn, &acct, &r_live, Some(&exp0), &json!({"mode": "friends"}), T + 1).unwrap();
    assert_eq!(live.state, "on");
    // Seed a reader row directly (simulating round 2's settle) to prove restore clears it.
    conn.execute(
        "INSERT INTO remap_share_reader (account_id, remap_id, reader_id, accepted_at, draws, due_at, released_at)
         VALUES (?1, ?2, ?3, ?4, '[0.5]', ?5, ?5)",
        params![acct, r_live, uid(99), T + 1, T + 2],
    )
    .unwrap();
    drop(conn);

    // Take and verify a backup: live database must keep its live share and reader row.
    let snap = backup::create(&cfg, Some(&dir.path().join("backups"))).unwrap();
    backup::check_restorable(&snap, dir.path()).unwrap();
    let live_conn = db::open(&cfg.db_path()).unwrap();
    assert_eq!(share_state(&live_conn, &acct, &r_live).unwrap().0, "on");
    let live_readers: i64 = live_conn.query_row("SELECT count(*) FROM remap_share_reader", [], |r| r.get(0)).unwrap();
    assert_eq!(live_readers, 1, "backup::verify must not touch live DB");
    drop(live_conn);

    // Restore twice from the same backup.
    let r1 = dir.path().join("restore1");
    let r2 = dir.path().join("restore2");
    backup::restore(&snap, &r1).unwrap();
    backup::restore(&snap, &r2).unwrap();

    let c1 = db::open(&r1.join("chorus.db")).unwrap();
    let c2 = db::open(&r2.join("chorus.db")).unwrap();
    for c in [&c1, &c2] {
        let readers: i64 = c.query_row("SELECT count(*) FROM remap_share_reader", [], |r| r.get(0)).unwrap();
        assert_eq!(readers, 0, "restore clears all readers");
    }
    let l1 = share::list(&c1, &acct, T + 10).unwrap();
    let l2 = share::list(&c2, &acct, T + 10).unwrap();

    let i1_live = l1.items.iter().find(|i| i.remap_id == r_live).unwrap();
    let i2_live = l2.items.iter().find(|i| i.remap_id == r_live).unwrap();
    assert_eq!(i1_live.state, "off");
    assert_eq!(i2_live.state, "off");
    assert_eq!(i1_live.audience, None);
    assert_ne!(i1_live.expect, live.expect, "restore rotates live revision");
    assert_ne!(i1_live.expect, i2_live.expect, "two restores yield distinct revisions");

    let i1_never = l1.items.iter().find(|i| i.remap_id == r_never).unwrap();
    let i2_never = l2.items.iter().find(|i| i.remap_id == r_never).unwrap();
    assert!(i1_never.expect.starts_with("none:"));
    assert!(i2_never.expect.starts_with("none:"));
    assert_ne!(i1_never.expect, i2_never.expect, "two restores yield distinct none:<branch> expects");
}

/// Archive, delete (either member) and reverse end sharing in the changing transaction, even with
/// an old clock or `preserved: true`, and unarchiving/restoring/reapplying does NOT bring it back.
/// Also checks that a projection rebuild does not spuriously end a live share.
#[test]
fn archive_delete_reverse_end_sharing_and_undoing_does_not_restart() {
    let _on = share::enable_for_test();
    let mut w = system("hooks_and_back");
    let rid = uid(110);
    push(&w.conn, &w.s1, simple_remap(&w.s1, 40, &rid, &w.kit, &w.kb, T - 1000), T, false);

    let share_now = |conn: &Connection, now: i64| {
        let exp =
            share::list(conn, &w.acct, now).unwrap().items.into_iter().find(|i| i.remap_id == rid).unwrap().expect;
        share::put(conn, &w.acct, &rid, Some(&exp), &json!({"mode": "friends"}), now).unwrap()
    };

    // 1. Archive `from` member -> ends; unarchive -> stays off.
    let s1 = share_now(&w.conn, T + 1);
    push(&w.conn, &w.s1, mk_op(&w.s1, 41, "member.archive", 1, Some(&w.kit), 0, json!({})), T + 2, false);
    let (st, rev) = share_state(&w.conn, &w.acct, &rid).unwrap();
    assert_eq!(st, "off");
    assert_ne!(rev, s1.expect);
    push(&w.conn, &w.s1, mk_op(&w.s1, 42, "member.unarchive", 1, Some(&w.kit), 0, json!({})), T + 3, false);
    assert_eq!(share_state(&w.conn, &w.acct, &rid).unwrap().0, "off", "unarchive must not restart sharing");

    // 2. Archive `to` member with `preserved: true` (old/restored standing) -> still ends!
    let s2 = share_now(&w.conn, T + 4);
    let mut old_arch = mk_op(&w.s1, 43, "member.archive", 1, Some(&w.kb), 0, json!({}));
    old_arch.hlc = Hlc { pt: 1, c: 0, node: 1 };
    ingest::accept(&w.conn, &w.s1, old_arch, T + 5, true).unwrap();
    let (st, rev) = share_state(&w.conn, &w.acct, &rid).unwrap();
    assert_eq!(st, "off", "archive of to-member ends share regardless of clock/preserved");
    assert_ne!(rev, s2.expect);
    push(&w.conn, &w.s1, mk_op(&w.s1, 44, "member.unarchive", 1, Some(&w.kb), 0, json!({})), T + 6, false);
    assert_eq!(share_state(&w.conn, &w.acct, &rid).unwrap().0, "off");

    // 3. Delete `from` member -> ends; restore -> stays off.
    let _s3 = share_now(&w.conn, T + 7);
    push(&w.conn, &w.s1, mk_op(&w.s1, 45, "member.delete", 1, Some(&w.kit), 0, json!({})), T + 8, false);
    assert_eq!(share_state(&w.conn, &w.acct, &rid).unwrap().0, "off");
    push(&w.conn, &w.s1, mk_op(&w.s1, 46, "member.restore", 1, Some(&w.kit), 0, json!({})), T + 9, false);
    assert_eq!(share_state(&w.conn, &w.acct, &rid).unwrap().0, "off");

    // 4. Delete `to` member -> ends; restore -> stays off.
    let _s4 = share_now(&w.conn, T + 10);
    push(&w.conn, &w.s1, mk_op(&w.s1, 47, "member.delete", 1, Some(&w.kb), 0, json!({})), T + 11, false);
    assert_eq!(share_state(&w.conn, &w.acct, &rid).unwrap().0, "off");
    push(&w.conn, &w.s1, mk_op(&w.s1, 48, "member.restore", 1, Some(&w.kb), 0, json!({})), T + 12, false);
    assert_eq!(share_state(&w.conn, &w.acct, &rid).unwrap().0, "off");

    // 5. Reverse -> ends; apply again (`reversed: false`) -> stays off.
    let _s5 = share_now(&w.conn, T + 13);
    push(&w.conn, &w.s1, reverse(&w.s1, 49, &rid, true), T + 14, false);
    assert_eq!(share_state(&w.conn, &w.acct, &rid).unwrap().0, "off");
    push(&w.conn, &w.s1, reverse(&w.s1, 50, &rid, false), T + 15, false);
    assert_eq!(share_state(&w.conn, &w.acct, &rid).unwrap().0, "off", "apply again must not restart sharing");

    // 6. Re-share, then rebuild projections: old archives in the op log must NOT end the live share!
    let live = share_now(&w.conn, T + 16);
    assert_eq!(live.state, "on");
    project::rebuild(&mut w.conn).unwrap();
    assert_eq!(
        share_state(&w.conn, &w.acct, &rid).unwrap(),
        ("on".into(), live.expect),
        "projection rebuild must not fire share hooks on old archives"
    );
}

/// A remap's plan that archives a member via `store_unpacked` ends any live share naming that
/// member in the same transaction.
#[test]
fn remap_plan_archiving_member_ends_live_share() {
    let _on = share::enable_for_test();
    let w = system("plan_archive");
    let third = uid(77);
    push(&w.conn, &w.s1, mk_op(&w.s1, 35, "member.create", 1, Some(&third), 0, json!({"name": "Ash"})), T, false);

    // Share R1: kit -> third.
    let r1 = uid(120);
    push(&w.conn, &w.s1, simple_remap(&w.s1, 36, &r1, &w.kit, &third, T - 1000), T, false);
    let exp = share::list(&w.conn, &w.acct, T).unwrap().items.into_iter().find(|i| i.remap_id == r1).unwrap().expect;
    let live = share::put(&w.conn, &w.acct, &r1, Some(&exp), &json!({"mode": "friends"}), T + 1).unwrap();
    assert_eq!(live.state, "on");

    // Now push R2 (v2) whose plan archives `kit` (unpacked through `ingest::store_unpacked`).
    let r2 = header(&w.s1, 37, &w.kit, &[&w.kb], vec![archive(&w.kit)], &[]);
    push(&w.conn, &w.s1, r2, T + 2, false);

    let (st, rev) = share_state(&w.conn, &w.acct, &r1).unwrap();
    assert_eq!(st, "off", "plan archiving a member must end the live share via store_unpacked");
    assert_ne!(rev, live.expect);
}

/// Every refusal in A4 one by one, in exact order, with exact sentences.
#[test]
fn refusals_one_by_one_and_exact_sentences() {
    let _on = share::enable_for_test();
    let w = system("refusals");
    let ash = uid(78);
    let wren_del = uid(79);
    let wren_arch = uid(80);
    push(&w.conn, &w.s1, mk_op(&w.s1, 35, "member.create", 1, Some(&ash), 0, json!({"name": "Ash"})), T, false);
    push(&w.conn, &w.s1, mk_op(&w.s1, 36, "member.create", 1, Some(&wren_del), 0, json!({"name": "Del"})), T, false);
    push(&w.conn, &w.s1, mk_op(&w.s1, 37, "member.create", 1, Some(&wren_arch), 0, json!({"name": "Arch"})), T, false);
    push(&w.conn, &w.s1, mk_op(&w.s1, 38, "member.delete", 1, Some(&wren_del), 0, json!({})), T, false);
    push(&w.conn, &w.s1, mk_op(&w.s1, 39, "member.archive", 1, Some(&wren_arch), 0, json!({})), T, false);

    let get_expect = |rid: &str| {
        share::list(&w.conn, &w.acct, T).unwrap().items.into_iter().find(|i| i.remap_id == rid).unwrap().expect
    };

    // #1: switched off
    {
        let _off = share::disable_for_test();
        let err = share::put(&w.conn, &w.acct, &uid(999), None, &json!({"mode": "friends"}), T).unwrap_err();
        assert!(matches!(err, share::ShareError::SwitchedOff));
        assert_eq!(share::ERR_SWITCHED_OFF, "Sharing is switched off on this server right now.");
    }

    // #2: unknown / not ours
    let err = share::put(&w.conn, &w.acct, &uid(999), Some("anything"), &json!({"mode": "friends"}), T).unwrap_err();
    assert!(matches!(err, share::ShareError::NotFound));
    let err_del = share::stop(&w.conn, &w.acct, &uid(999), T).unwrap_err();
    assert!(matches!(err_del, share::ShareError::NotFound));

    // #4: waiting for review (held remap)
    let held_op = held_header(&w, 50, vec![], &[]);
    let held_rid = held_op.entity().unwrap().to_string();
    let exp = get_expect(&held_rid);
    match share::put(&w.conn, &w.acct, &held_rid, Some(&exp), &json!({"mode": "friends"}), T).unwrap_err() {
        share::ShareError::CannotShare(m) => assert_eq!(m, "This remap is waiting for review. Apply it first."),
        other => panic!("expected waiting review, got {other:?}"),
    }
    // Resolve it (discard) so it stays out -> still refused with #4
    resolve(&w, 55, &held_op, "discard");
    let exp = get_expect(&held_rid);
    match share::put(&w.conn, &w.acct, &held_rid, Some(&exp), &json!({"mode": "friends"}), T).unwrap_err() {
        share::ShareError::CannotShare(m) => assert_eq!(m, "This remap is waiting for review. Apply it first."),
        other => panic!("expected excluded by review, got {other:?}"),
    }

    // #5: reversed
    let r_rev = uid(130);
    push(&w.conn, &w.s1, simple_remap(&w.s1, 60, &r_rev, &w.kit, &w.kb, T - 1000), T, false);
    push(&w.conn, &w.s1, reverse(&w.s1, 61, &r_rev, true), T, false);
    let exp = get_expect(&r_rev);
    match share::put(&w.conn, &w.acct, &r_rev, Some(&exp), &json!({"mode": "friends"}), T).unwrap_err() {
        share::ShareError::CannotShare(m) => assert_eq!(m, "This remap is reversed. Apply it again first."),
        other => panic!("expected reversed, got {other:?}"),
    }

    // #6: shape (until_at set, or >1 entry, or wrong mode, or split)
    let r_end = uid(131);
    push(
        &w.conn,
        &w.s1,
        mk_op(
            &w.s1,
            62,
            "remap.create",
            1,
            Some(&r_end),
            0,
            json!({
                "effective_at": T - 1000,
                "until_at": T + 10_000,
                "scope": "partial",
                "entries": [{"id": "e1", "from": [&w.kit], "to": [&w.kb], "mode": "replaced", "past": "heirs"}]
            }),
        ),
        T,
        false,
    );
    let exp = get_expect(&r_end);
    match share::put(&w.conn, &w.acct, &r_end, Some(&exp), &json!({"mode": "friends"}), T).unwrap_err() {
        share::ShareError::CannotShare(m) => {
            assert_eq!(
                m,
                "Only a remap where one member became one other member, with no end date, can be shared for now."
            )
        }
        other => panic!("expected shape refusal, got {other:?}"),
    }

    // #7: past != heirs
    let r_keep = uid(132);
    push(
        &w.conn,
        &w.s1,
        mk_op(
            &w.s1,
            63,
            "remap.create",
            1,
            Some(&r_keep),
            0,
            json!({
                "effective_at": T - 1000,
                "scope": "partial",
                "entries": [{"id": "e1", "from": [&w.kit], "to": [&w.kb], "mode": "replaced", "past": "keep"}]
            }),
        ),
        T,
        false,
    );
    let exp = get_expect(&r_keep);
    match share::put(&w.conn, &w.acct, &r_keep, Some(&exp), &json!({"mode": "friends"}), T).unwrap_err() {
        share::ShareError::CannotShare(m) => {
            assert_eq!(m, "Only a remap that also changes earlier messages can be shared for now.")
        }
        other => panic!("expected past refusal, got {other:?}"),
    }

    // #8: starts later
    let r_future = uid(133);
    push(&w.conn, &w.s1, simple_remap(&w.s1, 64, &r_future, &w.kit, &w.kb, T + 60_000), T, false);
    let exp = get_expect(&r_future);
    match share::put(&w.conn, &w.acct, &r_future, Some(&exp), &json!({"mode": "friends"}), T).unwrap_err() {
        share::ShareError::CannotShare(m) => assert_eq!(m, "This remap hasn’t started yet. Share it once it has."),
        other => panic!("expected future refusal, got {other:?}"),
    }

    // #9: deleted member
    let r_del = uid(134);
    push(&w.conn, &w.s1, simple_remap(&w.s1, 65, &r_del, &wren_del, &w.kb, T - 1000), T, false);
    let exp = get_expect(&r_del);
    match share::put(&w.conn, &w.acct, &r_del, Some(&exp), &json!({"mode": "friends"}), T).unwrap_err() {
        share::ShareError::CannotShare(m) => assert_eq!(m, "Del is deleted, so this can’t be shared."),
        other => panic!("expected deleted refusal, got {other:?}"),
    }

    // #10: archived member
    let r_arch = uid(135);
    push(&w.conn, &w.s1, simple_remap(&w.s1, 66, &r_arch, &w.kit, &wren_arch, T - 1000), T, false);
    let exp = get_expect(&r_arch);
    match share::put(&w.conn, &w.acct, &r_arch, Some(&exp), &json!({"mode": "friends"}), T).unwrap_err() {
        share::ShareError::CannotShare(m) => assert_eq!(m, "Arch is archived. Unarchive them first."),
        other => panic!("expected archived refusal, got {other:?}"),
    }

    // #11: member in another live share (including opposite side: kit -> kb live, kb -> ash clashes on kb!)
    let r_ok1 = uid(136);
    let r_clash = uid(137);
    push(&w.conn, &w.s1, simple_remap(&w.s1, 67, &r_ok1, &w.kit, &w.kb, T - 1000), T, false);
    push(&w.conn, &w.s1, simple_remap(&w.s1, 68, &r_clash, &w.kb, &ash, T - 1000), T, false);
    let exp1 = get_expect(&r_ok1);
    share::put(&w.conn, &w.acct, &r_ok1, Some(&exp1), &json!({"mode": "friends"}), T).unwrap();
    let exp_clash = get_expect(&r_clash);
    match share::put(&w.conn, &w.acct, &r_clash, Some(&exp_clash), &json!({"mode": "friends"}), T).unwrap_err() {
        share::ShareError::CannotShare(m) => {
            assert_eq!(m, "Kb is already in another remap you share. Stop sharing that one first.")
        }
        other => panic!("expected clash refusal, got {other:?}"),
    }

    // Malformed / private audience -> 400
    let exp_edit = get_expect(&r_ok1);
    assert!(matches!(
        share::put(&w.conn, &w.acct, &r_ok1, Some(&exp_edit), &json!({"mode": "private"}), T),
        Err(share::ShareError::BadAudience)
    ));

    // #12: bucket missing / deleted
    let b_del = uid(140);
    push(&w.conn, &w.s1, bucket_op(&w.s1, 69, &b_del, "Close"), T, false);
    push(&w.conn, &w.s1, mk_op(&w.s1, 70, "bucket.delete", 1, Some(&b_del), 0, json!({})), T, false);
    for bid in [&uid(998), &b_del] {
        match share::put(&w.conn, &w.acct, &r_ok1, Some(&exp_edit), &json!({"mode": "buckets", "bucket_ids": [bid]}), T)
            .unwrap_err()
        {
            share::ShareError::CannotShare(m) => {
                assert_eq!(m, "That bucket doesn’t exist anymore. Choose another one.")
            }
            other => panic!("expected bad bucket refusal, got {other:?}"),
        }
    }
}

/// Purge of either member (`from` or `to`), the remap itself, the owner account, and a reader
/// account; plus verifying neither table enters an account SQLite export.
#[test]
fn purge_member_remap_account_and_no_export() {
    let _on = share::enable_for_test();
    let dir = TempDir::new("purge_no_export");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let mut cfg = Config::default();
    cfg.server.data_dir = data.clone();

    let mut conn = db::open(&cfg.db_path()).unwrap();
    db::migrate(&mut conn).unwrap();
    let (acct, reader) = (uid(1), uid(3));
    let (s, _) = make_account(&conn, &acct, "owner");
    conn.execute("UPDATE account SET kind = 'system' WHERE id = ?1", [&acct]).unwrap();
    let _ = make_account(&conn, &reader, "reader");

    let mut seq = 1u64;
    let mut make_pair = |conn: &Connection, m1: &str, m2: &str, rid: &str| -> (String, String, String) {
        let op_from =
            push(conn, &s, mk_op(&s, seq, "member.create", 1, Some(m1), 0, json!({"name": "From"})), T, false);
        seq += 1;
        let op_to = push(conn, &s, mk_op(&s, seq, "member.create", 1, Some(m2), 0, json!({"name": "To"})), T, false);
        seq += 1;
        let op_rm = push(conn, &s, simple_remap(&s, seq, rid, m1, m2, T - 1000), T, false);
        seq += 1;
        let exp = share::list(conn, &acct, T).unwrap().items.into_iter().find(|i| i.remap_id == rid).unwrap().expect;
        share::put(conn, &acct, rid, Some(&exp), &json!({"mode": "friends"}), T).unwrap();
        conn.execute(
            "INSERT INTO remap_share_reader (account_id, remap_id, reader_id, accepted_at, draws, due_at, released_at)
             VALUES (?1, ?2, ?3, ?4, '[0.5]', ?5, ?5)",
            params![acct, rid, reader, T, T + 1],
        )
        .unwrap();
        (op_from.id, op_to.id, op_rm.id)
    };

    let (f1_op, _, _) = make_pair(&conn, &uid(10), &uid(11), &uid(101));
    let (_, t2_op, _) = make_pair(&conn, &uid(12), &uid(13), &uid(102));
    let (_, _, r3_op) = make_pair(&conn, &uid(14), &uid(15), &uid(103));
    let (_, _, _) = make_pair(&conn, &uid(16), &uid(17), &uid(104));

    make_pair(&conn, &uid(18), &uid(19), &uid(105));
    let first = push(&conn, &s, bucket_op(&s, 16, &uid(201), "First"), T, false);
    push(&conn, &s, bucket_op(&s, 17, &uid(202), "Second"), T, false);
    let revision =
        share::list(&conn, &acct, T).unwrap().items.into_iter().find(|i| i.remap_id == uid(105)).unwrap().expect;
    let audience = json!({"mode":"buckets","bucket_ids":[uid(201),uid(202)]});
    share::put(&conn, &acct, &uid(105), Some(&revision), &audience, T).unwrap();
    // A surviving bucket must not keep the purged id in a live audience.
    purge::run(&cfg, &mut conn, &purge::Target::Op(first.id), "test").unwrap();
    assert!(share_state(&conn, &acct, &uid(105)).is_none());

    // Export check: neither `remap_share` nor `remap_share_reader` rows enter SQLite export.
    let exp_bytes = exports::sqlite_copy(&conn, &acct, dir.path()).unwrap();
    let exp_path = dir.path().join("export.sqlite");
    std::fs::write(&exp_path, exp_bytes).unwrap();
    let exp_conn = Connection::open(&exp_path).unwrap();
    for table in ["remap_share", "remap_share_reader"] {
        let n: i64 = exp_conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0, "{table} must never be exported");
    }
    drop(exp_conn);

    // 1. Purge `from` member -> share 101 and its reader go.
    purge::run(&cfg, &mut conn, &purge::Target::Op(f1_op), "test").unwrap();
    assert!(share_state(&conn, &acct, &uid(101)).is_none());
    let r101: i64 = conn
        .query_row("SELECT count(*) FROM remap_share_reader WHERE remap_id = ?1", [uid(101)], |r| r.get(0))
        .unwrap();
    assert_eq!(r101, 0);

    // 2. Purge `to` member -> share 102 and its reader go.
    purge::run(&cfg, &mut conn, &purge::Target::Op(t2_op), "test").unwrap();
    assert!(share_state(&conn, &acct, &uid(102)).is_none());

    // 3. Purge remap op -> share 103 and its reader go.
    purge::run(&cfg, &mut conn, &purge::Target::Op(r3_op), "test").unwrap();
    assert!(share_state(&conn, &acct, &uid(103)).is_none());

    // 4. Purge reader account -> reader rows go, share 104 stays.
    purge::run(&cfg, &mut conn, &purge::Target::Account(reader.clone()), "test").unwrap();
    assert!(share_state(&conn, &acct, &uid(104)).is_some());
    let rem_readers: i64 = conn
        .query_row("SELECT count(*) FROM remap_share_reader WHERE reader_id = ?1", [&reader], |r| r.get(0))
        .unwrap();
    assert_eq!(rem_readers, 0);

    // 5. Purge owner account -> share 104 goes.
    purge::run(&cfg, &mut conn, &purge::Target::Account(acct.clone()), "test").unwrap();
    let rem_shares: i64 = conn.query_row("SELECT count(*) FROM remap_share", [], |r| r.get(0)).unwrap();
    assert_eq!(rem_shares, 0);
}

/// HTTP-level test: foreign remap id gives no hint, write bar (suspended) blocks both PUT and
/// DELETE, API tokens are rejected (device sessions only), `Cache-Control: private, no-store` is
/// set, and with the off constant nothing changes for anybody.
#[tokio::test(flavor = "multi_thread")]
async fn http_routes_foreign_id_write_bar_device_only_and_off_constant() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    let state = Shared::new(conn, Config::default()).unwrap();
    let app = chorus_server::app::router(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}/api/v1");
    let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();

    // Enrol two system accounts A and B via invites.
    let enrol = |handle: &str, seed: u8| {
        let state = state.clone();
        let client = client.clone();
        let base = base.clone();
        let handle = handle.to_string();
        async move {
            let code = {
                let c = state.db.write(chorus_server::metrics::Class::RestWrite);
                auth::create_invite(
                    &c,
                    auth::InviteKind::System,
                    None,
                    "test",
                    auth::INVITE_TTL_MS,
                    1,
                    chorus_server::now_ms(),
                )
                .unwrap()
            };
            let sk = p256::ecdsa::SigningKey::from_slice(&[seed; 32]).unwrap();
            let pub_b64 = base64::engine::general_purpose::STANDARD
                .encode(sk.verifying_key().to_public_key_der().unwrap().as_bytes());
            let resp = client
                .post(format!("{base}/auth/redeem"))
                .json(&json!({
                    "code": code,
                    "device": {"name": format!("dev{seed}"), "platform": "cli", "public_key": pub_b64},
                    "account": {"display_name": handle, "handle": handle},
                }))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::CREATED);
            let r: Value = resp.json().await.unwrap();
            (
                r["account_id"].as_str().unwrap().to_string(),
                r["device_id"].as_str().unwrap().to_string(),
                r["session"].as_str().unwrap().to_string(),
            )
        }
    };

    let (acct_a, dev_a, tok_a) = enrol("alice", 11).await;
    let (_acct_b, _dev_b, tok_b) = enrol("bob", 12).await;

    // Seed two members and a simple remap for Alice.
    let (m1, m2, rid) = (uid(201), uid(202), uid(203));
    {
        let c = state.db.write(chorus_server::metrics::Class::RestWrite);
        let sa = session(acct_a.clone(), dev_a.clone());
        let now = chorus_server::now_ms();
        push(&c, &sa, mk_op(&sa, 1, "member.create", 1, Some(&m1), 0, json!({"name": "Wren"})), now, false);
        push(&c, &sa, mk_op(&sa, 2, "member.create", 1, Some(&m2), 0, json!({"name": "Ember"})), now, false);
        push(&c, &sa, simple_remap(&sa, 3, &rid, &m1, &m2, now - 1000), now, false);
    }

    // 0. Write bar (upgrade_required): before Alice's device states `ident2`, both PUT and DELETE
    // return 403 `upgrade_required` (even when sharing is off, and even with malformed JSON),
    // with `Cache-Control: private, no-store`, while GET still works.
    let r_gate_put = client
        .put(format!("{base}/remaps/{rid}/sharing"))
        .bearer_auth(&tok_a)
        .json(&json!({"expect": "x", "audience": {"mode": "friends"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(r_gate_put.status(), StatusCode::FORBIDDEN);
    assert_eq!(r_gate_put.headers().get("cache-control").unwrap(), "private, no-store");
    assert_eq!(r_gate_put.json::<Value>().await.unwrap()["error"]["code"], "upgrade_required");

    let r_gate_malformed = client
        .put(format!("{base}/remaps/{rid}/sharing"))
        .bearer_auth(&tok_a)
        .json(&json!({"expect": 123, "audience": {"mode": "friends"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(r_gate_malformed.status(), StatusCode::FORBIDDEN);
    assert_eq!(r_gate_malformed.headers().get("cache-control").unwrap(), "private, no-store");
    assert_eq!(r_gate_malformed.json::<Value>().await.unwrap()["error"]["code"], "upgrade_required");

    let r_gate_del = client.delete(format!("{base}/remaps/{rid}/sharing")).bearer_auth(&tok_a).send().await.unwrap();
    assert_eq!(r_gate_del.status(), StatusCode::FORBIDDEN);
    assert_eq!(r_gate_del.headers().get("cache-control").unwrap(), "private, no-store");
    assert_eq!(r_gate_del.json::<Value>().await.unwrap()["error"]["code"], "upgrade_required");

    // Now Alice's device states `ident2`.
    {
        let c = state.db.write(chorus_server::metrics::Class::RestWrite);
        c.execute("UPDATE device SET caps = '[\"ident2\"]' WHERE id = ?1", [&dev_a]).unwrap();
    }

    // 1. Default OFF constant: GET returns mode:"off", PUT returns 503 (even on malformed JSON),
    // DELETE still works!
    const { assert!(!share::ENABLED, "round 1 ships with ENABLED = false") };
    let r = client.get(format!("{base}/remaps/sharing")).bearer_auth(&tok_a).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.headers().get("cache-control").unwrap(), "private, no-store");
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["mode"], "off");
    assert_eq!(body["items"][0]["can_share"], false);
    assert_eq!(body["items"][0]["reason"], share::ERR_SWITCHED_OFF);
    assert_eq!(body["items"][0]["readers"], "none");
    let exp_off = body["items"][0]["expect"].as_str().unwrap().to_string();

    let r_put_off = client
        .put(format!("{base}/remaps/{rid}/sharing"))
        .bearer_auth(&tok_a)
        .json(&json!({"expect": exp_off, "audience": {"mode": "friends"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(r_put_off.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(r_put_off.headers().get("cache-control").unwrap(), "private, no-store");
    let b_put_off: Value = r_put_off.json().await.unwrap();
    assert_eq!(b_put_off["error"]["code"], "not_on_this_server_yet");

    let r_put_off_malformed = client
        .put(format!("{base}/remaps/{rid}/sharing"))
        .bearer_auth(&tok_a)
        .json(&json!({"expect": 123, "audience": {"mode": "friends"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(r_put_off_malformed.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(r_put_off_malformed.headers().get("cache-control").unwrap(), "private, no-store");
    assert_eq!(r_put_off_malformed.json::<Value>().await.unwrap()["error"]["code"], "not_on_this_server_yet");

    let r_del_off = client.delete(format!("{base}/remaps/{rid}/sharing")).bearer_auth(&tok_a).send().await.unwrap();
    assert_eq!(r_del_off.status(), StatusCode::OK);
    assert_eq!(r_del_off.headers().get("cache-control").unwrap(), "private, no-store");

    // Turn sharing on for this server's lanes to test active HTTP flows.
    state.remap_sharing_for_test.store(true, Relaxed);

    // 2. API token is rejected (device sessions only), and every 401 carries `private, no-store`.
    let api_tok: Value = client
        .post(format!("{base}/tokens"))
        .bearer_auth(&tok_a)
        .json(&json!({"name": "t", "scopes": ["read:front", "write:front"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pat = api_tok["token"].as_str().unwrap();
    let r_pat_get = client.get(format!("{base}/remaps/sharing")).bearer_auth(pat).send().await.unwrap();
    assert_eq!(r_pat_get.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(r_pat_get.headers().get("cache-control").unwrap(), "private, no-store");

    let r_pat_put = client
        .put(format!("{base}/remaps/{rid}/sharing"))
        .bearer_auth(pat)
        .json(&json!({"expect": "x", "audience": {"mode": "friends"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(r_pat_put.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(r_pat_put.headers().get("cache-control").unwrap(), "private, no-store");

    let r_pat_del = client.delete(format!("{base}/remaps/{rid}/sharing")).bearer_auth(pat).send().await.unwrap();
    assert_eq!(r_pat_del.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(r_pat_del.headers().get("cache-control").unwrap(), "private, no-store");

    // 3. Another account's remap id gives 404 byte-for-byte identical to a nonexistent id.
    let ghost = uid(999);
    let b_put_foreign = client
        .put(format!("{base}/remaps/{rid}/sharing"))
        .bearer_auth(&tok_b)
        .json(&json!({"expect": "x", "audience": {"mode": "friends"}}))
        .send()
        .await
        .unwrap();
    let b_put_ghost = client
        .put(format!("{base}/remaps/{ghost}/sharing"))
        .bearer_auth(&tok_b)
        .json(&json!({"expect": "x", "audience": {"mode": "friends"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(b_put_foreign.status(), StatusCode::NOT_FOUND);
    assert_eq!(b_put_foreign.text().await.unwrap(), b_put_ghost.text().await.unwrap());

    let b_del_foreign = client.delete(format!("{base}/remaps/{rid}/sharing")).bearer_auth(&tok_b).send().await.unwrap();
    let b_del_ghost = client.delete(format!("{base}/remaps/{ghost}/sharing")).bearer_auth(&tok_b).send().await.unwrap();
    assert_eq!(b_del_foreign.status(), StatusCode::NOT_FOUND);
    assert_eq!(b_del_foreign.text().await.unwrap(), b_del_ghost.text().await.unwrap());

    // 4. Write bar (suspended): blocks both PUT and DELETE with 403 `suspended`, while GET works.
    {
        let c = state.db.write(chorus_server::metrics::Class::RestWrite);
        accounts::suspend(&c, &acct_a, "test", chorus_server::now_ms()).unwrap();
    }
    assert_eq!(
        client.get(format!("{base}/remaps/sharing")).bearer_auth(&tok_a).send().await.unwrap().status(),
        StatusCode::OK
    );
    let r_susp_put = client
        .put(format!("{base}/remaps/{rid}/sharing"))
        .bearer_auth(&tok_a)
        .json(&json!({"expect": "x", "audience": {"mode": "friends"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(r_susp_put.status(), StatusCode::FORBIDDEN);
    assert_eq!(r_susp_put.headers().get("cache-control").unwrap(), "private, no-store");
    assert_eq!(r_susp_put.json::<Value>().await.unwrap()["error"]["code"], "suspended");

    let r_susp_malformed = client
        .put(format!("{base}/remaps/{rid}/sharing"))
        .bearer_auth(&tok_a)
        .json(&json!({"expect": 123, "audience": {"mode": "friends"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(r_susp_malformed.status(), StatusCode::FORBIDDEN);
    assert_eq!(r_susp_malformed.headers().get("cache-control").unwrap(), "private, no-store");
    assert_eq!(r_susp_malformed.json::<Value>().await.unwrap()["error"]["code"], "suspended");

    let r_susp_del = client.delete(format!("{base}/remaps/{rid}/sharing")).bearer_auth(&tok_a).send().await.unwrap();
    assert_eq!(r_susp_del.status(), StatusCode::FORBIDDEN);
    assert_eq!(r_susp_del.headers().get("cache-control").unwrap(), "private, no-store");
    assert_eq!(r_susp_del.json::<Value>().await.unwrap()["error"]["code"], "suspended");

    // Resume and verify malformed JSON + full PUT -> 409 stale -> DELETE round trip over HTTP.
    {
        let c = state.db.write(chorus_server::metrics::Class::RestWrite);
        accounts::resume(&c, &acct_a, chorus_server::now_ms()).unwrap();
    }
    let r_bad_json = client
        .put(format!("{base}/remaps/{rid}/sharing"))
        .bearer_auth(&tok_a)
        .json(&json!({"expect": 123, "audience": {"mode": "friends"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(r_bad_json.status(), StatusCode::BAD_REQUEST);
    assert_eq!(r_bad_json.headers().get("cache-control").unwrap(), "private, no-store");

    let r_raw_bad = client
        .put(format!("{base}/remaps/{rid}/sharing"))
        .bearer_auth(&tok_a)
        .header("content-type", "application/json")
        .body("{not valid json")
        .send()
        .await
        .unwrap();
    assert_eq!(r_raw_bad.status(), StatusCode::BAD_REQUEST);
    assert_eq!(r_raw_bad.headers().get("cache-control").unwrap(), "private, no-store");
    let list: Value =
        client.get(format!("{base}/remaps/sharing")).bearer_auth(&tok_a).send().await.unwrap().json().await.unwrap();
    assert_eq!(list["mode"], "on");
    let exp = list["items"][0]["expect"].as_str().unwrap().to_string();
    let put_ok: Value = client
        .put(format!("{base}/remaps/{rid}/sharing"))
        .bearer_auth(&tok_a)
        .json(&json!({"expect": exp, "audience": {"mode": "friends"}}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(put_ok["state"], "on");
    assert_eq!(put_ok["readers"], "none");

    // Stale PUT returns 409 with `error.code == "sharing_changed"` and present `item`.
    let r_stale = client
        .put(format!("{base}/remaps/{rid}/sharing"))
        .bearer_auth(&tok_a)
        .json(&json!({"expect": exp, "audience": {"mode": "followers"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(r_stale.status(), StatusCode::CONFLICT);
    assert_eq!(r_stale.headers().get("cache-control").unwrap(), "private, no-store");
    let b_stale: Value = r_stale.json().await.unwrap();
    assert_eq!(b_stale["error"]["code"], "sharing_changed");
    assert_eq!(b_stale["item"]["expect"], put_ok["expect"]);

    // DELETE stops sharing without an expect.
    let del_ok: Value = client
        .delete(format!("{base}/remaps/{rid}/sharing"))
        .bearer_auth(&tok_a)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(del_ok["state"], "off");
    assert_ne!(del_ok["expect"], put_ok["expect"]);

    srv.abort();
}

/// R1 Astra finding 1: purging an unrelated entity with the same ID (e.g. a `bucket.set`
/// matching a stopped remap ID or a live share's endpoint, or another account's `remap.create`)
/// must preserve the Stop revision, reject a delayed PUT with 409, and retain unrelated live
/// shares and readers.
#[test]
fn unrelated_purge_preserves_stop_revision_and_live_shares() {
    let _on = share::enable_for_test();
    let dir = TempDir::new("unrelated_purge");
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let mut cfg = Config::default();
    cfg.server.data_dir = data;

    let mut conn = db::open(&cfg.db_path()).unwrap();
    db::migrate(&mut conn).unwrap();
    let (acct_a, acct_b, reader) = (uid(1), uid(2), uid(3));
    let (sa, _) = make_account(&conn, &acct_a, "alpha");
    let (sb, _) = make_account(&conn, &acct_b, "beta");
    conn.execute("UPDATE account SET kind = 'system' WHERE id IN (?1, ?2)", params![acct_a, acct_b]).unwrap();
    let _ = make_account(&conn, &reader, "reader");

    // Account A: members m1, m2, m3, m4; absent remap X (m1 -> m2) and live remap R_live (m3 -> m4).
    let (m1, m2, m3, m4) = (uid(10), uid(11), uid(12), uid(13));
    let (rid_x, rid_live) = (uid(200), uid(201));
    push(&conn, &sa, mk_op(&sa, 1, "member.create", 1, Some(&m1), 0, json!({"name": "M1"})), T, false);
    push(&conn, &sa, mk_op(&sa, 2, "member.create", 1, Some(&m2), 0, json!({"name": "M2"})), T, false);
    push(&conn, &sa, mk_op(&sa, 3, "member.create", 1, Some(&m3), 0, json!({"name": "M3"})), T, false);
    push(&conn, &sa, mk_op(&sa, 4, "member.create", 1, Some(&m4), 0, json!({"name": "M4"})), T, false);
    push(&conn, &sa, simple_remap(&sa, 5, &rid_x, &m1, &m2, T - 1000), T, false);
    push(&conn, &sa, simple_remap(&sa, 6, &rid_live, &m3, &m4, T - 1000), T, false);

    // Read absent remap X (`none:<branch>`), then Stop X.
    let list0 = share::list(&conn, &acct_a, T).unwrap();
    let stale_none = list0.items.iter().find(|i| i.remap_id == rid_x).unwrap().expect.clone();
    assert!(stale_none.starts_with("none:"));
    let stopped = share::stop(&conn, &acct_a, &rid_x, T + 1).unwrap();
    assert_eq!(stopped.state, "off");
    assert_ne!(stopped.expect, stale_none);

    // Share R_live and attach a reader row.
    let exp_live = list0.items.iter().find(|i| i.remap_id == rid_live).unwrap().expect.clone();
    let live = share::put(&conn, &acct_a, &rid_live, Some(&exp_live), &json!({"mode": "friends"}), T + 2).unwrap();
    assert_eq!(live.state, "on");
    conn.execute(
        "INSERT INTO remap_share_reader (account_id, remap_id, reader_id, accepted_at, draws, due_at, released_at)
         VALUES (?1, ?2, ?3, ?4, '[0.5]', ?5, ?5)",
        params![acct_a, rid_live, reader, T + 2, T + 3],
    )
    .unwrap();

    // Push unrelated ops sharing bare IDs:
    // 1) A's bucket.set with entity_id == rid_x
    // 2) A's bucket.set with entity_id == m3 (R_live's from_id)
    // 3) B's bucket.set with entity_id == m4 (R_live's to_id)
    let b_same_x = push(&conn, &sa, bucket_op(&sa, 7, &rid_x, "SameAsX"), T + 4, false);
    let b_same_m3 = push(&conn, &sa, bucket_op(&sa, 8, &m3, "SameAsM3"), T + 5, false);
    let b_other_m4 = push(&conn, &sb, bucket_op(&sb, 101, &m4, "OtherSameAsM4"), T + 6, false);

    // Purge all three unrelated ops.
    for op_id in [b_same_x.id, b_same_m3.id, b_other_m4.id] {
        purge::run(&cfg, &mut conn, &purge::Target::Op(op_id), "test").unwrap();
    }

    // Stop's off row and revision must survive intact, and the delayed PUT must still be refused (409).
    assert_eq!(share_state(&conn, &acct_a, &rid_x), Some(("off".into(), stopped.expect.clone())));
    let err = share::put(&conn, &acct_a, &rid_x, Some(&stale_none), &json!({"mode": "friends"}), T + 10)
        .expect_err("delayed PUT with pre-Stop none:<branch> must still be refused after unrelated purges");
    assert!(matches!(err, share::ShareError::Changed(item) if item.state == "off" && item.expect == stopped.expect));

    // Unrelated live share and its reader must remain untouched.
    assert_eq!(share_state(&conn, &acct_a, &rid_live), Some(("on".into(), live.expect)));
    let readers: i64 = conn
        .query_row(
            "SELECT count(*) FROM remap_share_reader WHERE account_id = ?1 AND remap_id = ?2",
            params![acct_a, rid_live],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(readers, 1, "unrelated purge must retain live share readers");
}

/// R1 Astra finding 2: damaged projection data (`NULL` or non-integer `effective_at`, on the
/// target remap or an unrelated remap) must never block `Stop` (including with the switch off),
/// and must never coerce `NULL` `effective_at` to `0` — damaged owned creates remain addressable
/// and are refused on `PUT` with A4's damaged-data 422.
#[test]
fn damaged_projection_allows_stop_and_refuses_put() {
    let _on = share::enable_for_test();
    let w = system("damaged_proj");
    let (m3, m4) = (uid(81), uid(82));
    push(&w.conn, &w.s1, mk_op(&w.s1, 35, "member.create", 1, Some(&m3), 0, json!({"name": "Ash"})), T, false);
    push(&w.conn, &w.s1, mk_op(&w.s1, 36, "member.create", 1, Some(&m4), 0, json!({"name": "Birch"})), T, false);

    let (r_live, r_null_eff, r_bad_type) = (uid(210), uid(211), uid(212));
    push(&w.conn, &w.s1, simple_remap(&w.s1, 37, &r_live, &w.kit, &w.kb, T - 1000), T, false);
    // Future remap whose effective_at will be damaged to NULL.
    push(&w.conn, &w.s1, simple_remap(&w.s1, 38, &r_null_eff, &m3, &m4, T + 60_000), T, false);
    push(&w.conn, &w.s1, simple_remap(&w.s1, 39, &r_bad_type, &m3, &m4, T - 1000), T, false);

    // Share r_live and seed a reader row.
    let exp_live =
        share::list(&w.conn, &w.acct, T).unwrap().items.into_iter().find(|i| i.remap_id == r_live).unwrap().expect;
    let live = share::put(&w.conn, &w.acct, &r_live, Some(&exp_live), &json!({"mode": "friends"}), T + 1).unwrap();
    w.conn
        .execute(
            "INSERT INTO remap_share_reader (account_id, remap_id, reader_id, accepted_at, draws, due_at, released_at)
             VALUES (?1, ?2, ?3, ?4, '[0.5]', ?5, ?5)",
            params![w.acct, r_live, uid(99), T + 1, T + 2],
        )
        .unwrap();

    // Corrupt projection rows directly (both values are allowed by non-STRICT migration 0042).
    w.conn.execute("UPDATE remap SET effective_at = NULL WHERE id = ?1", [&r_null_eff]).unwrap();
    w.conn.execute("UPDATE remap SET effective_at = 'not-an-int' WHERE id = ?1", [&r_bad_type]).unwrap();

    // 1. GET stays working; damaged owned creates remain addressable with ERR_DAMAGED.
    let list = share::list(&w.conn, &w.acct, T + 3).unwrap();
    let item_null = list.items.iter().find(|i| i.remap_id == r_null_eff).expect("NULL effective_at stays listed");
    assert!(!item_null.can_share);
    assert_eq!(item_null.reason.as_deref(), Some(share::ERR_DAMAGED));
    let item_bad = list.items.iter().find(|i| i.remap_id == r_bad_type).expect("non-int effective_at stays listed");
    assert!(!item_bad.can_share);
    assert_eq!(item_bad.reason.as_deref(), Some(share::ERR_DAMAGED));

    // 2. PUT on NULL or non-integer effective_at refuses with A4's damaged-data 422 (never treats NULL as 0).
    for (rid, exp) in [(&r_null_eff, &item_null.expect), (&r_bad_type, &item_bad.expect)] {
        match share::put(&w.conn, &w.acct, rid, Some(exp), &json!({"mode": "friends"}), T + 4).unwrap_err() {
            share::ShareError::CannotShare(msg) => assert_eq!(msg, share::ERR_DAMAGED),
            other => panic!("expected CannotShare(ERR_DAMAGED) for {rid}, got {other:?}"),
        }
    }

    // 3. Stop on r_live succeeds even with unrelated corrupt remap rows: clears readers and rotates.
    let stopped_live = share::stop(&w.conn, &w.acct, &r_live, T + 5).unwrap();
    assert_eq!(stopped_live.state, "off");
    assert_ne!(stopped_live.expect, live.expect);
    let rem_readers: i64 = w
        .conn
        .query_row("SELECT count(*) FROM remap_share_reader WHERE remap_id = ?1", [&r_live], |r| r.get(0))
        .unwrap();
    assert_eq!(rem_readers, 0, "Stop must clear readers despite unrelated corrupt projection");

    // 4. Corrupt r_live itself, re-seed live share + reader, and verify Stop works both ON and OFF.
    w.conn.execute("UPDATE remap SET effective_at = 'corrupt' WHERE id = ?1", [&r_live]).unwrap();
    w.conn
        .execute(
            "UPDATE remap_share SET state = 'on', revision = 'rev-live-1', from_id = ?2, to_id = ?3, audience = '{\"mode\":\"friends\"}'
             WHERE account_id = ?1 AND remap_id = ?4",
            params![w.acct, w.kit, w.kb, r_live],
        )
        .unwrap();
    w.conn
        .execute(
            "INSERT INTO remap_share_reader (account_id, remap_id, reader_id, accepted_at, draws, due_at, released_at)
             VALUES (?1, ?2, ?3, ?4, '[0.5]', ?5, ?5)",
            params![w.acct, r_live, uid(99), T + 6, T + 7],
        )
        .unwrap();

    let stopped_corrupt_on = share::stop(&w.conn, &w.acct, &r_live, T + 8).unwrap();
    assert_eq!(stopped_corrupt_on.state, "off");
    assert_ne!(stopped_corrupt_on.expect, "rev-live-1");
    assert!(!stopped_corrupt_on.can_share);
    assert_eq!(stopped_corrupt_on.reason.as_deref(), Some(share::ERR_DAMAGED));
    let rem_readers: i64 = w
        .conn
        .query_row("SELECT count(*) FROM remap_share_reader WHERE remap_id = ?1", [&r_live], |r| r.get(0))
        .unwrap();
    assert_eq!(rem_readers, 0);

    // Same with the switch OFF: Stop still clears readers and rotates.
    {
        let _off = share::disable_for_test();
        w.conn
            .execute(
                "UPDATE remap_share SET state = 'on', revision = 'rev-live-2', from_id = ?2, to_id = ?3, audience = '{\"mode\":\"friends\"}'
                 WHERE account_id = ?1 AND remap_id = ?4",
                params![w.acct, w.kit, w.kb, r_live],
            )
            .unwrap();
        w.conn
            .execute(
                "INSERT INTO remap_share_reader (account_id, remap_id, reader_id, accepted_at, draws, due_at, released_at)
                 VALUES (?1, ?2, ?3, ?4, '[0.5]', ?5, ?5)",
                params![w.acct, r_live, uid(99), T + 9, T + 10],
            )
            .unwrap();

        let stopped_corrupt_off = share::stop(&w.conn, &w.acct, &r_live, T + 11).unwrap();
        assert_eq!(stopped_corrupt_off.state, "off");
        assert_ne!(stopped_corrupt_off.expect, "rev-live-2");
        assert!(!stopped_corrupt_off.can_share);
        assert_eq!(stopped_corrupt_off.reason.as_deref(), Some(share::ERR_SWITCHED_OFF));
        let rem_readers: i64 = w
            .conn
            .query_row("SELECT count(*) FROM remap_share_reader WHERE remap_id = ?1", [&r_live], |r| r.get(0))
            .unwrap();
        assert_eq!(rem_readers, 0, "Stop with switch off must clear readers even when target row is corrupt");
    }
}

/// R1 Astra round-2 finding: ordinary `remap::load` must return `Err` on a damaged remap
/// (including non-integer/NULL `effective_at` or an undecodable row ID) rather than silently
/// returning an incomplete lineage, while sharing `GET` still lists the damaged create, `PUT`
/// refuses with 422 (`ERR_DAMAGED`), and `DELETE` (Stop) succeeds.
#[test]
fn ordinary_remap_load_fails_on_damaged_projection_while_sharing_stays_tolerant() {
    let _on = share::enable_for_test();
    let w = system("ordinary_load_damaged");
    let rid = uid(220);
    push(&w.conn, &w.s1, simple_remap(&w.s1, 40, &rid, &w.kit, &w.kb, T - 1000), T, false);

    // Baseline: ordinary load succeeds and contains the remap.
    let ok = remap::load(&w.conn, &w.acct).expect("healthy remap loads cleanly");
    assert_eq!(ok.remaps.len(), 1);
    assert_eq!(ok.remaps[0].id, rid);

    // Corrupt `effective_at` to a non-integer value: ordinary `remap::load` must fail.
    w.conn.execute("UPDATE remap SET effective_at = 'not-an-int' WHERE id = ?1", [&rid]).unwrap();
    assert!(
        remap::load(&w.conn, &w.acct).is_err(),
        "ordinary remap::load must return Err on damaged effective_at instead of incomplete lineage"
    );

    // Sharing GET still lists the damaged create, PUT refuses with 422, and Stop succeeds.
    let list = share::list(&w.conn, &w.acct, T + 1).expect("sharing GET stays tolerant");
    let item = list.items.iter().find(|i| i.remap_id == rid).expect("damaged create stays listed");
    assert!(!item.can_share);
    assert_eq!(item.reason.as_deref(), Some(share::ERR_DAMAGED));

    match share::put(&w.conn, &w.acct, &rid, Some(&item.expect), &json!({"mode": "friends"}), T + 2).unwrap_err() {
        share::ShareError::CannotShare(msg) => assert_eq!(msg, share::ERR_DAMAGED),
        other => panic!("expected CannotShare(ERR_DAMAGED), got {other:?}"),
    }

    let stopped = share::stop(&w.conn, &w.acct, &rid, T + 3).expect("Stop succeeds on damaged remap");
    assert_eq!(stopped.state, "off");
    assert_ne!(stopped.expect, item.expect);

    // Restore `effective_at` and test an undecodable row ID (BLOB in `remap.id`): ordinary
    // `remap::load` must also fail instead of silently skipping the row.
    w.conn.execute("UPDATE remap SET effective_at = ?2 WHERE id = ?1", params![rid, T - 1000]).unwrap();
    assert!(remap::load(&w.conn, &w.acct).is_ok());
    w.conn
        .execute(
            "INSERT INTO remap (id, account_id, effective_at, scope, created_at, hlc, op_id)
             VALUES (X'ff', ?1, ?2, 'partial', ?2, '0-0-0', 'op-blob')",
            params![w.acct, T - 1000],
        )
        .unwrap();
    assert!(
        remap::load(&w.conn, &w.acct).is_err(),
        "ordinary remap::load must return Err when a row id is undecodable"
    );
    // Sharing GET still works and lists the healthy remap.
    let list2 = share::list(&w.conn, &w.acct, T + 4).expect("sharing GET tolerates undecodable row id");
    assert!(list2.items.iter().any(|i| i.remap_id == rid));
}

#[path = "remap_share/settling.rs"]
mod settling;
