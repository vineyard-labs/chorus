//! I2a2c step 8: what "Delete forever" of a held change does (`purge::held_change`; D-262, IDENTITY §8.7),
//! through the real push and on a database file: what is gone and what stays, a stop at every step, and what
//! is still done after the commit. Who may delete is `held_erase.rs`'s.
use super::held_erase::*;
use super::*;
use crate::config::Config;
use crate::purge::{HELD_ERASE_STEPS, crashes_after, held_erases_unlogged};
use std::path::{Path, PathBuf};

/// Only the change that is deleted says it.
const SAID: &str = "zqxhsaid";

/// The account of [`Account::new`], in a file.
fn on_disk() -> Account {
    let a = Account::bare(true);
    a.take(2, a.remap(70, 1, &[2, 3], json!({})));
    a
}

/// A held switch with a note.
fn noted(a: &Account) -> Op {
    let mut o = a.switch(1);
    o.payload["note"] = json!(SAID);
    let o = a.take(2, o);
    assert!(a.ledger().never_applied.contains(&o.id), "precondition: it may be erased");
    o
}

fn meta(a: &Account, key: &str) -> Option<String> {
    crate::db::meta(&a.f.s.db.read(Class::Other), key).unwrap()
}

fn unlogged(a: &Account) -> usize {
    held_erases_unlogged(&a.f.s.db.read(Class::Other)).unwrap().len()
}

/// Every table's rows, by table.
fn everything(conn: &Connection) -> BTreeMap<String, BTreeSet<String>> {
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    tables
        .into_iter()
        .map(|t| {
            let text = crate::held::table_text_for_test(conn, &t).unwrap();
            (t, text.lines().map(String::from).collect())
        })
        .collect()
}

/// The files under `dir` that have `marker` in them.
fn files_with(dir: &Path, marker: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files_with(&p, marker));
        } else if marker.is_empty()
            || std::fs::read(&p).is_ok_and(|b| b.windows(marker.len()).any(|w| w == marker.as_bytes()))
        {
            out.push(p);
        }
    }
    out
}

/// What another process finds if this one is gone now: the database as it is on the disk, with its WAL, and
/// the log. Opened as a starting server opens it.
fn after_a_crash(a: &Account) -> (Dir, Config, Connection) {
    let dir = Dir::new();
    let mut cfg = Config::default();
    cfg.server.data_dir = dir.0.join("data");
    std::fs::create_dir_all(&cfg.server.data_dir).unwrap();
    for name in ["chorus.db", "chorus.db-wal", "purge.log"] {
        let from = a.f.s.cfg.server.data_dir.join(name);
        if from.exists() {
            std::fs::copy(from, cfg.server.data_dir.join(name)).unwrap();
        }
    }
    let lock = crate::server_lock::ServerLock::hold(&cfg).unwrap();
    let conn = crate::open_for_server(&cfg, &lock).unwrap();
    (dir, cfg, conn)
}

fn is_deleted(conn: &Connection, op: &str) -> bool {
    chorus_core::op::is_held_erased(&crate::oplog::by_id(conn, op).unwrap().unwrap().payload)
}

/// Another account follows this one and is told at once.
fn follower(a: &Account) {
    let now = BASE;
    let follow = crate::follows::ask(&a.f.s.db.write(Class::Other), &id(9), &id(1), now).unwrap().id;
    let ceiling = json!({
        "share_current_front": true, "switch_notifications": true, "delay": {"min_s": 0, "max_s": 0},
        "allow_now": true, "levels": ["front", "cocon", "present"], "layers": ["front"], "fronts": [],
    });
    a.take(2, a.op("follow.accept", 1, Some(follow.clone()), json!({})));
    a.take(2, a.op("follow.set_ceiling", 1, Some(follow), json!({"ceiling": ceiling})));
}

/// Of everything the server keeps, only what is the change's own goes: the account's history, what others
/// were shown and told, the other held changes, another account's log and rows are byte for byte what they
/// were.
#[test]
fn held_erase_preserves_applied_history_and_notifications() {
    let a = on_disk();
    follower(&a);
    let applied = a.take(2, a.switch(4));
    crate::notifier::process_due(&a.f.s.db.write(Class::Other), 2 * BASE).unwrap();
    let held = noted(&a);
    let other = a.held_switch();
    let mut theirs = a.op("member.create", 1, Some(member(9)), json!({"name": "theirs"}));
    theirs.scope = format!("account:{}", id(9));
    let caps = [chorus_core::sync::CAP_IDENT2, chorus_core::sync::CAP_IDENT3, chorus_core::sync::CAP_IDENT4];
    assert_eq!(codes(&a.push_as(9, 4, &caps, vec![theirs], false)), ["ok"]);

    for n in [1, 9] {
        let conn = a.f.s.db.write(Class::Other);
        let (account, scope) = (id(n), format!("account:{}", id(n)));
        let digest = crate::digests::digest_in(&conn, &account, &scope, None).unwrap();
        let reader = crate::access::read::Reader { account: &account, gated: false };
        crate::digests::remember(&conn, reader, &scope, None, digest).unwrap();
    }

    let views = |a: &Account| {
        let conn = a.f.s.db.read(Class::Other);
        let account = id(1);
        let front = crate::fronts::current(&conn, &account).unwrap().unwrap();
        let lineage = crate::remap::load(&conn, &account).unwrap();
        let published = crate::notifier::published_for_test(&conn, &account).unwrap().unwrap();
        format!("{front:?} {lineage:?} {published:?}")
    };
    let (rows, seen) = (everything(&a.f.s.db.read(Class::Other)), views(&a));
    assert!(rows["notification"].iter().any(|n| n.contains(&member(4))), "precondition: the follower was told");
    assert!(rows["front_held"].iter().any(|r| r.contains(&held.id)));

    let erase = a.erase(&lineage(&held));
    assert_eq!(a.codes(2, vec![erase.clone()]), ["ok"]);
    crate::notifier::process_due(&a.f.s.db.write(Class::Other), 2 * BASE).unwrap();
    let after = everything(&a.f.s.db.read(Class::Other));
    assert_eq!(views(&a), seen, "what the account, its followers and its spaces read is the same");
    assert_eq!(a.stored(&applied.id).unwrap().payload, applied.payload);
    for (table, was) in &rows {
        let is = &after[table];
        let gone: Vec<&String> = was.difference(is).collect();
        let new: Vec<&String> = is.difference(was).collect();
        match table.as_str() {
            "op" => {
                assert!(gone.len() == 1 && gone[0].contains(SAID) && gone[0].contains(&held.id), "{gone:?}");
                assert_eq!(new.len(), 2);
                assert!(new.iter().any(|r| r.contains(&erase.id)), "the decision");
                assert!(new.iter().any(|r| r.contains(&held.id) && r.contains("held_erase")), "the tombstone");
            }
            "front_held" => {
                assert!(gone.len() == 1 && gone[0].contains(&held.id) && new.is_empty(), "{gone:?} {new:?}");
                assert!(is.iter().any(|r| r.contains(&other.id)));
            }
            // the decision has won: it counts, now that the change is marked
            "identity_ledger_win" => {
                assert!(gone.is_empty() && new.len() == 1 && new[0].contains(&erase.id), "{gone:?} {new:?}");
            }
            // made again from the same history (`views` reads them), without a word of what is left out of it
            "front_system_cache" | "front_publication_cache" => {
                assert_eq!(gone.len(), new.len(), "{table}");
                assert!(!is.iter().any(|r| r.contains(&held.id)), "{table}");
            }
            // the account's own cache of who may see what is folded anew
            "identity_cache" => {
                assert!(gone.len() == 1 && gone[0].contains(&id(1)) && new.len() == 1, "{gone:?} {new:?}");
                assert!(!new[0].contains(SAID) && !new[0].contains(&held.id));
            }
            // signed again; the counter and the scrub's marker
            "identity_ledger_checkpoint" | "server_meta" => {}
            "scope_digest" => {
                assert!(gone.len() == 1 && gone[0].contains(&id(1)) && new.is_empty(), "{gone:?} {new:?}");
                assert!(is.iter().any(|r| r.contains(&id(9))), "another account's stays");
            }
            _ => assert!(gone.is_empty() && new.is_empty(), "{table}: gone {gone:?}, new {new:?}"),
        }
    }
    let changed: Vec<&str> = after["server_meta"]
        .symmetric_difference(&rows["server_meta"])
        .map(|r| r.split('|').next().unwrap())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    assert_eq!(changed, ["op_applied_count", "purge_generation", "purge_scrub"], "nobody's cache or log starts anew");
}

/// The server starts on what an erase leaves, a rebuild derives the same, and a backup, which compares the
/// two, is taken. Also when the change was the only one that needed what the account now needs of a device.
#[test]
fn held_erase_then_reopen_validates_and_verify_rebuild_passes() {
    for what in ["a switch", "a remap", "a remap whose edits the server makes"] {
        let a = if what == "a switch" { on_disk() } else { Account::bare(true) };
        let held = match what {
            "a switch" => noted(&a),
            _ => {
                let mut more = if what == "a remap" { json!({}) } else { plan() };
                more["entries"] = json!([{"id": SAID, "from": [member(4)], "to": [member(5)], "mode": "recreated",
                    "past": "heirs"}]);
                a.held_remap(more)
            }
        };
        let item = if what == "a switch" { lineage(&held) } else { whole(&held) };
        let needs = crate::accounts::needs(&a.f.s.db.read(Class::Other), &id(1)).unwrap();
        assert_eq!(a.codes(2, vec![a.erase(&item)]), ["ok"], "{what}");
        assert!(a.erased(&held.id));
        let conn = a.f.s.db.read(Class::Other);
        for (table, rows) in everything(&conn) {
            assert!(!rows.iter().any(|r| r.contains(SAID)), "{what}: {table} keeps it");
            let names = rows.iter().filter(|r| r.contains(&held.id)).count();
            // its tombstone and the decision about it
            assert_eq!(names, if table == "op" { 2 } else { 0 }, "{what}: {table}");
        }
        drop(conn);
        let snapshot = crate::backup::create(&a.f.s.cfg, Some(&a.dir.0.join("backups"))).unwrap();
        assert!(files_with(&snapshot, SAID).is_empty());
        assert_eq!(crate::accounts::needs(&a.f.s.db.read(Class::Other), &id(1)).unwrap(), needs, "{what}");

        // after a restart, live and rebuilt
        let (_dir, _, mut conn) = after_a_crash(&a);
        for rebuilt in [false, true] {
            if rebuilt {
                crate::project::rebuild(&mut conn).unwrap();
            }
            let ledger = crate::held::load_whole_ledger(&conn, &id(1)).unwrap().unwrap();
            assert!(!ledger.quarantined && !ledger.items.iter().any(|i| i.op_id == held.id), "{what} {rebuilt}");
            assert!(is_deleted(&conn, &held.id));
            assert_eq!(crate::accounts::needs(&conn, &id(1)).unwrap(), needs, "{what} {rebuilt}");
        }
    }
}

/// Deletions wait for nothing of each other: not for the log, not for the scrub.
#[test]
fn two_held_erases_before_backup_both_admitted() {
    let a = on_disk();
    let changes = [noted(&a), noted(&a), noted(&a)];
    for (n, held) in changes.iter().enumerate() {
        crashes_after(21);
        assert_eq!(a.codes(2, vec![a.erase(&lineage(held))]), ["ok"]);
        crashes_after(0);
        assert_eq!(unlogged(&a), n + 1);
        assert!(!crate::purge::pending(&a.f.s.db.read(Class::Other)).unwrap(), "no purge is under way");
    }
    assert_eq!(a.log(), Vec::<String>::new());
    crate::backup::create(&a.f.s.cfg, Some(&a.dir.0.join("backups"))).unwrap();
    assert_eq!((a.log().len(), unlogged(&a)), (3, 0));
    let ids: Vec<String> = changes.into_iter().map(|o| o.id).collect();
    assert_eq!(a.admitted(), ids, "in their order");
    assert_eq!(meta(&a, "purge_scrub"), None);
}

/// Admission, deletion, marker and audit are one transaction: stopped at any point of it, the decision is
/// refused, nothing of it is there, and it can be made again. Nor is anything there for whoever opens the
/// database while it runs.
#[test]
fn a_stop_before_the_commit_leaves_everything_as_it_was() {
    let steps = HELD_ERASE_STEPS[0];
    assert_eq!(steps.len(), 4);
    for step in steps {
        for remap in [false, true] {
            let a = if remap { Account::bare(true) } else { on_disk() };
            let held = if remap { a.held_remap(plan()) } else { noted(&a) };
            let item = if remap { whole(&held) } else { lineage(&held) };
            let before = everything(&a.f.s.db.read(Class::Other));
            let erase = a.erase(&item);
            crashes_after(*step);
            let answer = a.push(2, vec![erase.clone()]).remove(0).error.expect("refused");
            crashes_after(0);
            assert_eq!((answer.code.as_str(), answer.retry), ("unprocessable", false), "{step}: {answer:?}");
            assert_eq!(everything(&a.f.s.db.read(Class::Other)), before, "{step}");
            assert!(a.stored(&erase.id).is_none() && a.log().is_empty());
            assert_eq!(a.codes(2, vec![a.erase(&item)]), ["ok"], "{step}: again");
            assert_eq!(a.admitted(), std::slice::from_ref(&held.id));
        }
    }

    // a process that dies with the whole of it written and not committed
    let a = on_disk();
    let held = noted(&a);
    let erase = a.erase(&lineage(&held));
    {
        let conn = a.f.s.db.write(Class::Other);
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        let ack = ingest::op_as(
            &conn,
            &id(1),
            ingest::SERVER_DEVICE,
            &erase.kind,
            &erase.scope,
            None,
            erase.payload.clone(),
            BASE + 90_000,
            None,
        );
        assert_eq!(codes(&[ack.unwrap().0]), ["ok"]);
        assert!(is_deleted(&conn, &held.id) && held_erases_unlogged(&conn).unwrap().len() == 1);
        conn.cache_flush().unwrap();
        let (_dir, cfg, found) = after_a_crash(&a);
        assert!(!is_deleted(&found, &held.id));
        assert_eq!(crate::oplog::by_id(&found, &held.id).unwrap().unwrap().payload, held.payload);
        assert_eq!(held_erases_unlogged(&found).unwrap(), []);
        assert!(!cfg.server.data_dir.join("purge.log").exists());
        conn.execute_batch("ROLLBACK").unwrap();
    }
    assert!(!a.erased(&held.id));
}

/// Stopped anywhere after the commit, the deletion stands and its audit record is not lost: the server that
/// starts next writes it into `purge.log`, once. A line the stop cut in the middle is not taken for one.
#[test]
fn held_erase_crash_after_commit_keeps_audit() {
    let steps = HELD_ERASE_STEPS[1];
    assert_eq!(steps.len(), 3);
    for step in steps {
        for torn in [false, true] {
            let a = on_disk();
            let held = noted(&a);
            crashes_after(*step);
            assert_eq!(a.codes(2, vec![a.erase(&lineage(&held))]), ["ok"], "it is committed");
            crashes_after(0);
            assert_eq!(unlogged(&a), 1, "{step}");
            assert_eq!(a.log().len(), usize::from(*step == 23));
            if torn {
                let path = a.f.s.cfg.server.data_dir.join("purge.log");
                let run = held_erases_unlogged(&a.f.s.db.read(Class::Other)).unwrap()[0].run.clone();
                std::fs::write(path, format!("{{\"run\":\"old\",\"ops\":[]}}\n{{\"run\":\"{run}\",\"at\":12")).unwrap();
            }
            let (_dir, cfg, conn) = after_a_crash(&a);
            assert!(is_deleted(&conn, &held.id));
            assert_eq!(held_erases_unlogged(&conn).unwrap(), []);
            let text = std::fs::read_to_string(cfg.server.data_dir.join("purge.log")).unwrap();
            let lines: Vec<serde_json::Value> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
            assert!(text.ends_with('\n'));
            assert_eq!(lines.len(), if torn { 2 } else { 1 }, "{step} {torn}: {text}");
            let it = lines.last().unwrap();
            assert_eq!(it["ops"], json!([held.id]));
            assert_eq!(it["held_change"]["account"], json!(id(1)));
            assert_eq!(it["held_change"]["seq"], json!(held.seq.unwrap()));
            for key in ["instance_id", "branch_id"] {
                assert!(it["held_change"][key].as_str().is_some_and(|v| !v.is_empty()), "{key}: {it}");
            }
            assert!(!text.contains(SAID) && !text.contains(&member(1)), "ids of the change, and nothing it said");
        }
    }
}

/// What was deleted is in the file's free pages and its WAL until the file is written anew, which is too much
/// for each deletion: the next backup does it before it takes its copy, once.
#[test]
fn backup_after_held_erase_scrubs_first() {
    let a = on_disk();
    for held in [noted(&a), noted(&a)] {
        assert_eq!(a.codes(2, vec![a.erase(&lineage(&held))]), ["ok"]);
    }
    let data = a.f.s.cfg.server.data_dir.clone();
    assert!(!files_with(&data, SAID).is_empty(), "precondition: it is still in the file");
    let state = crate::purge::state(&a.f.s.db.read(Class::Other)).unwrap();
    assert_eq!((&state["scrub_pending"], &state["pending"]), (&json!(true), &json!(null)));
    // (a reader that keeps an old page in use would keep the WAL)
    let backups = a.dir.0.join("backups");
    crate::backup::create(&a.f.s.cfg, Some(&backups)).unwrap();
    assert_eq!(files_with(&data, SAID), Vec::<PathBuf>::new());
    assert_eq!(files_with(&backups, SAID), Vec::<PathBuf>::new());
    assert_eq!(meta(&a, "purge_scrub"), None);
    assert_eq!(crate::purge::state(&a.f.s.db.read(Class::Other)).unwrap()["scrub_pending"], json!(false));
}

/// The files an account exported before go with the change, whoever finishes the deletion; other accounts'
/// stay, and so does a copy that a running export works on, which has nobody's name on it.
#[test]
fn a_held_erase_takes_the_exports_of_its_account_alone() {
    let a = on_disk();
    let held = noted(&a);
    let cfg = a.f.s.cfg.clone();
    let exports = crate::export_job::dir(&cfg);
    std::fs::create_dir_all(&exports).unwrap();
    let file = |name: &str| {
        let path = exports.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, SAID).unwrap();
        path
    };
    let cli = [1, 9].map(|n| file(&format!("{}-123-0a/ops.jsonl", id(n))));
    let zips = [1u8, 9].map(|n| {
        a.f.s
            .db
            .write(Class::Other)
            .execute(
                "INSERT INTO export_job(id, account_id, kind, status, download_key, file_name, created_at, expires_at)
                 VALUES (?1, ?2, 'full', 'done', 'k', 'x.zip', 1, ?3)",
                rusqlite::params![format!("job{n}"), id(n), i64::MAX],
            )
            .unwrap();
        file(&format!("job{n}.zip"))
    });
    let work = cfg.server.data_dir.join("export-work");
    std::fs::create_dir_all(&work).unwrap();
    let running = work.join("export-00000000000000aa.sqlite");
    std::fs::write(&running, "somebody's").unwrap();

    assert_eq!(a.codes(2, vec![a.erase(&lineage(&held))]), ["ok"]);
    assert_eq!(cli.map(|p| p.exists()), [false, true]);
    assert_eq!(zips.map(|p| p.exists()), [false, true]);
    assert!(running.exists());
    let status = |n: u8| -> String {
        let conn = a.f.s.db.read(Class::Other);
        conn.query_row("SELECT status FROM export_job WHERE account_id = ?1", [id(n)], |r| r.get(0)).unwrap()
    };
    assert_eq!([status(1), status(9)], ["expired", "done"]);
}

/// `purge.log` can't be written: the deletion stands, its record waits, `/admin/health` counts it, and the server
/// starts. It is written once that is possible again.
#[test]
fn a_held_erase_whose_line_cannot_be_written_keeps_its_record() {
    let a = on_disk();
    let held = noted(&a);
    let path = a.f.s.cfg.server.data_dir.join("purge.log");
    std::fs::create_dir(&path).unwrap();
    assert_eq!(a.codes(2, vec![a.erase(&lineage(&held))]), ["ok"]);
    assert!(a.erased(&held.id));
    let state = || crate::purge::state(&a.f.s.db.read(Class::Other)).unwrap()["held_erases_unlogged"].clone();
    assert_eq!(state(), json!(1));
    assert!(crate::purge::finish_held_erases(&a.f.s.cfg, &a.f.s.db.write(Class::Other)).is_err());
    crate::purge::finish_if_pending(&a.f.s.cfg, &a.f.s.db.write(Class::Other));
    assert_eq!(state(), json!(1), "a start goes on without it");
    std::fs::remove_dir(&path).unwrap();
    crate::purge::finish_if_pending(&a.f.s.cfg, &a.f.s.db.write(Class::Other));
    assert_eq!((a.log().len(), state()), (1, json!(0)));
    assert_eq!(a.admitted(), [held.id]);
}

/// What is left of a deletion can't be done, whatever part of it: a backup is taken all the same, for the copy
/// holds the tombstone and the record, and the record still waits. Else one file that can't be written would
/// be the end of all backups.
#[test]
fn a_backup_is_taken_while_a_held_erase_cannot_be_finished() {
    for what in ["the log", "21", "22", "23"] {
        let a = on_disk();
        let held = noted(&a);
        let log = a.f.s.cfg.server.data_dir.join("purge.log");
        crashes_after(21);
        assert_eq!(a.codes(2, vec![a.erase(&lineage(&held))]), ["ok"]);
        crashes_after(0);
        if what == "the log" {
            std::fs::create_dir(&log).unwrap();
        } else {
            crashes_after(what.parse().unwrap());
        }
        let snapshot = crate::backup::create(&a.f.s.cfg, Some(&a.dir.0.join("backups")));
        crashes_after(0);
        let snapshot = snapshot.unwrap_or_else(|e| panic!("{what}: {e:#}"));
        assert_eq!(files_with(&snapshot, SAID), Vec::<PathBuf>::new(), "{what}: scrubbed");
        let copy = Connection::open(snapshot.join("chorus.db")).unwrap();
        assert!(is_deleted(&copy, &held.id), "{what}");
        let records = held_erases_unlogged(&a.f.s.db.read(Class::Other)).unwrap();
        assert_eq!(records.len(), 1, "{what}: it still waits");
        assert_eq!(held_erases_unlogged(&copy).unwrap(), records, "{what}");
        let state = crate::purge::state(&a.f.s.db.read(Class::Other)).unwrap();
        assert_eq!(state["held_erases_unlogged"], json!(1), "{what}: /admin/health");
        if what == "the log" {
            std::fs::remove_dir(&log).unwrap();
        }
        crate::backup::create(&a.f.s.cfg, Some(&a.dir.0.join("backups"))).unwrap();
        assert_eq!((a.log().len(), unlogged(&a)), (1, 0), "{what}: the next backup finishes it");
    }
}

/// Nor does it keep an operator's purge, and its scrub, from being finished: at a start, or by the next purge,
/// which then says what is wrong.
#[test]
fn a_held_erase_that_cannot_be_finished_does_not_stop_an_operators_purge() {
    for at_start in [true, false] {
        let a = on_disk();
        let held = noted(&a);
        let note = a.take(2, a.op("member.set", 1, Some(member(2)), json!({"name": "zqxhoperator"})));
        crashes_after(21);
        assert_eq!(a.codes(2, vec![a.erase(&lineage(&held))]), ["ok"]);
        let mut conn = a.f.s.db.write(Class::Other);
        let target = crate::purge::Target::Op(note.id.clone());
        // the operator's purge finishes the deletion first; so that there is still one, it stops as well
        crashes_after(0);
        let record = crate::db::meta(&conn, "held_erase_audit").unwrap().unwrap();
        crashes_after(1);
        assert!(crate::purge::run(&a.f.s.cfg, &mut conn, &target, "op").is_err());
        crate::db::set_meta(&conn, "held_erase_audit", &record).unwrap();
        assert!(crate::purge::pending(&conn).unwrap(), "precondition: the purge is committed and not finished");
        crashes_after(21);
        if at_start {
            crate::purge::finish_if_pending(&a.f.s.cfg, &conn);
        } else {
            let error = crate::purge::finish_pending(&a.f.s.cfg, &conn).unwrap_err();
            assert!(error.to_string().contains("step 21"), "{error:#}");
        }
        crashes_after(0);
        let state = crate::purge::state(&conn).unwrap();
        assert_eq!((&state["pending"], &state["scrub_pending"]), (&json!(null), &json!(false)), "{at_start}");
        assert_eq!(state["held_erases_unlogged"], json!(1));
        if at_start {
            assert!(state["last_error"].as_str().unwrap().contains("step 21"), "{state}");
        }
    }
}

/// What finishes a deletion later takes the exports from before it, and none made since: that one doesn't have
/// what was deleted, and its maker is not told that it goes.
#[test]
fn a_held_erase_finished_later_leaves_the_exports_made_since() {
    for step in HELD_ERASE_STEPS[1] {
        let a = on_disk();
        let held = noted(&a);
        crashes_after(*step);
        assert_eq!(a.codes(2, vec![a.erase(&lineage(&held))]), ["ok"]);
        crashes_after(0);
        let at = held_erases_unlogged(&a.f.s.db.read(Class::Other)).unwrap()[0].at;
        let exports = crate::export_job::dir(&a.f.s.cfg);
        let folder = |n: u8, name: String| {
            let path = exports.join(format!("{}-{name}", id(n)));
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("ops.jsonl"), "x").unwrap();
            path
        };
        let made = [
            folder(1, format!("{}-0000beef", at + 1)),
            folder(1, format!("{at}-0000beef")),
            // no name that `chorus-server export` gives: nothing says it is from after
            folder(1, "mine".into()),
            folder(9, "123-0000beef".into()),
        ];
        crate::purge::finish_if_pending(&a.f.s.cfg, &a.f.s.db.write(Class::Other));
        assert_eq!((a.log().len(), unlogged(&a)), (1, 0), "{step}");
        assert_eq!(made.map(|p| p.exists()), [true, false, false, true], "{step}");
    }
}

/// `chorus-server export` runs beside the server. One that something was deleted under may have read it before,
/// and the deletion may have looked for exports before there was one: it is not kept. That is asked once no
/// deletion is on its way to its commit, so one that is asked later finds the finished export, and its time.
#[test]
fn an_export_that_something_was_deleted_under_is_not_kept() {
    let a = on_disk();
    let held = noted(&a);
    let out = a.dir.0.join("out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("mine.txt"), "not the export's").unwrap();
    let conn = crate::open_live_existing(&a.f.s.cfg).unwrap();
    let export = |meanwhile: &mut dyn FnMut()| {
        crate::exports::Export::begin(&a.f.s.cfg, &id(1), Some(&out))?.write(&conn, |write| {
            write("ops.jsonl", crate::exports::ops_jsonl(&conn, &id(1))?)?;
            meanwhile();
            Ok(())
        })
    };
    let left = || files_with(&out, "").len();

    let error = export(&mut || assert_eq!(a.codes(2, vec![a.erase(&lineage(&held))]), ["ok"])).unwrap_err();
    assert!(error.to_string().contains("deleted for good"), "{error:#}");
    assert_eq!(left(), 1, "what was in the folder stays");

    // a deletion that is not committed yet when the files are written
    let other = noted(&a);
    let mut committed = None;
    let error = export(&mut || {
        let writer = crate::open_live_existing(&a.f.s.cfg).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        crate::purge::bump_generation(&writer).unwrap();
        committed = Some(std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            writer.execute_batch("COMMIT").unwrap();
        }));
    })
    .unwrap_err();
    committed.unwrap().join().unwrap();
    assert!(error.to_string().contains("deleted for good"), "{error:#}");
    assert_eq!(left(), 1);

    export(&mut || ()).unwrap();
    assert_eq!(left(), 2);
    assert_eq!(files_with(&out, &other.id).len(), 1);
    // a second one there: the first stays as it is
    let before = std::fs::read(out.join("ops.jsonl")).unwrap();
    assert_eq!(a.codes(2, vec![a.switch(4)]), ["ok"]);
    assert!(export(&mut || ()).unwrap_err().to_string().contains("ops.jsonl"));
    assert_eq!((left(), std::fs::read(out.join("ops.jsonl")).unwrap()), (2, before));
    assert_eq!(unfinished(&a.dir.0), Vec::<PathBuf>::new());
}

/// The folders under `dir` that an export is, or was, written into.
fn unfinished(dir: &Path) -> Vec<PathBuf> {
    let is = |p: &PathBuf| p.file_name().unwrap().to_string_lossy().starts_with(".unfinished-export-");
    std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(is).collect()
}

/// What an export wrote until it was stopped has what is deleted then, and no name or time says so. It never looks
/// like an export, and every deletion takes it away, whichever of the two came first.
#[test]
fn what_a_stopped_export_leaves_goes_with_the_deletion() {
    for (to_given, how) in [false, true].into_iter().flat_map(|to| ["before", "during", "it goes on"].map(|h| (to, h)))
    {
        let a = std::rc::Rc::new(on_disk());
        let held: Vec<Op> = (0..3).map(|_| noted(&a)).collect();
        let to = a.dir.0.join("out");
        std::fs::create_dir_all(crate::export_job::dir(&a.f.s.cfg)).unwrap();
        let export = crate::exports::Export::begin(&a.f.s.cfg, &id(1), to_given.then_some(to.as_path())).unwrap();
        let staging = export.staging().to_path_buf();
        let delete = {
            let a = a.clone();
            move || {
                let push = held.iter().map(|o| a.erase(&lineage(o))).collect();
                assert_eq!(a.codes(2, push), ["ok"; 3]);
            }
        };
        let conn = crate::open_live_existing(&a.f.s.cfg).unwrap();
        let (inside, after) = if how == "before" { (None, Some(delete)) } else { (Some(delete), None) };
        crate::exports::AFTER_SYNC.replace(Some(Box::new(move || {
            inside.into_iter().for_each(|delete| delete());
            how != "it goes on"
        })));
        let error =
            export.write(&conn, |write| write("ops.jsonl", crate::exports::ops_jsonl(&conn, &id(1))?)).unwrap_err();
        after.into_iter().for_each(|delete| delete());

        let how = format!("{how}, --to: {to_given}");
        assert_eq!((a.log().len(), unlogged(&a)), (3, 0), "{how}");
        assert!(!to.exists(), "{how}: nothing that looks like an export");
        let said = files_with(&a.f.s.cfg.server.data_dir.join("exports"), SAID);
        assert_eq!(said, Vec::<PathBuf>::new(), "{how}");
        if error.to_string() == "stopped" {
            // beside `--to` no deletion looks: the command names the folder before it writes
            assert_eq!(staging.exists(), to_given, "{how}");
            assert_eq!(staging.parent(), to_given.then_some(a.dir.0.as_path()).or(staging.parent()), "{how}");
        } else {
            assert!(error.to_string().contains("run it again"), "{how}: {error:#}");
            assert!(!staging.exists() && unfinished(&a.dir.0).is_empty(), "{how}");
        }
    }
}

/// A SQLite export builds a database of its own first. It is part of the unfinished export: a stop leaves nothing
/// anywhere else, and a deletion takes it. None is in what is published.
#[test]
fn the_working_database_of_a_stopped_export_goes_with_the_deletion() {
    for how in ["stopped", "taken away", "it goes on"] {
        let a = std::rc::Rc::new(on_disk());
        let held = noted(&a);
        let data = a.f.s.cfg.server.data_dir.clone();
        let live = a.f.s.cfg.db_path();
        // (the live database keeps track itself of what it still has to scrub)
        let said = || {
            let mut found = files_with(&data, SAID);
            found.retain(|p| !p.to_string_lossy().starts_with(&*live.to_string_lossy()));
            found
        };
        assert_eq!(said(), Vec::<PathBuf>::new(), "{how}");
        let conn = crate::open_live_existing(&a.f.s.cfg).unwrap();
        let export = crate::exports::Export::begin(&a.f.s.cfg, &id(1), None).unwrap();
        let (staging, sqlite) = (export.staging().to_path_buf(), export.sqlite());
        crate::exports::AFTER_ROWS.replace(Some(Box::new(move || how == "stopped")));
        if how == "taken away" {
            std::fs::remove_dir_all(&staging).unwrap();
        }
        let done = export.write(&conn, |write| write("account.sqlite", sqlite(&conn)?));
        crate::exports::AFTER_ROWS.take();
        match how {
            "stopped" => {
                assert_eq!(done.unwrap_err().to_string(), "stopped");
                assert!(!said().is_empty(), "precondition: the stop left it");
            }
            "taken away" => {
                assert!(done.unwrap_err().to_string().contains("run it again"));
                assert!(!staging.exists(), "it was made again");
            }
            _ => {
                let out = done.unwrap();
                let names: Vec<_> = std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name()).collect();
                assert_eq!(names, ["account.sqlite"]);
            }
        }
        assert_eq!(a.codes(2, vec![a.erase(&lineage(&held))]), ["ok"]);
        assert_eq!((a.log().len(), unlogged(&a)), (1, 0), "{how}");
        assert_eq!(said(), Vec::<PathBuf>::new(), "{how}");
    }
}

/// A deletion that is finished late takes an export that is being written then, though that has nothing of it: which
/// one it is from, nothing says. It fails, whole, and says to run it again.
#[test]
fn an_export_that_a_late_finisher_takes_is_not_half_published() {
    let a = std::rc::Rc::new(on_disk());
    let held = noted(&a);
    crashes_after(21);
    assert_eq!(a.codes(2, vec![a.erase(&lineage(&held))]), ["ok"]);
    crashes_after(0);
    let conn = crate::open_live_existing(&a.f.s.cfg).unwrap();
    let export = || {
        crate::exports::Export::begin(&a.f.s.cfg, &id(1), None)
            .unwrap()
            .write(&conn, |write| write("ops.jsonl", crate::exports::ops_jsonl(&conn, &id(1))?))
    };
    let finish = {
        let a = a.clone();
        move || {
            crate::purge::finish_if_pending(&a.f.s.cfg, &a.f.s.db.write(Class::Other));
            false
        }
    };
    crate::exports::AFTER_SYNC.replace(Some(Box::new(finish)));
    assert!(export().unwrap_err().to_string().contains("run it again"));
    assert_eq!(unlogged(&a), 0);
    let exports = crate::export_job::dir(&a.f.s.cfg);
    assert_eq!(std::fs::read_dir(&exports).unwrap().count(), 0);
    // published when it is whole, under a time that no deletion before it has
    let before = crate::now_ms();
    let out = export().unwrap();
    let name = out.file_name().unwrap().to_string_lossy().into_owned();
    let at: i64 = name.strip_prefix(&format!("{}-", id(1))).unwrap().split('-').next().unwrap().parse().unwrap();
    assert!(at >= before && out.parent() == Some(exports.as_path()) && out.join("ops.jsonl").exists(), "{name}");
    assert_eq!(std::fs::read_dir(&exports).unwrap().count(), 1);
}

/// Exports that can't be listed may be exports of what was deleted: that is not done yet, and is tried again.
#[test]
fn a_held_erase_waits_for_exports_that_cannot_be_listed() {
    let a = on_disk();
    let held = noted(&a);
    let exports = crate::export_job::dir(&a.f.s.cfg);
    let _ = std::fs::remove_dir_all(&exports);
    std::fs::write(&exports, "no folder").unwrap();
    assert_eq!(a.codes(2, vec![a.erase(&lineage(&held))]), ["ok"]);
    assert_eq!((a.log().len(), unlogged(&a)), (0, 1));
    std::fs::remove_file(&exports).unwrap();
    crate::purge::finish_if_pending(&a.f.s.cfg, &a.f.s.db.write(Class::Other));
    assert_eq!((a.log().len(), unlogged(&a)), (1, 0), "none at all is no error");
}

/// Deletions go on while a backup is taken. A copy that one of them overlapped is not kept, for it may hold what
/// was deleted, and is taken again; four of them don't cost the backup, and the database is rewritten once.
#[test]
fn held_erases_during_a_backup_do_not_cost_it() {
    for erases in [1, 4, 5] {
        let a = std::rc::Rc::new(on_disk());
        let changes: Vec<Op> = (0..=erases).map(|_| noted(&a)).collect();
        assert_eq!(a.codes(2, vec![a.erase(&lineage(&changes[0]))]), ["ok"]);
        let waiting = std::rc::Rc::new(std::cell::RefCell::new(changes[1..].to_vec()));
        let hook = || {
            let (a, waiting) = (a.clone(), waiting.clone());
            Box::new(move |_: &Path| {
                if let Some(held) = waiting.borrow_mut().pop() {
                    assert_eq!(a.codes(2, vec![a.erase(&lineage(&held))]), ["ok"]);
                }
            })
        };
        // while the attachments are copied: after the database was, and before it is checked for the last time
        crate::backup::after_blob_copy(Some(hook()));
        let backups = a.dir.0.join("backups");
        let taken = crate::backup::create(&a.f.s.cfg, Some(&backups));
        crate::backup::after_blob_copy(None);
        assert!(waiting.borrow().is_empty(), "{erases}");
        assert!(changes.iter().all(|c| a.erased(&c.id)));
        assert_eq!(files_with(&backups, SAID), Vec::<PathBuf>::new(), "{erases}: no copy keeps what was deleted");
        if erases == 5 {
            let error = taken.unwrap_err().to_string();
            assert!(error.contains("no snapshot was kept"), "{error}");
            assert!(!files_with(&backups, "").iter().any(|p| p.ends_with("chorus.db")), "nothing half-made stays");
        } else {
            let copy = Connection::open(taken.unwrap().join("chorus.db")).unwrap();
            assert!(changes.iter().all(|c| is_deleted(&copy, &c.id)), "{erases}");
        }
        assert!(meta(&a, "purge_scrub").is_some(), "{erases}: only the first try scrubs; the rest waits");
        crate::backup::create(&a.f.s.cfg, Some(&backups)).unwrap();
        assert_eq!(meta(&a, "purge_scrub"), None);
        assert_eq!(files_with(&a.f.s.cfg.server.data_dir, SAID), Vec::<PathBuf>::new());
    }
}

/// While one finisher writes, an erase neither waits for it nor loses its own record; and the finisher takes
/// away only the records it wrote.
#[test]
fn an_erase_does_not_wait_for_another_finisher() {
    let a = on_disk();
    let (one, two) = (noted(&a), noted(&a));
    crashes_after(21);
    assert_eq!(a.codes(2, vec![a.erase(&lineage(&one))]), ["ok"]);
    crashes_after(0);
    let cfg = a.f.s.cfg.clone();
    let work = crate::purge::Unlogged::take(&cfg, &a.f.s.db.write(Class::Other), true).unwrap().unwrap();
    assert_eq!(a.codes(2, vec![a.erase(&lineage(&two))]), ["ok"]);
    assert_eq!((a.log().len(), unlogged(&a)), (0, 2));
    work.write(&cfg, &a.f.s.db.read(Class::Other)).unwrap();
    work.clear(&a.f.s.db.write(Class::Other)).unwrap();
    assert_eq!((a.log().len(), unlogged(&a)), (1, 1));
    // the next one takes what is left with its own
    let three = noted(&a);
    assert_eq!(a.codes(2, vec![a.erase(&lineage(&three))]), ["ok"]);
    assert_eq!((a.log().len(), unlogged(&a)), (3, 0));
    assert_eq!(a.admitted(), [one.id, two.id, three.id]);
}

/// A change and its deletion in one push: the other devices are sent the tombstone, not what it said.
#[test]
fn a_change_deleted_in_the_push_it_came_with_is_shown_to_nobody() {
    let mut a = on_disk();
    let mut held = a.switch(1);
    held.payload["note"] = json!(SAID);
    let after = a.switch(4);
    a.f.frames();
    let erase = a.erase(&lineage(&held));
    assert_eq!(a.codes(2, vec![held.clone(), erase.clone(), after.clone()]), ["ok", "ok", "ok"]);
    let sent = serde_json::to_string(&a.f.frames()).unwrap();
    assert!(sent.contains(&erase.id) && sent.contains(&after.id) && sent.contains(&held.id), "{sent}");
    assert!(!sent.contains(SAID), "{sent}");
}

/// The purge is only ever handed what was admitted, and asks again all the same: an op of another account, one
/// that applied, one that is no held change, one that is deleted, and any at all outside the decision's own
/// transaction or without a decision stay as they are.
#[test]
fn the_purge_deletes_nothing_but_a_held_change_of_the_account() {
    let a = on_disk();
    let applied = a.take(2, a.switch(2));
    let split = a.take(2, a.remap(71, 5, &[4], json!({})));
    let named = a.take(2, a.op("member.set", 1, Some(member(2)), json!({"name": SAID})));
    let held = noted(&a);
    let purged = a.held_switch();
    let placed = a.held_switch();
    let rep = a.placement(2, &lineage(&placed));
    let mut by = a.resolve(&lineage(&placed), "replaced");
    by.payload["by"] = json!([rep.id]);
    assert_eq!(a.codes(3, unit(vec![rep.clone(), by.clone()])), ["ok", "ok"]);
    let conn = a.f.s.db.write(Class::Other);
    conn.execute("UPDATE op SET payload = '{\"purged\":true}' WHERE id = ?1", [&purged.id]).unwrap();
    let decision = by.id.as_str();
    let before = everything(&conn);
    let attempt = |account: u8, op: &str, group: &[&str]| {
        let change = ingest::admitted_for_test(&id(account), op, group);
        crate::db::savepoint(&conn, "attempt", || crate::purge::erase_never_applied_held_op(&conn, &change))
    };
    for (what, account, op) in [
        ("another account's", 9, &held.id),
        ("applied", 1, &applied.id),
        ("an applied split", 1, &split.id),
        ("no ledger op", 1, &named.id),
        ("purged by the operator", 1, &purged.id),
        ("placed", 1, &placed.id),
        ("what was put in its place", 1, &rep.id),
        ("a decision", 1, &by.id),
        ("unknown", 1, &id(77)),
    ] {
        assert!(attempt(account, op, &[decision]).is_err(), "{what}");
        assert_eq!(everything(&conn), before, "{what}");
    }
    assert!(attempt(1, &held.id, &[]).is_err(), "no decision");
    assert!(attempt(1, &held.id, &["nowhere"]).is_err(), "a decision that is not stored");
    let change = ingest::admitted_for_test(&id(1), &held.id, &[decision]);
    assert!(crate::purge::erase_never_applied_held_op(&conn, &change).is_err(), "outside a transaction");
    assert_eq!(everything(&conn), before);
}

/// The last thing that is asked: without the change every other op must count as it did. No held change is known
/// for which that is not so; here the ledger is signed without a decision that counts, which would take the
/// placement it chose out of the history.
#[test]
fn a_ledger_is_not_signed_without_an_op_that_others_lean_on() {
    let a = Account::new();
    let held = a.held_switch();
    let rep = a.placement(2, &lineage(&held));
    let mut by = a.resolve(&lineage(&held), "replaced");
    by.payload["by"] = json!([rep.id]);
    assert_eq!(a.codes(3, unit(vec![rep, by.clone()])), ["ok", "ok"]);
    let by = a.stored(&by.id).unwrap();
    let waiting = a.held_switch();
    let conn = a.f.s.db.write(Class::Other);
    let sign_without = |op: &Op| {
        crate::db::savepoint(&conn, "attempt", || {
            let before = crate::held::BeforeErase::of(&conn, &id(1))?;
            let marked = chorus_core::op::held_erased_payload().to_string();
            conn.execute("UPDATE op SET payload = ?2 WHERE id = ?1", [&op.id, &marked])?;
            crate::held::sign_after_erase(&conn, &id(1), op, op.seq.unwrap() + 1, before)
        })
    };
    let rows = everything(&conn);
    let why = format!("{:#}", sign_without(&by).unwrap_err());
    assert!(why.contains("other changes would count differently"), "{why}");
    assert_eq!(everything(&conn), rows);
    sign_without(&waiting).unwrap();
}

/// The change was never part of what is derived from the account's front history, so nothing of that is derived
/// again: a push that deletes holds the write lock, and the history can be long. (That the rows are those of a
/// rebuild: `identity_held_replay`, over random histories, and every backup above.)
#[test]
fn a_held_erase_does_not_read_the_front_history() {
    let a = Account::new();
    a.take(2, a.switch(4));
    let (one, two) = (a.held_switch(), a.held_switch());
    let remap = a.held_remap(json!({}));
    for (held, item) in [(&one, lineage(&one)), (&two, lineage(&two)), (&remap, whole(&remap))] {
        let before = crate::fronts::history_loads_for_test();
        assert_eq!(a.codes(2, vec![a.erase(&item)]), ["ok"], "{}", held.kind);
        assert_eq!(crate::fronts::history_loads_for_test() - before, 0, "{}", held.kind);
        assert!(a.erased(&held.id));
    }
}

/// What stands without being folded again was right before. A published row that was not for the ledger, whatever
/// left it behind, is made again and not taken for good: followers read it.
#[test]
fn a_held_erase_makes_a_stale_published_row_again() {
    let a = Account::new();
    a.take(2, a.switch(4));
    let held = a.held_switch();
    let conn = a.f.s.db.write(Class::Other);
    let published = |stale: bool| {
        let mut rows = BTreeSet::new();
        let undone = crate::db::savepoint(&conn, "attempt", || -> anyhow::Result<()> {
            if stale {
                conn.execute("UPDATE front_publication_cache SET masks = 'stale', without_unproven = '{}'", [])?;
            }
            let before = crate::held::BeforeErase::of(&conn, &id(1))?;
            let marked = chorus_core::op::held_erased_payload().to_string();
            conn.execute("UPDATE op SET payload = ?2 WHERE id = ?1", [&held.id, &marked])?;
            crate::held::sign_after_erase(&conn, &id(1), &held, held.seq.unwrap() + 1, before)?;
            rows = everything(&conn)["front_publication_cache"].clone();
            anyhow::bail!("only to look")
        });
        assert_eq!(undone.unwrap_err().to_string(), "only to look");
        rows
    };
    let right = published(false);
    assert_eq!(right.len(), 1);
    assert_eq!(published(true), right);
}

/// No remap that a reversal names is admitted. If one were deleted all the same, its rows would be what a
/// rebuild makes of the reversal, or no backup would be taken any more.
#[test]
fn a_deleted_remap_with_a_reversal_leaves_the_rows_of_a_rebuild() {
    let a = Account::new();
    let remap = a.held_remap(json!({}));
    let reversal = a.take(3, a.op("remap.reverse", 1, remap.entity_id.clone(), json!({"reversed": true})));
    assert_eq!(a.codes(2, vec![a.erase(&whole(&remap))]), ["forbidden"]);
    let mut conn = a.f.s.db.write(Class::Other);
    let change = ingest::admitted_for_test(&id(1), &remap.id, &[&reversal.id]);
    crate::db::savepoint(&conn, "attempt", || crate::purge::erase_never_applied_held_op(&conn, &change)).unwrap();
    let live = everything(&conn)["remap"].clone();
    crate::project::rebuild(&mut conn).unwrap();
    assert_eq!(live, everything(&conn)["remap"]);
}
