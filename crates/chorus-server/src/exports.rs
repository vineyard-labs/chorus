//! Account-owned exports. Every query is anchored to the authenticated account id.

use anyhow::Context;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{
    Connection, OpenFlags, params_from_iter,
    types::{Value, ValueRef},
};

use crate::{db, oplog, private_fs, project};

/// A WAL reader for HTTP exports. The read transaction keeps account, device and op rows from
/// one snapshot while ingest continues on the server's primary connection.
pub fn read_snapshot(path: &Path) -> anyhow::Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.execute_batch("PRAGMA query_only=ON; BEGIN")?;
    Ok(conn)
}

/// Applied operations authored by this account, in server sequence order. The op envelope is
/// preserved so a later importer can replay it without inferring fields from projections.
pub fn ops_jsonl(conn: &Connection, account: &str) -> anyhow::Result<Vec<u8>> {
    let mut out = Vec::new();
    write_ops_jsonl(conn, account, &mut out, |_| true)?;
    Ok(out)
}

/// [`ops_jsonl`], streamed into `out`. `each` is told how many ops are written so far and may
/// stop the export by returning false (then this errors). Returns the op count.
pub fn write_ops_jsonl(
    conn: &Connection,
    account: &str,
    out: &mut dyn std::io::Write,
    mut each: impl FnMut(u64) -> bool,
) -> anyhow::Result<u64> {
    let ids = crate::access::export::op_ids(conn, account)?;
    let mut n = 0u64;
    for id in ids {
        let op = oplog::by_id(conn, &id)?.with_context(|| format!("op {id} disappeared during export"))?;
        serde_json::to_writer(&mut *out, &op)?;
        out.write_all(b"\n")?;
        n += 1;
        if !each(n) {
            anyhow::bail!("stopped");
        }
    }
    Ok(n)
}

/// How the name of a folder begins that an export is written into. Whatever has it is no export yet, and any
/// deletion takes it away from the default place (`data_locations::erase_exports`).
pub(crate) const UNFINISHED: &str = ".unfinished-export-";

const RUN_AGAIN: &str = "something was deleted for good while the export was made: run it again";

/// `chorus-server export`, which runs beside the server: something can be deleted for good while it reads, and it
/// must not keep that.
///
/// It writes into a folder of its own, private and named as unfinished, beside where the export goes. When that is
/// whole and on the disk, it asks under the write lock whether anything was deleted since it began, and only
/// then, still under the lock, does the folder get its name. So:
/// - a deletion that was committed before that is seen here, and nothing is published;
/// - one that is committed after it finds the export whole, under a time that is not later than its own;
/// - what a stop leaves behind has the unfinished name, and no time is asked of it.
pub struct Export {
    account: String,
    /// The default place; `None`: the operator named another.
    root: PathBuf,
    to: Option<PathBuf>,
    staging: PathBuf,
}

#[cfg(test)]
thread_local! {
    /// Run once when an export's files are on the disk; true: the export stops there, as a crash would stop it.
    pub(crate) static AFTER_SYNC: std::cell::RefCell<Option<Box<dyn FnOnce() -> bool>>> =
        const { std::cell::RefCell::new(None) };
    /// The same, when the working database of a SQLite export has the account's rows.
    pub(crate) static AFTER_ROWS: std::cell::RefCell<Option<Box<dyn FnOnce() -> bool>>> =
        const { std::cell::RefCell::new(None) };
    /// Such a crash is under way: nothing cleans up after itself.
    static STOPPED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Export {
    /// Make the folder to write into. `to`: where the export goes, instead of the default place.
    pub fn begin(cfg: &crate::config::Config, account: &str, to: Option<&Path>) -> anyhow::Result<Export> {
        let root = crate::export_job::dir(cfg);
        let beside = match to {
            Some(to) => parent_of(to),
            None => &root,
        };
        fs::create_dir_all(beside).with_context(|| format!("creating {}", beside.display()))?;
        let staging = beside.join(format!("{UNFINISHED}{:016x}", rand::random::<u64>()));
        private_fs::create_private_dir(&staging).with_context(|| format!("creating {}", staging.display()))?;
        Ok(Export { account: account.into(), to: to.map(Path::to_path_buf), staging, root })
    }

    /// The folder that is written into. A stop leaves it.
    pub fn staging(&self) -> &Path {
        &self.staging
    }

    /// What makes the SQLite export of the account in this folder ([`sqlite_copy`]).
    pub fn sqlite(&self) -> impl Fn(&Connection) -> anyhow::Result<Vec<u8>> + use<> {
        let (account, work) = (self.account.clone(), self.staging.join("work"));
        // The working database has what the account wrote, so it is in the folder that a deletion takes away. If
        // that has happened nothing makes the folder again, and the export fails.
        move |conn| {
            private_fs::create_private_dir(&work).context(RUN_AGAIN)?;
            let bytes = sqlite_copy_in(conn, &account, &work)?;
            // before anything is published, or this would be too
            fs::remove_dir_all(&work).context("removing the working copy")?;
            Ok(bytes)
        }
    }

    /// Write the export and return where it is: `files` is given what writes one file, and reads everything it
    /// writes after this has begun. If it fails, nothing is left.
    pub fn write(
        self,
        conn: &Connection,
        files: impl FnOnce(&mut dyn FnMut(&str, Vec<u8>) -> anyhow::Result<()>) -> anyhow::Result<()>,
    ) -> anyhow::Result<PathBuf> {
        let mut names = Vec::new();
        let written = (|| {
            let before = crate::backup::generation(conn)?;
            files(&mut |name, bytes| {
                use std::io::Write as _;
                let mut file = private_fs::create_private_file(&self.staging.join(name))?;
                names.push(name.to_string());
                file.write_all(&bytes)?;
                Ok(file.sync_all()?)
            })?;
            private_fs::sync_dir(&self.staging)?;
            Ok(before)
        })();
        #[cfg(test)]
        if STOPPED.take() {
            return written.map(|_| PathBuf::new());
        }
        #[cfg(test)]
        if written.is_ok() && AFTER_SYNC.take().is_some_and(|f| f()) {
            anyhow::bail!("stopped");
        }
        let done = written.and_then(|before| self.give_name(conn, before, &names));
        match fs::remove_dir_all(&self.staging) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // published; or a deletion took it, and whatever failed did for that
                if done.is_err() { done.context(RUN_AGAIN) } else { done }
            }
            Err(e) => Err(e).with_context(|| format!("remove the unfinished export {}", self.staging.display())),
            Ok(()) => done,
        }
    }

    /// Give the export its name, if nothing was deleted since the purge generation `before`.
    fn give_name(&self, conn: &Connection, before: i64, names: &[String]) -> anyhow::Result<PathBuf> {
        // a push or a purge under way may hold the lock for long
        conn.busy_timeout(std::time::Duration::from_secs(60))?;
        let lock = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
            .context("the server is busy: whether something was deleted meanwhile can't be asked")?;
        anyhow::ensure!(crate::backup::generation(&lock)? == before, RUN_AGAIN);
        let out = self.to.clone().unwrap_or_else(|| {
            self.root.join(format!("{}-{}-{:08x}", self.account, crate::now_ms(), rand::random::<u32>()))
        });
        if out.symlink_metadata().is_err() {
            fs::rename(&self.staging, &out).with_context(|| format!("writing {}", out.display()))?;
        } else {
            // the operator's own folder: beside what is in it, and over nothing
            for name in names {
                let there = out.join(name);
                anyhow::ensure!(there.symlink_metadata().is_err(), "{} is there already", there.display());
            }
            for (n, name) in names.iter().enumerate() {
                if let Err(e) = fs::rename(self.staging.join(name), out.join(name)) {
                    for name in &names[..n] {
                        let _ = fs::remove_file(out.join(name));
                    }
                    return Err(e).with_context(|| format!("writing {}", out.join(name).display()));
                }
            }
            let _ = private_fs::sync_dir(&out);
        }
        // it is there now: nothing from here on may say that it isn't
        let _ = private_fs::sync_dir(parent_of(&out));
        drop(lock);
        Ok(out)
    }
}

fn parent_of(path: &Path) -> &Path {
    path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."))
}

struct CsvSpec {
    name: &'static str,
    columns: &'static [&'static str],
    sql: &'static str,
}

const CSV: &[CsvSpec] = &[
    CsvSpec {
        name: "members",
        columns: &["id", "name", "display_name", "pronouns", "color", "is_archived", "created_at", "created_local"],
        sql: "SELECT id,name,display_name,pronouns,color,(archived_at IS NOT NULL),created_at,
              strftime('%Y-%m-%dT%H:%M:%S',created_at/1000,'unixepoch','localtime')
              FROM member WHERE account_id=?1 ORDER BY created_at,id",
    },
    CsvSpec {
        name: "groups",
        columns: &["id", "kind", "parent_id", "name", "color", "created_at", "created_local"],
        sql: "SELECT id,kind,parent_id,name,color,created_at,
              strftime('%Y-%m-%dT%H:%M:%S',created_at/1000,'unixepoch','localtime')
              FROM member_group WHERE account_id=?1 ORDER BY created_at,id",
    },
    CsvSpec {
        name: "switches",
        columns: &[
            "id",
            "occurred_at",
            "occurred_local",
            "kind",
            "entries",
            "resulting_front",
            "note",
            "was_offline",
            "device_id",
        ],
        sql: "SELECT id,occurred_at,
              strftime('%Y-%m-%dT%H:%M:%S',(occurred_at+tz_offset_min*60000)/1000,'unixepoch'),
              kind,entries,resulting_front,note,was_offline,device_id
              FROM switch WHERE account_id=?1 ORDER BY occurred_at,id",
    },
    CsvSpec {
        name: "front_intervals",
        columns: &[
            "id",
            "subject_type",
            "subject_id",
            "level",
            "is_primary",
            "position",
            "start_at",
            "end_at",
            "start_local",
            "end_local",
            "duration_s",
        ],
        sql: "SELECT id,subject_type,subject_id,level,is_primary,position,start_at,end_at,
              strftime('%Y-%m-%dT%H:%M:%S',(start_at+start_tz_offset_min*60000)/1000,'unixepoch'),
              strftime('%Y-%m-%dT%H:%M:%S',(end_at+start_tz_offset_min*60000)/1000,'unixepoch'),
              (COALESCE(end_at,CAST(strftime('%s','now') AS INTEGER)*1000)-start_at)/1000
              FROM front_interval WHERE account_id=?1 ORDER BY start_at,id",
    },
    CsvSpec {
        name: "front_daily",
        columns: &["day", "subject_type", "subject_id", "level", "seconds", "hours", "as_primary_seconds"],
        sql: "SELECT day,subject_type,subject_id,level,seconds,round(seconds/3600.0,4),as_primary_seconds
              FROM front_daily WHERE account_id=?1 ORDER BY day,subject_type,subject_id,level",
    },
    CsvSpec {
        name: "messages",
        columns: &[
            "id",
            "channel_id",
            "occurred_at",
            "occurred_local",
            "text",
            "cw",
            "reply_to_id",
            "revision_count",
            "sent_offline",
        ],
        sql: "SELECT id,channel_id,occurred_at,
              strftime('%Y-%m-%dT%H:%M:%S',(occurred_at+tz_offset_min*60000)/1000,'unixepoch'),
              text,cw,reply_to_id,revision_count,sent_offline
              FROM message WHERE account_id=?1 AND deleted_at IS NULL ORDER BY occurred_at,id",
    },
    CsvSpec {
        name: "posts",
        columns: &[
            "id",
            "kind",
            "title",
            "text",
            "mood",
            "occurred_at",
            "occurred_local",
            "reply_to_id",
            "revision_count",
        ],
        sql: "SELECT id,kind,title,text,mood,occurred_at,
              strftime('%Y-%m-%dT%H:%M:%S',(occurred_at+tz_offset_min*60000)/1000,'unixepoch'),
              reply_to_id,revision_count
              FROM post WHERE account_id=?1 AND deleted_at IS NULL ORDER BY occurred_at,id",
    },
];

pub const CSV_NAMES: &[&str] = &[
    "members",
    "groups",
    "switches",
    "front_intervals",
    "front_daily",
    "messages",
    "posts",
    "named_switches",
    "named_front_intervals",
];

/// Named-front histories (D-080) are folded from the account's own ops by the shared core rather
/// than read from projection tables. They hold each front's own saved records, including deleted
/// fronts; effective (inherited) history is derived, so it is not exported. Header-only for an
/// account without named fronts. `entries`/`resulting_front` are JSON presence lists.
const NAMED_SWITCH_COLUMNS: &[&str] = &[
    "front_id",
    "id",
    "occurred_at",
    "occurred_local",
    "kind",
    "entries",
    "resulting_front",
    "note",
    "is_retracted",
    "is_history_only",
    "device_id",
];
const NAMED_INTERVAL_COLUMNS: &[&str] = &[
    "front_id",
    "id",
    "subject_type",
    "subject_id",
    "layer_id",
    "is_primary",
    "position",
    "start_at",
    "end_at",
    "start_local",
    "end_local",
    "duration_s",
];

/// `ms` shifted by a UTC offset → "YYYY-MM-DDTHH:MM:SS", matching the SQL exports' local columns.
fn local_iso(ms: i64, tz_offset_min: i32) -> String {
    let t = ms + i64::from(tz_offset_min) * 60_000;
    let secs = t.div_euclid(1000);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    format!("{}T{:02}:{:02}:{:02}", chorus_core::front::civil_date(days), rem / 3600, rem / 60 % 60, rem % 60)
}

/// Column names and string cells (empty = NULL in the SQLite copy).
type NamedTable = (&'static [&'static str], Vec<Vec<String>>);

fn named_rows(conn: &Connection, account: &str, name: &str, now: i64) -> anyhow::Result<Option<NamedTable>> {
    let columns = match name {
        "named_switches" => NAMED_SWITCH_COLUMNS,
        "named_front_intervals" => NAMED_INTERVAL_COLUMNS,
        _ => return Ok(None),
    };
    // Ask whether the account has named fronts at all, not `fronts::current`: that repairs a
    // stale cache by writing, and this runs on the export's read-only snapshot (G3b).
    // One load of the account's `front.*` ops: the "is it configured at all" test and the fold both
    // read them, and parsing the whole history twice is pointless work on every export (F4).
    let ops = crate::fronts::account_ops(conn, account)?;
    if !crate::fronts::any_named(account, &ops) {
        return Ok(Some((columns, Vec::new())));
    }
    let folded = chorus_core::front_history::fold_masked(account, &ops, &crate::held::own_mask(conn, account)?);
    let flag = |b: bool| if b { "1" } else { "0" }.to_string();
    let mut rows = Vec::new();
    for (front, history) in &folded.histories {
        if name == "named_switches" {
            for r in &history.switches {
                rows.push(vec![
                    front.clone(),
                    r.id.clone(),
                    r.occurred_at.to_string(),
                    local_iso(r.occurred_at, r.tz_offset_min),
                    r.kind.to_string(),
                    json(&r.entries),
                    json(&r.resulting_front),
                    r.note.clone().unwrap_or_default(),
                    flag(r.retracted),
                    flag(r.history_only),
                    r.device_id.clone(),
                ]);
            }
        } else {
            for i in &history.intervals {
                let tz = i.start_tz_offset_min;
                rows.push(vec![
                    front.clone(),
                    i.id.clone(),
                    json(&i.subject_type).trim_matches('"').to_string(),
                    i.subject_id.clone(),
                    i.layer_id.clone(),
                    flag(i.is_primary),
                    i.position.to_string(),
                    i.start_at.to_string(),
                    i.end_at.map(|e| e.to_string()).unwrap_or_default(),
                    local_iso(i.start_at, tz),
                    i.end_at.map(|e| local_iso(e, tz)).unwrap_or_default(),
                    ((i.end_at.unwrap_or(now) - i.start_at) / 1000).to_string(),
                ]);
            }
        }
    }
    Ok(Some((columns, rows)))
}

fn json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("front history has JSON-safe fields")
}

/// Integer affinity for the numeric/flag columns of the SQLite copy's named tables.
fn sql_column(name: &str) -> String {
    let integer = name.ends_with("_at") || name.ends_with("_s") || name.starts_with("is_") || name == "position";
    if integer { format!("{name} INTEGER") } else { format!("{name} TEXT") }
}

fn cell(v: ValueRef<'_>) -> String {
    match v {
        ValueRef::Null => String::new(),
        ValueRef::Integer(i) => i.to_string(),
        ValueRef::Real(f) => f.to_string(),
        ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned(),
        ValueRef::Blob(b) => b.iter().map(|x| format!("{x:02x}")).collect(),
    }
}

fn csv_field(out: &mut Vec<u8>, value: &str) {
    if value.bytes().any(|b| matches!(b, b',' | b'"' | b'\n' | b'\r')) {
        out.push(b'"');
        for b in value.bytes() {
            if b == b'"' {
                out.push(b'"');
            }
            out.push(b);
        }
        out.push(b'"');
    } else {
        out.extend_from_slice(value.as_bytes());
    }
}

fn csv_row(out: &mut Vec<u8>, fields: &[String]) {
    for (i, field) in fields.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        csv_field(out, field);
    }
    out.extend_from_slice(b"\r\n");
}

/// One documented, account-filtered tidy CSV. Unknown names return `None`.
pub fn csv(conn: &Connection, account: &str, name: &str) -> anyhow::Result<Option<Vec<u8>>> {
    if let Some((columns, rows)) = named_rows(conn, account, name, crate::now_ms())? {
        let mut out = Vec::new();
        csv_row(&mut out, &columns.iter().map(|s| (*s).to_string()).collect::<Vec<_>>());
        rows.iter().for_each(|row| csv_row(&mut out, row));
        return Ok(Some(out));
    }
    let Some(spec) = CSV.iter().find(|s| s.name == name) else { return Ok(None) };
    let mut out = Vec::new();
    csv_row(&mut out, &spec.columns.iter().map(|s| (*s).to_string()).collect::<Vec<_>>());
    let mut st = conn.prepare(spec.sql)?;
    let mut rows = st.query([account])?;
    while let Some(row) = rows.next()? {
        let fields = (0..spec.columns.len()).map(|i| row.get_ref(i).map(cell)).collect::<Result<Vec<_>, _>>()?;
        csv_row(&mut out, &fields);
    }
    Ok(Some(out))
}

fn copy_owned_rows(
    source: &Connection,
    target: &Connection,
    table: &str,
    filter: &str,
    account: &str,
) -> anyhow::Result<()> {
    // Table and predicate are fixed call-site constants; the account id is always bound.
    let mut select = source.prepare(&format!("SELECT * FROM {table} WHERE {filter}"))?;
    let columns: Vec<String> = select.column_names().iter().map(|s| (*s).to_string()).collect();
    let marks = (1..=columns.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
    let insert = format!("INSERT INTO {table} ({}) VALUES ({marks})", columns.join(","));
    let mut rows = select.query([account])?;
    while let Some(row) = rows.next()? {
        let values = (0..columns.len()).map(|i| row.get::<_, Value>(i)).collect::<Result<Vec<_>, _>>()?;
        target.execute(&insert, params_from_iter(values))?;
    }
    Ok(())
}

struct TemporaryCopy(PathBuf);

impl Drop for TemporaryCopy {
    fn drop(&mut self) {
        #[cfg(test)]
        if STOPPED.get() {
            return;
        }
        let _ = fs::remove_file(&self.0);
    }
}

/// A newly built, single-account database. Only the owner's primary account/device records and
/// applied authored ops enter the file; projections are replayed from those ops. No full-server
/// pages are copied, so SQLite's free pages cannot retain another account's data.
pub fn sqlite_copy(source: &Connection, account: &str, work_dir: &Path) -> anyhow::Result<Vec<u8>> {
    fs::create_dir_all(work_dir)?;
    sqlite_copy_in(source, account, work_dir)
}

/// [`sqlite_copy`] in a folder that is there: it is not made again if it goes meanwhile.
fn sqlite_copy_in(source: &Connection, account: &str, work_dir: &Path) -> anyhow::Result<Vec<u8>> {
    let path = work_dir.join(format!("export-{:016x}.sqlite", rand::random::<u64>()));
    let _cleanup = TemporaryCopy(path.clone());
    let mut target = db::open_new(&path)?;
    db::migrate_new(&mut target)?;
    // the account's own rows of every table data_locations says the export takes: its account
    // and device rows, its authored ops, and retained legacy history of its posts (D-107) that no
    // op can rebuild (only for posts the copied log creates, so the rebuild has nothing
    // stranded). Rows of one consistent source go in whatever order the registry lists them.
    target.execute_batch("PRAGMA foreign_keys = OFF")?;
    for t in crate::data_locations::TABLES {
        if let Some(filter) = t.export {
            copy_owned_rows(source, &target, t.name, filter, account)?;
        }
    }
    target.execute_batch("PRAGMA foreign_keys = ON")?;
    #[cfg(test)]
    if AFTER_ROWS.take().is_some_and(|f| f()) {
        STOPPED.set(true);
        anyhow::bail!("stopped");
    }
    // push endpoints and keys are delivery credentials, not the account's data
    target.execute("UPDATE device SET push_endpoint = NULL, push_p256dh = NULL, push_auth = NULL", [])?;
    crate::keys::carry_admission(source, &target)?;
    project::rebuild(&mut target)?;
    for spec in CSV {
        let view = match spec.name {
            "members" => "v_member",
            "groups" => "v_group",
            "switches" => "v_switch",
            "front_intervals" => "v_front_interval",
            "front_daily" => "v_front_daily",
            "messages" => "v_message",
            "posts" => "v_post",
            _ => unreachable!(),
        };
        let query = spec.sql.replace("account_id=?1", "account_id=(SELECT id FROM account LIMIT 1)");
        target.execute_batch(&format!("CREATE VIEW {view} ({}) AS {query};", spec.columns.join(",")))?;
    }
    // named histories are folded, not projected: export them as plain tables of the same rows
    for (name, table) in [("named_switches", "v_named_switch"), ("named_front_intervals", "v_named_front_interval")] {
        let (columns, rows) = named_rows(&target, account, name, crate::now_ms())?.expect("named table");
        let defs = columns.iter().map(|c| sql_column(c)).collect::<Vec<_>>().join(",");
        target.execute_batch(&format!("CREATE TABLE {table} ({defs});"))?;
        let marks = (1..=columns.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
        let mut insert = target.prepare(&format!("INSERT INTO {table} VALUES ({marks})"))?;
        for row in rows {
            insert.execute(params_from_iter(row.into_iter().map(|v| (!v.is_empty()).then_some(v))))?;
        }
    }
    target.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE;")?;
    drop(target);
    Ok(fs::read(&path)?)
}
