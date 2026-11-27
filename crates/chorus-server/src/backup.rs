//! Online SQLite snapshots, immutable blob copies, retention and non-overwriting restore.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, ensure};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::data_locations::{self, InBackup};
use crate::{config::Config, db, now_ms};

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct BlobEntry {
    pub(crate) hash: String,
    pub(crate) size: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Manifest<B = Vec<BlobEntry>> {
    pub(crate) format: u32,
    pub(crate) created_at_ms: i64,
    pub(crate) database_sha256: String,
    pub(crate) blobs: B,
}

fn digest(path: &Path) -> anyhow::Result<(String, u64)> {
    let mut file = File::open(path).context("opening backup file")?;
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

fn blob_path(root: &Path, hash: &str) -> anyhow::Result<PathBuf> {
    ensure!(crate::blobs::valid_hash(hash), "invalid blob hash in manifest");
    Ok(crate::blobs::sharded(root, hash))
}

// ─── what a snapshot contains, in one place ─────────────────────────────────
//
// D-443 (a): the local writer and restore, the offsite packer and reader, the download's blob count
// and the health size total must not each hard-code the layout. Everything below is that one answer:
// members are enumerated from the data-location registry (`data_locations::FILES`), and the count
// that is not a blob is derived from it too.

/// The archive directory a snapshot's own two files live under.
pub(crate) const ARCHIVE_ROOT: &str = "snapshot";
/// The blob pool: a sibling of the snapshot directory, and the archive directory blobs go under.
pub(crate) const BLOB_POOL: &str = "blobs";
const MANIFEST_NAME: &str = "manifest.json";
const DATABASE_NAME: &str = "chorus.db";

/// The members that are not blobs: the manifest, plus one file per `InBackup::Database` location
/// (the registry's answer, never a hard-coded count).
pub(crate) fn fixed_members() -> usize {
    1 + data_locations::FILES.iter().filter(|loc| matches!(loc.backup, InBackup::Database)).count()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MemberKind {
    Manifest,
    Database,
    Blob,
}

/// One file of a snapshot: where it is on disk, the name it takes in an archive, and what it must
/// contain.
pub(crate) struct Member {
    pub(crate) kind: MemberKind,
    /// The name inside a packed archive: `snapshot/manifest.json`, `snapshot/chorus.db` or
    /// `blobs/<aa>/<bb>/<hash>`.
    pub(crate) name: String,
    pub(crate) path: PathBuf,
    pub(crate) size: u64,
    pub(crate) sha256: String,
}

/// A finished snapshot directory, opened with the restore's manifest bounds, and the pool beside it.
pub(crate) struct Snapshot {
    directory: PathBuf,
    pool: PathBuf,
    manifest: Manifest,
    /// The exact byte length and SHA-256 of the `manifest.json` this snapshot was opened from.
    manifest_bytes: u64,
    manifest_sha256: String,
}

impl Snapshot {
    pub(crate) fn open(directory: &Path) -> anyhow::Result<Snapshot> {
        ensure!(directory.is_dir(), "the snapshot is not a directory");
        let bounded = read_bounded_manifest(directory)?;
        if takes(InBackup::Database) {
            ensure!(directory.join(DATABASE_NAME).is_file(), "the snapshot has no chorus.db");
        }
        Ok(Snapshot {
            directory: directory.to_path_buf(),
            pool: directory.parent().unwrap_or_else(|| Path::new(".")).join(BLOB_POOL),
            manifest: bounded.manifest,
            manifest_bytes: bounded.bytes,
            manifest_sha256: bounded.sha256,
        })
    }

    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    pub(crate) fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub(crate) fn manifest_bytes(&self) -> u64 {
        self.manifest_bytes
    }

    pub(crate) fn database_path(&self) -> PathBuf {
        self.directory.join(DATABASE_NAME)
    }

    /// How many blobs the snapshot lists (what a restore publishes): the registry says whether a
    /// snapshot has a file pool at all (`InBackup::Blobs`), so a registry without one publishes none.
    pub(crate) fn blob_count(&self) -> usize {
        if takes(InBackup::Blobs) { self.manifest.blobs.len() } else { 0 }
    }

    /// The bytes a restore writes: what the registry says a snapshot takes - the database plus every
    /// blob the manifest lists. `None` cannot be reported as a size (it overflows a `u64`).
    pub(crate) fn content_bytes(&self) -> anyhow::Result<u64> {
        let mut total = Some(0u64);
        for loc in data_locations::FILES {
            match loc.backup {
                InBackup::Database => {
                    let size = fs::symlink_metadata(self.database_path())?.len();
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

    /// The manifest names exactly the blobs the database marks complete (L1): the restore's own
    /// inventory check, used before a set is packed so a broken manifest cannot become a backup.
    pub(crate) fn check_inventory(&mut self) -> anyhow::Result<()> {
        check_inventory(&self.database_path(), &mut self.manifest.blobs)
    }

    /// Every member, one at a time and in registry order (the manifest, then one member per
    /// `InBackup` entry in `data_locations::FILES`), each stat'd and shape-checked at its own step: a
    /// 100,000-blob set costs one member here, not a `Vec` of names and paths.
    pub(crate) fn members(&self) -> Members<'_> {
        self.members_of(data_locations::FILES)
    }

    /// [`Snapshot::members`] against another registry, which is how the H4 test proves the members
    /// come from `data_locations::FILES` and not from a layout of this module's own.
    pub(crate) fn members_of(&self, locations: &'static [data_locations::Location]) -> Members<'_> {
        Members { snapshot: self, manifest: true, locations: locations.iter(), blobs: None }
    }
}

/// Does the registry say a snapshot takes this kind of location (`InBackup`, D-443 (b))? A backup,
/// a restore and everything that describes a snapshot ask here instead of assuming a database or a
/// file pool exists.
fn takes(kind: InBackup) -> bool {
    data_locations::FILES.iter().any(|loc| {
        matches!((&loc.backup, &kind), (InBackup::Database, InBackup::Database) | (InBackup::Blobs, InBackup::Blobs))
    })
}

pub(crate) struct Members<'a> {
    snapshot: &'a Snapshot,
    /// The manifest member has not been yielded yet.
    manifest: bool,
    locations: std::slice::Iter<'static, data_locations::Location>,
    /// The blob members of the `InBackup::Blobs` location the walk is inside.
    blobs: Option<std::slice::Iter<'a, BlobEntry>>,
}

impl Iterator for Members<'_> {
    type Item = anyhow::Result<Member>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.manifest {
            self.manifest = false;
            return Some(manifest_member(self.snapshot));
        }
        loop {
            if let Some(blobs) = self.blobs.as_mut() {
                if let Some(blob) = blobs.next() {
                    return Some(blob_member(self.snapshot, blob));
                }
                self.blobs = None;
            }
            let location = self.locations.next()?;
            match location.backup {
                InBackup::Database => return Some(database_member(self.snapshot)),
                InBackup::Blobs => self.blobs = Some(self.snapshot.manifest.blobs.iter()),
                InBackup::No(_) => {}
            }
        }
    }
}

fn stat_member(path: &Path) -> anyhow::Result<u64> {
    Ok(std::fs::metadata(path).map_err(redacted("reading a snapshot file failed"))?.len())
}

fn manifest_member(snapshot: &Snapshot) -> anyhow::Result<Member> {
    let path = snapshot.directory.join(MANIFEST_NAME);
    let size = stat_member(&path)?;
    ensure!(size == snapshot.manifest_bytes, "the snapshot manifest changed after it was opened");
    Ok(Member {
        kind: MemberKind::Manifest,
        name: format!("{ARCHIVE_ROOT}/{MANIFEST_NAME}"),
        path,
        size,
        sha256: snapshot.manifest_sha256.clone(),
    })
}

fn database_member(snapshot: &Snapshot) -> anyhow::Result<Member> {
    let path = snapshot.database_path();
    let size = stat_member(&path)?;
    Ok(Member {
        kind: MemberKind::Database,
        name: format!("{ARCHIVE_ROOT}/{DATABASE_NAME}"),
        path,
        size,
        sha256: snapshot.manifest.database_sha256.clone(),
    })
}

fn blob_member(snapshot: &Snapshot, blob: &BlobEntry) -> anyhow::Result<Member> {
    let path = blob_path(&snapshot.pool, &blob.hash)?;
    let size = std::fs::metadata(&path).map_err(redacted("the snapshot's manifest lists a missing blob"))?.len();
    ensure!(size == blob.size, "a blob's size does not match the snapshot manifest");
    Ok(Member { kind: MemberKind::Blob, name: blob_member_name(&blob.hash)?, path, size, sha256: blob.hash.clone() })
}

/// The archive name of one blob: the sharded pool path, always with `/` separators.
fn blob_member_name(hash: &str) -> anyhow::Result<String> {
    ensure!(crate::blobs::valid_hash(hash), "invalid blob hash in the snapshot manifest");
    Ok(crate::blobs::sharded(Path::new(BLOB_POOL), hash).to_string_lossy().replace('\\', "/"))
}

/// Is `name` one of the two files the snapshot's own directory holds?
fn own_member(name: &str, file: &str) -> bool {
    name.strip_prefix(ARCHIVE_ROOT).and_then(|rest| rest.strip_prefix('/')) == Some(file)
}

pub(crate) fn is_manifest_member(name: &str) -> bool {
    own_member(name, MANIFEST_NAME)
}

/// Is `name` a blob member's name: `blobs/<aa>/<bb>/<hash>`, the sharding of its own hash? The only
/// member kind a reader cannot know before it reads the archive. Answered by the writer's own
/// naming: the leaf must be a valid hash and the whole name exactly what [`blob_member_name`] makes
/// of it, so packing and unpacking can never disagree about the layout (Astra R2-12).
pub(crate) fn is_blob_member(name: &str) -> bool {
    let leaf = name.rsplit('/').next().unwrap_or_default();
    crate::blobs::valid_hash(leaf) && blob_member_name(leaf).is_ok_and(|canonical| canonical == name)
}

/// Is `name` a name a snapshot archive contains? Checked as a whole string before any path is built,
/// so a member can never name a path outside the destination (Windows `..\x`, `C:\x`,
/// `\\server\share`, or a slash path with `..`). The database and the blob pool are members only
/// because the registry says a snapshot takes them (`InBackup`, D-443 (b)).
pub(crate) fn is_member_name(name: &str) -> bool {
    own_member(name, MANIFEST_NAME)
        || (takes(InBackup::Database) && own_member(name, DATABASE_NAME))
        || (takes(InBackup::Blobs) && is_blob_member(name))
}

fn local_stamp() -> anyhow::Result<(String, String)> {
    let conn = Connection::open_in_memory()?;
    Ok(conn.query_row(
        "SELECT strftime('%Y%m%d-%H%M%S','now','localtime'), strftime('%H:%M','now','localtime')",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

/// A real directory: not a symlink or a junction. Rotation and the listing only ever treat such a
/// directory as a snapshot, so an alias is never followed into the directory it names. std's
/// `is_dir()` on `symlink_metadata` already excludes name surrogates (symlinks, junctions); other
/// reparse points - cloud-file placeholders, dedup tags - are real directories whose contents are
/// reachable, and refusing every reparse point hid every snapshot in a synced backup folder (L5).
pub(crate) fn is_plain_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).map(|metadata| metadata.file_type().is_dir()).unwrap_or(false)
}

/// Remove one snapshot directory, named `chorus-…` directly inside `root`, without resolving it:
/// canonicalizing an alias would delete the directory it points at.
fn safe_remove_snapshot(root: &Path, snapshot: &Path) -> anyhow::Result<()> {
    remove_named(root, snapshot, "chorus-")
}

/// Remove one plain directory directly inside `root` whose name starts with `prefix`.
fn remove_named(root: &Path, snapshot: &Path, prefix: &str) -> anyhow::Result<()> {
    ensure!(
        snapshot.parent() == Some(root)
            && snapshot.file_name().is_some_and(|n| n.to_string_lossy().starts_with(prefix))
            && is_plain_dir(snapshot),
        "refusing to remove snapshot outside backup directory"
    );
    fs::remove_dir_all(snapshot)?;
    Ok(())
}

/// The file that marks a directory as a Chorus backup directory, written when Chorus takes one over
/// (Astra R2-8). It holds no content.
pub(crate) const MARKER: &str = ".chorus-backups";

/// An entry only Chorus makes in a backup directory: the marker, the pool, a snapshot (finished or
/// not) or a pre-migration copy. A directory holding only these is an older build's backup
/// directory, which Chorus made.
fn is_chorus_entry(name: &str, path: &Path) -> bool {
    name == MARKER
        || (name == BLOB_POOL && is_plain_dir(path))
        || ((name.starts_with("chorus-") || name.starts_with(&format!("{UNFINISHED}chorus-"))) && is_plain_dir(path))
        || (name.starts_with("pre-migrate-") && name.ends_with(".db"))
}

/// Snapshots and the blob pool hold plaintext (D-424: other OS users are in scope). A backup
/// directory this creates is owner-only. An existing one is taken over - made owner-only, which on
/// Windows rewrites its ACL and what is inside - only when it is Chorus's: marked, empty, or holding
/// nothing but entries Chorus makes (an older build's). Anything else (a shared folder named with
/// `--to`) is refused with its permissions untouched (Astra R2-8). The shared pool is created
/// owner-only, or made so when an older build left it readable, and each snapshot directory is
/// created owner-only. So neither the database nor a blob is readable by another account, even under
/// a readable `--to` parent.
pub(crate) fn private_root(root: &Path) -> anyhow::Result<crate::private_fs::PinnedDir> {
    // Nothing is created or tightened under an ancestor another account could replace, and the root
    // stays pinned while the snapshot or the pre-migration copy is written (Astra R2-9).
    crate::private_fs::refuse_untrusted_ancestors(root)?;
    prepare_private_root(root)?;
    crate::private_fs::pin_trusted_dir(root)
}

fn prepare_private_root(root: &Path) -> anyhow::Result<()> {
    let create = |dir: &Path, what: &str| match crate::private_fs::create_private_dir(dir) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(_) => Err(anyhow::anyhow!("creating the {what} failed")),
    };
    if root.symlink_metadata().is_err() {
        if let Some(parent) = root.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).context("creating the backup directory's parent")?;
        }
        create(root, "backup directory")?;
    }
    ensure!(is_plain_dir(root), "the backup directory is not a directory");
    if !root.join(MARKER).symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        let unreadable = |_| anyhow::anyhow!("the backup directory could not be read");
        for entry in fs::read_dir(root).map_err(unreadable)? {
            let entry = entry.map_err(unreadable)?;
            let name = entry.file_name();
            ensure!(
                name.to_str().is_some_and(|name| is_chorus_entry(name, &entry.path())),
                "the backup directory already holds files Chorus did not make, so Chorus will not take it \
                 over (its permissions were not changed); choose an empty or new directory"
            );
        }
        match crate::private_fs::create_private_file(&root.join(MARKER)) {
            Ok(mut marker) => marker
                .write_all(b"Chorus backups: snapshots, their blob pool and pre-migration copies.\n")
                .and_then(|()| marker.sync_all())
                .map_err(redacted("marking the backup directory failed"))?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => anyhow::bail!("marking the backup directory failed"),
        }
    }
    crate::private_fs::ensure_private_dir(root)
        .map_err(redacted("the backup directory could not be made owner-only"))?;
    let pool = root.join(BLOB_POOL);
    if pool.symlink_metadata().is_err() {
        create(&pool, "backup blob pool")?;
    }
    crate::private_fs::ensure_private_dir(&pool).map_err(redacted("the backup blob pool could not be made owner-only"))
}

/// The complete files the copied database names, into the shared pool under `root`. A pool entry
/// that is already there with the right bytes is reused; one with the right name and the wrong bytes
/// is set aside for inspection and copied again, so a power loss cannot wedge every later backup
/// (M1). A new copy is written, hashed and synced in one pass, and only then given its name.
fn copy_blobs(
    cfg: &Config,
    root: &Path,
    database: &Path,
    new_dirs: &mut HashSet<PathBuf>,
    sync_file: &impl Fn(&File) -> std::io::Result<()>,
) -> anyhow::Result<Vec<BlobEntry>> {
    let copied = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = snapshot_blobs(&copied)?;
    let rows = stmt.query_map([], |r| Ok(BlobEntry { hash: r.get(0)?, size: r.get::<_, i64>(1)? as u64 }))?;
    let mut blobs = Vec::new();
    for row in rows {
        let entry = row?;
        let source = blob_path(&cfg.blob_dir(), &entry.hash)?;
        let target = blob_path(&root.join(BLOB_POOL), &entry.hash)?;
        let (actual_hash, actual_size) = digest(&source)?;
        ensure!(actual_hash == entry.hash && actual_size == entry.size, "source blob mismatch");
        // A pool entry with the right name and the wrong bytes is what a power loss (or an older
        // build) leaves. Keep it aside for inspection and write the good copy: one bad entry must
        // not fail every later backup, local and offsite (M1).
        // Only a regular file with the right digest is reused. `exists()` follows symlinks, so a
        // link to a matching file would be copied by reference (and a dangling link skipped the
        // quarantine); `symlink_metadata` refuses both (M1).
        let reusable = target.symlink_metadata().is_ok_and(|meta| {
            meta.file_type().is_file()
                && matches!(digest(&target), Ok((hash, size)) if hash == entry.hash && size == entry.size)
        });
        if !reusable && target.symlink_metadata().is_ok() {
            let aside = target.with_extension(format!("bad-{:08x}", rand::random::<u32>()));
            fs::rename(&target, &aside)?;
        }
        if target.symlink_metadata().is_err() {
            let shard = target.parent().unwrap();
            fs::create_dir_all(shard)?;
            new_dirs.insert(shard.to_path_buf());
            new_dirs.extend(shard.parent().map(Path::to_path_buf));
            let part = target.with_extension(format!("part-{:08x}", rand::random::<u32>()));
            // One pass writes, hashes and syncs, and the name exists only after the data is on
            // disk (M1): a crash can leave a `part-` file, never a short blob under its hash that
            // every later backup then reads and refuses.
            let mut file = crate::private_fs::create_private_file(&part)?;
            let copied = copy_hashed_with(&source, &mut file, sync_file);
            drop(file);
            let (copied_hash, copied_size) = match copied {
                Ok(copied) => copied,
                Err(error) => {
                    let _ = fs::remove_file(&part);
                    return Err(error);
                }
            };
            if copied_hash != entry.hash || copied_size != entry.size {
                let _ = fs::remove_file(&part);
                anyhow::bail!("blob changed during backup");
            }
            // A failed move must not leave the part file behind (M1).
            publish_pool_blob(&part, &target)?;
        }
        blobs.push(entry);
    }
    Ok(blobs)
}

/// The one redaction for what a backup, the pre-migration copy and a restore report at their public
/// boundary: SQLite's text can quote the database's own schema, and IO and open errors can name a
/// configured path, so the caller's error is replaced by a fixed category (Astra R8-12, R2-14).
pub(crate) fn redacted<E>(category: &'static str) -> impl FnOnce(E) -> anyhow::Error {
    move |_| anyhow::anyhow!(category)
}

/// Which attachments a snapshot holds: every blob its database marks complete, by hash. The one
/// answer the writer (what it copies and lists) and every reader (the inventory check of the
/// restore, the check and the offsite pack) ask, so they cannot disagree (Astra R2-12).
fn snapshot_blobs(database: &Connection) -> rusqlite::Result<rusqlite::Statement<'_>> {
    database.prepare("SELECT hash, size FROM blob WHERE is_complete = 1 ORDER BY hash")
}

/// The purge counter (`server_meta.purge_generation`): a purge increments it inside its transaction,
/// so a copy holding a lower value was taken before that purge committed (D-461's sibling rule for
/// backups: M1, round 2). A database error propagates rather than reading as `0`, which would make a
/// stale copy look current (round 3 finding 11).
pub(crate) fn generation(conn: &Connection) -> anyhow::Result<i64> {
    Ok(db::meta(conn, "purge_generation")?.and_then(|v| v.parse().ok()).unwrap_or(0))
}

/// The purge counter a snapshot's database copy was taken at (the offsite upload re-checks it
/// against the live database before an object becomes visible, Astra R2-2).
pub(crate) fn snapshot_generation(copy: &Path) -> anyhow::Result<i64> {
    let copied = open_immutable_readonly(copy).map_err(redacted("the snapshot's database could not be read"))?;
    generation(&copied)
}

/// Is `copy` (a database copy) as new as `live`? False when a purge committed while the copy was
/// being made, so the copy may hold rows the purge erased: it must not be published (M1).
pub fn copy_is_current(copy: &Path, live: &Connection) -> anyhow::Result<bool> {
    let copied = Connection::open_with_flags(copy, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    Ok(generation(&copied)? == generation(live)?)
}

/// What [`take`] runs after the database copy and before any blob (tests only): a stand-in for a
/// purge committing exactly there.
type AfterDbCopy = Box<dyn Fn(&Path)>;

thread_local! {
    /// Tests only (`tests/purge_stores.rs` is an integration test, so this is in every build): what
    /// to do after `VACUUM INTO` and before any blob is copied, to stand in for a purge committing
    /// exactly there. Unarmed it does nothing.
    static AFTER_DB_COPY: std::cell::RefCell<Option<AfterDbCopy>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// Tests only: stop [`take`] dead (a panic, which skips its cleanup the way a crash or a kill
    /// does) right after the manifest file is created and before a byte of it is written.
    static INTERRUPT_IN_MANIFEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Arm (or disarm with `None`) what [`take`] runs after the database copy and before it copies any
/// blob (round 3 finding 11's test).
#[doc(hidden)]
pub fn after_db_copy(f: Option<AfterDbCopy>) {
    AFTER_DB_COPY.with(|c| *c.borrow_mut() = f);
}

/// Create one self-describing snapshot directory inside `to` (or configured `backup.dir`).
/// The DB copy is a `VACUUM INTO`; blobs are copied by content hash. A snapshot a purge overlapped
/// is discarded and taken once more (M1). The overlap is checked right after the database copy -
/// before a single blob is copied into the shared pool - and again after the blobs (round 3
/// finding 11).
pub fn create(cfg: &Config, to: Option<&Path>) -> anyhow::Result<PathBuf> {
    create_with(cfg, to, |file| file.sync_all())
}

/// [`create`], with the call that makes a written blob durable replaceable: the test below injects a
/// failure the way the restore test injects a directory-sync failure.
fn create_with(
    cfg: &Config,
    to: Option<&Path>,
    sync_file: impl Fn(&File) -> std::io::Result<()>,
) -> anyhow::Result<PathBuf> {
    ensure!(cfg.db_path().is_file(), "the server database does not exist");
    let pinned = private_root(&to.map(Path::to_path_buf).unwrap_or_else(|| cfg.backup_dir()))?;
    let root = pinned.path().to_path_buf();
    sweep_unfinished(&root);
    for attempt in 0..2 {
        if let Some(snapshot) = take(cfg, &root, &sync_file)? {
            return Ok(snapshot);
        }
        // a purge committed while the copy was made: nothing of it was published; take it again
        // once.
        if attempt == 0 {
            tracing::warn!("a purge committed while the backup was taken; taking the snapshot again");
        }
    }
    anyhow::bail!("a purge kept committing while the backup was taken; no snapshot was kept")
}

/// What a snapshot is built under (`.unfinished-chorus-<stamp>-<rand>`) inside the backup
/// directory. It does not start with `chorus-`, so the listing, the nightly schedule and rotation
/// never see it: only a finished, checked and synced snapshot is renamed to `chorus-…` (Astra R2-3).
pub(crate) const UNFINISHED: &str = ".unfinished-";

/// How old an unfinished snapshot must be before a later backup removes it: a run that is still
/// going (the CLI's `backup` beside the nightly one) is never swept from under itself.
const UNFINISHED_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// Remove what interrupted runs left: `.unfinished-chorus-…` plain directories directly inside
/// `root` older than [`UNFINISHED_AFTER`]. Best effort: a failure here never stops a backup.
fn sweep_unfinished(root: &Path) {
    for path in fs::read_dir(root).into_iter().flatten().flatten().map(|e| e.path()) {
        let old = fs::symlink_metadata(&path)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age >= UNFINISHED_AFTER);
        if old && remove_named(root, &path, &format!("{UNFINISHED}chorus-")).is_ok() {
            tracing::info!("removed a backup snapshot an interrupted run left unfinished");
        }
    }
}

/// Take one snapshot: build it under an unfinished name, check that it is current, make it
/// durable, and only then publish it under its `chorus-…` name with one rename. `None` when a purge
/// committed while it was taken (nothing is published).
fn take(
    cfg: &Config,
    root: &Path,
    sync_file: &impl Fn(&File) -> std::io::Result<()>,
) -> anyhow::Result<Option<PathBuf>> {
    let (stamp, _) = local_stamp()?;
    let name = format!("chorus-{stamp}-{:08x}", rand::random::<u32>());
    let published = root.join(&name);
    let snapshot = root.join(format!("{UNFINISHED}{name}"));
    crate::private_fs::create_private_dir(&snapshot).context("creating the snapshot directory")?;
    let result = (|| -> anyhow::Result<bool> {
        // what a backup takes is what data_locations says it takes, in its order (the database
        // first: the files to copy are the ones its copy names)
        let database = snapshot.join(DATABASE_NAME);
        let mut database_sha256 = String::new();
        let mut blobs = Vec::new();
        let mut new_dirs = HashSet::new();
        for loc in data_locations::FILES {
            match loc.backup {
                InBackup::Database => {
                    let source =
                        db::open(&cfg.db_path()).map_err(redacted("the server database could not be opened"))?;
                    db::backup_to(&source, &database).map_err(redacted("the database copy failed"))?;
                    AFTER_DB_COPY.with(|c| {
                        if let Some(f) = c.borrow().as_ref() {
                            f(&cfg.db_path());
                        }
                    });
                    // A purge that committed while VACUUM INTO took its snapshot makes this copy
                    // stale: discard it before copying a single blob into the shared pool, which
                    // nothing would ever clean up (round 3 finding 11).
                    if !copy_is_current(&database, &source)? {
                        return Ok(false);
                    }
                    database_sha256 = digest(&database)?.0;
                }
                InBackup::Blobs => blobs = copy_blobs(cfg, root, &database, &mut new_dirs, sync_file)?,
                InBackup::No(_) => {}
            }
        }
        let manifest = Manifest { format: 1, created_at_ms: now_ms(), database_sha256, blobs };
        // Owner-only, like the database: a copy of every hash and size is a plaintext record of what
        // the system holds (D-424).
        let mut file = crate::private_fs::create_private_file(&snapshot.join(MANIFEST_NAME))?;
        #[cfg(test)]
        if INTERRUPT_IN_MANIFEST.get() {
            panic!("interrupted while writing the manifest (test)");
        }
        file.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
        file.sync_all()?;
        drop(file);
        // Complete means the restore's own reader accepts it: the bounded manifest (its byte and
        // blob limits) and the inventory against the copied database. A snapshot every restore and
        // offsite pack would refuse is never published, so it can never be reported as a backup or
        // rotate a good one away (Astra R2-1).
        Snapshot::open(&snapshot)
            .and_then(|mut written| written.check_inventory())
            .map_err(|error| anyhow::anyhow!("the snapshot would not restore, so it was not kept: {error}"))?;
        // a purge committed while the blobs were copied: the snapshot predates it and kept what it
        // erased, so it is never published (M1)
        if !copy_is_current(&database, &db::open(&cfg.db_path())?)? {
            return Ok(false);
        }
        // The new blobs' entries and the snapshot's own are on disk before it is published.
        let pool = root.join(BLOB_POOL);
        let mut dirs: Vec<PathBuf> = new_dirs.into_iter().collect();
        dirs.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
        for dir in dirs.iter().map(PathBuf::as_path).chain([pool.as_path(), snapshot.as_path()]) {
            crate::private_fs::sync_dir(dir).map_err(redacted("the snapshot could not be made durable"))?;
        }
        Ok(true)
    })();
    match result {
        Ok(true) => {}
        Ok(false) => {
            remove_named(root, &snapshot, UNFINISHED)?;
            return Ok(None);
        }
        Err(error) => {
            remove_named(root, &snapshot, UNFINISHED)?;
            return Err(error);
        }
    }
    // Publish with one rename, then make the backup directory's entry durable before the snapshot
    // is reported (and handed to offsite). A publication that cannot be made durable is taken back.
    if published.symlink_metadata().is_ok() || fs::rename(&snapshot, &published).is_err() {
        remove_named(root, &snapshot, UNFINISHED)?;
        anyhow::bail!("the snapshot could not be published");
    }
    if crate::private_fs::sync_dir(root).is_err() {
        safe_remove_snapshot(root, &published)?;
        anyhow::bail!("the snapshot could not be made durable");
    }
    Ok(Some(published))
}

/// Move a finished `part-` file to its pool name. A failed move removes the part: neither a stale
/// part nor a half-named blob may outlive the run (M1).
fn publish_pool_blob(part: &Path, target: &Path) -> std::io::Result<()> {
    if let Err(error) = fs::rename(part, target) {
        let _ = fs::remove_file(part);
        return Err(error);
    }
    Ok(())
}

pub(crate) const MAX_INNER_MANIFEST_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const MAX_INNER_MANIFEST_BLOBS: usize = 500_000;

/// Tests only: smaller manifest bounds (bytes, blobs) for snapshots under one backup directory, so
/// both edges can be reached without writing 64 MiB or 500,000 files (and other tests running at the
/// same time keep the real ones).
#[cfg(test)]
static TEST_LIMITS: std::sync::Mutex<Vec<(PathBuf, (u64, usize))>> = std::sync::Mutex::new(Vec::new());

/// The manifest bounds the reader enforces, and so what a snapshot must fit to be published: one
/// answer for the writer's check and every reader (Astra R2-1).
fn manifest_limits(snapshot: &Path) -> (u64, usize) {
    #[cfg(test)]
    if let Some((_, limits)) = TEST_LIMITS.lock().unwrap().iter().find(|(root, _)| snapshot.starts_with(root)) {
        return *limits;
    }
    let _ = snapshot;
    (MAX_INNER_MANIFEST_BYTES, MAX_INNER_MANIFEST_BLOBS)
}

thread_local! {
    /// The blob bound of the manifest being parsed on this thread (set by [`read_bounded_manifest`]
    /// around its parse, which is synchronous).
    static BLOB_LIMIT: std::cell::Cell<usize> = const { std::cell::Cell::new(MAX_INNER_MANIFEST_BLOBS) };
}

pub(crate) struct BoundedManifest {
    pub(crate) manifest: Manifest,
    pub(crate) bytes: u64,
    pub(crate) sha256: String,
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
                    return Err(serde::de::Error::custom("too many blobs in the snapshot manifest"));
                }
                blobs.push(blob);
            }
            Ok(blobs)
        }
    }
    decoder.deserialize_seq(BlobVisitor)
}

struct HashingReader<R> {
    inner: R,
    hasher: Sha256,
    bytes: u64,
}

impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.hasher.update(&buf[..n]);
            self.bytes += n as u64;
        }
        Ok(n)
    }
}

fn read_bounded_manifest(snapshot: &Path) -> anyhow::Result<BoundedManifest> {
    let file = File::open(snapshot.join("manifest.json")).context("the snapshot has no manifest.json")?;
    let oversize = "the snapshot manifest exceeds the byte limit";
    let (max_bytes, max_blobs) = manifest_limits(snapshot);
    ensure!(file.metadata()?.len() <= max_bytes, "{oversize}");
    let mut reader =
        HashingReader { inner: std::io::BufReader::new(file).take(max_bytes + 1), hasher: Sha256::new(), bytes: 0 };
    BLOB_LIMIT.set(max_blobs);
    let parsed: Result<Manifest<CheckedBlobs>, _> = serde_json::from_reader(&mut reader);
    BLOB_LIMIT.set(MAX_INNER_MANIFEST_BLOBS);
    // Drain any remaining bytes up to the cap so the byte count and digest cover the whole file.
    let mut sink = [0u8; 8 * 1024];
    while reader.bytes <= max_bytes {
        if reader.read(&mut sink)? == 0 {
            break;
        }
    }
    ensure!(reader.bytes <= max_bytes, "{oversize}");
    let manifest = parsed.map_err(redacted("the snapshot manifest is not the expected JSON"))?;
    ensure!(manifest.format == 1, "unsupported snapshot manifest format");
    let sha256 = format!("{:x}", reader.hasher.finalize());
    Ok(BoundedManifest {
        manifest: Manifest {
            format: manifest.format,
            created_at_ms: manifest.created_at_ms,
            database_sha256: manifest.database_sha256,
            blobs: manifest.blobs.0,
        },
        bytes: reader.bytes,
        sha256,
    })
}

fn push_percent_encoded_byte(out: &mut String, byte: u8) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    out.push('%');
    out.push(HEX[(byte >> 4) as usize] as char);
    out.push(HEX[(byte & 0x0f) as usize] as char);
}

/// Build an immutable read-only SQLite `file:` URI from native Unix pathname bytes.
/// Backslashes are preserved as literal filename bytes (`%5C`) and non-UTF-8 bytes are
/// percent-encoded directly so SQLite opens the exact path that was hashed.
#[cfg(test)]
fn unix_immutable_sqlite_uri(raw: &[u8]) -> Option<String> {
    unix_sqlite_uri(raw, "mode=ro&immutable=1")
}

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

/// Build an immutable read-only SQLite `file:` URI from a Windows path string, applying
/// drive-letter, UNC, verbatim-prefix, and backslash-separator normalization only for Windows.
#[cfg(test)]
fn windows_immutable_sqlite_uri(raw: &str) -> Option<String> {
    windows_sqlite_uri(raw, "mode=ro&immutable=1")
}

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

/// A SQLite `file:` URI for `path` with `query`, built from the native path without loss (raw
/// bytes on Unix; on Windows a path that is not valid Unicode is refused, never altered).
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

/// Open a standalone snapshot database strictly read-only without creating `-wal` or `-shm`
/// sidecar files beside it (even when the copied database header still records WAL mode).
pub(crate) fn open_immutable_readonly(path: &Path) -> rusqlite::Result<Connection> {
    let uri =
        sqlite_uri(path, "mode=ro&immutable=1").ok_or_else(|| rusqlite::Error::InvalidPath(path.to_path_buf()))?;
    Connection::open_with_flags(uri, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI)
}

/// Compare a manifest's blob list with the blobs the database marks complete. Otherwise a manifest
/// with a removed entry could verify, or apply, an incomplete restore. Both walks are sorted and
/// stream one database row at a time; `blobs` is left sorted by hash.
fn check_inventory(database: &Path, blobs: &mut [BlobEntry]) -> anyhow::Result<()> {
    blobs.sort_unstable_by(|a, b| a.hash.cmp(&b.hash));
    let unreadable = |_| anyhow::anyhow!("could not read the restored database's blob inventory");
    let database = open_immutable_readonly(database).map_err(unreadable)?;
    let mut statement = snapshot_blobs(&database).map_err(unreadable)?;
    let mut rows = statement.query([]).map_err(unreadable)?;
    let mismatch = "the snapshot manifest's blob inventory differs from the complete blobs in its database";
    for blob in blobs.iter() {
        let row = rows.next().map_err(unreadable)?.context(mismatch)?;
        let hash = row.get_ref(0).map_err(unreadable)?.as_str().map_err(|_| anyhow::anyhow!("{mismatch}"))?;
        let size = u64::try_from(row.get::<_, i64>(1).map_err(unreadable)?).ok();
        ensure!(hash == blob.hash && size == Some(blob.size), "{mismatch}");
    }
    ensure!(rows.next().map_err(unreadable)?.is_none(), "{mismatch}");
    Ok(())
}

/// Copy `source` into `target` (a handle this run created) and return the SHA-256 and length of
/// the bytes written, so what is checked is exactly what is applied. The data is synced to disk
/// before the caller publishes the name (M1).
fn copy_hashed(source: &Path, target: &mut File) -> anyhow::Result<(String, u64)> {
    copy_hashed_with(source, target, |file| file.sync_all())
}

fn copy_hashed_with(
    source: &Path,
    target: &mut File,
    sync: impl Fn(&File) -> std::io::Result<()>,
) -> anyhow::Result<(String, u64)> {
    let mut file = File::open(source).context("opening backup file")?;
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        target.write_all(&buf[..n])?;
        size += n as u64;
    }
    sync(target)?;
    Ok((format!("{:x}", hasher.finalize()), size))
}

fn verify_rebuild(database: &Path) -> anyhow::Result<()> {
    let verify = database.with_extension("verify.db");
    // The copy is `db::backup_to`, the one way a copy of the database is made (D-457), and it
    // creates the destination exclusively and owner-only: a preexisting `chorus.verify.db` is never
    // overwritten, and nothing here deletes a file this run did not make.
    //
    // One fixed category on both the open and the copy: SQLite's text can quote what the snapshot's
    // schema supplies, and the copy's own errors name the staging path (Astra R8-12).
    let source = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(redacted("the snapshot's database could not be opened"))?;
    let copied = db::backup_to(&source, &verify).map_err(redacted("the rebuild verification copy failed"));
    drop(source);
    // Only a file this run made is ever removed: `backup_to` creates it exclusively, so an error
    // there means the verification file is somebody else's and stays.
    let verify_id = copied.as_ref().ok().and_then(|()| crate::private_fs::EntryId::at(&verify));
    let result = copied.and_then(|()| compare_rebuild(&verify, database));
    if let Some(verify_id) = verify_id
        && crate::private_fs::EntryId::at(&verify) == Some(verify_id)
    {
        let _ = fs::remove_file(&verify);
    }
    result
}

/// Rebuild the copy and require every authoritative projection to equal the staged database's.
/// `Some(table)` is a projection the rebuild did not reproduce; any other failure is reported as one
/// fixed category, since SQLite's own text can quote what the snapshot's schema supplies.
fn compare_rebuild(verify: &Path, database: &Path) -> anyhow::Result<()> {
    let result = (|| -> anyhow::Result<Option<&'static str>> {
        let mut rebuilt = db::open(verify)?;
        crate::project::rebuild(&mut rebuilt)?;
        // A URI from the native path, never a lossy string (which would name another file under a
        // non-UTF-8 parent); read-only but not immutable, so the staged copy's WAL stays visible.
        let source_uri = sqlite_uri(database, "mode=ro").context("the staged database has no SQLite name")?;
        rebuilt.execute("ATTACH DATABASE ?1 AS source", [source_uri])?;
        for table in data_locations::projections() {
            // What a rebuild must reproduce exactly. Daily totals cut open intervals at "now" and
            // review cards stamp when they were made, so those depend on when they ran; the read
            // state's running parts are bookkeeping (migration 0004), not the position itself.
            let cols = match *table {
                "front_daily" => continue,
                // A lazy cache may be empty after rebuild; restore clears it after validating
                // the authoritative projections rather than requiring identical cache warmth.
                "scope_digest" => continue,
                "front_review" => "id, account_id, switch_a, switch_b, resolution, resolved_at",
                "read_state" => "channel_id, account_id, reader_member_id, last_read_message_id, last_read_message_at",
                _ => "*",
            };
            let differs: bool = rebuilt.query_row(
                &format!(
                    "SELECT EXISTS(SELECT {cols} FROM main.{table} EXCEPT SELECT {cols} FROM source.{table}) \
                          OR EXISTS(SELECT {cols} FROM source.{table} EXCEPT SELECT {cols} FROM main.{table})"
                ),
                [],
                |r| r.get(0),
            )?;
            if differs {
                return Ok(Some(table));
            }
        }
        drop(rebuilt);
        Ok(None)
    })();
    match result {
        Ok(None) => Ok(()),
        Ok(Some(table)) => anyhow::bail!("projection mismatch after rebuild: {table}"),
        Err(_) => anyhow::bail!("the snapshot's database could not be rebuilt and compared"),
    }
}

/// Restore into a new directory. A failed verification leaves `into` untouched. Uses owner-only
/// staging permissions, ownership-aware cleanup, and exclusive native publication (matching
/// `offsite restore`).
pub fn restore(from: &Path, into: &Path) -> anyhow::Result<()> {
    restore_with_hook(from, into, || {}, crate::private_fs::sync_dir)
}

/// Run every check [`restore`] runs, on a private staged copy made inside `work` (an existing
/// directory), and publish nothing: the staged copy is removed again. The owner's monthly offsite
/// check uses this, so a check that passes is a restore that would.
pub fn check_restorable(from: &Path, work: &Path) -> anyhow::Result<()> {
    let work = crate::private_fs::pin_trusted_dir(work)?;
    stage(from, work.path(), |_| Ok(())).map(drop)
}

fn restore_with_hook(
    from: &Path,
    into: &Path,
    before_publish: impl FnOnce(),
    sync_dir: impl Fn(&Path) -> std::io::Result<()>,
) -> anyhow::Result<()> {
    ensure!(from.is_dir(), "backup directory does not exist");
    ensure!(
        !into.components().any(|part| matches!(part, std::path::Component::ParentDir)),
        "restore destination must not contain \"..\""
    );
    ensure!(into.symlink_metadata().is_err(), "restore destination already exists");
    let parent = into.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let pinned = crate::private_fs::pin_trusted_dir(parent)?;
    let parent = pinned.path().to_path_buf();
    let target = parent.join(into.file_name().context("restore destination has no name")?);
    ensure!(target.symlink_metadata().is_err(), "restore destination already exists");

    let scratch = stage(from, &parent, &sync_dir)?;
    before_publish();
    let result = scratch.publish(&target).and_then(|()| {
        sync_dir(&parent).map_err(|_| {
            anyhow::anyhow!(
                "the restore was published but could not be made durable; restore again into a new directory"
            )
        })
    });
    drop(scratch);
    result
}

/// Copy and verify `from` into a fresh private scratch inside `parent`: everything a restore checks
/// before it publishes, with every directory it made synced. On failure the scratch is cleaned up.
fn stage(
    from: &Path,
    parent: &Path,
    sync_dir: impl Fn(&Path) -> std::io::Result<()>,
) -> anyhow::Result<crate::private_fs::Scratch> {
    ensure!(from.is_dir(), "backup directory does not exist");
    // what an interrupted restore or check left here (Astra R2-7)
    crate::private_fs::sweep_abandoned(parent, crate::private_fs::RESTORE_SCRATCH, crate::private_fs::ABANDONED_AFTER);
    let scratch_name = crate::private_fs::scratch_name(crate::private_fs::RESTORE_SCRATCH);
    let mut scratch = crate::private_fs::Scratch::acquire(parent, &scratch_name)
        .context("creating private restore staging directory")?;
    let staging = scratch.create_tree()?;
    let result = (|| -> anyhow::Result<()> {
        let manifest = read_bounded_manifest(from)?.manifest;
        let database = staging.join(DATABASE_NAME);
        // back what the backup took (data_locations), each to its place in the new data
        // directory: the database first (the blobs to copy are the ones its copy names)
        let mut blobs = manifest.blobs;
        let mut created_dirs = HashSet::new();
        for loc in data_locations::FILES {
            match loc.backup {
                InBackup::Database => {
                    {
                        let mut dst = crate::private_fs::create_private_file(&database)?;
                        scratch.record_entry(&database, Some(&dst))?;
                        let (hash, _) = copy_hashed(&from.join(DATABASE_NAME), &mut dst)?;
                        ensure!(hash == manifest.database_sha256, "database checksum mismatch");
                    }
                    // The copy being applied must list exactly the blobs its database marks
                    // complete: a manifest that lost an entry would otherwise publish a database
                    // pointing at an absent attachment.
                    check_inventory(&database, &mut blobs)?;
                }
                InBackup::Blobs => {
                    for entry in &blobs {
                        let source = blob_path(&from.parent().unwrap_or(from).join(BLOB_POOL), &entry.hash)?;
                        let target_blob = blob_path(&staging.join(BLOB_POOL), &entry.hash)?;
                        let relative = target_blob.strip_prefix(&staging)?;
                        let mut dir = staging.clone();
                        for part in relative.parent().into_iter().flat_map(Path::components) {
                            dir.push(part);
                            if created_dirs.insert(dir.clone()) {
                                crate::private_fs::create_private_dir(&dir)?;
                                scratch.record_entry(&dir, None)?;
                            }
                        }
                        let mut dst = crate::private_fs::create_private_file(&target_blob)?;
                        scratch.record_entry(&target_blob, Some(&dst))?;
                        let (hash, size) = copy_hashed(&source, &mut dst)?;
                        ensure!(hash == entry.hash && size == entry.size, "backup blob mismatch");
                    }
                }
                InBackup::No(_) => {}
            }
        }
        {
            // Fixed categories from here on: SQLite's text can quote what the snapshot's schema
            // supplies, and the open helper names the staging path (Astra R8-12).
            let mut conn = db::open(&database).map_err(redacted("the snapshot's database could not be opened"))?;
            let integrity: String = conn
                .query_row("PRAGMA integrity_check", [], |r| r.get(0))
                .map_err(redacted("the snapshot's database could not be checked"))?;
            ensure!(integrity == "ok", "SQLite integrity check failed");
            // a snapshot from an older build: bring the copy (never the snapshot) to this schema
            // first, so the rebuild below and the server that opens it agree on the tables
            db::migrate(&mut conn)
                .map_err(redacted("the snapshot's database could not be migrated to this version"))?;
            verify_rebuild(&database)?;
            (|| -> anyhow::Result<()> {
                let epoch = db::meta(&conn, "epoch")?.and_then(|s| s.parse::<u64>().ok()).unwrap_or(1) + 1;
                db::set_meta(&conn, "epoch", &epoch.to_string())?;
                crate::reconcile::start(&conn, crate::now_ms())
            })()
            .map_err(redacted("the restored database could not be prepared for serving"))?;
        }
        // Every directory entry this run made is on disk before the tree is published, and the
        // publication before success is reported, so a power loss after "restored" cannot lose part
        // of the recovery (Astra R8-9). Leaves first; the tree itself last.
        let mut dirs: Vec<PathBuf> = created_dirs.into_iter().collect();
        dirs.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
        for dir in dirs.iter().chain(std::iter::once(&staging)) {
            sync_dir(dir).map_err(redacted("the restored tree could not be made durable"))?;
        }
        Ok(())
    })();
    result.map(|()| scratch)
}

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

/// The snapshot directories in `root`, newest first (their names start with the local stamp).
pub(crate) fn snapshots(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut found: Vec<PathBuf> = fs::read_dir(root)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            is_plain_dir(p)
                && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("chorus-"))
                && p.join("manifest.json").is_file()
        })
        .collect();
    found.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    Ok(found)
}

/// Is there a finished snapshot of `date` (`YYYYMMDD`) in `root`? What the nightly schedule asks:
/// only a published snapshot counts, so an interrupted attempt is taken again (Astra R2-3).
fn has_snapshot_for(root: &Path, date: &str) -> anyhow::Result<bool> {
    let prefix = format!("chorus-{date}");
    Ok(snapshots(root)?.iter().any(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&prefix))))
}

/// Keep the newest snapshot for each day, Monday-based week and month up to each configured count.
pub fn rotate(cfg: &Config) -> anyhow::Result<()> {
    let root = cfg.backup_dir();
    let mut days = HashSet::new();
    let mut weeks = HashSet::new();
    let mut months = HashSet::new();
    for path in snapshots(&root)? {
        let name = path.file_name().unwrap().to_string_lossy();
        let date = name.get(7..15).unwrap_or("");
        let Some(day) = day_number(date) else { continue };
        let week = (day + 3).div_euclid(7);
        let month = &date[..6];
        let daily = !days.contains(date) && days.len() < cfg.backup.keep_daily.max(1) as usize;
        let weekly = !weeks.contains(&week) && weeks.len() < cfg.backup.keep_weekly as usize;
        let monthly = !months.contains(month) && months.len() < cfg.backup.keep_monthly as usize;
        if daily || weekly || monthly {
            days.insert(date.to_string());
            weeks.insert(week);
            months.insert(month.to_string());
        } else {
            safe_remove_snapshot(&root, &path)?;
        }
    }
    Ok(())
}

/// Run one local nightly backup check/snapshot/rotation step with redacted logging and health state.
pub async fn run_local_nightly_step(cfg: &Config) -> Option<PathBuf> {
    let task_cfg = cfg.clone();
    let result = tokio::task::spawn_blocking(move || {
        let (stamp, time) = local_stamp()?;
        if time >= task_cfg.backup.time && !has_snapshot_for(&task_cfg.backup_dir(), &stamp[..8])? {
            let snapshot = create(&task_cfg, None)?;
            rotate(&task_cfg)?;
            // a nightly snapshot on the current schema exists: the pre-migration databases are a
            // rollback aid for the newest upgrades only (M4)
            let old = rotate_pre_migration(&task_cfg)?;
            if old > 0 {
                tracing::info!(removed = old, "rotated old pre-migration snapshots");
            }
            return Ok::<_, anyhow::Error>(Some(snapshot));
        }
        Ok(None)
    })
    .await
    .unwrap_or_else(|e| Err(e.into()));

    match result {
        Ok(Some(snapshot)) => {
            tracing::info!("nightly backup complete");
            Some(snapshot)
        }
        Ok(None) => None,
        Err(_) => {
            tracing::error!(category = "local_backup", "nightly backup failed");
            if let Ok(conn) = db::open(&cfg.db_path()) {
                let detail = serde_json::json!({
                    "source": "backup",
                    "at": now_ms(),
                    "message": "local nightly backup failed",
                });
                let _ = db::set_meta(&conn, "last_error", &detail.to_string());
            }
            None
        }
    }
}

/// Pre-migration snapshots kept once a nightly snapshot on the current schema exists: the newest
/// two. They held the database as it was before an upgrade; a purge cannot reach them, so every one
/// older than the purge keeps its content until rotation removes it (M4, M5).
pub const KEEP_PRE_MIGRATION: usize = 2;

/// Delete all but the newest [`KEEP_PRE_MIGRATION`] pre-migration snapshots. Called after a nightly
/// snapshot has been taken on the current schema: from that point the old databases are a rollback
/// aid for one or two upgrades, not an archive that keeps everything purged for ever (M4).
pub fn rotate_pre_migration(cfg: &Config) -> anyhow::Result<usize> {
    let root = cfg.backup_dir();
    let Ok(entries) = fs::read_dir(&root) else { return Ok(0) };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name().is_some_and(|n| {
                    let n = n.to_string_lossy();
                    n.starts_with("pre-migrate-") && n.ends_with(".db")
                })
        })
        .collect();
    // `pre-migrate-<unix ms>.db`: the name sorts by age
    found.sort();
    let mut removed = 0;
    while found.len() > KEEP_PRE_MIGRATION {
        let oldest = found.remove(0);
        if fs::remove_file(&oldest).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// The snapshots that exist now and so predate a purge about to run: nightly snapshots and
/// pre-migration databases. A purge never writes them; each one also holds a copy of its target
/// until rotation removes it (M4). The CLI prints this before it asks to go on.
pub fn snapshots_before_purge(cfg: &Config) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let root = cfg.backup_dir();
    let mut nightly = Vec::new();
    let mut pre = Vec::new();
    for path in fs::read_dir(&root).into_iter().flatten().flatten().map(|e| e.path()) {
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        // an unfinished snapshot an interrupted run left holds a copy too, until it is swept
        if path.is_dir() && (name.starts_with("chorus-") || name.starts_with(&format!("{UNFINISHED}chorus-"))) {
            nightly.push(path);
        } else if name.starts_with("pre-migrate-") && name.ends_with(".db") {
            pre.push(path);
        }
    }
    nightly.sort();
    pre.sort();
    (nightly, pre)
}

/// Check once a minute; missed backup time is caught up when `serve` starts later that day.
pub fn start_nightly(cfg: Config) -> anyhow::Result<()> {
    ensure!(valid_time(&cfg.backup.time), "backup.time must be HH:MM");
    tokio::spawn(async move {
        loop {
            if let Some(snapshot) = run_local_nightly_step(&cfg).await {
                // D-165, D-425: after the local snapshot is finished and closed, encrypt and upload
                // it offsite as one object and record its receipt. The monthly check is the
                // owner's (`offsite check`, where the private key is).
                crate::offsite::run_nightly(&cfg, &snapshot).await;
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A snapshot whose database marks one attachment complete, made by the ordinary `create`.
    fn snapshot_with_one_attachment(root: &Path) -> (Config, PathBuf) {
        let (cfg, _) = data_with_one_attachment(root);
        let snapshot = create(&cfg, None).unwrap();
        (cfg, snapshot)
    }

    /// A data directory whose database marks one attachment complete; returns the blob's hash.
    fn data_with_one_attachment(root: &Path) -> (Config, String) {
        let mut cfg = Config::default();
        cfg.server.data_dir = root.to_path_buf();
        let contents = b"attachment";
        let hash = format!("{:x}", Sha256::digest(contents));
        let mut conn = db::open(&cfg.db_path()).unwrap();
        db::migrate(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO blob (hash, size, mime, stored_at, uploaded_by, received, is_complete)              VALUES (?1, ?2, 'text/plain', 0, 'test', ?2, 1)",
            (&hash, contents.len() as i64),
        )
        .unwrap();
        drop(conn);
        let path = blob_path(&cfg.blob_dir(), &hash).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents).unwrap();
        (cfg, hash)
    }

    /// Astra R2-8: `backup --to` an existing shared directory that holds something Chorus did not
    /// make is refused, and neither the directory's permissions/ACL nor its contents change. An
    /// empty one, or an older build's (only Chorus entries), is taken over and marked.
    /// Astra R2-9: a backup under an ancestor another account can replace (writable by others, not
    /// sticky) is refused before anything is created or changed there (Unix: the restore's own
    /// check).
    #[cfg(unix)]
    #[test]
    fn a_backup_under_a_replaceable_ancestor_is_refused_before_it_writes() {
        use std::os::unix::fs::PermissionsExt;
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-ancestor-src-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, _) = data_with_one_attachment(&src.0);
        let open = crate::private_fs::Tree(target.join(format!("backup-ancestor-{:016x}", rand::random::<u64>())));
        fs::create_dir(&open.0).unwrap();
        fs::set_permissions(&open.0, fs::Permissions::from_mode(0o777)).unwrap();
        let root = open.0.join("deeper").join("backups");
        let error = format!("{:#}", create(&cfg, Some(&root)).unwrap_err());
        assert!(error.contains("trusted parent"), "{error}");
        assert!(fs::read_dir(&open.0).unwrap().next().is_none(), "nothing was created under it");
        // the pre-migration copy takes the same path
        assert!(private_root(&root).is_err());
    }

    /// Astra R2-9 (Windows): while the backup root is pinned, neither it nor an ancestor can be
    /// renamed away, so the paths the backup reopens keep naming the tree it checked.
    #[cfg(windows)]
    #[test]
    fn a_pinned_backup_root_and_its_ancestors_cannot_be_renamed() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let outer = crate::private_fs::Tree(target.join(format!("backup-pin-{:016x}", rand::random::<u64>())));
        let root = outer.0.join("backups");
        let pinned = private_root(&root).unwrap();
        assert!(fs::rename(&root, outer.0.join("moved")).is_err());
        assert!(fs::rename(&outer.0, outer.0.with_extension("moved")).is_err());
        drop(pinned);
        fs::rename(&root, outer.0.join("moved")).unwrap();
    }

    /// Astra R2-12: one complete and one incomplete attachment through every side - create, pack,
    /// unpack and the restore's checks - which all agree: only the complete one is a member, under
    /// the one name the writer makes, and nothing else is accepted as a blob member.
    #[test]
    fn create_pack_unpack_and_restore_agree_on_which_attachments_belong() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-matrix-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, complete) = data_with_one_attachment(&src.0);
        let partial_bytes = b"half an upl";
        let partial = format!("{:x}", Sha256::digest(b"half an upload"));
        let conn = db::open(&cfg.db_path()).unwrap();
        conn.execute(
            "INSERT INTO blob (hash, size, mime, stored_at, uploaded_by, received, is_complete) \
             VALUES (?1, 14, 'text/plain', 0, 'test', ?2, 0)",
            (&partial, partial_bytes.len() as i64),
        )
        .unwrap();
        drop(conn);
        let path = blob_path(&cfg.blob_dir(), &partial).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, partial_bytes).unwrap();

        let snapshot = create(&cfg, None).unwrap();
        let listed: Vec<String> =
            Snapshot::open(&snapshot).unwrap().manifest().blobs.iter().map(|b| b.hash.clone()).collect();
        assert_eq!(listed, vec![complete.clone()], "create lists the complete attachment only");
        assert!(!blob_path(&cfg.backup_dir().join(BLOB_POOL), &partial).unwrap().exists(), "and copies only it");

        let set = crate::offsite::set::Set::open(&snapshot).unwrap();
        let mut tar = Vec::new();
        crate::offsite::set::write_tar(&set, &mut tar).unwrap();
        let unpacked = src.0.join("unpacked");
        let names = crate::offsite::set::read_tar(&tar[..], &unpacked).unwrap();
        let blobs: Vec<&String> = names.iter().filter(|name| is_blob_member(name)).collect();
        assert_eq!(blobs, vec![&blob_member_name(&complete).unwrap()], "pack and unpack agree");
        check_restorable(&unpacked.join(ARCHIVE_ROOT), &src.0).unwrap();

        // the reader accepts exactly the writer's names
        let name = blob_member_name(&complete).unwrap();
        assert!(is_blob_member(&name));
        for bad in [
            name.replace('/', "\\"),
            name.to_ascii_uppercase(),
            format!("{BLOB_POOL}/{}/{}/{complete}", &complete[..2], &complete[..2]),
            format!("{BLOB_POOL}/{complete}"),
            format!("x/{name}"),
            format!("{name}/"),
        ] {
            assert!(!is_blob_member(&bad), "{bad}");
        }
    }

    #[test]
    fn a_shared_destination_with_unrelated_files_keeps_its_permissions() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-shared-src-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, _) = data_with_one_attachment(&src.0);
        #[cfg(windows)]
        let shared = crate::private_fs::windows::tests::shared_parent();
        #[cfg(not(windows))]
        let shared = {
            let dir = crate::private_fs::Tree(target.join(format!("backup-shared-to-{:016x}", rand::random::<u64>())));
            fs::create_dir(&dir.0).unwrap();
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o755)).unwrap();
            dir
        };
        fs::write(shared.0.join("project-notes.txt"), b"sentinel").unwrap();
        let error = format!("{:#}", create(&cfg, Some(&shared.0)).unwrap_err());
        assert!(error.contains("did not make"), "{error}");
        assert_eq!(fs::read(shared.0.join("project-notes.txt")).unwrap(), b"sentinel");
        let names: Vec<_> = fs::read_dir(&shared.0).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(names.len(), 1, "nothing was added: {names:?}");
        #[cfg(windows)]
        {
            use crate::private_fs::windows::tests::readable_by_authenticated_users as readable;
            assert!(readable(&shared.0), "the shared folder's ACL is unchanged");
            assert!(readable(&shared.0.join("project-notes.txt")), "and so is its file's");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(fs::symlink_metadata(&shared.0).unwrap().mode() & 0o777, 0o755);
        }

        // an empty directory is taken over and marked
        let empty = crate::private_fs::Tree(target.join(format!("backup-empty-to-{:016x}", rand::random::<u64>())));
        fs::create_dir(&empty.0).unwrap();
        create(&cfg, Some(&empty.0)).unwrap();
        assert!(empty.0.join(MARKER).is_file());
        // an older build's directory (snapshots, pool, pre-migration copies, no marker) too
        fs::remove_file(empty.0.join(MARKER)).unwrap();
        fs::write(empty.0.join("pre-migrate-0000000000001.db"), b"old").unwrap();
        create(&cfg, Some(&empty.0)).unwrap();
        assert!(empty.0.join(MARKER).is_file());
        // and once marked, it stays Chorus's whatever else appears in it
        fs::write(empty.0.join("README.txt"), b"x").unwrap();
        create(&cfg, Some(&empty.0)).unwrap();
    }

    #[test]
    fn a_snapshot_under_a_readable_parent_keeps_its_database_and_blobs_private() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-private-src-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, hash) = data_with_one_attachment(&src.0);

        #[cfg(windows)]
        let parent = crate::private_fs::windows::tests::shared_parent();
        #[cfg(not(windows))]
        let parent = {
            let dir = crate::private_fs::Tree(target.join(format!("backup-private-to-{:016x}", rand::random::<u64>())));
            fs::create_dir(&dir.0).unwrap();
            dir
        };
        // A blob pool an older build left readable under that parent.
        let pool = parent.0.join("blobs");
        fs::create_dir(&pool).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&parent.0, fs::Permissions::from_mode(0o755)).unwrap();
            fs::set_permissions(&pool, fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(windows)]
        assert!(
            crate::private_fs::windows::tests::readable_by_authenticated_users(&parent.0),
            "the fixture parent is readable by other accounts"
        );

        // `chorus-server backup --to <readable parent>`
        let snapshot = create(&cfg, Some(&parent.0)).unwrap();
        let blob = blob_path(&pool, &hash).unwrap();
        assert!(blob.is_file());
        // H2: the root is tightened too, and every file the backup wrote is owner-only, not just the
        // directories that hold them.
        #[cfg(windows)]
        {
            use crate::private_fs::windows::tests::readable_by_authenticated_users as readable;
            let files = [&snapshot, &snapshot.join("chorus.db"), &snapshot.join("manifest.json"), &pool, &blob];
            for path in files.into_iter().chain(std::iter::once(&parent.0)) {
                assert!(!readable(path), "readable by other accounts: {}", path.display());
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            for path in [&parent.0, &snapshot, &pool] {
                assert_eq!(fs::symlink_metadata(path).unwrap().mode() & 0o077, 0, "{}", path.display());
            }
            for path in [&snapshot.join("chorus.db"), &snapshot.join("manifest.json"), &blob] {
                assert_eq!(
                    fs::symlink_metadata(path).unwrap().mode() & 0o777,
                    0o600,
                    "owner-only file: {}",
                    path.display()
                );
            }
        }
    }

    #[test]
    fn restore_refuses_a_manifest_that_omits_a_complete_attachment() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("backup-restore-omit-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let (_cfg, snapshot) = snapshot_with_one_attachment(&root.0);
        let original = fs::read(snapshot.join("manifest.json")).unwrap();
        let mut manifest = read_bounded_manifest(&snapshot).unwrap().manifest;
        assert_eq!(manifest.blobs.len(), 1);
        // The recovered manifest lost its one complete entry between `backup` and `restore`.
        manifest.blobs.clear();
        fs::write(snapshot.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
        let into = root.0.join("restored");
        assert!(restore(&snapshot, &into).is_err(), "a database attachment the manifest omits must fail the restore");
        assert!(into.symlink_metadata().is_err(), "a failed restore publishes nothing");

        fs::write(snapshot.join("manifest.json"), original).unwrap();
        restore(&snapshot, &into).unwrap();
        assert_eq!(restored_blob_count(&into).unwrap(), 1);
    }

    /// The check runs the restore's verification and leaves nothing behind, pass or fail.
    #[test]
    fn check_restorable_runs_the_restore_checks_and_publishes_nothing() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("backup-check-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let (_cfg, snapshot) = snapshot_with_one_attachment(&root.0);
        let work = root.0.join("work");
        fs::create_dir(&work).unwrap();
        check_restorable(&snapshot, &work).unwrap();
        assert_eq!(fs::read_dir(&work).unwrap().count(), 0, "a passing check leaves nothing in the work directory");

        let mut manifest = read_bounded_manifest(&snapshot).unwrap().manifest;
        manifest.blobs.clear();
        fs::write(snapshot.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(check_restorable(&snapshot, &work).is_err(), "the check refuses what the restore refuses");
        assert_eq!(fs::read_dir(&work).unwrap().count(), 0, "a failing check leaves nothing either");
    }

    /// Success is reported only once the restore is durable: every directory the run made is
    /// synced before the tree is published, and the parent after (Astra R8-9).
    #[test]
    fn restore_reports_success_only_after_its_directories_are_durable() {
        use std::cell::RefCell;
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("backup-restore-sync-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let (_cfg, snapshot) = snapshot_with_one_attachment(&root.0);
        let parent = crate::private_fs::pin_trusted_dir(&root.0).unwrap().path().to_path_buf();

        let into = root.0.join("restored");
        let synced = RefCell::new(Vec::new());
        restore_with_hook(
            &snapshot,
            &into,
            || {},
            |dir| {
                synced.borrow_mut().push((dir.to_path_buf(), into.exists()));
                Ok(())
            },
        )
        .unwrap();
        let synced = synced.into_inner();
        let (last, published) = synced.last().unwrap();
        assert!(last == &parent && *published, "the parent is synced after publication: {synced:?}");
        let staged = &synced[..synced.len() - 1];
        assert!(staged.iter().all(|(_, published)| !published), "staged directories are synced before: {synced:?}");
        // the tree, its blob pool and the pool's two shard levels
        assert_eq!(staged.len(), 4, "{synced:?}");

        let failing_after = root.0.join("restored-after");
        let error = restore_with_hook(
            &snapshot,
            &failing_after,
            || {},
            |dir| if dir == parent { Err(std::io::Error::other("injected")) } else { Ok(()) },
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("durable"), "{error:#}");

        let failing_before = root.0.join("restored-before");
        let result = restore_with_hook(
            &snapshot,
            &failing_before,
            || {},
            |dir| if dir == parent { Ok(()) } else { Err(std::io::Error::other("injected")) },
        );
        assert!(result.is_err());
        assert!(failing_before.symlink_metadata().is_err(), "a tree that is not durable is never published");
    }

    #[test]
    fn the_snapshot_members_are_the_one_layout_and_accept_only_themselves() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("backup-members-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let (_cfg, snapshot) = snapshot_with_one_attachment(&root.0);
        let snapshot = Snapshot::open(&snapshot).unwrap();
        let names: Vec<String> = snapshot.members().map(|member| member.unwrap().name).collect();
        assert_eq!(names.len(), fixed_members() + 1, "{names:?}");
        assert_eq!(names[0], format!("{ARCHIVE_ROOT}/{MANIFEST_NAME}"));
        assert_eq!(names[1], format!("{ARCHIVE_ROOT}/{DATABASE_NAME}"));
        let blob = names.last().unwrap();
        assert!(is_blob_member(blob), "{blob}");
        assert!(is_manifest_member(&names[0]) && !is_manifest_member(&names[1]));
        for name in &names {
            assert!(is_member_name(name), "the writer's own name is accepted: {name}");
        }
        for name in ["snapshot/other.json", "blobs/ab/cd/deadbeef", "notes.txt"] {
            assert!(!is_member_name(name), "{name}");
        }
        assert!(!is_blob_member(&format!("blobs/ab/ab/{}", "A".repeat(64))), "a hash is lowercase");
        // The size a restore would write, and the blob count, come from the same manifest.
        assert_eq!(snapshot.blob_count(), 1);
        assert_eq!(
            snapshot.content_bytes().unwrap(),
            fs::metadata(snapshot.database_path()).unwrap().len() + b"attachment".len() as u64
        );
    }

    /// H4 (D-443 (a)): one function says what a snapshot contains, and it reads the registry
    /// (`data_locations::FILES`, `InBackup`) rather than a list of its own, so the packer, the
    /// archive reader, the download's blob count and the health size total all follow the first
    /// `InBackup` location somebody adds instead of silently leaving it out of every upload.
    #[test]
    fn the_snapshot_members_are_driven_by_the_registry() {
        /// A registry shaped like the next `InBackup` addition, not the one that ships: two
        /// databases and no file pool. Nothing in `backup` may know the members it takes.
        static TWO_DATABASES: &[data_locations::Location] = &[
            data_locations::Location {
                name: "first database",
                path: None,
                shape: data_locations::Shape::Tree,
                erase: data_locations::FileErase::OutOfReach("a test"),
                backup: InBackup::Database,
            },
            data_locations::Location {
                name: "second database",
                path: None,
                shape: data_locations::Shape::Tree,
                erase: data_locations::FileErase::OutOfReach("a test"),
                backup: InBackup::Database,
            },
        ];
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("backup-registry-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let (_cfg, path) = snapshot_with_one_attachment(&root.0);
        let snapshot = Snapshot::open(&path).unwrap();

        let names = |locations: &'static [data_locations::Location]| -> Vec<String> {
            snapshot.members_of(locations).map(|member| member.unwrap().name).collect()
        };
        // What ships: the manifest, the registry's database, and the registry's file pool.
        let shipped = names(data_locations::FILES);
        assert_eq!(shipped.len(), fixed_members() + snapshot.blob_count(), "{shipped:?}");
        assert_eq!(shipped[0], format!("{ARCHIVE_ROOT}/{MANIFEST_NAME}"));
        assert_eq!(shipped[1], format!("{ARCHIVE_ROOT}/{DATABASE_NAME}"));
        assert!(is_blob_member(&shipped[2]), "{shipped:?}");

        // Two database locations are two members, and no file pool is no blob member: the
        // enumeration counts the registry, not a hard-coded layout.
        let two = names(TWO_DATABASES);
        assert_eq!(two.len(), 1 + TWO_DATABASES.len(), "a manifest and one member per database location: {two:?}");
        assert_eq!(two[0], shipped[0]);
        assert!(two[1..].iter().all(|name| name == &format!("{ARCHIVE_ROOT}/{DATABASE_NAME}")), "{two:?}");
        assert!(!two.iter().any(|name| is_blob_member(name)), "no file pool, no blob member: {two:?}");
    }

    /// M1 (R8-9): a pool entry whose name is right and whose bytes are wrong is what a power loss
    /// leaves behind. It must be replaced (kept aside for inspection), not a permanent failure that
    /// wedges every later backup, local and offsite.
    #[test]
    fn a_pool_entry_with_the_wrong_bytes_is_replaced_not_refused_for_ever() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("backup-bad-pool-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let (cfg, hash) = data_with_one_attachment(&root.0);
        let pool = cfg.backup_dir().join("blobs");
        let blob = blob_path(&pool, &hash).unwrap();
        fs::create_dir_all(blob.parent().unwrap()).unwrap();
        fs::write(&blob, b"short").unwrap();

        let snapshot = create(&cfg, None).unwrap();
        assert_eq!(digest(&blob).unwrap(), (hash.clone(), b"attachment".len() as u64), "the good bytes are back");
        let aside: Vec<PathBuf> = fs::read_dir(blob.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name().is_some_and(|name| {
                    let name = name.to_string_lossy();
                    name.starts_with(&hash) && name.contains(".bad-")
                })
            })
            .collect();
        assert_eq!(aside.len(), 1, "the bad entry is kept aside, not deleted: {aside:?}");
        assert_eq!(fs::read(&aside[0]).unwrap(), b"short");
        // The snapshot made under that condition restores.
        let into = root.0.join("restored");
        restore(&snapshot, &into).unwrap();
        assert_eq!(restored_blob_count(&into).unwrap(), 1);
    }

    /// M1: a symlink in the pool that points at a matching file must not be reused. Reusing it would
    /// make the pool entry a second name for the live blob, so removing or rotating the live file would
    /// destroy the backup's only copy. It is moved aside and replaced with an independent file.
    #[test]
    fn a_pool_symlink_to_a_matching_file_is_replaced_with_an_independent_copy() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("backup-pool-link-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let (cfg, hash) = data_with_one_attachment(&root.0);
        let pool = cfg.backup_dir().join("blobs");
        let blob = blob_path(&pool, &hash).unwrap();
        fs::create_dir_all(blob.parent().unwrap()).unwrap();
        let live = blob_path(&cfg.blob_dir(), &hash).unwrap();
        if !make_file_alias(&live, &blob) {
            // Windows needs SeCreateSymbolicLinkPrivilege for this fixture; the WSL Unix run covers it.
            eprintln!("skipping the pool-symlink regression: no file symlink privilege here");
            return;
        }

        let snapshot = create(&cfg, None).unwrap();
        assert!(
            fs::symlink_metadata(&blob).unwrap().file_type().is_file(),
            "the pool entry is a regular file, not a link to the live blob"
        );
        assert_eq!(fs::read(&blob).unwrap(), b"attachment");
        fs::remove_file(&live).unwrap();
        assert_eq!(fs::read(&blob).unwrap(), b"attachment", "the pool copy does not depend on the live file");
        restore(&snapshot, &root.0.join("restored")).unwrap();
    }

    /// M1: a failed move from `part-` to the pool name removes the part, so a locked or colliding
    /// destination cannot leave an orphan file beside the pool.
    #[test]
    fn a_pool_move_that_fails_removes_the_part_file() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("backup-part-cleanup-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let part = root.0.join("blob.part-00000001");
        fs::write(&part, b"bytes").unwrap();
        // A non-empty directory at the destination: rename(file, directory) fails on every platform.
        let occupied = root.0.join("blob");
        fs::create_dir(&occupied).unwrap();
        fs::write(occupied.join("keep"), b"keep").unwrap();
        assert!(publish_pool_blob(&part, &occupied).is_err());
        assert!(!part.exists(), "the part file is removed when the move fails");
        assert_eq!(fs::read(occupied.join("keep")).unwrap(), b"keep", "and the destination is untouched");
    }

    /// M1 (R8-9): a new pool blob's data is synced before its name is published. A sync failure
    /// therefore leaves nothing at the final name (a crash at that moment leaves a `part-` file, which
    /// no snapshot lists), and no snapshot is published either.
    #[test]
    fn a_blob_that_is_not_durable_is_never_published_under_its_name() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("backup-blob-sync-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let (cfg, hash) = data_with_one_attachment(&root.0);
        let error = create_with(&cfg, None, |_| Err(std::io::Error::other("injected sync failure"))).unwrap_err();
        assert_eq!(format!("{error:#}"), "injected sync failure");
        let pool = cfg.backup_dir().join("blobs");
        assert!(!blob_path(&pool, &hash).unwrap().exists(), "a blob whose data is not durable has no name");
        let leftovers: Vec<PathBuf> = if pool.is_dir() { walk_files(&pool) } else { Vec::new() };
        assert!(leftovers.is_empty(), "the failed copy leaves nothing in the pool: {leftovers:?}");
        assert!(snapshots(&cfg.backup_dir()).unwrap().is_empty(), "and no snapshot is published");
    }

    /// Every file under `dir`, recursively (test helper).
    fn walk_files(dir: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                files.extend(walk_files(&path));
            } else {
                files.push(path);
            }
        }
        files
    }

    /// The restored tree is a data directory: `chorus.db` and `blobs/` side by side.
    fn restored_blob_count(data_dir: &Path) -> anyhow::Result<usize> {
        let mut blobs = Vec::new();
        let conn = Connection::open_with_flags(data_dir.join("chorus.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut stmt = conn.prepare("SELECT hash, size FROM blob WHERE is_complete = 1")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
            let (hash, size) = row?;
            let (actual, actual_size) = digest(&blob_path(&data_dir.join("blobs"), &hash)?)?;
            ensure!(actual == hash && actual_size == size as u64, "restored blob mismatch");
            blobs.push(hash);
        }
        Ok(blobs.len())
    }

    /// The restore's own errors are fixed categories: no path, no hash, no SQLite text.
    #[test]
    fn check_restorable_errors_omit_paths_hashes_and_sqlite_details() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let path_marker = "synthetic-snapshot-path-marker";
        let root =
            crate::private_fs::Tree(target.join(format!("backup-err-{path_marker}-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let (_cfg, snapshot) = snapshot_with_one_attachment(&root.0);
        let work = root.0.join("work");
        fs::create_dir(&work).unwrap();
        let original_database = fs::read(snapshot.join("chorus.db")).unwrap();
        let original_manifest = fs::read(snapshot.join("manifest.json")).unwrap();

        // A database with no blob inventory: one fixed category, never SQLite's own words.
        let other = root.0.join("other.db");
        Connection::open(&other).unwrap().execute_batch("CREATE TABLE other (id INTEGER)").unwrap();
        fs::copy(&other, snapshot.join("chorus.db")).unwrap();
        let mut manifest: Manifest = serde_json::from_slice(&original_manifest).unwrap();
        manifest.database_sha256 = digest(&snapshot.join("chorus.db")).unwrap().0;
        fs::write(snapshot.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
        let error = format!("{:#}", check_restorable(&snapshot, &work).unwrap_err());
        assert!(!error.contains("no such table"), "{error}");
        assert_eq!(error, "could not read the restored database's blob inventory");
        assert_eq!(fs::read_dir(&work).unwrap().count(), 0, "a failing check leaves nothing behind");

        // Changed bytes: the digest category names neither a path nor a hash.
        fs::write(snapshot.join("chorus.db"), b"not the database the manifest was made from").unwrap();
        fs::write(snapshot.join("manifest.json"), &original_manifest).unwrap();
        let error = format!("{:#}", check_restorable(&snapshot, &work).unwrap_err());
        assert!(!error.contains(path_marker), "{error}");
        assert_eq!(error, "database checksum mismatch");

        // A missing database is not an error about the path either.
        fs::remove_file(snapshot.join("chorus.db")).unwrap();
        let error = format!("{:#}", check_restorable(&snapshot, &work).unwrap_err());
        assert!(!error.contains(path_marker), "{error}");
        fs::write(snapshot.join("chorus.db"), original_database).unwrap();
        check_restorable(&snapshot, &work).unwrap();
    }

    #[test]
    fn checking_a_wal_mode_snapshot_writes_nothing_into_it() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("backup-wal-ro-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let (_cfg, snapshot) = snapshot_with_one_attachment(&root.0);
        let names = || {
            let mut names: Vec<_> = fs::read_dir(&snapshot)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };
        let before = names();
        assert!(before.contains(&"chorus.db".to_string()) && before.contains(&"manifest.json".to_string()));
        let work = root.0.join("work");
        fs::create_dir(&work).unwrap();
        check_restorable(&snapshot, &work).unwrap();
        assert_eq!(names(), before, "the check reads the snapshot and writes nothing into it");
        assert_eq!(fs::read_dir(&work).unwrap().count(), 0, "and leaves nothing in the work directory");
    }

    #[test]
    fn an_oversized_inner_manifest_is_refused_before_parse_or_database_access() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root =
            crate::private_fs::Tree(target.join(format!("backup-large-manifest-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let work = root.0.join("work");
        fs::create_dir(&work).unwrap();
        let file = File::create(root.0.join("manifest.json")).unwrap();
        file.set_len(64 * 1024 * 1024 + 1).unwrap();
        let error = check_restorable(&root.0, &work).unwrap_err();
        assert!(format!("{error:#}").contains("manifest exceeds the byte limit"), "{error:#}");
    }

    /// M4 (round 2): pre-migration snapshots are a rollback aid for the newest upgrades, not an
    /// archive: once a nightly snapshot on the current schema exists the oldest of them rotate away
    /// (the newest two stay), so a purge's target does not live on in every one ever written.
    #[test]
    fn a_nightly_snapshot_rotates_old_pre_migration_ones() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = target.join(format!("backup-premigrate-test-{:016x}", rand::random::<u64>()));
        fs::create_dir_all(&root).unwrap();
        for stamp in 1..=4 {
            fs::write(root.join(format!("pre-migrate-{stamp:013}.db")), b"old").unwrap();
        }
        // the newest two stay
        fs::write(root.join("pre-migrate-0000000000005.db"), b"old").unwrap();
        fs::write(root.join("chorus-20260101-040000-00000001.tmp"), b"not a snapshot").unwrap();
        let mut cfg = Config::default();
        cfg.backup.dir = Some(root.clone());
        let removed = rotate_pre_migration(&cfg).unwrap();
        assert_eq!(removed, 3, "everything but the newest two went");
        let left: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("pre-migrate-"))
            .collect();
        assert_eq!(left.len(), 2, "{left:?}");
        assert!(root.join("chorus-20260101-040000-00000001.tmp").exists(), "and nothing else is touched");
        let (nightly, pre) = snapshots_before_purge(&cfg);
        assert!(nightly.is_empty() && pre.len() == 2, "a purge is told what predates it");
        fs::remove_dir_all(root).unwrap();
    }

    /// Astra R2-3: a run interrupted while it writes the manifest leaves nothing that scheduling,
    /// the listing or rotation take for a finished snapshot: today's nightly is still taken, and the
    /// good snapshot is kept over the unfinished attempt.
    #[test]
    fn an_interrupted_snapshot_is_invisible_to_scheduling_listing_and_rotation() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-interrupt-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        // a good snapshot from an earlier day
        let good = create(&cfg, None).unwrap();
        let older = root.join("chorus-20200101-040000-0000beef");
        fs::rename(&good, &older).unwrap();

        INTERRUPT_IN_MANIFEST.set(true);
        let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| create(&cfg, None)));
        INTERRUPT_IN_MANIFEST.set(false);
        assert!(interrupted.is_err(), "the run was cut short");

        assert_eq!(snapshots(&root).unwrap(), vec![older.clone()], "the unfinished attempt is not listed");
        let (stamp, _) = local_stamp().unwrap();
        assert!(!has_snapshot_for(&root, &stamp[..8]).unwrap(), "the night is not counted as done");
        rotate(&cfg).unwrap();
        assert!(older.join(MANIFEST_NAME).is_file(), "rotation kept the good snapshot");
        let (nightly, _) = snapshots_before_purge(&cfg);
        assert_eq!(nightly.len(), 2, "but a purge is told the unfinished copy holds its data too: {nightly:?}");
    }

    /// Astra R2-1: a snapshot is complete only once the restore's own reader accepts it. One past
    /// either manifest bound is refused, is never published, and the nightly step that made it does
    /// not rotate: the last good snapshot survives. At the bound it is kept.
    #[test]
    fn a_snapshot_its_restore_would_refuse_is_never_published_and_never_rotates_a_good_one() {
        struct Limits(PathBuf);
        impl Limits {
            fn set(&self, limits: (u64, usize)) {
                let mut all = TEST_LIMITS.lock().unwrap();
                all.retain(|(root, _)| root != &self.0);
                all.push((self.0.clone(), limits));
            }
        }
        impl Drop for Limits {
            fn drop(&mut self) {
                TEST_LIMITS.lock().unwrap().retain(|(root, _)| root != &self.0);
            }
        }
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-bounds-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        cfg.backup.time = "00:00".into();
        let root = cfg.backup_dir();
        let good = create(&cfg, None).unwrap();
        let older = root.join("chorus-20200101-040000-0000beef");
        fs::rename(&good, &older).unwrap();
        let bytes = fs::metadata(older.join(MANIFEST_NAME)).unwrap().len();
        let test_limits = Limits(root.clone());

        // at each bound: kept (and removed again, so tonight is still to do)
        for limits in [(bytes, MAX_INNER_MANIFEST_BLOBS), (MAX_INNER_MANIFEST_BYTES, 1)] {
            test_limits.set(limits);
            let kept = create(&cfg, None).unwrap();
            safe_remove_snapshot(&root, &kept).unwrap();
        }
        // one past each bound: refused, nothing published
        for limits in [(bytes - 1, MAX_INNER_MANIFEST_BLOBS), (MAX_INNER_MANIFEST_BYTES, 0)] {
            test_limits.set(limits);
            let error = format!("{:#}", create(&cfg, None).unwrap_err());
            assert!(error.contains("would not restore"), "{error}");
            assert_eq!(snapshots(&root).unwrap(), vec![older.clone()], "{limits:?}");
        }
        // and the nightly step reports the failure and does not rotate
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        assert!(runtime.block_on(run_local_nightly_step(&cfg)).is_none());
        assert_eq!(snapshots(&root).unwrap(), vec![older.clone()], "the good snapshot survived rotation");
        let conn = db::open(&cfg.db_path()).unwrap();
        assert!(db::meta(&conn, "last_error").unwrap().is_some_and(|e| e.contains("local nightly backup failed")));
        drop(conn);
        drop(test_limits);
        assert!(Snapshot::open(&older).is_ok(), "and still opens");
    }

    #[test]
    fn rotation_keeps_configured_daily_count_and_never_touches_blob_pool() {
        // unit tests get no CARGO_TARGET_TMPDIR; the owner's C: is nearly full, so prefer the target dir
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = target.join(format!("backup-rotation-test-{:016x}", rand::random::<u64>()));
        fs::create_dir_all(root.join("blobs")).unwrap();
        fs::write(root.join("blobs/keep"), b"immutable").unwrap();
        for day in 1..=4 {
            let snapshot = root.join(format!("chorus-202601{day:02}-040000-00000001"));
            fs::create_dir(&snapshot).unwrap();
            fs::write(snapshot.join("manifest.json"), b"{}").unwrap();
        }
        let mut cfg = Config::default();
        cfg.backup.dir = Some(root.clone());
        cfg.backup.keep_daily = 2;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        rotate(&cfg).unwrap();
        assert!(!root.join("chorus-20260101-040000-00000001").exists());
        assert!(!root.join("chorus-20260102-040000-00000001").exists());
        assert!(root.join("chorus-20260103-040000-00000001").exists());
        assert!(root.join("chorus-20260104-040000-00000001").exists());
        assert_eq!(fs::read(root.join("blobs/keep")).unwrap(), b"immutable");
        fs::remove_dir_all(root).unwrap();
    }

    /// A directory alias: a symlink on Unix, a junction on Windows (which needs no privilege).
    fn make_dir_alias(target: &Path, alias: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, alias).unwrap();
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(alias).arg(target).output();
            assert!(made.unwrap().status.success(), "mklink /J failed");
        }
    }

    /// A file alias: a symlink on Unix, a file symlink on Windows (which needs
    /// `SeCreateSymbolicLinkPrivilege`; tests that cannot make one say so). A hard link is not a
    /// substitute: it shares the inode, which is exactly what the pool must not reuse.
    #[allow(clippy::needless_return)]
    fn make_file_alias(target: &Path, alias: &Path) -> bool {
        #[cfg(unix)]
        {
            return std::os::unix::fs::symlink(target, alias).is_ok();
        }
        #[cfg(windows)]
        {
            return std::os::windows::fs::symlink_file(target, alias).is_ok();
        }
        #[cfg(not(any(unix, windows)))]
        {
            false
        }
    }

    /// A plain directory is a directory; a file, an absent path and a name surrogate (a symlink or
    /// junction) are not. Other reparse points are real directories and are accepted (L5).
    #[test]
    fn is_plain_dir_accepts_a_directory_and_rejects_a_file_or_an_alias() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("backup-plain-dir-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        assert!(is_plain_dir(&root.0));
        let file = root.0.join("file");
        fs::write(&file, b"x").unwrap();
        assert!(!is_plain_dir(&file));
        assert!(!is_plain_dir(&root.0.join("absent")));
        let alias = root.0.join("alias");
        make_dir_alias(&root.0, &alias);
        assert!(!is_plain_dir(&alias), "a name surrogate is not a plain directory");
    }

    #[test]
    fn rotation_never_follows_an_older_alias_into_the_snapshot_it_keeps() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root =
            crate::private_fs::Tree(target.join(format!("backup-rotation-alias-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let kept = root.0.join("chorus-20260104-040000-00000001");
        fs::create_dir(&kept).unwrap();
        fs::write(kept.join("manifest.json"), b"{}").unwrap();
        // An operator-made alias with an older date, pointing at the newest snapshot.
        let alias = root.0.join("chorus-20260101-040000-00000002");
        make_dir_alias(&kept, &alias);

        let mut cfg = Config::default();
        cfg.backup.dir = Some(root.0.clone());
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        rotate(&cfg).unwrap();
        assert!(kept.join("manifest.json").is_file(), "the snapshot rotation decided to keep survives");
        assert!(alias.symlink_metadata().is_ok(), "an alias is not a snapshot: rotation leaves it alone");
    }

    #[test]
    fn rotation_ignores_unicode_directory_names_without_panicking() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root =
            crate::private_fs::Tree(target.join(format!("backup-rotation-unicode-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        // "202é010" is 8 UTF-8 bytes (`name.get(7..15)` succeeds), with byte 4 inside 'é'.
        let unicode_dir = root.0.join("chorus-202\u{00e9}010-040000-00000001");
        fs::create_dir(&unicode_dir).unwrap();
        fs::write(unicode_dir.join("manifest.json"), b"{}").unwrap();

        let ordinary = root.0.join("chorus-20260104-040000-00000001");
        fs::create_dir(&ordinary).unwrap();
        fs::write(ordinary.join("manifest.json"), b"{}").unwrap();

        let mut cfg = Config::default();
        cfg.backup.dir = Some(root.0.clone());
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        rotate(&cfg).unwrap();
        assert!(unicode_dir.exists(), "non-date Unicode directory must be ignored, not deleted or panicked on");
        assert!(ordinary.exists(), "ordinary snapshot must remain kept");
    }

    #[test]
    fn verify_rebuild_preserves_a_preexisting_verification_file() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root =
            crate::private_fs::Tree(target.join(format!("backup-verify-preexist-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let db_path = root.0.join("chorus.db");
        let mut conn = db::open(&db_path).unwrap();
        db::migrate(&mut conn).unwrap();
        drop(conn);
        let verify_path = db_path.with_extension("verify.db");
        fs::write(&verify_path, b"do not delete preexisting verification file").unwrap();
        assert!(verify_rebuild(&db_path).is_err());
        assert_eq!(
            fs::read(&verify_path).unwrap(),
            b"do not delete preexisting verification file",
            "a preexisting chorus.verify.db must survive a failed rebuild check"
        );
    }

    /// A copy that fails inside `verify_rebuild` reports one fixed category: neither SQLite's own
    /// text (which can quote what the snapshot's schema supplies) nor the staging path joins the
    /// chain that `restore` and `offsite check` print (Astra R8-12).
    #[test]
    fn a_failed_rebuild_copy_reports_one_fixed_category() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let marker = "verify-copy-marker-8f21";
        let root = crate::private_fs::Tree(target.join(format!("backup-{marker}-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let db_path = root.0.join("chorus.db");
        let mut conn = db::open(&db_path).unwrap();
        db::migrate(&mut conn).unwrap();
        drop(conn);
        // the copy's destination is taken, so the copy cannot be made at all
        fs::write(db_path.with_extension("verify.db"), b"not this run's file").unwrap();
        let error = verify_rebuild(&db_path).unwrap_err();
        let text = format!("{error:#}");
        assert_eq!(text, "the rebuild verification copy failed", "{text}");
        assert!(!text.contains(marker), "the staging path reached the error: {text}");
    }

    #[test]
    fn restore_keeps_plaintext_private_under_a_readable_parent_and_preserves_competing_destination() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src_root =
            crate::private_fs::Tree(target.join(format!("backup-restore-src-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src_root.0).unwrap();
        let mut cfg = Config::default();
        cfg.server.data_dir = src_root.0.clone();
        let mut conn = db::open(&cfg.db_path()).unwrap();
        db::migrate(&mut conn).unwrap();
        drop(conn);
        let snapshot = create(&cfg, None).unwrap();

        #[cfg(windows)]
        let parent = crate::private_fs::windows::tests::shared_parent();
        #[cfg(not(windows))]
        let parent = {
            let dir =
                crate::private_fs::Tree(target.join(format!("backup-restore-pub-{:016x}", rand::random::<u64>())));
            fs::create_dir(&dir.0).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o755)).unwrap();
            }
            dir
        };

        // Preexisting competing destination must survive untouched.
        let competing = parent.0.join("competing");
        fs::create_dir(&competing).unwrap();
        let competing_id = crate::private_fs::EntryId::at(&competing).unwrap();
        assert!(restore(&snapshot, &competing).is_err());
        assert_eq!(crate::private_fs::EntryId::at(&competing), Some(competing_id));

        // A competing empty destination appearing just before publication must also survive.
        let late_competing = parent.0.join("late-competing");
        let mut late_id = None;
        let late_result = restore_with_hook(
            &snapshot,
            &late_competing,
            || {
                fs::create_dir(&late_competing).unwrap();
                late_id = crate::private_fs::EntryId::at(&late_competing);
            },
            crate::private_fs::sync_dir,
        );
        assert!(late_result.is_err());
        assert_eq!(crate::private_fs::EntryId::at(&late_competing), late_id);
        let leftovers = fs::read_dir(&parent.0)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("chorus-restore-"))
            .count();
        assert_eq!(leftovers, 0, "failed restore should clean up its own scratch");

        // Ordinary restore under a readable parent must protect plaintext from other OS users.
        let into = parent.0.join("restored");
        restore(&snapshot, &into).unwrap();
        #[cfg(windows)]
        {
            assert!(crate::private_fs::windows::tests::readable_by_authenticated_users(&parent.0));
            assert!(!crate::private_fs::windows::tests::readable_by_authenticated_users(&into));
            assert!(!crate::private_fs::windows::tests::readable_by_authenticated_users(&into.join("chorus.db")));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(fs::symlink_metadata(&into).unwrap().mode() & 0o777, 0o700);
            assert_eq!(fs::symlink_metadata(into.join("chorus.db")).unwrap().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn immutable_sqlite_uri_encodes_platform_paths_faithfully() {
        // Unix: backslashes stay literal bytes, never rewritten to slashes; non-UTF-8 bytes are
        // percent-encoded directly; Windows drive/UNC normalization is never applied.
        let with_backslash = unix_immutable_sqlite_uri(b"/tmp/a\\b/chorus.db").unwrap();
        let with_slash = unix_immutable_sqlite_uri(b"/tmp/a/b/chorus.db").unwrap();
        assert_ne!(with_backslash, with_slash);
        assert_eq!(with_backslash, "file:///tmp/a%5Cb/chorus.db?mode=ro&immutable=1");
        assert_eq!(with_slash, "file:///tmp/a/b/chorus.db?mode=ro&immutable=1");
        assert_eq!(
            unix_immutable_sqlite_uri(b"/tmp/parent-\xff/chorus.db").unwrap(),
            "file:///tmp/parent-%FF/chorus.db?mode=ro&immutable=1"
        );
        assert_eq!(
            unix_immutable_sqlite_uri(b"C:\\snap\\chorus.db").unwrap(),
            "file:C:%5Csnap%5Cchorus.db?mode=ro&immutable=1"
        );
        assert!(unix_immutable_sqlite_uri(b"/tmp/a\0b/chorus.db").is_none());

        // Windows: drive, UNC, verbatim prefix, and separator normalization apply only here.
        assert_eq!(
            windows_immutable_sqlite_uri(r"\\?\C:\dir#1\a%2\chorus.db").unwrap(),
            "file:///C:/dir%231/a%252/chorus.db?mode=ro&immutable=1"
        );
        // UNC: an empty authority and the share as a path. SQLite (built without
        // SQLITE_ALLOW_URI_AUTHORITY) refuses any authority other than `localhost`.
        assert_eq!(
            windows_immutable_sqlite_uri(r"\\?\UNC\server\share\chorus.db").unwrap(),
            "file:////server/share/chorus.db?mode=ro&immutable=1"
        );
        assert_eq!(
            windows_immutable_sqlite_uri(r"\\server\share\chorus.db").unwrap(),
            "file:////server/share/chorus.db?mode=ro&immutable=1"
        );

        // Live filesystem check with special URI characters (# and %) in the parent directory.
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("backup-uri#1%2-{:016x}", rand::random::<u64>())));
        let snapshot = root.0.join("snapshot");
        fs::create_dir_all(&snapshot).unwrap();
        let database = snapshot.join("chorus.db");
        let source = db::open(&root.0.join("live.db")).unwrap();
        source.execute_batch("CREATE TABLE blob (hash TEXT UNIQUE, size INTEGER, is_complete INTEGER)").unwrap();
        db::backup_to(&source, &database).unwrap();
        drop(source);
        let manifest = Manifest {
            format: 1,
            created_at_ms: 0,
            database_sha256: digest(&database).unwrap().0,
            blobs: Vec::<BlobEntry>::new(),
        };
        fs::write(snapshot.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
        // The inventory check the restore runs opens this path by the same URI.
        check_inventory(&database, &mut Vec::new()).unwrap();
    }

    /// SQLite must accept the share form the URI builder emits for a UNC path: a URI authority is
    /// refused outright ("invalid uri authority"), so the open has to get as far as the file system.
    #[cfg(windows)]
    #[test]
    fn sqlite_opens_the_uri_built_for_a_windows_share() {
        // An address, not a name (L7): the old builder emitted `file://127.0.0.1/...`, which SQLite
        // refuses as an authority, while the shipped one opens the (absent) share and fails at the
        // file system. `\\localhost\...` was accepted either way, so it could not tell them apart.
        let absent = Path::new(r"\\127.0.0.1\chorus-absent-share-7c1e\chorus.db");
        let error = open_immutable_readonly(absent).unwrap_err().to_string();
        assert!(!error.contains("authority"), "SQLite refused the URI itself: {error}");

        // Through the administrative share, when this account can reach it, the open succeeds.
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("backup-unc-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let database = root.0.join("chorus.db");
        Connection::open(&database).unwrap().execute_batch("CREATE TABLE t (x)").unwrap();
        let local = database.canonicalize().unwrap();
        let local = local.to_str().unwrap().trim_start_matches(r"\\?\");
        let share = format!(r"\\localhost\{}${}", &local[..1], &local[2..]);
        if fs::metadata(&share).is_ok() {
            let conn = open_immutable_readonly(Path::new(&share)).unwrap();
            assert_eq!(conn.query_row("SELECT count(*) FROM t", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        }
    }

    /// The rebuild check attaches the staged database by a lossless path: a lossy one would point
    /// SQLite at a different (new, empty) file under a non-UTF-8 destination parent.
    #[cfg(unix)]
    #[test]
    fn unix_restore_under_a_non_utf8_destination_parent() {
        use std::os::unix::ffi::OsStrExt;
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("backup-non-utf8-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let (_cfg, snapshot) = snapshot_with_one_attachment(&root.0);
        let parent = root.0.join(std::ffi::OsStr::from_bytes(b"restore-\xff-parent"));
        fs::create_dir(&parent).unwrap();
        let into = parent.join("restored");
        restore(&snapshot, &into).unwrap();
        assert_eq!(restored_blob_count(&into).unwrap(), 1);
    }

    /// The restore's inventory check opens the snapshot database by a lossless path: a lossy one
    /// would point SQLite at a different file under a non-UTF-8 parent (R8-10).
    #[cfg(unix)]
    #[test]
    fn unix_check_inventory_distinguishes_backslash_path_and_accepts_non_utf8_parent() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("backup-unix-uri-{:016x}", rand::random::<u64>())));
        fs::create_dir_all(&root.0).unwrap();

        // Two distinct Unix paths: `<root>/a\b/snapshot` (0 blobs) vs `<root>/a/b/snapshot` (1 blob).
        let slash_parent = root.0.join("a").join("b");
        let slash_snap = slash_parent.join("snapshot");
        fs::create_dir_all(&slash_snap).unwrap();
        let slash_db = slash_snap.join("chorus.db");
        let conn = Connection::open(&slash_db).unwrap();
        conn.execute_batch("CREATE TABLE blob (hash TEXT UNIQUE, size INTEGER, is_complete INTEGER)").unwrap();
        conn.execute("INSERT INTO blob VALUES (?1, 1, 1)", ["aa".repeat(32)]).unwrap();
        drop(conn);

        let backslash_parent = root.0.join(OsStr::from_bytes(b"a\\b"));
        let backslash_snap = backslash_parent.join("snapshot");
        fs::create_dir_all(&backslash_snap).unwrap();
        let backslash_db = backslash_snap.join("chorus.db");
        let conn = Connection::open(&backslash_db).unwrap();
        conn.execute_batch("CREATE TABLE blob (hash TEXT UNIQUE, size INTEGER, is_complete INTEGER)").unwrap();
        drop(conn);
        let manifest = Manifest {
            format: 1,
            created_at_ms: 0,
            database_sha256: digest(&backslash_db).unwrap().0,
            blobs: Vec::<BlobEntry>::new(),
        };
        fs::write(backslash_snap.join("manifest.json"), serde_json::to_vec(&manifest).unwrap()).unwrap();
        // If `\` were rewritten to `/`, SQLite would open `a/b/snapshot/chorus.db` (1 blob) and
        // reject the 0-blob manifest.
        let mut none: Vec<BlobEntry> = Vec::new();
        check_inventory(&backslash_db, &mut none).unwrap();
        assert!(
            check_inventory(&slash_db, &mut none).is_err(),
            "the distinguishing case: a database complete blob the manifest omits"
        );

        // Non-UTF-8 parent directory must also verify cleanly.
        let raw_parent = root.0.join(OsStr::from_bytes(b"non-utf8-\xff-parent"));
        let raw_snap = raw_parent.join("snapshot");
        fs::create_dir_all(&raw_snap).unwrap();
        let raw_db = raw_snap.join("chorus.db");
        let conn = Connection::open(&raw_db).unwrap();
        conn.execute_batch("CREATE TABLE blob (hash TEXT UNIQUE, size INTEGER, is_complete INTEGER)").unwrap();
        drop(conn);
        let raw_manifest = Manifest {
            format: 1,
            created_at_ms: 0,
            database_sha256: digest(&raw_db).unwrap().0,
            blobs: Vec::<BlobEntry>::new(),
        };
        fs::write(raw_snap.join("manifest.json"), serde_json::to_vec(&raw_manifest).unwrap()).unwrap();
        let mut none: Vec<BlobEntry> = Vec::new();
        check_inventory(&raw_db, &mut none).unwrap();
    }
}
