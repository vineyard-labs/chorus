//! I2a2a round 4: `chorus-server account repair-held` (D-546). A repaired account stays repaired, the
//! server can be backed up again, and nothing that was held comes out by the repair.

use std::collections::BTreeSet;

use chorus_core::identity::held::{self as core_held, Part};
use chorus_server::{backup, held, ingest, project, purge};
use rusqlite::{Connection, params};

use crate::identity_held::{
    holds_on_op, is_quarantined, own_body_ids, published_body_ids, push, resolve_op, split_op, switch_op, uid,
};
use crate::identity_held_effects::{T, World, world};

/// The ledger's rows changed and signed again: whole, but not what a replay of the log gives. A
/// rebuild keeps such a ledger, and makes the caches follow it.
fn tamper(conn: &mut Connection, acct: &str, sql: &str) {
    assert!(conn.execute(sql, []).unwrap() > 0, "{sql}");
    let hash = held::compute_integrity_hash_for_test(conn, acct).unwrap();
    conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash=?1 WHERE account_id=?2", params![hash, acct])
        .unwrap();
    project::rebuild(conn).unwrap();
}

fn items(conn: &Connection) -> Vec<String> {
    let mut st = conn.prepare("SELECT item_id FROM front_held ORDER BY item_id").unwrap();
    st.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

/// `w` through everything that checks its ledger again: a server start, a CLI command, a rebuild, a
/// backup and its test restore.
fn stays_repaired(w: World, published: &[String]) {
    let World { env, lock, conn, acct, .. } = w;
    for table in ["follow", "space_sharing", "space_member", "space"] {
        conn.execute(&format!("DELETE FROM {table}"), []).unwrap();
    }
    drop((conn, lock));
    let ok = |conn: &Connection, when: &str| {
        assert!(!is_quarantined(conn, &acct), "{when}: quarantined again");
        assert_eq!(published_body_ids(conn, &acct), published, "{when}");
        assert!(!held::repair_account(conn, &acct).unwrap().repaired, "{when}: there is nothing left to repair");
    };
    {
        let (_l, mut conn) = env.open_server();
        ok(&conn, "restarted");
        project::rebuild(&mut conn).unwrap();
        ok(&conn, "rebuilt");
    }
    ok(&chorus_server::open_for_cli(&env.cfg).unwrap(), "a CLI command");
    let snap = backup::create(&env.cfg, None).unwrap();
    backup::check_restorable(&snap, &env.root).unwrap();
    ok(&env.open_server().1, "backed up");
}

fn purge_op(w: &mut World, id: &str) {
    purge::run(&w.env.cfg, &mut w.conn, &purge::Target::Op(id.into()), "repair-test").unwrap();
}

fn turn_on_id(w: &World) -> String {
    w.conn
        .query_row("SELECT t_held_op FROM identity_ledger_checkpoint WHERE account_id=?1", [&w.acct], |r| r.get(0))
        .unwrap()
}

/// M1: the record that turned held review on is purged and the ledger is damaged. The purged record
/// still says when, so the repaired account keeps its turn-on and what waited since then waits.
#[test]
fn repair_after_the_turn_on_was_purged_lasts() {
    let _g = held::enable_ident3_for_test();
    for damage in [
        "DELETE FROM identity_ledger_checkpoint",
        "UPDATE identity_ledger_checkpoint SET integrity_hash = 'x'",
        "UPDATE identity_ledger_checkpoint SET rules = 7",
    ] {
        let mut w = world("repair-turn-on", &[]);
        push(&w.conn, &w.s1, switch_op(&w.s1, 31, &w.kit, T), T, false);
        let split = push(&w.conn, &w.s2, split_op(&w.s2, 32, &uid(50), &w.kit, &w.kb, &w.kc, 0), T + 1, false);
        let waiting = vec![core_held::item_id(&split.id, &Part::Whole)];
        assert_eq!(items(&w.conn), waiting);
        let on = turn_on_id(&w);
        purge_op(&mut w, &on);
        w.conn.execute(damage, []).unwrap();
        assert!(held::validate_account(&w.conn, &w.acct).unwrap(), "{damage}");
        assert!(published_body_ids(&w.conn, &w.acct).is_empty());

        let report = held::repair_account(&w.conn, &w.acct).unwrap();
        assert!(report.repaired, "{damage}: {report:?}");
        assert_eq!(report.withheld, 0, "{damage}: only the turn-on is gone, so the log proves the rest");
        assert_eq!(turn_on_id(&w), on, "{damage}: pinned to the purged record");
        assert_eq!(items(&w.conn), waiting, "{damage}: the late split still waits");
        let kit = vec![w.kit.clone()];
        stays_repaired(w, &kit);
    }
}

/// M1: with the evidence gone and an op purged that had held others, the log no longer says what was
/// held. Nothing from then on goes to followers until the owner says it anew.
#[test]
fn repair_keeps_hidden_what_the_log_cannot_prove() {
    let _g = held::enable_ident3_for_test();
    for (rows_left, purge_turn_on) in [(false, true), (true, true), (false, false)] {
        let mut w = world("repair-uncertain", &[]);
        let remap = push(&w.conn, &w.s2, split_op(&w.s2, 31, &uid(50), &w.kit, &w.kb, &w.kc, 99), T, false);
        // kit has two heirs now: which of them this is has to be asked
        let switch = push(&w.conn, &w.s1, switch_op(&w.s1, 32, &w.kit, T + 1), T + 1, false);
        assert_eq!(items(&w.conn), [core_held::item_id(&switch.id, &Part::Lineage)]);
        if purge_turn_on {
            let on = turn_on_id(&w);
            purge_op(&mut w, &on);
        }
        purge_op(&mut w, &remap.id);
        assert!(published_body_ids(&w.conn, &w.acct).is_empty(), "the switch still waits");
        w.conn.execute("DELETE FROM identity_ledger_checkpoint", []).unwrap();
        if !rows_left {
            w.conn.execute("DELETE FROM front_held", []).unwrap();
        }
        assert!(held::validate_account(&w.conn, &w.acct).unwrap());

        let report = held::repair_account(&w.conn, &w.acct).unwrap();
        assert!(report.repaired, "{report:?}");
        assert!(report.withheld > 0);
        assert!(published_body_ids(&w.conn, &w.acct).is_empty(), "the repair let out a switch that was held");
        assert_eq!(own_body_ids(&w.conn, &w.acct), [w.kit.clone()], "D-544: the owner sees it");
        // the owner's next switch is proven, and followers see again
        push(&w.conn, &w.s1, switch_op(&w.s1, 40, &w.rin, T + 5), T + 5, false);
        let rin = vec![w.rin.clone()];
        assert_eq!(published_body_ids(&w.conn, &w.acct), rin);
        stays_repaired(w, &rin);
    }
}

/// "Apply" on a switch's `#restored` item means nothing while the switch is proven. When the repair marks
/// the switch, that old decision must not confirm it; a decision made afterwards does.
#[test]
fn an_old_decision_does_not_confirm_what_the_repair_marks() {
    let _g = held::enable_ident3_for_test();
    let mut w = world("repair-early-apply", &[]);
    let remap = push(&w.conn, &w.s2, split_op(&w.s2, 31, &uid(50), &w.kit, &w.kb, &w.kc, 99), T, false);
    let switch = push(&w.conn, &w.s1, switch_op(&w.s1, 32, &w.kit, T + 1), T + 1, false);
    let restored = core_held::item_id(&switch.id, &Part::Restored);
    push(&w.conn, &w.s1, resolve_op(&w.s1, 33, &restored, "apply"), T + 2, false);
    purge_op(&mut w, &remap.id);
    assert!(published_body_ids(&w.conn, &w.acct).is_empty(), "the switch waits for its member");
    w.conn.execute("DELETE FROM identity_ledger_checkpoint", []).unwrap();
    w.conn.execute("DELETE FROM front_held", []).unwrap();
    assert!(held::validate_account(&w.conn, &w.acct).unwrap());

    let report = held::repair_account(&w.conn, &w.acct).unwrap();
    assert!(report.repaired, "{report:?}");
    assert!(published_body_ids(&w.conn, &w.acct).is_empty(), "the old decision let the switch out");
    push(&w.conn, &w.s1, resolve_op(&w.s1, 41, &restored, "apply"), T + 5, false);
    let kit = vec![w.kit.clone()];
    assert_eq!(published_body_ids(&w.conn, &w.acct), kit, "the owner's answer after the repair counts");
    stays_repaired(w, &kit);
}

/// M1: several records may have been the turn-on, and the first of them is purged. The first counts:
/// a later one would call what arrived in between history from before held review.
#[test]
fn repair_takes_the_first_possible_turn_on() {
    let _g = held::enable_ident3_for_test();
    let mut w = world("repair-first-on", &[]);
    push(&w.conn, &w.s1, switch_op(&w.s1, 31, &w.kit, T), T, false);
    let split = push(&w.conn, &w.s2, split_op(&w.s2, 32, &uid(50), &w.kit, &w.kb, &w.kc, 0), T + 1, false);
    push(&w.conn, &w.s1, holds_on_op(&w.s1, 33), T + 2, false);
    let on = turn_on_id(&w);
    purge_op(&mut w, &on);
    w.conn.execute("DELETE FROM identity_ledger_checkpoint", []).unwrap();
    w.conn.execute("DELETE FROM front_held", []).unwrap();
    assert!(held::validate_account(&w.conn, &w.acct).unwrap());
    let report = held::repair_account(&w.conn, &w.acct).unwrap();
    assert!(report.repaired, "{report:?}");
    assert_eq!(turn_on_id(&w), on);
    let lineage = chorus_server::remap::load(&w.conn, &w.acct).unwrap();
    assert!(lineage.remaps.is_empty(), "the split waited, so it still does");
    let waits: BTreeSet<_> =
        items(&w.conn).into_iter().filter_map(|i| Some(core_held::parse_item(&i)?.op_id.to_string())).collect();
    assert!(waits.contains(&split.id));
    stays_repaired(w, &[]);
}

/// The live ledger holds a switch the replay lets through.
fn hold_live_only(w: &mut World, switch: &str) {
    let item = core_held::item_id(switch, &Part::Lineage);
    let sql = format!(
        "INSERT INTO front_held(account_id,item_id,op_id,kind,front_id,reason,detail,decided_by,at_ingest)
         VALUES ('{0}','{item}','{switch}','front.change','{0}','lineage','[\"{1}\"]','{switch}',1)",
        w.acct, w.kit
    );
    tamper(&mut w.conn, &w.acct, &sql);
}

/// M2: one account whose live ledger and replay disagree stops the backups of the whole server, and
/// `repair-held` is the way out: the error names both.
#[test]
fn a_ledger_that_does_not_replay_is_named_and_repaired() {
    let _g = held::enable_ident3_for_test();
    // the live ledger lets through a split (and the switches read through it) that the replay holds
    let held_in_replay = |w: &mut World| tamper(&mut w.conn, &w.acct, "DELETE FROM front_held");

    for (name, late_split) in [("held live", false), ("held in the replay", true)] {
        let mut w = world("repair-replay", &[]);
        push(&w.conn, &w.s1, switch_op(&w.s1, 31, &w.rin, T), T, false);
        let switch = push(&w.conn, &w.s1, switch_op(&w.s1, 32, &w.kit, T + 1), T + 1, false);
        if late_split {
            push(&w.conn, &w.s2, split_op(&w.s2, 33, &uid(50), &w.kit, &w.kb, &w.kc, 0), T + 2, false);
            held_in_replay(&mut w);
        } else {
            hold_live_only(&mut w, &switch.id);
        }
        assert!(!held::validate_account(&w.conn, &w.acct).unwrap(), "{name}: whole, so nothing marks it");
        let why = held::verify_for_backup(&w.conn, &w.conn).unwrap_err();
        assert!(why.contains(&format!("chorus-server account repair-held {}", w.acct)), "{name}: {why}");
        let shown = published_body_ids(&w.conn, &w.acct);
        assert_eq!(shown.contains(&w.kit), late_split, "{name}");

        let report = held::repair_account(&w.conn, &w.acct).unwrap();
        assert!(report.repaired, "{name}: {report:?}");
        held::verify_for_backup(&w.conn, &w.conn).unwrap();
        assert!(chorus_server::remap::load(&w.conn, &w.acct).unwrap().remaps.is_empty(), "{name}");
        let shown_now = published_body_ids(&w.conn, &w.acct);
        assert!(shown_now.iter().all(|m| shown.contains(m)), "{name}: {shown:?} became {shown_now:?}");
        assert_eq!(own_body_ids(&w.conn, &w.acct), [w.kit.clone()], "{name}: the owner's own front");
        stays_repaired(w, &shown_now);
    }
}

/// What the owner confirmed of a restored switch does not answer a second reason it was held for. If
/// marking it cannot hide it, the account is quarantined: nobody sees it, and backups go on.
#[test]
fn a_repair_that_cannot_hide_something_quarantines() {
    let _g = held::enable_ident3_for_test();
    let mut w = world("repair-cannot", &[]);
    let switch = push(&w.conn, &w.s1, switch_op(&w.s1, 32, &w.kit, T), T, true);
    let restored = core_held::item_id(&switch.id, &Part::Restored);
    push(&w.conn, &w.s1, resolve_op(&w.s1, 33, &restored, "apply"), T + 1, false);
    assert_eq!(published_body_ids(&w.conn, &w.acct), [w.kit.clone()]);
    let item = core_held::item_id(&switch.id, &Part::Lineage);
    tamper(
        &mut w.conn,
        &w.acct,
        &format!(
            "INSERT INTO front_held(account_id,item_id,op_id,kind,front_id,reason,detail,decided_by)
             VALUES ('{0}','{item}','{1}','front.change','{0}','lineage','[\"{2}\"]','{1}')",
            w.acct, switch.id, w.kit
        ),
    );
    assert!(published_body_ids(&w.conn, &w.acct).is_empty());
    let kept = items(&w.conn);
    // an operator tries a command that failed again, and a server may have run in between
    for attempt in ["first", "second", "after a rebuild", "after another op"] {
        match attempt {
            "after a rebuild" => {
                project::rebuild(&mut w.conn).unwrap();
            }
            "after another op" => {
                push(&w.conn, &w.s1, resolve_op(&w.s1, 34, &restored, "apply"), T + 2, true);
            }
            _ => {}
        }
        let report = held::repair_account(&w.conn, &w.acct).unwrap();
        assert!(!report.repaired && report.still_quarantined.is_some(), "{attempt}: {report:?}");
        assert!(is_quarantined(&w.conn, &w.acct), "{attempt}");
        assert_eq!(items(&w.conn), kept, "{attempt}: the evidence it refused for is still there");
        assert!(published_body_ids(&w.conn, &w.acct).is_empty(), "{attempt}");
        assert_eq!(own_body_ids(&w.conn, &w.acct), [w.kit.clone()], "{attempt}");
        w.backup_ok();
    }
}

/// Rows that failed their check prove nothing, but they can still say that something was held.
#[test]
fn a_damaged_ledger_still_holds_what_its_rows_say() {
    let _g = held::enable_ident3_for_test();
    let mut w = world("repair-rows", &[]);
    let switch = push(&w.conn, &w.s1, switch_op(&w.s1, 31, &w.kit, T), T, false);
    hold_live_only(&mut w, &switch.id);
    w.conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash = 'x'", []).unwrap();
    assert!(held::validate_account(&w.conn, &w.acct).unwrap());
    let report = held::repair_account(&w.conn, &w.acct).unwrap();
    assert_eq!((report.repaired, report.withheld), (true, 1), "{report:?}");
    assert_eq!(own_body_ids(&w.conn, &w.acct), [w.kit.clone()]);
    stays_repaired(w, &[]);
}

/// The damage is found while an op is stored, and a step of the quarantine fails in a way that makes
/// SQLite end the whole transaction. The steps after it write nothing alone, and the push fails, to be
/// sent again.
#[test]
fn a_quarantine_that_loses_its_transaction_stops() {
    let _g = held::enable_ident3_for_test();
    let w = world("hr-over", &[]);
    push(&w.conn, &w.s1, switch_op(&w.s1, 31, &w.kit, T), T, false);
    w.conn.execute("UPDATE identity_ledger_checkpoint SET integrity_hash = 'x'", []).unwrap();
    w.conn
        .execute_batch(
            "CREATE TEMP TRIGGER fatal BEFORE DELETE ON main.front_publication_cache
             BEGIN SELECT RAISE(ROLLBACK, 'planted'); END",
        )
        .unwrap();
    let waiting = || -> i64 {
        let sql = "SELECT count(*) FROM notification WHERE delivered_at IS NULL AND cancelled_at IS NULL";
        w.conn.query_row(sql, [], |r| r.get(0)).unwrap()
    };
    assert_eq!(waiting(), 1, "precondition: a reveal waits");
    let next = switch_op(&w.s1, 32, &w.rin, T + 1);
    w.conn.execute_batch("BEGIN").unwrap();
    let answer = ingest::accept(&w.conn, &w.s1, next.clone(), T + 1, false);
    assert!(w.conn.is_autocommit(), "precondition: SQLite ended the transaction");
    assert_eq!(waiting(), 1, "nothing is committed alone");
    assert!(!is_quarantined(&w.conn, &w.acct), "nor half of a quarantine left");
    let error = answer.expect_err("the push fails, and the device sends it again");
    assert!(format!("{error:#}").contains("planted"), "{error:#}");

    w.conn.execute_batch("DROP TRIGGER fatal").unwrap();
    push(&w.conn, &w.s1, next, T + 1, false);
    assert!(is_quarantined(&w.conn, &w.acct));
    w.deliver(chorus_server::now_ms() + 24 * 3_600_000); // quarantine is judged on the server's clock
    assert!(!w.shown("").contains(&w.kit), "and what waited is not shown: {}", w.shown(""));
}
