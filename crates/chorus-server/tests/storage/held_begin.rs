//! The first start of a server that runs held review, on data it never ran on (`held::begin`, D-558): it writes what
//! every account needs and the key in one step, whatever else that start has to do and wherever it is stopped; it
//! refuses data that no release can have left; and nothing but a server's start begins it.

use std::fs;
use std::path::Path;

use chorus_server::held::{self, ACTIVATED_SEQ, CannotUse};
use chorus_server::{accounts, backup, db, project, server_lock::ServerLock};
use rusqlite::Connection;
use serde_json::{Value, json};

use super::held_key::{Dir, WAYS, key, refused};

const NOW: i64 = 1_795_000_000_000;

fn op(conn: &Connection, n: u8, kind: &str, v: u32, payload: Value) {
    let o = serde_json::from_value(json!({
        "id": chorus_core::id::new_id(NOW as u64, [n; 10]), "kind": kind, "v": v, "scope": "account:alice",
        "entity_id": chorus_core::id::new_id(NOW as u64, [100 + n; 10]),
        "hlc": chorus_core::hlc::Hlc::new(NOW as u64 + u64::from(n), 0, 1), "device_at": NOW, "occurred_at": NOW,
        "received_at": NOW, "account_id": "alice", "device_id": "phone", "payload": payload,
    }))
    .unwrap();
    chorus_server::oplog::insert(conn, &o, false, false).unwrap();
    chorus_server::project::after_insert(conn, &o).unwrap();
}

fn pref(name: &str, value: Value) -> Value {
    json!({"device": "", "key": name, "value": value})
}

/// Data as the release before held review leaves it, with three ops. An account needs `ident4`, which that release
/// did not write down yet: the first start has something to do.
fn before() -> Dir {
    let _off = held::disable_ident3_for_test();
    let dir = Dir::new();
    let conn = db::open(&dir.db()).unwrap();
    op(&conn, 1, "pref.set", 1, pref("theme", json!("dark")));
    op(&conn, 2, "pref.set", 1, pref("chat_exclude:c1", json!(["kit"])));
    op(&conn, 3, "pref.set", 1, pref("identity.holds_on", json!(false)));
    drop(dir.serve().unwrap());
    conn.execute("UPDATE account SET needs = '[]'", []).unwrap();
    dir
}

#[derive(Debug, PartialEq)]
struct State {
    key: Option<String>,
    needs: Vec<String>,
    caps: Vec<String>,
}

fn state(at: &Path) -> State {
    let conn = Connection::open(at).unwrap();
    State {
        key: key(&conn),
        needs: accounts::needs(&conn, "alice").unwrap(),
        caps: db::meta(&conn, accounts::RELEASE_CAPS_KEY).unwrap().unwrap().split(',').map(String::from).collect(),
    }
}

fn not_begun() -> State {
    let _off = held::disable_ident3_for_test();
    let caps = held::enabled_caps().into_iter().map(String::from).collect();
    State { key: None, needs: vec![], caps }
}

fn begun() -> State {
    let caps = chorus_core::sync::ENABLED_CAPS_FOR_RELEASE.iter().map(|c| c.to_string()).collect();
    State { key: Some("3".into()), needs: vec!["ident4".into()], caps }
}

/// What is done to the data first, by name.
type Change = (&'static str, fn(&Connection));

/// What else a first start may have to do.
const UPGRADES: &[Change] = &[
    ("nothing else", |_| {}),
    ("projections of an older release", older_projections),
    ("a migration", older_schema),
    ("a migration and older projections", |c| {
        older_schema(c);
        older_projections(c);
    }),
];

fn older_projections(conn: &Connection) {
    conn.execute("DELETE FROM server_meta WHERE key = ?1", [project::PROJECTION_VERSION_KEY]).unwrap();
}

/// (the last migration can run twice)
pub(super) fn older_schema(conn: &Connection) {
    let applied = db::MIGRATIONS.len() - 1;
    db::set_meta(conn, "schema_version", &applied.to_string()).unwrap();
    db::set_meta(conn, "last_migration", db::MIGRATIONS[applied - 1].0).unwrap();
}

#[track_caller]
fn is_up_to_date(what: &str, dir: &Dir) {
    let conn = Connection::open(dir.db()).unwrap();
    assert_eq!(db::pending_migrations(&conn).unwrap(), 0, "{what}");
    assert_eq!(project::projection_version(&conn).unwrap(), project::PROJECTION_VERSION, "{what}");
    assert!(!project::set_aside_path(&dir.db()).exists(), "{what}");
}

/// The key is written once: no later start, rebuild or op moves it.
#[test]
fn the_first_start_writes_what_is_needed_and_the_key_and_no_later_one_does() {
    for (what, upgrade) in UPGRADES {
        let dir = before();
        assert_eq!(state(&dir.db()), not_begun(), "{what}");
        let before = Connection::open(dir.db()).unwrap();
        upgrade(&before);
        assert_eq!(chorus_server::health::snapshot_db(&before, 0).unwrap()["held_changes_since_seq"], Value::Null);
        drop(before);

        let _on = held::enable_ident3_for_test();
        let conn = dir.serve().unwrap_or_else(|e| panic!("{what}: {e:#}"));
        assert_eq!(state(&dir.db()), begun(), "{what}");
        is_up_to_date(what, &dir);
        assert_eq!(chorus_server::health::snapshot_db(&conn, 0).unwrap()["held_changes_since_seq"], 3, "{what}");

        op(&conn, 4, "pref.set", 1, pref("density", json!("cozy")));
        upgrade(&conn);
        drop(conn);
        for _ in 0..2 {
            drop(dir.serve().unwrap());
            assert_eq!(state(&dir.db()), begun(), "{what}, a later start");
        }
        let _off = held::disable_ident3_for_test();
        refused("the release before", dir.serve(), &dir.db());
    }
    // and a new server: the last op number is 0
    let _on = held::enable_ident3_for_test();
    assert_eq!(key(&Connection::open(Dir::new().db()).unwrap()).as_deref(), Some("0"));
}

/// A stop is an error of the write that was to come next: the rest of the start never runs, and what is not
/// committed is not there.
fn stop_at(dir: &Dir, when: &str) {
    let conn = Connection::open(dir.db()).unwrap();
    conn.execute_batch(&format!(
        "CREATE TRIGGER stop BEFORE INSERT ON server_meta WHEN {when} BEGIN SELECT RAISE(ABORT, 'stopped here'); END"
    ))
    .unwrap();
}

fn go_on(dir: &Dir) {
    Connection::open(dir.db()).unwrap().execute_batch("DROP TRIGGER stop").unwrap();
}

#[test]
fn a_stop_before_the_commit_leaves_nothing_and_one_after_it_everything() {
    for (what, upgrade) in UPGRADES {
        // (a swapped rebuild does not take a trigger along: here it comes before the key and would lose the stop)
        if *what == "projections of an older release" {
            continue;
        }
        let dir = before();
        upgrade(&Connection::open(dir.db()).unwrap());
        stop_at(&dir, &format!("NEW.key = '{ACTIVATED_SEQ}'"));
        {
            let _on = held::enable_ident3_for_test();
            let error = format!("{:#}", dir.serve().unwrap_err());
            assert!(error.contains("stopped here"), "{what}: {error}");
        }
        assert_eq!(state(&dir.db()), not_begun(), "{what}: before the commit");
        go_on(&dir);
        // the release before may still have it
        {
            let _off = held::disable_ident3_for_test();
            chorus_server::may_use_data(&dir.cfg.server.data_dir).unwrap();
        }
        let _on = held::enable_ident3_for_test();
        // the first write after the key, before anything else could write the needs: which rules the digests follow
        let conn = Connection::open(dir.db()).unwrap();
        conn.execute("DELETE FROM server_meta WHERE key = 'digest_rule_version'", []).unwrap();
        upgrade(&conn); // (the start above got as far as the migration)
        drop(conn);
        stop_at(&dir, "NEW.key = 'digest_rule_version'");
        let error = format!("{:#}", dir.serve().unwrap_err());
        assert!(error.contains("stopped here"), "{what}: {error}");
        assert_eq!(state(&dir.db()), begun(), "{what}: after the commit");
        go_on(&dir);
        {
            let _off = held::disable_ident3_for_test();
            refused("the release before", dir.serve(), &dir.db());
        }
        op(&db::open(&dir.db()).unwrap(), 4, "pref.set", 1, pref("density", json!("cozy")));
        drop(dir.serve().unwrap());
        assert_eq!(state(&dir.db()), begun(), "{what}: the next start");
        is_up_to_date(what, &dir);
    }
}

/// Both orders of a start that swaps a rebuild in: before it begins held review (no migration was due), or after.
#[test]
fn a_stop_at_either_move_of_the_swap_loses_no_key_and_writes_no_second() {
    let _on = held::enable_ident3_for_test();
    for began in [false, true] {
        for moved in ["the old one is aside", "the new one is in its place"] {
            let what = format!("begun before the swap: {began}; {moved}");
            let dir = before();
            if began {
                drop(dir.serve().unwrap());
                op(&db::open(&dir.db()).unwrap(), 4, "pref.set", 1, pref("density", json!("cozy")));
            }
            older_projections(&Connection::open(dir.db()).unwrap());
            let aside = project::set_aside_path(&dir.db());
            let old = dir.root.join("old.db");
            db::backup_to(&Connection::open(dir.db()).unwrap(), &old).unwrap();
            if moved == "the old one is aside" {
                fs::rename(dir.db(), &aside).unwrap();
            } else {
                project::rebuild_swap(&dir.db()).unwrap();
                fs::copy(&old, &aside).unwrap();
            }
            drop(dir.serve().unwrap_or_else(|e| panic!("{what}: {e:#}")));
            assert_eq!(state(&dir.db()), begun(), "{what}");
            is_up_to_date(&what, &dir);
        }
    }
}

/// The two kinds of trace: an op that only held review understands, and a row of its ledger.
const TRACES: &[Change] = &[
    ("a turn-on", |c| op(c, 9, "pref.set", 1, pref("identity.holds_on", json!(true)))),
    ("a turn-on's tombstone", |c| op(c, 9, "pref.set", 1, json!({"purged": true, "key": "identity.holds_on"}))),
    ("a remap with a plan", |c| op(c, 9, "remap.create", 2, json!({}))),
    ("a decision", |c| op(c, 9, "front.review_resolve", 2, json!({"review_id": "held:x#late", "resolution": "hold"}))),
    ("a purged decision", |c| op(c, 9, "front.review_resolve", 2, json!({"purged": true}))),
    ("a placement", |c| op(c, 9, "front.change", 2, json!({"purged": true}))),
    ("a checkpoint", |c| {
        c.execute_batch(
            "INSERT INTO identity_ledger_checkpoint
                (account_id, t_held_op, t_held, t_held_unproven, through_seq, rules, integrity_hash, quarantined)
             VALUES ('alice', NULL, NULL, 0, NULL, 1, 'x', 1)",
        )
        .unwrap();
    }),
    ("a decision that won", |c| {
        c.execute_batch("INSERT INTO identity_ledger_win(account_id, op_id) VALUES ('alice', 'x')").unwrap();
    }),
];

#[track_caller]
fn never_began<T>(what: &str, got: anyhow::Result<T>, path: &Path) {
    let Err(error) = got else { panic!("{what}: went on") };
    let ours =
        matches!(error.downcast_ref::<CannotUse>(), Some(CannotUse::NeverBegan { found: 1, path: p }) if p == path);
    assert!(ours, "{what}: {error:#}");
    assert!(error.to_string().contains("Nothing was changed"), "{what}: {error:#}");
}

/// No release leaves such data, so nothing is worked out for it afterwards.
#[test]
fn data_with_a_trace_of_held_changes_and_no_key_is_refused_before_anything_is_written() {
    for (what, trace) in TRACES {
        for (due, upgrade) in UPGRADES {
            let dir = before();
            let conn = Connection::open(dir.db()).unwrap();
            {
                let _off = held::disable_ident3_for_test();
                trace(&conn);
            }
            upgrade(&conn);
            drop(conn);
            let before = dir.everything();
            let _on = held::enable_ident3_for_test();
            for (way, go) in WAYS {
                never_began(&format!("{way}, {what}, {due}"), go(&dir), &dir.db());
                assert_eq!(dir.everything(), before, "{way}, {what}, {due}: something was written");
            }
        }
    }
}

/// Such a backup is no worse than it was, and no better.
#[test]
fn a_backup_with_a_trace_and_no_key_is_refused_and_keeps_its_mark() {
    let dir = before();
    let snapshot = {
        let _off = held::disable_ident3_for_test();
        let conn = db::open(&dir.db()).unwrap();
        TRACES[0].1(&conn);
        conn.execute("UPDATE account SET needs = '[\"ident4\"]'", []).unwrap(); // (as a rebuild says)
        drop(conn);
        backup::create(&dir.cfg, None).unwrap()
    };
    let work = dir.root.join("work");
    fs::create_dir(&work).unwrap();
    let before = dir.everything();
    let _on = held::enable_ident3_for_test();
    let has_it = snapshot.join("chorus.db");
    never_began("check_restorable", backup::check_restorable(&snapshot, &work), &has_it);
    never_began("restore", backup::restore(&snapshot, &dir.root.join("restored")), &has_it);
    assert_eq!(dir.everything(), before);
}

/// `may-use`, which the installer asks of the new program, says yes: it is no command that uses the data.
#[test]
fn no_command_begins_it() {
    let dir = before();
    let _on = held::enable_ident3_for_test();
    let commands = ["open_for_rebuild", "open_for_rebuild, in place", "open_live_existing", "open_for_cli"];
    let commands: Vec<_> = WAYS.iter().filter(|(what, _)| commands.contains(what)).collect();
    assert_eq!(commands.len(), 4);
    let before = dir.everything();
    for (what, go) in &commands {
        let error = go(&dir).unwrap_err().to_string();
        assert!(error.contains("start the server once"), "{what}: {error}");
        assert_eq!(dir.everything(), before, "{what}: something was written");
    }
    chorus_server::may_use_data(&dir.cfg.server.data_dir).unwrap();
    assert_eq!(state(&dir.db()), not_begun());
    drop(dir.serve().unwrap());
    for (what, go) in &commands {
        go(&dir).unwrap_or_else(|e| panic!("{what}, after the start: {e:#}"));
    }
    assert_eq!(state(&dir.db()), begun());
}

/// A backup from before is checked by the rules it was written under, stays as it is, and the restored copy begins at
/// its own first start.
#[test]
fn a_backup_from_before_is_checked_as_one_and_begins_when_it_is_served() {
    let dir = before();
    let snapshot = {
        let _off = held::disable_ident3_for_test();
        let conn = db::open(&dir.db()).unwrap();
        // The release before does not work out `ident3`, so it keeps one it finds; one that runs held review works it
        // out anew, and would call the difference damage.
        conn.execute("UPDATE account SET needs = '[\"ident3\",\"ident4\"]'", []).unwrap();
        drop(conn);
        backup::create(&dir.cfg, None).unwrap()
    };
    let (work, into) = (dir.root.join("work"), dir.root.join("restored"));
    fs::create_dir(&work).unwrap();
    let _on = held::enable_ident3_for_test();
    let before = dir.everything();
    backup::check_restorable(&snapshot, &work).unwrap();
    assert_eq!(dir.everything(), before);
    // the data it replaces has begun meanwhile
    drop(dir.serve().unwrap());
    backup::restore_over(&snapshot, &into, Some(&dir.cfg.server.data_dir)).unwrap();
    assert!(held::is_enabled(), "off for the check only");
    assert_eq!(state(&into.join("chorus.db")).key, None);
    let mut cfg = dir.cfg.clone();
    cfg.server.data_dir = into;
    drop(chorus_server::open_for_server(&cfg, &ServerLock::hold(&cfg).unwrap()).unwrap());
    assert_eq!(state(&cfg.db_path()).key.as_deref(), Some("3"));
}

/// Once it has begun, a turn-on without its checkpoint is damage: a start neither makes one nor begins again, and a
/// backup of it is refused.
#[test]
fn a_checkpoint_missing_after_it_began_is_damage() {
    let dir = before();
    let _on = held::enable_ident3_for_test();
    let conn = dir.serve().unwrap();
    op(&conn, 4, "pref.set", 1, pref("identity.holds_on", json!(true)));
    drop(conn);
    let error = backup::create(&dir.cfg, None).unwrap_err();
    assert!(format!("{error:#}").contains("missing checkpoint"), "{error:#}");
    for _ in 0..2 {
        let conn = dir.serve().unwrap();
        let sql = "SELECT quarantined, t_held IS NULL FROM identity_ledger_checkpoint WHERE account_id = 'alice'";
        let row: (bool, bool) = conn.query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(row, (true, true));
        assert_eq!(state(&dir.db()).key.as_deref(), Some("3"));
    }
}
