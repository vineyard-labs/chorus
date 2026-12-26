//! "May this program use this file" (D-443, D-556) is answered by `held::may_use` alone, and everything that opens a
//! database file is named here: it asks, or it opens only what was asked before. A new opener fails this test until
//! somebody has decided which. What each way in does with such data is run in `storage/held_key.rs`.

use super::choke_points::{functions_in_the_sources, occurrences, production_sources, source_root};

enum Answer {
    /// It asks before it opens the file, or of what it opened.
    Asks,
    /// It opens only a file that was asked about before, or none that is there already.
    Before(&'static str),
}
use Answer::{Asks, Before};

/// How a file is opened: rusqlite's two ways and this server's names for the second.
const OPENS: &[&str] =
    &["open_in_its_folder(", "Connection::open(", "Connection::open_with", "open_immutable_readonly(", "look_at("];

const SERVER: &str = "the running server's own database: the server opened it through db::open";
const STAGED: &str = "the staged copy: `stage` asked right after it was copied";
const ROTATION: &str = "a published snapshot's marks, to keep or delete it: certified by check_restorable only";

const OPENERS: &[(&str, &str, Answer)] = &[
    ("db.rs", "open", Asks),
    ("db.rs", "open_existing", Asks),
    ("db.rs", "open_new", Before("a file that it has just made")),
    ("db.rs", "open_in_its_folder", Before("for `open` and `open_new`, which are in this list")),
    ("held/activation.rs", "may_use_file", Asks),
    ("lib.rs", "may_use_data", Asks),
    ("backup.rs", "may_use_staged", Asks),
    ("project.rs", "rebuild_swap_timed", Asks),
    ("project.rs", "archive_leftover_aside", Before("the leftover: recover_set_aside asked of both files")),
    ("project.rs", "recover_set_aside", Asks),
    ("project.rs", "rebuild_on", Before("the log of the database its caller has open")),
    ("db.rs", "look_at", Before("what may_use looks through")),
    ("backup.rs", "open_immutable_readonly", Before("the read-only open itself; its callers are in this list")),
    ("db/pool.rs", "open_reader", Before(SERVER)),
    ("exports.rs", "read_snapshot", Before(SERVER)),
    ("backup.rs", "live_lineage", Before(SERVER)),
    ("backup.rs", "rotate_pre_migration", Before(SERVER)),
    ("backup.rs", "take", Before("the copy it just made of the database db::open gave it")),
    ("backup.rs", "stage_blobs", Before("the copy `take` just made")),
    ("backup.rs", "check_inventory", Before(STAGED)),
    ("backup.rs", "verify_rebuild", Before(STAGED)),
    ("backup.rs", "compare_rebuild", Before(STAGED)),
    ("backup.rs", "snapshot_lineage", Before(ROTATION)),
    ("backup.rs", "snapshot_generation", Before(ROTATION)),
    ("backup.rs", "rotate_in", Before(ROTATION)),
    ("backup.rs", "reusable_pre_migration_copy", Before("a copy this server made, compared with its own database")),
    ("purge/on_record.rs", "open", Before("the data a restore replaces: restore_over asked")),
];

fn openers(files: &[(String, String)]) -> Vec<(String, String, String)> {
    functions_in_the_sources(files)
        .into_iter()
        .filter(|(_, _, code, _)| OPENS.iter().any(|open| code.contains(open)))
        .map(|(file, name, code, _)| (file, name, code))
        .collect()
}

fn unanswered(files: &[(String, String)]) -> Vec<String> {
    let mut wrong = Vec::new();
    for (file, name, code) in openers(files) {
        match OPENERS.iter().find(|(f, n, _)| *f == file && *n == name) {
            None => wrong.push(format!("{file}: fn {name} opens a database and is not in OPENERS")),
            // (before the first open, except where it asks of what `look_at` or the read-only open gave it)
            Some((_, _, Asks)) => {
                let asks = code.find("may_use");
                let writes = ["open_in_its_folder(", "Connection::open(", "Connection::open_with"]
                    .iter()
                    .filter_map(|o| code.find(o))
                    .min();
                if asks.is_none() || writes.is_some_and(|w| Some(w) < asks) {
                    wrong.push(format!("{file}: fn {name} opens a database before it asks held::may_use"));
                }
            }
            Some((_, _, Before(why))) => assert!(!why.is_empty()),
        }
    }
    wrong
}

#[test]
fn everything_that_opens_a_database_asks_whether_it_may() {
    let files = production_sources(&source_root());
    let wrong = unanswered(&files);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let found = openers(&files);
    for (file, name, _) in OPENERS {
        assert!(found.iter().any(|(f, n, _)| f == file && n == name), "{file}: fn {name} opens nothing any more");
    }
    // what the table leans on
    let functions = functions_in_the_sources(&files);
    for (file, name, first, then) in [
        ("backup.rs", "stage", "may_use_staged(", "check_inventory("),
        ("backup.rs", "restore_over", "may_use_data(", "stage_or_invalidate("),
        ("project.rs", "recover_set_aside", "may_use_file(", "rename("),
        ("project.rs", "recover_set_aside", "[path, &aside]", "archive_leftover_aside("),
    ] {
        let (_, _, code, _) =
            functions.iter().find(|(f, n, _, _)| f == file && n == name).unwrap_or_else(|| panic!("{file}: fn {name}"));
        let at = |needle: &str| code.find(needle).unwrap_or_else(|| panic!("{file}: fn {name} has no {needle}"));
        assert!(at(first) < at(then), "{file}: fn {name} must do {first} before {then}");
    }
}

#[test]
fn the_key_is_read_in_one_module() {
    let files = production_sources(&source_root());
    let mut elsewhere = occurrences(&files, "held_activated_seq", &["held/activation.rs", "data_locations.rs"]);
    // (data_locations.rs says that it exists, held.rs hands its name on)
    elsewhere.extend(occurrences(&files, "ACTIVATED_SEQ", &["held/activation.rs", "held.rs"]));
    assert!(elsewhere.is_empty(), "the key is read outside held/activation.rs:\n{}", elsewhere.join("\n"));
}

/// Who may call what `held/activation.rs` has: the start that begins it, the commands that must not, and a backup's
/// check, which alone looks at data with held review off (D-558).
const BEGINNING: &[(&str, &[(&str, &str)])] = &[
    ("held::begin(", &[("lib.rs", "open_and_migrate")]),
    ("must_have_begun(", &[("lib.rs", "open_and_migrate"), ("lib.rs", "open_live_existing")]),
    ("as_it_was_written(", &[("backup.rs", "stage")]),
    ("HeldOff::new", &[]),
];

fn misplaced(files: &[(String, String)]) -> Vec<String> {
    let mut wrong = Vec::new();
    let functions = functions_in_the_sources(files);
    for (what, callers) in BEGINNING {
        for (file, name, code, _) in &functions {
            let ours = file == "held/activation.rs" || callers.iter().any(|(f, n)| f == file && n == name);
            if code.contains(what) && !ours {
                wrong.push(format!("{file}: fn {name} has {what}"));
            }
        }
    }
    wrong
}

#[test]
fn only_a_servers_start_begins_held_review() {
    let files = production_sources(&source_root());
    let wrong = misplaced(&files);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let functions = functions_in_the_sources(&files);
    for (what, callers) in BEGINNING {
        for (file, name) in *callers {
            let has =
                |(f, n, code, _): &(String, String, String, String)| f == file && n == name && code.contains(what);
            assert!(functions.iter().any(has), "{file}: fn {name} must call {what}");
        }
    }
    // a purge that was cut short ends first; and nothing reads the ledger before the key is there
    let (_, _, code, _) = functions.iter().find(|(f, n, _, _)| f == "lib.rs" && n == "open_and_migrate").unwrap();
    let at = |needle: &str| code.find(needle).unwrap_or_else(|| panic!("open_and_migrate has no {needle}"));
    assert!(at("purge::finish_if_pending(") < at("held::begin(") && at("held::begin(") < at("held::validate_all("));

    let planted = "fn migrate_now(c: &Connection) { crate::held::begin(c, p)?; let off = HeldOff::new(); }";
    assert_eq!(misplaced(&[("cli.rs".into(), planted.into())]).len(), 2);
}

#[test]
fn a_planted_way_round_is_caught() {
    let plant = |file: &str, body: &str| unanswered(&[(file.to_string(), body.to_string())]);
    for body in [
        "fn peek(p: &Path) { let c = Connection::open(p); }",
        "fn peek(p: &Path) { let c = rusqlite::Connection::open_with_flags(p, F); }",
        "fn peek(p: &Path) { let c = crate::db::look_at(p); }",
        "fn peek(p: &Path) { let c = crate::backup::open_immutable_readonly(p); }",
    ] {
        assert_eq!(plant("other/peek.rs", body).len(), 1, "{body}");
    }
    let late = "fn open(p: &Path) { let c = Connection::open(p); crate::held::may_use_file(p)?; }";
    assert_eq!(plant("db.rs", late).len(), 1);
    assert_eq!(plant("db.rs", "fn open(p: &Path) { let c = Connection::open(p); }").len(), 1);
    assert!(
        plant("db.rs", "fn open(p: &Path) { crate::held::may_use_file(p)?; let c = Connection::open(p); }").is_empty()
    );
}
