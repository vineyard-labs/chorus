//! Which program may use which data (`held::may_use`, D-556): data that held review has run on is refused by a
//! program without it, at every way in and before anything is written, and so is its backup, which stays as good as
//! it was. That every opener asks is guarded by `guards/held_key_choke_point.rs`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use chorus_server::config::Config;
use chorus_server::held::{self, ACTIVATED_SEQ, CannotUse, NEEDS_UPGRADE};
use chorus_server::{backup, db, project, server_lock::ServerLock};
use rusqlite::Connection;
use sha2::{Digest, Sha256};

pub(super) struct Dir {
    pub(super) root: PathBuf,
    pub(super) cfg: Config,
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn beside(path: &Path, more: &str) -> PathBuf {
    PathBuf::from(format!("{}{more}", path.display()))
}

fn slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

impl Dir {
    /// A data directory a server has started on, with one account.
    pub(super) fn new() -> Dir {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("held-key-{:016x}", rand::random::<u64>()));
        let mut cfg = Config::default();
        cfg.server.data_dir = root.join("data");
        cfg.backup.dir = Some(root.join("backups"));
        fs::create_dir_all(&cfg.server.data_dir).unwrap();
        let dir = Dir { root, cfg };
        let conn = dir.serve().unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('alice','person','alice',0)", []).unwrap();
        drop(conn);
        let config = format!(
            "[server]\ndata_dir = '{}'\nlisten = '127.0.0.1:0'\n[backup]\ndir = '{}'\n",
            slashes(&dir.cfg.server.data_dir),
            slashes(&dir.root.join("backups"))
        );
        fs::write(dir.root.join("chorus.toml"), config).unwrap();
        dir
    }

    pub(super) fn serve(&self) -> anyhow::Result<Connection> {
        let lock = ServerLock::hold(&self.cfg)?;
        chorus_server::open_for_server(&self.cfg, &lock)
    }

    pub(super) fn db(&self) -> PathBuf {
        self.cfg.db_path()
    }

    /// Write the key as the release that runs held review does; `value` is an SQL expression.
    fn set_key(&self, value: &str) {
        set_key(&self.db(), value);
    }

    fn cli(&self, args: &[String]) -> (bool, String) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_chorus-server"))
            .arg("--config")
            .arg(self.root.join("chorus.toml"))
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // (a `serve` that isn't refused never ends)
        let started = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if started.elapsed() > Duration::from_secs(60) {
                child.kill().unwrap();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let out = child.wait_with_output().unwrap();
        let said = [out.stdout, out.stderr].map(|s| String::from_utf8_lossy(&s).into_owned()).concat();
        (out.status.success(), said)
    }

    /// Every file and folder, with what is in it. Not the lock file and SQLite's index of the log, which only
    /// say who has the database open.
    pub(super) fn everything(&self) -> BTreeMap<String, Vec<u8>> {
        fn walk(at: &Path, found: &mut BTreeMap<String, Vec<u8>>) {
            for entry in fs::read_dir(at).unwrap().flatten() {
                let path = entry.path();
                let name = slashes(&path);
                if name.ends_with(".server.lock") || name.ends_with("-shm") {
                    continue;
                }
                if path.is_dir() {
                    found.insert(name, Vec::new());
                    walk(&path, found);
                } else {
                    found.insert(name, fs::read(&path).unwrap());
                }
            }
        }
        let mut found = BTreeMap::new();
        walk(&self.root, &mut found);
        found
    }
}

fn set_key(db: &Path, value: &str) {
    let conn = Connection::open(db).unwrap();
    conn.execute(&format!("INSERT OR REPLACE INTO server_meta(key,value) VALUES ('{ACTIVATED_SEQ}',{value})"), [])
        .unwrap();
}

pub(super) fn key(conn: &Connection) -> Option<String> {
    db::meta(conn, ACTIVATED_SEQ).unwrap()
}

/// Refused because held review ran on it, with the sentence and the path.
#[track_caller]
pub(super) fn refused<T>(what: &str, got: anyhow::Result<T>, path: &Path) {
    let Err(error) = got else { panic!("{what}: went on") };
    assert!(
        matches!(error.downcast_ref::<CannotUse>(), Some(CannotUse::NeedsUpgrade(p)) if p == path),
        "{what}: {error:#}"
    );
    assert_eq!(error.to_string(), format!("{NEEDS_UPGRADE} ({})", path.display()), "{what}");
}

pub(super) type Way = (&'static str, fn(&Dir) -> anyhow::Result<()>);

/// Every way into a data directory, in the process.
pub(super) const WAYS: &[Way] = &[
    ("db::open", |d| db::open(&d.db()).map(drop)),
    ("db::open_existing", |d| db::open_existing(&d.db()).map(drop)),
    ("open_for_server", |d| d.serve().map(drop)),
    ("open_for_rebuild", |d| chorus_server::open_for_rebuild(&d.cfg, &ServerLock::hold(&d.cfg)?, false).map(drop)),
    ("open_for_rebuild, in place", |d| {
        chorus_server::open_for_rebuild(&d.cfg, &ServerLock::hold(&d.cfg)?, true).map(drop)
    }),
    ("open_live_existing", |d| chorus_server::open_live_existing(&d.cfg).map(drop)),
    ("open_for_cli", |d| chorus_server::open_for_cli(&d.cfg).map(drop)),
    ("rebuild_swap", |d| project::rebuild_swap(&d.db()).map(drop)),
    ("backup::create", |d| backup::create(&d.cfg, None).map(drop)),
    ("may_use_data", |d| chorus_server::may_use_data(&d.cfg.server.data_dir).map(drop)),
];

#[test]
fn whatever_the_key_says_no_way_in_uses_the_data() {
    let _off = held::disable_ident3_for_test();
    let dir = Dir::new();
    for (what, way) in WAYS {
        way(&dir).unwrap_or_else(|e| panic!("{what} without the key: {e:#}"));
    }
    let _ = fs::remove_dir_all(dir.root.join("backups"));
    for value in ["'0'", "'5'", "''", "'x'", "x'00ff'", "7"] {
        dir.set_key(value);
        let before = dir.everything();
        for (what, way) in WAYS {
            refused(&format!("{what}, {value}"), way(&dir), &dir.db());
            assert_eq!(dir.everything(), before, "{what}, {value}: something was written");
        }
    }
}

/// Neither a migration nor an automatic rebuild is due before the question.
#[test]
fn data_that_would_be_migrated_or_rebuilt_is_refused_before_a_copy_is_made() {
    let _off = held::disable_ident3_for_test();
    let dir = Dir::new();
    let conn = Connection::open(dir.db()).unwrap();
    conn.execute("DELETE FROM server_meta WHERE key = ?1", [project::PROJECTION_VERSION_KEY]).unwrap();
    db::set_meta(&conn, "schema_version", &(db::MIGRATIONS.len() - 1).to_string()).unwrap();
    drop(conn);
    dir.set_key("'5'");
    let before = dir.everything();
    for (what, way) in WAYS {
        refused(what, way(&dir), &dir.db());
        assert_eq!(dir.everything(), before, "{what}: something was written");
    }
}

/// The server was killed after the transaction that wrote the key: it is in the log only.
#[test]
fn a_key_that_only_the_log_has_counts() {
    let _off = held::disable_ident3_for_test();
    let from = Dir::new();
    let open = db::open(&from.db()).unwrap();
    db::set_meta(&open, ACTIVATED_SEQ, "5").unwrap();
    let dir = Dir::new();
    for more in ["", "-wal"] {
        fs::copy(beside(&from.db(), more), beside(&dir.db(), more)).unwrap();
    }
    let has = |more: &str| {
        let bytes = fs::read(beside(&dir.db(), more)).unwrap();
        bytes.windows(ACTIVATED_SEQ.len()).any(|w| w == ACTIVATED_SEQ.as_bytes())
    };
    assert!(!has("") && has("-wal"), "the key must be in the log only");
    let before = dir.everything();
    for (what, way) in WAYS {
        refused(what, way(&dir), &dir.db());
        assert_eq!(dir.everything(), before, "{what}: something was written");
    }
}

/// A rebuild that was cut short left the old database aside, alone or beside a new one: whichever has the key,
/// nothing is moved.
#[test]
fn an_interrupted_swap_is_left_as_it_is() {
    let _off = held::disable_ident3_for_test();
    let both: &[Way] = &[
        ("open_for_server", |d| d.serve().map(drop)),
        ("open_for_rebuild", |d| chorus_server::open_for_rebuild(&d.cfg, &ServerLock::hold(&d.cfg)?, false).map(drop)),
        ("recover_set_aside", |d| project::recover_set_aside(&d.db())),
        ("may_use_data", |d| chorus_server::may_use_data(&d.cfg.server.data_dir).map(drop)),
    ];
    for state in ["only the one aside", "both, the one aside has it", "both, the new one has it"] {
        let dir = Dir::new();
        let aside = project::set_aside_path(&dir.db());
        let mut ways = both.to_vec();
        if state == "only the one aside" {
            fs::rename(dir.db(), &aside).unwrap();
            ways.push(("rebuild_swap", |d| project::rebuild_swap(&d.db()).map(drop)));
        } else {
            fs::copy(dir.db(), &aside).unwrap();
        }
        let has_it = if state.contains("aside") { aside } else { dir.db() };
        set_key(&has_it, "'0'");
        let before = dir.everything();
        for (what, way) in ways {
            refused(&format!("{what}, {state}"), way(&dir), &has_it);
            assert_eq!(dir.everything(), before, "{what}, {state}: something was moved");
        }
    }
}

/// Every command, the server's own and the question itself too.
#[test]
fn every_command_says_it_and_changes_nothing() {
    let dir = Dir::new();
    let ask = ["may-use".to_string()];
    let (ok, said) = dir.cli(&ask);
    assert!(ok && said.contains("can use the data"), "{said}");
    dir.set_key("'0'");
    let before = dir.everything();
    let out = slashes(&dir.root.join("out"));
    let new = slashes(&dir.root.join("new"));
    for args in [
        "serve",
        "migrate",
        "check",
        "may-use",
        "reconcile-status",
        "reconcile-close",
        "rebuild",
        "rebuild --in-place",
        "backup",
        &format!("export --account alice --kind full --to {out}"),
        &format!("import-account --from {out} --check"),
        "purge --account alice --yes",
        "invite --kind system",
        "account show alice",
        "account suspend alice",
        "account resume alice",
        "account quota alice 10",
    ] {
        let (ok, said) = dir.cli(&args.split(' ').map(String::from).collect::<Vec<_>>());
        assert!(!ok && said.contains(NEEDS_UPGRADE) && said.contains("chorus.db"), "{args}: {said}");
        assert_eq!(dir.everything(), before, "{args}: something was written");
    }
    let (ok, said) = dir.cli(&[ask[0].clone(), "--data".into(), new.clone()]);
    assert!(!ok && said.contains("there is no directory"), "{said}");
    fs::create_dir(&new).unwrap();
    let (ok, said) = dir.cli(&[ask[0].clone(), "--data".into(), new]);
    assert!(ok && said.contains("no database"), "{said}");
}

/// A backup whose database has `value` as its key and is whole otherwise: the manifest is that of these bytes.
fn backup_with_key(dir: &Dir, value: &str) -> PathBuf {
    let snapshot = backup::create(&dir.cfg, None).unwrap();
    set_key(&snapshot.join("chorus.db"), value);
    let manifest = snapshot.join("manifest.json");
    let mut said: serde_json::Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    said["database_sha256"] = format!("{:x}", Sha256::digest(fs::read(snapshot.join("chorus.db")).unwrap())).into();
    fs::write(&manifest, serde_json::to_vec(&said).unwrap()).unwrap();
    let marker =
        serde_json::json!({ "manifest_sha256": format!("{:x}", Sha256::digest(fs::read(&manifest).unwrap())) });
    fs::write(snapshot.join("verified.json"), serde_json::to_vec_pretty(&marker).unwrap()).unwrap();
    snapshot
}

#[test]
fn a_backup_that_needs_a_newer_program_is_refused_and_stays_verified() {
    let _off = held::disable_ident3_for_test();
    let dir = Dir::new();
    let snapshot = backup_with_key(&dir, "'5'");
    let work = dir.root.join("work");
    fs::create_dir(&work).unwrap();
    let into = dir.root.join("restored");
    let has_it = snapshot.join("chorus.db");
    let before = dir.everything();
    refused("check_restorable", backup::check_restorable(&snapshot, &work), &has_it);
    refused("restore", backup::restore(&snapshot, &into), &has_it);
    refused("restore over", backup::restore_over(&snapshot, &into, Some(&dir.cfg.server.data_dir)).map(drop), &has_it);
    refused("may_use_data", chorus_server::may_use_data(&snapshot).map(drop), &has_it);
    let args = ["restore", "--from", &slashes(&snapshot), "--into", &slashes(&into)].map(String::from);
    let (ok, said) = dir.cli(&args);
    assert!(!ok && said.contains(NEEDS_UPGRADE), "{said}");
    assert_eq!(dir.everything(), before, "verified.json stays byte for byte, and nothing else appears");

    // one that nobody has verified yet is not certified either
    fs::remove_file(snapshot.join("verified.json")).unwrap();
    let before = dir.everything();
    refused("check_restorable", backup::check_restorable(&snapshot, &work), &has_it);
    assert_eq!(dir.everything(), before);

    // the same bytes are fine for a program that runs held review
    let _on = held::enable_ident3_for_test();
    backup::check_restorable(&snapshot, &work).unwrap();
    assert!(snapshot.join("verified.json").exists());
    backup::restore(&snapshot, &into).unwrap();
    assert_eq!(key(&Connection::open(into.join("chorus.db")).unwrap()).as_deref(), Some("5"));
}

/// The refusal does not hide damage: a database that is not the one the manifest names was never asked.
#[test]
fn a_damaged_backup_loses_its_mark_as_before() {
    let _off = held::disable_ident3_for_test();
    let dir = Dir::new();
    let work = dir.root.join("work");
    fs::create_dir(&work).unwrap();
    for with_key in [false, true] {
        let snapshot = backup::create(&dir.cfg, None).unwrap();
        assert!(snapshot.join("verified.json").exists());
        if with_key {
            set_key(&snapshot.join("chorus.db"), "'5'");
        } else {
            let mut bytes = fs::read(snapshot.join("chorus.db")).unwrap();
            *bytes.last_mut().unwrap() ^= 1;
            fs::write(snapshot.join("chorus.db"), bytes).unwrap();
        }
        let error = backup::check_restorable(&snapshot, &work).unwrap_err();
        assert!(!error.is::<CannotUse>(), "{error:#}");
        assert!(!snapshot.join("verified.json").exists(), "with the key: {with_key}");
    }
}

/// With held review on, the key must be an op number.
#[test]
fn a_program_with_held_review_refuses_a_damaged_key() {
    let _on = held::enable_ident3_for_test();
    let dir = Dir::new();
    for good in ["'0'", "'5'", "'9223372036854775807'"] {
        dir.set_key(good);
        drop(dir.serve().unwrap_or_else(|e| panic!("{good}: {e:#}")));
    }
    for bad in ["''", "'x'", "'-1'", "'+1'", "' 1'", "'9223372036854775808'", "x'35'"] {
        dir.set_key(bad);
        let before = dir.everything();
        for (what, way) in WAYS {
            let Err(error) = way(&dir) else { panic!("{what}, {bad}: went on") };
            assert!(
                matches!(error.downcast_ref::<CannotUse>(), Some(CannotUse::Damaged(_))),
                "{what}, {bad}: {error:#}"
            );
            assert_eq!(dir.everything(), before, "{what}, {bad}: something was written");
        }
    }
    // that is damage of the data, so such a backup is not verified any more
    dir.set_key("'5'");
    let snapshot = backup_with_key(&dir, "'x'");
    let work = dir.root.join("work");
    fs::create_dir(&work).unwrap();
    let error = backup::check_restorable(&snapshot, &work).unwrap_err();
    assert!(error.is::<CannotUse>(), "{error:#}");
    assert!(!snapshot.join("verified.json").exists());
}

/// `--old-data`: its log and database are read, so the program must be able to. A backup from before the key does
/// not get round it.
#[test]
fn a_restore_over_data_with_the_key_is_refused() {
    let _off = held::disable_ident3_for_test();
    let dir = Dir::new();
    let snapshot = backup::create(&dir.cfg, None).unwrap();
    dir.set_key("'5'");
    let (into, old) = (dir.root.join("restored"), dir.cfg.server.data_dir.clone());
    let before = dir.everything();
    refused("restore over", backup::restore_over(&snapshot, &into, Some(&old)).map(drop), &dir.db());
    fs::rename(dir.db(), project::set_aside_path(&dir.db())).unwrap();
    let aside = project::set_aside_path(&dir.db());
    refused("restore over a swap", backup::restore_over(&snapshot, &into, Some(&old)).map(drop), &aside);
    fs::rename(aside, dir.db()).unwrap();
    assert_eq!(dir.everything(), before);
    // an old database that can't be read at all doesn't stop a restore, as before
    fs::write(dir.db(), b"no database").unwrap();
    for more in ["-wal", "-shm"] {
        let _ = fs::remove_file(beside(&dir.db(), more));
    }
    backup::restore_over(&snapshot, &into, Some(&old)).unwrap();
    assert!(into.join("chorus.db").exists());
}

/// Nothing takes the key away.
#[test]
fn the_key_stays_through_vacuum_rebuild_backup_restore_and_purge() {
    let _on = held::enable_ident3_for_test();
    let dir = Dir::new();
    dir.set_key("'5'");
    let still = |what: &str, at: &Path| {
        assert_eq!(key(&Connection::open(at).unwrap()).as_deref(), Some("5"), "after {what}");
    };
    Connection::open(dir.db()).unwrap().execute_batch("VACUUM").unwrap();
    still("VACUUM", &dir.db());
    project::rebuild(&mut db::open(&dir.db()).unwrap()).unwrap();
    still("a rebuild in place", &dir.db());
    project::rebuild_swap(&dir.db()).unwrap();
    still("a swapped rebuild", &dir.db());
    let copy = dir.root.join("copy.db");
    db::backup_to(&db::open(&dir.db()).unwrap(), &copy).unwrap();
    still("a copy before a migration", &copy);
    let snapshot = backup::create(&dir.cfg, None).unwrap();
    still("a backup", &snapshot.join("chorus.db"));
    let into = dir.root.join("restored");
    backup::restore_over(&snapshot, &into, Some(&dir.cfg.server.data_dir)).unwrap();
    still("a restore", &into.join("chorus.db"));
    let mut conn = db::open(&dir.db()).unwrap();
    chorus_server::purge::run(&dir.cfg, &mut conn, &chorus_server::purge::Target::Account("alice".into()), "alice")
        .unwrap();
    chorus_server::purge::scrub(&dir.cfg, &conn).unwrap();
    drop(conn);
    still("a purge and its scrub", &dir.db());
    drop(dir.serve().unwrap());
    still("the next start", &dir.db());
}
