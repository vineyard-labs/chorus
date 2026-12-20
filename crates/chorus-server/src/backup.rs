//! Local backups (D-043, D-515): self-contained snapshots, one lock, verified before they count.
//!
//! ```text
//! <backup_dir>/
//!   .chorus-backups          JSON marker {"format":1,"pool_id":...}: a folder Chorus owns
//!   .chorus-backup.lock      the one exclusive lock every change in the folder takes
//!   chorus-<stamp>-<hex>/    chorus.db (VACUUM INTO), manifest.json, verified.json,
//!                            blobs/<aa>/<bb>/<sha256> (hard links where the filesystem allows)
//!   pre-migrate-<ms>.db      the database as it was before an upgrade migrated it
//!   .chorus-restores         one JSON line per restore from a snapshot here
//!   blobs/                   an older build's shared pool: swept as its snapshots rotate out
//!   .staging-*, .deleting-*  what an interrupted run left: removed whenever the lock is taken
//! ```
//!
//! Threat model (D-424, D-517): other OS users are kept out by owner-only permissions and a
//! world-writable folder is refused; a process running as Chorus's own OS user is out of scope.
//! Errors name the reason and the configured path (logs and CLI); `/admin/health` stays short.

use std::collections::{BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::data_locations::{self, InBackup};
use crate::private_fs;
use crate::{config::Config, db, now_ms};

// ─── what a snapshot contains, in one place (D-443 (a)) ──────────────────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct BlobEntry {
    pub(crate) hash: String,
    pub(crate) size: u64,
}

/// `manifest.json`, format 1 (unchanged by D-515). Fields older builds wrote and this one does not
/// (`capture_order`) are ignored when read.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Manifest<B = Vec<BlobEntry>> {
    pub(crate) format: u32,
    pub(crate) created_at_ms: i64,
    pub(crate) database_sha256: String,
    pub(crate) blobs: B,
    /// The history branch the snapshot's database is on ([`branch`]). An older manifest has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) branch_id: Option<String>,
    /// The installation (`server_meta.instance_id`) the snapshot's database belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) captured_at_ms: Option<i64>,
}

/// The folder's marker, the snapshot's attachments and an older build's shared pool all use it.
pub(crate) const BLOB_POOL: &str = "blobs";
const MANIFEST_NAME: &str = "manifest.json";
const DATABASE_NAME: &str = "chorus.db";

/// A restore-checked snapshot's marker: the SHA-256 of the exact manifest [`check_restorable`]
/// accepted. [`write_marker`] is the only writer and [`marker_digest`] the only reader.
const VERIFIED: &str = "verified.json";
const MAX_MARKER_BYTES: u64 = 4096;

/// What [`VERIFIED`] holds.
#[derive(Serialize, Deserialize)]
struct Verified {
    manifest_sha256: String,
}

/// The marker that says a folder is Chorus's backup folder.
pub(crate) const MARKER: &str = ".chorus-backups";
/// The one lock (D-515): every change in the backup folder holds it exclusively.
pub(crate) const LOCK: &str = ".chorus-backup.lock";
/// What a snapshot or a pre-migration copy is written under until it is whole.
pub(crate) const STAGING: &str = ".staging-";
/// What a rotated-out snapshot is renamed to before it is removed.
pub(crate) const DELETING: &str = ".deleting-";
/// `pre-migrate-<unix ms>.db`.
pub(crate) const PRE_MIGRATION: &str = "pre-migrate-";
/// Source file fingerprint recorded beside the newest `pre-migrate-<unix ms>.db` so repeated
/// failed starts reuse it instead of writing a new full copy on every restart.
pub(crate) const PRE_MIGRATION_META: &str = ".chorus-pre-migrate";
/// The folder's restore record: one JSON line per restore from a snapshot in it (ids and times).
pub(crate) const RESTORES: &str = ".chorus-restores";

/// Files and name prefixes the integration-era D7 builds wrote in a backup folder: removed when the
/// lock is taken (D-515, Neon §4 B). `.chorus-pool-id` is read into the marker first.
const OBSOLETE_FILES: &[&str] = &[".chorus-pool", ".chorus-capture", ".chorus-reclaim-pending", ".chorus-pool-id"];
const OBSOLETE_PREFIXES: &[&str] = &[".chorus-pool-id-stage-", ".unfinished-writer-", ".unfinished-pre-migrate-"];
/// Copies of a snapshot older builds parked under another name. They are never deleted here: the
/// owner inspects them, and their manifests keep their attachments in the legacy pool.
const LEGACY_RECOVERY: &[&str] = &[".retiring-", ".unfinished-"];

fn digest(path: &Path) -> anyhow::Result<(String, u64)> {
    digest_reader(File::open(path).with_context(|| format!("opening {}", path.display()))?).map_err(Into::into)
}

fn digest_reader(mut file: impl Read) -> std::io::Result<(String, u64)> {
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size += n as u64;
    }
    Ok((format!("{:x}", hasher.finalize()), size))
}

/// Copy `source` into `target` and return the SHA-256 and length of exactly the bytes written.
fn copy_hashed(mut source: impl Read, target: &mut File) -> anyhow::Result<(String, u64)> {
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = source.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        target.write_all(&buf[..n])?;
        size += n as u64;
    }
    target.sync_all()?;
    Ok((format!("{:x}", hasher.finalize()), size))
}

fn blob_path(root: &Path, hash: &str) -> anyhow::Result<PathBuf> {
    ensure!(crate::blobs::valid_hash(hash), "invalid blob hash in manifest");
    Ok(crate::blobs::sharded(root, hash))
}

/// Where a snapshot keeps an attachment: its own `blobs/` when it has one (every snapshot this build
/// writes), else the shared pool beside it that older builds wrote (D-515, Neon §2.5).
fn snapshot_blob(snapshot: &Path, hash: &str) -> anyhow::Result<PathBuf> {
    let own = snapshot.join(BLOB_POOL);
    if is_plain_dir(&own) {
        return blob_path(&own, hash);
    }
    blob_path(&snapshot.parent().unwrap_or(snapshot).join(BLOB_POOL), hash)
}

/// Which attachments a snapshot holds: every blob its database marks complete. The writer and the
/// restore's inventory check share this one statement (Astra R2-12).
fn snapshot_blobs(database: &Connection) -> rusqlite::Result<rusqlite::Statement<'_>> {
    database.prepare("SELECT hash, size FROM blob WHERE is_complete = 1 ORDER BY hash")
}

/// Does the registry say a snapshot takes this kind of location (`InBackup`, D-443 (b))?
fn takes(kind: InBackup) -> bool {
    data_locations::FILES.iter().any(|loc| {
        matches!((&loc.backup, &kind), (InBackup::Database, InBackup::Database) | (InBackup::Blobs, InBackup::Blobs))
    })
}

/// A finished snapshot directory, opened with the restore's manifest bounds (health's size total).
pub(crate) struct Snapshot {
    directory: PathBuf,
    manifest: Manifest,
}

impl Snapshot {
    pub(crate) fn open(directory: &Path) -> anyhow::Result<Snapshot> {
        ensure!(directory.is_dir(), "the snapshot is not a directory");
        let manifest = read_bounded_manifest(directory)?;
        if takes(InBackup::Database) {
            ensure!(directory.join(DATABASE_NAME).is_file(), "the snapshot has no chorus.db");
        }
        Ok(Snapshot { directory: directory.to_path_buf(), manifest })
    }

    pub(crate) fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The bytes a restore writes: the database plus every blob the manifest lists.
    pub(crate) fn content_bytes(&self) -> anyhow::Result<u64> {
        let mut total = Some(0u64);
        for loc in data_locations::FILES {
            match loc.backup {
                InBackup::Database => {
                    let size = fs::symlink_metadata(self.directory.join(DATABASE_NAME))?.len();
                    total = total.and_then(|sum| sum.checked_add(size));
                }
                InBackup::Blobs => {
                    for blob in &self.manifest.blobs {
                        total = total.and_then(|sum| sum.checked_add(blob.size));
                    }
                }
                InBackup::No(_) => {}
            }
        }
        total.context("the snapshot's size total is too large")
    }
}

fn local_stamp() -> anyhow::Result<(String, String)> {
    let conn = Connection::open_in_memory()?;
    Ok(conn.query_row(
        "SELECT strftime('%Y%m%d-%H%M%S','now','localtime'), strftime('%H:%M','now','localtime')",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// A real directory: never a symlink or a junction. Only such a directory is treated as a snapshot.
pub(crate) fn is_plain_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).map(|metadata| metadata.file_type().is_dir()).unwrap_or(false)
}

fn is_plain_file(path: &Path) -> bool {
    fs::symlink_metadata(path).map(|metadata| metadata.file_type().is_file()).unwrap_or(false)
}

/// What follows `chorus-` in a snapshot's name: `YYYYMMDD-HHMMSS-` and 8 lowercase hex.
pub(crate) fn is_stamp_suffix(rest: &str) -> bool {
    let bytes = rest.as_bytes();
    bytes.len() == 8 + 1 + 6 + 1 + 8
        && bytes[..8].iter().all(u8::is_ascii_digit)
        && bytes[8] == b'-'
        && bytes[9..15].iter().all(u8::is_ascii_digit)
        && bytes[15] == b'-'
        && bytes[16..].iter().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

/// A snapshot: `chorus-<stamp>-<hex>`. Only a name of this shape is listed, rotated or deleted.
pub(crate) fn is_snapshot_name(name: &str) -> bool {
    name.strip_prefix("chorus-").is_some_and(is_stamp_suffix)
}

/// A pre-migration copy: `pre-migrate-<unix ms>.db`.
pub(crate) fn is_pre_migration_name(name: &str) -> bool {
    pre_migration_stamp(name).is_some()
}

fn pre_migration_stamp(name: &str) -> Option<u64> {
    let stamp = name.strip_prefix(PRE_MIGRATION)?.strip_suffix(".db")?;
    (!stamp.is_empty() && stamp.len() <= 20 && stamp.bytes().all(|b| b.is_ascii_digit())).then(|| stamp.parse().ok())?
}

/// What an interrupted run of this build left: a staged snapshot or copy, or a snapshot being removed.
pub(crate) fn is_transient_name(name: &str) -> bool {
    name.strip_prefix(STAGING).is_some_and(|rest| {
        is_snapshot_name(rest) || is_pre_migration_name(rest) || rest.starts_with(PRE_MIGRATION_META)
    }) || name.strip_prefix(DELETING).is_some_and(is_snapshot_name)
}

/// An older build's parked copy of a snapshot (`.retiring-chorus-…`, `.unfinished-chorus-…`).
pub(crate) fn is_legacy_recovery_name(name: &str) -> bool {
    LEGACY_RECOVERY.iter().any(|prefix| name.strip_prefix(prefix).is_some_and(is_snapshot_name))
}

/// Is this a backup folder Chorus marked?
pub(crate) fn is_chorus_backup_dir(root: &Path) -> bool {
    is_plain_file(&root.join(MARKER))
}

// ─── the folder: adopt, lock, sweep (D-515, Neon §2.1-2.2) ───────────────────────────────────

#[derive(Serialize, Deserialize)]
struct Marker {
    format: u32,
    pool_id: String,
}

enum MarkerState {
    Missing,
    /// An older build's one-line text marker.
    Legacy,
    Current,
}

fn valid_pool_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn read_marker(root: &Path) -> anyhow::Result<MarkerState> {
    let path = root.join(MARKER);
    let Ok(meta) = fs::symlink_metadata(&path) else { return Ok(MarkerState::Missing) };
    ensure!(meta.file_type().is_file(), "{} is not a plain file", path.display());
    let mut bytes = Vec::new();
    File::open(&path)
        .with_context(|| format!("reading {}", path.display()))?
        .take(MAX_MARKER_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_MARKER_BYTES, "{} is too large to be a Chorus backup marker", path.display());
    match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(value) if value.is_object() => {
            let marker: Marker = serde_json::from_value(value)
                .with_context(|| format!("{} is not a Chorus backup marker", path.display()))?;
            ensure!(
                marker.format == 1,
                "{} was written by a newer Chorus (marker format {}); use that version or another folder",
                path.display(),
                marker.format
            );
            ensure!(valid_pool_id(&marker.pool_id), "{} has an invalid pool_id", path.display());
            Ok(MarkerState::Current)
        }
        _ => Ok(MarkerState::Legacy),
    }
}

fn write_marker_file(root: &Path, pool_id: &str) -> anyhow::Result<()> {
    let part = root.join(format!("{MARKER}.part-{:08x}", rand::random::<u32>()));
    let result = (|| -> anyhow::Result<()> {
        let mut file = private_fs::create_private_file(&part)?;
        file.write_all(&serde_json::to_vec(&Marker { format: 1, pool_id: pool_id.to_string() })?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&part, root.join(MARKER))?;
        private_fs::sync_dir(root)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result.with_context(|| format!("marking {} as Chorus's backup folder", root.display()))
}

/// Does an unmarked folder clearly hold Chorus backups, and nothing that rules that out? An empty
/// folder, or one with at least one snapshot whose manifest parses or one pre-migration copy that is
/// a SQLite database, is Chorus's; unknown entries beside them (a hand-made `pre-deploy1-…/`) are
/// left alone. A folder with entries and none of those is refused, untouched. `blobs/` alone is no
/// evidence: the legacy pool sweep would empty it.
fn check_adoptable(root: &Path) -> anyhow::Result<()> {
    let mut chorus = false;
    let mut other = Vec::new();
    for entry in fs::read_dir(root).with_context(|| format!("listing {}", root.display()))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if name == LOCK
            || name == PRE_MIGRATION_META
            || name.starts_with(&format!("{MARKER}.part-"))
            || is_transient_name(&name)
        {
            continue;
        }
        if (is_snapshot_name(&name) && is_plain_dir(&path) && read_bounded_manifest(&path).is_ok())
            || (is_pre_migration_name(&name) && is_plain_file(&path) && is_sqlite_file(&path))
        {
            chorus = true;
        } else {
            other.push(name);
        }
    }
    if chorus || other.is_empty() {
        return Ok(());
    }
    other.sort();
    bail!(
        "the backup directory {} holds files Chorus did not make (such as {}) and no Chorus backups, so Chorus \
         will not use it and changed nothing in it. Set [backup] dir to an empty or new directory, or, if it \
         really is Chorus's, create an empty file named {MARKER} in it",
        root.display(),
        other.first().map(String::as_str).unwrap_or("?")
    )
}

fn is_sqlite_file(path: &Path) -> bool {
    let mut header = [0u8; 16];
    File::open(path).and_then(|mut file| file.read_exact(&mut header)).is_ok() && &header == b"SQLite format 3\0"
}

/// The pool id an integration-era build kept in `.chorus-pool-id` (`v1:<32 hex>` or `<32 hex>`).
fn legacy_pool_id(root: &Path) -> Option<String> {
    let text = fs::read_to_string(root.join(".chorus-pool-id")).ok()?;
    let id = text.trim();
    let id = id.strip_prefix("v1:").unwrap_or(id);
    valid_pool_id(id).then(|| id.to_string())
}

/// A backup folder Chorus owns, held under [`LOCK`] for as long as this value lives. Every change in
/// the folder goes through one of these, so nothing else can be writing there: whatever a
/// `.staging-*` or `.deleting-*` name holds was left by a run that died, and is removed at once.
pub(crate) struct BackupDir {
    root: PathBuf,
    _lock: File,
}

impl BackupDir {
    /// Create or adopt `root`, make it owner-only, take its lock and sweep what interrupted runs and
    /// older builds left (D-515, D-517).
    pub(crate) fn open(root: &Path) -> anyhow::Result<BackupDir> {
        let shown = root.display();
        match fs::symlink_metadata(root) {
            Ok(meta) => ensure!(
                meta.file_type().is_dir(),
                "the backup directory {shown} is not a plain directory (symlinks are not allowed)"
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if let Some(parent) = root.parent().filter(|p| !p.as_os_str().is_empty()) {
                    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
                }
                match private_fs::create_private_dir(root) {
                    Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
                        return Err(error).with_context(|| format!("creating the backup directory {shown}"));
                    }
                    _ => {}
                }
            }
            Err(error) => return Err(error).with_context(|| format!("the backup directory {shown} cannot be read")),
        }
        private_fs::refuse_world_writable(root)?;
        if matches!(read_marker(root)?, MarkerState::Missing) {
            check_adoptable(root)?;
        }
        private_fs::ensure_private_dir(root)
            .with_context(|| format!("the backup directory {shown} could not be made owner-only"))?;
        let lock = open_lock(root)?;
        lock.lock().with_context(|| format!("locking the backup directory {shown}"))?;
        // Read again under the lock: another process may have adopted the folder meanwhile.
        match read_marker(root)? {
            MarkerState::Current => {}
            MarkerState::Missing => {
                write_marker_file(root, &format!("{:032x}", rand::random::<u128>()))?;
                tracing::info!(dir = %shown, "took over the backup directory and marked it ({MARKER})");
            }
            MarkerState::Legacy => {
                let id = legacy_pool_id(root).unwrap_or_else(|| format!("{:032x}", rand::random::<u128>()));
                if let Err(error) = write_marker_file(root, &id) {
                    tracing::warn!(dir = %shown, error = %format!("{error:#}"), "the old backup marker could not be upgraded");
                }
            }
        }
        let dir = BackupDir { root: root.to_path_buf(), _lock: lock };
        dir.sweep();
        let legacy = root.join(BLOB_POOL);
        if is_plain_dir(&legacy)
            && let Err(error) = private_fs::ensure_private_dir(&legacy)
        {
            tracing::warn!(dir = %legacy.display(), error = %error, "the old shared attachment pool could not be made owner-only");
        }
        Ok(dir)
    }

    /// Remove what an interrupted run of this build left (`.staging-*`, `.deleting-*`) and the
    /// integration-era D7 protocol files. Best effort: a failure is logged and retried next time.
    fn sweep(&self) {
        let Ok(entries) = fs::read_dir(&self.root) else { return };
        let mut parked = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let old_scratch = private_fs::is_scratch_name(private_fs::RESTORE_SCRATCH, &name)
                && private_fs::older_than(&path, private_fs::ABANDONED_AFTER);
            if is_transient_name(&name)
                || OBSOLETE_FILES.contains(&name.as_str())
                || OBSOLETE_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
                || old_scratch
            {
                match remove_entry(&path) {
                    Ok(()) => {
                        tracing::info!(entry = %path.display(), "removed what an interrupted or older backup left")
                    }
                    Err(error) => {
                        tracing::warn!(entry = %path.display(), error = %error, "could not remove a leftover backup entry")
                    }
                }
            } else if is_legacy_recovery_name(&name) {
                parked.push(name);
            }
        }
        if !parked.is_empty() {
            parked.sort();
            tracing::warn!(
                dir = %self.root.display(),
                entries = ?parked,
                "an older build parked these snapshot copies; check them and delete them when you no longer need them"
            );
        }
    }

    /// Hash-verified places to hard-link attachments from: the newest verified snapshot's own
    /// `blobs/`, then an older build's shared pool.
    fn link_sources(&self) -> Vec<PathBuf> {
        let mut sources = Vec::new();
        if let Some(newest) =
            snapshot_dirs(&self.root).into_iter().find(|path| is_plain_dir(&path.join(BLOB_POOL)) && is_verified(path))
        {
            sources.push(newest.join(BLOB_POOL));
        }
        let legacy = self.root.join(BLOB_POOL);
        if is_plain_dir(&legacy) {
            sources.push(legacy);
        }
        sources
    }
}

fn open_lock(root: &Path) -> anyhow::Result<File> {
    let path = root.join(LOCK);
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&path).with_context(|| format!("opening {}", path.display()))
}

fn remove_entry(path: &Path) -> std::io::Result<()> {
    if is_plain_dir(path) { fs::remove_dir_all(path) } else { fs::remove_file(path) }
}

// ─── taking a snapshot (D-515, Neon §2.3) ────────────────────────────────────────────────────

/// The purge counter (`server_meta.purge_generation`): a purge increments it inside its
/// transaction, so a copy holding a lower value was taken before that purge committed.
pub fn generation(conn: &Connection) -> anyhow::Result<i64> {
    Ok(db::meta(conn, "purge_generation")?.and_then(|v| v.parse().ok()).unwrap_or(0))
}

/// Create one self-contained snapshot in `to` (or the configured `backup.dir`) and return its path.
/// A committed purge finishes its file work first; a snapshot a purge overlapped is discarded and
/// taken once more (M1). Only a snapshot the restore's own check accepts is ever published.
pub fn create(cfg: &Config, to: Option<&Path>) -> anyhow::Result<PathBuf> {
    ensure!(cfg.db_path().is_file(), "the server database does not exist: {}", cfg.db_path().display());
    let root = to.map(Path::to_path_buf).unwrap_or_else(|| cfg.backup_dir());
    let live = db::open(&cfg.db_path())?;
    ensure!(
        db::pending_migrations(&live)? == 0,
        "the database needs migrating first: start the server once, then back up"
    );
    let dir = BackupDir::open(&root)?;
    for attempt in 0..2 {
        // Neon H1: a backup never captures a purge's generation while its live files still exist.
        crate::purge::finish_pending(cfg, &live)?;
        if let Some(snapshot) = take(cfg, &dir, &live)? {
            return Ok(snapshot);
        }
        if attempt == 0 {
            tracing::warn!("a purge committed while the backup was taken; taking the snapshot again");
        }
    }
    bail!("a purge kept committing while the backup was taken; no snapshot was kept")
}

type TestHook = Box<dyn Fn(&Path)>;

thread_local! {
    /// Tests only (`tests/purge_stores.rs` is an integration test, so these are in every build):
    /// run after the database copy, before and after the attachments, and right before the
    /// publishing rename.
    static AFTER_DB_COPY: std::cell::RefCell<Option<TestHook>> = const { std::cell::RefCell::new(None) };
    static BEFORE_BLOB_COPY: std::cell::RefCell<Option<TestHook>> = const { std::cell::RefCell::new(None) };
    static AFTER_BLOB_COPY: std::cell::RefCell<Option<TestHook>> = const { std::cell::RefCell::new(None) };
    static BEFORE_PUBLISH: std::cell::RefCell<Option<TestHook>> = const { std::cell::RefCell::new(None) };
}

fn run_hook(hook: &'static std::thread::LocalKey<std::cell::RefCell<Option<TestHook>>>, path: &Path) {
    hook.with(|armed| {
        if let Some(f) = armed.borrow().as_ref() {
            f(path);
        }
    });
}

#[doc(hidden)]
pub fn after_db_copy(f: Option<TestHook>) {
    AFTER_DB_COPY.with(|c| *c.borrow_mut() = f);
}

#[doc(hidden)]
pub fn before_blob_copy(f: Option<TestHook>) {
    BEFORE_BLOB_COPY.with(|c| *c.borrow_mut() = f);
}

#[doc(hidden)]
pub fn after_blob_copy(f: Option<TestHook>) {
    AFTER_BLOB_COPY.with(|c| *c.borrow_mut() = f);
}

#[doc(hidden)]
pub fn before_publish(f: Option<TestHook>) {
    BEFORE_PUBLISH.with(|c| *c.borrow_mut() = f);
}

#[cfg(test)]
thread_local! {
    /// Tests only: refuse every hard link, as a filesystem without them would.
    static FAIL_HARD_LINK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Tests only: stop `take` dead (a panic, like a crash) right before the publishing rename.
    static CRASH_BEFORE_PUBLISH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// One attempt: build the snapshot under `.staging-<name>`, check it with the restore's own path,
/// then publish it with one rename while a write reservation keeps a purge from committing between
/// the last comparison and the rename (Astra R6-6). `None` when a purge overlapped it.
fn take(cfg: &Config, dir: &BackupDir, live: &Connection) -> anyhow::Result<Option<PathBuf>> {
    let before = generation(live)?;
    let (stamp, _) = local_stamp()?;
    let name = format!("chorus-{stamp}-{:08x}", rand::random::<u32>());
    let stage = dir.root.join(format!("{STAGING}{name}"));
    private_fs::create_private_dir(&stage).with_context(|| format!("creating {}", stage.display()))?;
    let result = (|| -> anyhow::Result<Option<PathBuf>> {
        let database = stage.join(DATABASE_NAME);
        let mut manifest = Manifest {
            format: 1,
            created_at_ms: now_ms(),
            database_sha256: String::new(),
            blobs: Vec::new(),
            branch_id: None,
            instance_id: None,
            captured_at_ms: None,
        };
        // what a backup takes is what data_locations says, in its order (the database first: the
        // attachments to take are the ones its copy names)
        for loc in data_locations::FILES {
            match loc.backup {
                InBackup::Database => {
                    db::backup_to(live, &database).context("copying the database (VACUUM INTO)")?;
                    run_hook(&AFTER_DB_COPY, &cfg.db_path());
                    let copy = open_immutable_readonly(&database)?;
                    if generation(&copy)? != before || generation(live)? != before || crate::purge::pending(live)? {
                        return Ok(None);
                    }
                    manifest.branch_id = Some(branch(&copy)?);
                    manifest.instance_id = instance(&copy)?;
                    manifest.created_at_ms = now_ms();
                    manifest.captured_at_ms = Some(manifest.created_at_ms);
                    manifest.database_sha256 = digest(&database)?.0;
                }
                InBackup::Blobs => {
                    run_hook(&BEFORE_BLOB_COPY, &cfg.db_path());
                    manifest.blobs = match stage_blobs(cfg, &stage, &database, &dir.link_sources()) {
                        Ok(blobs) => blobs,
                        // an online purge unlinked a live attachment while it was copied (Hydrogen):
                        // the overlap the retry is for; any other failure stays an error
                        Err(_) if generation(live)? != before || crate::purge::pending(live)? => return Ok(None),
                        Err(error) => return Err(error),
                    };
                    run_hook(&AFTER_BLOB_COPY, &cfg.db_path());
                }
                InBackup::No(_) => {}
            }
        }
        let mut file = private_fs::create_private_file(&stage.join(MANIFEST_NAME))?;
        file.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
        file.sync_all()?;
        drop(file);
        // The one answer to "would a restore take this" (D-443 (a)): it writes verified.json.
        check_restorable(&stage, &cfg.server.data_dir).map_err(|error| {
            if error.chain().any(|cause| cause.is::<ProjectionMismatch>()) {
                anyhow::anyhow!(
                    "the snapshot would not restore, so it was not kept: {error:#}; \
                     run `chorus-server rebuild` with the server stopped"
                )
            } else {
                anyhow::anyhow!("the snapshot would not restore, so it was not kept: {error:#}")
            }
        })?;
        private_fs::sync_dir(&stage)?;
        let mut conn = db::open(&cfg.db_path())?;
        let reservation = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if generation(&reservation)? != before || crate::purge::pending(&reservation)? {
            return Ok(None);
        }
        run_hook(&BEFORE_PUBLISH, &cfg.db_path());
        #[cfg(test)]
        if CRASH_BEFORE_PUBLISH.get() {
            panic!("crashed before publishing the snapshot (test)");
        }
        let published = dir.root.join(&name);
        ensure!(fs::symlink_metadata(&published).is_err(), "{} already exists", published.display());
        fs::rename(&stage, &published).with_context(|| format!("publishing {}", published.display()))?;
        private_fs::sync_dir(&dir.root)?;
        drop(reservation);
        Ok(Some(published))
    })();
    if !matches!(result, Ok(Some(_))) && is_plain_dir(&stage) {
        let _ = fs::remove_dir_all(&stage);
    }
    result
}

/// Put every attachment the copied database marks complete into the snapshot's own `blobs/`.
fn stage_blobs(cfg: &Config, stage: &Path, database: &Path, sources: &[PathBuf]) -> anyhow::Result<Vec<BlobEntry>> {
    let pool = stage.join(BLOB_POOL);
    private_fs::create_private_dir(&pool)?;
    let mut dirs = BTreeSet::from([pool.clone()]);
    let copy = open_immutable_readonly(database)?;
    let mut statement = snapshot_blobs(&copy)?;
    let rows = statement.query_map([], |r| Ok(BlobEntry { hash: r.get(0)?, size: r.get::<_, i64>(1)? as u64 }))?;
    let mut blobs = Vec::new();
    for row in rows {
        let entry = row?;
        let target = blob_path(&pool, &entry.hash)?;
        let shard = target.parent().context("a blob path has no parent")?;
        for dir in [shard.parent().context("a blob shard has no parent")?, shard] {
            if dirs.insert(dir.to_path_buf()) {
                private_fs::create_private_dir(dir)?;
            }
        }
        link_or_copy(cfg, &entry, &target, sources)?;
        blobs.push(entry);
    }
    // deepest first, the snapshot's own blobs/ last
    for dir in dirs.iter().rev() {
        private_fs::sync_dir(dir)?;
    }
    Ok(blobs)
}

/// Hard-link an attachment from a backup copy whose bytes still hash right, or copy it from the live
/// data directory (a damaged backup copy is replaced, never linked). A failed link - another disk,
/// the link limit, a filesystem without links - falls back to the copy.
fn link_or_copy(cfg: &Config, entry: &BlobEntry, target: &Path, sources: &[PathBuf]) -> anyhow::Result<()> {
    let expected = (entry.hash.clone(), entry.size);
    for root in sources {
        let source = blob_path(root, &entry.hash)?;
        if !is_plain_file(&source) || !digest(&source).is_ok_and(|found| found == expected) {
            continue;
        }
        #[cfg(test)]
        if FAIL_HARD_LINK.get() {
            break;
        }
        match fs::hard_link(&source, target) {
            Ok(()) => return Ok(()),
            Err(error) => {
                tracing::debug!(error = %error, "could not hard-link a backed-up attachment; copying it");
                break;
            }
        }
    }
    let live = blob_path(&cfg.blob_dir(), &entry.hash)?;
    let source = File::open(&live)
        .with_context(|| format!("the attachment {} is missing from {}", entry.hash, cfg.blob_dir().display()))?;
    let mut file = private_fs::create_private_file(target)?;
    let copied = copy_hashed(source, &mut file)?;
    drop(file);
    if copied != expected {
        let _ = fs::remove_file(target);
        bail!("the attachment {} in {} does not match its hash or size", entry.hash, cfg.blob_dir().display());
    }
    Ok(())
}

/// `space`'s authoritative columns: every column a rebuild reproduces exactly. `chats_seq` and
/// `chats_op_id` are the identity cache's invalidation counters (ACCESS.md §4.3), reset by a rebuild.
pub const SPACE_AUTHORITATIVE_COLS: &str =
    "id, kind, owner_account_id, name, icon, color, description, settings, roles,
            created_at, deleted_at, clocks, roles_hlc, roles_op";

// ─── the manifest reader ─────────────────────────────────────────────────────────────────────

pub(crate) const MAX_INNER_MANIFEST_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const MAX_INNER_MANIFEST_BLOBS: usize = 500_000;

/// Tests only: smaller manifest bounds (bytes, blobs) for snapshots under one directory.
#[cfg(test)]
static TEST_LIMITS: std::sync::Mutex<Vec<(PathBuf, (u64, usize))>> = std::sync::Mutex::new(Vec::new());

fn manifest_limits(snapshot: &Path) -> (u64, usize) {
    #[cfg(test)]
    if let Some((_, limits)) = TEST_LIMITS.lock().unwrap().iter().find(|(root, _)| snapshot.starts_with(root)) {
        return *limits;
    }
    let _ = snapshot;
    (MAX_INNER_MANIFEST_BYTES, MAX_INNER_MANIFEST_BLOBS)
}

thread_local! {
    static BLOB_LIMIT: std::cell::Cell<usize> = const { std::cell::Cell::new(MAX_INNER_MANIFEST_BLOBS) };
    static BLOB_LIMIT_EXCEEDED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[derive(Deserialize)]
struct CheckedBlobs(#[serde(deserialize_with = "read_checked_blobs")] Vec<BlobEntry>);

fn read_checked_blobs<'de, D: serde::Deserializer<'de>>(decoder: D) -> Result<Vec<BlobEntry>, D::Error> {
    struct BlobVisitor;
    impl<'de> serde::de::Visitor<'de> for BlobVisitor {
        type Value = Vec<BlobEntry>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(formatter, "up to {} blob entries", BLOB_LIMIT.get())
        }

        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut sequence: A) -> Result<Self::Value, A::Error> {
            let mut blobs = Vec::new();
            let limit = BLOB_LIMIT.get();
            while let Some(blob) = sequence.next_element()? {
                if blobs.len() == limit {
                    BLOB_LIMIT_EXCEEDED.set(true);
                    return Err(serde::de::Error::custom("too many blobs in the snapshot manifest"));
                }
                blobs.push(blob);
            }
            Ok(blobs)
        }
    }
    decoder.deserialize_seq(BlobVisitor)
}

enum ManifestError {
    NotFound(std::io::Error),
    Io(std::io::Error),
    /// Too large, not the expected JSON, or another format.
    Invalid(anyhow::Error),
}

impl ManifestError {
    fn into_anyhow(self) -> anyhow::Error {
        match self {
            ManifestError::NotFound(error) => anyhow::Error::new(error).context("the snapshot has no manifest.json"),
            ManifestError::Io(error) => anyhow::Error::new(error).context("reading the snapshot's manifest.json"),
            ManifestError::Invalid(error) => error,
        }
    }
}

/// Read a manifest once, within the bounds, and return it with the SHA-256 of exactly those bytes.
fn read_manifest_status(snapshot: &Path) -> Result<(Manifest, String), ManifestError> {
    let file = match File::open(snapshot.join(MANIFEST_NAME)) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(ManifestError::NotFound(error)),
        Err(error) => return Err(ManifestError::Io(error)),
    };
    let oversize = || ManifestError::Invalid(anyhow::anyhow!("the snapshot manifest exceeds the byte limit"));
    let (max_bytes, max_blobs) = manifest_limits(snapshot);
    if file.metadata().map_err(ManifestError::Io)?.len() > max_bytes {
        return Err(oversize());
    }
    let mut bytes = Vec::new();
    std::io::BufReader::new(file).take(max_bytes + 1).read_to_end(&mut bytes).map_err(ManifestError::Io)?;
    if bytes.len() as u64 > max_bytes {
        return Err(oversize());
    }
    let digest = format!("{:x}", Sha256::digest(&bytes));
    BLOB_LIMIT.set(max_blobs);
    BLOB_LIMIT_EXCEEDED.set(false);
    let parsed: Result<Manifest<CheckedBlobs>, _> = serde_json::from_slice(&bytes);
    BLOB_LIMIT.set(MAX_INNER_MANIFEST_BLOBS);
    BLOB_LIMIT_EXCEEDED.set(false);
    let manifest = parsed.map_err(|error| {
        ManifestError::Invalid(anyhow::anyhow!("the snapshot manifest is not the expected JSON: {error}"))
    })?;
    if manifest.format != 1 {
        return Err(ManifestError::Invalid(anyhow::anyhow!("unsupported snapshot manifest format")));
    }
    Ok((
        Manifest {
            format: manifest.format,
            created_at_ms: manifest.created_at_ms,
            database_sha256: manifest.database_sha256,
            blobs: manifest.blobs.0,
            branch_id: manifest.branch_id,
            instance_id: manifest.instance_id,
            captured_at_ms: manifest.captured_at_ms,
        },
        digest,
    ))
}

fn read_manifest_and_digest(snapshot: &Path) -> anyhow::Result<(Manifest, String)> {
    read_manifest_status(snapshot).map_err(ManifestError::into_anyhow)
}

fn read_bounded_manifest(snapshot: &Path) -> anyhow::Result<Manifest> {
    Ok(read_manifest_and_digest(snapshot)?.0)
}

// ─── SQLite names ────────────────────────────────────────────────────────────────────────────

fn push_percent_encoded_byte(out: &mut String, byte: u8) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    out.push('%');
    out.push(HEX[(byte >> 4) as usize] as char);
    out.push(HEX[(byte & 0x0f) as usize] as char);
}

/// A SQLite `file:` URI from native Unix pathname bytes: backslashes stay literal (`%5C`) and
/// non-UTF-8 bytes are percent-encoded, so SQLite opens exactly the path that was hashed.
#[cfg_attr(not(unix), allow(dead_code))]
fn unix_sqlite_uri(raw: &[u8], query: &str) -> Option<String> {
    if raw.is_empty() || raw.contains(&0) {
        return None;
    }
    let prefix = if raw.starts_with(b"/") { "file://" } else { "file:" };
    let mut uri = String::with_capacity(prefix.len() + raw.len() + 24);
    uri.push_str(prefix);
    for &byte in raw {
        if byte == b'/' || ((0x20..0x7F).contains(&byte) && !matches!(byte, b'%' | b'?' | b'#' | b'\\')) {
            uri.push(byte as char);
        } else {
            push_percent_encoded_byte(&mut uri, byte);
        }
    }
    uri.push('?');
    uri.push_str(query);
    Some(uri)
}

/// A SQLite `file:` URI from a Windows path, with drive-letter, UNC, verbatim-prefix and separator
/// normalization (Windows only).
#[cfg_attr(not(windows), allow(dead_code))]
fn windows_sqlite_uri(raw: &str, query: &str) -> Option<String> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let mut normalized = raw.replace('\\', "/");
    // A share is an empty authority and the path `//server/share/...`: SQLite refuses any URI
    // authority other than `localhost`, and Windows opens `//server/share` as the UNC path.
    let prefix = if let Some(rest) = normalized.strip_prefix("//?/UNC/") {
        normalized = format!("//{rest}");
        "file://"
    } else if let Some(rest) = normalized.strip_prefix("//?/") {
        normalized = rest.to_string();
        "file:///"
    } else if normalized.starts_with("//") {
        "file://"
    } else if normalized.as_bytes().get(1) == Some(&b':')
        && normalized.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
    {
        "file:///"
    } else if normalized.starts_with('/') {
        "file://"
    } else {
        "file:"
    };
    let mut uri = String::with_capacity(prefix.len() + normalized.len() + 24);
    uri.push_str(prefix);
    for ch in normalized.chars() {
        match ch {
            '%' => uri.push_str("%25"),
            '?' => uri.push_str("%3F"),
            '#' => uri.push_str("%23"),
            c if (c as u32) < 0x20 => push_percent_encoded_byte(&mut uri, c as u8),
            other => uri.push(other),
        }
    }
    uri.push('?');
    uri.push_str(query);
    Some(uri)
}

/// A SQLite `file:` URI for `path` with `query`, built from the native path without loss.
pub(crate) fn sqlite_uri(path: &Path, query: &str) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        unix_sqlite_uri(path.as_os_str().as_bytes(), query)
    }
    #[cfg(windows)]
    {
        windows_sqlite_uri(path.to_str()?, query)
    }
    #[cfg(not(any(unix, windows)))]
    {
        unix_sqlite_uri(path.to_str()?.as_bytes(), query)
    }
}

/// Open a snapshot's database strictly read-only, creating no `-wal` or `-shm` beside it.
pub(crate) fn open_immutable_readonly(path: &Path) -> rusqlite::Result<Connection> {
    let uri =
        sqlite_uri(path, "mode=ro&immutable=1").ok_or_else(|| rusqlite::Error::InvalidPath(path.to_path_buf()))?;
    Connection::open_with_flags(uri, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI)
}

// ─── the restore's one path, which the check runs too (D-443 (a)) ────────────────────────────

/// Why staging failed: a proven defect of the snapshot's data clears its `verified.json`; a manifest
/// that cannot be parsed already counts as unverified; an environment failure changes nothing.
#[derive(Debug)]
enum StageFailure {
    Defect(anyhow::Error),
    ManifestDefect(anyhow::Error),
    Infra(anyhow::Error),
}

impl StageFailure {
    fn infra<E: Into<anyhow::Error>>(error: E) -> Self {
        Self::Infra(error.into())
    }

    /// After the checksums matched, only SQLite corruption is a defect of the snapshot.
    fn after_checksum(context: &'static str, error: impl Into<anyhow::Error>) -> Self {
        let error: anyhow::Error = error.into();
        let corrupt = error.chain().any(|cause| {
            cause.downcast_ref::<rusqlite::Error>().is_some_and(|sql| {
                matches!(
                    sql.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
                )
            })
        });
        let error = error.context(context);
        if corrupt { Self::Defect(error) } else { Self::Infra(error) }
    }

    fn into_error(self) -> anyhow::Error {
        match self {
            Self::Defect(error) | Self::ManifestDefect(error) | Self::Infra(error) => error,
        }
    }
}

/// A missing file is a defect of the snapshot; any other read failure is the environment's.
fn classify_read(error: anyhow::Error) -> StageFailure {
    let missing = error.chain().any(|cause| {
        cause.downcast_ref::<std::io::Error>().is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
    });
    if missing { StageFailure::Defect(error) } else { StageFailure::Infra(error) }
}

fn classify_inventory_sqlite(error: rusqlite::Error) -> StageFailure {
    let defect = match &error {
        rusqlite::Error::SqliteFailure(inner, _) => matches!(
            inner.code,
            rusqlite::ErrorCode::DatabaseCorrupt
                | rusqlite::ErrorCode::NotADatabase
                | rusqlite::ErrorCode::Unknown
                | rusqlite::ErrorCode::TypeMismatch
                | rusqlite::ErrorCode::ConstraintViolation
                | rusqlite::ErrorCode::SchemaChanged
        ),
        rusqlite::Error::InvalidColumnType(_, _, _)
        | rusqlite::Error::IntegralValueOutOfRange(_, _)
        | rusqlite::Error::FromSqlConversionFailure(_, _, _) => true,
        _ => false,
    };
    let error = anyhow::Error::new(error).context("could not read the snapshot database's attachment inventory");
    if defect { StageFailure::Defect(error) } else { StageFailure::Infra(error) }
}

/// The manifest's attachment list must equal the attachments its database marks complete: a
/// manifest that lost an entry would otherwise restore a database pointing at a missing file.
fn check_inventory(database: &Path, blobs: &mut [BlobEntry]) -> Result<(), StageFailure> {
    blobs.sort_unstable_by(|a, b| a.hash.cmp(&b.hash));
    let database = open_immutable_readonly(database).map_err(classify_inventory_sqlite)?;
    let mut statement = snapshot_blobs(&database).map_err(classify_inventory_sqlite)?;
    let mut rows = statement.query([]).map_err(classify_inventory_sqlite)?;
    let mismatch = || {
        StageFailure::Defect(anyhow::anyhow!(
            "the snapshot manifest's attachment list differs from the complete attachments in its database"
        ))
    };
    for blob in blobs.iter() {
        let row = rows.next().map_err(classify_inventory_sqlite)?.ok_or_else(mismatch)?;
        let hash = row.get_ref(0).map_err(classify_inventory_sqlite)?.as_str().map_err(|_| mismatch())?;
        let size = u64::try_from(row.get::<_, i64>(1).map_err(classify_inventory_sqlite)?).ok();
        if hash != blob.hash || size != Some(blob.size) {
            return Err(mismatch());
        }
    }
    if rows.next().map_err(classify_inventory_sqlite)?.is_some() {
        return Err(mismatch());
    }
    Ok(())
}

fn verify_rebuild(database: &Path) -> anyhow::Result<()> {
    // `db::backup_to` is the one way a copy of a database is made (D-457); the copy sits in the
    // check's own private scratch beside the staged database.
    let verify = database.with_extension("verify.db");
    let source = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .context("the snapshot's database could not be opened")?;
    db::backup_to(&source, &verify).context("the rebuild verification copy failed")?;
    drop(source);
    let result = compare_rebuild(&verify, database);
    let _ = fs::remove_file(&verify);
    result
}

/// A rebuilt projection differs from the snapshot's: a defect of the snapshot's data, not of the
/// environment, so it clears `verified.json` (Hydrogen).
#[derive(Debug)]
struct ProjectionMismatch(String);

impl std::fmt::Display for ProjectionMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "projection mismatch after rebuild: {}", self.0)
    }
}

impl std::error::Error for ProjectionMismatch {}

/// Rebuild the copy and require every authoritative projection to equal the staged database's.
fn compare_rebuild(verify: &Path, database: &Path) -> anyhow::Result<()> {
    let mut rebuilt = db::open(verify)?;
    crate::project::rebuild(&mut rebuilt).context("the snapshot's database could not be rebuilt")?;
    let damaged = crate::identity_release::verify(&rebuilt).context("invalid identity release journal")?;
    if damaged > 0 {
        let source = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        anyhow::ensure!(
            damaged <= crate::identity_release::verify(&source)?,
            "rebuild copy introduced identity release journal damage"
        );
    }
    // I2a2a (D-544): verify held-evidence integrity, missing checkpoints, and full replay on
    // unmarked accounts; already-quarantined accounts stay quarantined with a health warning.
    {
        let source = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        if let Err(why) = crate::held::verify_for_backup(&source, &rebuilt) {
            return Err(ProjectionMismatch(why).into());
        }
    }
    // read-only but not immutable, so the staged copy's WAL stays visible
    let source_uri = sqlite_uri(database, "mode=ro").context("the staged database has no SQLite name")?;
    rebuilt.execute("ATTACH DATABASE ?1 AS source", [source_uri])?;
    for table in data_locations::projections() {
        // What a rebuild must reproduce exactly. Daily totals cut open intervals at "now" and review
        // cards stamp when they were made; the read state's running parts are bookkeeping; lazy
        // caches may be cold after a rebuild; the identity cache's counters restart (ACCESS-0).
        let cols = match *table {
            "front_daily" | "scope_digest" | "identity_cache" => continue,
            "space" => SPACE_AUTHORITATIVE_COLS,
            "front_review" => "id, account_id, switch_a, switch_b, resolution, resolved_at",
            "read_state" => "channel_id, account_id, reader_member_id, last_read_message_id, last_read_message_at",
            _ => "*",
        };
        let differs: bool = rebuilt
            .query_row(
                &format!(
                    "SELECT EXISTS(SELECT {cols} FROM main.{table} EXCEPT SELECT {cols} FROM source.{table}) \
                          OR EXISTS(SELECT {cols} FROM source.{table} EXCEPT SELECT {cols} FROM main.{table})"
                ),
                [],
                |r| r.get(0),
            )
            .with_context(|| format!("comparing the rebuilt {table}"))?;
        if differs {
            return Err(ProjectionMismatch(table.to_string()).into());
        }
    }
    // The sealed state is derived too, though `account` is no projection (E2a, ENCRYPTION §9.1): a
    // snapshot whose roots and `needs` disagree would serve a sealed account with its version gate
    // open. One entry per derived column of a table the loop above does not cover.
    for (table, cols) in data_locations::DERIVED_COLUMNS {
        let differs: bool = rebuilt
            .query_row(
                &format!(
                    "SELECT EXISTS(SELECT {cols} FROM main.{table} EXCEPT SELECT {cols} FROM source.{table}) \
                          OR EXISTS(SELECT {cols} FROM source.{table} EXCEPT SELECT {cols} FROM main.{table})"
                ),
                [],
                |r| r.get(0),
            )
            .with_context(|| format!("comparing the rebuilt {table}"))?;
        if differs {
            return Err(ProjectionMismatch(table.to_string()).into());
        }
    }
    Ok(())
}

/// What a restore wrote into the restored database: its new branch and the one it came from.
struct Restored {
    branch: String,
    from: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    /// Verify only: an attachment's bytes are hashed in place, never copied.
    Check,
    /// Copy everything into the staged tree that a restore publishes.
    Restore,
}

fn stage_database(from: &Path, database: &Path, expected: &str) -> Result<(), StageFailure> {
    let source =
        File::open(from.join(DATABASE_NAME)).context("the snapshot has no chorus.db").map_err(classify_read)?;
    let mut target = private_fs::create_private_file(database).map_err(StageFailure::infra)?;
    let (hash, _) = copy_hashed(source, &mut target).map_err(StageFailure::Infra)?;
    if hash != expected {
        return Err(StageFailure::Defect(anyhow::anyhow!("database checksum mismatch")));
    }
    Ok(())
}

/// Copy and verify `from` into a fresh private scratch inside `parent`: everything a restore checks
/// before it publishes. Returns the scratch (removed on drop), the digest of the exact manifest
/// bytes it verified, and what it wrote into the staged database (a new history branch).
fn stage(
    from: &Path,
    parent: &Path,
    purpose: Purpose,
) -> Result<(private_fs::Scratch, String, Restored), StageFailure> {
    if !from.is_dir() {
        return Err(StageFailure::Infra(anyhow::anyhow!("the backup {} does not exist", from.display())));
    }
    let scratch = private_fs::Scratch::create(parent)
        .with_context(|| format!("creating a private staging directory in {}", parent.display()))
        .map_err(StageFailure::Infra)?;
    let staging = scratch.tree();
    let (manifest, checked) = read_manifest_status(from).map_err(|error| match error {
        ManifestError::Io(_) => StageFailure::Infra(error.into_anyhow()),
        _ => StageFailure::ManifestDefect(error.into_anyhow()),
    })?;
    let database = staging.join(DATABASE_NAME);
    let mut created_dirs = BTreeSet::new();
    let mut blobs = manifest.blobs;
    for loc in data_locations::FILES {
        match loc.backup {
            InBackup::Database => {
                stage_database(from, &database, &manifest.database_sha256)?;
                check_inventory(&database, &mut blobs)?;
            }
            InBackup::Blobs => {
                for entry in &blobs {
                    let source = snapshot_blob(from, &entry.hash).map_err(StageFailure::Defect)?;
                    let opened = File::open(&source)
                        .with_context(|| format!("the attachment {} is missing from the backup", entry.hash))
                        .map_err(classify_read)?;
                    let found = match purpose {
                        Purpose::Check => digest_reader(opened.take(entry.size.saturating_add(1)))
                            .map_err(|error| classify_read(error.into()))?,
                        Purpose::Restore => {
                            let target =
                                blob_path(&staging.join(BLOB_POOL), &entry.hash).map_err(StageFailure::Defect)?;
                            let mut dir = staging.clone();
                            let relative = target.strip_prefix(&staging).map_err(StageFailure::infra)?;
                            for part in relative.parent().into_iter().flat_map(Path::components) {
                                dir.push(part);
                                if created_dirs.insert(dir.clone()) {
                                    private_fs::create_private_dir(&dir).map_err(StageFailure::infra)?;
                                }
                            }
                            let mut file = private_fs::create_private_file(&target).map_err(StageFailure::infra)?;
                            copy_hashed(opened, &mut file).map_err(classify_read)?
                        }
                    };
                    if found != (entry.hash.clone(), entry.size) {
                        return Err(StageFailure::Defect(anyhow::anyhow!(
                            "the backup's copy of attachment {} does not match its hash",
                            entry.hash
                        )));
                    }
                }
            }
            InBackup::No(_) => {}
        }
    }
    let mut conn = db::open(&database)
        .map_err(|error| StageFailure::after_checksum("the snapshot's database could not be opened", error))?;
    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(|error| StageFailure::after_checksum("the snapshot's database could not be checked", error))?;
    if integrity != "ok" {
        return Err(StageFailure::Defect(anyhow::anyhow!("SQLite integrity check failed")));
    }
    // a snapshot from an older build: bring the copy (never the snapshot) to this schema first
    db::migrate(&mut conn).map_err(|error| {
        StageFailure::after_checksum("the snapshot's database could not be migrated to this version", error)
    })?;
    let snap_proj = crate::project::projection_version(&conn)
        .map_err(|error| StageFailure::after_checksum("the snapshot's projection version could not be read", error))?;
    if snap_proj < crate::project::PROJECTION_VERSION {
        // M3: a snapshot taken before a PROJECTION_VERSION bump used older projection rules, so
        // comparing against this build's rebuild would fail and clear its verified.json. Rebuild
        // the private staged copy instead of comparing.
        crate::project::rebuild(&mut conn)
            .map_err(|error| StageFailure::after_checksum("the snapshot's database could not be rebuilt", error))?;
    } else {
        verify_rebuild(&database).map_err(|error| {
            if error.chain().any(|cause| cause.is::<ProjectionMismatch>()) {
                StageFailure::Defect(error)
            } else {
                StageFailure::after_checksum("the snapshot's database could not be rebuilt and compared", error)
            }
        })?;
    }
    let restored = (|| -> anyhow::Result<Restored> {
        // I2a2a (L1, D-544): generate the 128-bit random branch BEFORE writing epoch and reuse
        // that exact branch for BRANCH_ID so restoring the same backup twice yields distinct epochs.
        let restored = Restored { branch: format!("{:032x}", rand::random::<u128>()), from: branch(&conn)? };
        let prev_n = db::meta(&conn, "epoch")?
            .and_then(|s| s.split('-').next().and_then(|p| p.parse::<u64>().ok()))
            .unwrap_or(1);
        db::set_meta(&conn, "epoch", &format!("{}-{}", prev_n + 1, restored.branch))?;
        // Durable restore erase fence set BEFORE serving: pre-restore seqs are never D-262 erasable.
        let max_seq: i64 = conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM op", [], |r| r.get(0))?;
        crate::held::advance_erase_fence(&conn, max_seq)?;
        // ACCESS-0 (D-448): a restored copy starts a fresh identity cache generation
        db::rotate_generation(&conn)?;
        // a new line of history: copies are never compared across a restore (round 7 item 2)
        db::set_meta(&conn, BRANCH_ID, &restored.branch)?;
        db::set_meta(&conn, RESTORED_FROM_BRANCH, &restored.from)?;
        crate::reconcile::start(&conn, crate::now_ms())?;
        // a Link pending in the snapshot may have been used or rotated away since (E2a)
        crate::keys::expire_restored_links(&conn)?;
        Ok(restored)
    })()
    .context("the restored database could not be prepared for serving")
    .map_err(StageFailure::Infra)?;
    drop(conn);
    // every directory this run made is on disk before the tree is published (Astra R8-9)
    for dir in created_dirs.iter().rev().chain(std::iter::once(&staging)) {
        private_fs::sync_dir(dir)
            .context("the restored tree could not be made durable")
            .map_err(StageFailure::Infra)?;
    }
    Ok((scratch, checked, restored))
}

/// [`stage`], clearing a stale `verified.json` when staging proves the snapshot's data defective.
fn stage_or_invalidate(
    from: &Path,
    parent: &Path,
    purpose: Purpose,
) -> anyhow::Result<(private_fs::Scratch, String, Restored)> {
    match stage(from, parent, purpose) {
        Ok(staged) => Ok(staged),
        Err(StageFailure::Defect(error)) => {
            let _ = clear_marker(from);
            Err(error)
        }
        Err(failure) => Err(failure.into_error()),
    }
}

/// Run every check [`restore`] runs on a private staged copy inside `work`, publish nothing, and on
/// success write the snapshot's `verified.json` for the exact manifest checked. The one answer to
/// "would a restore take this snapshot" (D-443 (a)): the writer, rotation and health all use it.
pub fn check_restorable(from: &Path, work: &Path) -> anyhow::Result<()> {
    check_snapshot(from, work).map(|_| ())
}

fn check_snapshot(from: &Path, work: &Path) -> anyhow::Result<String> {
    let (scratch, checked, _) = stage_or_invalidate(from, work, Purpose::Check)?;
    drop(scratch);
    if marker_digest(from).as_deref() != Some(checked.as_str())
        && let Err(error) = write_marker(from, &checked)
    {
        let _ = clear_marker(from);
        return Err(error);
    }
    Ok(checked)
}

/// The digest of a snapshot's manifest as it is on disk right now: what a marker names.
fn manifest_sha256(snapshot: &Path) -> anyhow::Result<String> {
    let (limit, _) = manifest_limits(snapshot);
    let (digest, bytes) = digest_reader(File::open(snapshot.join(MANIFEST_NAME))?.take(limit + 1))?;
    ensure!(bytes <= limit, "the snapshot manifest exceeds the byte limit");
    Ok(digest)
}

/// The one writer of `verified.json`, after the restore's staged check passed for `checked`. It
/// refuses when the manifest on disk is no longer those bytes (round 5 rule 3).
fn write_marker(snapshot: &Path, checked: &str) -> anyhow::Result<()> {
    ensure!(manifest_sha256(snapshot)? == checked, "the snapshot's manifest changed after the restore check read it");
    let bytes = serde_json::to_vec(&Verified { manifest_sha256: checked.to_string() })?;
    let part = snapshot.join(format!(".verified-part-{:08x}", rand::random::<u32>()));
    let written = (|| -> anyhow::Result<()> {
        let mut file = private_fs::create_private_file(&part)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&part, snapshot.join(VERIFIED))?;
        Ok(())
    })();
    if written.is_err() {
        let _ = fs::remove_file(&part);
    }
    written.context("the snapshot's verified.json could not be written")?;
    ensure!(marker_digest(snapshot).as_deref() == Some(checked), "the snapshot's verified.json did not read back");
    Ok(())
}

/// The one clearer of `verified.json`, when a check proves the snapshot's data defective.
fn clear_marker(snapshot: &Path) -> std::io::Result<()> {
    match fs::remove_file(snapshot.join(VERIFIED)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The one reader: the digest the marker was written for, when it still names the manifest's bytes.
fn marker_digest(snapshot: &Path) -> Option<String> {
    let path = snapshot.join(VERIFIED);
    if !is_plain_file(&path) {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(&path).ok()?.take(MAX_MARKER_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_MARKER_BYTES {
        return None;
    }
    let marker: Verified = serde_json::from_slice(&bytes).ok()?;
    (manifest_sha256(snapshot).ok()? == marker.manifest_sha256).then_some(marker.manifest_sha256)
}

/// Did a restore check accept this snapshot as it is now? The one question eligibility, health,
/// scheduling and rotation ask.
pub(crate) fn is_verified(snapshot: &Path) -> bool {
    marker_digest(snapshot).is_some()
}

/// Restore `from` into a new directory `into`. A failed verification leaves `into` untouched; an
/// existing `into` is never overwritten.
pub fn restore(from: &Path, into: &Path) -> anyhow::Result<()> {
    ensure!(from.is_dir(), "the backup {} does not exist", from.display());
    ensure!(
        !into.components().any(|part| matches!(part, std::path::Component::ParentDir)),
        "the restore destination must not contain \"..\""
    );
    ensure!(into.symlink_metadata().is_err(), "the restore destination {} already exists", into.display());
    let parent = into.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let (scratch, _, restored) = stage_or_invalidate(from, parent, Purpose::Restore)?;
    scratch.publish(into)?;
    drop(scratch);
    private_fs::sync_dir(parent).with_context(|| {
        format!(
            "the restore was published to {} but could not be made durable; restore again into a new directory",
            into.display()
        )
    })?;
    record_restore(from, &restored);
    Ok(())
}

// ─── history branches (round 7 item 2, D-466) ────────────────────────────────────────────────
//
// A restore rolls the data back, and the restored server's counters then grow again from there, so
// counters order copies only along one line of history. A restore starts a new line - a branch -
// and rotation compares counters only between copies on the live database's branch.

const INSTANCE_ID: &str = "instance_id";
const BRANCH_ID: &str = "branch_id";
const RESTORED_FROM_BRANCH: &str = "restored_from_branch";
/// The branch of a database no restore made.
pub(crate) const LEGACY_BRANCH: &str = "legacy";

/// The `(instance_id, branch_id)` pair that identifies one installation's active history line.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Lineage {
    instance_id: String,
    branch_id: String,
}

/// The branch `conn`'s database is on.
pub fn branch(conn: &Connection) -> anyhow::Result<String> {
    Ok(db::meta(conn, BRANCH_ID)?.unwrap_or_else(|| LEGACY_BRANCH.to_string()))
}

fn instance(conn: &Connection) -> anyhow::Result<Option<String>> {
    Ok(db::meta(conn, INSTANCE_ID)?.filter(|id| !id.trim().is_empty()))
}

/// The live database's lineage, read without writing; `None` when it cannot be established.
fn live_lineage(cfg: &Config) -> Option<Lineage> {
    let conn = Connection::open_with_flags(cfg.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let instance_id = instance(&conn).ok()??;
    let branch_id = branch(&conn).ok()?;
    Some(Lineage { instance_id, branch_id })
}

/// What a snapshot's database names, which its manifest (when it names either) must agree with.
fn manifest_lineage(manifest: &Manifest, db: &Connection) -> Option<Lineage> {
    let held_instance = instance(db).ok()??;
    let held_branch = branch(db).ok()?;
    let instance_ok = manifest.instance_id.as_ref().is_none_or(|named| named == &held_instance);
    let branch_ok = manifest.branch_id.as_ref().is_none_or(|named| named == &held_branch);
    (instance_ok && branch_ok).then_some(Lineage { instance_id: held_instance, branch_id: held_branch })
}

fn snapshot_lineage(snapshot: &Path) -> Option<Lineage> {
    let manifest = read_bounded_manifest(snapshot).ok()?;
    let db = open_immutable_readonly(&snapshot.join(DATABASE_NAME)).ok()?;
    manifest_lineage(&manifest, &db)
}

/// Append this restore to the record beside the backups it came from, when they sit in a marked
/// folder. Best effort: the restored database already names its branch.
fn record_restore(from: &Path, restored: &Restored) {
    let Some(root) = from.parent().filter(|root| is_chorus_backup_dir(root)) else { return };
    let snapshot = from.file_name().map(|name| name.to_string_lossy().into_owned()).filter(|n| is_snapshot_name(n));
    let line = serde_json::json!({
        "at": now_ms(),
        "branch_id": restored.branch,
        "restored_from": restored.from,
        "snapshot": snapshot,
    });
    let path = root.join(RESTORES);
    let appended = (|| -> std::io::Result<()> {
        let mut file = match private_fs::create_private_file(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                fs::OpenOptions::new().append(true).open(&path)?
            }
            Err(error) => return Err(error),
        };
        use std::io::Seek;
        file.seek(std::io::SeekFrom::End(0))?;
        file.write_all(format!("{line}\n").as_bytes())?;
        file.sync_all()
    })();
    if let Err(error) = appended {
        tracing::warn!(record = %path.display(), error = %error, "the restore could not be recorded beside the backups");
    }
}

/// The purge generation a snapshot's database holds, for the purge CLI.
pub fn snapshot_generation(snapshot: &Path) -> Option<i64> {
    generation(&open_immutable_readonly(&snapshot.join(DATABASE_NAME)).ok()?).ok()
}

// ─── listing ─────────────────────────────────────────────────────────────────────────────────

/// Shaped like a published snapshot: the name, a plain directory, a manifest the restore's reader
/// accepts and the database. Shape only; [`snapshots`] lists the verified ones.
fn snapshot_is_complete(path: &Path) -> bool {
    is_plain_dir(path)
        && path.file_name().is_some_and(|name| is_snapshot_name(&name.to_string_lossy()))
        && read_bounded_manifest(path).is_ok()
        && (!takes(InBackup::Database) || is_plain_file(&path.join(DATABASE_NAME)))
}

/// Every snapshot-shaped directory in `root`, newest first (names start with the local stamp).
fn snapshot_dirs(root: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| snapshot_is_complete(p))
        .collect();
    found.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    found
}

/// The snapshots in `root` a restore check accepted, newest first.
pub fn snapshots(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    Ok(snapshot_dirs(root).into_iter().filter(|path| is_verified(path)).collect())
}

/// Verified snapshots on the live database's `(instance_id, branch_id)`, newest first, evaluated
/// lazily. Empty when the live lineage cannot be established.
pub(crate) fn live_branch_snapshots(cfg: &Config) -> anyhow::Result<impl Iterator<Item = PathBuf>> {
    let live = live_lineage(cfg);
    let list = if live.is_some() { snapshots(&cfg.backup_dir())? } else { Vec::new() };
    Ok(list.into_iter().filter(move |path| live.as_ref().is_some_and(|l| snapshot_lineage(path).as_ref() == Some(l))))
}

/// How many verified backups belong to this installation on another branch (from before a restore):
/// rotation keeps them until the owner removes them. What health shows.
pub(crate) fn kept_from_before_a_restore(cfg: &Config) -> usize {
    let Some(live) = live_lineage(cfg) else { return 0 };
    snapshots(&cfg.backup_dir())
        .map(|found| {
            found
                .iter()
                .filter(|path| {
                    snapshot_lineage(path)
                        .is_some_and(|l| l.instance_id == live.instance_id && l.branch_id != live.branch_id)
                })
                .count()
        })
        .unwrap_or(0)
}

/// Is there a verified live-branch snapshot of `date` (`YYYYMMDD`)? What the nightly schedule asks.
fn has_snapshot_for(cfg: &Config, date: &str) -> anyhow::Result<bool> {
    let prefix = format!("chorus-{date}");
    Ok(live_branch_snapshots(cfg)?.any(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&prefix))))
}

// ─── rotation (D-484, Neon §2.4) ─────────────────────────────────────────────────────────────

fn valid_time(time: &str) -> bool {
    let Some((hour, minute)) = time.split_once(':') else { return false };
    hour.len() == 2
        && minute.len() == 2
        && hour.parse::<u8>().is_ok_and(|h| h < 24)
        && minute.parse::<u8>().is_ok_and(|m| m < 60)
}

fn day_number(date: &str) -> Option<i64> {
    if date.len() != 8 || !date.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let y: i64 = date[..4].parse().ok()?;
    let m: i64 = date[4..6].parse().ok()?;
    let d: i64 = date[6..8].parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = y - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    Some(era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468)
}

/// Where a snapshot's data sits along its branch: its purge counter, then the last op its log holds.
fn database_order(database: &Connection) -> Option<(i64, i64)> {
    let generation = generation(database).ok()?;
    let last_op: i64 = database.query_row("SELECT coalesce(max(seq), 0) FROM op", [], |row| row.get(0)).ok()?;
    Some((generation, last_op))
}

/// A verified snapshot on the live branch that rotation may keep or delete.
struct Candidate {
    path: PathBuf,
    name: String,
    checked: String,
    order: Option<(i64, i64)>,
    created_at_ms: i64,
    blobs: HashSet<String>,
}

impl Candidate {
    /// The name's stamp: copies from the same second tie and both stay.
    fn stamp(&self) -> Option<&str> {
        self.name.strip_prefix("chorus-")?.get(..15)
    }

    fn certified(&self) -> bool {
        marker_digest(&self.path).as_deref() == Some(self.checked.as_str())
    }
}

/// A retained snapshot rotation may cite to delete an older one; its restore check runs at most
/// once per rotation, and only when a deletion depends on it (Astra R6-3).
struct Keeper {
    snapshot: Candidate,
    passed: Option<bool>,
}

/// Keep the newest snapshot for each day, Monday-based week and month up to each configured count.
/// Only verified snapshots on the live branch take a place or can be deleted; copies from before a
/// restore and from another installation stay. Then the legacy pool loses what nothing names.
pub fn rotate(cfg: &Config) -> anyhow::Result<()> {
    let root = cfg.backup_dir();
    if !is_chorus_backup_dir(&root) {
        return Ok(());
    }
    rotate_in(&BackupDir::open(&root)?, cfg).map(|_| ())
}

/// One rotation pass under the folder's lock; returns how many copies it kept because they are on
/// another branch of this installation.
fn rotate_in(dir: &BackupDir, cfg: &Config) -> anyhow::Result<usize> {
    let work = &cfg.server.data_dir;
    let live = live_lineage(cfg);
    if live.is_none() {
        tracing::warn!("the live database could not be read; rotation kept every copy this time");
    }
    let mut candidates = Vec::new();
    let mut other_branch = 0;
    for path in snapshot_dirs(&dir.root) {
        let Ok((manifest, checked)) = read_manifest_and_digest(&path) else { continue };
        // an older build's snapshot has no verified.json yet: it takes a place once the same check passes
        if marker_digest(&path).as_deref() != Some(checked.as_str())
            && !check_snapshot(&path, work).is_ok_and(|rechecked| rechecked == checked)
        {
            continue;
        }
        let Some(live) = live.as_ref() else { continue };
        let Ok(database) = open_immutable_readonly(&path.join(DATABASE_NAME)) else { continue };
        let Some(lineage) = manifest_lineage(&manifest, &database) else { continue };
        if &lineage == live {
            candidates.push(Candidate {
                name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                path,
                checked,
                order: database_order(&database),
                created_at_ms: manifest.created_at_ms,
                blobs: manifest.blobs.into_iter().map(|blob| blob.hash).collect(),
            });
        } else if lineage.instance_id == live.instance_id {
            other_branch += 1;
        }
    }
    let mut days = HashSet::new();
    let mut weeks = HashSet::new();
    let mut months = HashSet::new();
    let mut keepers = Vec::new();
    let mut doomed = Vec::new();
    for snapshot in candidates {
        let date = snapshot.name.get(7..15).unwrap_or("").to_string();
        let Some(day) = day_number(&date) else { continue };
        let week = (day + 3).div_euclid(7);
        let month = date[..6].to_string();
        let daily = !days.contains(&date) && days.len() < cfg.backup.keep_daily.max(1) as usize;
        let weekly = !weeks.contains(&week) && weeks.len() < cfg.backup.keep_weekly as usize;
        let monthly = !months.contains(&month) && months.len() < cfg.backup.keep_monthly as usize;
        if daily || weekly || monthly {
            days.insert(date);
            weeks.insert(week);
            months.insert(month);
            keepers.push(Keeper { snapshot, passed: None });
        } else {
            doomed.push(snapshot);
        }
    }
    // Newest first: a doomed copy no keeper may replace stays, and is a keeper for older ones.
    let mut held = 0;
    for snapshot in doomed {
        if let Some(snapshot) = remove_doomed(dir, snapshot, work, &mut keepers)? {
            held += 1;
            keepers.push(Keeper { snapshot, passed: None });
        }
    }
    if held > 0 {
        tracing::warn!(held, "no newer retained snapshot passes the restore's checks; rotation kept those copies");
    }
    if other_branch > 0 {
        tracing::info!(
            kept = other_branch,
            "backups from before a restore are kept until the owner removes them (docs/OPS.md section 5)"
        );
    }
    match sweep_legacy_pool(dir) {
        Ok(0) => {}
        Ok(removed) => tracing::info!(removed, "removed attachments no snapshot names from the old shared pool"),
        Err(error) => tracing::warn!(error = %format!("{error:#}"), "the old shared attachment pool was not swept"),
    }
    Ok(other_branch)
}

/// May `doomed` go? Only when a retained keeper on the same branch passes the restore check now and
/// holds the doomed copy's data (D-484): strictly newer data, or the same data taken in a later
/// second with every attachment the doomed copy names.
fn may_delete<'k>(doomed: &Candidate, work: &Path, keepers: &'k mut [Keeper]) -> Option<&'k Candidate> {
    let order = doomed.order?;
    if !doomed.certified() {
        return None;
    }
    let now = now_ms();
    for keeper in keepers {
        let snapshot = &keeper.snapshot;
        let newer_data = snapshot.name > doomed.name && snapshot.order.is_some_and(|k| k > order);
        let same_data_covered = snapshot.stamp() != doomed.stamp()
            && snapshot.order == Some(order)
            && snapshot.created_at_ms > doomed.created_at_ms
            && snapshot.created_at_ms <= now
            && doomed.blobs.is_subset(&snapshot.blobs);
        if !(newer_data || same_data_covered) || !snapshot.certified() {
            continue;
        }
        let passed = *keeper.passed.get_or_insert_with(|| {
            check_snapshot(&snapshot.path, work).is_ok_and(|checked| checked == snapshot.checked)
        });
        if passed && keeper.snapshot.certified() {
            return Some(&keeper.snapshot);
        }
    }
    None
}

/// Rotation's one way to delete a snapshot: [`may_delete`], then rename it to `.deleting-<name>`
/// and remove it. Its own hard links go with it; an attachment's bytes go when the last snapshot
/// linking them does. A crash in between leaves `.deleting-*`, which the next lock removes.
/// Returns the snapshot when it stays.
fn remove_doomed(
    dir: &BackupDir,
    doomed: Candidate,
    work: &Path,
    keepers: &mut [Keeper],
) -> anyhow::Result<Option<Candidate>> {
    if may_delete(&doomed, work, keepers).is_none() {
        return Ok(Some(doomed));
    }
    let deleting = dir.root.join(format!("{DELETING}{}", doomed.name));
    fs::rename(&doomed.path, &deleting).with_context(|| format!("moving {} out of rotation", doomed.path.display()))?;
    private_fs::sync_dir(&dir.root)?;
    if let Err(error) = fs::remove_dir_all(&deleting) {
        tracing::warn!(entry = %deleting.display(), error = %error, "a rotated snapshot could not be removed yet; the next backup removes it");
    }
    Ok(None)
}

/// An older build's shared pool (`<backup_dir>/blobs/`): remove every Chorus blob file
/// (`blobs/<aa>/<bb>/<sha256>`) no remaining snapshot without its own `blobs/` names, and the pool
/// itself once it is empty (D-515, Neon §2.4). The pool may be such a snapshot's only copy, so a
/// manifest that is missing or cannot be read stops the sweep: a read failure never shrinks what is
/// kept. Anything not shaped like a Chorus blob is left where it is.
///
/// A folder the owner made in the backup folder (an older build's `backup --to`, a moved snapshot)
/// counts too: it may be a snapshot itself or hold snapshots one level down, and a blob such a
/// snapshot names stays unless the snapshot holds its own copy where a restore of it looks
/// ([`snapshot_blob`]). There a missing manifest means "not a snapshot"; an unreadable one stops
/// the sweep.
fn sweep_legacy_pool(dir: &BackupDir) -> anyhow::Result<usize> {
    let pool = dir.root.join(BLOB_POOL);
    if !is_plain_dir(&pool) {
        return Ok(0);
    }
    let mut named = HashSet::new();
    for entry in fs::read_dir(&dir.root)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if !is_plain_dir(&path) || name == BLOB_POOL || is_transient_name(&name) {
            continue;
        }
        let chorus = is_snapshot_name(&name) || is_legacy_recovery_name(&name);
        if chorus && is_plain_dir(&path.join(BLOB_POOL)) {
            continue;
        }
        let mut snapshots = vec![path.clone()];
        if !chorus {
            for child in fs::read_dir(&path).with_context(|| format!("reading {}", path.display()))? {
                let child = child?.path();
                if is_plain_dir(&child) {
                    snapshots.push(child);
                }
            }
        }
        for snapshot in snapshots {
            match read_manifest_status(&snapshot) {
                Ok((manifest, _)) => {
                    for blob in manifest.blobs {
                        let own = snapshot_blob(&snapshot, &blob.hash)?;
                        if own.starts_with(&pool) || !is_plain_file(&own) {
                            named.insert(blob.hash);
                        }
                    }
                }
                Err(ManifestError::NotFound(_)) if !chorus => {}
                Err(ManifestError::NotFound(_) | ManifestError::Invalid(_)) => {
                    tracing::warn!(
                        backup = %snapshot.display(),
                        "this backup's manifest is missing or unreadable and its attachments may live only in the old shared pool, so the pool was not swept; repair or remove that backup"
                    );
                    return Ok(0);
                }
                Err(error) => return Err(error.into_anyhow().context(format!("reading {}", snapshot.display()))),
            }
        }
    }
    let shard = |name: &str| name.len() == 2 && name.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
    let mut removed = 0;
    let mut unknown = false;
    for first in fs::read_dir(&pool)? {
        let first = first?;
        let (first_name, first) = (first.file_name().to_string_lossy().into_owned(), first.path());
        if !shard(&first_name) || !is_plain_dir(&first) {
            unknown = true;
            continue;
        }
        for second in fs::read_dir(&first)? {
            let second = second?;
            let (second_name, second) = (second.file_name().to_string_lossy().into_owned(), second.path());
            if !shard(&second_name) || !is_plain_dir(&second) {
                unknown = true;
                continue;
            }
            for file in fs::read_dir(&second)? {
                let file = file?;
                let (name, path) = (file.file_name().to_string_lossy().into_owned(), file.path());
                let chorus_blob = crate::blobs::valid_hash(&name)
                    && crate::blobs::blob_shards(&name) == (first_name.as_str(), second_name.as_str())
                    && is_plain_file(&path);
                if !chorus_blob {
                    unknown = true;
                } else if !named.contains(&name) {
                    fs::remove_file(&path)?;
                    removed += 1;
                }
            }
            // removes only an empty directory
            let _ = fs::remove_dir(&second);
        }
        let _ = fs::remove_dir(&first);
    }
    if unknown {
        tracing::warn!(pool = %pool.display(), "the old shared attachment pool holds files that are not Chorus attachments; they were left in place, and so is the pool");
    } else if fs::remove_dir(&pool).is_ok() {
        tracing::info!(pool = %pool.display(), "the old shared attachment pool is empty and was removed");
    }
    Ok(removed)
}

// ─── the nightly run ─────────────────────────────────────────────────────────────────────────

/// One nightly step: take today's backup when it is due, then rotate. A failure is logged with its
/// cause and recorded for `/admin/health` as one fixed, path-free message.
pub async fn run_local_nightly_step(cfg: &Config) -> Option<PathBuf> {
    nightly_step(cfg, &mut None).await
}

/// [`run_local_nightly_step`], remembering in `done` the local date whose backup exists (taken now
/// or found), so the rest of that day's checks read no manifests. Only a restart forgets it.
async fn nightly_step(cfg: &Config, done: &mut Option<String>) -> Option<PathBuf> {
    let task_cfg = cfg.clone();
    let known = done.clone();
    let result = tokio::task::spawn_blocking(move || {
        let (stamp, time) = local_stamp()?;
        let day = stamp[..8].to_string();
        if time < task_cfg.backup.time || known.as_deref() == Some(day.as_str()) {
            return Ok::<_, anyhow::Error>((None, None));
        }
        if has_snapshot_for(&task_cfg, &day)? {
            return Ok((Some(day), None));
        }
        let snapshot = create(&task_cfg, None)?;
        if let Err(error) = rotate(&task_cfg) {
            tracing::warn!(error = %format!("{error:#}"), "nightly backup rotation failed after the backup was published");
        }
        // a snapshot on the current schema exists: the pre-migration copies are a rollback aid for
        // the newest upgrades only (M4)
        match rotate_pre_migration(&task_cfg) {
            Ok(0) => {}
            Ok(old) => tracing::info!(removed = old, "rotated old pre-migration copies"),
            Err(error) => tracing::warn!(error = %format!("{error:#}"), "old pre-migration copies were not rotated"),
        }
        Ok((Some(day), Some(snapshot)))
    })
    .await
    .unwrap_or_else(|e| Err(e.into()));
    match result {
        Ok((day, snapshot)) => {
            if day.is_some() {
                *done = day;
            }
            if let Some(snapshot) = &snapshot {
                tracing::info!(backup = %snapshot.display(), "nightly backup complete");
            }
            snapshot
        }
        Err(error) => {
            tracing::error!(dir = %cfg.backup_dir().display(), error = %format!("{error:#}"), "nightly backup failed");
            if let Ok(conn) = db::open(&cfg.db_path()) {
                let detail =
                    serde_json::json!({"source": "backup", "at": now_ms(), "message": "local nightly backup failed"});
                let _ = db::set_meta(&conn, "last_error", &detail.to_string());
            }
            None
        }
    }
}

/// Check once a minute; a missed backup time is caught up when `serve` starts later that day.
pub fn start_nightly(cfg: Config) -> anyhow::Result<()> {
    ensure!(valid_time(&cfg.backup.time), "backup.time must be HH:MM");
    tokio::spawn(async move {
        let mut done = None;
        loop {
            nightly_step(&cfg, &mut done).await;
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
    Ok(())
}

// ─── pre-migration copies (OPS §5) ───────────────────────────────────────────────────────────

/// Pre-migration copies kept per installation once a snapshot on the current schema exists.
pub const KEEP_PRE_MIGRATION: usize = 2;

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct PreMigrationState {
    copy_name: String,
    instance_id: Option<String>,
    db_len: u64,
    db_mtime_secs: i64,
    db_mtime_nanos: u32,
    wal_len: u64,
    wal_mtime_secs: i64,
    wal_mtime_nanos: u32,
    schema_version: usize,
    projection_version: u32,
    op_count: i64,
    max_op_rowid: i64,
}

impl PreMigrationState {
    fn matches_live(&self, live: &Self) -> bool {
        self.instance_id == live.instance_id
            && self.db_len == live.db_len
            && self.db_mtime_secs == live.db_mtime_secs
            && self.db_mtime_nanos == live.db_mtime_nanos
            && self.wal_len == live.wal_len
            && self.wal_mtime_secs == live.wal_mtime_secs
            && self.wal_mtime_nanos == live.wal_mtime_nanos
            && self.schema_version == live.schema_version
            && self.projection_version == live.projection_version
            && self.op_count == live.op_count
            && self.max_op_rowid == live.max_op_rowid
    }
}

fn file_mtime_parts(meta: &fs::Metadata) -> (i64, u32) {
    let Ok(modified) = meta.modified() else { return (0, 0) };
    match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
        Err(e) => {
            let d = e.duration();
            (-(d.as_secs() as i64), d.subsec_nanos())
        }
    }
}

fn live_pre_migration_state(cfg: &Config, source: &Connection, copy_name: &str) -> anyhow::Result<PreMigrationState> {
    let db_path = cfg.db_path();
    let db_meta = fs::metadata(&db_path).with_context(|| format!("stat {}", db_path.display()))?;
    let (db_mtime_secs, db_mtime_nanos) = file_mtime_parts(&db_meta);
    let wal_path = db_path.with_extension("db-wal");
    let (wal_len, wal_mtime_secs, wal_mtime_nanos) = match fs::metadata(&wal_path) {
        Ok(meta) if meta.len() > 0 => {
            let (s, n) = file_mtime_parts(&meta);
            (meta.len(), s, n)
        }
        _ => (0, 0, 0),
    };
    let (op_count, max_op_rowid): (i64, i64) =
        source.query_row("SELECT count(*), coalesce(max(rowid), 0) FROM op", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(PreMigrationState {
        copy_name: copy_name.to_string(),
        instance_id: db::meta(source, "instance_id")?,
        db_len: db_meta.len(),
        db_mtime_secs,
        db_mtime_nanos,
        wal_len,
        wal_mtime_secs,
        wal_mtime_nanos,
        schema_version: db::schema_version(source)?,
        projection_version: crate::project::projection_version(source)?,
        op_count,
        max_op_rowid,
    })
}

fn reusable_pre_migration_copy(dir: &BackupDir, live: &PreMigrationState) -> Option<PathBuf> {
    let bytes = fs::read(dir.root.join(PRE_MIGRATION_META)).ok()?;
    let recorded: PreMigrationState = serde_json::from_slice(&bytes).ok()?;
    if !is_pre_migration_name(&recorded.copy_name) || !recorded.matches_live(live) {
        return None;
    }
    let candidate = dir.root.join(&recorded.copy_name);
    if !is_plain_file(&candidate) || !is_sqlite_file(&candidate) {
        return None;
    }
    let copy_db = open_immutable_readonly(&candidate).ok()?;
    let copy_schema = db::schema_version(&copy_db).ok()?;
    let copy_ops: i64 = copy_db.query_row("SELECT count(*) FROM op", [], |r| r.get(0)).ok()?;
    (copy_schema == live.schema_version && copy_ops == live.op_count).then_some(candidate)
}

fn write_pre_migration_state(dir: &BackupDir, state: &PreMigrationState) -> anyhow::Result<()> {
    let stage = dir.root.join(format!("{STAGING}{PRE_MIGRATION_META}.{:08x}", rand::random::<u32>()));
    let target = dir.root.join(PRE_MIGRATION_META);
    let result = (|| -> anyhow::Result<()> {
        let mut file = private_fs::create_private_file(&stage)?;
        file.write_all(&serde_json::to_vec(state)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&stage, &target)?;
        private_fs::sync_dir(&dir.root)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&stage);
    }
    result
}

/// Copy the database into `pre-migrate-<ms>.db` before migrating or rebuilding it, or reuse the
/// newest copy when the live database file is unchanged since it was taken. The caller migrates or
/// rebuilds only when this succeeds (refuse to migrate if the backup fails, OPS §5).
pub(crate) fn capture_pre_migration(cfg: &Config, source: &Connection) -> anyhow::Result<PathBuf> {
    let root = cfg.backup_dir();
    let result = (|| -> anyhow::Result<(PathBuf, bool)> {
        let dir = BackupDir::open(&root)?;
        let live = live_pre_migration_state(cfg, source, "")?;
        if let Some(reused) = reusable_pre_migration_copy(&dir, &live) {
            return Ok((reused, true));
        }
        let start = u64::try_from(now_ms()).unwrap_or(0);
        let (stage, published) = (start..start + 128)
            .map(|ms| {
                (
                    dir.root.join(format!("{STAGING}{PRE_MIGRATION}{ms}.db")),
                    dir.root.join(format!("{PRE_MIGRATION}{ms}.db")),
                )
            })
            .find(|(stage, published)| fs::symlink_metadata(stage).is_err() && fs::symlink_metadata(published).is_err())
            .context("no free pre-migration copy name")?;
        let copied = (|| -> anyhow::Result<()> {
            db::backup_to(source, &stage).context("copying the database (VACUUM INTO)")?;
            fs::OpenOptions::new().read(true).write(true).open(&stage)?.sync_all()?;
            fs::rename(&stage, &published)?;
            private_fs::sync_dir(&dir.root)?;
            Ok(())
        })();
        if copied.is_err() {
            let _ = fs::remove_file(&stage);
        }
        copied?;
        let copy_name = published.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut recorded = live;
        recorded.copy_name = copy_name;
        if let Err(error) = write_pre_migration_state(&dir, &recorded) {
            tracing::warn!(error = %format!("{error:#}"), "could not record pre-migration state");
        }
        Ok((published, false))
    })()
    .with_context(|| {
        format!(
            "the database could not be backed up into {} before migrating or rebuilding, so it was not changed",
            root.display()
        )
    })?;
    let (path, reused) = result;
    if reused {
        tracing::info!(copy = %path.display(), "reusing existing pre-migration copy (database unchanged)");
    } else {
        tracing::info!(copy = %path.display(), "backed up the database before migrating or rebuilding");
    }
    Ok(path)
}

/// Delete all but the newest [`KEEP_PRE_MIGRATION`] pre-migration copies of the live installation.
/// Copies of another installation, and ones whose installation cannot be read, stay.
pub fn rotate_pre_migration(cfg: &Config) -> anyhow::Result<usize> {
    let root = cfg.backup_dir();
    if !is_chorus_backup_dir(&root) {
        return Ok(0);
    }
    let live = Connection::open_with_flags(cfg.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let Some(live_instance) = instance(&live)? else { return Ok(0) };
    drop(live);
    let dir = BackupDir::open(&root)?;
    let mut ours = Vec::new();
    for entry in fs::read_dir(&dir.root)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(stamp) = pre_migration_stamp(&name) else { continue };
        let path = entry.path();
        if !is_plain_file(&path) {
            continue;
        }
        let held = open_immutable_readonly(&path).ok().and_then(|db| instance(&db).ok().flatten());
        if held.as_deref() == Some(live_instance.as_str()) {
            ours.push((stamp, path));
        }
    }
    ours.sort_unstable();
    let excess = ours.len().saturating_sub(KEEP_PRE_MIGRATION);
    for (_, path) in &ours[..excess] {
        fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
    }
    if excess > 0 {
        private_fs::sync_dir(&dir.root)?;
    }
    Ok(excess)
}

// ─── for the purge command and the start ─────────────────────────────────────────────────────

/// The copies that exist now and so predate a purge about to run: snapshots (with their staged and
/// parked forms), pre-migration copies, and restore checks a crashed run left. The CLI prints the
/// counts before it asks to go on (M4, Astra R6-11).
pub fn snapshots_before_purge(cfg: &Config) -> (Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>) {
    let mut nightly = Vec::new();
    let mut pre = Vec::new();
    let mut checks = Vec::new();
    for path in fs::read_dir(cfg.backup_dir()).into_iter().flatten().flatten().map(|e| e.path()) {
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        let staged = name.strip_prefix(STAGING).or_else(|| name.strip_prefix(DELETING)).unwrap_or(&name);
        if is_plain_dir(&path) && (is_snapshot_name(staged) || is_legacy_recovery_name(&name)) {
            nightly.push(path);
        } else if is_plain_file(&path) && is_pre_migration_name(staged) {
            pre.push(path);
        } else if is_plain_dir(&path) && private_fs::is_scratch_name(private_fs::RESTORE_SCRATCH, &name) {
            checks.push(path);
        }
    }
    for path in fs::read_dir(&cfg.server.data_dir).into_iter().flatten().flatten().map(|e| e.path()) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if is_plain_dir(&path) && private_fs::is_scratch_name(private_fs::RESTORE_SCRATCH, &name) {
            checks.push(path);
        }
    }
    nightly.sort();
    pre.sort();
    checks.sort();
    (nightly, pre, checks)
}

/// Forget what the integration-era D7 builds kept in `server_meta` (pool bindings, enrollment and
/// purge pool tickets; D-515, Neon §4 B). Never blocks the start: a failure is logged.
pub(crate) fn forget_obsolete_state(conn: &Connection) {
    let forgotten = conn.execute(
        "DELETE FROM server_meta WHERE key IN ('backup_pool_identity_tracking', 'backup_configured_purge_pool', \
             'purge_pool_owed', 'purge_pool_owed_cursor') \
           OR key GLOB 'backup_pool_initialized:*' OR key GLOB 'backup_pool_enrollment:*' \
           OR key GLOB 'backup_pool_entry:*' OR key GLOB 'purge_pool_owed:*' \
           OR (key = 'last_error' AND json_valid(value) AND json_extract(value, '$.source') = 'backup_rotation')",
        [],
    );
    match forgotten {
        Ok(0) => {}
        Ok(rows) => tracing::info!(rows, "forgot the old backup pool's bookkeeping (D-515)"),
        Err(error) => tracing::warn!(error = %error, "the old backup pool's bookkeeping could not be forgotten"),
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::params;

    use super::*;

    #[test]
    fn rebuild_rejects_new_journal_damage() {
        let tree = test_tree("journal");
        let source = tree.0.join("source.db");
        let copy = tree.0.join("copy.db");
        for path in [&source, &copy] {
            db::migrate(&mut db::open(path).unwrap()).unwrap();
        }
        crate::identity_release::seed_damaged_revision(&db::open(&copy).unwrap());
        assert!(compare_rebuild(&copy, &source).unwrap_err().to_string().contains("identity release"));
        crate::identity_release::seed_damaged_revision(&db::open(&source).unwrap());
        compare_rebuild(&copy, &source).unwrap();
    }

    fn test_tree(name: &str) -> private_fs::Tree {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = private_fs::Tree(target.join(format!("backup-{name}-{:016x}", rand::random::<u64>())));
        fs::create_dir_all(&root.0).unwrap();
        root
    }

    fn init_server(root: &Path) -> (Config, Connection) {
        let mut cfg = Config::default();
        cfg.server.data_dir = root.join("data");
        cfg.backup.dir = Some(root.join("backups"));
        fs::create_dir_all(&cfg.server.data_dir).unwrap();
        let lock = crate::server_lock::ServerLock::hold(&cfg).unwrap();
        let conn = crate::open_for_server(&cfg, &lock).unwrap();
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('alice','person','alice',0)", []).unwrap();
        (cfg, conn)
    }

    fn add_blob(cfg: &Config, conn: &Connection, body: &[u8]) -> String {
        let hash = format!("{:x}", Sha256::digest(body));
        let path = crate::blobs::sharded(&cfg.blob_dir(), &hash);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, body).unwrap();
        conn.execute(
            "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
             VALUES (?1,?2,'application/octet-stream',0,'alice',?2,1)",
            params![hash, body.len() as i64],
        )
        .unwrap();
        hash
    }

    fn add_op(conn: &Connection, seq: i64, id: &str) {
        conn.execute(
            "INSERT INTO op(seq,id,scope,kind,payload,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at)
             VALUES (?1,?2,'account:alice','noop','{}','0:0:0','alice','alice',0,0,0,0)",
            params![seq, id],
        )
        .unwrap();
    }

    fn copy_dir_recursive(src: &Path, dst: &Path) {
        fs::create_dir_all(dst).unwrap();
        for entry in fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let from = entry.path();
            let to = dst.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_dir_recursive(&from, &to);
            } else {
                fs::copy(&from, &to).unwrap();
            }
        }
    }

    /// SubQ Low (r3): once today's backup exists, the nightly loop's later checks that day read no
    /// manifests; a restart (a fresh `done`) looks again.
    #[tokio::test]
    async fn the_nightly_loop_remembers_that_today_is_done() {
        let root = test_tree("nightly-done");
        let (mut cfg, conn) = init_server(&root.0);
        drop(conn);
        cfg.backup.time = "00:00".into();
        let mut done = None;
        let first = nightly_step(&cfg, &mut done).await.expect("due: a backup is taken");
        let today = done.clone().expect("today is remembered");
        assert!(first.file_name().unwrap().to_string_lossy().starts_with(&format!("chorus-{today}")));
        fs::remove_dir_all(&first).unwrap();
        assert!(nightly_step(&cfg, &mut done).await.is_none(), "a remembered day takes no second backup");
        assert!(nightly_step(&cfg, &mut None).await.is_some(), "a restart looks again");
    }

    #[tokio::test]
    async fn projection_mismatch_error_tells_operator_to_run_rebuild_with_server_stopped() {
        let root = test_tree("nightly-mismatch");
        let (mut cfg, conn) = init_server(&root.0);
        conn.execute(
            "INSERT INTO pref(account_id,device_id,key,value,hlc) VALUES ('alice','','stray','true','1-0-0')",
            [],
        )
        .unwrap();
        drop(conn);

        let err = create(&cfg, None).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("projection mismatch after rebuild: pref"), "{msg}");
        assert!(msg.contains("run `chorus-server rebuild` with the server stopped"), "{msg}");

        cfg.backup.time = "00:00".into();
        let mut done = None;
        assert!(nightly_step(&cfg, &mut done).await.is_none());
        let check = db::open(&cfg.db_path()).unwrap();
        let last_err = db::meta(&check, "last_error").unwrap().unwrap();
        assert!(last_err.contains("local nightly backup failed"), "{last_err}");
    }

    /// Neon §2.1 & §3: empty and legacy folders are auto-adopted; foreign non-empty folders (and
    /// bare `blobs/` folders) are refused untouched with a plain error; legacy text markers
    /// upgrade cleanly preserving `.chorus-pool-id`; future marker formats are refused.
    #[test]
    fn open_adopts_empty_and_legacy_folders_and_refuses_foreign_ones() {
        let root = test_tree("adopt");

        // 1. Missing directory is created and marked with JSON format 1.
        let fresh = root.0.join("fresh");
        drop(BackupDir::open(&fresh).unwrap());
        let marker: Marker = serde_json::from_slice(&fs::read(fresh.join(MARKER)).unwrap()).unwrap();
        assert_eq!(marker.format, 1);
        assert!(valid_pool_id(&marker.pool_id));

        // 2. Existing empty directory is adopted.
        let empty = root.0.join("empty");
        fs::create_dir(&empty).unwrap();
        drop(BackupDir::open(&empty).unwrap());
        assert!(is_chorus_backup_dir(&empty));

        // 3. Foreign non-empty directory is refused without creating a marker or lock inside it.
        let foreign = root.0.join("foreign");
        fs::create_dir(&foreign).unwrap();
        fs::write(foreign.join("notes.txt"), b"personal notes").unwrap();
        let err = format!("{:#}", BackupDir::open(&foreign).err().expect("foreign dir must fail"));
        assert!(err.contains("notes.txt") && err.contains(&foreign.display().to_string()), "{err}");
        assert!(!foreign.join(MARKER).exists(), "refused dir must not be marked");
        assert!(!foreign.join(LOCK).exists(), "refused dir must not get a lock file");

        // 4. Bare `blobs/` alone is not enough evidence to adopt (legacy sweep would empty it).
        let bare_blobs = root.0.join("bare-blobs");
        fs::create_dir_all(bare_blobs.join(BLOB_POOL)).unwrap();
        assert!(BackupDir::open(&bare_blobs).is_err());
        assert!(!bare_blobs.join(MARKER).exists());

        // 5. Legacy plain-text marker + `.chorus-pool-id` upgrades to JSON preserving the pool_id.
        let legacy = root.0.join("legacy-marker");
        fs::create_dir(&legacy).unwrap();
        let expected_id = "0123456789abcdef0123456789abcdef";
        fs::write(legacy.join(MARKER), b"Chorus backups\n").unwrap();
        fs::write(legacy.join(".chorus-pool-id"), format!("v1:{expected_id}\n")).unwrap();
        drop(BackupDir::open(&legacy).unwrap());
        let upgraded: Marker = serde_json::from_slice(&fs::read(legacy.join(MARKER)).unwrap()).unwrap();
        assert_eq!(upgraded.format, 1);
        assert_eq!(upgraded.pool_id, expected_id);
        assert!(!legacy.join(".chorus-pool-id").exists(), "obsolete .chorus-pool-id is swept");

        // 6. Future marker format is refused with a plain message.
        let future = root.0.join("future-marker");
        fs::create_dir(&future).unwrap();
        fs::write(future.join(MARKER), format!(r#"{{"format":2,"pool_id":"{expected_id}"}}"#)).unwrap();
        let err = format!("{:#}", BackupDir::open(&future).err().expect("future format must fail"));
        assert!(err.contains("marker format 2"), "{err}");
    }

    /// D-517 / Neon §2.1: symlinks (and Windows junctions) and world-writable backup directories
    /// are refused with plain messages.
    #[test]
    fn open_refuses_symlink_and_world_writable_backup_dirs() {
        let root = test_tree("unsafe-dir");
        let target = root.0.join("real");
        fs::create_dir(&target).unwrap();
        let link = root.0.join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&target)
                .output()
                .unwrap();
            assert!(made.status.success(), "mklink /J failed");
        }
        let err = format!("{:#}", BackupDir::open(&link).err().expect("symlink/junction must be refused"));
        assert!(err.contains("not a plain directory"), "{err}");
        assert!(!target.join(MARKER).exists(), "symlink target must not be touched");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let open_dir = root.0.join("world-writable");
            fs::create_dir(&open_dir).unwrap();
            fs::set_permissions(&open_dir, fs::Permissions::from_mode(0o777)).unwrap();
            let err = format!("{:#}", BackupDir::open(&open_dir).err().expect("world-writable dir must fail"));
            assert!(err.contains("writable by every user") && err.contains("chmod 700"), "{err}");
        }
    }

    /// Neon §2.3 & §3: snapshots are self-contained, hard-link verified blobs from the newest
    /// verified snapshot, fall back to copying when hard links fail, self-heal bit-rotted backup
    /// blobs from live `data/blobs/`, and a single copied snapshot restores standalone.
    #[test]
    fn snapshots_hard_link_verified_blobs_fall_back_to_copy_and_self_heal() {
        let root = test_tree("hardlink");
        let (cfg, conn) = init_server(&root.0);
        let body = b"hard-linked attachment payload";
        let hash = add_blob(&cfg, &conn, body);
        drop(conn);

        let snap1 = create(&cfg, None).unwrap();
        let blob1 = crate::blobs::sharded(&snap1.join(BLOB_POOL), &hash);
        assert_eq!(fs::read(&blob1).unwrap(), body);
        assert!(is_verified(&snap1));

        let snap2 = create(&cfg, None).unwrap();
        let blob2 = crate::blobs::sharded(&snap2.join(BLOB_POOL), &hash);
        assert_eq!(fs::read(&blob2).unwrap(), body);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let m1 = fs::metadata(&blob1).unwrap();
            let m2 = fs::metadata(&blob2).unwrap();
            assert_eq!((m1.dev(), m1.ino()), (m2.dev(), m2.ino()), "snap2 must hard-link snap1's blob");
            assert_eq!(m2.nlink(), 2);
        }

        // Copying a single snapshot folder elsewhere is standalone-restorable with no parent blobs/.
        let standalone = root.0.join("copied-away").join(snap2.file_name().unwrap());
        copy_dir_recursive(&snap2, &standalone);
        let restored = root.0.join("restored-standalone");
        restore(&standalone, &restored).unwrap();
        assert_eq!(fs::read(crate::blobs::sharded(&restored.join(BLOB_POOL), &hash)).unwrap(), body);

        // When hard links fail (EXDEV/EMLINK/unsupported), copy fallback succeeds.
        FAIL_HARD_LINK.set(true);
        let snap3 = create(&cfg, None).unwrap();
        FAIL_HARD_LINK.set(false);
        let blob3 = crate::blobs::sharded(&snap3.join(BLOB_POOL), &hash);
        assert_eq!(fs::read(&blob3).unwrap(), body);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let m2 = fs::metadata(&blob2).unwrap();
            let m3 = fs::metadata(&blob3).unwrap();
            assert_ne!(m2.ino(), m3.ino(), "copy fallback must allocate a fresh inode");
        }

        // Corrupt snap3's blob in place: snap4 verifies hash before linking, rejects the corrupt
        // copy, and self-heals by copying clean bytes from live data/blobs/.
        fs::write(&blob3, b"bit-rotted bytes in snap3!!").unwrap();
        let snap4 = create(&cfg, None).unwrap();
        let blob4 = crate::blobs::sharded(&snap4.join(BLOB_POOL), &hash);
        assert_eq!(fs::read(&blob4).unwrap(), body);
        assert!(is_verified(&snap4));
    }

    /// Neon §2.4 & §3 (D-443): data defects clear `verified.json`; transient infra failures keep
    /// `verified.json`; manifest byte and blob count bounds reject oversized manifests.
    #[test]
    fn check_restorable_clears_verified_on_data_defect_and_keeps_on_infra_error() {
        let root = test_tree("verify-marker");
        let (cfg, conn) = init_server(&root.0);
        let body = b"checked attachment";
        let hash = add_blob(&cfg, &conn, body);
        drop(conn);

        let snap = create(&cfg, None).unwrap();
        assert!(is_verified(&snap));

        // Data defect: corrupt the blob in place -> check fails AND clears verified.json.
        let snap_blob = crate::blobs::sharded(&snap.join(BLOB_POOL), &hash);
        fs::write(&snap_blob, b"corrupted attachment").unwrap();
        assert!(check_restorable(&snap, &cfg.server.data_dir).is_err());
        assert!(!is_verified(&snap), "data defect must clear verified.json");

        // Repair bytes -> check passes and restores verified.json.
        fs::write(&snap_blob, body).unwrap();
        check_restorable(&snap, &cfg.server.data_dir).unwrap();
        assert!(is_verified(&snap));

        // Infra error: pass a regular file as `work` so Scratch::create fails -> verified.json stays.
        let not_a_dir = root.0.join("not-a-dir");
        fs::write(&not_a_dir, b"file").unwrap();
        assert!(check_restorable(&snap, &not_a_dir).is_err());
        assert!(is_verified(&snap), "infra error must preserve verified.json");

        // Manifest bounds: shrinking byte or blob limits via TEST_LIMITS rejects the snapshot.
        let backups = cfg.backup_dir();
        TEST_LIMITS.lock().unwrap().push((backups.clone(), (32, MAX_INNER_MANIFEST_BLOBS)));
        let oversize = check_restorable(&snap, &cfg.server.data_dir).unwrap_err();
        TEST_LIMITS.lock().unwrap().retain(|(p, _)| p != &backups);
        assert!(format!("{oversize:#}").contains("byte limit"), "{oversize:#}");

        TEST_LIMITS.lock().unwrap().push((backups.clone(), (MAX_INNER_MANIFEST_BYTES, 0)));
        let too_many = check_restorable(&snap, &cfg.server.data_dir).unwrap_err();
        TEST_LIMITS.lock().unwrap().retain(|(p, _)| p != &backups);
        assert!(format!("{too_many:#}").contains("too many blobs"), "{too_many:#}");
    }

    /// Neon §2.4 & §3 (D-484): rotation never deletes the last good backup (even with keep_daily=0
    /// or a corrupted newer keeper), keeps same-second ties, enforces blob superset on equal
    /// counters, and deleting the last pre-purge snapshot frees its hard-linked blob bytes.
    #[test]
    fn rotation_keeps_last_good_backup_handles_same_second_tie_and_purged_blob_expiry() {
        let root = test_tree("rotate-rules");
        let (mut cfg, mut conn) = init_server(&root.0);
        cfg.backup.keep_daily = 0; // must clamp to max(1)
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;

        let purged_body = b"zqxm-purged-attachment";
        let purged_hash = add_blob(&cfg, &conn, purged_body);
        const SPACE: &str = "0192f8c2-0000-7000-8000-0000000000e1";
        const CHAN: &str = "0192f8c2-0000-7000-8000-0000000000e2";
        const ATT: &str = "0192f8c2-0000-7000-8000-0000000004e1";
        const MSG: &str = "0192f8c2-0000-7000-8000-0000000003e1";
        let scope = format!("space:{SPACE}");
        crate::access::scope::grant(&conn, "alice", &scope).unwrap();
        crate::ingest::server_op(
            &conn,
            "alice",
            "space.create",
            &scope,
            Some(SPACE),
            serde_json::json!({"kind": "internal", "name": "Home"}),
            1000,
        )
        .unwrap();
        crate::ingest::server_op(
            &conn,
            "alice",
            "channel.create",
            &scope,
            Some(CHAN),
            serde_json::json!({"space_id": SPACE, "kind": "text", "name": "general"}),
            1001,
        )
        .unwrap();
        crate::ingest::server_op(
            &conn,
            "alice",
            "attachment.create",
            &scope,
            Some(ATT),
            serde_json::json!({"blob_hash": purged_hash, "filename": "p.bin", "mime": "application/octet-stream", "size": purged_body.len()}),
            1002,
        )
        .unwrap();
        crate::ingest::server_op(
            &conn,
            "alice",
            "message.send",
            &scope,
            Some(MSG),
            serde_json::json!({"channel_id": CHAN, "authors": [], "text": "purged", "entities": [], "attachments": [ATT]}),
            1003,
        )
        .unwrap();

        // Snapshot 1 (day 1, has purged_hash).
        let s1_raw = create(&cfg, None).unwrap();
        let s1 = cfg.backup_dir().join("chorus-20260101-040000-00000001");
        fs::rename(&s1_raw, &s1).unwrap();

        // Snapshot 2 (day 2, strictly newer op, still has purged_hash).
        add_op(&conn, 10, "op-10");
        let s2_raw = create(&cfg, None).unwrap();
        let s2 = cfg.backup_dir().join("chorus-20260102-040000-00000002");
        fs::rename(&s2_raw, &s2).unwrap();

        // Corrupt s2's blob in place (detaching the hard link first so we don't mutate s1's inode):
        // rotation must re-verify s2, invalidate its verified.json, and KEEP s1 instead of losing
        // the last good backup!
        let s2_blob = crate::blobs::sharded(&s2.join(BLOB_POOL), &purged_hash);
        fs::rename(&s2_blob, root.0.join("s2-detached-blob")).unwrap();
        fs::write(&s2_blob, b"corrupted blob bytes!!").unwrap();
        rotate(&cfg).unwrap();
        assert!(!is_verified(&s2), "corrupted keeper loses verified.json");
        assert!(s1.is_dir() && is_verified(&s1), "last good backup s1 must stay");
        fs::remove_dir_all(&s2).unwrap();

        // Same-second tie: two copies with the same stamp and equal counters both stay.
        let tie_a = cfg.backup_dir().join("chorus-20260103-040000-0000000a");
        let tie_b = cfg.backup_dir().join("chorus-20260103-040000-0000000b");
        let fresh = create(&cfg, None).unwrap();
        fs::rename(&fresh, &tie_a).unwrap();
        copy_dir_recursive(&tie_a, &tie_b);
        rotate(&cfg).unwrap();
        // s1 (earlier op) is superseded by tie_b (op-10), while tie_a and tie_b tie in the same second and both stay.
        assert!(!s1.exists(), "older snapshot was superseded by verified op-10 keeper");
        assert!(tie_a.is_dir() && tie_b.is_dir(), "same-second equal-counter copies both stay");

        // Now run a real message purge, take a post-purge snapshot s4 on day 4, and rotate: both
        // tie_a and tie_b rotate out, freeing every copy of purged_hash from the backup directory!
        crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Message(MSG.into()), "rotate-test").unwrap();
        drop(conn);
        let s4_raw = create(&cfg, None).unwrap();
        let s4 = cfg.backup_dir().join("chorus-20260104-040000-00000004");
        fs::rename(&s4_raw, &s4).unwrap();
        rotate(&cfg).unwrap();
        assert!(!tie_a.exists() && !tie_b.exists(), "pre-purge snapshots rotated out");
        assert!(s4.is_dir() && is_verified(&s4), "post-purge snapshot kept");
        assert!(
            !crate::blobs::sharded(&s4.join(BLOB_POOL), &purged_hash).exists(),
            "post-purge snapshot does not carry purged blob"
        );
    }

    /// Neon §2.4 & §2.5: restoring starts a new history branch, appends to `.chorus-restores`, and
    /// rotation on the restored server keeps pre-restore branch snapshots while reporting their
    /// count via `kept_from_before_a_restore`.
    #[test]
    fn restore_starts_new_branch_records_audit_and_rotation_keeps_pre_restore_copies() {
        let root = test_tree("branches");
        let (mut cfg, conn) = init_server(&root.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        add_op(&conn, 1, "op-1");
        drop(conn);

        let before = create(&cfg, None).unwrap();
        let before_named = cfg.backup_dir().join("chorus-20260101-040000-00000001");
        fs::rename(&before, &before_named).unwrap();

        let restored_data = root.0.join("restored-data");
        restore(&before_named, &restored_data).unwrap();
        let audit = fs::read_to_string(cfg.backup_dir().join(RESTORES)).unwrap();
        assert_eq!(audit.lines().count(), 1, "one JSONL line appended to .chorus-restores: {audit}");

        // Point the server at the restored data dir with the same backup dir.
        let mut restored_cfg = cfg.clone();
        restored_cfg.server.data_dir = restored_data;
        assert_eq!(kept_from_before_a_restore(&restored_cfg), 1);

        let after = create(&restored_cfg, None).unwrap();
        let after_named = restored_cfg.backup_dir().join("chorus-20260102-040000-00000002");
        fs::rename(&after, &after_named).unwrap();
        rotate(&restored_cfg).unwrap();

        assert!(before_named.is_dir(), "pre-restore branch copy must stay untouched");
        assert!(after_named.is_dir(), "live branch copy must stay");
        assert_eq!(kept_from_before_a_restore(&restored_cfg), 1);
    }

    /// Neon §3 & OPS §5: if pre-migration capture fails, migration is refused and schema stays at
    /// the old version; `rotate_pre_migration` keeps newest 2 per `instance_id` and leaves foreign
    /// installations' copies untouched.
    #[test]
    fn pre_migration_capture_refuses_migration_on_failure_and_rotates_to_keep_two() {
        let root = test_tree("pre-migrate-rules");
        let mut cfg = Config::default();
        cfg.server.data_dir = root.0.join("data");
        cfg.backup.dir = Some(root.0.join("backups"));
        fs::create_dir_all(&cfg.server.data_dir).unwrap();
        // Build a DB one migration behind.
        let old_ver = db::MIGRATIONS.len() - 1;
        {
            let conn = db::open(&cfg.db_path()).unwrap();
            for (name, sql) in &db::MIGRATIONS[..old_ver] {
                db::apply_bare(&conn, name, sql).unwrap();
            }
            db::set_meta(&conn, "schema_version", &old_ver.to_string()).unwrap();
            db::set_meta(&conn, "instance_id", "inst-ours").unwrap();
        }
        // Foreign non-empty backup dir -> capture_pre_migration fails -> open_and_migrate refuses!
        fs::create_dir_all(cfg.backup_dir()).unwrap();
        fs::write(cfg.backup_dir().join("foreign.txt"), b"do not touch").unwrap();
        let lock = crate::server_lock::ServerLock::hold(&cfg).unwrap();
        assert!(crate::open_for_server(&cfg, &lock).is_err(), "migration must refuse when pre-migration backup fails");
        drop(lock);
        let check = db::open(&cfg.db_path()).unwrap();
        assert_eq!(db::schema_version(&check).unwrap(), old_ver, "database was not migrated");
        drop(check);

        // Now switch to an empty backup dir: migration succeeds and writes a pre-migrate copy.
        fs::remove_file(cfg.backup_dir().join("foreign.txt")).unwrap();
        let lock = crate::server_lock::ServerLock::hold(&cfg).unwrap();
        let conn = crate::open_for_server(&cfg, &lock).unwrap();
        assert_eq!(db::schema_version(&conn).unwrap(), db::MIGRATIONS.len());

        // Add 3 more copies for inst-ours and 1 copy for another installation.
        let backups = cfg.backup_dir();
        for ms in [1_700_000_000_001u64, 1_700_000_000_002, 1_700_000_000_003] {
            db::backup_to(&conn, &backups.join(format!("{PRE_MIGRATION}{ms}.db"))).unwrap();
        }
        let foreign_copy = backups.join(format!("{PRE_MIGRATION}1600000000000.db"));
        db::backup_to(&conn, &foreign_copy).unwrap();
        {
            let fdb = db::open(&foreign_copy).unwrap();
            db::set_meta(&fdb, "instance_id", "inst-other").unwrap();
        }
        drop(conn);

        let removed = rotate_pre_migration(&cfg).unwrap();
        assert_eq!(removed, 2, "4 copies for inst-ours -> keep 2, remove 2");
        assert!(foreign_copy.is_file(), "other installation's pre-migrate copy must stay");
        let remaining: Vec<_> = fs::read_dir(&backups)
            .unwrap()
            .flatten()
            .filter(|e| is_pre_migration_name(&e.file_name().to_string_lossy()))
            .collect();
        assert_eq!(remaining.len(), KEEP_PRE_MIGRATION + 1);
    }

    /// Required crash-at-each-step test:
    /// 1. Crash during backup staging (`CRASH_BEFORE_PUBLISH`) leaves `.staging-chorus-*`, never
    ///    listed, swept immediately on next lock acquisition.
    /// 2. Crash leaving `.staging-pre-migrate-*.db` is swept immediately on next lock acquisition.
    /// 3. Crash leaving `.deleting-chorus-*` is never listed and swept immediately on next lock.
    /// 4. Crash leaving `purge_pending` (Neon H1) is finished by `backup::create` before capture so
    ///    the new snapshot never carries purged blobs.
    #[test]
    fn crash_recovery_sweeps_staging_deleting_and_finishes_pending_purge() {
        let root = test_tree("crashes");
        let (cfg, mut conn) = init_server(&root.0);
        let body = b"crash-test-attachment";
        let hash = add_blob(&cfg, &conn, body);

        // Step 1: simulate crash right before publishing rename.
        CRASH_BEFORE_PUBLISH.set(true);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| create(&cfg, None)));
        CRASH_BEFORE_PUBLISH.set(false);
        assert!(panicked.is_err(), "hook must trigger simulated crash");
        let has_staging = || {
            fs::read_dir(cfg.backup_dir())
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with(STAGING))
        };
        assert!(has_staging(), "simulated crash left .staging-chorus-* behind");
        assert!(snapshots(&cfg.backup_dir()).unwrap().is_empty(), "staged snapshot must never be listed");

        // Step 2 & 3: plant crashed pre-migration stage and crashed `.deleting-*` dir.
        let staged_pre = cfg.backup_dir().join(format!("{STAGING}{PRE_MIGRATION}1700000000000.db"));
        fs::write(&staged_pre, b"partial").unwrap();
        let deleting = cfg.backup_dir().join(format!("{DELETING}chorus-20260101-040000-00000001"));
        fs::create_dir(&deleting).unwrap();
        fs::write(deleting.join("chorus.db"), b"doomed").unwrap();

        // Next backup acquires `.chorus-backup.lock`, immediately sweeps all three, and publishes cleanly.
        let snap1 = create(&cfg, None).unwrap();
        assert!(snap1.is_dir() && is_verified(&snap1));
        assert!(!has_staging(), "crashed .staging-* entries must be swept immediately");
        assert!(!staged_pre.exists(), "crashed .staging-pre-migrate-* must be swept immediately");
        assert!(!deleting.exists(), "crashed .deleting-* must be swept immediately");

        // Step 4 (Neon H1): a purge crashes right after commit (step 1), leaving `purge_pending`
        // set and the live blob still on disk while `purge_generation` is already bumped.
        const SPACE: &str = "0192f8c2-0000-7000-8000-0000000000d1";
        const CHAN: &str = "0192f8c2-0000-7000-8000-0000000000c1";
        const ATT: &str = "0192f8c2-0000-7000-8000-000000000401";
        const MSG: &str = "0192f8c2-0000-7000-8000-000000000301";
        let scope = format!("space:{SPACE}");
        crate::access::scope::grant(&conn, "alice", &scope).unwrap();
        crate::ingest::server_op(
            &conn,
            "alice",
            "space.create",
            &scope,
            Some(SPACE),
            serde_json::json!({"kind": "internal", "name": "Home"}),
            1000,
        )
        .unwrap();
        crate::ingest::server_op(
            &conn,
            "alice",
            "channel.create",
            &scope,
            Some(CHAN),
            serde_json::json!({"space_id": SPACE, "kind": "text", "name": "general"}),
            1001,
        )
        .unwrap();
        crate::ingest::server_op(
            &conn,
            "alice",
            "attachment.create",
            &scope,
            Some(ATT),
            serde_json::json!({"blob_hash": hash, "filename": "x.bin", "mime": "application/octet-stream", "size": body.len()}),
            1002,
        )
        .unwrap();
        crate::ingest::server_op(
            &conn,
            "alice",
            "message.send",
            &scope,
            Some(MSG),
            serde_json::json!({"channel_id": CHAN, "authors": [], "text": "secret", "entities": [], "attachments": [ATT]}),
            1003,
        )
        .unwrap();
        crate::purge::crashes_after(1);
        assert!(crate::purge::run(&cfg, &mut conn, &crate::purge::Target::Message(MSG.into()), "crash").is_err());
        assert!(crate::purge::pending(&conn).unwrap(), "purge_pending is left set");
        assert!(
            crate::blobs::sharded(&cfg.blob_dir(), &hash).is_file(),
            "live blob still exists before finish_pending"
        );
        drop(conn);

        // `backup::create` runs `purge::finish_pending` before capture -> live blob deleted, new
        // snapshot has zero trace of the purged blob.
        let snap2 = create(&cfg, None).unwrap();
        assert!(!crate::blobs::sharded(&cfg.blob_dir(), &hash).exists(), "create finished pending purge");
        assert!(
            !crate::blobs::sharded(&snap2.join(BLOB_POOL), &hash).exists(),
            "post-purge snapshot must not capture purged blob"
        );
    }

    /// Neon §4 Starting Point B: integration-era protocol files are swept under lock, `.retiring-*`
    /// is left untouched for the operator, and legacy `blobs/` sweep protects blobs referenced by
    /// `.retiring-*` while removing unreferenced blobs.
    #[test]
    fn starting_point_b_sweeps_obsolete_d7_files_and_protects_legacy_recovery_blobs() {
        let root = test_tree("starting-point-b");
        let (cfg, _conn) = init_server(&root.0);
        let backups = cfg.backup_dir();
        fs::create_dir_all(&backups).unwrap();

        let expected_id = "fedcba9876543210fedcba9876543210";
        fs::write(backups.join(MARKER), b"Chorus backups\n").unwrap();
        fs::write(backups.join(".chorus-pool-id"), format!("v1:{expected_id}\n")).unwrap();
        for name in [
            ".chorus-pool",
            ".chorus-capture",
            ".chorus-reclaim-pending",
            ".chorus-pool-id-stage-abc",
            ".unfinished-writer-chorus-20260101-040000-00000001",
            ".unfinished-pre-migrate-1700000000000.db",
        ] {
            fs::write(backups.join(name), b"leftover").unwrap();
        }

        // Plant a parked `.retiring-*` snapshot naming h_keep in legacy `blobs/`, plus an orphan h_drop.
        let h_keep = format!("{:x}", Sha256::digest(b"retiring-kept-blob"));
        let h_drop = format!("{:x}", Sha256::digest(b"orphan-legacy-blob"));
        for (h, bytes) in [(&h_keep, b"retiring-kept-blob".as_slice()), (&h_drop, b"orphan-legacy-blob".as_slice())] {
            let p = crate::blobs::sharded(&backups.join(BLOB_POOL), h);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, bytes).unwrap();
        }
        let retiring = backups.join(".retiring-chorus-20260101-040000-00000001");
        fs::create_dir(&retiring).unwrap();
        let manifest = serde_json::json!({
            "format": 1,
            "created_at_ms": 1_767_225_600_000i64,
            "database_sha256": "0".repeat(64),
            "blobs": [{"hash": h_keep, "size": 18}],
        });
        fs::write(retiring.join(MANIFEST_NAME), serde_json::to_vec(&manifest).unwrap()).unwrap();

        // Take a backup and rotate: obsolete files go, retiring stays, h_keep stays, h_drop goes.
        create(&cfg, None).unwrap();
        rotate(&cfg).unwrap();

        let upgraded: Marker = serde_json::from_slice(&fs::read(backups.join(MARKER)).unwrap()).unwrap();
        assert_eq!(upgraded.pool_id, expected_id);
        for name in [
            ".chorus-pool",
            ".chorus-capture",
            ".chorus-reclaim-pending",
            ".chorus-pool-id",
            ".chorus-pool-id-stage-abc",
            ".unfinished-writer-chorus-20260101-040000-00000001",
            ".unfinished-pre-migrate-1700000000000.db",
        ] {
            assert!(!backups.join(name).exists(), "obsolete {name} must be swept");
        }
        assert!(retiring.is_dir(), "parked .retiring-* must stay for operator inspection");
        assert!(
            crate::blobs::sharded(&backups.join(BLOB_POOL), &h_keep).is_file(),
            "blob named by .retiring-* must stay in legacy pool"
        );
        assert!(
            !crate::blobs::sharded(&backups.join(BLOB_POOL), &h_drop).exists(),
            "unreferenced legacy pool blob must be removed"
        );
    }

    /// Neon §3 (Opus H1 / Neon B3): no `st_dev`/`st_ino` binding — copying or moving the backup
    /// folder to a brand-new path/inode continues working with zero errors.
    #[test]
    fn moved_or_copied_backup_dir_continues_working_without_errors() {
        let root = test_tree("moved-dir");
        let (mut cfg, conn) = init_server(&root.0);
        let hash = add_blob(&cfg, &conn, b"portable blob");
        drop(conn);

        let snap1 = create(&cfg, None).unwrap();
        let moved = root.0.join("backups-new-disk");
        copy_dir_recursive(&cfg.backup_dir(), &moved);
        cfg.backup.dir = Some(moved.clone());

        let restored1 = root.0.join("restored-from-moved-1");
        restore(&moved.join(snap1.file_name().unwrap()), &restored1).unwrap();
        assert_eq!(fs::read(crate::blobs::sharded(&restored1.join(BLOB_POOL), &hash)).unwrap(), b"portable blob");

        let snap2 = create(&cfg, None).unwrap();
        assert!(snap2.starts_with(&moved));
        rotate(&cfg).unwrap();

        let restored2 = root.0.join("restored-from-moved-2");
        restore(&snap2, &restored2).unwrap();
        assert_eq!(fs::read(crate::blobs::sharded(&restored2.join(BLOB_POOL), &hash)).unwrap(), b"portable blob");
    }

    /// Opus L2 / Neon §5: repeated backup, failure, rotate, and restore cycles must not leak file
    /// descriptors (verified directly via `/proc/self/fd` targets under this test's tree on Linux,
    /// which is immune to parallel test threads in the same binary).
    #[test]
    fn backup_rotate_and_restore_do_not_leak_file_descriptors() {
        let root = test_tree("fd-check");
        let (cfg, conn) = init_server(&root.0);
        add_blob(&cfg, &conn, b"fd-check-payload");
        drop(conn);

        let foreign = root.0.join("foreign");
        fs::create_dir(&foreign).unwrap();
        fs::write(foreign.join("other.txt"), b"x").unwrap();

        #[cfg(target_os = "linux")]
        let leaked_fds = || -> Vec<PathBuf> {
            let prefix = fs::canonicalize(&root.0).unwrap_or_else(|_| root.0.clone());
            fs::read_dir("/proc/self/fd")
                .unwrap()
                .flatten()
                .filter_map(|e| fs::read_link(e.path()).ok())
                .filter(|target| target.starts_with(&prefix))
                .collect()
        };

        for i in 0..3 {
            let _ = create(&cfg, Some(&foreign));
            let snap = create(&cfg, None).unwrap();
            rotate(&cfg).unwrap();
            restore(&snap, &root.0.join(format!("restored-fd-{i}"))).unwrap();
            #[cfg(target_os = "linux")]
            assert!(leaked_fds().is_empty(), "cycle {i} leaked file descriptors: {:?}", leaked_fds());
        }
    }

    /// Astra (D7 simplified): the old shared pool may be a kept legacy snapshot's only copy, so a
    /// truncated or missing manifest stops the sweep instead of shrinking what is kept; restoring
    /// the manifest makes the snapshot restorable again. Only `blobs/<aa>/<bb>/<sha256>` names are
    /// ever removed: anything else in the pool stays, and so does the pool.
    #[test]
    fn legacy_pool_sweep_fails_closed_on_an_unreadable_manifest_and_keeps_foreign_files() {
        let root = test_tree("legacy-sweep");
        let (cfg, conn) = init_server(&root.0);
        let body = b"attachment only the shared pool holds";
        let hash = add_blob(&cfg, &conn, body);
        drop(conn);
        let backups = cfg.backup_dir();

        // An older build's snapshot: its attachments only in the shared pool beside it.
        let legacy = create(&cfg, None).unwrap();
        let pool = backups.join(BLOB_POOL);
        fs::rename(legacy.join(BLOB_POOL), &pool).unwrap();
        clear_marker(&legacy).unwrap();
        let kept = crate::blobs::sharded(&pool, &hash);
        assert!(kept.is_file());
        let orphan = crate::blobs::sharded(&pool, &format!("{:x}", Sha256::digest(b"orphan")));
        fs::create_dir_all(orphan.parent().unwrap()).unwrap();
        fs::write(&orphan, b"orphan").unwrap();
        // Not Chorus's: a notes file in a shard, a hash in the wrong shard, a suffixed name, a top-level file.
        let misplaced_hash = format!("{:x}", Sha256::digest(b"misplaced"));
        assert!(!misplaced_hash.starts_with("0000"));
        let foreign = [
            kept.with_file_name("notes.txt"),
            pool.join("00").join("00").join(&misplaced_hash),
            kept.with_file_name(format!("{hash}.bak")),
            pool.join("README"),
        ];
        for file in &foreign {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, b"not a Chorus attachment").unwrap();
        }
        let all_there = |orphan_too: bool| {
            assert!(kept.is_file() && (!orphan_too || orphan.is_file()));
            for file in &foreign {
                assert!(file.is_file(), "{} must stay", file.display());
            }
        };

        // 1. A truncated, then a missing manifest: nothing in the pool is touched.
        let manifest = legacy.join(MANIFEST_NAME);
        let saved = fs::read(&manifest).unwrap();
        fs::write(&manifest, &saved[..saved.len() / 2]).unwrap();
        let dir = BackupDir::open(&backups).unwrap();
        assert_eq!(sweep_legacy_pool(&dir).unwrap(), 0);
        all_there(true);
        fs::remove_file(&manifest).unwrap();
        assert_eq!(sweep_legacy_pool(&dir).unwrap(), 0);
        all_there(true);
        drop(dir);
        fs::write(&manifest, &saved).unwrap();
        check_restorable(&legacy, &cfg.server.data_dir).unwrap();
        let restored = root.0.join("restored");
        restore(&legacy, &restored).unwrap();
        assert_eq!(fs::read(crate::blobs::sharded(&restored.join(BLOB_POOL), &hash)).unwrap(), body);

        // 2. A readable manifest: only the unnamed Chorus attachment goes.
        let dir = BackupDir::open(&backups).unwrap();
        assert_eq!(sweep_legacy_pool(&dir).unwrap(), 1);
        assert!(!orphan.exists());
        all_there(false);

        // The owner renamed the snapshot: a folder of another name that is itself a snapshot still
        // keeps its attachments, and still restores from the pool beside it.
        let renamed = backups.join("kept-by-hand");
        fs::rename(&legacy, &renamed).unwrap();
        assert_eq!(sweep_legacy_pool(&dir).unwrap(), 0);
        assert!(kept.is_file());
        let restored = root.0.join("restored-renamed");
        restore(&renamed, &restored).unwrap();
        assert_eq!(fs::read(crate::blobs::sharded(&restored.join(BLOB_POOL), &hash)).unwrap(), body);

        // Once no snapshot names it, the attachment goes too; the foreign files and the pool stay.
        fs::remove_dir_all(&renamed).unwrap();
        assert_eq!(sweep_legacy_pool(&dir).unwrap(), 1);
        assert!(!kept.exists());
        for file in &foreign {
            assert!(file.is_file(), "{} must stay", file.display());
        }
        assert!(pool.is_dir(), "a pool holding foreign files stays");
    }

    /// Hydrogen: a snapshot whose rebuilt projections differ from its own is defective, so the check
    /// removes its `verified.json` (health and the link sources stop trusting it).
    #[test]
    fn a_projection_mismatch_removes_verified_json() {
        let root = test_tree("projection-mismatch");
        let (cfg, conn) = init_server(&root.0);
        drop(conn);
        let snap = create(&cfg, None).unwrap();
        {
            let copy = db::open(&snap.join(DATABASE_NAME)).unwrap();
            copy.execute(
                "INSERT INTO pref(account_id,device_id,key,value,hlc) VALUES ('alice','','stray','true','1-0-0')",
                [],
            )
            .unwrap();
        }
        // a consistent manifest and a matching verified.json, as a build that checked less wrote them
        let path = snap.join(MANIFEST_NAME);
        let mut manifest: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        manifest["database_sha256"] = serde_json::Value::String(digest(&snap.join(DATABASE_NAME)).unwrap().0);
        fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let (_, checked) = read_manifest_status(&snap).map_err(ManifestError::into_anyhow).unwrap();
        write_marker(&snap, &checked).unwrap();
        assert!(is_verified(&snap));

        let error = check_restorable(&snap, &cfg.server.data_dir).unwrap_err();
        assert!(format!("{error:#}").contains("projection mismatch after rebuild"), "{error:#}");
        assert!(!snap.join(VERIFIED).exists(), "a projection mismatch must remove verified.json");
    }

    /// D7 M3: a snapshot taken before a `PROJECTION_VERSION` bump (or with no `projection_version`
    /// key) used older projection rules, so comparing it against this build's rules would fail and
    /// clear its `verified.json`. Staging rebuilds it under current rules instead of comparing, so
    /// both `check_restorable` and `restore` succeed and heal the restored database.
    #[test]
    fn pre_bump_snapshot_rebuilds_on_restore_and_keeps_verified_json() {
        let root = test_tree("pre-bump-restore");
        let (cfg, conn) = init_server(&root.0);
        let now = 1_790_000_000_000i64;
        let space = chorus_core::id::new_id(now as u64, [7; 10]);
        let scope = format!("space:{space}");
        crate::access::scope::grant(&conn, "alice", "account:alice").unwrap();
        crate::access::scope::grant(&conn, "alice", &scope).unwrap();
        crate::ingest::server_op(
            &conn,
            "alice",
            "space.create",
            &scope,
            Some(&space),
            serde_json::json!({"kind": "internal", "name": "Home"}),
            now,
        )
        .unwrap();
        drop(conn);

        let snap = create(&cfg, None).unwrap();
        {
            let copy = db::open(&snap.join(DATABASE_NAME)).unwrap();
            let raw_clocks: String =
                copy.query_row("SELECT clocks FROM space WHERE id = ?1", [&space], |r| r.get(0)).unwrap();
            let mut clocks: serde_json::Value = serde_json::from_str(&raw_clocks).unwrap();
            assert!(clocks.as_object_mut().unwrap().remove("created_by_account_id").is_some());
            copy.execute("UPDATE space SET clocks = ?1 WHERE id = ?2", [clocks.to_string(), space.clone()]).unwrap();
            copy.execute("DELETE FROM server_meta WHERE key = ?1", [crate::project::PROJECTION_VERSION_KEY]).unwrap();
        }
        let path = snap.join(MANIFEST_NAME);
        let mut manifest: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        manifest["database_sha256"] = serde_json::Value::String(digest(&snap.join(DATABASE_NAME)).unwrap().0);
        fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let (_, checked) = read_manifest_status(&snap).map_err(ManifestError::into_anyhow).unwrap();
        write_marker(&snap, &checked).unwrap();
        assert!(is_verified(&snap));

        check_restorable(&snap, &cfg.server.data_dir).expect("pre-bump snapshot must still verify");
        assert!(snap.join(VERIFIED).is_file(), "verified.json must stay intact for pre-bump snapshots");

        let restored = root.0.join("restored");
        restore(&snap, &restored).expect("pre-bump snapshot must restore");
        let restored_conn = db::open(&restored.join(DATABASE_NAME)).unwrap();
        assert_eq!(crate::project::projection_version(&restored_conn).unwrap(), crate::project::PROJECTION_VERSION);
        let rebuilt_clocks: String =
            restored_conn.query_row("SELECT clocks FROM space WHERE id = ?1", [&space], |r| r.get(0)).unwrap();
        let json: serde_json::Value = serde_json::from_str(&rebuilt_clocks).unwrap();
        assert!(json.get("created_by_account_id").is_some(), "restore healed clocks: {json}");
    }

    const KEYED: &str = "0190a1b2-c3d4-7e5f-8a9b-00000000000a"; // the key fixture's account

    /// The key fixture's setup root, stored for its account as the log keeps an op.
    fn store_setup_root(conn: &Connection) -> chorus_core::op::Op {
        conn.execute("INSERT INTO account (id, kind, created_at) VALUES (?1, 'system', 0)", [KEYED]).unwrap();
        let fixture: serde_json::Value = serde_json::from_str(include_str!("../../../fixtures/keys/alg.json")).unwrap();
        let mut o = chorus_core::op::Op {
            id: chorus_core::id::new_id(1_790_000_000_000, [9; 10]),
            kind: "key.root".into(),
            v: 1,
            scope: format!("account:{KEYED}"),
            entity_id: None,
            hlc: chorus_core::hlc::Hlc::new(1_790_000_000_000, 0, 1),
            device_at: 1_790_000_000_000,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: chorus_core::time::TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload: fixture["bases"]["key.root"].clone(),
            seq: None,
            account_id: Some(KEYED.into()),
            device_id: Some("dev_alpha".into()),
            occurred_at: Some(1_790_000_000_000),
            received_at: Some(1_790_000_000_000),
        };
        o.seq = Some(crate::oplog::insert(conn, &o, false, false).unwrap());
        o
    }

    fn sealed_state(conn: &Connection) -> (i64, Option<i64>, String) {
        conn.query_row(
            "SELECT (SELECT count(*) FROM key_root), sealed_at, needs FROM account WHERE id = ?1",
            [KEYED],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    }

    /// Point a snapshot's manifest and `verified.json` at the database file it now holds.
    fn reseal_manifest(snap: &Path) {
        let path = snap.join(MANIFEST_NAME);
        let mut manifest: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        manifest["database_sha256"] = serde_json::Value::String(digest(&snap.join(DATABASE_NAME)).unwrap().0);
        fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let (_, checked) = read_manifest_status(snap).map_err(ManifestError::into_anyhow).unwrap();
        write_marker(snap, &checked).unwrap();
    }

    /// E2a r2 (Astra 5): a `key.*` op an older build stored unchecked has no authority, however well
    /// shaped. A snapshot of such a database (an older build's, before `0040_key_root`) restores
    /// through this build's migration, and the restored account is plain.
    #[test]
    fn a_snapshot_from_before_key_checks_restores_with_its_key_ops_powerless() {
        let root = test_tree("legacy-key");
        let (cfg, conn) = init_server(&root.0);
        drop(conn);
        let snap = create(&cfg, None).unwrap();
        // the schema before 0040 (ACCESS-1b's 0041 follows it; a test must not assume 0040 is last)
        let previous = db::MIGRATIONS
            .iter()
            .position(|(n, _)| *n == "0040_key_root")
            .expect("this test needs the schema before 0040");
        let older = root.0.join("older.db");
        {
            let conn = db::open(&older).unwrap();
            for (name, sql) in &db::MIGRATIONS[..previous] {
                db::apply_bare(&conn, name, sql).unwrap();
            }
            db::set_meta(&conn, "schema_version", &previous.to_string()).unwrap();
            store_setup_root(&conn);
            fs::remove_file(snap.join(DATABASE_NAME)).unwrap();
            db::backup_to(&conn, &snap.join(DATABASE_NAME)).unwrap();
        }
        reseal_manifest(&snap);
        let into = root.0.join("restored");
        restore(&snap, &into).unwrap();
        let mut conn = db::open(&into.join(DATABASE_NAME)).unwrap();
        assert_eq!(db::schema_version(&conn).unwrap(), db::MIGRATIONS.len(), "the copy was migrated");
        assert_eq!(sealed_state(&conn), (0, None, "[]".to_string()));
        crate::project::rebuild(&mut conn).unwrap();
        assert_eq!(sealed_state(&conn), (0, None, "[]".to_string()), "nor does a later rebuild seal it");
    }

    /// E2a r2 (Astra 6, 9): a snapshot whose roots say the account is sealed and whose gate column says
    /// it is not would restore with the version gate open; the check compares the derived columns too.
    /// An intact one restores sealed, and no Link of it is offered again (it may have been used or
    /// rotated away since), while a redeemed one stays redeemed.
    #[test]
    fn a_restore_verifies_the_account_gate_and_offers_no_snapshot_link_again() {
        let root = test_tree("sealed");
        let (cfg, conn) = init_server(&root.0);
        let key_root = store_setup_root(&conn);
        crate::project::after_insert(&conn, &key_root).unwrap();
        assert_eq!(sealed_state(&conn).2, "[\"seal1\"]");
        for (hash, state) in [("l1", "pending"), ("l2", "redeemed")] {
            conn.execute(
                "INSERT INTO device_link (code_hash, account_id, link, link_kid, state, created_at) VALUES (?1, ?2, 'x', 'k', ?3, 0)",
                params![hash, KEYED, state],
            )
            .unwrap();
        }
        for broken in ["needs = '[]'", "sealed_at = NULL"] {
            conn.execute(&format!("UPDATE account SET {broken} WHERE id = ?1"), [KEYED]).unwrap();
            let error = format!("{:#}", create(&cfg, None).unwrap_err());
            assert!(error.contains("projection mismatch after rebuild: account"), "{broken}: {error}");
            crate::accounts::mark_sealed(&conn, KEYED, &key_root).unwrap();
        }
        let before = sealed_state(&conn);
        drop(conn);
        let snap = create(&cfg, None).unwrap();
        let into = root.0.join("restored");
        restore(&snap, &into).unwrap();
        let conn = db::open(&into.join(DATABASE_NAME)).unwrap();
        assert_eq!(sealed_state(&conn), before, "restored sealed, its gate closed");
        let states: Vec<String> = conn
            .prepare("SELECT state FROM device_link ORDER BY code_hash")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(states, ["expired", "redeemed"]);
    }
}
