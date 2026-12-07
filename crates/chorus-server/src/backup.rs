//! Online SQLite snapshots, immutable blob copies, retention and non-overwriting restore.

use crate::private_fs::{self, Exclusive, HeldDir, PinnedDir, PoolLock, Shared};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{Read, Seek, Write};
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
    /// The history branch the snapshot's database is on ([`branch`]; round 7 item 2). A manifest an
    /// older build wrote has none, and its snapshot is on the branch its database names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) branch_id: Option<String>,
    /// The installation identity the snapshot's database belongs to (`server_meta.instance_id`). A
    /// manifest an older build wrote has none, and its snapshot uses the id stored in its database.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) instance_id: Option<String>,
    /// UTC time at capture, kept for compatibility and diagnostics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) captured_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capture_order: Option<CaptureOrder>,
}

fn digest(path: &Path) -> anyhow::Result<(String, u64)> {
    digest_reader(File::open(path).context("opening backup file")?).map_err(Into::into)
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

fn blob_path(root: &Path, hash: &str) -> anyhow::Result<PathBuf> {
    ensure!(crate::blobs::valid_hash(hash), "invalid blob hash in manifest");
    Ok(crate::blobs::sharded(root, hash))
}

// ─── what a snapshot contains, in one place ─────────────────────────────────
//
// D-443 (a): the local writer and restore, the download's blob count and the health size total
// must not each hard-code the layout. Everything below is that one answer:
// members are enumerated from the data-location registry (`data_locations::FILES`), and the count
// that is not a blob is derived from it too.

/// The blob pool: a sibling of the snapshot directory.
pub(crate) const BLOB_POOL: &str = "blobs";
const MANIFEST_NAME: &str = "manifest.json";
const DATABASE_NAME: &str = "chorus.db";

/// The marker a restore-checked snapshot carries: the SHA-256 of the exact manifest
/// [`check_restorable`] accepted for it (round 4, D-443 (a)). It holds a digest and nothing else,
/// so it is not user content and needs no data-location entry. [`write_marker`] is the only writer
/// and [`is_verified`] the only reader.
const VERIFIED: &str = "verified.json";

/// A marker is one digest: anything larger is not one this code wrote.
const MAX_MARKER_BYTES: u64 = 4096;

/// Private SQLite working copies for rotation, outside the configured backup pool.
pub(crate) const ROTATION_SCRATCH: &str = "chorus-rotation-";

/// What [`VERIFIED`] holds: the digest of the manifest the snapshot was checked for.
#[derive(Serialize, Deserialize)]
struct Verified {
    manifest_sha256: String,
}

/// A finished snapshot directory, opened with the restore's manifest bounds.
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

    pub(crate) fn database_path(&self) -> PathBuf {
        self.directory.join(DATABASE_NAME)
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
}

/// Does the registry say a snapshot takes this kind of location (`InBackup`, D-443 (b))? A backup,
/// a restore and everything that describes a snapshot ask here instead of assuming a database or a
/// file pool exists.
fn takes(kind: InBackup) -> bool {
    data_locations::FILES.iter().any(|loc| {
        matches!((&loc.backup, &kind), (InBackup::Database, InBackup::Database) | (InBackup::Blobs, InBackup::Blobs))
    })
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

/// Remove one snapshot directory, named `chorus-<stamp>-<hex>` directly inside `root`, without
/// resolving it: canonicalizing an alias would delete the directory it points at. Only a marked
/// backup directory and a published name are ever deleted (Astra R6-4). Its one production caller
/// is rotation's [`remove_doomed`], after [`may_delete`] said yes (round 6; `tests/choke_points.rs`).
///
/// The outbound move puts the directory in the recovery namespace before anything can unlink its
/// contents. An interruption leaves a name that fences pool cleanup even when the moved identity
/// or manifest is unknown. Only this pass has enough evidence to finish the retirement.
fn safe_remove_snapshot<'root>(
    claim: &'root PoolLock<Exclusive>,
    doomed: RotationSnapshot<'root>,
    keeper: &RotationSnapshot<'root>,
) -> anyhow::Result<()> {
    let root = claim.directory();
    doomed.require_linked(root)?;
    keeper.require_linked(root)?;
    ensure!(doomed.certified(root) && keeper.certified(root), "a rotation candidate's verification changed");
    let RotationSnapshot { name, dir, .. } = doomed;
    let id = dir.id()?;
    let recovery = format!("{RETIREMENT_RECOVERY}{name}");
    ensure!(!root.has_entry(&recovery)?, "the snapshot's recovery name is taken");

    #[cfg(windows)]
    let _identity = {
        let identity = dir.keep_identity_for_move()?;
        drop(dir); // The child denies delete sharing. The root and ancestors remain pinned.
        identity
    };
    ensure!(root.matches_child(&name, id)?, "the selected snapshot directory changed");
    #[cfg(all(test, unix))]
    AT_ROTATION_MOVE.with(|hook| {
        if let Some(armed) = hook.borrow().as_ref() {
            armed(root.display_path(), false);
        }
    });
    root.rename_no_replace(&name, &recovery)?;
    #[cfg(test)]
    if INTERRUPT_IN_ROTATION_DELETE.get() {
        panic!("interrupted while removing a rotated snapshot (test)");
    }
    #[cfg(all(test, unix))]
    AT_ROTATION_MOVE.with(|hook| {
        if let Some(armed) = hook.borrow().as_ref() {
            armed(root.display_path(), true);
        }
    });
    root.sync()?;
    // The native move uses names. A substituted source can leave the selected copy displaced
    // with unknown references. Keep the recovery entry in place to fence subsequent cleaners.
    ensure!(root.matches_child(&recovery, id)?, "the selected snapshot directory changed during its removal move");
    #[cfg(test)]
    AFTER_ROTATION_RENAME.with(|hook| {
        if let Some(armed) = hook.borrow().as_ref() {
            armed(&root.display_path().join(&recovery));
        }
    });
    #[cfg(windows)]
    let dir = root.child(&recovery)?;
    ensure!(dir.id()? == id && root.matches_child(&recovery, id)?, "the snapshot recovery directory was replaced");
    if let Err(error) = keeper.require_linked(root).and_then(|()| {
        ensure!(keeper.certified(root), "the retained snapshot's verification changed");
        Ok(())
    }) {
        #[cfg(windows)]
        drop(dir);
        // Keep the doomed snapshot published if its keeper disappeared after the move.
        ensure!(root.matches_child(&recovery, id)?, "the snapshot recovery directory was replaced");
        root.rename_no_replace(&recovery, &name)?;
        root.sync()?;
        return Err(error);
    }
    ensure!(root.matches_child(&recovery, id)?, "the snapshot recovery directory was replaced");
    dir.remove_flat_files()?;
    dir.sync()?;
    #[cfg(windows)]
    drop(dir);
    root.remove_empty_child(&recovery, id)?;
    root.sync()?;
    Ok(())
}

/// Remove one plain directory directly inside `root` whose name starts with `prefix`.
#[cfg(not(unix))]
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

/// Empty marker file recorded while a shared pool claim is still held whenever a backup attempt
/// fails or is discarded after it could have published pool blobs, so the last exiting shared writer
/// or next exclusive reclaim completes pool cleanup (Astra D7 final H4).
pub(crate) const RECLAIM_PENDING: &str = ".chorus-reclaim-pending";

/// What follows `chorus-` in a published snapshot's name: `YYYYMMDD-HHMMSS-` and 8 lowercase hex.
/// Only a name of this shape is ever listed, rotated or deleted (Astra R6-4).
pub(crate) fn is_stamp_suffix(rest: &str) -> bool {
    let bytes = rest.as_bytes();
    bytes.len() == 8 + 1 + 6 + 1 + 8
        && bytes[..8].iter().all(u8::is_ascii_digit)
        && bytes[8] == b'-'
        && bytes[9..15].iter().all(u8::is_ascii_digit)
        && bytes[15] == b'-'
        && bytes[16..].iter().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

/// A published snapshot: `chorus-<stamp>-<hex>`.
pub(crate) fn is_snapshot_name(name: &str) -> bool {
    name.strip_prefix("chorus-").is_some_and(is_stamp_suffix)
}

/// This build's writer stage. Older builds used one name for both writing and retirement.
pub(crate) fn is_unfinished_name(name: &str) -> bool {
    name.strip_prefix(UNFINISHED).is_some_and(is_snapshot_name)
}

const RETIREMENT_RECOVERY: &str = ".retiring-";
const LEGACY_UNFINISHED: &str = ".unfinished-";

/// Either an interrupted retirement or an older entry whose origin cannot be established.
pub(crate) fn is_retirement_recovery_name(name: &str) -> bool {
    [RETIREMENT_RECOVERY, LEGACY_UNFINISHED]
        .into_iter()
        .any(|prefix| name.strip_prefix(prefix).is_some_and(is_snapshot_name))
}

fn require_no_retirement_recovery(name: &str) -> anyhow::Result<()> {
    ensure!(!is_retirement_recovery_name(name), "backup pool cleanup is blocked by snapshot recovery: {name}");
    Ok(())
}

/// A pre-migration copy: `pre-migrate-<unix ms>.db`, the one file this code writes there.
fn is_pre_migration_name(name: &str) -> bool {
    name.strip_prefix("pre-migrate-")
        .and_then(|rest| rest.strip_suffix(".db"))
        .is_some_and(|stamp| !stamp.is_empty() && stamp.len() <= 20 && stamp.bytes().all(|b| b.is_ascii_digit()))
}

/// A pre-migration copy being written: `.unfinished-pre-migrate-<unix ms>.db`, renamed to
/// [`is_pre_migration_name`]'s name once it is whole (Astra R6-11).
fn is_unfinished_pre_migration_name(name: &str) -> bool {
    name.strip_prefix(UNFINISHED_PRE_MIGRATION)
        .and_then(|rest| rest.strip_suffix(".db"))
        .is_some_and(|stamp| !stamp.is_empty() && stamp.len() <= 20 && stamp.bytes().all(|b| b.is_ascii_digit()))
}

/// Is this a backup directory this code made and marked? Only a marked directory may have anything
/// in it deleted (Astra R6-4).
pub(crate) fn is_chorus_backup_dir(root: &Path) -> bool {
    root.join(MARKER).symlink_metadata().is_ok_and(|meta| meta.is_file())
}

/// Snapshots and the blob pool hold plaintext (D-424: other OS users are in scope). A backup
/// directory this creates is owner-only. An existing one is taken over - made owner-only, which on
/// Windows rewrites its ACL and what is inside - only when it is empty or Chorus marked it (Astra
/// R6-4). Anything else (a shared folder named with `--to`, or a project that happens to hold only a
/// `blobs/` directory or files with Chorus-like names) is refused with its permissions and contents
/// untouched. The shared pool is created owner-only, or made so when an older build left it readable,
/// and each snapshot directory is created owner-only. So neither the database nor a blob is readable
/// by another account, even under a readable `--to` parent.
fn pin_new_root(root: &Path) -> anyhow::Result<crate::private_fs::PinnedDir> {
    // Pin the nearest existing ancestor first, and create every component below it from that
    // identity's canonical path. A change to an intermediate alias in the configured spelling
    // between the check and the change (a symlink swapped for another) can then neither redirect
    // the marker or the pool nor chmod a directory Chorus did not mean (Astra R6-5).
    let absolute = std::path::absolute(root).context("the backup directory has no absolute name")?;
    let existing = absolute.ancestors().find(|a| a.symlink_metadata().is_ok()).context("no ancestor exists")?;
    let anchor = crate::private_fs::pin_trusted_dir(existing)?;
    #[cfg(all(test, unix))]
    BEFORE_PREPARE.with(|hook| {
        if let Some(armed) = hook.borrow().as_ref() {
            armed();
        }
    });
    let rest = absolute.strip_prefix(existing)?;
    #[cfg(unix)]
    {
        let mut pinned = anchor;
        for part in rest.components() {
            let std::path::Component::Normal(name) = part else {
                anyhow::bail!("the backup directory needs plain child components");
            };
            pinned = pinned.ensure_child(name).map_err(redacted("creating the backup directory failed"))?;
        }
        pinned.verify()?;
        Ok(pinned)
    }
    #[cfg(not(unix))]
    {
        let mut canonical = anchor.path().to_path_buf();
        for part in rest.components() {
            canonical.push(part);
            match crate::private_fs::create_private_dir(&canonical) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => anyhow::bail!("creating the backup directory failed"),
            }
        }
        crate::private_fs::pin_trusted_dir(&canonical)
    }
}

#[cfg(test)]
fn private_root(root: &Path) -> anyhow::Result<crate::private_fs::PinnedDir> {
    let pinned = pin_new_root(root)?;
    prepare_private_root(&pinned)?;
    if read_pool_id(pinned.directory())?.is_none() {
        write_pool_id(pinned.directory(), &random_pool_id())?;
    }
    Ok(pinned)
}

#[cfg(all(test, unix))]
thread_local! {
    /// Tests only: run between pinning the backup root's nearest existing ancestor and creating the
    /// components below it, to stand in for a swap of an intermediate alias exactly there.
    static BEFORE_PREPARE: std::cell::RefCell<Option<Box<dyn Fn()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    static BEFORE_LEGACY_EVIDENCE: std::cell::RefCell<Option<AfterStage>> =
        const { std::cell::RefCell::new(None) };
}

/// Arm (or disarm with `None`) what [`private_root`] runs after it pins the existing ancestor and
/// before it creates anything (Astra R6-5's determinism).
#[cfg(all(test, unix))]
fn before_prepare(f: Option<Box<dyn Fn()>>) {
    BEFORE_PREPARE.with(|hook| *hook.borrow_mut() = f);
}

fn prepare_private_root(pinned: &PinnedDir) -> anyhow::Result<()> {
    let root = pinned.directory();
    if !root.is_file(MARKER)? {
        // Only an empty directory or a directory Chorus marked can be adopted.
        ensure!(
            root.names()?.next().transpose()?.is_none(),
            "the backup directory already holds files Chorus did not make, so Chorus will not take it \
             over (its permissions were not changed); choose an empty or new directory"
        );
        match root.create_file(MARKER) {
            Ok(mut marker) => marker
                .write_all(b"Chorus backups: snapshots, their blob pool and pre-migration copies.\n")
                .and_then(|()| marker.sync_all())
                .map_err(redacted("marking the backup directory failed"))?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => anyhow::bail!("marking the backup directory failed"),
        }
    }
    root.make_private().map_err(redacted("the backup directory could not be made owner-only"))?;
    root.ensure_child(BLOB_POOL)?.make_private().map_err(redacted("the backup blob pool could not be made owner-only"))
}

/// A backup run's shared claim on a backup directory's pool, held until it is dropped. A purge's
/// pool phase must wait for a run that holds it rather than forget a purged copy (round 7 finding
/// 4); `tests/purge_stores.rs` holds one across a real purge.
#[doc(hidden)]
pub struct PoolShare {
    pinned: crate::private_fs::PinnedDir,
    id: String,
    claim: Option<PoolLock<Shared>>,
    reclaim: bool,
}

impl PoolShare {
    /// Model an alternate-destination writer that retries reclaim after releasing its claim.
    #[doc(hidden)]
    pub fn reclaim_on_release(mut self) -> Self {
        self.reclaim = true;
        self
    }
}

impl Drop for PoolShare {
    fn drop(&mut self) {
        self.claim = None;
        if self.reclaim && has_reclaim_pending(self.pinned.directory()) {
            let _ = reclaim_pool_in_status(&self.pinned, &self.id);
        }
    }
}

/// Hold the shared claim a backup run takes on the configured directory's pool until the value is
/// dropped. A test hook, like [`before_publish`]: nothing in the server calls it.
#[doc(hidden)]
pub fn hold_pool_share(cfg: &Config) -> anyhow::Result<PoolShare> {
    let conn = read_live_backup_db(cfg)?;
    let (pinned, id) = checked_pool_root(&cfg.backup_dir(), &conn)?;
    let claim = PoolLock::share(&pinned)?;
    verify_pool_id(&pinned, &id)?;
    Ok(PoolShare { pinned, id, claim: Some(claim), reclaim: false })
}

/// Complete the deletion barrier on the shard or its closest remaining parent. A retry can see
/// an entry already gone after a failed flush, so absence still needs a directory-entry barrier.
fn sync_pool_shard(dir: &HeldDir<'_>) -> std::io::Result<()> {
    #[cfg(test)]
    if let Some(res) = SYNC_POOL_SHARD.with(|c| c.borrow().as_ref().map(|f| f(dir))) {
        return res;
    }
    dir.sync_cleanup()
}

const INITIALIZED_POOL_PREFIX: &str = "backup_pool_initialized:";
pub(crate) const POOL_ID_FILE: &str = ".chorus-pool-id";
// Only installations created by a build that binds every destination can infer that an
// unbound path has never held a pool for this database.
const POOL_IDENTITY_TRACKING: &str = "backup_pool_identity_tracking";
const UNKNOWN_POOL: &str = "unknown";
const POOL_ENROLLMENT: &str = "backup_pool_enrollment:";
const POOL_ENTRY_PREFIX: &str = "backup_pool_entry:";
pub(crate) const POOL_ID_STAGE: &str = ".chorus-pool-id-stage-";
const POOL_ID_VERSION: &str = "v1:";

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PoolEnrollment {
    id: String,
    entry: private_fs::EntryId,
    paths: Vec<String>,
    empty: bool,
}

impl PoolEnrollment {
    fn verify(&self, pinned: &PinnedDir) -> anyhow::Result<()> {
        pinned.verify()?;
        ensure!(pinned.directory().id()? == self.entry, "the reserved backup pool directory was replaced");
        Ok(())
    }
}

fn pool_enrollment(conn: &Connection, paths: &[String]) -> anyhow::Result<Option<PoolEnrollment>> {
    let mut enrollment = None;
    for path in paths {
        if let Some(raw) = db::meta(conn, &format!("{POOL_ENROLLMENT}{path}"))? {
            let found: PoolEnrollment = serde_json::from_str(&raw)?;
            ensure!(valid_pool_id(&found.id), "the reserved backup pool identity is invalid");
            ensure!(
                enrollment.as_ref().is_none_or(|existing| existing == &found),
                "the backup pool has conflicting enrollment records"
            );
            enrollment = Some(found);
        }
    }
    Ok(enrollment)
}

fn reserve_pool_enrollment(
    tx: &Connection,
    pinned: &PinnedDir,
    paths: &[String],
    empty: bool,
) -> anyhow::Result<PoolEnrollment> {
    let enrollment =
        PoolEnrollment { id: random_pool_id(), entry: pinned.directory().id()?, paths: paths.to_vec(), empty };
    let record = serde_json::to_string(&enrollment)?;
    for path in paths {
        db::set_meta(tx, &format!("{POOL_ENROLLMENT}{path}"), &record)?;
    }
    Ok(enrollment)
}

fn verify_pool_entry(root: &HeldDir<'_>, conn: &Connection, id: &str) -> anyhow::Result<()> {
    if let Some(raw) = db::meta(conn, &format!("{POOL_ENTRY_PREFIX}{id}"))? {
        let expected: private_fs::EntryId = serde_json::from_str(&raw)?;
        ensure!(expected == root.id()?, "the enrolled backup pool directory was replaced");
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    static INTERRUPT_ENROLLMENT: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
}

fn enrollment_step(_step: &str) -> anyhow::Result<()> {
    #[cfg(test)]
    ensure!(INTERRUPT_ENROLLMENT.get() != _step, "injected pool enrollment stop at {_step}");
    Ok(())
}
const CONFIGURED_PURGE_POOL: &str = "backup_configured_purge_pool";

fn random_pool_id() -> String {
    format!("{:032x}", rand::random::<u128>())
}

fn valid_pool_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Compute a path-free `server_meta` key (`backup_pool_initialized:<sha256>`) identifying one
/// backup root path after resolving relative components and normalizing separators.
fn pool_identity_key(path: &Path) -> String {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut normalized = String::new();
    for comp in abs.components() {
        if !normalized.is_empty() && !normalized.ends_with('/') {
            normalized.push('/');
        }
        let s = comp.as_os_str().to_string_lossy();
        #[cfg(windows)]
        normalized.push_str(&s.to_ascii_lowercase().replace('\\', "/"));
        #[cfg(not(windows))]
        normalized.push_str(&s);
    }
    format!("{INITIALIZED_POOL_PREFIX}{:x}", Sha256::digest(normalized.as_bytes()))
}

fn read_pool_id(root: &HeldDir<'_>) -> anyhow::Result<Option<String>> {
    let Some(file) = private_fs::exists(root.read(POOL_ID_FILE))? else { return Ok(None) };
    let mut encoded = String::new();
    file.take((POOL_ID_VERSION.len() + 33) as u64).read_to_string(&mut encoded)?;
    let id = encoded.strip_prefix(POOL_ID_VERSION).unwrap_or(&encoded);
    ensure!(valid_pool_id(id), "the backup pool identity is invalid");
    Ok(Some(id.to_owned()))
}

fn write_pool_id(root: &HeldDir<'_>, id: &str) -> anyhow::Result<()> {
    let stage = format!("{POOL_ID_STAGE}{id}");
    if let Some(file) = private_fs::exists(root.read(&stage))? {
        let entry = private_fs::EntryId::of_handle(&file).context("could not identify the pool identity stage")?;
        ensure!(root.matches_file(&stage, entry)?, "the backup pool identity stage was replaced");
        drop(file);
        root.remove_file(&stage)?;
    }
    if let Some(existing) = read_pool_id(root)? {
        ensure!(existing == id, "a different pool identity is already published");
    } else {
        let mut file = root.create_file(&stage)?;
        file.write_all(POOL_ID_VERSION.as_bytes())?;
        enrollment_step("partial stage")?;
        file.write_all(id.as_bytes())?;
        file.sync_all()?;
        let entry = private_fs::EntryId::of_handle(&file).context("could not identify the pool identity stage")?;
        // The Windows private handle denies deletion until closed. Keep the entry's identity
        // and check it again on both sides of the no-replace publication.
        drop(file);
        enrollment_step("synced stage")?;
        root.publish_file_no_replace(&stage, POOL_ID_FILE, entry)?;
        ensure!(root.matches_file(POOL_ID_FILE, entry)?, "the pool identity changed during publication");
        enrollment_step("published marker")?;
    }
    root.sync()?;
    enrollment_step("synced marker")?;
    Ok(())
}

fn pool_path_keys(requested: &Path, pinned: &Path) -> Vec<String> {
    let requested = pool_identity_key(requested);
    let pinned = pool_identity_key(pinned);
    if requested == pinned { vec![requested] } else { vec![requested, pinned] }
}

fn same_pool_destination(first: &Path, second: &Path) -> bool {
    pool_identity_key(first) == pool_identity_key(second)
        || matches!((first.canonicalize(), second.canonicalize()), (Ok(first), Ok(second)) if first == second)
}

fn pool_bindings(conn: &Connection, keys: &[String]) -> anyhow::Result<Vec<String>> {
    keys.iter().filter_map(|key| db::meta(conn, key).transpose()).collect()
}

fn tracks_all_pools(conn: &Connection) -> anyhow::Result<bool> {
    Ok(db::meta(conn, POOL_IDENTITY_TRACKING)?.as_deref().is_some_and(|version| matches!(version, "1" | "2")))
}

fn pool_switch_error(previous: &Path) -> anyhow::Error {
    anyhow::anyhow!(
        "the previous backup pool at {} still has purge work; point backup.dir back at that pool until the purge work clears, then switch",
        previous.display()
    )
}

/// Check the selected destination before startup, migration capture or a CLI command can use it.
pub(crate) fn remember_configured_pool(cfg: &Config, conn: &Connection) -> anyhow::Result<()> {
    record_pool_bindings(conn, |tx| select_configured_pool(cfg, tx))
}

/// Select the configured destination under a SQLite writer reservation. The purge commit also
/// calls this in its own transaction so selection cannot race creating new hash-only debt.
pub(crate) fn select_configured_pool(cfg: &Config, tx: &Connection) -> anyhow::Result<()> {
    let requested = std::path::absolute(cfg.backup_dir())?;
    let previous = db::meta(tx, CONFIGURED_PURGE_POOL)?;
    if let Some(previous) = previous.as_deref()
        && same_pool_destination(Path::new(previous), &requested)
    {
        return Ok(());
    }
    if crate::purge::has_pool_work(tx)? {
        if let Some(previous) = previous {
            return Err(pool_switch_error(Path::new(&previous)));
        }
        // An earlier D7 build only recorded path-to-ID bindings. Adopt its configuration only
        // when any known binding identifies a single pool and the requested path is bound to it.
        let mut bindings = tx.prepare(
            "SELECT DISTINCT value FROM server_meta WHERE key > ?1 AND key < 'backup_pool_initialized;' LIMIT 2",
        )?;
        let ids: Vec<String> =
            bindings.query_map([INITIALIZED_POOL_PREFIX], |row| row.get(0))?.collect::<Result<_, _>>()?;
        if !ids.is_empty() {
            let canonical = requested.canonicalize().unwrap_or_else(|_| requested.clone());
            let requested_ids = pool_bindings(tx, &pool_path_keys(&requested, &canonical))?;
            ensure!(
                ids.len() == 1 && requested_ids.contains(&ids[0]),
                "the previous backup pool for pending purge work could not be identified; preserve the pools and confirm which one the purge used before switching backup.dir"
            );
        }
    }
    db::set_meta(tx, CONFIGURED_PURGE_POOL, requested.to_str().context("backup.dir must be a UTF-8 path")?)
}

/// A background retry never selects a destination. Use the stored spelling so that a new alias
/// cannot redirect a retry between checking the configuration and opening the pool.
pub(crate) fn selected_purge_pool(cfg: &Config, conn: &Connection) -> anyhow::Result<PathBuf> {
    let path = db::meta(conn, CONFIGURED_PURGE_POOL)?.context("the backup pool for purge has not been selected")?;
    let path = PathBuf::from(path);
    ensure!(
        same_pool_destination(&path, &cfg.backup_dir()),
        "the running configuration no longer names the selected backup pool; its purge work stays queued"
    );
    Ok(path)
}

pub(crate) fn purge_pool_is_selected(conn: &Connection, path: &Path) -> anyhow::Result<bool> {
    Ok(db::meta(conn, CONFIGURED_PURGE_POOL)?.is_some_and(|selected| Path::new(&selected) == path))
}

/// Read only durable evidence, under the purge's writer reservation. A known pool remains
/// the origin even while its volume is absent. An unresolved path cannot acquire an origin
/// just because a future backup enrolls there.
pub(crate) fn purge_pool_origin(conn: &Connection, path: &Path) -> anyhow::Result<String> {
    let key = pool_identity_key(path);
    if let Some(id) = db::meta(conn, &key)?.filter(|id| valid_pool_id(id)) {
        return Ok(format!("id.{id}"));
    }
    if let Some(enrollment) = pool_enrollment(conn, std::slice::from_ref(&key))? {
        return Ok(format!("id.{}", enrollment.id));
    }
    let any_binding: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM server_meta WHERE key > ?1 AND key < 'backup_pool_initialized;')",
        [INITIALIZED_POOL_PREFIX],
        |row| row.get(0),
    )?;
    let kind = if !any_binding && db::meta(conn, POOL_IDENTITY_TRACKING)?.as_deref() == Some("2") {
        "unused"
    } else {
        "unresolved"
    };
    Ok(format!("{kind}.{}", key.trim_start_matches(INITIALIZED_POOL_PREFIX)))
}

/// A fresh database tracks every pool it opens. On an upgrade, an unavailable configured
/// destination is ambiguous until the original marked pool can be identified.
pub(crate) fn register_configured_pool(cfg: &Config, conn: &Connection, fresh: bool) -> anyhow::Result<()> {
    if fresh {
        record_pool_bindings(conn, |tx| db::set_meta(tx, POOL_IDENTITY_TRACKING, "2"))?;
    }
    let requested = cfg.backup_dir();
    let key = pool_identity_key(&requested);
    if pool_enrollment(conn, std::slice::from_ref(&key))?.is_some() {
        open_pool_root(cfg, &requested, conn, false)?;
        return Ok(());
    }
    let binding = db::meta(conn, &key)?;
    if binding.as_deref().is_some_and(valid_pool_id) {
        // A missing or substituted mount does not stop a server that can still open its data.
        return Ok(());
    }
    if is_chorus_backup_dir(&requested) {
        if let Ok(pinned) = crate::private_fs::pin_trusted_dir(&requested) {
            let keys = pool_path_keys(&requested, pinned.path());
            if let Ok(proof) = collect_pool_evidence(cfg, &pinned, conn, &keys)
                && validate_pool_binding(&pinned, conn, &keys, false, proof.as_ref()).is_ok()
            {
                open_pinned_pool_root(&requested, conn, pinned, keys, false, proof.as_ref())?;
                return Ok(());
            }
        }
        tracing::warn!("the configured backup pool could not be identified during startup");
    }
    if binding.is_none() && !tracks_all_pools(conn)? {
        record_pool_bindings(conn, |tx| db::set_meta(tx, &key, UNKNOWN_POOL))?;
    }
    Ok(())
}

fn legacy_pool_evidence(root: &HeldDir<'_>, live: Option<&str>, work: &Path) -> anyhow::Result<bool> {
    let Some(live) = live else { return Ok(false) };
    let work = private_fs::pin_trusted_dir(work)?;
    ensure!(!work.path().starts_with(root.display_path()), "legacy verification needs private work outside the pool");
    #[cfg(test)]
    BEFORE_LEGACY_EVIDENCE.with(|hook| {
        if let Some(armed) = hook.borrow().as_ref() {
            armed(root.display_path());
        }
    });
    for name in root.names()? {
        let name = name?;
        let Some(text) = name.to_str() else { continue };
        if is_snapshot_name(text) {
            let Ok(snapshot) = root.child(&name) else { continue };
            let Ok((manifest, _)) = parse_manifest(snapshot.read(MANIFEST_NAME), snapshot.display_path()) else {
                continue;
            };
            let Ok(database) = snapshot.read(DATABASE_NAME) else { continue };
            let lineage = read_held_database(&database, &work, |db| manifest_lineage(&manifest, db));
            if lineage.is_some_and(|lineage| lineage.instance_id == live) {
                return Ok(true);
            }
        } else if is_pre_migration_name(text)
            && let Ok(database) = root.read(&name)
            && rollback_instance_from_held(&database, &work).as_deref() == Some(live)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn verify_pool_id(pinned: &crate::private_fs::PinnedDir, expected: &str) -> anyhow::Result<()> {
    pinned.verify()?;
    verify_held_pool_id(pinned.directory(), expected)
}

fn verify_held_pool_id(root: &HeldDir<'_>, expected: &str) -> anyhow::Result<()> {
    ensure!(
        root.is_file(MARKER)? && read_pool_id(root)?.as_deref() == Some(expected),
        "the configured backup pool is unavailable or its identity changed"
    );
    Ok(())
}

struct LegacyPoolEvidence {
    installation: Option<String>,
    entry: private_fs::EntryId,
}

fn collect_pool_evidence(
    cfg: &Config,
    pinned: &PinnedDir,
    conn: &Connection,
    keys: &[String],
) -> anyhow::Result<Option<LegacyPoolEvidence>> {
    let bindings = pool_bindings(conn, keys)?;
    if bindings.is_empty() || bindings.iter().any(|id| valid_pool_id(id)) || !pinned.directory().is_file(MARKER)? {
        return Ok(None);
    }
    let entry = pinned.directory().id()?;
    let installation = instance(conn)?;
    if !legacy_pool_evidence(pinned.directory(), installation.as_deref(), &cfg.server.data_dir)? {
        return Ok(None);
    }
    pinned.verify()?;
    Ok(Some(LegacyPoolEvidence { installation, entry }))
}

/// Check all known spellings of the path before preparing the directory or recording its identity.
fn validate_pool_binding(
    pinned: &crate::private_fs::PinnedDir,
    conn: &Connection,
    keys: &[String],
    permit_new: bool,
    evidence: Option<&LegacyPoolEvidence>,
) -> anyhow::Result<Option<String>> {
    pinned.verify()?;
    let marked = pinned.directory().is_file(MARKER)?;
    let existing_id = read_pool_id(pinned.directory())?;
    let bindings = pool_bindings(conn, keys)?;
    let bound = bindings.iter().find(|id| valid_pool_id(id));
    ensure!(
        bindings.iter().filter(|id| valid_pool_id(id)).all(|id| marked && existing_id.as_ref() == Some(id)),
        "the configured backup pool is unavailable or its identity changed"
    );
    let uncertain = bindings.iter().any(|id| !valid_pool_id(id));
    if uncertain && bound.is_none() {
        let identified = match evidence {
            Some(evidence) if marked => {
                pinned.directory().id()? == evidence.entry && instance(conn)? == evidence.installation
            }
            _ => false,
        };
        ensure!(identified, "the previous backup pool has not been identified");
    }
    ensure!(marked || (permit_new && existing_id.is_none()), "the previous backup pool is unavailable");
    if let Some(id) = &existing_id {
        verify_pool_entry(pinned.directory(), conn, id)?;
    }
    pinned.verify()?;
    Ok(existing_id)
}

/// Bind names only after checking the exact root being opened. A positively known pool can never
/// be replaced by initializing an empty mountpoint. Legacy uncertainty needs installation evidence.
pub(crate) fn open_pool_root(
    cfg: &Config,
    requested: &Path,
    conn: &Connection,
    explicit_new_root: bool,
) -> anyhow::Result<(crate::private_fs::PinnedDir, String)> {
    let requested_key = pool_identity_key(requested);
    let previously_reserved = pool_enrollment(conn, std::slice::from_ref(&requested_key))?.is_some();
    let permit_new = db::meta(conn, &requested_key)?.is_none() && (explicit_new_root || tracks_all_pools(conn)?);
    let pinned = if permit_new && !previously_reserved {
        pin_new_root(requested)?
    } else {
        crate::private_fs::pin_trusted_dir(requested)?
    };
    let keys = pool_path_keys(requested, pinned.path());
    let evidence = collect_pool_evidence(cfg, &pinned, conn, &keys)?;
    open_pinned_pool_root(requested, conn, pinned, keys, permit_new, evidence.as_ref())
}

fn open_pinned_pool_root(
    requested: &Path,
    conn: &Connection,
    pinned: PinnedDir,
    mut keys: Vec<String>,
    permit_new: bool,
    evidence: Option<&LegacyPoolEvidence>,
) -> anyhow::Result<(PinnedDir, String)> {
    let root = pinned.directory();
    let reserved = pool_enrollment(conn, &keys)?;
    if let Some(enrollment) = &reserved {
        enrollment.verify(&pinned)?;
    } else {
        validate_pool_binding(&pinned, conn, &keys, permit_new, evidence)?;
    }

    if !root.is_file(MARKER)? {
        // Decide the empty-root admission before adding protocol files. Its durable intent
        // survives a stop before the directory marker or the capture lock exists.
        let enrollment = record_pool_bindings(conn, |tx| {
            if let Some(enrollment) = pool_enrollment(tx, &keys)? {
                enrollment.verify(&pinned)?;
                ensure!(enrollment.empty, "the admitted legacy backup directory lost its marker");
                return Ok(enrollment);
            }
            validate_pool_binding(&pinned, tx, &keys, permit_new, evidence)?;
            ensure!(
                root.names()?.next().transpose()?.is_none(),
                "the backup directory already holds files Chorus did not make; choose an empty or new directory"
            );
            for path in [requested, pinned.path()] {
                crate::purge::acknowledge_unused_at_admission(tx, &purge_pool_origin(tx, path)?)?;
            }
            reserve_pool_enrollment(tx, &pinned, &keys, true)
        })?;
        enrollment_step("reserved root")?;
        enrollment.verify(&pinned)?;
        prepare_private_root(&pinned)?;
    }

    // Acquire the capture claim before a writer reservation. Publication, including file sync,
    // runs outside the SQLite writer reservation but under this root's capture claim.
    let _enrollment_lock = crate::private_fs::CaptureLock::acquire(&pinned)?;
    let enrollment = match pool_enrollment(conn, &keys)? {
        Some(enrollment) => Some(enrollment),
        None if read_pool_id(root)?.is_none() => Some(record_pool_bindings(conn, |tx| {
            validate_pool_binding(&pinned, tx, &keys, permit_new, evidence)?;
            reserve_pool_enrollment(tx, &pinned, &keys, false)
        })?),
        None => None,
    };
    if let Some(enrollment) = &enrollment {
        enrollment.verify(&pinned)?;
        enrollment_step("reserved marker")?;
        write_pool_id(root, &enrollment.id)?;
        for key in &enrollment.paths {
            if !keys.contains(key) {
                keys.push(key.clone());
            }
        }
    }
    let id = record_pool_bindings(conn, |tx| {
        ensure!(pool_enrollment(tx, &keys)? == enrollment, "the backup pool enrollment changed");
        let id = validate_pool_binding(&pinned, tx, &keys, permit_new, evidence)?
            .context("the backup pool identity was not published")?;
        verify_pool_id(&pinned, &id)?;
        if let Some(enrollment) = &enrollment {
            enrollment.verify(&pinned)?;
            ensure!(id == enrollment.id, "the published backup pool identity differs from its reservation");
            db::set_meta(tx, &format!("{POOL_ENTRY_PREFIX}{id}"), &serde_json::to_string(&enrollment.entry)?)?;
            for path in &enrollment.paths {
                tx.execute("DELETE FROM server_meta WHERE key = ?1", [format!("{POOL_ENROLLMENT}{path}")])?;
            }
        }
        for key in keys {
            if db::meta(tx, &key)?.as_deref() != Some(id.as_str()) {
                db::set_meta(tx, &key, &id)?;
            }
        }
        enrollment_step("before binding commit")?;
        Ok(id)
    })?;
    enrollment_step("after binding commit")?;
    prepare_private_root(&pinned)?;
    verify_pool_id(&pinned, &id)?;
    Ok((pinned, id))
}

/// A committed binding must survive independently of the backup volume before any content is
/// written there. SQLite's normal WAL setting does not fsync on each commit.
pub(crate) fn record_pool_bindings<T>(
    conn: &Connection,
    write: impl FnOnce(&Connection) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let previous: u32 = conn.pragma_query_value(None, "synchronous", |row| row.get(0))?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    let result = (|| -> anyhow::Result<T> {
        let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        #[cfg(test)]
        let _timing = crate::backup_resource_probe::Held::new(crate::backup_resource_probe::Lock::BindingWriter);
        let value = write(&tx)?;
        tx.commit()?;
        Ok(value)
    })();
    let reset = conn.pragma_update(None, "synchronous", previous);
    let value = result?;
    reset?;
    Ok(value)
}

fn checked_pool_root(requested: &Path, conn: &Connection) -> anyhow::Result<(crate::private_fs::PinnedDir, String)> {
    let pinned = crate::private_fs::pin_trusted_dir(requested)?;
    let keys = pool_path_keys(requested, pinned.path());
    let bindings = pool_bindings(conn, &keys)?;
    let id = bindings.iter().find(|id| valid_pool_id(id)).context("the configured backup pool is unproven")?;
    ensure!(bindings.iter().all(|binding| binding == id), "the configured backup pool has conflicting bindings");
    verify_pool_id(&pinned, id)?;
    verify_pool_entry(pinned.directory(), conn, id)?;
    Ok((pinned, id.clone()))
}

/// Whether a purge retry must warn about the pool again. The minute drain runs the pass every
/// 60 s; a fence that stays in place must not repeat the same warning every minute (round 14b L2).
#[derive(Default)]
struct PoolWarning {
    last: Option<String>,
}

impl PoolWarning {
    /// True once per distinct cause, and again after a pass that could prove the pool (`None`).
    fn is_new(&mut self, cause: Option<&str>) -> bool {
        let cause = cause.map(str::to_owned);
        if self.last == cause {
            return false;
        }
        self.last = cause;
        true
    }
}

static POOL_WARNING: std::sync::Mutex<PoolWarning> = std::sync::Mutex::new(PoolWarning { last: None });

/// The one place the retry asks whether its warning is new. A poisoned lock warns rather than
/// swallowing the cause.
fn note_pool_warning(cause: Option<&str>) -> bool {
    POOL_WARNING.lock().map(|mut warning| warning.is_new(cause)).unwrap_or(true)
}

/// Return only hashes whose pool cleanup is complete and durable. A referenced canonical file
/// stays, but siblings still owe cleanup and a barrier. A busy pool proves neither.
pub(crate) fn drop_purged_pool_blobs(
    configured: &Path,
    conn: &Connection,
    origin: &str,
    hashes: &[String],
) -> Vec<String> {
    match purge_pool_batch(configured, conn, origin, hashes) {
        Ok(settled) => {
            note_pool_warning(None);
            settled
        }
        Err(error) => {
            let cause = format!("{error:#}");
            if note_pool_warning(Some(&cause)) {
                tracing::warn!(error = %cause, "purge: the backup pool could not be proved; its owed copies stay queued");
            }
            Vec::new()
        }
    }
}

fn purge_pool_batch(
    configured: &Path,
    conn: &Connection,
    origin: &str,
    hashes: &[String],
) -> anyhow::Result<Vec<String>> {
    if origin.starts_with("unused.") {
        let pinned = private_fs::pin_trusted_dir(configured)?;
        let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        ensure!(
            purge_pool_origin(&tx, configured)? == origin && pinned.directory().names()?.next().transpose()?.is_none(),
            "the unused origin could not be confirmed"
        );
        pinned.verify_location(configured)?;
        tx.commit()?;
        return Ok(hashes.to_vec());
    }
    let expected = origin.strip_prefix("id.").context("the origin of the owed pool copies is unproven")?;
    let (pinned, id) = checked_pool_root(configured, conn)?;
    ensure!(id == expected, "the configured pool does not own these cleanup tickets");
    let Some(claim) = exclusive_pool_claim(&pinned)? else {
        tracing::warn!("purge: the backup pool is busy; its owed copies stay queued");
        return Ok(Vec::new());
    };
    verify_pool_id(claim.root(), &id)?;
    let durable = purge_pool_held(&claim, hashes)?;
    verify_pool_id(claim.root(), &id)?;
    claim.root().verify_location(configured)?;
    Ok(durable)
}

fn purge_pool_held(claim: &PoolLock<Exclusive>, hashes: &[String]) -> anyhow::Result<Vec<String>> {
    let referenced = pool_references(claim)?;
    let root = claim.directory();
    let pool = root.child(BLOB_POOL)?;
    let mut groups = std::collections::BTreeMap::<&str, std::collections::BTreeMap<&str, Vec<&str>>>::new();
    for hash in hashes.iter().filter(|hash| crate::blobs::valid_hash(hash)) {
        let (first, second) = crate::blobs::blob_shards(hash);
        groups.entry(first).or_default().entry(second).or_default().push(hash);
    }
    let mut durable = Vec::new();
    for (first, shards) in groups {
        let first = private_fs::exists(pool.child(first))?;
        let mut first_durable = Vec::new();
        for (second, hashes) in shards {
            let shard = first.as_ref().map(|dir| private_fs::exists(dir.child(second))).transpose()?.flatten();
            let mut shard_durable = Vec::new();
            for hash in hashes {
                if let Some(shard) = &shard
                    && let Err(error) = clean_pool_hash(shard, hash, referenced.contains(hash))
                {
                    tracing::warn!(kind = ?error.kind(), "purge: an attachment's backup pool cleanup will be retried");
                    continue;
                }
                shard_durable.push(hash.to_owned());
            }
            if shard.as_ref().is_none_or(pool_barrier_confirmed) {
                first_durable.extend(shard_durable);
            }
        }
        // A missing shard still owes a barrier in its nearest surviving parent.
        if !first_durable.is_empty() && first.as_ref().is_none_or(pool_barrier_confirmed) {
            durable.extend(first_durable);
        }
    }
    if !durable.is_empty() && !(pool_barrier_confirmed(&pool) && pool_barrier_confirmed(root)) {
        durable.clear();
    }
    Ok(durable)
}

fn pool_barrier_confirmed(dir: &HeldDir<'_>) -> bool {
    match sync_pool_shard(dir) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(
                kind = ?error.kind(),
                "purge: the backup pool durability barrier is unconfirmed; its owed copies stay queued"
            );
            false
        }
    }
}

fn is_hash_sibling_name(name: &str, hash: &str) -> bool {
    name.strip_prefix(hash).is_some_and(|rest| rest.starts_with(".part-") || rest.starts_with(".bad-"))
}

fn has_pool_digest(shard: &HeldDir<'_>, name: impl AsRef<std::ffi::OsStr>, expected: &str) -> std::io::Result<bool> {
    match private_fs::exists(shard.read(name))? {
        Some(file) => Ok(digest_reader(file)?.0 == expected),
        None => Ok(false),
    }
}

/// An earlier build could move the only good canonical file to a sibling. Preserve siblings
/// until a referenced hash is readable at its canonical name, recovering verified bytes first.
fn clean_pool_entries(
    shard: &HeldDir<'_>,
    hash: &str,
    referenced: bool,
    siblings: &[OsString],
) -> std::io::Result<usize> {
    let mut removed = 0;
    if !referenced {
        removed += usize::from(shard.remove_file(hash)?);
    } else if !siblings.is_empty() && !has_pool_digest(shard, hash, hash)? {
        let mut recovered = false;
        for sibling in siblings {
            let Some(mut file) = private_fs::exists(shard.open_existing_for_sync(sibling))? else { continue };
            if digest_reader(&mut file)?.0 == hash {
                file.sync_all()?;
                drop(file);
                shard.replace_file(sibling, hash)?;
                recovered = true;
                break;
            }
        }
        if !recovered {
            return Err(std::io::Error::other("a retained snapshot still needs a recoverable backup attachment"));
        }
    }
    for sibling in siblings {
        removed += usize::from(shard.remove_file(sibling)?);
    }
    Ok(removed)
}

fn clean_pool_hash(shard: &HeldDir<'_>, hash: &str, referenced: bool) -> std::io::Result<usize> {
    let mut siblings = Vec::new();
    for name in shard.names()? {
        let name = name?;
        if name.to_str().is_some_and(|name| is_hash_sibling_name(name, hash)) {
            siblings.push(name);
        }
    }
    clean_pool_entries(shard, hash, referenced, &siblings)
}

thread_local! {
    /// Round 6 item 2's instrument, per thread (the tests run in parallel): how many exclusive pool
    /// claims were asked for and how many keep sets [`pool_references`] built on this thread.
    static POOL_WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// Tests only (`tests/purge_stores.rs` is an integration test, so this is in every build): the
/// exclusive pool claims asked for and the keep sets built on this thread since the last call, which
/// resets both. A queue drain must pay for one of each per batch, not one per owed hash.
#[doc(hidden)]
pub fn take_pool_work_counts() -> (usize, usize) {
    POOL_WORK.with(|counts| counts.replace((0, 0)))
}

/// How long a purge waits for a backup run to stop copying into the shared pool before it leaves the
/// file to the next rotation's reclaim (round 7 finding 4).
const POOL_WAIT: Duration = Duration::from_secs(2);

/// The pool's exclusive claim, asked again for up to [`POOL_WAIT`]: a run copying into the pool holds
/// the shared claim only for that copy, so the purge usually gets it in a moment.
fn exclusive_pool_claim(root: &PinnedDir) -> std::io::Result<Option<PoolLock<Exclusive>>> {
    POOL_WORK.with(|counts| counts.set((counts.get().0 + 1, counts.get().1)));
    let started = std::time::Instant::now();
    loop {
        if let Some(claim) = PoolLock::try_exclusive(root)? {
            return Ok(Some(claim));
        }
        if started.elapsed() >= POOL_WAIT {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The pool's shared claim. On Unix this blocks cleanly on `flock(LockShared)` so a long
/// exclusive rotation or reclaim does not time out a concurrent backup; on Windows, where a
/// share-mode open cannot block, it retries [`PoolLock::try_share`] for up to [`POOL_WAIT`].
fn share_pool_claim(root: &PinnedDir) -> std::io::Result<PoolLock<Shared>> {
    #[cfg(unix)]
    {
        PoolLock::share(root)
    }
    #[cfg(not(unix))]
    {
        let started = std::time::Instant::now();
        loop {
            if let Some(claim) = PoolLock::try_share(root)? {
                return Ok(claim);
            }
            if started.elapsed() >= POOL_WAIT {
                return Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, "the backup pool is busy"));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Every hash a complete snapshot directory on disk names: what a pool file has to stay for because
/// a restore could still need it (round 5 rule 1, D-466). This answers the *protecting* question,
/// not the *is it good* one: it reads every complete snapshot - verified, unverified, published by
/// an older build, and one whose restore check failed - because a pool file one of them names is
/// the only copy that snapshot has. The marker answers only whether a snapshot counts (health,
/// scheduling, what rotation may delete); it never decides whether a snapshot's bytes may go.
/// Rotation removes a snapshot directory, and only after a verified newer one exists, so a snapshot
/// still listed here is one a restore can take. The one builder of the keep set: every caller below
/// uses it and nothing re-derives it.
///
/// Fails closed on any directory-read error, on any I/O error opening or reading `manifest.json`
/// (other than `NotFound` on an unmarked directory), on any manifest exceeding `manifest_limits`, or
/// on *any* error when `VERIFIED` exists. Only an unmarked directory whose `manifest.json` is absent
/// or truncated/unparseable JSON is skipped among published names (an older build's interrupted
/// write). A parked retirement or legacy unfinished entry may be the only copy of an attachment.
/// Its identity and references cannot be established from its marker or manifest alone.
fn pool_references(claim: &PoolLock<Exclusive>) -> anyhow::Result<HashSet<String>> {
    POOL_WORK.with(|counts| counts.set((counts.get().0, counts.get().1 + 1)));
    let root = claim.directory();
    let mut referenced = HashSet::new();
    for name in root.names()? {
        let name = name?;
        let Some(name) = name.to_str() else { continue };
        require_no_retirement_recovery(name)?;
        if !is_snapshot_name(name) || !root.is_dir(name)? {
            continue;
        }
        let Some(snapshot) = private_fs::exists(root.child(name))? else { continue };
        let has_marker = snapshot.has_entry(VERIFIED)?;
        match parse_manifest(snapshot.read(MANIFEST_NAME), snapshot.display_path()) {
            Ok((manifest, _)) => referenced.extend(manifest.blobs.into_iter().map(|blob| blob.hash)),
            Err(ManifestError::NotFound(_) | ManifestError::Invalid(_)) if !has_marker => continue,
            Err(error) => return Err(error.into_anyhow()),
        }
    }
    #[cfg(test)]
    AFTER_POOL_REFERENCES.with(|hook| {
        if let Some(hook) = hook.borrow().as_ref() {
            hook();
        }
    });
    Ok(referenced)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReclaimOutcome {
    Completed(usize),
    Unconfirmed(usize),
    Busy,
}

fn has_reclaim_pending(root: &HeldDir<'_>) -> bool {
    root.is_file(RECLAIM_PENDING).unwrap_or(false)
}

fn mark_reclaim_pending(root: &HeldDir<'_>) -> anyhow::Result<()> {
    root.open_or_create(RECLAIM_PENDING, 7)?.sync_all()?;
    root.sync()?;
    Ok(())
}

fn clear_reclaim_pending(root: &HeldDir<'_>) -> anyhow::Result<()> {
    root.remove_file(RECLAIM_PENDING)?;
    if let Err(error) = sync_pool_shard(root) {
        // A later visit also sweeps when rearming fails.
        mark_reclaim_pending(root)?;
        return Err(error.into());
    }
    Ok(())
}

fn reclaim_pool_in_status(pinned: &crate::private_fs::PinnedDir, id: &str) -> anyhow::Result<ReclaimOutcome> {
    let Some(claim) = PoolLock::try_exclusive(pinned)? else {
        return Ok(ReclaimOutcome::Busy);
    };
    verify_pool_id(pinned, id)?;
    reclaim_pool_held(&claim)
}

/// Reclaim a marked backup directory's pool: remove a file no complete snapshot names, and the
/// `part-`/`bad-` files a run leaves beside one. Only a plain file named as the pool names them is
/// touched, and only while no backup holds the pool (Astra R6-7). The keep set is
/// [`pool_references`]'s - every complete snapshot, whether or not its marker makes it count.
fn reclaim_pool_in(pinned: &crate::private_fs::PinnedDir, id: &str) -> anyhow::Result<usize> {
    Ok(match reclaim_pool_in_status(pinned, id)? {
        ReclaimOutcome::Completed(removed) | ReclaimOutcome::Unconfirmed(removed) => removed,
        ReclaimOutcome::Busy => 0,
    })
}

/// [`reclaim_pool_in`] for a caller that already holds the pool's exclusive claim (rotation holds it
/// for its whole pass, round 6). The claim is taken by the caller because a second claim from the
/// same process would refuse itself.
fn reclaim_pool_held(claim: &PoolLock<Exclusive>) -> anyhow::Result<ReclaimOutcome> {
    let root = claim.directory();
    mark_reclaim_pending(root)?;
    let referenced = pool_references(claim)?;
    let pool = root.child(BLOB_POOL)?;
    let mut removed = 0;
    let mut confirmed = true;
    for first_name in pool.names()? {
        let first_name = first_name?;
        if !is_pool_shard_name(&first_name) {
            continue;
        }
        let first = pool.child(&first_name)?;
        for second_name in first.names()? {
            let second_name = second_name?;
            if !is_pool_shard_name(&second_name) {
                continue;
            }
            let shard = first.child(&second_name)?;
            let mut entries = std::collections::BTreeMap::<String, Vec<OsString>>::new();
            for name in shard.names()? {
                let name = name?;
                let Some(text) = name.to_str() else { continue };
                let Some(hash) = text.get(..64).filter(|hash| crate::blobs::valid_hash(hash)) else { continue };
                if text == hash || is_hash_sibling_name(text, hash) {
                    let siblings = entries.entry(hash.to_owned()).or_default();
                    if text != hash {
                        siblings.push(name);
                    }
                }
            }
            for (hash, siblings) in entries {
                let (expected_first, expected_second) = crate::blobs::blob_shards(&hash);
                ensure!(
                    first_name == expected_first && second_name == expected_second,
                    "a backup pool entry is in the wrong shard"
                );
                removed += clean_pool_entries(&shard, &hash, referenced.contains(&hash), &siblings)?;
            }
            // A previous pass may have unlinked a file before the barrier failed.
            confirmed &= reclaim_barrier(&shard)?;
        }
        confirmed &= reclaim_barrier(&first)?;
    }
    confirmed &= reclaim_barrier(&pool)?;
    confirmed &= reclaim_barrier(root)?;
    if !confirmed {
        return Ok(ReclaimOutcome::Unconfirmed(removed));
    }
    clear_reclaim_pending(root)?;
    Ok(ReclaimOutcome::Completed(removed))
}

fn reclaim_barrier(dir: &HeldDir<'_>) -> std::io::Result<bool> {
    match sync_pool_shard(dir) {
        Ok(()) => Ok(true),
        Err(error) if cfg!(not(unix)) && error.kind() == std::io::ErrorKind::Unsupported => Ok(false),
        Err(error) => Err(error),
    }
}

fn is_pool_shard_name(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .is_some_and(|name| name.len() == 2 && name.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

/// Reclaim orphaned pool files for the configured backup directory (called after rotation).
pub fn reclaim_pool(cfg: &Config) -> anyhow::Result<usize> {
    let configured = cfg.backup_dir();
    if !is_chorus_backup_dir(&configured) {
        return Ok(0);
    }
    let conn = read_live_backup_db(cfg)?;
    let (pinned, id) = checked_pool_root(&configured, &conn)?;
    reclaim_pool_in(&pinned, &id)
}

fn inspect_pool_target(shard: &HeldDir<'_>, hash: &str) -> anyhow::Result<(String, u64)> {
    #[cfg(test)]
    if let Some(res) =
        INSPECT_POOL_TARGET.with(|c| c.borrow().as_ref().and_then(|f| f(&shard.display_path().join(hash))))
    {
        return res;
    }
    Ok(digest_reader(shard.read(hash)?)?)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PoolTargetState {
    Valid,
    Missing,
    Replace,
}

/// Transient I/O errors propagate without disturbing the entry. A proven mismatch permits one
/// atomic replacement after verifying and syncing the new bytes.
fn classify_pool_target(shard: &HeldDir<'_>, entry: &BlobEntry) -> anyhow::Result<PoolTargetState> {
    let state = match inspect_pool_target(shard, &entry.hash) {
        Ok((hash, size)) if hash == entry.hash && size == entry.size => PoolTargetState::Valid,
        Ok(_) => PoolTargetState::Replace,
        Err(error)
            if error.downcast_ref::<std::io::Error>().is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound) =>
        {
            PoolTargetState::Missing
        }
        Err(error) => return Err(error),
    };
    #[cfg(test)]
    AFTER_TARGET_INSPECT.with(|c| {
        if let Some(f) = c.borrow().as_ref() {
            f(&shard.display_path().join(&entry.hash));
        }
    });
    Ok(state)
}

/// Copy the complete blobs named by the copied database. Keep each shard open through inspection,
/// replacement and its durability barrier. The inventory is already ordered by hash.
fn copy_blobs(
    cfg: &Config,
    claim: &PoolLock<Shared>,
    database: &Path,
    sync_file: &impl Fn(&File) -> std::io::Result<()>,
) -> anyhow::Result<Vec<BlobEntry>> {
    let copied = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(redacted("the snapshot's database could not be opened"))?;
    let mut stmt = snapshot_blobs(&copied)?;
    let rows = stmt.query_map([], |r| Ok(BlobEntry { hash: r.get(0)?, size: r.get::<_, i64>(1)? as u64 }))?;
    let blobs: Vec<_> = rows.collect::<rusqlite::Result<_>>()?;
    ensure!(blobs.iter().all(|entry| crate::blobs::valid_hash(&entry.hash)), "invalid blob hash in manifest");
    let pool = claim.directory().child(BLOB_POOL)?;
    use crate::blobs::blob_shards;
    for first_group in blobs.chunk_by(|a, b| blob_shards(&a.hash).0 == blob_shards(&b.hash).0) {
        let first = pool.ensure_child(blob_shards(&first_group[0].hash).0)?;
        for second_group in first_group.chunk_by(|a, b| blob_shards(&a.hash).1 == blob_shards(&b.hash).1) {
            let shard = first.ensure_child(blob_shards(&second_group[0].hash).1)?;
            for entry in second_group {
                copy_pool_entry(cfg, &shard, entry, sync_file)?;
            }
            shard.sync().map_err(redacted("the snapshot could not be made durable"))?;
        }
        first.sync().map_err(redacted("the snapshot could not be made durable"))?;
    }
    pool.sync().map_err(redacted("the snapshot could not be made durable"))?;
    Ok(blobs)
}

fn copy_pool_entry(
    cfg: &Config,
    shard: &HeldDir<'_>,
    entry: &BlobEntry,
    sync_file: &impl Fn(&File) -> std::io::Result<()>,
) -> anyhow::Result<()> {
    let source = blob_path(&cfg.blob_dir(), &entry.hash)?;
    let (actual_hash, actual_size) = digest(&source)?;
    ensure!(actual_hash == entry.hash && actual_size == entry.size, "source blob mismatch");
    if classify_pool_target(shard, entry)? == PoolTargetState::Valid {
        return Ok(());
    }
    // The canonical file stays in place until a complete replacement is hashed and synced.
    let part = format!("{}.part-{:08x}", entry.hash, rand::random::<u32>());
    let mut file = shard.create_file(&part)?;
    let copied = copy_hashed_with(&source, &mut file, sync_file);
    drop(file);
    let (copied_hash, copied_size) = match copied {
        Ok(copied) => copied,
        Err(error) => {
            let _ = shard.remove_file(&part);
            return Err(error);
        }
    };
    if copied_hash != entry.hash || copied_size != entry.size {
        let _ = shard.remove_file(&part);
        anyhow::bail!("blob changed during backup");
    }
    publish_pool_blob(shard, &part, &entry.hash)?;
    Ok(())
}

/// The one redaction for what a backup, the pre-migration copy and a restore report at their public
/// boundary: SQLite's text can quote the database's own schema, and IO and open errors can name a
/// configured path, so the caller's error is replaced by a fixed category (Astra R8-12, R2-14).
pub(crate) fn redacted<E>(category: &'static str) -> impl FnOnce(E) -> anyhow::Error {
    move |_| anyhow::anyhow!(category)
}

/// Which attachments a snapshot holds: every blob its database marks complete, by hash. The one
/// answer the writer (what it copies and lists) and every reader (the inventory check of the
/// restore, the check) ask, so they cannot disagree (Astra R2-12).
fn snapshot_blobs(database: &Connection) -> rusqlite::Result<rusqlite::Statement<'_>> {
    database.prepare("SELECT hash, size FROM blob WHERE is_complete = 1 ORDER BY hash")
}

/// The purge counter (`server_meta.purge_generation`): a purge increments it inside its transaction,
/// so a copy holding a lower value was taken before that purge committed (D-461's sibling rule for
/// backups: M1, round 2). A database error propagates rather than reading as `0`, which would make a
/// stale copy look current (round 3 finding 11).
pub fn generation(conn: &Connection) -> anyhow::Result<i64> {
    Ok(db::meta(conn, "purge_generation")?.and_then(|v| v.parse().ok()).unwrap_or(0))
}

// ─── history branches (round 7 item 2, D-466) ─────────────────────────────────
//
// A restore rolls the data back to an older snapshot, and the restored server's op log and purge
// counter then grow again from there: after enough writes its copies outrank, by their counters, a
// copy taken before the restore that holds data the restore rolled back. The counters order copies
// only along one line of history, so a restore starts a new line - a branch - and rotation compares
// counters only between copies on the live database's branch.

/// The `server_meta` key naming the installation identity (`lib.rs`).
const INSTANCE_ID: &str = "instance_id";
/// The `server_meta` key naming the branch a database is on: a random id a restore writes into the
/// restored database before any server opens it.
const BRANCH_ID: &str = "branch_id";
/// The `server_meta` key naming the branch the restored snapshot was on.
const RESTORED_FROM_BRANCH: &str = "restored_from_branch";
/// The branch of a database no restore made (from before branches existed, or never restored):
/// one line of history, so the first restore moves the live database off it.
pub(crate) const LEGACY_BRANCH: &str = "legacy";
/// The backup root's restore record: one appended JSON line per restore from a snapshot in it -
/// when, the new branch, the branch it came from and the snapshot's name (ids and times only). The
/// branch in the restored database is the rule; this record is how the owner can tell why copies
/// from another branch stay.
pub(crate) const RESTORES: &str = ".chorus-restores";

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

/// The installation id `conn`'s database carries; `None` when absent or empty.
fn instance(conn: &Connection) -> anyhow::Result<Option<String>> {
    Ok(db::meta(conn, INSTANCE_ID)?.filter(|id| !id.trim().is_empty()))
}

/// The `(instance_id, branch_id)` lineage the live database is on, read without writing; `None` when
/// the database cannot be read or its `instance_id` cannot be established.
fn read_live_backup_db(cfg: &Config) -> anyhow::Result<Connection> {
    Connection::open_with_flags(cfg.db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(redacted("the server database could not be opened"))
}

fn live_lineage(cfg: &Config) -> Option<Lineage> {
    let conn = read_live_backup_db(cfg).ok()?;
    let instance_id = instance(&conn).ok()??;
    let branch_id = branch(&conn).ok()?;
    Some(Lineage { instance_id, branch_id })
}

#[cfg(test)]
fn live_branch(cfg: &Config) -> Option<String> {
    live_lineage(cfg).map(|lineage| lineage.branch_id)
}

/// The `(instance_id, branch_id)` lineage a published snapshot is on: what its database names,
/// which its manifest (when it names either) must agree with. `None` when either cannot be read,
/// `instance_id` cannot be established, or the manifest and database disagree - a copy whose
/// installation and branch are not both known is never deleted automatically and never authorizes a
/// deletion.
fn snapshot_lineage(snapshot: &Path) -> Option<Lineage> {
    record_branch_read();
    let manifest = read_bounded_manifest(snapshot).ok()?;
    let db = open_immutable_readonly(&snapshot.join(DATABASE_NAME)).ok()?;
    manifest_lineage(&manifest, &db)
}

fn manifest_lineage(manifest: &Manifest, db: &Connection) -> Option<Lineage> {
    let held_instance = instance(db).ok()??;
    let held_branch = branch(db).ok()?;
    let instance_ok = manifest.instance_id.as_ref().is_none_or(|named| named == &held_instance);
    let branch_ok = manifest.branch_id.as_ref().is_none_or(|named| named == &held_branch);
    (instance_ok && branch_ok).then_some(Lineage { instance_id: held_instance, branch_id: held_branch })
}

#[cfg(test)]
fn snapshot_branch(snapshot: &Path) -> Option<String> {
    snapshot_lineage(snapshot).map(|lineage| lineage.branch_id)
}

#[cfg(test)]
thread_local! {
    static BRANCH_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn record_branch_read() {
    BRANCH_READS.with(|count| count.set(count.get() + 1));
}

#[cfg(not(test))]
fn record_branch_read() {}

/// Tests only: number of `snapshot_lineage` checks run on this thread since the previous call.
#[cfg(test)]
pub(crate) fn take_branch_read_count() -> usize {
    BRANCH_READS.with(|count| count.replace(0))
}

/// The one answer to "is this snapshot on the live database's `(instance_id, branch_id)` lineage":
/// health, scheduling, retention and deletion all ask here. A snapshot from another installation,
/// from before a restore (another branch of this installation), or whose `instance_id` cannot be
/// established is never deleted automatically (docs/OPS.md §5).
fn on_lineage(snapshot: &Path, live: &Lineage) -> bool {
    snapshot_lineage(snapshot).is_some_and(|lineage| lineage == *live)
}

/// Whether `snapshot` belongs to the same installation (`instance_id`) as `live` on a different
/// history branch (a pre-restore backup kept for the owner).
fn is_pre_restore_for(snapshot: &Path, live: &Lineage) -> bool {
    snapshot_lineage(snapshot)
        .is_some_and(|lineage| lineage.instance_id == live.instance_id && lineage.branch_id != live.branch_id)
}

/// What a restore wrote into the restored database: its new branch and the one it came from.
struct Restored {
    branch: String,
    from: String,
}

/// Append this restore to the record beside the backups it came from ([`RESTORES`]), when the
/// snapshot sits in a marked backup directory. Best effort: the restored database already names its
/// branch, which is what rotation reads, so a backup directory that cannot be written to (a
/// read-only copy) never stops a recovery; it is logged.
fn record_restore(from: &Path, restored: &Restored) {
    let Some(root) = from.parent().filter(|root| is_chorus_backup_dir(root)) else { return };
    let snapshot =
        from.file_name().map(|name| name.to_string_lossy().into_owned()).filter(|name| is_snapshot_name(name));
    let line = serde_json::json!({
        "at": now_ms(),
        "branch_id": restored.branch,
        "restored_from": restored.from,
        "snapshot": snapshot,
    });
    if append_line(&root.join(RESTORES), &line.to_string()).is_err() {
        tracing::warn!(
            "the restore could not be recorded beside the backups; the restored database still names its branch"
        );
    }
}

/// Append one line to an owner-only plain file, creating it when it is not there; never through an
/// alias.
fn append_line(path: &Path, line: &str) -> std::io::Result<()> {
    let mut file = match crate::private_fs::create_private_file(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if !path.symlink_metadata()?.file_type().is_file() {
                return Err(std::io::Error::other("the restore record is not a plain file"));
            }
            fs::OpenOptions::new().append(true).open(path)?
        }
        Err(error) => return Err(error),
    };
    file.write_all(format!("{line}\n").as_bytes())?;
    file.sync_all()
}

/// Is `copy` (a database copy) as new as `live`? False when a purge committed while the copy was
/// being made, so the copy may hold rows the purge erased: it must not be published (M1).
pub fn copy_is_current(copy: &Path, live: &Connection) -> anyhow::Result<bool> {
    let copied = Connection::open_with_flags(copy, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(redacted("the snapshot's database could not be opened"))?;
    Ok(generation(&copied)? == generation(live)?)
}

/// The purge generation a published snapshot's database holds, for the purge CLI: a snapshot whose
/// value is below the generation this purge committed predates it and keeps a copy (Astra R6-6).
/// `None` when the copy cannot be read, which is never counted as a copy of the purge.
pub fn snapshot_generation(snapshot: &Path) -> Option<i64> {
    let database = open_immutable_readonly(&snapshot.join(DATABASE_NAME)).ok()?;
    generation(&database).ok()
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
    /// Tests only: what to do right after `copy_blobs` finishes copying attachments into the pool
    /// and before the backup takes its publish reservation (round 9/10 finding 7). Unarmed it does
    /// nothing.
    static AFTER_BLOB_COPY: std::cell::RefCell<Option<AfterDbCopy>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// Tests only: stop [`take`] dead (a panic, which skips its cleanup the way a crash or a kill
    /// does) right after the manifest file is created and before a byte of it is written.
    static INTERRUPT_IN_MANIFEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Tests only: stop rotation dead (a panic) immediately after the move, before any recheck or sync.
    static INTERRUPT_IN_ROTATION_DELETE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Tests only: stop `take_with_sync_dir` dead (a panic) right after releasing the scratch marker
    /// handle and before renaming `.unfinished-*` to the published snapshot name.
    static INTERRUPT_BEFORE_PUBLISH_RENAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Tests only: override `UNFINISHED_AFTER` during `sweep_unfinished` so a real `create` call
    /// sweeps aged unfinished directories deterministically without mocking clock time.
    static TEST_UNFINISHED_AFTER: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
    /// Tests only: barrier hook run inside `take_with_sync_dir` after naming the snapshot and
    /// before copying the database.
    static BEFORE_DB_COPY: std::cell::RefCell<Option<AfterDbCopy>> = const { std::cell::RefCell::new(None) };
    /// Tests only: barrier hook run inside `take_with_sync_dir` right before writing `manifest.json`.
    static BEFORE_MANIFEST: std::cell::RefCell<Option<AfterDbCopy>> = const { std::cell::RefCell::new(None) };
    /// Tests only: intercept `inspect_pool_target` to inject transient I/O errors on a pool file.
    #[allow(clippy::type_complexity)]
    static INSPECT_POOL_TARGET: std::cell::RefCell<Option<Box<dyn Fn(&Path) -> Option<anyhow::Result<(String, u64)>>>>> =
        const { std::cell::RefCell::new(None) };
    /// Tests only: run right after initial pool target inspection to simulate a concurrent shared
    /// writer publishing the canonical pool blob.
    static AFTER_TARGET_INSPECT: std::cell::RefCell<Option<AfterDbCopy>> = const { std::cell::RefCell::new(None) };
    /// Tests only: stop after writing the replacement and before the native atomic move.
    static BEFORE_POOL_PUBLISH: std::cell::RefCell<Option<AfterDbCopy>> = const { std::cell::RefCell::new(None) };
    /// Tests only: intercept pool shard directory sync during `drop_purged_pool_blobs`.
    #[allow(clippy::type_complexity)]
    static SYNC_POOL_SHARD: std::cell::RefCell<Option<Box<dyn Fn(&HeldDir<'_>) -> std::io::Result<()>>>> =
        const { std::cell::RefCell::new(None) };
    static AFTER_POOL_REFERENCES: std::cell::RefCell<Option<Box<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
    /// Tests only: inject a SQLite failure during `check_inventory`'s query step after checksums pass.
    #[allow(clippy::type_complexity)]
    static CHECK_INVENTORY_STEP: std::cell::RefCell<Option<Box<dyn Fn() -> rusqlite::Result<()>>>> =
        const { std::cell::RefCell::new(None) };
}

/// Arm (or disarm with `None`) what [`take_with_sync_dir`] runs after the database copy and before it copies any
/// blob (round 3 finding 11's test).
#[doc(hidden)]
pub fn after_db_copy(f: Option<AfterDbCopy>) {
    AFTER_DB_COPY.with(|c| *c.borrow_mut() = f);
}

/// Arm (or disarm with `None`) what [`take_with_sync_dir`] runs right after copying blobs into the pool and
/// before checking currentness for publication (round 9/10 finding 7's test).
#[doc(hidden)]
pub fn after_blob_copy(f: Option<AfterDbCopy>) {
    AFTER_BLOB_COPY.with(|c| *c.borrow_mut() = f);
}

/// What [`take`] runs immediately before the publication rename (tests only): a stand-in for a
/// purge that tries to commit exactly between the final comparison and the rename.
type BeforePublish = Box<dyn Fn(&Path)>;

thread_local! {
    /// Tests only: what to run after the final generation comparison, while the write reservation
    /// is held, and before the rename that publishes the snapshot. Unarmed it does nothing.
    static BEFORE_PUBLISH: std::cell::RefCell<Option<BeforePublish>> =
        const { std::cell::RefCell::new(None) };
}

/// Arm (or disarm with `None`) what [`take_with_sync_dir`] runs immediately before it publishes the snapshot
/// (Astra R6-6's determinism).
#[doc(hidden)]
pub fn before_publish(f: Option<BeforePublish>) {
    BEFORE_PUBLISH.with(|c| *c.borrow_mut() = f);
}

#[cfg(test)]
type AfterStage = Box<dyn Fn(&Path)>;

#[cfg(all(test, unix))]
type AtRotationMove = Box<dyn Fn(&Path, bool)>;

#[cfg(test)]
thread_local! {
    /// Tests only: run after [`stage`] has read and verified a snapshot and before its answer can be
    /// certified - the exact window a second writer could swap the manifest in (round 5 rule 3).
    static AFTER_STAGE: std::cell::RefCell<Option<AfterStage>> = const { std::cell::RefCell::new(None) };
    #[cfg(unix)]
    static BEFORE_MARKER_INVALIDATION: std::cell::RefCell<Option<AfterStage>> = const { std::cell::RefCell::new(None) };
    /// Tests only: run inside [`stage`] immediately before `verify_rebuild(&database)`, receiving
    /// the staged database path so tests can inject an environment error such as a pre-created
    /// `chorus.verify.db`.
    static BEFORE_VERIFY_REBUILD: std::cell::RefCell<Option<AfterStage>> = const { std::cell::RefCell::new(None) };
    #[cfg(unix)]
    static AFTER_ROTATION_SELECTION: std::cell::RefCell<Option<AfterStage>> = const { std::cell::RefCell::new(None) };
    static AFTER_ROTATION_RENAME: std::cell::RefCell<Option<AfterStage>> = const { std::cell::RefCell::new(None) };
    #[cfg(unix)]
    static AT_WRITER_MOVE: std::cell::RefCell<Option<AfterStage>> = const { std::cell::RefCell::new(None) };
    #[cfg(unix)]
    static BEFORE_DISCARD_RMDIR: std::cell::RefCell<Option<AfterStage>> = const { std::cell::RefCell::new(None) };
    static BEFORE_ROLLBACK_PUBLISH: std::cell::RefCell<Option<AfterStage>> = const { std::cell::RefCell::new(None) };
    #[cfg(unix)]
    static BEFORE_ROLLBACK_REMOVE: std::cell::RefCell<Option<AfterStage>> = const { std::cell::RefCell::new(None) };
    #[cfg(unix)]
    static BEFORE_ROLLBACK_COPY: std::cell::RefCell<Option<AfterStage>> = const { std::cell::RefCell::new(None) };
    #[cfg(unix)]
    static AT_ROTATION_MOVE: std::cell::RefCell<Option<AtRotationMove>> = const { std::cell::RefCell::new(None) };
}

/// Arm (or disarm with `None`) what [`check_restorable`] runs between [`stage`]'s answer and the
/// marker it writes (round 5 rule 3's determinism).
#[cfg(test)]
fn after_stage(f: Option<AfterStage>) {
    AFTER_STAGE.with(|hook| *hook.borrow_mut() = f);
}

/// Arm (or disarm with `None`) what [`stage`] runs immediately before `verify_rebuild`.
#[cfg(test)]
fn before_verify_rebuild(f: Option<AfterStage>) {
    BEFORE_VERIFY_REBUILD.with(|hook| *hook.borrow_mut() = f);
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
    let requested = to.map(Path::to_path_buf).unwrap_or_else(|| cfg.backup_dir());
    let conn = db::open(&cfg.db_path()).map_err(redacted("the server database could not be opened"))?;
    remember_configured_pool(cfg, &conn)?;
    let configured = cfg.backup_dir();
    let explicit_new_root = to.is_some() && !same_pool_destination(&requested, &configured);
    let (pinned, pool_id) = open_pool_root(cfg, &requested, &conn, explicit_new_root)?;
    drop(conn);
    // A run copying into the shared pool holds the shared claim continuously across its attempts
    // so the reclaimer cannot run in between a discarded attempt and its retry; only after the run
    // drops its shared claim does it reclaim blobs a discarded attempt wrote (round 10 finding 3).
    let pool_claim = share_pool_claim(&pinned).map_err(redacted("the backup pool is busy"))?;
    verify_pool_id(&pinned, &pool_id)?;
    // Arm recovery before the first possible orphan publication. Every visit to an alternate
    // pool also retries the sweep, even if a power failure lost its directory marker.
    mark_reclaim_pending(pool_claim.directory())?;
    sweep_unfinished(pool_claim.directory());
    let mut outcome = Err(anyhow::anyhow!("a purge kept committing while the backup was taken; no snapshot was kept"));
    for attempt in 0..2 {
        verify_pool_id(&pinned, &pool_id)?;
        match take_with_sync_dir(cfg, &pool_claim, &pool_id, &sync_file, &|dir| dir.sync()) {
            Ok(Some(snapshot)) => {
                outcome = Ok(snapshot);
                break;
            }
            Ok(None) => {
                if attempt == 0 {
                    tracing::warn!("a purge committed while the backup was taken; taking the snapshot again");
                }
            }
            Err(error) => {
                outcome = Err(error);
                break;
            }
        }
    }
    drop(pool_claim);
    verify_pool_id(&pinned, &pool_id)?;
    match reclaim_pool_in_status(&pinned, &pool_id) {
        Ok(ReclaimOutcome::Completed(_)) => {}
        Ok(ReclaimOutcome::Unconfirmed(_)) => {
            tracing::warn!("the backup pool durability barrier is unavailable; local reclaim remains pending");
        }
        Ok(ReclaimOutcome::Busy) => tracing::warn!("backup pool reclaim deferred while another backup holds the pool"),
        Err(error) => tracing::warn!(error = %error, "backup pool reclaim failed; cleanup remains pending"),
    }
    outcome.and_then(|snapshot| {
        // The caller receives the canonical path chosen before capture, even when an input alias moves.
        pinned.verify()?;
        Ok(snapshot)
    })
}

/// What a snapshot is built under (`.unfinished-writer-chorus-<stamp>-<rand>`) inside the backup
/// directory. It does not start with `chorus-`, so the listing, the nightly schedule and rotation
/// never see it: only a finished, checked and synced snapshot is renamed to `chorus-…` (Astra R2-3).
pub(crate) const UNFINISHED: &str = ".unfinished-writer-";

/// What the pre-migration copy is written under before it is renamed to `pre-migrate-<ms>.db`
/// (Astra R6-11).
pub(crate) const UNFINISHED_PRE_MIGRATION: &str = ".unfinished-pre-migrate-";

/// How old an unfinished snapshot must be before a later backup removes it: a run that is still
/// going (the CLI's `backup` beside the nightly one) is never swept from under itself.
const UNFINISHED_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// Remove what interrupted writers left: `.unfinished-writer-chorus-…` plain directories directly inside
/// `root`, older than [`UNFINISHED_AFTER`], carrying the scratch marker and not held by a live run
/// (Astra R6-1), and the restore scratch rotation's own check stages there, under the restore's own
/// name and the same rule (round 7 finding 3). Best effort: a failure here never stops a backup, and
/// a directory Chorus cannot prove it made is never removed.
fn sweep_unfinished(root: &HeldDir<'_>) {
    #[cfg(test)]
    let older_than = TEST_UNFINISHED_AFTER.get().unwrap_or(UNFINISHED_AFTER);
    #[cfg(not(test))]
    let older_than = UNFINISHED_AFTER;
    sweep_unfinished_older(root, older_than);
}

fn sweep_unfinished_older(root: &HeldDir<'_>, older_than: Duration) {
    #[cfg(unix)]
    let removed = private_fs::sweep_abandoned_children(root, older_than, is_unfinished_name);
    #[cfg(not(unix))]
    let removed = sweep_writer_paths(root.display_path(), older_than);
    if removed > 0 {
        tracing::info!(removed, "removed backup snapshots interrupted runs left unfinished");
    }
    // rotation's restore check stages into this directory too; the restore's own sweep is the one
    // rule for what a killed run left there (a marked directory no live run holds, a day old)
    #[cfg(unix)]
    let swept = private_fs::sweep_abandoned_in(root, private_fs::RESTORE_SCRATCH, older_than);
    #[cfg(not(unix))]
    let swept = private_fs::sweep_abandoned(root.display_path(), private_fs::RESTORE_SCRATCH, older_than);
    if swept > 0 {
        tracing::info!(swept, "removed a restore check an interrupted run left in the backup directory");
    }
}

#[cfg(not(unix))]
fn sweep_writer_paths(root: &Path, older_than: Duration) -> usize {
    let mut removed = 0;
    for path in fs::read_dir(root).into_iter().flatten().flatten().map(|entry| entry.path()) {
        if !path.file_name().and_then(OsStr::to_str).is_some_and(is_unfinished_name) || !is_plain_dir(&path) {
            continue;
        }
        let old = fs::symlink_metadata(&path)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age >= older_than);
        if old
            && private_fs::RunLock::abandoned(&path.join(private_fs::SCRATCH_MARKER))
            && remove_named(root, &path, UNFINISHED).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
fn sweep_unfinished_path(root: &Path, older_than: Duration) {
    let pinned = private_fs::pin_trusted_dir(root).unwrap();
    sweep_unfinished_older(pinned.directory(), older_than);
}

/// Take one snapshot: build it under an unfinished name, check that it is current, make it
/// durable, and only then publish it under its `chorus-…` name with one rename. `None` when a purge
/// committed while it was taken (nothing is published). The final comparison against the live
/// database and the publication are one step: a write reservation on the live database is held
/// across both, so a purge that would commit between them waits for the snapshot instead of letting
/// a stale copy be published (Astra R6-6).
const CAPTURE_RECEIPT: &str = ".capture-order";
const CAPTURE_RECORD_LIMIT: u64 = 1024;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct CaptureOrder {
    pool: String,
    epoch: String,
    ordinal: u64,
}

impl CaptureOrder {
    fn valid_for(&self, pool: &str) -> bool {
        self.pool == pool && valid_pool_id(&self.epoch) && self.ordinal > 0
    }

    fn later_than(&self, earlier: &Self, pool: &str) -> bool {
        self.valid_for(pool) && earlier.valid_for(pool) && self.epoch == earlier.epoch && self.ordinal > earlier.ordinal
    }
}

fn read_capture_record(mut file: impl Read, pool: &str) -> std::io::Result<Option<CaptureOrder>> {
    let mut bytes = Vec::new();
    file.by_ref().take(CAPTURE_RECORD_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > CAPTURE_RECORD_LIMIT {
        return Ok(None);
    }
    let Some((checksum, data)) = bytes.split_at_checked(64) else { return Ok(None) };
    if checksum != format!("{:x}", Sha256::digest(data)).as_bytes() {
        return Ok(None);
    }
    Ok(serde_json::from_slice::<CaptureOrder>(data).ok().filter(|order| order.valid_for(pool)))
}

fn write_capture_record(file: &mut File, order: &CaptureOrder) -> anyhow::Result<()> {
    let data = serde_json::to_vec(order)?;
    let checksum = format!("{:x}", Sha256::digest(&data));
    file.write_all(checksum.as_bytes())?;
    file.write_all(&data)?;
    file.set_len((checksum.len() + data.len()) as u64)?;
    file.sync_all()?;
    Ok(())
}

fn witnessed_capture(dir: &HeldDir<'_>, pool: &str) -> anyhow::Result<Option<CaptureOrder>> {
    if dir.is_file(CAPTURE_RECEIPT)?
        && let Some(file) = private_fs::exists(dir.read(CAPTURE_RECEIPT))?
        && let Some(order) = read_capture_record(file, pool)?
    {
        return Ok(Some(order));
    }
    // Published copies still carry the order if an external copy, restore, or lost directory
    // entry omitted the receipt. Legacy or damaged manifests cannot prove an order for deletion.
    Ok(parse_manifest(dir.read(MANIFEST_NAME), dir.display_path())
        .ok()
        .and_then(|(manifest, _)| manifest.capture_order)
        .filter(|order| order.valid_for(pool)))
}

/// The lock's synced file holds the high-water mark. Independently synced reservation receipts
/// witness allocations for both published and still-copying backups, so rolling the state back
/// cannot issue a conflicting ordinal in an epoch still evidenced on disk.
fn allocate_capture(
    pool: &str,
    snapshot: &HeldDir<'_>,
    lock: &mut crate::private_fs::CaptureLock,
) -> anyhow::Result<CaptureOrder> {
    let pinned = lock.root().clone();
    let root = pinned.directory();
    let state = lock.file();
    state.rewind()?;
    let previous = read_capture_record(&mut *state, pool)?;
    let mut highest = previous.as_ref().map_or(0, |order| order.ordinal);
    let mut rolled_back = false;
    for name in root.names()? {
        let name = name?;
        let Some(name) = name.to_str() else { continue };
        if !(is_snapshot_name(name) || is_unfinished_name(name) || is_retirement_recovery_name(name))
            || !root.is_dir(name)?
        {
            continue;
        }
        let Some(dir) = private_fs::exists(root.child(name))? else { continue };
        if let Some(order) = witnessed_capture(&dir, pool)? {
            highest = highest.max(order.ordinal);
            rolled_back |= previous.as_ref().is_some_and(|previous| {
                order.ordinal > previous.ordinal || (order.ordinal == previous.ordinal && order.epoch != previous.epoch)
            });
        }
    }
    let epoch = previous.filter(|_| !rolled_back).map_or_else(random_pool_id, |order| order.epoch);
    let ordinal = highest.checked_add(1).context("the backup capture ordinal is exhausted")?;
    let order = CaptureOrder { pool: pool.to_owned(), epoch, ordinal };
    state.rewind()?;
    write_capture_record(state, &order)?;
    let mut receipt = snapshot.create_file(CAPTURE_RECEIPT)?;
    write_capture_record(&mut receipt, &order)?;
    snapshot.sync()?;
    root.sync()?;
    Ok(order)
}

/// Stream SQLite's private capture into a new file in the opened snapshot stage.
#[cfg(unix)]
fn write_captured_database(
    scratch: &mut private_fs::Scratch,
    database: &Path,
    output: &mut File,
) -> anyhow::Result<(String, u64)> {
    let captured = File::open(database)?;
    scratch.record_entry(database, Some(&captured))?;
    let size = captured.metadata()?.len();
    let (hash, copied) = copy_hashed(captured.take(size.saturating_add(1)), output, File::sync_all)?;
    ensure!(copied == size, "the captured database size changed");
    Ok((hash, size))
}

fn private_database_scratch(work: &PinnedDir) -> anyhow::Result<(private_fs::Scratch, PathBuf)> {
    work.verify()?;
    let name = private_fs::scratch_name(ROTATION_SCRATCH);
    let mut scratch = private_fs::Scratch::acquire(work.path(), &name)?;
    let database = scratch.create_tree()?.join(DATABASE_NAME);
    Ok((scratch, database))
}

#[cfg(unix)]
fn pin_backup_capture_work(cfg: &Config) -> anyhow::Result<PinnedDir> {
    private_fs::pin_trusted_dir(&cfg.server.data_dir)
        .map_err(redacted("the server data directory must be trusted for backup capture"))
}

fn take_with_sync_dir(
    cfg: &Config,
    claim: &PoolLock<Shared>,
    pool_id: &str,
    sync_file: &impl Fn(&File) -> std::io::Result<()>,
    sync_root: &impl Fn(&HeldDir<'_>) -> std::io::Result<()>,
) -> anyhow::Result<Option<PathBuf>> {
    // Serialize naming, ordinal allocation and database capture across writers to this root.
    // Slow blob copying and verification run after releasing the claim.
    let pinned = claim.root();
    let root = pinned.path();
    let mut capture_lock = Some(crate::private_fs::CaptureLock::acquire(pinned).context("locking snapshot capture")?);
    verify_pool_id(pinned, pool_id)?;
    let (stamp, _) = local_stamp()?;
    let name = format!("chorus-{stamp}-{:08x}", rand::random::<u32>());
    let published = root.join(&name);
    let stage_name = format!("{UNFINISHED}{name}");
    #[cfg(not(unix))]
    let snapshot = root.join(&stage_name);
    let held_root = claim.directory();
    let held_stage = Some(held_root.create_child(&stage_name).context("creating the snapshot directory")?);
    #[cfg(not(unix))]
    let mut held_stage = held_stage;
    let stage_id = held_stage.as_ref().unwrap().id()?;
    // mark the attempt as this code's own and hold it while it is written: a run that dies leaves a
    // marked directory a later sweep may remove, and one that is still going is never swept
    // (Astra R6-1)
    let mut lock = Some(
        crate::private_fs::RunLock::hold_in(held_stage.as_ref().unwrap()).context("marking the snapshot directory")?,
    );
    let result = (|| -> anyhow::Result<Option<PathBuf>> {
        // what a backup takes is what data_locations says it takes, in its order (the database
        // first: the files to copy are the ones its copy names)
        #[cfg(unix)]
        let work = pin_backup_capture_work(cfg)?;
        #[cfg(unix)]
        let (mut capture_scratch, database) = {
            ensure!(!work.path().starts_with(root), "snapshot capture needs a data directory outside the backup pool");
            private_fs::sweep_abandoned_in(work.directory(), ROTATION_SCRATCH, private_fs::ABANDONED_AFTER);
            private_database_scratch(&work)?
        };
        #[cfg(not(unix))]
        let database = snapshot.join(DATABASE_NAME);
        let mut database_sha256 = String::new();
        let mut capture_generation = None;
        let mut branch_id = None;
        let mut instance_id = None;
        let mut captured_at_ms = None;
        let mut capture_order = None;
        let mut blobs = Vec::new();
        for loc in data_locations::FILES {
            match loc.backup {
                InBackup::Database => {
                    capture_order =
                        Some(allocate_capture(pool_id, held_stage.as_ref().unwrap(), capture_lock.as_mut().unwrap())?);
                    #[cfg(test)]
                    BEFORE_DB_COPY.with(|c| {
                        if let Some(f) = c.borrow().as_ref() {
                            f(&cfg.db_path());
                        }
                    });
                    let source =
                        db::open(&cfg.db_path()).map_err(redacted("the server database could not be opened"))?;
                    db::backup_to(&source, &database).map_err(redacted("the database copy failed"))?;
                    #[cfg(unix)]
                    {
                        let mut output = held_stage.as_ref().unwrap().create_file(DATABASE_NAME)?;
                        database_sha256 = write_captured_database(&mut capture_scratch, &database, &mut output)?.0;
                    }
                    AFTER_DB_COPY.with(|c| {
                        if let Some(f) = c.borrow().as_ref() {
                            f(&cfg.db_path());
                        }
                    });
                    // A purge that committed while VACUUM INTO took its snapshot makes this copy
                    // stale: discard it before copying a single blob into the shared pool, which
                    // nothing would ever clean up (round 3 finding 11).
                    // the branch and installation identity the copy carries, read from the copy itself
                    let copy = open_immutable_readonly(&database)
                        .map_err(redacted("the snapshot's database could not be opened"))?;
                    let copied_generation = generation(&copy)?;
                    if copied_generation != generation(&source)? {
                        return Ok(None);
                    }
                    capture_generation = Some(copied_generation);
                    #[cfg(not(unix))]
                    {
                        database_sha256 = digest(&database)?.0;
                    }
                    branch_id = Some(branch(&copy)?);
                    instance_id = instance(&copy)?;
                    captured_at_ms = Some(now_ms());
                    capture_lock = None;
                }
                InBackup::Blobs => {
                    capture_lock = None;
                    verify_pool_id(pinned, pool_id)?;
                    blobs = copy_blobs(cfg, claim, &database, sync_file)?;
                    AFTER_BLOB_COPY.with(|c| {
                        if let Some(f) = c.borrow().as_ref() {
                            f(&cfg.db_path());
                        }
                    });
                }
                InBackup::No(_) => {}
            }
        }
        let captured_at_ms = captured_at_ms.unwrap_or_else(now_ms);
        capture_lock = None;
        #[cfg(unix)]
        drop(capture_scratch);
        #[cfg(test)]
        BEFORE_MANIFEST.with(|c| {
            if let Some(f) = c.borrow().as_ref() {
                f(&cfg.db_path());
            }
        });
        let manifest = Manifest {
            format: 1,
            created_at_ms: captured_at_ms,
            database_sha256,
            blobs,
            branch_id,
            instance_id,
            captured_at_ms: Some(captured_at_ms),
            capture_order,
        };
        // Owner-only, like the database: a copy of every hash and size is a plaintext record of what
        // the system holds (D-424).
        let mut file = held_stage.as_ref().unwrap().create_file(MANIFEST_NAME)?;
        #[cfg(test)]
        if INTERRUPT_IN_MANIFEST.get() {
            panic!("interrupted while writing the manifest (test)");
        }
        file.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
        file.sync_all()?;
        drop(file);
        // Complete means the restore's own staged path accepts it, with no schema exception: the
        // manifest bounds, the database checksum, every attachment's bytes, SQLite's integrity, the
        // migration of its copy and the projection rebuild - the one answer to "would a restore take
        // this", asked here before publication. It writes the marker every later reader trusts, so a
        // snapshot every restore would refuse is never published, never reported as a backup and
        // never rotates a good one away (round 4 finding 1, D-443 (a)).
        verify_pool_id(pinned, pool_id)?;
        #[cfg(unix)]
        let checked = check_snapshot(
            SnapshotInput::Held {
                root: held_root,
                snapshot: held_stage.as_ref().unwrap(),
                scratch_prefix: ROTATION_SCRATCH,
            },
            &work,
        )
        .map(|_| ());
        #[cfg(not(unix))]
        let checked = check_restorable(&snapshot, root);
        checked.map_err(|error| anyhow::anyhow!("the snapshot would not restore, so it was not kept: {error}"))?;
        // The expensive syncs come first, then one short write reservation covers the final
        // comparison and the rename: a purge cannot commit in the gap between them (Astra R6-6).
        held_stage.as_ref().unwrap().sync().map_err(redacted("the snapshot could not be made durable"))?;
        // The allocator scans both staging and published names under this lock. Hold it again
        // across the name change, before taking the SQLite writer reservation (the lock order
        // also used during capture).
        let _publish_claim = crate::private_fs::CaptureLock::acquire(pinned)?;
        verify_pool_id(pinned, pool_id)?;
        let mut live = db::open(&cfg.db_path()).map_err(redacted("the server database could not be opened"))?;
        let reservation = live
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(redacted("the server database is busy"))?;
        // a purge committed before this reservation (or while the blobs were copied): the snapshot
        // predates it and kept what it erased, so it is never published (M1)
        if capture_generation != Some(generation(&reservation)?) {
            return Ok(None);
        }
        BEFORE_PUBLISH.with(|c| {
            if let Some(f) = c.borrow().as_ref() {
                f(&cfg.db_path());
            }
        });
        // Close the scratch marker handle (so Windows allows renaming the directory) while
        // keeping the marker file on disk across the rename; a crash before the rename leaves an
        // unfinished directory that `sweep_unfinished` cleans, and the marker is unlinked from the
        // published directory only once the publish directory entry is durable (Astra D7 final M10).
        lock = None;
        #[cfg(windows)]
        let _identity = {
            let identity = held_stage.as_ref().unwrap().keep_identity_for_move()?;
            drop(held_stage.take());
            identity
        };
        #[cfg(test)]
        if INTERRUPT_BEFORE_PUBLISH_RENAME.get() {
            panic!("interrupted before publish rename (test)");
        }
        verify_pool_id(pinned, pool_id)?;
        ensure!(held_root.matches_child(&stage_name, stage_id)?, "the snapshot staging directory was replaced");
        #[cfg(all(test, unix))]
        AT_WRITER_MOVE.with(|hook| {
            if let Some(armed) = hook.borrow().as_ref() {
                armed(held_stage.as_ref().unwrap().display_path());
            }
        });
        if held_root.rename_no_replace(&stage_name, &name).is_err() {
            anyhow::bail!("the snapshot could not be published");
        }
        if held_root.matches_child(&name, stage_id).ok() != Some(true) {
            // A native rename cannot condition its source on the held identity. Preserve a
            // substituted entry in recovery so later reclaim cannot drop either copy's blobs.
            let recovery = format!("{RETIREMENT_RECOVERY}{name}");
            held_root.rename_no_replace(&name, &recovery).context(
                "the snapshot staging directory changed during publication and could not be moved to recovery",
            )?;
            held_root.sync().context(
                "the snapshot staging directory changed during publication and the recovery move could not be synced",
            )?;
            anyhow::bail!("the snapshot staging directory changed during publication and was moved to recovery");
        }
        if sync_root(held_root).is_err() {
            // Undo this run's publication by moving back to its unfinished scratch name and marking
            // it as an interrupted attempt before the cleanup arm below tries `remove_named`
            // (round 10 finding 7).
            if held_root.matches_child(&name, stage_id).unwrap_or(false) {
                let _ = held_root.rename_no_replace(&name, &stage_name);
            }
            anyhow::bail!("the snapshot could not be made durable");
        }
        #[cfg(unix)]
        let _ = held_stage.as_ref().unwrap().remove_file(private_fs::SCRATCH_MARKER);
        #[cfg(not(unix))]
        if let Ok(dir) = held_root.child(&name)
            && dir.id().ok() == Some(stage_id)
        {
            let _ = dir.remove_file(private_fs::SCRATCH_MARKER);
        } else {
            tracing::warn!("the published snapshot directory could not be reopened to clear its run marker");
        }
        drop(reservation);
        Ok(Some(published.clone()))
    })();
    if !matches!(result, Ok(Some(_))) {
        drop(lock.take());
        #[cfg(not(unix))]
        drop(held_stage.take());
        discard_unfinished_snapshot(held_root, OsStr::new(&stage_name), stage_id);
    }
    result
}

/// Clean only our unfinished directory, keeping its run marker until the data has gone.
fn discard_unfinished_snapshot(root: &HeldDir<'_>, name: &OsStr, id: private_fs::EntryId) {
    if !name.to_str().is_some_and(is_unfinished_name) {
        return;
    }
    #[cfg(unix)]
    if let Ok(stage) = root.child(name)
        && stage.id().ok() == Some(id)
    {
        let removed = root.remove_scratch_child(name, &stage, |stage| {
            stage.remove_flat_files()?;
            #[cfg(test)]
            BEFORE_DISCARD_RMDIR.with(|hook| {
                if let Some(armed) = hook.borrow().as_ref() {
                    armed(stage.display_path());
                }
            });
            Ok(())
        });
        if removed.is_err() {
            // If the final rmdir failed, the empty marker may already be gone.
            // Create it only in the opened stage and only if it is absent.
            let _ = stage.create_file(private_fs::SCRATCH_MARKER);
        }
    }
    #[cfg(not(unix))]
    if root.matches_child(name, id).unwrap_or(false) {
        let snapshot = root.display_path().join(name);
        if remove_named(root.display_path(), &snapshot, UNFINISHED).is_err() && is_plain_dir(&snapshot) {
            let _ = private_fs::RunLock::hold(&snapshot.join(private_fs::SCRATCH_MARKER));
        }
    }
}

/// `space`'s authoritative columns: every column a rebuild reproduces exactly.
///
/// `chats_seq` and `chats_op_id` are excluded: they are the identity cache's invalidation counters
/// (`docs/ACCESS.md` §4.3), bumped by the live projector in the op's own transaction and reset to
/// `(0, '')` by a rebuild. One list, so `verify_rebuild` and the ingest fuzz snapshot cannot drift
/// apart (Neon, ACCESS-0 r2 finding 4), and a unit test compares it with `PRAGMA table_info(space)`
/// so a new `space` column cannot quietly go uncompared (Opus, ACCESS-0 r3 finding N3).
pub const SPACE_AUTHORITATIVE_COLS: &str =
    "id, kind, owner_account_id, name, icon, color, description, settings, roles,
            created_at, deleted_at, clocks, roles_hlc, roles_op";

/// Move a finished `part-` file to its pool name. A failed move removes the part: neither a stale
/// part nor a half-named blob may outlive the run (M1).
fn publish_pool_blob(shard: &HeldDir<'_>, part: &str, target: &str) -> std::io::Result<()> {
    #[cfg(test)]
    BEFORE_POOL_PUBLISH.with(|hook| {
        if let Some(interrupt) = hook.borrow().as_ref() {
            interrupt(&shard.display_path().join(target));
        }
    });
    if let Err(error) = shard.replace_file(part, target) {
        let _ = shard.remove_file(part);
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
    /// Set to `true` when [`read_checked_blobs`] refuses a manifest for exceeding `BLOB_LIMIT`.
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
    TooLarge(anyhow::Error),
    Invalid(anyhow::Error),
}

impl ManifestError {
    fn into_anyhow(self) -> anyhow::Error {
        match self {
            ManifestError::NotFound(error) => anyhow::Error::new(error).context("the snapshot has no manifest.json"),
            ManifestError::Io(error) => anyhow::Error::new(error),
            ManifestError::TooLarge(error) | ManifestError::Invalid(error) => error,
        }
    }
}

fn read_manifest_status(snapshot: &Path) -> Result<(Manifest, String), ManifestError> {
    parse_manifest(File::open(snapshot.join(MANIFEST_NAME)), snapshot)
}

fn parse_manifest(file: std::io::Result<File>, snapshot: &Path) -> Result<(Manifest, String), ManifestError> {
    let file = match file {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ManifestError::NotFound(error));
        }
        Err(error) => return Err(ManifestError::Io(error)),
    };
    let oversize = "the snapshot manifest exceeds the byte limit";
    let (max_bytes, max_blobs) = manifest_limits(snapshot);
    let len = file.metadata().map_err(ManifestError::Io)?.len();
    if len > max_bytes {
        return Err(ManifestError::TooLarge(anyhow::anyhow!("{oversize}")));
    }
    // One read of the bytes, the digest of exactly those bytes, and the parse of the same bytes:
    // a caller that certifies the result never re-reads a manifest that may have changed since
    // (round 5 rule 3).
    let mut bytes = Vec::new();
    std::io::BufReader::new(file).take(max_bytes + 1).read_to_end(&mut bytes).map_err(ManifestError::Io)?;
    if bytes.len() as u64 > max_bytes {
        return Err(ManifestError::TooLarge(anyhow::anyhow!("{oversize}")));
    }
    let digest = format!("{:x}", Sha256::digest(&bytes));
    BLOB_LIMIT.set(max_blobs);
    BLOB_LIMIT_EXCEEDED.set(false);
    let parsed: Result<Manifest<CheckedBlobs>, _> = serde_json::from_slice(&bytes);
    BLOB_LIMIT.set(MAX_INNER_MANIFEST_BLOBS);
    let exceeded = BLOB_LIMIT_EXCEEDED.replace(false);
    let manifest = match parsed {
        Ok(manifest) => manifest,
        Err(error) if exceeded => {
            return Err(ManifestError::TooLarge(redacted("the snapshot manifest is not the expected JSON")(error)));
        }
        Err(error) => {
            return Err(ManifestError::Invalid(redacted("the snapshot manifest is not the expected JSON")(error)));
        }
    };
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
            capture_order: manifest.capture_order,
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

fn classify_inventory_sqlite(error: rusqlite::Error) -> StageFailure {
    let category = anyhow::anyhow!("could not read the restored database's blob inventory");
    let defect = match error {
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
    if defect { StageFailure::Defect(category) } else { StageFailure::Infra(category) }
}

/// Compare a manifest's blob list with the blobs the database marks complete. Otherwise a manifest
/// with a removed entry could verify, or apply, an incomplete restore. Both walks are sorted and
/// stream one database row at a time; `blobs` is left sorted by hash.
fn check_inventory(database: &Path, blobs: &mut [BlobEntry]) -> Result<(), StageFailure> {
    blobs.sort_unstable_by(|a, b| a.hash.cmp(&b.hash));
    let database = open_immutable_readonly(database).map_err(classify_inventory_sqlite)?;
    let mut statement = snapshot_blobs(&database).map_err(classify_inventory_sqlite)?;
    let mut rows = statement.query([]).map_err(classify_inventory_sqlite)?;
    #[cfg(test)]
    if let Some(res) = CHECK_INVENTORY_STEP.with(|c| c.borrow().as_ref().map(|f| f())) {
        res.map_err(classify_inventory_sqlite)?;
    }
    let mismatch = "the snapshot manifest's blob inventory differs from the complete blobs in its database";
    let mismatch_err = || StageFailure::Defect(anyhow::anyhow!("{mismatch}"));
    for blob in blobs.iter() {
        let row = rows.next().map_err(classify_inventory_sqlite)?.ok_or_else(mismatch_err)?;
        let hash = row.get_ref(0).map_err(classify_inventory_sqlite)?.as_str().map_err(|_| mismatch_err())?;
        let size = u64::try_from(row.get::<_, i64>(1).map_err(classify_inventory_sqlite)?).ok();
        if hash != blob.hash || size != Some(blob.size) {
            return Err(mismatch_err());
        }
    }
    if rows.next().map_err(classify_inventory_sqlite)?.is_some() {
        return Err(mismatch_err());
    }
    Ok(())
}

/// Copy `source` into `target` (a handle this run created) and return the SHA-256 and length of
/// the bytes written, so what is checked is exactly what is applied. The data is synced to disk
/// before the caller publishes the name (M1).
fn copy_hashed_with(
    source: &Path,
    target: &mut File,
    sync: impl Fn(&File) -> std::io::Result<()>,
) -> anyhow::Result<(String, u64)> {
    copy_hashed(File::open(source).context("opening backup file")?, target, sync)
}

fn copy_hashed(
    mut file: impl Read,
    target: &mut File,
    sync: impl Fn(&File) -> std::io::Result<()>,
) -> anyhow::Result<(String, u64)> {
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
                // ACCESS-0: invalidation counters, not an answer: a rebuild starts them at their
                // defaults (0/''), so only the authoritative columns are compared.
                "identity_cache" => continue,
                "space" => SPACE_AUTHORITATIVE_COLS,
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
/// staging permissions, ownership-aware cleanup, and exclusive native publication.
pub fn restore(from: &Path, into: &Path) -> anyhow::Result<()> {
    restore_with_hook(from, into, || {}, crate::private_fs::sync_dir)
}

#[derive(Clone, Copy)]
enum SnapshotInput<'a> {
    Path(&'a Path),
    Held { root: &'a HeldDir<'a>, snapshot: &'a HeldDir<'a>, scratch_prefix: &'static str },
}

impl<'a> SnapshotInput<'a> {
    fn display_path(self) -> &'a Path {
        match self {
            Self::Path(path) => path,
            Self::Held { snapshot, .. } => snapshot.display_path(),
        }
    }

    fn read(self, name: &str) -> std::io::Result<File> {
        match self {
            Self::Path(path) => File::open(path.join(name)),
            Self::Held { snapshot, .. } => snapshot.read(name),
        }
    }

    fn read_blob(self, hash: &str) -> anyhow::Result<File> {
        ensure!(crate::blobs::valid_hash(hash), "invalid blob hash in manifest");
        match self {
            Self::Path(path) => {
                let pool = path.parent().unwrap_or(path).join(BLOB_POOL);
                Ok(File::open(blob_path(&pool, hash)?)?)
            }
            Self::Held { root, .. } => {
                let (first, second) = crate::blobs::blob_shards(hash);
                Ok(root.child(BLOB_POOL)?.child(first)?.child(second)?.read(hash)?)
            }
        }
    }

    fn manifest(self) -> Result<(Manifest, String), ManifestError> {
        parse_manifest(self.read(MANIFEST_NAME), self.display_path())
    }

    fn scratch_prefix(self) -> &'static str {
        match self {
            Self::Path(_) => private_fs::RESTORE_SCRATCH,
            Self::Held { scratch_prefix, .. } => scratch_prefix,
        }
    }
}

/// Clear a stale marker only when staging proves a payload or database defect.
fn stage_or_invalidate(
    from: SnapshotInput<'_>,
    parent: &Path,
    sync_dir: impl Fn(&Path) -> std::io::Result<()>,
) -> anyhow::Result<(crate::private_fs::Scratch, String, Restored)> {
    match stage(from, parent, sync_dir) {
        Ok(staged) => Ok(staged),
        Err(StageFailure::Defect(error)) => {
            // Round 9/10 finding 3 & Astra M9: when staging proves the snapshot's data is defective
            // while its manifest is intact (checksum, inventory, blob, or SQLite integrity), clear
            // any stale verified marker when writable so rotation, health, and scheduling stop
            // trusting it. Manifest-level failures (`marker_digest` already returns `None` and
            // keeping the marker keeps `pool_references` fail-closed) and post-checksum infra
            // failures leave the marker untouched.
            #[cfg(all(test, unix))]
            BEFORE_MARKER_INVALIDATION.with(|hook| {
                if let Some(armed) = hook.borrow().as_ref() {
                    armed(from.display_path());
                }
            });
            let _ = clear_marker(from);
            Err(error)
        }
        Err(StageFailure::ManifestDefect(error) | StageFailure::Infra(error)) => Err(error),
    }
}

/// Run every check [`restore`] runs, on a private staged copy made inside `work` (an existing
/// directory), and publish nothing: the staged copy is removed again. A check that passes is a
/// restore that would - and it leaves the fact on disk: the marker names the exact manifest this
/// check accepted, so a later reader needs no second answer to "would a restore take this one"
/// (round 4, D-443 (a)). A check that fails writes no marker at all.
pub fn check_restorable(from: &Path, work: &Path) -> anyhow::Result<()> {
    let work = crate::private_fs::pin_trusted_dir(work)?;
    #[cfg(unix)]
    {
        let parent = from.parent().filter(|path| !path.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        let name = from.file_name().context("backup directory has no name")?;
        let root = private_fs::pin_trusted_dir(parent)?;
        let snapshot = root.directory().child(name).map_err(redacted("backup directory could not be opened"))?;
        let id = snapshot.id()?;
        private_fs::sweep_abandoned_in(work.directory(), private_fs::RESTORE_SCRATCH, private_fs::ABANDONED_AFTER);
        check_snapshot(
            SnapshotInput::Held {
                root: root.directory(),
                snapshot: &snapshot,
                scratch_prefix: private_fs::RESTORE_SCRATCH,
            },
            &work,
        )?;
        root.verify()?;
        root.verify_location(parent)?;
        ensure!(root.directory().matches_child(name, id)?, "the opened snapshot directory was replaced");
        Ok(())
    }
    #[cfg(not(unix))]
    check_snapshot(SnapshotInput::Path(from), &work).map(|_| ())
}

fn check_snapshot(from: SnapshotInput<'_>, work: &PinnedDir) -> anyhow::Result<String> {
    work.verify()?;
    // The marker names the exact manifest the staged check accepted.
    let (scratch, checked, _) = stage_or_invalidate(from, work.path(), |_| Ok(()))?;
    drop(scratch);
    #[cfg(test)]
    AFTER_STAGE.with(|hook| {
        if let Some(armed) = hook.borrow().as_ref() {
            armed(from.display_path());
        }
    });
    // A snapshot that already carries a marker for this exact `checked` manifest digest is checked
    // again (rotation does before it deletes anything) and needs no second write. If `manifest.json`
    // and/or `verified.json` changed after staging, fail and clear any uncertified marker (round
    // 9/10 finding 9).
    if marker_digest(from).as_deref() != Some(checked.as_str())
        && let Err(error) = write_marker(from, &checked)
    {
        let _ = clear_marker(from);
        return Err(error);
    }
    Ok(checked)
}

/// The digest of a snapshot's manifest as it is on disk right now: what a marker names.
fn manifest_sha256(snapshot: SnapshotInput<'_>) -> anyhow::Result<String> {
    let (limit, _) = manifest_limits(snapshot.display_path());
    let (digest, bytes) = digest_reader(snapshot.read(MANIFEST_NAME)?.take(limit + 1))?;
    ensure!(bytes <= limit, "the snapshot manifest exceeds the byte limit");
    Ok(digest)
}

/// The writer's part file while a marker is replaced (a snapshot whose manifest changed after an
/// earlier check). A reader never sees half a marker.
const VERIFIED_PART: &str = ".verified-part-";

/// The one writer of a snapshot's verified marker, called after the restore's staged check passes. `checked` is the
/// digest [`stage`] returned for the manifest bytes it parsed; this writer refuses if the manifest
/// on disk is no longer those bytes, so a marker can only ever certify what the check read (round 5
/// rule 3). Any later change to the manifest (a re-digest after damage, an edit) stops matching and
/// the snapshot stops counting.
fn write_marker(snapshot: SnapshotInput<'_>, checked: &str) -> anyhow::Result<()> {
    let category = "the snapshot's verification marker could not be written";
    ensure!(manifest_sha256(snapshot)? == checked, "the snapshot's manifest changed after the restore check read it");
    let bytes = serde_json::to_vec(&Verified { manifest_sha256: checked.to_string() }).map_err(redacted(category))?;
    let part = format!("{VERIFIED_PART}{:08x}", rand::random::<u32>());
    let mut file = match snapshot {
        SnapshotInput::Path(path) => crate::private_fs::create_private_file(&path.join(&part)),
        SnapshotInput::Held { snapshot, .. } => snapshot.create_file(&part),
    }
    .map_err(redacted(category))?;
    let written = file.write_all(&bytes).and_then(|()| file.sync_all());
    drop(file);
    let published = written.and_then(|()| match snapshot {
        SnapshotInput::Path(path) => fs::rename(path.join(&part), path.join(VERIFIED)),
        SnapshotInput::Held { snapshot, .. } => snapshot.replace_file(&part, VERIFIED),
    });
    if published.is_err() {
        let _ = match snapshot {
            SnapshotInput::Path(path) => fs::remove_file(path.join(&part)),
            SnapshotInput::Held { snapshot, .. } => snapshot.remove_file(&part).map(|_| ()),
        };
        return Err(anyhow::anyhow!(category));
    }
    ensure!(
        marker_digest(snapshot).as_deref() == Some(checked),
        "the snapshot's verification marker did not read back"
    );
    Ok(())
}

/// The one clearer of a snapshot's verified marker, called when staging or post-staging checks
/// find a proven snapshot defect or manifest swap (round 9/10 findings 3 & 9, Astra M9).
fn clear_marker(snapshot: SnapshotInput<'_>) -> std::io::Result<()> {
    match snapshot {
        SnapshotInput::Path(path) => private_fs::exists(fs::remove_file(path.join(VERIFIED))).map(|_| ()),
        SnapshotInput::Held { snapshot, .. } => snapshot.remove_file(VERIFIED).map(|_| ()),
    }
}

/// The one reader: the digest this snapshot's marker was written for, when a marker is there, is one
/// this code wrote, and still names the manifest's exact bytes.
fn marker_digest(snapshot: SnapshotInput<'_>) -> Option<String> {
    if let SnapshotInput::Path(path) = snapshot
        && !path.join(VERIFIED).symlink_metadata().ok()?.file_type().is_file()
    {
        return None;
    }
    let mut bytes = Vec::new();
    snapshot.read(VERIFIED).ok()?.take(MAX_MARKER_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_MARKER_BYTES {
        return None;
    }
    let marker: Verified = serde_json::from_slice(&bytes).ok()?;
    (manifest_sha256(snapshot).ok()? == marker.manifest_sha256).then_some(marker.manifest_sha256)
}

/// Is this snapshot one a restore accepted? The one question eligibility, health, scheduling and
/// rotation ask of a snapshot: a marker `check_restorable` wrote for exactly its manifest, and
/// nothing else. A snapshot without a valid marker is never counted, never shown as the last good
/// backup and never lets an older copy be deleted (round 4).
pub(crate) fn is_verified(snapshot: &Path) -> bool {
    marker_digest(SnapshotInput::Path(snapshot)).is_some()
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

    let (scratch, _, restored) = stage_or_invalidate(SnapshotInput::Path(from), &parent, &sync_dir)?;
    before_publish();
    let result = scratch.publish(&target).and_then(|()| {
        sync_dir(&parent).map_err(|_| {
            anyhow::anyhow!(
                "the restore was published but could not be made durable; restore again into a new directory"
            )
        })
    });
    drop(scratch);
    if result.is_ok() {
        record_restore(from, &restored);
    }
    result
}

/// Copy and verify `from` into a fresh private scratch inside `parent`: everything a restore checks
/// before it publishes, with every directory it made synced. On failure the scratch is cleaned up.
/// The digest it returns is of the exact manifest bytes it parsed and verified, so a caller can
/// certify that answer without re-reading the manifest (round 5 rule 3). The staged database starts
/// a new history branch (round 7 item 2): it names a fresh random branch and the one the snapshot
/// was on, before any server opens it.
#[derive(Debug)]
enum StageFailure {
    /// A snapshot defect that leaves `manifest.json` intact (`verified.json` must be cleared).
    Defect(anyhow::Error),
    /// A manifest-level defect (`NotFound`, `TooLarge`, `Invalid`): `marker_digest` already returns
    /// `None` without touching `verified.json`, and keeping `verified.json` preserves fail-closed
    /// `pool_references` behavior during the same pass.
    ManifestDefect(anyhow::Error),
    /// An environment, work-dir, or post-checksum resource failure (leave `verified.json` untouched).
    Infra(anyhow::Error),
}

impl StageFailure {
    fn infra<E: Into<anyhow::Error>>(error: E) -> Self {
        Self::Infra(error.into())
    }

    fn post_checksum_sqlite<E: Into<anyhow::Error>>(category: &'static str, error: E) -> Self {
        let error: anyhow::Error = error.into();
        let corrupt = error.chain().any(|cause| {
            cause.downcast_ref::<rusqlite::Error>().is_some_and(|sql| {
                matches!(
                    sql.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
                )
            })
        });
        if corrupt { Self::Defect(anyhow::anyhow!(category)) } else { Self::Infra(anyhow::anyhow!(category)) }
    }
}

fn classify_stage_copy(error: anyhow::Error) -> StageFailure {
    if error
        .chain()
        .any(|cause| cause.downcast_ref::<std::io::Error>().is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound))
    {
        StageFailure::Defect(error)
    } else {
        StageFailure::Infra(error)
    }
}

fn stage_database(
    from: SnapshotInput<'_>,
    scratch: &mut private_fs::Scratch,
    database: &Path,
    expected: &str,
) -> Result<(), StageFailure> {
    let mut dst = private_fs::create_private_file(database).map_err(StageFailure::infra)?;
    scratch.record_entry(database, Some(&dst)).map_err(StageFailure::Infra)?;
    let source = from.read(DATABASE_NAME).context("opening backup file").map_err(classify_stage_copy)?;
    let hash = if matches!(from, SnapshotInput::Held { .. }) {
        let size = source.metadata().map_err(StageFailure::infra)?.len();
        let (hash, copied) =
            copy_hashed(source.take(size.saturating_add(1)), &mut dst, |_| Ok(())).map_err(classify_stage_copy)?;
        if copied != size {
            return Err(StageFailure::Infra(anyhow::anyhow!("snapshot database size changed")));
        }
        hash
    } else {
        copy_hashed(source, &mut dst, File::sync_all).map_err(classify_stage_copy)?.0
    };
    if hash != expected {
        return Err(StageFailure::Defect(anyhow::anyhow!("database checksum mismatch")));
    }
    Ok(())
}

fn stage(
    from: SnapshotInput<'_>,
    parent: &Path,
    sync_dir: impl Fn(&Path) -> std::io::Result<()>,
) -> Result<(crate::private_fs::Scratch, String, Restored), StageFailure> {
    if let SnapshotInput::Path(path) = from {
        if !path.is_dir() {
            return Err(StageFailure::Infra(anyhow::anyhow!("backup directory does not exist")));
        }
        // What an interrupted path-based restore or check left here (Astra R2-7).
        private_fs::sweep_abandoned(parent, private_fs::RESTORE_SCRATCH, private_fs::ABANDONED_AFTER);
    }
    let scratch_name = private_fs::scratch_name(from.scratch_prefix());
    let mut scratch = crate::private_fs::Scratch::acquire(parent, &scratch_name)
        .context("creating private restore staging directory")
        .map_err(StageFailure::Infra)?;
    let staging = scratch.create_tree().map_err(StageFailure::Infra)?;
    let (manifest, checked) = from.manifest().map_err(|error| match error {
        ManifestError::NotFound(_) | ManifestError::TooLarge(_) | ManifestError::Invalid(_) => {
            StageFailure::ManifestDefect(error.into_anyhow())
        }
        ManifestError::Io(_) => StageFailure::Infra(error.into_anyhow()),
    })?;
    let result = (|| -> Result<Restored, StageFailure> {
        let database = staging.join(DATABASE_NAME);
        // back what the backup took (data_locations), each to its place in the new data
        // directory: the database first (the blobs to copy are the ones its copy names)
        let mut blobs = manifest.blobs;
        let mut created_dirs = HashSet::new();
        for loc in data_locations::FILES {
            match loc.backup {
                InBackup::Database => {
                    stage_database(from, &mut scratch, &database, &manifest.database_sha256)?;
                    // The copy being applied must list exactly the blobs its database marks
                    // complete: a manifest that lost an entry would otherwise publish a database
                    // pointing at an absent attachment.
                    check_inventory(&database, &mut blobs)?;
                }
                InBackup::Blobs => {
                    for entry in &blobs {
                        if !crate::blobs::valid_hash(&entry.hash) {
                            return Err(StageFailure::Defect(anyhow::anyhow!("invalid blob hash in manifest")));
                        }
                        let map_blob_err = |error| match classify_stage_copy(error) {
                            StageFailure::Defect(error) => {
                                StageFailure::Defect(error.context("a shared backup pool attachment is missing"))
                            }
                            failure => failure,
                        };
                        let source = from.read_blob(&entry.hash).map_err(map_blob_err)?;
                        let (hash, size) = if matches!(from, SnapshotInput::Held { .. }) {
                            // The check only needs the bytes' digest and length. Only a restore
                            // needs a second disk copy of the attachment.
                            digest_reader(source.take(entry.size.saturating_add(1)))
                                .map_err(|error| map_blob_err(error.into()))?
                        } else {
                            let target_blob =
                                blob_path(&staging.join(BLOB_POOL), &entry.hash).map_err(StageFailure::Defect)?;
                            let relative =
                                target_blob.strip_prefix(&staging).map_err(|e| StageFailure::Infra(e.into()))?;
                            let mut dir = staging.clone();
                            for part in relative.parent().into_iter().flat_map(Path::components) {
                                dir.push(part);
                                if created_dirs.insert(dir.clone()) {
                                    crate::private_fs::create_private_dir(&dir).map_err(StageFailure::infra)?;
                                    scratch.record_entry(&dir, None).map_err(StageFailure::Infra)?;
                                }
                            }
                            let mut dst =
                                crate::private_fs::create_private_file(&target_blob).map_err(StageFailure::infra)?;
                            scratch.record_entry(&target_blob, Some(&dst)).map_err(StageFailure::Infra)?;
                            copy_hashed(source, &mut dst, File::sync_all).map_err(map_blob_err)?
                        };
                        if hash != entry.hash || size != entry.size {
                            return Err(StageFailure::Defect(anyhow::anyhow!(
                                "backup blob mismatch in the shared pool"
                            )));
                        }
                    }
                }
                InBackup::No(_) => {}
            }
        }
        let restored = {
            // Fixed categories from here on: SQLite's text can quote what the snapshot's schema
            // supplies, and the open helper names the staging path (Astra R8-12). Once
            // `database_sha256`, blobs, and inventory all matched the certified manifest, only
            // corruption (`integrity != "ok"` or `SQLITE_CORRUPT`/`NOTADB`) counts as a snapshot
            // defect; resource/environment failures (`SQLITE_FULL`, `IOERR`, `CANTOPEN`, `BUSY`,
            // `NOMEM`, staging `verify.db` collisions, prepare/sync errors) classify as `Infra`.
            let mut conn = db::open(&database).map_err(|error| {
                StageFailure::post_checksum_sqlite("the snapshot's database could not be opened", error)
            })?;
            let integrity: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0)).map_err(|error| {
                StageFailure::post_checksum_sqlite("the snapshot's database could not be checked", error)
            })?;
            if integrity != "ok" {
                return Err(StageFailure::Defect(anyhow::anyhow!("SQLite integrity check failed")));
            }
            // a snapshot from an older build: bring the copy (never the snapshot) to this schema
            // first, so the rebuild below and the server that opens it agree on the tables
            db::migrate(&mut conn).map_err(|error| {
                StageFailure::post_checksum_sqlite(
                    "the snapshot's database could not be migrated to this version",
                    error,
                )
            })?;
            #[cfg(test)]
            BEFORE_VERIFY_REBUILD.with(|hook| {
                if let Some(armed) = hook.borrow().as_ref() {
                    armed(&database);
                }
            });
            verify_rebuild(&database).map_err(StageFailure::Infra)?;
            (|| -> anyhow::Result<Restored> {
                let epoch = db::meta(&conn, "epoch")?.and_then(|s| s.parse::<u64>().ok()).unwrap_or(1) + 1;
                db::set_meta(&conn, "epoch", &epoch.to_string())?;
                // ACCESS-0 (D-448): a restored copy starts a fresh identity cache generation, so no
                // in-process entry warmed against the source database can answer for it.
                db::rotate_generation(&conn)?;
                // a new line of history: the restored server's copies are never compared with
                // copies taken on the line it was restored from (round 7 item 2)
                let restored = Restored { branch: format!("{:032x}", rand::random::<u128>()), from: branch(&conn)? };
                db::set_meta(&conn, BRANCH_ID, &restored.branch)?;
                db::set_meta(&conn, RESTORED_FROM_BRANCH, &restored.from)?;
                crate::reconcile::start(&conn, crate::now_ms())?;
                Ok(restored)
            })()
            .map_err(redacted("the restored database could not be prepared for serving"))
            .map_err(StageFailure::Infra)?
        };
        // Every directory entry this run made is on disk before the tree is published, and the
        // publication before success is reported, so a power loss after "restored" cannot lose part
        // of the recovery (Astra R8-9). Leaves first; the tree itself last.
        let mut dirs: Vec<PathBuf> = created_dirs.into_iter().collect();
        dirs.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
        for dir in dirs.iter().chain(std::iter::once(&staging)) {
            sync_dir(dir)
                .map_err(redacted("the restored tree could not be made durable"))
                .map_err(StageFailure::Infra)?;
        }
        Ok(restored)
    })();
    result.map(|restored| (scratch, checked, restored))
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

/// Is this directory shaped like a snapshot the current writer published? The published name, a
/// plain directory, the restore's bounded manifest reader accepting it, and the database a snapshot
/// takes. A directory an older build left half-written under a final-looking name is not one. This
/// is shape only; a snapshot counts when [`snapshot_is_eligible`] says so.
fn snapshot_is_complete(path: &Path) -> bool {
    is_plain_dir(path)
        && path.file_name().is_some_and(|name| is_snapshot_name(&name.to_string_lossy()))
        && read_bounded_manifest(path).is_ok()
        && (!takes(InBackup::Database) || path.join(DATABASE_NAME).is_file())
}

/// Is this a snapshot that counts? The one eligibility check for scheduling, retention, rotation and
/// reporting: shaped like a published snapshot AND carrying the marker `check_restorable` wrote for
/// its exact manifest (round 4, D-443 (a)). Nothing else makes a snapshot good - a manifest that
/// parses is not an answer to "would a restore take this one".
pub(crate) fn snapshot_is_eligible(path: &Path) -> bool {
    snapshot_is_complete(path) && is_verified(path)
}

/// Every published-looking snapshot directory in `root`, newest first (their names start with the
/// local stamp): the upgrade pass and the "not complete" report need the ones without a marker too.
fn snapshot_dirs(root: &Path) -> Vec<PathBuf> {
    if !root.exists() {
        return Vec::new();
    }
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

/// The snapshot directories in `root` a restore has accepted, newest first. Only a verified snapshot
/// is listed, counted, reported or rotated (Astra R6-4, R6-11, round 4).
pub fn snapshots(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    if !root.exists() {
        return Ok(Vec::new());
    }
    Ok(snapshot_dirs(root).into_iter().filter(|path| snapshot_is_eligible(path)).collect())
}

/// Verified snapshots in `cfg`'s backup directory that belong to the live database's
/// `(instance_id, branch_id)` lineage, newest first (round 9/10 finding 5, evaluated lazily so
/// callers such as `health::latest_backup` stop on the first match without opening SQLite on older
/// copies). Fails closed to empty if the live database's lineage cannot be established, so
/// pre-restore or foreign-installation snapshots never suppress tonight's backup or appear as latest
/// in health.
pub(crate) fn live_branch_snapshots(cfg: &Config) -> anyhow::Result<impl Iterator<Item = PathBuf>> {
    let live = live_lineage(cfg);
    let list = match live.as_ref() {
        Some(_) => snapshots(&cfg.backup_dir())?,
        None => Vec::new(),
    };
    Ok(list.into_iter().filter(move |path| live.as_ref().is_some_and(|lineage| on_lineage(path, lineage))))
}

/// The names under `root` that look like a published snapshot but are not complete ones: what an
/// older build's interrupted write left under its final name. Only logged: nothing is deleted on
/// the strength of a name (Astra R6-11). A snapshot that is complete but was made before the marker
/// existed is not reported here: rotation checks it and marks it.
fn ineligible_snapshot_dirs(root: &Path) -> Vec<String> {
    fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let path = entry.path();
            let named = entry.file_name().to_string_lossy().into_owned();
            is_plain_dir(&path) && is_snapshot_name(&named) && !snapshot_is_complete(&path)
        })
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect()
}

/// Is there a finished snapshot of `date` (`YYYYMMDD`) on the live database's branch that a
/// restore has accepted? What the nightly schedule asks: only a verified live-branch snapshot
/// counts, so an interrupted attempt, a copy damaged after publication, or a pre-restore copy on
/// another branch is never mistaken for today's backup (Astra R2-3, round 4, round 9/10 finding 5).
/// Every night takes a copy (D-484), so nothing new is not a reason to take none.
fn has_snapshot_for(cfg: &Config, date: &str) -> anyhow::Result<bool> {
    let prefix = format!("chorus-{date}");
    Ok(live_branch_snapshots(cfg)?.any(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&prefix))))
}

/// Keep the newest snapshot for each day, Monday-based week and month up to each configured count.
/// Only snapshots a restore has accepted (their marker) take a place; a copy a restore would refuse
/// is neither counted, reported nor deleted, and never lets an older one go (round 4, Astra R6-3).
/// Rotation deletes only in a directory this code marked, and only published snapshot names
/// (Astra R6-4), through the root's pinned identity rather than the configured spelling again
/// (Astra R6-5).
pub fn rotate(cfg: &Config) -> anyhow::Result<()> {
    let configured = cfg.backup_dir();
    if !is_chorus_backup_dir(&configured) {
        return Ok(());
    }
    let conn = read_live_backup_db(cfg)?;
    let (pinned, id) = checked_pool_root(&configured, &conn)?;
    rotate_in(&pinned, &id, cfg).map(|_| ())
}

/// One rotation pass; returns how many copies it kept because they are on another branch than the
/// live database's (round 7 item 3), which it also logs once.
fn rotate_in(pinned: &crate::private_fs::PinnedDir, pool: &str, cfg: &Config) -> anyhow::Result<usize> {
    // The exclusive claim spans selection, verification, deletion and reclaim.
    let Some(claim) = exclusive_pool_claim(pinned)? else {
        tracing::warn!("the backup pool is busy; rotation kept every copy this time");
        return Ok(0);
    };
    let root = claim.directory();
    verify_held_pool_id(root, pool)?;
    let work = private_fs::pin_trusted_dir(&cfg.server.data_dir)?;
    ensure!(
        !work.path().starts_with(root.display_path()),
        "rotation verification needs a data directory outside the backup pool"
    );
    // Retention reads SQLite through a private staging path in the data directory. A replacement
    // at the backup pool's pathname cannot redirect any of the staging I/O.
    let live = live_lineage(cfg);
    if live.is_none() {
        tracing::warn!("the live database could not be read; rotation kept every copy this time");
    }
    #[cfg(unix)]
    private_fs::sweep_abandoned_in(work.directory(), ROTATION_SCRATCH, private_fs::ABANDONED_AFTER);
    #[cfg(not(unix))]
    private_fs::sweep_abandoned(work.path(), ROTATION_SCRATCH, private_fs::ABANDONED_AFTER);
    let (candidates, other_branch) = rotation_candidates(root, &work, live.as_ref())?;
    #[cfg(all(test, unix))]
    AFTER_ROTATION_SELECTION.with(|hook| {
        if let Some(armed) = hook.borrow().as_ref() {
            armed(root.display_path());
        }
    });
    let mut days = HashSet::new();
    let mut weeks = HashSet::new();
    let mut months = HashSet::new();
    let mut kept = Vec::new();
    let mut doomed = Vec::new();
    for snapshot in order_retention_candidates(candidates, pool) {
        let date = snapshot.name.get(7..15).unwrap_or("");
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
            kept.push(snapshot);
        } else {
            doomed.push(snapshot);
        }
    }
    // Each doomed copy is asked separately, newest first: a keeper replaces only copies older than
    // it (round 6 finding 1), so a failing newest keeper and a passing older one leave every doomed
    // copy between them in place. Any doomed copy that survives is still retained on disk and
    // newer than subsequent doomed copies, so promote it into `keepers` (round 9/10 finding 4) so
    // stale future-dated keepers cannot block all older nights from retiring.
    let mut keepers: Vec<_> = kept.into_iter().map(Keeper::new).collect();
    let mut held = 0;
    for snapshot in doomed {
        if let Some(snapshot) = remove_doomed(&claim, snapshot, &work, pool, &mut keepers)? {
            held += 1;
            keepers.push(Keeper::new(snapshot));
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
    // The last snapshot naming a blob is gone: its plaintext leaves the shared pool with it
    // (Astra R6-7); with nothing doomed, a purge's pool copy that could not leave while a run held
    // the pool is reclaimed here (round 7 finding 4).
    verify_held_pool_id(root, pool)?;
    for keeper in &keepers {
        keeper.snapshot.require_linked(root)?;
    }
    reclaim_pool_logged(&claim);
    Ok(other_branch)
}

/// How many backups from before a restore exist: the snapshots a restore has accepted that belong
/// to this installation on another branch than the live database's, which rotation keeps until the
/// owner removes them (round 7 item 3). What health shows; 0 when the live database or the backup
/// directory cannot be read.
pub(crate) fn kept_from_before_a_restore(cfg: &Config) -> usize {
    let Some(live) = live_lineage(cfg) else { return 0 };
    snapshots(&cfg.backup_dir())
        .map(|found| found.iter().filter(|path| is_pre_restore_for(path, &live)).count())
        .unwrap_or(0)
}

/// Where a snapshot's data sits along its branch's history: the purge counter it holds, then the
/// last op its log holds. A purge raises the counter in its transaction, and between purges the op
/// log only grows, so on one branch a copy taken later is never lower in this order - whatever its
/// name says. Across a restore it says nothing: compare it only between copies on one branch
/// ([`on_branch`], round 7 item 2).
/// A name is the local clock at the time it was taken, and a clock that ran ahead makes an older
/// copy's name sort newer (round 6 item 1). `None` when the copy's database cannot be read.
#[cfg(test)]
fn content_order(snapshot: &Path) -> Option<(i64, i64)> {
    let db = open_immutable_readonly(&snapshot.join(DATABASE_NAME)).ok()?;
    database_order(&db)
}

fn database_order(database: &Connection) -> Option<(i64, i64)> {
    let generation = generation(database).ok()?;
    let last_op: i64 = database.query_row("SELECT coalesce(max(seq), 0) FROM op", [], |row| row.get(0)).ok()?;
    Some((generation, last_op))
}

fn snapshot_name_stamp(name: &str) -> Option<&str> {
    name.strip_prefix("chorus-")?.get(..15)
}

#[cfg(test)]
fn snapshot_stamp(path: &Path) -> Option<&str> {
    snapshot_name_stamp(path.file_name()?.to_str()?)
}

struct RotationSnapshot<'root> {
    name: String,
    dir: HeldDir<'root>,
    checked: String,
    order: Option<(i64, i64)>,
    capture_order: Option<CaptureOrder>,
}

impl<'root> RotationSnapshot<'root> {
    fn input<'a>(&'a self, root: &'a HeldDir<'root>) -> SnapshotInput<'a> {
        SnapshotInput::Held { root, snapshot: &self.dir, scratch_prefix: ROTATION_SCRATCH }
    }

    fn require_linked(&self, root: &HeldDir<'_>) -> anyhow::Result<()> {
        ensure!(root.matches_child(&self.name, self.dir.id()?)?, "the selected snapshot directory changed");
        Ok(())
    }

    fn certified(&self, root: &HeldDir<'root>) -> bool {
        marker_digest(self.input(root)).as_deref() == Some(self.checked.as_str())
    }

    fn manifest_meta(&self, root: &HeldDir<'root>) -> Option<EqualOrderMeta> {
        let (manifest, checked) = self.input(root).manifest().ok()?;
        (checked == self.checked).then(|| EqualOrderMeta::from(manifest))
    }

    /// A timestamp orders names only when the two snapshots come from different seconds.
    fn stamp(&self) -> Option<&str> {
        snapshot_name_stamp(&self.name)
    }
}

/// Each successful candidate keeps its directory open until rotation has used its evidence.
fn rotation_candidates<'root>(
    root: &'root HeldDir<'_>,
    work: &PinnedDir,
    live: Option<&Lineage>,
) -> anyhow::Result<(Vec<RotationSnapshot<'root>>, usize)> {
    let mut names: Vec<_> = root.names()?.collect::<std::io::Result<_>>()?;
    for name in names.iter().filter_map(|name| name.to_str()) {
        require_no_retirement_recovery(name)?;
    }
    names.sort_unstable_by(|a, b| b.cmp(a));
    let mut candidates = Vec::new();
    let mut other_branch = 0;
    for name in names {
        let Ok(name) = name.into_string() else { continue };
        if !is_snapshot_name(&name) || !root.is_dir(&name)? {
            continue;
        }
        let dir = root.child(&name)?;
        let id = dir.id()?;
        let input = SnapshotInput::Held { root, snapshot: &dir, scratch_prefix: ROTATION_SCRATCH };
        let Ok((manifest, checked)) = input.manifest() else { continue };
        if takes(InBackup::Database) && !dir.is_file(DATABASE_NAME)? {
            continue;
        }
        // A pre-marker snapshot can take a slot only after the same restore check passes.
        if marker_digest(input).as_deref() != Some(checked.as_str()) {
            let rechecked = check_snapshot(input, work);
            ensure!(root.matches_child(&name, id)?, "the selected snapshot directory changed");
            if !rechecked.is_ok_and(|rechecked| rechecked == checked) {
                continue;
            }
        }
        let Some(live) = live else { continue };
        let evidence = rotation_database_evidence(input, work, &manifest, &checked)?;
        ensure!(root.matches_child(&name, id)?, "the selected snapshot directory changed");
        let Some(RotationEvidence { lineage, order }) = evidence else { continue };
        if &lineage == live {
            candidates.push(RotationSnapshot { name, dir, checked, order, capture_order: manifest.capture_order });
        } else if lineage.instance_id == live.instance_id {
            other_branch += 1;
        }
    }
    Ok((candidates, other_branch))
}

struct RotationEvidence {
    lineage: Lineage,
    order: Option<(i64, i64)>,
}

fn rotation_database_evidence(
    input: SnapshotInput<'_>,
    work: &PinnedDir,
    manifest: &Manifest,
    checked: &str,
) -> anyhow::Result<Option<RotationEvidence>> {
    work.verify()?;
    let name = private_fs::scratch_name(input.scratch_prefix());
    let mut scratch = private_fs::Scratch::acquire(work.path(), &name)?;
    let database = scratch.create_tree()?.join(DATABASE_NAME);
    match stage_database(input, &mut scratch, &database, &manifest.database_sha256) {
        Ok(()) => {}
        Err(StageFailure::Defect(_)) => {
            if marker_digest(input).as_deref() == Some(checked) {
                let _ = clear_marker(input);
            }
            return Ok(None);
        }
        Err(StageFailure::Infra(_) | StageFailure::ManifestDefect(_)) => return Ok(None),
    }
    let Ok(db) = open_immutable_readonly(&database) else { return Ok(None) };
    record_branch_read();
    Ok(manifest_lineage(manifest, &db).map(|lineage| RotationEvidence { lineage, order: database_order(&db) }))
}

/// Keep calendar bucket labels, but prioritize actual captures over a reversed wall clock within
/// each comparable epoch. Retain the wall sort positions for unproven and independent epochs.
fn order_retention_candidates<'root>(
    candidates: Vec<RotationSnapshot<'root>>,
    pool: &str,
) -> Vec<RotationSnapshot<'root>> {
    let mut slots: Vec<_> = candidates.into_iter().map(Some).collect();
    let mut epochs = std::collections::BTreeMap::<String, Vec<(usize, u64)>>::new();
    for (position, snapshot) in slots.iter().enumerate() {
        if let Some(order) =
            snapshot.as_ref().and_then(|snapshot| snapshot.capture_order.as_ref()).filter(|order| order.valid_for(pool))
        {
            epochs.entry(order.epoch.clone()).or_default().push((position, order.ordinal));
        }
    }
    for positions in epochs.into_values() {
        let mut ranked: Vec<_> = positions.iter().map(|&(index, ordinal)| (ordinal, slots[index].take())).collect();
        ranked.sort_by_key(|(ordinal, _)| std::cmp::Reverse(*ordinal));
        for ((index, _), (_, path)) in positions.into_iter().zip(ranked) {
            slots[index] = path;
        }
    }
    slots.into_iter().flatten().collect()
}

struct EqualOrderMeta {
    created_at_ms: i64,
    capture_order: Option<CaptureOrder>,
    blobs: HashSet<String>,
}

impl From<Manifest> for EqualOrderMeta {
    fn from(manifest: Manifest) -> Self {
        Self {
            created_at_ms: manifest.created_at_ms,
            capture_order: manifest.capture_order,
            blobs: manifest.blobs.into_iter().map(|blob| blob.hash).collect(),
        }
    }
}

/// A retained snapshot rotation may cite to delete an older one. Its restore check runs at most
/// once per rotation, and only when a deletion is about to depend on it (Astra R6-3); the attachment
/// names in its manifest are read at most once, and only when an equal-data deletion depends on them
/// (round 9, D-484).
struct Keeper<'root> {
    snapshot: RotationSnapshot<'root>,
    passed: Option<bool>,
    manifest: Option<Option<EqualOrderMeta>>,
}

impl<'root> Keeper<'root> {
    fn new(snapshot: RotationSnapshot<'root>) -> Self {
        Self { snapshot, passed: None, manifest: None }
    }

    fn covers_equal_order(&mut self, root: &HeldDir<'root>, doomed: &EqualOrderMeta, pool: &str, now: i64) -> bool {
        let Some(keeper) = self.manifest.get_or_insert_with(|| self.snapshot.manifest_meta(root)).as_ref() else {
            return false;
        };
        keeper.created_at_ms <= now
            && keeper
                .capture_order
                .as_ref()
                .zip(doomed.capture_order.as_ref())
                .is_some_and(|(keeper, doomed)| keeper.later_than(doomed, pool))
            && doomed.blobs.is_subset(&keeper.blobs)
    }
}

/// A retained keeper must pass the full restore check before its data can authorize deletion.
/// Equal counters require the same pool and capture epoch, a strictly later ordinal and every
/// attachment the doomed copy names. Both candidates have the live installation and branch.
fn may_delete<'keeper, 'root>(
    root: &'root HeldDir<'_>,
    doomed: &RotationSnapshot<'root>,
    work: &PinnedDir,
    pool: &str,
    keepers: &'keeper mut [Keeper<'root>],
) -> anyhow::Result<Option<&'keeper RotationSnapshot<'root>>> {
    doomed.require_linked(root)?;
    let Some(order) = doomed.order else { return Ok(None) };
    if !doomed.certified(root) {
        return Ok(None);
    }
    let same_order = keepers.iter().any(|keeper| keeper.snapshot.order == Some(order));
    let doomed_meta = same_order.then(|| doomed.manifest_meta(root)).flatten();
    let now = now_ms();
    for keeper in keepers {
        keeper.snapshot.require_linked(root)?;
        let newer_data = keeper.snapshot.name > doomed.name
            && keeper.snapshot.order.is_some_and(|keeper_order| keeper_order > order);
        let same_data_covered = keeper.snapshot.stamp() != doomed.stamp()
            && keeper.snapshot.order == Some(order)
            && doomed_meta.as_ref().is_some_and(|meta| keeper.covers_equal_order(root, meta, pool, now));
        if !(newer_data || same_data_covered) || !keeper.snapshot.certified(root) {
            continue;
        }
        let snapshot = &keeper.snapshot;
        let passed = *keeper.passed.get_or_insert_with(|| {
            check_snapshot(snapshot.input(root), work).is_ok_and(|checked| checked == snapshot.checked)
        });
        // Recheck membership even on an error. A displaced candidate may still need pool bytes.
        keeper.snapshot.require_linked(root)?;
        if passed && keeper.snapshot.certified(root) {
            return Ok(Some(&keeper.snapshot));
        }
    }
    Ok(None)
}

/// Rotation's one way to delete a snapshot: [may_delete], then [safe_remove_snapshot].
fn remove_doomed<'root>(
    claim: &'root PoolLock<Exclusive>,
    doomed: RotationSnapshot<'root>,
    work: &PinnedDir,
    pool: &str,
    keepers: &mut [Keeper<'root>],
) -> anyhow::Result<Option<RotationSnapshot<'root>>> {
    let Some(keeper) = may_delete(claim.directory(), &doomed, work, pool, keepers)? else {
        return Ok(Some(doomed));
    };
    verify_held_pool_id(claim.directory(), pool)?;
    safe_remove_snapshot(claim, doomed, keeper)?;
    Ok(None)
}

/// Reclaim the pool of a marked backup directory under the claim the caller holds, logging what
/// happened (Astra R6-7).
fn reclaim_pool_logged(claim: &PoolLock<Exclusive>) {
    match reclaim_pool_held(claim) {
        Ok(ReclaimOutcome::Completed(0)) | Ok(ReclaimOutcome::Busy) => {}
        Ok(ReclaimOutcome::Completed(removed)) => {
            tracing::info!(removed, "reclaimed attachments no retained snapshot names from the backup pool");
        }
        Ok(ReclaimOutcome::Unconfirmed(_)) => {
            tracing::warn!("the backup pool durability barrier is unavailable; local reclaim remains pending");
        }
        Err(error) => {
            tracing::warn!(error = %error, "the backup pool could not be reclaimed; a later rotation tries again")
        }
    }
}

/// The entries that fence the pool: an interrupted retirement or an older build's ambiguous stage.
/// Rotation refuses every deletion while one exists (round 14b), so the nightly names them instead
/// of hiding the cause behind a generic failure.
fn rotation_blockers(root: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(root) else { return Vec::new() };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
        .filter(|name| is_retirement_recovery_name(name))
        .collect();
    names.sort();
    names
}

/// The last_error source a fenced rotation records. A genuinely failed backup keeps the plain
/// `backup` source and its redacted message.
const ROTATION_BLOCKED_SOURCE: &str = "backup_rotation";

/// Record (or, with no entries, clear) the status a fenced pool leaves: the recovery entries that
/// keep rotation from deleting anything, named for the operator who must check them (round 14b M1).
/// Only this source's record is cleared; another last_error stays as it is.
fn record_rotation_status(cfg: &Config, entries: &[String]) {
    let Ok(conn) = db::open(&cfg.db_path()) else { return };
    let current = db::meta(&conn, "last_error").ok().flatten();
    let ours = current
        .as_deref()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .is_some_and(|raw| raw.get("source").and_then(serde_json::Value::as_str) == Some(ROTATION_BLOCKED_SOURCE));
    if entries.is_empty() {
        if ours {
            let _ = conn.execute("DELETE FROM server_meta WHERE key = 'last_error'", []);
        }
        return;
    }
    let detail = serde_json::json!({
        "source": ROTATION_BLOCKED_SOURCE,
        "at": now_ms(),
        "message": "backup rotation is blocked by snapshot recovery",
        "entries": entries,
    });
    let _ = db::set_meta(&conn, "last_error", &detail.to_string());
}

/// Run one local nightly backup check/snapshot/rotation step with redacted logging and health state.
pub async fn run_local_nightly_step(cfg: &Config) -> Option<PathBuf> {
    let task_cfg = cfg.clone();
    let result = tokio::task::spawn_blocking(move || {
        let (stamp, time) = local_stamp()?;
        // what an older build's interrupted write left under a final name is neither today's backup
        // nor a retention candidate; it is only named in the log (Astra R6-11)
        let unusable = ineligible_snapshot_dirs(&task_cfg.backup_dir()).len();
        if unusable > 0 {
            tracing::warn!(
                count = unusable,
                "ignored snapshot directories that are not complete backups (an older build's interrupted write)"
            );
        }
        if time >= task_cfg.backup.time && !has_snapshot_for(&task_cfg, &stamp[..8])? {
            let snapshot = create(&task_cfg, None)?;
            // A recovery entry fences pool cleanup (round 14b). It is not a reason to skip the rest
            // of the night: the copy is published, and the pre-migration databases never touch the
            // pool, so they rotate whatever rotation decided.
            let blocked = match rotate(&task_cfg) {
                Ok(()) => Vec::new(),
                Err(error) => {
                    let entries = rotation_blockers(&task_cfg.backup_dir());
                    if entries.is_empty() {
                        tracing::warn!(
                            cause = %format!("{error:#}"),
                            "nightly backup rotation failed after the backup was published"
                        );
                    } else {
                        tracing::warn!(
                            entries = ?entries,
                            cause = %format!("{error:#}"),
                            "nightly backup published; rotation is blocked by snapshot recovery"
                        );
                    }
                    entries
                }
            };
            // a nightly snapshot on the current schema exists: the pre-migration databases are a
            // rollback aid for the newest upgrades only (M4)
            match rotate_pre_migration(&task_cfg) {
                Ok(0) => {}
                Ok(old) => tracing::info!(removed = old, "rotated old pre-migration snapshots"),
                Err(error) => {
                    tracing::warn!(cause = %format!("{error:#}"), "old pre-migration snapshots were not rotated")
                }
            }
            return Ok::<_, anyhow::Error>(Some((snapshot, blocked)));
        }
        Ok(None)
    })
    .await
    .unwrap_or_else(|e| Err(e.into()));

    match result {
        Ok(Some((snapshot, blocked))) => {
            if blocked.is_empty() {
                tracing::info!("nightly backup complete");
            }
            record_rotation_status(cfg, &blocked);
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

/// Take the rollback copy while both the capture lock and the destination identity are held.
/// The caller may start migrating only after this returns successfully.
pub(crate) fn capture_pre_migration(cfg: &Config, source: &Connection) -> anyhow::Result<()> {
    #[cfg(unix)]
    let work = pin_backup_capture_work(cfg)?;
    let requested = cfg.backup_dir();
    let (pinned, pool) = open_pool_root(cfg, &requested, source, false)
        .map_err(redacted("the backup pool could not be opened before migrating"))?;
    let _capture = private_fs::CaptureLock::acquire(&pinned)
        .map_err(redacted("the backup pool could not be locked before migrating"))?;
    verify_pool_id(&pinned, &pool)?;
    #[cfg(unix)]
    let work = &work;
    #[cfg(not(unix))]
    let work = &pinned;
    capture_pre_migration_in(source, &pinned, &pool, work).map_err(redacted("the backup before migrating failed"))?;
    tracing::info!("backed up the database before migrating (a pre-migrate copy in the backup directory)");
    Ok(())
}

fn rollback_stage_name(stamp: u64) -> String {
    format!("{UNFINISHED_PRE_MIGRATION}{stamp}.db")
}

#[cfg(test)]
thread_local! {
    static ROLLBACK_STAGE_PROBE: std::cell::RefCell<Option<RollbackStageProbe>> =
        const { std::cell::RefCell::new(None) };
    static FAIL_ROLLBACK_RETIRE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
type RollbackStageProbe = Box<dyn Fn(&Path) -> std::io::Result<()>>;

fn capture_pre_migration_in(
    source: &Connection,
    pinned: &PinnedDir,
    pool: &str,
    work: &PinnedDir,
) -> anyhow::Result<()> {
    use std::time::{SystemTime, UNIX_EPOCH};
    let root = pinned.directory();
    let start = u64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis())?;
    let end = start.checked_add(127).context("no rollback database stamp is available")?;
    let mut stamp = start;
    let stage = loop {
        let stage = rollback_stage_name(stamp);
        if !root.has_entry(&stage)? && !root.has_entry(format!("pre-migrate-{stamp}.db"))? {
            break stage;
        }
        ensure!(stamp < end, "no rollback database name is available");
        stamp += 1;
    };
    let file = root.create_rollback_stage(&stage)?;
    let id = private_fs::EntryId::of_handle(&file).context("could not identify the staged rollback database")?;
    let result = (|| -> anyhow::Result<()> {
        #[cfg(test)]
        ROLLBACK_STAGE_PROBE.with(|probe| -> std::io::Result<()> {
            match probe.borrow().as_ref() {
                Some(probe) => probe(&pinned.path().join(&stage)),
                None => Ok(()),
            }
        })?;

        #[cfg(unix)]
        {
            ensure!(!work.path().starts_with(pinned.path()), "rollback capture needs private work outside the pool");
            private_fs::sweep_abandoned_in(work.directory(), ROTATION_SCRATCH, private_fs::ABANDONED_AFTER);
            let (mut scratch, database) = private_database_scratch(work)?;
            #[cfg(test)]
            BEFORE_ROLLBACK_COPY.with(|hook| {
                if let Some(armed) = hook.borrow().as_ref() {
                    armed(pinned.path());
                }
            });
            db::backup_to(source, &database)?;
            let mut output = &file;
            let expected = write_captured_database(&mut scratch, &database, &mut output)?;
            output.rewind()?;
            ensure!(
                digest_reader((&file).take(expected.1.saturating_add(1)))? == expected,
                "rollback copy did not read back"
            );
        }
        #[cfg(windows)]
        {
            let _ = work;
            db::backup_to_held(source, &pinned.path().join(&stage), &file)?;
            file.sync_all()?;
        }
        // Windows must release the no-delete-share handle for the move. Keep an open identity
        // witness until the file has been published and checked on both sides of the move.
        let witness = root.read(&stage)?;
        ensure!(private_fs::EntryId::of_handle(&witness) == Some(id), "the staged rollback database changed");
        drop(file);
        verify_pool_id(pinned, pool)?;
        for candidate in stamp..=end {
            let name = format!("pre-migrate-{candidate}.db");
            if root.has_entry(&name)? || (candidate != stamp && root.has_entry(rollback_stage_name(candidate))?) {
                continue;
            }
            #[cfg(test)]
            if candidate == stamp {
                BEFORE_ROLLBACK_PUBLISH.with(|hook| {
                    if let Some(armed) = hook.borrow().as_ref() {
                        armed(&pinned.path().join(&name));
                    }
                });
            }
            match root.publish_file_no_replace(&stage, &name, id) {
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                result => result?,
            }
            if root.matches_file(&name, id).ok() != Some(true) {
                let _ = root.rename_no_replace(&name, &stage).and_then(|()| root.sync());
                anyhow::bail!("the staged rollback database changed during publication");
            }
            root.sync()?;
            verify_pool_id(pinned, pool)?;
            return Ok(());
        }
        anyhow::bail!("no rollback database name is available")
    })();
    if let Err(error) = result {
        let cleanup = (|| -> anyhow::Result<()> {
            if root.matches_file(&stage, id)? {
                root.remove_file(&stage)?;
                root.sync()?;
            }
            Ok(())
        })();
        if let Err(cleanup) = cleanup {
            return Err(error.context(format!("removing the failed rollback stage also failed: {cleanup}")));
        }
        return Err(error);
    }
    Ok(())
}

/// Delete all but the newest [`KEEP_PRE_MIGRATION`] pre-migration snapshots. Called after a nightly
/// snapshot has been taken on the current schema: from that point the old databases are a rollback
/// aid for one or two upgrades, not an archive that keeps everything purged for ever (M4).
pub fn rotate_pre_migration(cfg: &Config) -> anyhow::Result<usize> {
    let configured = cfg.backup_dir();
    if !is_chorus_backup_dir(&configured) {
        return Ok(0);
    }
    let conn = read_live_backup_db(cfg)?;
    let Some(instance) = instance(&conn)? else { return Ok(0) };
    let (pinned, pool) = checked_pool_root(&configured, &conn)?;
    let _capture = crate::private_fs::CaptureLock::acquire(&pinned)?;
    verify_pool_id(&pinned, &pool)?;
    let work = private_fs::pin_trusted_dir(&cfg.server.data_dir)?;
    ensure!(!work.path().starts_with(pinned.path()), "rollback verification needs private work outside the pool");
    rotate_pre_migration_in(pinned.directory(), &instance, &work)
}

#[cfg(test)]
fn rollback_instance(path: &Path) -> Option<String> {
    let db = open_immutable_readonly(path).ok()?;
    instance(&db).ok().flatten()
}

fn read_held_database<T>(file: &File, work: &PinnedDir, read: impl FnOnce(&Connection) -> Option<T>) -> Option<T> {
    let (mut scratch, path) = private_database_scratch(work).ok()?;
    let mut output = private_fs::create_private_file(&path).ok()?;
    scratch.record_entry(&path, Some(&output)).ok()?;
    let size = file.metadata().ok()?.len();
    if std::io::copy(&mut file.take(size.saturating_add(1)), &mut output).ok()? != size {
        return None;
    }
    drop(output);
    let database = open_immutable_readonly(&path).ok()?;
    read(&database)
}

fn rollback_instance_from_held(file: &File, work: &PinnedDir) -> Option<String> {
    read_held_database(file, work, |db| instance(db).ok().flatten())
}

fn retire_rollback_file(root: &HeldDir<'_>, name: &OsStr, file: &File) -> anyhow::Result<bool> {
    let id = private_fs::EntryId::of_handle(file).context("could not identify the selected rollback database")?;
    #[cfg(all(test, unix))]
    BEFORE_ROLLBACK_REMOVE.with(|hook| {
        if let Some(armed) = hook.borrow().as_ref() {
            armed(&root.display_path().join(name));
        }
    });
    if root.matches_file(name, id).ok() != Some(true) {
        return Ok(false);
    }
    let parked = rollback_stage_name(rand::random());
    #[cfg(test)]
    if FAIL_ROLLBACK_RETIRE.get() {
        return Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
            .context("could not park a rollback copy for safe retention");
    }
    root.rename_no_replace(name, &parked).context("could not park a rollback copy for safe retention")?;
    if root.matches_file(&parked, id).ok() != Some(true) {
        // The source changed at the native move. Preserve the file and restore its slot
        // only if it is still free.
        let _ = root.rename_no_replace(&parked, name);
        return Ok(false);
    }
    let removed = root.remove_file(&parked)?;
    root.sync()?;
    Ok(removed)
}

fn rotate_pre_migration_in(root: &HeldDir<'_>, live_instance: &str, work: &PinnedDir) -> anyhow::Result<usize> {
    let mut published = Vec::new();
    // An old staged copy is removable only when its readable database identifies this
    // installation. An interrupted write without that evidence stays for operator recovery.
    for name in root.names()?.flatten() {
        let Some(text) = name.to_str() else { continue };
        if is_pre_migration_name(text) {
            published.push(name);
            continue;
        }
        if !is_unfinished_pre_migration_name(text) {
            continue;
        }
        let Ok(file) = root.read(&name) else { continue };
        let old = file
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age >= UNFINISHED_AFTER);
        if old && rollback_instance_from_held(&file, work).as_deref() == Some(live_instance) {
            retire_rollback_file(root, &name, &file)?;
        }
    }
    if published.len() <= KEEP_PRE_MIGRATION {
        return Ok(0);
    }
    let mut found: Vec<_> = published
        .into_iter()
        .filter_map(|name| {
            let file = root.read(&name).ok()?;
            let instance = rollback_instance_from_held(&file, work)?;
            (instance == live_instance).then_some((name, file))
        })
        .collect();
    // `pre-migrate-<unix ms>.db`: the name sorts by age
    found.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let excess = found.len().saturating_sub(KEEP_PRE_MIGRATION);
    let mut removed = 0;
    for (name, file) in found.into_iter().take(excess) {
        if retire_rollback_file(root, &name, &file)? {
            removed += 1;
        }
    }
    Ok(removed)
}

/// The copies that exist now and so predate a purge about to run: nightly snapshots, pre-migration
/// databases (a finished one or one an interrupted upgrade is still writing) and a restore check
/// rotation staged. A purge never writes them; each one also holds a copy of its target until
/// rotation or the next backup removes it (M4, Astra R6-11, round 7 finding 3). The CLI prints this
/// before it asks to go on.
pub fn snapshots_before_purge(cfg: &Config) -> (Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>) {
    let root = cfg.backup_dir();
    let mut nightly = Vec::new();
    let mut pre = Vec::new();
    let mut checks = Vec::new();
    for path in fs::read_dir(&root).into_iter().flatten().flatten().map(|e| e.path()) {
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        // A recovery name blocks cleanup even when its contents cannot be proved.
        if is_retirement_recovery_name(&name)
            || (is_plain_dir(&path) && (is_snapshot_name(&name) || is_unfinished_name(&name)))
        {
            nightly.push(path);
        } else if (is_pre_migration_name(&name) || is_unfinished_pre_migration_name(&name)) && path.is_file() {
            pre.push(path);
        } else if path.is_dir() && crate::private_fs::is_scratch_name(crate::private_fs::RESTORE_SCRATCH, &name) {
            // rotation runs the restore's own check on a staged copy in this directory; one a
            // crashed check left holds a snapshot's plaintext until a backup sweeps it
            checks.push(path);
        }
    }
    for path in fs::read_dir(&cfg.server.data_dir).into_iter().flatten().flatten().map(|entry| entry.path()) {
        if is_plain_dir(&path)
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| private_fs::is_scratch_name(ROTATION_SCRATCH, name))
        {
            checks.push(path);
        }
    }
    nightly.sort();
    pre.sort();
    checks.sort();
    (nightly, pre, checks)
}

/// Check once a minute; missed backup time is caught up when `serve` starts later that day. The same
/// loop continues draining the purge's durable pool queue in the background (round 6 item 2).
pub fn start_nightly(cfg: Config) -> anyhow::Result<()> {
    ensure!(valid_time(&cfg.backup.time), "backup.time must be HH:MM");
    tokio::spawn(async move {
        loop {
            run_local_nightly_step(&cfg).await;
            // what the start left of the purge's durable pool queue, a bounded batch at a time, off
            // the start and off the request path (round 6 item 2)
            let drain = cfg.clone();
            let _ = tokio::task::spawn_blocking(move || crate::purge::drain_pool_owed(&drain)).await;
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_os = "linux", windows))]
    include!("backup/resource_check.rs");

    #[test]
    fn rollback_capture_removes_its_unreadable_failed_stage_only() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("rollback-failed-stage-{:016x}", rand::random::<u64>())));
        let (cfg, _) = data_with_one_attachment(&tree.0.join("live"));
        let conn = db::open(&cfg.db_path()).unwrap();
        let root = cfg.backup_dir();
        let (_pinned, _) = open_pool_root(&cfg, &root, &conn, false).unwrap();
        let unrelated = root.join(rollback_stage_name(1));
        fs::write(&unrelated, b"pre-existing unfinished copy").unwrap();
        ROLLBACK_STAGE_PROBE.with(|probe| {
            *probe.borrow_mut() = Some(Box::new(|stage| {
                fs::write(stage, b"injected torn database")?;
                Err(std::io::ErrorKind::StorageFull.into())
            }));
        });
        let failure = capture_pre_migration(&cfg, &conn);
        ROLLBACK_STAGE_PROBE.with(|probe| *probe.borrow_mut() = None);
        assert!(failure.is_err());
        let (_, rollbacks, _) = snapshots_before_purge(&cfg);
        assert_eq!(rollbacks.as_slice(), std::slice::from_ref(&unrelated));
        assert_eq!(fs::read(unrelated).unwrap(), b"pre-existing unfinished copy");
    }

    #[cfg(windows)]
    #[test]
    fn rollback_capture_pins_the_stage_before_sqlite_opens_it() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("rollback-stage-pin-{:016x}", rand::random::<u64>())));
        let (cfg, _) = data_with_one_attachment(&tree.0.join("live"));
        let conn = db::open(&cfg.db_path()).unwrap();
        write_op(&conn, 1);
        ROLLBACK_STAGE_PROBE.with(|probe| {
            *probe.borrow_mut() = Some(Box::new(|stage| {
                assert!(stage.is_file());
                assert!(fs::rename(stage, stage.with_extension("replacement")).is_err());
                assert!(fs::remove_file(stage).is_err());
                Ok(())
            }));
        });
        let result = capture_pre_migration(&cfg, &conn);
        ROLLBACK_STAGE_PROBE.with(|probe| *probe.borrow_mut() = None);
        result.unwrap();
        let (_, published, _) = snapshots_before_purge(&cfg);
        assert_eq!(published.len(), 1);
        assert!(is_pre_migration_name(published[0].file_name().unwrap().to_str().unwrap()));
        let captured = open_immutable_readonly(&published[0]).unwrap();
        assert_eq!(instance(&captured).unwrap(), instance(&conn).unwrap());
        assert_eq!(captured.query_row("SELECT count(*) FROM op", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
    }

    #[test]
    fn rollback_retention_reports_an_unsupported_move_and_preserves_the_images() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("rollback-no-rename-{:016x}", rand::random::<u64>())));
        let mut cfg = empty_data_dir(&tree.0.join("live"));
        cfg.backup.dir = Some(tree.0.join("pool"));
        let conn = db::open(&cfg.db_path()).unwrap();
        let (pinned, _) = open_pool_root(&cfg, &cfg.backup_dir(), &conn, true).unwrap();
        for index in 1..=KEEP_PRE_MIGRATION + 1 {
            db::backup_to(&conn, &pinned.path().join(format!("pre-migrate-{index}.db"))).unwrap();
        }
        FAIL_ROLLBACK_RETIRE.set(true);
        let failure = rotate_pre_migration(&cfg);
        FAIL_ROLLBACK_RETIRE.set(false);
        let error = failure.unwrap_err();
        assert!(error.to_string().contains("could not park a rollback copy"));
        assert_eq!(snapshots_before_purge(&cfg).1.len(), KEEP_PRE_MIGRATION + 1);
        assert_eq!(rotate_pre_migration(&cfg).unwrap(), 1);
    }

    #[test]
    fn legacy_pool_evidence_does_not_hold_the_live_sqlite_writer() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("legacy-pool-outside-writer-{:016x}", rand::random::<u64>())));
        let (cfg, _) = data_with_one_attachment(&tree.0.join("live"));
        create(&cfg, None).unwrap();
        let conn = db::open(&cfg.db_path()).unwrap();
        db::set_meta(&conn, &pool_identity_key(&cfg.backup_dir()), UNKNOWN_POOL).unwrap();
        let path = cfg.db_path();
        let probes = std::rc::Rc::new(std::cell::Cell::new(0));
        let counter = probes.clone();
        BEFORE_LEGACY_EVIDENCE.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |_| {
                let other = Connection::open(&path).unwrap();
                other.busy_timeout(Duration::ZERO).unwrap();
                other.execute_batch("BEGIN IMMEDIATE; ROLLBACK").expect("evidence must leave the writer free");
                counter.set(counter.get() + 1);
            }));
        });
        let result = open_pool_root(&cfg, &cfg.backup_dir(), &conn, false);
        BEFORE_LEGACY_EVIDENCE.with(|hook| *hook.borrow_mut() = None);
        result.unwrap();
        assert_eq!(probes.get(), 1);
    }

    #[test]
    fn pool_enrollment_recovers_at_every_publication_step() {
        let phases = [
            "reserved root",
            "reserved marker",
            "partial stage",
            "synced stage",
            "published marker",
            "synced marker",
            "before binding commit",
            "after binding commit",
        ];
        for phase in phases {
            let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
            let tree = private_fs::Tree(target.join(format!("pool-enrollment-{:016x}", rand::random::<u64>())));
            let (cfg, _) = data_with_one_attachment(&tree.0.join("live"));
            let root = cfg.backup_dir();
            let key = pool_identity_key(&root);
            let conn = db::open(&cfg.db_path()).unwrap();
            INTERRUPT_ENROLLMENT.set(phase);
            let error = open_pool_root(&cfg, &root, &conn, false).err().expect("the injected stop must fire");
            INTERRUPT_ENROLLMENT.set("");
            assert!(format!("{error:#}").contains(phase), "{phase}: {error:#}");
            let expected = match pool_enrollment(&conn, std::slice::from_ref(&key)).unwrap() {
                Some(enrollment) => {
                    assert!(db::meta(&conn, &key).unwrap().is_none());
                    enrollment.id
                }
                None => db::meta(&conn, &key).unwrap().expect("binding already committed"),
            };
            drop(conn);

            let reopened = crate::open_and_migrate(&cfg).unwrap();
            assert_eq!(pool_id_at(&root).unwrap().as_ref(), Some(&expected), "{phase}");
            assert_eq!(db::meta(&reopened, &key).unwrap().as_ref(), Some(&expected), "{phase}");
            assert!(pool_enrollment(&reopened, &[key]).unwrap().is_none(), "{phase}");
            assert_eq!(fs::read_to_string(root.join(POOL_ID_FILE)).unwrap(), format!("{POOL_ID_VERSION}{expected}"));
            assert!(!root.join(format!("{POOL_ID_STAGE}{expected}")).exists(), "{phase}");
        }
    }

    #[test]
    fn a_replacement_directory_does_not_inherit_an_interrupted_pool_enrollment() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("pool-reservation-swap-{:016x}", rand::random::<u64>())));
        let (cfg, _) = data_with_one_attachment(&tree.0.join("live"));
        let root = cfg.backup_dir();
        let conn = db::open(&cfg.db_path()).unwrap();
        INTERRUPT_ENROLLMENT.set("synced stage");
        assert!(open_pool_root(&cfg, &root, &conn, false).is_err());
        INTERRUPT_ENROLLMENT.set("");
        let parked = tree.0.join("parked");
        fs::rename(&root, &parked).unwrap();
        fs::create_dir(&root).unwrap();
        let error = open_pool_root(&cfg, &root, &conn, false).err().expect("replacement must be refused");
        assert!(error.to_string().contains("reserved backup pool directory was replaced"));
        assert!(fs::read_dir(&root).unwrap().next().is_none());
        fs::remove_dir(&root).unwrap();
        fs::rename(parked, &root).unwrap();
        assert!(crate::open_and_migrate(&cfg).is_ok());
    }

    #[test]
    fn old_complete_pool_ids_are_read_and_a_truncated_final_is_preserved() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("pool-legacy-marker-{:016x}", rand::random::<u64>())));
        let (cfg, _) = data_with_one_attachment(&tree.0.join("live"));
        let root = cfg.backup_dir();
        let conn = db::open(&cfg.db_path()).unwrap();
        let (_, id) = open_pool_root(&cfg, &root, &conn, false).unwrap();
        let marker = root.join(POOL_ID_FILE);
        fs::write(&marker, &id).unwrap();
        assert_eq!(pool_id_at(&root).unwrap().as_deref(), Some(id.as_str()));
        fs::write(&marker, &id[..5]).unwrap();
        assert!(open_pool_root(&cfg, &root, &conn, false).is_err());
        assert_eq!(fs::read_to_string(marker).unwrap(), id[..5]);
    }

    fn queue_fixture_ticket(conn: &Connection, root: &Path, hash: &str) -> String {
        let origin = purge_pool_origin(conn, root).unwrap();
        assert!(origin.starts_with("id."), "{origin}");
        let key = format!("purge_pool_owed:{origin}:fixture:{hash}");
        db::set_meta(conn, &key, "ready").unwrap();
        key
    }

    /// ACCESS-0 (Opus r3 finding N3): `SPACE_AUTHORITATIVE_COLS` is the column list `verify_rebuild`
    /// and the ingest fuzz snapshot compare, so a `space` column that is not in it would silently go
    /// uncompared. The list is checked against the schema: every `space` column except the two
    /// identity-cache counters must be there, and nothing else may be.
    #[test]
    fn the_authoritative_space_columns_are_exactly_the_schemas() {
        let mut c = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut c).unwrap();
        let listed: Vec<String> = SPACE_AUTHORITATIVE_COLS.split(',').map(|col| col.trim().to_string()).collect();
        let mut st = c.prepare("PRAGMA table_info(space)").unwrap();
        let mut want: Vec<String> =
            st.query_map([], |r| r.get::<_, String>(1)).unwrap().collect::<Result<_, _>>().unwrap();
        // the invalidation counters are the one legitimate difference (D-448)
        want.retain(|col| col != "chats_seq" && col != "chats_op_id");
        assert_eq!(listed, want, "SPACE_AUTHORITATIVE_COLS must list every authoritative space column");
    }

    /// A snapshot whose database marks one attachment complete, made by the ordinary `create`.
    fn refs_at(path: &Path) -> anyhow::Result<HashSet<String>> {
        let pinned = private_fs::pin_trusted_dir(path)?;
        let claim = PoolLock::try_exclusive(&pinned)?.context("the pool is busy")?;
        pool_references(&claim)
    }

    fn pool_id_at(path: &Path) -> anyhow::Result<Option<String>> {
        read_pool_id(private_fs::pin_trusted_dir(path)?.directory())
    }

    fn pending_at(path: &Path) -> bool {
        has_reclaim_pending(private_fs::pin_trusted_dir(path).unwrap().directory())
    }

    fn rotate_count(root: &Path, cfg: &Config) -> anyhow::Result<usize> {
        let conn = db::open(&cfg.db_path())?;
        let (pinned, pool) = checked_pool_root(root, &conn)?;
        rotate_in(&pinned, &pool, cfg)
    }

    fn snapshot_with_one_attachment(root: &Path) -> (Config, PathBuf) {
        let (cfg, _) = data_with_one_attachment(root);
        let snapshot = create(&cfg, None).unwrap();
        (cfg, snapshot)
    }

    /// A data directory a backup can be taken from, on this build's schema (ordinarily
    /// initialized via `open_and_migrate`, so `instance_id` is present).
    fn empty_data_dir(root: &Path) -> Config {
        let mut cfg = Config::default();
        cfg.server.data_dir = root.to_path_buf();
        drop(crate::open_and_migrate(&cfg).unwrap());
        cfg
    }

    /// Mark one complete attachment in the live database and write its file; returns its hash.
    fn add_attachment(cfg: &Config) -> String {
        add_attachment_bytes(cfg, b"attachment")
    }

    fn add_attachment_bytes(cfg: &Config, contents: &[u8]) -> String {
        let hash = format!("{:x}", Sha256::digest(contents));
        let conn = db::open(&cfg.db_path()).unwrap();
        conn.execute(
            "INSERT INTO blob (hash, size, mime, stored_at, uploaded_by, received, is_complete)              VALUES (?1, ?2, 'text/plain', 0, 'test', ?2, 1)",
            (&hash, contents.len() as i64),
        )
        .unwrap();
        drop(conn);
        let path = blob_path(&cfg.blob_dir(), &hash).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents).unwrap();
        hash
    }

    /// Append one op to the live log (a `noop`, which the projection rebuild skips): the data a
    /// later snapshot holds is then strictly newer than an earlier one's. Returns its seq.
    fn advance_op_log(cfg: &Config) -> i64 {
        let conn = db::open(&cfg.db_path()).unwrap();
        let seq: i64 = conn.query_row("SELECT coalesce(max(seq), 0) + 1 FROM op", [], |row| row.get(0)).unwrap();
        write_op(&conn, seq);
        seq
    }

    /// Append the op `seq` to `conn`'s log (a `noop`).
    fn write_op(conn: &Connection, seq: i64) {
        conn.execute(
            "INSERT INTO op(seq,id,scope,kind,payload,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at)
             VALUES (?1,?2,'account:owner','noop','{}','0:0:0','owner','owner',0,0,0,0)",
            (seq, format!("op-{seq}-{:08x}", rand::random::<u32>())),
        )
        .unwrap();
    }

    /// A data directory whose database marks one attachment complete; returns the blob's hash.
    fn data_with_one_attachment(root: &Path) -> (Config, String) {
        let cfg = empty_data_dir(root);
        let hash = add_attachment(&cfg);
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
    }

    /// Astra R6-5: the root is pinned at its nearest existing ancestor and every component below it
    /// is created from that canonical identity. Swapping an intermediate alias in the configured
    /// spelling between the check and the change moves nothing Chorus writes: no marker, no pool,
    /// no permission change lands in the directory the alias now names.
    #[cfg(unix)]
    #[test]
    fn a_swapped_intermediate_alias_does_not_redirect_the_backup_root() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let base = crate::private_fs::Tree(target.join(format!("backup-alias-pin-{:016x}", rand::random::<u64>())));
        fs::create_dir(&base.0).unwrap();
        let first = base.0.join("first");
        let second = base.0.join("second");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        let alias = base.0.join("alias");
        std::os::unix::fs::symlink(&first, &alias).unwrap();
        let (cfg, _) = data_with_one_attachment(&base.0.join("data"));

        let swap_from = alias.clone();
        let swapped_to = second.clone();
        before_prepare(Some(Box::new(move || {
            std::fs::remove_file(&swap_from).unwrap();
            std::os::unix::fs::symlink(&swapped_to, &swap_from).unwrap();
        })));
        let snapshot = create(&cfg, Some(&alias.join("backups")));
        before_prepare(None);
        let snapshot = snapshot.unwrap();
        assert!(
            snapshot.starts_with(&first) && snapshot.join(MANIFEST_NAME).is_file(),
            "the snapshot was published under the identity pinned before the swap: {}",
            snapshot.display()
        );
        assert!(first.join("backups").join(MARKER).is_file(), "the marker went with the pinned root");
        assert!(
            second.join("backups").join(MARKER).symlink_metadata().is_err(),
            "the directory the alias was swapped to was never created or marked"
        );
        fs::remove_dir_all(&base.0).unwrap();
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
        // an unmarked directory that happens to hold only entries with Chorus names is still
        // refused: a name proves nothing about who made it (Astra R6-4)
        for (name, is_dir) in [("blobs", true), ("chorus-project", true), ("pre-migrate-0000000000001.db", false)] {
            let ambiguous =
                crate::private_fs::Tree(target.join(format!("backup-ambiguous-to-{:016x}", rand::random::<u64>())));
            fs::create_dir(&ambiguous.0).unwrap();
            let inside = ambiguous.0.join(name);
            if is_dir {
                fs::create_dir(&inside).unwrap();
                fs::write(inside.join("theirs.txt"), b"not Chorus's").unwrap();
            } else {
                fs::write(&inside, b"not Chorus's").unwrap();
            }
            let error = format!("{:#}", create(&cfg, Some(&ambiguous.0)).unwrap_err());
            assert!(error.contains("did not make"), "{name}: {error}");
            assert!(inside.exists(), "{name}: kept");
            assert!(!ambiguous.0.join(MARKER).exists(), "{name}: an ambiguous directory is never marked");
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                assert_eq!(
                    fs::symlink_metadata(&ambiguous.0).unwrap().mode() & 0o777,
                    0o755,
                    "{name}: its permissions are untouched"
                );
            }
        }
        // three unrelated files that merely start and end like pre-migration copies are never
        // rotated away from a root that is not Chorus's
        let stranger = crate::private_fs::Tree(target.join(format!("backup-stranger-{:016x}", rand::random::<u64>())));
        fs::create_dir(&stranger.0).unwrap();
        for stamp in 1..=3 {
            fs::write(stranger.0.join(format!("pre-migrate-{stamp:04}.db")), b"theirs").unwrap();
        }
        let mut stranger_cfg = cfg.clone();
        stranger_cfg.backup.dir = Some(stranger.0.clone());
        assert_eq!(rotate_pre_migration(&stranger_cfg).unwrap(), 0);
        assert_eq!(fs::read_dir(&stranger.0).unwrap().count(), 3, "an unmarked root loses nothing");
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
        // A blob pool an older build left readable under that parent. The root is Chorus's: marked,
        // as every older build's dedicated backup directory was before it was tightened (Astra R6-4
        // refuses an unmarked one, however Chorus-like what it holds).
        let pool = parent.0.join("blobs");
        fs::create_dir(&pool).unwrap();
        fs::write(parent.0.join(MARKER), b"Chorus backups\n").unwrap();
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
        let mut manifest = read_bounded_manifest(&snapshot).unwrap();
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

        let mut manifest = read_bounded_manifest(&snapshot).unwrap();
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

    /// A proved mismatch permits an atomic replacement, with no quarantined canonical file.
    #[test]
    fn a_pool_entry_with_the_wrong_bytes_is_replaced_not_refused_for_ever() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = crate::private_fs::Tree(target.join(format!("backup-bad-pool-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let (cfg, hash) = data_with_one_attachment(&root.0);
        let pool = cfg.backup_dir().join("blobs");
        let blob = blob_path(&pool, &hash).unwrap();
        fs::create_dir_all(blob.parent().unwrap()).unwrap();
        fs::write(cfg.backup_dir().join(MARKER), b"Chorus backups\n").unwrap();
        fs::write(&blob, b"short").unwrap();

        let snapshot = create(&cfg, None).unwrap();
        assert_eq!(digest(&blob).unwrap(), (hash.clone(), b"attachment".len() as u64));
        assert!(bad_pool_siblings(&blob, &hash).is_empty());
        let into = root.0.join("restored");
        restore(&snapshot, &into).unwrap();
        assert_eq!(restored_blob_count(&into).unwrap(), 1);
    }

    #[test]
    fn backup_refuses_a_nonregular_pool_target_without_removing_it() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root =
            crate::private_fs::Tree(target.join(format!("backup-pool-nonregular-{:016x}", rand::random::<u64>())));
        fs::create_dir(&root.0).unwrap();
        let (cfg, hash) = data_with_one_attachment(&root.0);
        let blob = blob_path(&cfg.backup_dir().join(BLOB_POOL), &hash).unwrap();
        fs::create_dir_all(blob.parent().unwrap()).unwrap();
        fs::write(cfg.backup_dir().join(MARKER), b"Chorus backups\n").unwrap();
        let live = blob_path(&cfg.blob_dir(), &hash).unwrap();
        if !make_file_alias(&live, &blob) {
            // Exercise the same refusal without Windows' file symlink privilege.
            fs::create_dir(&blob).unwrap();
        }

        let original_type = fs::symlink_metadata(&blob).unwrap().file_type();
        assert!(create(&cfg, None).unwrap_err().to_string().contains("not a regular file"));
        assert_eq!(fs::symlink_metadata(&blob).unwrap().file_type(), original_type);
        assert_eq!(fs::read(&live).unwrap(), b"attachment");
        assert!(published_snapshots_in(&cfg.backup_dir()).is_empty());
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
        let pinned = private_fs::pin_trusted_dir(&root.0).unwrap();
        assert!(publish_pool_blob(pinned.directory(), part.file_name().unwrap().to_str().unwrap(), "blob").is_err());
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

    /// Round 9/10 finding 10: internal read-only SQLite opens of copied/staged backup databases
    /// (`copy_blobs` and `copy_is_current`, as well as `take`) must redact raw SQLite/path errors
    /// with `"the snapshot's database could not be opened"`.
    #[test]
    fn copy_blobs_and_copy_is_current_open_errors_omit_paths_and_sqlite_details() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let path_marker = "synthetic-open-error-marker";
        let root = crate::private_fs::Tree(
            target.join(format!("backup-open-err-{path_marker}-{:016x}", rand::random::<u64>())),
        );
        fs::create_dir(&root.0).unwrap();
        let cfg = empty_data_dir(&root.0);
        let missing_db = root.0.join(format!("{path_marker}-missing.db"));
        let live = db::open(&cfg.db_path()).unwrap();

        let current_err = format!("{:#}", copy_is_current(&missing_db, &live).unwrap_err());
        assert!(!current_err.contains(path_marker), "{current_err}");
        assert_eq!(current_err, "the snapshot's database could not be opened");

        let claim = PoolLock::share(&private_root(&cfg.backup_dir()).unwrap()).unwrap();
        let blobs_err = format!("{:#}", copy_blobs(&cfg, &claim, &missing_db, &|_| Ok(())).unwrap_err());
        assert!(!blobs_err.contains(path_marker), "{blobs_err}");
        assert_eq!(blobs_err, "the snapshot's database could not be opened");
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
        // the check's own marker is the one thing it adds; there is one already (the writer's)
        let before = names();
        assert!(before.contains(&"chorus.db".to_string()) && before.contains(&"manifest.json".to_string()));
        assert!(before.contains(&VERIFIED.to_string()), "the writer checked the snapshot it published");
        let work = root.0.join("work");
        fs::create_dir(&work).unwrap();
        check_restorable(&snapshot, &work).unwrap();
        assert_eq!(names(), before, "the check reads the snapshot and writes nothing new into it");
        assert!(
            !names().iter().any(|name| name.ends_with("-wal") || name.ends_with("-shm")),
            "the check leaves no SQLite sidecar: {:?}",
            names()
        );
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
    fn rollback_retention_sweeps_an_aged_stage_without_excess_published_copies() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("backup-aged-rollback-{:016x}", rand::random::<u64>())));
        let cfg = empty_data_dir(&tree.0);
        let db = db::open(&cfg.db_path()).unwrap();
        capture_pre_migration(&cfg, &db).unwrap();
        let stage = cfg.backup_dir().join(rollback_stage_name(1));
        db::backup_to(&db, &stage).unwrap();
        let aged = std::time::SystemTime::now() - UNFINISHED_AFTER - Duration::from_secs(60);
        File::options().write(true).open(&stage).unwrap().set_times(fs::FileTimes::new().set_modified(aged)).unwrap();

        assert_eq!(rotate_pre_migration(&cfg).unwrap(), 0);
        assert!(!stage.exists());
    }

    #[test]
    fn a_nightly_snapshot_rotates_only_its_installations_old_pre_migration_copies() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree =
            crate::private_fs::Tree(target.join(format!("backup-premigrate-test-{:016x}", rand::random::<u64>())));
        fs::create_dir(&tree.0).unwrap();
        let cfg = empty_data_dir(&tree.0.join("live"));
        let foreign = empty_data_dir(&tree.0.join("foreign"));
        let root = cfg.backup_dir();
        create(&cfg, None).unwrap();
        let source = db::open(&cfg.db_path()).unwrap();
        for stamp in 2..=6 {
            db::backup_to(&source, &root.join(format!("pre-migrate-{stamp:013}.db"))).unwrap();
        }
        let foreign_copy = root.join("pre-migrate-0000000000001.db");
        db::backup_to(&db::open(&foreign.db_path()).unwrap(), &foreign_copy).unwrap();
        let unknown = root.join("pre-migrate-0000000000000.db");
        fs::write(&unknown, b"unknown rollback image").unwrap();
        let unrelated = root.join("pre-migrate-notes.db");
        fs::write(&unrelated, b"theirs").unwrap();
        let staged = root.join(format!("{UNFINISHED_PRE_MIGRATION}9999999999999.db"));
        fs::write(&staged, b"half a copy").unwrap();

        assert_eq!(rotate_pre_migration(&cfg).unwrap(), 3);
        for stamp in 2..=4 {
            assert!(!root.join(format!("pre-migrate-{stamp:013}.db")).exists());
        }
        for stamp in 5..=6 {
            assert!(root.join(format!("pre-migrate-{stamp:013}.db")).is_file());
        }
        assert_eq!(rollback_instance(&foreign_copy), instance(&db::open(&foreign.db_path()).unwrap()).unwrap());
        assert_eq!(fs::read(&unknown).unwrap(), b"unknown rollback image");
        assert_eq!(fs::read(&unrelated).unwrap(), b"theirs");
        let (_, pre, _) = snapshots_before_purge(&cfg);
        assert_eq!(pre.len(), 5, "purge lists owned, foreign, unknown and staged copies: {pre:?}");
        assert!(pre.contains(&staged));
    }

    /// Astra R6-1 (the blocker's sibling): sweeping an interrupted attempt removes only one this
    /// code marked and no run still holds. An unmarked look-alike — an owner's directory, anything —
    /// and a run that is still going are kept, and a published snapshot carries no marker.
    #[test]
    fn only_a_marked_and_unheld_unfinished_attempt_is_swept() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-sweep-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, _) = data_with_one_attachment(&src.0);
        let root = cfg.backup_dir();
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(MARKER), b"Chorus backups\n").unwrap();
        let abandoned = root.join(format!("{UNFINISHED}chorus-20200101-040000-0000aaaa"));
        fs::create_dir(&abandoned).unwrap();
        fs::write(abandoned.join("chorus.db"), b"plaintext of a killed run").unwrap();
        drop(crate::private_fs::RunLock::hold(&abandoned.join(crate::private_fs::SCRATCH_MARKER)).unwrap());
        let unmarked = root.join(format!("{UNFINISHED}chorus-20200101-040000-0000bbbb"));
        fs::create_dir(&unmarked).unwrap();
        fs::write(unmarked.join("notes.txt"), b"the owner's file").unwrap();
        let live = root.join(format!("{UNFINISHED}chorus-20200101-040000-0000cccc"));
        fs::create_dir(&live).unwrap();
        let held = crate::private_fs::RunLock::hold(&live.join(crate::private_fs::SCRATCH_MARKER)).unwrap();
        fs::write(live.join("chorus.db"), b"a run still writing").unwrap();
        // round 7 finding 3: rotation stages its restore check in this directory too; a killed one
        // (marked, nobody holding it) is swept by the same rule, a live one is not
        let crashed_check = root.join(format!("{}{:016x}", crate::private_fs::RESTORE_SCRATCH, rand::random::<u64>()));
        fs::create_dir(&crashed_check).unwrap();
        fs::create_dir(crashed_check.join("tree")).unwrap();
        fs::write(crashed_check.join("tree").join(DATABASE_NAME), b"a staged copy").unwrap();
        drop(crate::private_fs::RunLock::hold(&crashed_check.join(crate::private_fs::SCRATCH_MARKER)).unwrap());
        let live_check = root.join(format!("{}{:016x}", crate::private_fs::RESTORE_SCRATCH, rand::random::<u64>()));
        fs::create_dir(&live_check).unwrap();
        let check_held = crate::private_fs::RunLock::hold(&live_check.join(crate::private_fs::SCRATCH_MARKER)).unwrap();

        sweep_unfinished_path(&root, Duration::ZERO);
        assert!(!abandoned.exists(), "the marked attempt of a killed run is swept");
        assert_eq!(fs::read(unmarked.join("notes.txt")).unwrap(), b"the owner's file", "an unmarked one is kept");
        assert_eq!(fs::read(live.join("chorus.db")).unwrap(), b"a run still writing", "a live run's is kept");
        assert!(!crashed_check.exists(), "the restore check a killed run left is swept");
        assert!(live_check.join(crate::private_fs::SCRATCH_MARKER).is_file(), "a check still running is never swept");
        drop(held);
        drop(check_held);

        // what is published is a finished snapshot: no marker, and sweeping leaves it alone
        let published = create(&cfg, None).unwrap();
        assert!(!published.join(crate::private_fs::SCRATCH_MARKER).exists(), "no marker in a published snapshot");
        sweep_unfinished_path(&root, Duration::ZERO);
        assert!(published.join(MANIFEST_NAME).is_file(), "a published snapshot is never swept");
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Astra R6-11: a directory an older build left under a final-looking name with a half-written
    /// manifest is not today's backup, takes no retention slot ahead of a good copy, and is never
    /// deleted on the strength of its name.
    #[test]
    fn a_half_written_legacy_snapshot_is_ignored_by_scheduling_rotation_and_reporting() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-legacy-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let good = create(&cfg, None).unwrap();
        let older = root.join("chorus-20200101-040000-0000beef");
        fs::rename(&good, &older).unwrap();

        // what the previous writer's interruption leaves: its final name, an empty manifest
        let (stamp, _) = local_stamp().unwrap();
        let legacy = root.join(format!("chorus-{stamp}-0000000a"));
        fs::create_dir(&legacy).unwrap();
        fs::write(legacy.join(MANIFEST_NAME), b"").unwrap();
        fs::write(legacy.join(DATABASE_NAME), b"half a database").unwrap();

        assert_eq!(snapshots(&root).unwrap(), vec![older.clone()], "the half-written one is not listed");
        assert!(!has_snapshot_for(&cfg, &stamp[..8]).unwrap(), "today is not counted as done");
        rotate(&cfg).unwrap();
        assert!(legacy.is_dir(), "a name alone never deletes anything");
        assert!(older.join(MANIFEST_NAME).is_file(), "and it took no retention slot ahead of the good copy");
        assert_eq!(ineligible_snapshot_dirs(&root).len(), 1, "it is reported, not deleted");
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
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
        assert!(!has_snapshot_for(&cfg, &stamp[..8]).unwrap(), "the night is not counted as done");
        rotate(&cfg).unwrap();
        assert!(older.join(MANIFEST_NAME).is_file(), "rotation kept the good snapshot");
        let (nightly, _, _) = snapshots_before_purge(&cfg);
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
            fs::remove_dir_all(&kept).unwrap();
        }
        // one past each bound: refused, nothing published
        for limits in [(bytes - 1, MAX_INNER_MANIFEST_BLOBS), (MAX_INNER_MANIFEST_BYTES, 0)] {
            test_limits.set(limits);
            let error = format!("{:#}", create(&cfg, None).unwrap_err());
            assert!(error.contains("would not restore"), "{error}");
            // the older copy is still on disk (under these smaller bounds even the reader would
            // refuse its manifest, so it is not "listed" - Astra R6-11 - but nothing deleted it)
            assert!(older.join(MANIFEST_NAME).is_file(), "{limits:?}");
        }
        // and the nightly step reports the failure and does not rotate
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        assert!(runtime.block_on(run_local_nightly_step(&cfg)).is_none());
        assert!(older.join(MANIFEST_NAME).is_file(), "the good snapshot survived rotation");
        let conn = db::open(&cfg.db_path()).unwrap();
        assert!(db::meta(&conn, "last_error").unwrap().is_some_and(|e| e.contains("local nightly backup failed")));
        drop(conn);
        drop(test_limits);
        assert!(Snapshot::open(&older).is_ok(), "and still opens");
    }

    /// Astra R6-7: the shared pool holds no plaintext for ever. A pool file no retained snapshot
    /// names is reclaimed after rotation, together with the `part-`/`bad-` files a run leaves beside
    /// one; the file a retained snapshot names stays, and so does anything this code did not name.
    #[test]
    fn a_pool_file_leaves_with_the_last_snapshot_naming_it() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-pool-reclaim-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, hash) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let first = create(&cfg, None).unwrap();
        let older = root.join("chorus-20200101-040000-0000beef");
        fs::rename(&first, &older).unwrap();
        let first = older;
        let blob = blob_path(&root.join(BLOB_POOL), &hash).unwrap();
        assert!(blob.is_file());
        let part = blob.parent().unwrap().join(format!("{hash}.part-0000beef"));
        fs::write(&part, b"half a copy").unwrap();
        let bad = blob.parent().unwrap().join(format!("{hash}.bad-0000beef"));
        fs::write(&bad, b"wrong bytes").unwrap();
        let foreign = root.join(BLOB_POOL).join("zz").join("notes.txt");
        fs::create_dir_all(foreign.parent().unwrap()).unwrap();
        fs::write(&foreign, b"not a pool entry").unwrap();

        // the retained snapshot still names the attachment: only the run's leftovers go
        assert_eq!(reclaim_pool(&cfg).unwrap(), 2, "the part and aside files");
        assert!(blob.is_file(), "a retained snapshot's attachment stays");
        assert!(foreign.is_file(), "a file this code did not name is never removed");

        // the attachment is not in the next snapshot's database; rotation drops the one that named
        // it, and with it the pool's only reference
        db::open(&cfg.db_path()).unwrap().execute("DELETE FROM blob", []).unwrap();
        // its data is strictly newer than the first's (round 7: equal order deletes nothing)
        advance_op_log(&cfg);
        let newer = create(&cfg, None).unwrap();
        assert!(newer.is_dir());
        rotate(&cfg).unwrap();
        assert!(!first.exists(), "the older snapshot rotated out");
        assert!(!blob.exists(), "its attachment left the shared pool with it");
        assert!(foreign.is_file());
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Astra R6-3, round 7 finding 5, round 4 finding 2: a snapshot a restore would refuse - a live
    /// projection that disagrees with the op log - never displaces the last restorable copy. The
    /// writer no longer publishes one, so this fixture plants the disagreement in the published copy
    /// and re-digests its manifest: what a build that did not check before publishing, or damage
    /// afterwards, leaves behind still cannot cost the operator the copy a restore would take.
    /// The marker names the manifest that was checked, so the re-digested one stops counting: health
    /// skips it and shows the older good copy, and the night is taken again.
    #[test]
    fn rotation_keeps_the_last_restorable_copy_over_a_snapshot_a_restore_would_refuse() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-unrestorable-{:016x}", rand::random::<u64>())));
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

        let newer = create(&cfg, None).unwrap();
        // the copy's projections disagree with its op log; its SQLite and its manifest are healthy
        // (the digest is recomputed, so the checksum is not what a restore would refuse it for)
        {
            let conn = db::open(&newer.join(DATABASE_NAME)).unwrap();
            conn.execute(
                "INSERT INTO pref(account_id,device_id,key,value,hlc) VALUES ('alice','','stray','true','1-0-0')",
                [],
            )
            .unwrap();
        }
        let mut manifest = read_bounded_manifest(&newer).unwrap();
        manifest.database_sha256 = digest(&newer.join(DATABASE_NAME)).unwrap().0;
        fs::write(newer.join(MANIFEST_NAME), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
        let work = src.0.join("work");
        fs::create_dir(&work).unwrap();
        let refused = check_restorable(&newer, &work).unwrap_err();
        assert!(format!("{refused:#}").contains("projection mismatch"), "{refused:#}");
        check_restorable(&older, &work).unwrap();

        // the marker names the manifest the check accepted; the re-digested one is not that manifest
        assert!(!is_verified(&newer), "a snapshot whose manifest changed after its check is not verified");
        assert!(is_verified(&older));
        // health names only a verified snapshot, so it skips the damaged one and shows the older copy
        let older_at = read_bounded_manifest(&older).unwrap().created_at_ms;
        let older_bytes = Snapshot::open(&older).unwrap().content_bytes().unwrap();
        assert_eq!(
            crate::health::latest_backup(&cfg).unwrap(),
            Some(serde_json::json!({"at": older_at, "size_bytes": older_bytes})),
            "health reported the damaged copy instead of the older good one"
        );
        // ... and the night is not counted as done, so the nightly step takes another backup
        let (stamp, _) = local_stamp().unwrap();
        assert!(!has_snapshot_for(&cfg, &stamp[..8]).unwrap(), "the damaged copy counted the night as done");

        rotate(&cfg).unwrap();
        assert!(older.join(MANIFEST_NAME).is_file(), "the last restorable copy survives");
        assert!(newer.join(MANIFEST_NAME).is_file(), "the refusing copy is kept too, not reported as good");

        // the nightly step makes the replacement the damaged copy could not stand in for
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        assert!(runtime.block_on(run_local_nightly_step(&cfg)).is_some(), "no replacement was taken");
        assert!(newer.join(MANIFEST_NAME).is_file(), "and rotation never deletes the unverified copy");
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 4 finding 2: a backup made before the marker existed (the first rotation after an
    /// upgrade) is checked once by the restore's own path, marked, and then counts like any other -
    /// an upgrade neither hides a good old backup from health nor lets rotation delete it.
    #[test]
    fn a_snapshot_from_before_the_marker_is_checked_once_and_kept() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-legacy-marker-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let good = create(&cfg, None).unwrap();
        let legacy = root.join("chorus-20200101-040000-0000beef");
        fs::rename(&good, &legacy).unwrap();
        // what an older build left: a published snapshot and no marker
        fs::remove_file(legacy.join(VERIFIED)).unwrap();
        assert!(!is_verified(&legacy));
        assert!(snapshots(&root).unwrap().is_empty(), "an unmarked snapshot is not listed yet");
        assert!(crate::health::latest_backup(&cfg).unwrap().is_none(), "nor reported as a good backup");
        let (stamp, _) = local_stamp().unwrap();
        assert!(!has_snapshot_for(&cfg, &stamp[..8]).unwrap(), "nor counted as a backup");

        rotate(&cfg).unwrap();
        assert!(is_verified(&legacy), "rotation checked the old copy once and marked it");
        assert!(legacy.join(MANIFEST_NAME).is_file(), "and kept it: nothing newer is known good");
        assert_eq!(snapshots(&root).unwrap(), vec![legacy.clone()], "it counts again");
        assert!(crate::health::latest_backup(&cfg).unwrap().is_some(), "and health reports it again");
        // a second rotation does not need the expensive check again: the marker is the answer
        let checked = fs::read(legacy.join(VERIFIED)).unwrap();
        rotate(&cfg).unwrap();
        assert_eq!(fs::read(legacy.join(VERIFIED)).unwrap(), checked, "the marker was not rewritten");
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 5 rule 1 (D-466): rotation's upgrade pass checks a legacy snapshot once, but a check
    /// that fails must not let the pool's reclaim delete what that complete snapshot's manifest
    /// names - the directory is kept because it may be the only copy, and so are its attachments.
    /// The keep set is every complete snapshot's manifest on disk, not only the ones a restore has
    /// accepted.
    #[test]
    fn a_legacy_snapshot_whose_check_fails_keeps_its_pool_copy_through_rotation() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-legacy-fails-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, hash) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let good = create(&cfg, None).unwrap();
        let legacy = root.join("chorus-20200101-040000-0000beef");
        fs::rename(&good, &legacy).unwrap();
        // an older build's snapshot: no marker, and a database that no longer matches its manifest
        fs::remove_file(legacy.join(VERIFIED)).unwrap();
        {
            let conn = db::open(&legacy.join(DATABASE_NAME)).unwrap();
            conn.execute_batch("PRAGMA user_version = 7").unwrap();
        }
        let pooled = blob_path(&root.join(BLOB_POOL), &hash).unwrap();
        assert!(pooled.is_file(), "the fixture has the attachment in the backup pool");

        rotate(&cfg).unwrap();

        assert!(legacy.join(MANIFEST_NAME).is_file(), "the complete legacy snapshot is kept");
        assert!(!is_verified(&legacy), "the failing check marked nothing");
        assert!(pooled.is_file(), "rotation's reclaim took the legacy snapshot's only attachment");
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Three snapshots for rotation's newer-keeper rule: `keep_daily = 1`, `keep_weekly = 2`, so
    /// A (Wednesday) is the daily keeper, B (the Tuesday before, same week) is doomed and C (the
    /// Tuesday of the week before) is the weekly keeper. B alone names one attachment; returns the
    /// config, the three paths and that attachment's pool path. `a_newer` advances the op log before
    /// A is taken, so A's data is strictly newer than B's; otherwise the two hold the same purge
    /// generation and the same last op.
    fn keepers_around_a_doomed_snapshot(root: &Path, a_newer: bool) -> (Config, [PathBuf; 3], PathBuf) {
        let mut cfg = empty_data_dir(root);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 2;
        cfg.backup.keep_monthly = 0;
        let backups = cfg.backup_dir();
        let c = create(&cfg, None).unwrap();
        let hash = add_attachment(&cfg);
        let b = create(&cfg, None).unwrap();
        // the attachment leaves the live data without a purge, so A (taken after it) does not name it
        // and holds the same purge generation and op log as B
        db::open(&cfg.db_path()).unwrap().execute("DELETE FROM blob", []).unwrap();
        if a_newer {
            advance_op_log(&cfg);
        }
        let a = create(&cfg, None).unwrap();
        let named = [
            backups.join("chorus-20260107-040000-0000000a"),
            backups.join("chorus-20260106-040000-0000000b"),
            backups.join("chorus-20251230-040000-0000000c"),
        ];
        for (from, to) in [a, b, c].iter().zip(&named) {
            fs::rename(from, to).unwrap();
        }
        let pooled = blob_path(&backups.join(BLOB_POOL), &hash).unwrap();
        assert!(pooled.is_file(), "the fixture has B's attachment in the pool");
        let names = |snapshot: &Path| read_bounded_manifest(snapshot).unwrap().blobs.iter().any(|b| b.hash == hash);
        assert!(!names(&named[0]) && names(&named[1]) && !names(&named[2]), "B alone names the attachment");
        (cfg, named, pooled)
    }

    /// Round 6 finding 1 (D-466): a doomed snapshot leaves only when a verified keeper NEWER than it
    /// passes the restore's check. A (newest, kept daily) is damaged after its marker was written and
    /// fails; C (older than B, kept weekly) passes. C replaces only copies older than C, so it must
    /// not authorize deleting B - and with B kept, reclaim keeps the attachment only B names, which
    /// may be its last backup copy.
    #[test]
    fn an_older_passing_keeper_does_not_authorize_deleting_a_newer_doomed_snapshot() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-newer-keeper-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, [a, b, c], pooled) = keepers_around_a_doomed_snapshot(&src.0, true);
        // A's database changes under an unchanged manifest: its marker still matches, its check fails
        let whole = fs::read(a.join(DATABASE_NAME)).unwrap();
        {
            let conn = db::open(&a.join(DATABASE_NAME)).unwrap();
            conn.execute_batch("PRAGMA user_version = 7").unwrap();
        }
        assert!(is_verified(&a) && is_verified(&b) && is_verified(&c));
        let work = src.0.join("work");
        fs::create_dir(&work).unwrap();
        assert!(check_restorable(&c, &work).is_ok(), "and C passes it");

        rotate(&cfg).unwrap();
        assert!(!is_verified(&a), "rotation must clear a stale verified marker when A fails restore");
        assert!(b.join(MANIFEST_NAME).is_file(), "C, older than B, authorized deleting B");
        assert!(pooled.is_file(), "reclaim took the attachment only B names");
        assert!(a.join(MANIFEST_NAME).is_file() && c.join(MANIFEST_NAME).is_file(), "both keepers stay");

        // the control: once a keeper newer than B passes, B goes, and its attachment with it
        fs::write(a.join(DATABASE_NAME), &whole).unwrap();
        assert!(check_restorable(&a, &work).is_ok(), "A is whole again");
        assert!(is_verified(&a), "check_restorable re-marks the repaired copy");
        rotate(&cfg).unwrap();
        assert!(!b.exists(), "a verified newer keeper replaces B");
        assert!(!pooled.exists(), "and B's attachment leaves the pool with it");
        fs::remove_dir_all(cfg.backup_dir()).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 7 item 1 (D-466): equal data order is not newer data. A and B hold the same purge
    /// generation and the same last op, and B alone names an attachment, so A (whole, retained,
    /// passing, named newer) does not contain everything B does: B and its attachment stay. Renaming
    /// the keeper to a newer-looking name changes nothing - a name is never data.
    #[test]
    fn equal_content_order_does_not_authorize_snapshot_deletion() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-equal-order-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, [a, b, c], pooled) = keepers_around_a_doomed_snapshot(&src.0, false);
        let work = src.0.join("work");
        fs::create_dir(&work).unwrap();
        assert!(check_restorable(&a, &work).is_ok(), "the fixture's A is whole and passes");

        rotate(&cfg).unwrap();
        assert!(b.join(MANIFEST_NAME).is_file(), "a keeper with equal data order deleted B");
        assert!(pooled.is_file(), "reclaim took the attachment only B names");
        assert!(a.join(MANIFEST_NAME).is_file() && c.join(MANIFEST_NAME).is_file());

        // the keeper renamed to a newer-looking name (the same week as B, so B is still doomed)
        let renamed = cfg.backup_dir().join("chorus-20260111-235959-0000000a");
        fs::rename(&a, &renamed).unwrap();
        assert!(is_verified(&renamed), "the renamed keeper still counts");
        rotate(&cfg).unwrap();
        assert!(b.join(MANIFEST_NAME).is_file(), "a keeper renamed newer, with equal data order, deleted B");
        assert!(pooled.is_file(), "and reclaim took B's attachment");
        fs::remove_dir_all(cfg.backup_dir()).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Three snapshots for rotation's round-9 superset rule (D-484): A (Wednesday) is the daily
    /// keeper, B (the Tuesday before, same week) is doomed and C (the Tuesday of the week before) is
    /// the weekly keeper. A and B hold the same data order - no op is written between them - and
    /// both name the same attachment; C, taken before the attachment, names nothing. Returns the
    /// config, the three paths and that attachment's pool path.
    fn equal_order_keepers(root: &Path) -> (Config, [PathBuf; 3], PathBuf) {
        let mut cfg = empty_data_dir(root);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 2;
        cfg.backup.keep_monthly = 0;
        let backups = cfg.backup_dir();
        let c = create(&cfg, None).unwrap();
        let hash = add_attachment(&cfg);
        let b = create(&cfg, None).unwrap();
        let a = create(&cfg, None).unwrap();
        let named = [
            backups.join("chorus-20260107-040000-0000000a"),
            backups.join("chorus-20260106-040000-0000000b"),
            backups.join("chorus-20251230-040000-0000000c"),
        ];
        for (from, to) in [a, b, c].iter().zip(&named) {
            fs::rename(from, to).unwrap();
        }
        let pooled = blob_path(&backups.join(BLOB_POOL), &hash).unwrap();
        assert!(pooled.is_file(), "the fixture has the attachment in the pool");
        let names = |snapshot: &Path| read_bounded_manifest(snapshot).unwrap().blobs.iter().any(|b| b.hash == hash);
        assert!(names(&named[0]) && names(&named[1]) && !names(&named[2]), "A and B name the attachment");
        assert_eq!(content_order(&named[0]), content_order(&named[1]), "A and B hold the same data order");
        (cfg, named, pooled)
    }

    /// D-484: a doomed copy may go when a retained, verified copy with the same data order names
    /// every attachment it names - nothing unique is lost. B is doomed; A (same data, both name the
    /// attachment) replaces it. C, which names nothing, could not have.
    #[test]
    fn an_equal_order_keeper_that_names_every_attachment_deletes_the_doomed_copy() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-superset-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, [a, b, c], pooled) = equal_order_keepers(&src.0);
        rotate(&cfg).unwrap();
        assert!(!b.exists(), "a keeper with equal data order and every attachment deleted nothing");
        assert!(a.join(MANIFEST_NAME).is_file() && c.join(MANIFEST_NAME).is_file(), "both keepers stay");
        assert!(pooled.is_file(), "reclaim took the attachment that A still names");
        fs::remove_dir_all(cfg.backup_dir()).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// D-484: a copy on another branch never authorizes a deletion, even when it holds the same data
    /// order and names every attachment the doomed copy names. Only the live branch's copies are
    /// compared; a copy of the same data on the live branch then does delete the doomed one, so the
    /// branch - not the attachment set - is what kept it.
    #[test]
    fn a_copy_on_another_branch_never_authorizes_deleting_by_its_attachments() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src =
            crate::private_fs::Tree(target.join(format!("backup-superset-branch-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, hash) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let doomed = rename_night(&root, create(&cfg, None).unwrap(), "20260106", "0000000b");
        let other = "0123456789abcdef0123456789abcdef";
        {
            let conn = db::open(&cfg.db_path()).unwrap();
            db::set_meta(&conn, BRANCH_ID, other).unwrap();
        }
        let keeper = rename_night(&root, create(&cfg, None).unwrap(), "20260107", "0000000a");
        {
            let conn = db::open(&cfg.db_path()).unwrap();
            db::set_meta(&conn, BRANCH_ID, LEGACY_BRANCH).unwrap();
        }
        let pooled = blob_path(&root.join(BLOB_POOL), &hash).unwrap();
        assert_eq!(snapshot_branch(&keeper).as_deref(), Some(other), "the fixture's keeper is on another branch");
        assert_eq!(content_order(&keeper), content_order(&doomed), "the fixture's copies hold the same data");
        assert!(pooled.is_file(), "the fixture's attachment is in the pool");

        rotate(&cfg).unwrap();
        assert!(doomed.join(MANIFEST_NAME).is_file(), "a copy on another branch authorized deleting it");
        assert!(pooled.is_file(), "reclaim took the attachment the doomed copy names");
        assert_eq!(kept_from_before_a_restore(&cfg), 1, "the other branch's copy stays for the owner");

        let same = rename_night(&root, create(&cfg, None).unwrap(), "20260108", "0000000a");
        assert_eq!(snapshot_branch(&same).as_deref(), Some(LEGACY_BRANCH));
        rotate(&cfg).unwrap();
        assert!(!doomed.exists(), "a live-branch keeper with the same data deleted nothing");
        assert!(same.join(MANIFEST_NAME).is_file() && keeper.join(MANIFEST_NAME).is_file(), "both keepers stay");
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// D-484: an unverified K never deletes. A healthy copy rotation has not checked gets its marker
    /// from the upgrade pass, so the fixture is one whose check fails: its database changed under an
    /// unchanged manifest, and its marker is gone. It stays unverified and B stays - until the same
    /// copy is whole again and the next rotation marks it.
    #[test]
    fn an_unverified_keeper_never_deletes() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src =
            crate::private_fs::Tree(target.join(format!("backup-superset-unverified-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, [a, b, c], pooled) = equal_order_keepers(&src.0);
        let whole = fs::read(a.join(DATABASE_NAME)).unwrap();
        fs::remove_file(a.join(VERIFIED)).unwrap();
        {
            let conn = db::open(&a.join(DATABASE_NAME)).unwrap();
            conn.execute_batch("PRAGMA user_version = 7").unwrap();
        }

        rotate(&cfg).unwrap();
        assert!(!is_verified(&a), "a copy whose restore check failed was marked anyway");
        assert!(b.join(MANIFEST_NAME).is_file(), "an unverified keeper deleted a copy");
        assert!(pooled.is_file(), "reclaim took the attachment the doomed copy names");

        // the control: whole again, the next rotation checks and marks it, and then it may replace B
        fs::write(a.join(DATABASE_NAME), &whole).unwrap();
        rotate(&cfg).unwrap();
        assert!(is_verified(&a), "the next rotation did not mark the whole copy");
        assert!(!b.exists(), "a verified equal-order keeper with every attachment deleted nothing");
        assert!(c.join(MANIFEST_NAME).is_file(), "the weekly keeper stays");
        fs::remove_dir_all(cfg.backup_dir()).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// D-484: a future-dated K is judged by its data, not its name. The keeper's name sorts into
    /// 2027 (a clock that ran ahead), its data order equals the doomed copy's and it names the same
    /// attachment: the deletion is safe because nothing unique is lost, not because of the name.
    /// (`a_keeper_named_newer_by_a_skewed_clock_does_not_delete_newer_data` is the other side: a
    /// future name over older data decides nothing.)
    #[test]
    fn a_future_dated_keeper_is_judged_by_its_data_not_its_name() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src =
            crate::private_fs::Tree(target.join(format!("backup-superset-future-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let doomed = rename_night(&root, create(&cfg, None).unwrap(), "20260106", "0000000b");
        let keeper = rename_night(&root, create(&cfg, None).unwrap(), "20270106", "0000000a");
        assert_eq!(content_order(&keeper), content_order(&doomed), "the fixture's copies hold the same data");

        rotate(&cfg).unwrap();
        assert!(!doomed.exists(), "a future-dated keeper with the same data deleted nothing");
        assert!(keeper.join(MANIFEST_NAME).is_file(), "the keeper stays");
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// D-484: two copies published within one clock second are not ordered by their names - only the
    /// random hex differs - so the equal-data rule treats them as a tie: neither replaces the other,
    /// whatever their hex order (retention keeps the higher name and dooms the other). A copy with a
    /// later stamp and the same data does replace both.
    #[test]
    fn a_copy_published_in_the_same_second_is_not_replaced() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src =
            crate::private_fs::Tree(target.join(format!("backup-superset-same-second-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let higher = rename_night(&root, create(&cfg, None).unwrap(), "20260106", "ffffffff");
        let lower = rename_night(&root, create(&cfg, None).unwrap(), "20260106", "00000000");
        assert_eq!(snapshot_stamp(&higher), snapshot_stamp(&lower), "the fixture's copies share a stamp");
        assert_eq!(content_order(&higher), content_order(&lower), "the fixture's copies hold the same data");

        rotate(&cfg).unwrap();
        assert!(
            higher.join(MANIFEST_NAME).is_file() && lower.join(MANIFEST_NAME).is_file(),
            "a same-second copy was treated as newer data"
        );

        let later = rename_night(&root, create(&cfg, None).unwrap(), "20260107", "00000000");
        rotate(&cfg).unwrap();
        assert!(!lower.exists() && !higher.exists(), "a copy with a later stamp did not replace the same-second ones");
        assert_eq!(snapshot_dirs(&root), vec![later]);
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// A clock setback while only the quota changes reverses the names and both wall
    /// timestamps. By rotation time both timestamps are in the past.
    #[test]
    fn a_clock_correction_keeps_the_actual_later_quota_after_wall_time_catches_up() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-clock-setback-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let conn = db::open(&cfg.db_path()).unwrap();

        crate::accounts::set_quota(&conn, "owner", Some(100), 1_000).unwrap();
        let older = root.join("chorus-20260405-120005-0000000b");
        fs::rename(create(&cfg, None).unwrap(), &older).unwrap();
        crate::accounts::set_quota(&conn, "owner", Some(200), 2_000).unwrap();
        let newer = root.join("chorus-20260405-120002-0000000a");
        fs::rename(create(&cfg, None).unwrap(), &newer).unwrap();
        drop(conn);

        let work = src.0.join("work");
        fs::create_dir(&work).unwrap();
        let caught_up = now_ms();
        for (path, wall) in [(&older, caught_up - 1_000), (&newer, caught_up - 4_000)] {
            let mut manifest = read_bounded_manifest(path).unwrap();
            manifest.created_at_ms = wall;
            manifest.captured_at_ms = Some(wall);
            fs::write(path.join(MANIFEST_NAME), serde_json::to_vec(&manifest).unwrap()).unwrap();
            check_restorable(path, &work).unwrap();
        }
        assert!(older.file_name() > newer.file_name());
        assert_eq!(content_order(&older), content_order(&newer));
        assert_eq!(restored_quota(&older, &src.0, "restore-before"), Some(100));
        rotate(&cfg).unwrap();
        assert_eq!(published_snapshots_in(&root), vec![newer.clone()]);
        assert_eq!(restored_quota(&newer, &src.0, "restore-after"), Some(200));
    }

    #[test]
    fn missing_damaged_and_rolled_back_capture_state_start_incomparable_epochs() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree =
            crate::private_fs::Tree(target.join(format!("backup-capture-recovery-{:016x}", rand::random::<u64>())));
        fs::create_dir(&tree.0).unwrap();
        for fault in ["missing", "damaged", "rolled back"] {
            let mut cfg = empty_data_dir(&tree.0.join(fault));
            cfg.backup.keep_daily = 1;
            cfg.backup.keep_weekly = 0;
            cfg.backup.keep_monthly = 0;
            let root = cfg.backup_dir();
            let state = root.join(crate::private_fs::CAPTURE_LOCK);
            let first = rename_night(&root, create(&cfg, None).unwrap(), "20260101", "0000000a");
            let first_state = fs::read(&state).unwrap();
            let second = rename_night(&root, create(&cfg, None).unwrap(), "20260102", "0000000a");
            let order = |path: &Path| read_bounded_manifest(path).unwrap().capture_order.unwrap();
            assert!(order(&second).later_than(&order(&first), &order(&first).pool));

            match fault {
                "missing" => fs::remove_file(&state).unwrap(),
                "damaged" => fs::write(&state, b"truncated").unwrap(),
                "rolled back" => fs::write(&state, &first_state).unwrap(),
                _ => unreachable!(),
            }
            let recovered = rename_night(&root, create(&cfg, None).unwrap(), "20260103", "0000000a");
            assert_ne!(order(&recovered).epoch, order(&second).epoch, "{fault}");
            assert!(order(&recovered).ordinal > order(&second).ordinal, "{fault}");
            let next = rename_night(&root, create(&cfg, None).unwrap(), "20260104", "0000000a");
            assert!(order(&next).later_than(&order(&recovered), &order(&next).pool), "{fault}");

            rotate(&cfg).unwrap();
            assert!(second.is_dir() && next.is_dir(), "ambiguous prior capture must stay after {fault}");
            assert!(!recovered.exists(), "recovering a new epoch must still bound idle growth after {fault}");
        }
    }

    /// Round 9/10 finding 2b: a verified copy whose manifest `created_at_ms` is in the future
    /// (skewed clock jumped ahead) must not delete an equal-data present copy; `same_data_covered`
    /// requires `keeper.created_at_ms <= now_ms()`.
    #[test]
    fn a_future_clock_created_at_copy_does_not_delete_equal_data_present_copy() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src =
            crate::private_fs::Tree(target.join(format!("backup-superset-future-utc-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let present = rename_night(&root, create(&cfg, None).unwrap(), "20260106", "0000000b");
        let future = rename_night(&root, create(&cfg, None).unwrap(), "20270106", "0000000a");

        let mut future_manifest = read_bounded_manifest(&future).unwrap();
        future_manifest.created_at_ms = now_ms() + 3_600_000;
        fs::write(future.join(MANIFEST_NAME), serde_json::to_vec_pretty(&future_manifest).unwrap()).unwrap();
        fs::remove_file(future.join(VERIFIED)).unwrap();
        let work = src.0.join("work");
        fs::create_dir(&work).unwrap();
        check_restorable(&future, &work).unwrap();

        assert!(future.file_name() > present.file_name());
        assert_eq!(content_order(&future), content_order(&present));
        assert!(is_verified(&future));
        assert!(read_bounded_manifest(&future).unwrap().created_at_ms > now_ms());

        rotate(&cfg).unwrap();
        assert!(
            present.join(MANIFEST_NAME).is_file(),
            "a future-clock copy must not delete an equal-data present copy"
        );
        assert!(future.join(MANIFEST_NAME).is_file(), "the keeper stays");
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// One nightly step, as the server's loop runs it.
    fn night(cfg: &Config) -> Option<PathBuf> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(run_local_nightly_step(cfg))
    }

    /// Move a snapshot to a night whose date the nightly has not seen yet, so "today already has a
    /// copy" is not what keeps the next night from taking one. The marker and the manifest it
    /// certifies move with the directory unchanged.
    fn rename_night(root: &Path, snapshot: PathBuf, day: &str, rand: &str) -> PathBuf {
        let named = root.join(format!("chorus-{day}-040000-{rand}"));
        fs::rename(&snapshot, &named).unwrap();
        named
    }

    /// D-484: the nightly always takes a copy, and the copy after a write holds that write. The
    /// night no longer compares the live data with an older copy and decides to take none (round
    /// 8's skip is gone); rotation bounds the copies by the retention schedule instead
    /// (`idle_nightlies_keep_a_bounded_number_of_copies`).
    #[test]
    fn a_write_between_nights_is_in_the_next_nights_copy() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-night-write-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.time = "00:00".into();
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();

        let first = night(&cfg).expect("the first night takes a copy");
        let held = rename_night(&root, first, "20260110", "0000000a");
        let before = content_order(&held).unwrap();
        let written = advance_op_log(&cfg);
        let taken = night(&cfg).expect("a night after a write takes a copy (D-484)");
        assert!(taken.join(VERIFIED).is_file(), "the new copy was not verified");
        assert_eq!(content_order(&taken).unwrap().1, written, "the new copy does not hold the write");
        assert!(
            content_order(&taken).unwrap() > before,
            "the new copy does not hold data newer than the first night's"
        );
        assert_eq!(snapshot_dirs(&root), vec![taken], "the older copy should have rotated out (keep_daily = 1)");
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// D-484: every night takes a copy, so an idle server is bounded by rotation, not by a skip.
    /// With `keep_daily = 1`, four idle nights leave one copy: each night's copy holds the same data
    /// order and names the same attachment as the night before's, so the older one may go.
    #[test]
    fn idle_nightlies_keep_a_bounded_number_of_copies() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-idle-bounded-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.time = "00:00".into();
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();

        let first = night(&cfg).expect("the first night takes a copy");
        let mut held = rename_night(&root, first, "20260101", "0000000a");
        let mut held_order = content_order(&held).unwrap();
        for day in ["20260102", "20260103", "20260104"] {
            let taken = night(&cfg).expect("an idle night takes a copy (D-484)");
            assert!(taken.join(VERIFIED).is_file(), "the night's copy was not verified");
            assert_eq!(content_order(&taken), Some(held_order), "an idle night copied other data");
            assert_eq!(snapshot_dirs(&root), vec![taken.clone()], "the idle nights grew past one copy");
            held = rename_night(&root, taken, day, "0000000a");
            held_order = content_order(&held).unwrap();
        }
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 9/10 finding 4: when a future-dated stale copy occupies the single retained slot and
    /// therefore refuses to authorize deleting newer doomed snapshots, surviving doomed copies
    /// must be promoted into `keepers` so the newest healthy one replaces older doomed nights
    /// instead of letting every subsequent night pile up forever.
    #[test]
    fn a_future_dated_stale_keeper_does_not_cause_unbounded_nightly_growth() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-future-growth-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let mut cfg = empty_data_dir(&src.0);
        cfg.backup.time = "00:00".into();
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();

        // Future-dated copy lacking the later attachment: takes the one retained slot in `kept`,
        // yet can never replace copies that name the attachment.
        let future_stale = rename_night(&root, create(&cfg, None).unwrap(), "20270106", "0000000a");
        fs::remove_file(root.join(crate::private_fs::CAPTURE_LOCK)).unwrap();
        let _hash = add_attachment(&cfg);

        for day in ["20260101", "20260102", "20260103", "20260104"] {
            std::thread::sleep(Duration::from_millis(2));
            let taken = night(&cfg).expect("the night takes a copy");
            assert_eq!(
                snapshot_dirs(&root),
                vec![future_stale.clone(), taken.clone()],
                "the surviving newer copy must replace older doomed nights instead of growing unboundedly"
            );
            rename_night(&root, taken, day, "0000000a");
        }
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// What the restored branch does after the restore, in round 7 item 2's sequence.
    #[derive(Clone, Copy)]
    enum AfterRestore {
        /// writes one op past the last op the pre-restore copy holds
        Writes,
        /// commits a purge, which raises the purge generation
        Purges,
    }

    /// Round 7 item 2's sequence (the review's): O holds ops 1-50, P ops 1-100 and the one copy of
    /// attachment H; O is restored into a new data directory, the restored server writes past P's
    /// last op (or purges), and takes N. The live database starts on `branch` (`None`: a database
    /// from before branches existed), and with `legacy_manifests` O's and P's manifests are the ones
    /// an older build wrote (no `branch_id`). Returns the restored server's config, `[O, P, N]` and
    /// H's pool path.
    fn a_restore_from_an_older_backup(
        root: &Path,
        branch: Option<&str>,
        legacy_manifests: bool,
        after: AfterRestore,
    ) -> (Config, [PathBuf; 3], PathBuf) {
        let live = root.join("live");
        fs::create_dir(&live).unwrap();
        let mut cfg = empty_data_dir(&live);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let backups = cfg.backup_dir();
        {
            let conn = db::open(&cfg.db_path()).unwrap();
            if let Some(branch) = branch {
                db::set_meta(&conn, "branch_id", branch).unwrap();
            }
            (1..=50).for_each(|seq| write_op(&conn, seq));
        }
        let o = backups.join("chorus-20260101-040000-0000000a");
        fs::rename(create(&cfg, None).unwrap(), &o).unwrap();
        let hash = add_attachment(&cfg);
        {
            let conn = db::open(&cfg.db_path()).unwrap();
            (51..=100).for_each(|seq| write_op(&conn, seq));
        }
        let p = backups.join("chorus-20260102-040000-0000000b");
        fs::rename(create(&cfg, None).unwrap(), &p).unwrap();
        let work = root.join("work");
        fs::create_dir(&work).unwrap();
        if legacy_manifests {
            for snapshot in [&o, &p] {
                let mut manifest: serde_json::Value =
                    serde_json::from_slice(&fs::read(snapshot.join(MANIFEST_NAME)).unwrap()).unwrap();
                manifest.as_object_mut().unwrap().remove("branch_id");
                fs::write(snapshot.join(MANIFEST_NAME), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
                fs::remove_file(snapshot.join(VERIFIED)).unwrap();
                check_restorable(snapshot, &work).unwrap();
            }
        }
        let pooled = blob_path(&backups.join(BLOB_POOL), &hash).unwrap();
        assert!(pooled.is_file(), "the fixture has P's attachment in the pool");

        let restored = root.join("restored");
        restore(&o, &restored).unwrap();
        let mut after_cfg = Config::default();
        after_cfg.server.data_dir = restored;
        after_cfg.backup = cfg.backup.clone();
        after_cfg.backup.dir = Some(backups.clone());
        {
            let conn = db::open(&after_cfg.db_path()).unwrap();
            match after {
                AfterRestore::Writes => write_op(&conn, 101),
                AfterRestore::Purges => db::set_meta(&conn, "purge_generation", "1").unwrap(),
            }
        }
        let n = backups.join("chorus-20260103-040000-0000000c");
        fs::rename(create(&after_cfg, None).unwrap(), &n).unwrap();
        // the counter pair alone ranks N above P: only the lineage tells them apart
        assert!(content_order(&n) > content_order(&p), "the fixture's N looks newer than P by its counters");
        (after_cfg, [o, p, n], pooled)
    }

    /// Round 7 item 2 (D-466): a restore starts a new branch, and a snapshot on another branch is
    /// never deleted automatically. P holds ops 51-100 and an attachment no other copy holds; after
    /// O (seq 50) is restored and the new branch writes seq 101 and takes N, N's counters are higher
    /// than P's but N does not hold P's rolled-back ops - so rotation keeps P, its attachment and O.
    /// The new branch still rotates its own copies.
    #[test]
    fn a_post_restore_branch_never_authorizes_deleting_pre_restore_data() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-branch-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, [o, p, n], pooled) =
            a_restore_from_an_older_backup(&src.0, Some(EARLIER_BRANCH), false, AfterRestore::Writes);

        rotate(&cfg).unwrap();
        assert!(p.join(MANIFEST_NAME).is_file(), "a post-restore branch deleted the pre-restore copy");
        assert!(pooled.is_file(), "and reclaim took its unique attachment");
        assert!(o.join(MANIFEST_NAME).is_file(), "the copy the restore came from is kept too");
        assert!(n.join(MANIFEST_NAME).is_file());

        // the control: on its own branch, a strictly newer copy still replaces an older one
        advance_op_log(&cfg);
        let n2 = cfg.backup_dir().join("chorus-20260104-040000-0000000d");
        fs::rename(create(&cfg, None).unwrap(), &n2).unwrap();
        rotate(&cfg).unwrap();
        assert!(!n.exists(), "the new branch's own older copy rotates out");
        assert!(p.join(MANIFEST_NAME).is_file() && o.join(MANIFEST_NAME).is_file() && pooled.is_file());
        fs::remove_dir_all(cfg.backup_dir()).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// A branch id the live database got from an earlier restore.
    const EARLIER_BRANCH: &str = "0123456789abcdef0123456789abcdef";

    /// Round 7 item 2, the purge variant: a purge on the restored branch raises its generation, so
    /// N outranks P by the purge counter alone, before its op log catches up. P stays.
    #[test]
    fn a_purge_on_a_post_restore_branch_never_authorizes_deleting_pre_restore_data() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-branch-purge-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, [o, p, n], pooled) =
            a_restore_from_an_older_backup(&src.0, Some(EARLIER_BRANCH), false, AfterRestore::Purges);
        assert_eq!(snapshot_generation(&n), Some(1));
        assert_eq!(snapshot_generation(&p), Some(0));

        rotate(&cfg).unwrap();
        assert!(p.join(MANIFEST_NAME).is_file(), "a purge on the restored branch deleted the pre-restore copy");
        assert!(pooled.is_file(), "and reclaim took its unique attachment");
        assert!(o.join(MANIFEST_NAME).is_file() && n.join(MANIFEST_NAME).is_file());
        fs::remove_dir_all(cfg.backup_dir()).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 7 item 2, the legacy variant: a database and snapshots from before branches existed
    /// (no `branch_id` in `server_meta`, manifests an older build wrote) are the legacy branch. The
    /// first restore moves the live database off it, so every legacy snapshot is the owner's to
    /// remove from then on.
    #[test]
    fn a_restore_from_a_legacy_snapshot_never_lets_rotation_delete_legacy_data() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-branch-legacy-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, [o, p, n], pooled) = a_restore_from_an_older_backup(&src.0, None, true, AfterRestore::Writes);

        rotate(&cfg).unwrap();
        assert!(p.join(MANIFEST_NAME).is_file(), "a post-restore branch deleted a legacy snapshot");
        assert!(pooled.is_file(), "and reclaim took its unique attachment");
        assert!(o.join(MANIFEST_NAME).is_file() && n.join(MANIFEST_NAME).is_file());
        fs::remove_dir_all(cfg.backup_dir()).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 7 item 2: what a restore leaves behind. The restored database names a fresh random
    /// branch and the branch it was restored from before any server opens it, the backup root gets
    /// one appended line per restore (ids and times only), and every snapshot's manifest carries the
    /// branch its database is on.
    #[test]
    fn a_restore_starts_a_new_branch_and_records_it_beside_the_backups() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-branch-record-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, [o, _, n], _) = a_restore_from_an_older_backup(&src.0, None, false, AfterRestore::Writes);
        let meta = |db_path: &Path, key: &str| db::meta(&open_immutable_readonly(db_path).unwrap(), key).unwrap();
        let branch = meta(&cfg.db_path(), "branch_id").expect("the restored database names its branch");
        assert!(branch.len() == 32 && branch.bytes().all(|b| b.is_ascii_hexdigit()), "{branch}");
        assert_eq!(meta(&cfg.db_path(), "restored_from_branch").as_deref(), Some("legacy"));
        let manifest = |snapshot: &Path| -> serde_json::Value {
            serde_json::from_slice(&fs::read(snapshot.join(MANIFEST_NAME)).unwrap()).unwrap()
        };
        assert_eq!(manifest(&n)["branch_id"], serde_json::json!(branch), "N's manifest names its branch");
        assert_eq!(manifest(&o)["branch_id"], serde_json::json!("legacy"), "O's names the legacy branch");

        let record = cfg.backup_dir().join(".chorus-restores");
        let lines = |path: &Path| -> Vec<serde_json::Value> {
            fs::read_to_string(path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
        };
        let first = lines(&record);
        assert_eq!(first.len(), 1, "one line per restore");
        let keys: Vec<&str> = first[0].as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["at", "branch_id", "restored_from", "snapshot"], "ids and times only");
        assert_eq!(first[0]["branch_id"], serde_json::json!(branch));
        assert_eq!(first[0]["restored_from"], serde_json::json!("legacy"));
        assert_eq!(first[0]["snapshot"], serde_json::json!("chorus-20260101-040000-0000000a"));

        // a second restore, from the new branch, appends: the first line stays as it was
        let again = src.0.join("again");
        restore(&n, &again).unwrap();
        let second = meta(&again.join(DATABASE_NAME), "branch_id").unwrap();
        assert_ne!(second, branch, "every restore starts its own branch");
        assert_eq!(meta(&again.join(DATABASE_NAME), "restored_from_branch"), Some(branch.clone()));
        let both = lines(&record);
        assert_eq!(both.len(), 2);
        assert_eq!(both[0], first[0], "the record is append-only");
        assert_eq!(both[1]["restored_from"], serde_json::json!(branch));
        fs::remove_dir_all(cfg.backup_dir()).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 7 item 3: the copies kept because they are on another branch are counted once per
    /// rotation (and logged), and health shows the same number, so the owner knows they exist. The
    /// owner's one step - deleting such a snapshot directory - is then finished by the next
    /// rotation, whose reclaim removes the attachments only it named.
    #[test]
    fn copies_from_before_a_restore_are_counted_by_rotation_and_shown_by_health() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-branch-count-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, [o, p, n], pooled) =
            a_restore_from_an_older_backup(&src.0, Some(EARLIER_BRANCH), false, AfterRestore::Writes);
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let shown = || runtime.block_on(crate::health::snapshot_disk(&cfg)).unwrap()["backups_before_restore"].clone();

        assert_eq!(rotate_count(&cfg.backup_dir(), &cfg).unwrap(), 2, "rotation counts O and P as kept");
        assert_eq!(shown(), serde_json::json!(2), "health shows the copies from before the restore");
        assert!(o.is_dir() && p.is_dir() && n.is_dir() && pooled.is_file());

        // the owner removes them (docs/OPS.md §5): the next rotation reclaims what only they named
        fs::remove_dir_all(&o).unwrap();
        fs::remove_dir_all(&p).unwrap();
        assert_eq!(rotate_count(&cfg.backup_dir(), &cfg).unwrap(), 0);
        assert!(!pooled.exists(), "P's attachment left the pool with the last snapshot naming it");
        assert_eq!(shown(), serde_json::json!(0), "and health no longer shows any");
        assert!(n.join(MANIFEST_NAME).is_file());
        fs::remove_dir_all(cfg.backup_dir()).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 9/10 finding 5: a pre-restore snapshot from today belongs to another branch, so it must
    /// neither suppress tonight's nightly backup for the newly restored branch nor be reported by
    /// health as the restored branch's latest backup.
    #[test]
    fn a_pre_restore_snapshot_from_today_does_not_suppress_the_restored_branchs_backup_or_health() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src =
            crate::private_fs::Tree(target.join(format!("backup-pre-restore-today-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let live = src.0.join("live");
        fs::create_dir(&live).unwrap();
        let (mut old_cfg, _) = data_with_one_attachment(&live);
        old_cfg.backup.time = "00:00".into();
        let backups = old_cfg.backup_dir();
        let pre = create(&old_cfg, None).unwrap();
        assert!(is_verified(&pre));

        let restored = src.0.join("restored");
        restore(&pre, &restored).unwrap();
        let mut after_cfg = Config::default();
        after_cfg.server.data_dir = restored;
        after_cfg.backup = old_cfg.backup.clone();
        after_cfg.backup.dir = Some(backups.clone());
        assert_ne!(snapshot_branch(&pre), live_branch(&after_cfg));

        assert!(
            crate::health::latest_backup(&after_cfg).unwrap().is_none(),
            "health must not report a pre-restore snapshot from another branch as the restored branch's latest backup"
        );
        let (stamp, _) = local_stamp().unwrap();
        assert!(
            !has_snapshot_for(&after_cfg, &stamp[..8]).unwrap(),
            "a pre-restore snapshot from today must not count as today's backup on the restored branch"
        );
        std::thread::sleep(Duration::from_millis(5));
        let taken = night(&after_cfg)
            .expect("a pre-restore snapshot from today must not suppress the restored branch's first nightly");
        assert_eq!(snapshot_branch(&taken), live_branch(&after_cfg));
        assert_eq!(
            crate::health::latest_backup(&after_cfg).unwrap().unwrap()["at"],
            Snapshot::open(&taken).unwrap().manifest().created_at_ms
        );
        fs::remove_dir_all(&backups).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 6 item 1 (clock skew): a keeper whose name is newer because the clock was wrong when it
    /// was taken, but whose data is older (a purge committed after it and before the doomed copy),
    /// is not newer than the doomed copy. The name alone never authorizes the deletion.
    #[test]
    fn a_keeper_named_newer_by_a_skewed_clock_does_not_delete_newer_data() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-skewed-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let first = create(&cfg, None).unwrap();
        // a purge committed between the two copies (what the purge does to the counter)
        db::set_meta(&db::open(&cfg.db_path()).unwrap(), "purge_generation", "1").unwrap();
        let second = create(&cfg, None).unwrap();
        // the first was taken while the clock ran a year ahead, so its name sorts newer
        let skewed = root.join("chorus-20271201-040000-0000000a");
        let later = root.join("chorus-20261201-040000-0000000b");
        fs::rename(&first, &skewed).unwrap();
        fs::rename(&second, &later).unwrap();
        assert_eq!(snapshot_generation(&skewed), Some(0));
        assert_eq!(snapshot_generation(&later), Some(1));

        rotate(&cfg).unwrap();
        assert!(
            later.join(MANIFEST_NAME).is_file(),
            "a keeper named newer, holding older data, deleted the newer copy"
        );
        assert!(skewed.join(MANIFEST_NAME).is_file());
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 6 item 1 (two rotations at once): a rotation holds the pool's exclusive claim from
    /// before it chooses what to delete until after its reclaim, so a second rotation (the CLI's
    /// `backup` beside the nightly one), a run copying into the pool, or a purge's pool step cannot
    /// interleave with it. While another holds the claim, rotation deletes nothing.
    #[test]
    fn rotation_deletes_nothing_while_another_holds_the_pool() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-two-rotations-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let first = create(&cfg, None).unwrap();
        let older = root.join("chorus-20200101-040000-0000beef");
        fs::rename(&first, &older).unwrap();
        advance_op_log(&cfg);
        create(&cfg, None).unwrap();

        let held =
            PoolLock::try_exclusive(&private_fs::pin_trusted_dir(&root).unwrap()).unwrap().expect("the pool is free");
        rotate(&cfg).unwrap();
        assert!(older.join(MANIFEST_NAME).is_file(), "rotation deleted while another held the pool");
        drop(held);
        rotate(&cfg).unwrap();
        assert!(!older.exists(), "with the pool free, the older copy rotates out");
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// The first move fences cleanup before the verification and parent sync that follow it.
    #[test]
    fn a_rotation_killed_after_the_move_leaves_a_protected_recovery_copy() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src =
            crate::private_fs::Tree(target.join(format!("backup-killed-rotation-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, hash) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let first = create(&cfg, None).unwrap();
        let older = root.join("chorus-20200101-040000-0000beef");
        fs::rename(&first, &older).unwrap();
        advance_op_log(&cfg);
        let newer = create(&cfg, None).unwrap();

        INTERRUPT_IN_ROTATION_DELETE.set(true);
        let killed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rotate(&cfg)));
        INTERRUPT_IN_ROTATION_DELETE.set(false);
        assert!(killed.is_err(), "the rotation was cut short");
        assert!(!older.exists(), "the doomed copy left its published name");
        let leftover = root.join(format!("{RETIREMENT_RECOVERY}chorus-20200101-040000-0000beef"));
        assert!(leftover.join(MANIFEST_NAME).is_file(), "the move kept the snapshot intact");
        assert_eq!(snapshots(&root).unwrap(), vec![newer.clone()], "it is not listed");
        assert!(ineligible_snapshot_dirs(&root).is_empty(), "nor logged as an older build's damage");
        let (nightly, _, _) = snapshots_before_purge(&cfg);
        assert!(nightly.contains(&leftover), "a purge is told it still holds a copy: {nightly:?}");
        let canonical = blob_path(&root.join(BLOB_POOL), &hash).unwrap();
        let sibling = canonical.with_extension("bad-incomplete");
        fs::write(&sibling, b"stranded repair bytes").unwrap();
        sweep_unfinished_path(&root, Duration::ZERO);
        let error = reclaim_pool(&cfg).unwrap_err();
        assert!(error.to_string().contains("blocked by snapshot recovery"), "{error:#}");
        let conn = db::open(&cfg.db_path()).unwrap();
        queue_fixture_ticket(&conn, &root, &hash);
        crate::purge::finish_pending(&cfg, &conn).unwrap();
        assert_eq!(crate::purge::pool_owed(&conn).unwrap(), [hash]);
        assert_eq!(fs::read(canonical).unwrap(), b"attachment");
        assert_eq!(fs::read(sibling).unwrap(), b"stranded repair bytes");
        drop(conn);
        assert!(leftover.join(MANIFEST_NAME).is_file());
        assert!(newer.join(MANIFEST_NAME).is_file());
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 5 rule 3 (finding 3): a marker certifies exactly the manifest bytes the restore check
    /// read. A second writer between the staged read and the marker used to let the check pass for
    /// M0 while the marker named M1, so health, scheduling and retention counted a copy no restore
    /// had staged. `stage` now hands its digest to the writer, which refuses when the manifest on
    /// disk is no longer those bytes.
    #[test]
    fn check_refuses_a_manifest_swapped_after_the_staged_read() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-swap-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, _) = data_with_one_attachment(&src.0);
        let root = cfg.backup_dir();
        let snapshot = create(&cfg, None).unwrap();
        let checked = read_bounded_manifest(&snapshot).unwrap();
        // M1: the same database and blobs under a different manifest, as a re-digest or an edit leaves
        let mut swapped = read_bounded_manifest(&snapshot).unwrap();
        swapped.created_at_ms += 1;
        let swapped_bytes = serde_json::to_vec_pretty(&swapped).unwrap();
        let work = src.0.join("work");
        fs::create_dir(&work).unwrap();
        let armed = snapshot.clone();
        after_stage(Some(Box::new(move |from: &Path| {
            assert_eq!(from, armed, "the barrier runs on the snapshot the check just staged");
            fs::write(from.join(MANIFEST_NAME), &swapped_bytes).unwrap();
        })));
        let error = format!("{:#}", check_restorable(&snapshot, &work).unwrap_err());
        after_stage(None);
        assert!(error.contains("changed after the restore check read it"), "{error}");
        assert!(!is_verified(&snapshot), "a marker certified a manifest the check never read");
        // the swap happened: the manifest on disk is the one no staged path accepted
        assert_ne!(read_bounded_manifest(&snapshot).unwrap().created_at_ms, checked.created_at_ms);
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 9/10 finding 9: if a writer swaps BOTH `manifest.json` (M1) AND `verified.json`
    /// (digest(M1)) between staging M0 and writing the marker, `check_restorable` must compare the
    /// marker's digest against the `checked` digest it staged (M0) rather than settling for any
    /// self-consistent marker on disk, fail the check, and remove the swapped marker.
    #[test]
    fn check_refuses_and_clears_a_manifest_and_marker_swapped_after_staging() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-swap-both-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, _) = data_with_one_attachment(&src.0);
        let root = cfg.backup_dir();
        let snapshot = create(&cfg, None).unwrap();
        let mut swapped = read_bounded_manifest(&snapshot).unwrap();
        swapped.created_at_ms += 1;
        let swapped_bytes = serde_json::to_vec_pretty(&swapped).unwrap();
        let swapped_digest = format!("{:x}", Sha256::digest(&swapped_bytes));
        let swapped_marker = serde_json::to_vec(&Verified { manifest_sha256: swapped_digest }).unwrap();
        let work = src.0.join("work");
        fs::create_dir(&work).unwrap();
        after_stage(Some(Box::new(move |from: &Path| {
            fs::write(from.join(MANIFEST_NAME), &swapped_bytes).unwrap();
            fs::write(from.join(VERIFIED), &swapped_marker).unwrap();
        })));
        let error = format!("{:#}", check_restorable(&snapshot, &work).unwrap_err());
        after_stage(None);
        assert!(error.contains("changed after the restore check read it"), "{error}");
        assert!(!is_verified(&snapshot), "a swapped marker for an unstaged manifest must not survive");
        assert!(!snapshot.join(VERIFIED).exists(), "the swapped marker file itself must be removed");
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 7 finding 1: rotation asks the restore's own question, checksum included. A newer copy
    /// whose `chorus.db` no longer matches its manifest is not one a restore accepts, so it never
    /// displaces the older restorable copy - rotation's partial verifier used to certify it and
    /// delete the copy every restore would take.
    #[test]
    fn rotation_rejects_a_database_that_fails_the_manifest_checksum() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-checksum-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let good = create(&cfg, None).unwrap();
        let older = root.join("chorus-20200101-040000-0000beef");
        fs::rename(&good, &older).unwrap();
        std::thread::sleep(Duration::from_millis(5));

        let newer = create(&cfg, None).unwrap();
        // the finding's B: the copy's database changes without its manifest changing, and stays a
        // valid SQLite database with the same logical contents (only its header's user_version moves)
        {
            let conn = db::open(&newer.join(DATABASE_NAME)).unwrap();
            conn.execute_batch("PRAGMA user_version = 7").unwrap();
        }
        let work = src.0.join("work");
        fs::create_dir(&work).unwrap();
        let refused = check_restorable(&newer, &work).unwrap_err();
        assert!(format!("{refused:#}").contains("database checksum mismatch"), "{refused:#}");
        assert!(!is_verified(&newer), "a snapshot that fails the checksum check must lose its stale marker");
        check_restorable(&older, &work).unwrap();

        rotate(&cfg).unwrap();
        assert!(!is_verified(&newer), "rotation must keep the damaged snapshot unverified");
        assert_eq!(
            crate::health::latest_backup(&cfg).unwrap().unwrap()["at"],
            Snapshot::open(&older).unwrap().manifest().created_at_ms,
            "health must fall back to the verified older snapshot instead of the unverified newer one"
        );
        assert!(older.join(MANIFEST_NAME).is_file(), "the last restorable copy survives a copy no restore accepts");
        assert!(newer.join(MANIFEST_NAME).is_file(), "and the copy the restore refuses is kept, not reported as good");
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 7 finding 5: a snapshot whose projections a restore rebuilds differently is never
    /// published, so health never reports it as the last good backup and the nightly step never
    /// counts the day as done.
    #[test]
    fn the_writer_does_not_publish_or_report_a_projection_mismatch() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-mismatch-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.time = "00:00".into();
        let root = cfg.backup_dir();
        // the live projection disagrees with the op log, while SQLite and the manifest are healthy
        {
            let conn = db::open(&cfg.db_path()).unwrap();
            conn.execute(
                "INSERT INTO pref(account_id,device_id,key,value,hlc) VALUES ('alice','','stray','true','1-0-0')",
                [],
            )
            .unwrap();
        }

        let error = format!("{:#}", create(&cfg, None).unwrap_err());
        assert!(error.contains("would not restore"), "{error}");
        assert!(error.contains("projection mismatch"), "{error}");
        // nothing was published, and no half-written attempt was left behind
        let names: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(!names.iter().any(|name| is_snapshot_name(name) || is_unfinished_name(name)), "{names:?}");
        let (stamp, _) = local_stamp().unwrap();
        assert!(!has_snapshot_for(&cfg, &stamp[..8]).unwrap(), "the night is not counted as backed up");
        assert!(crate::health::latest_backup(&cfg).unwrap().is_none(), "health reports no backup");

        // the nightly step records the failure, and health still reports no backup
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        assert!(runtime.block_on(run_local_nightly_step(&cfg)).is_none());
        let conn = db::open(&cfg.db_path()).unwrap();
        let recorded = db::meta(&conn, "last_error").unwrap().unwrap_or_default();
        assert!(recorded.contains("local nightly backup failed"), "{recorded}");
        drop(conn);
        assert!(crate::health::latest_backup(&cfg).unwrap().is_none(), "health still reports no backup");
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// A data directory at the schema before this build's last migration, holding one projection row
    /// its op log does not produce: what an installation that has not started this build yet looks
    /// like when an operator runs a manual backup.
    fn data_at_the_previous_schema_with_a_stray_projection(root: &Path) -> Config {
        fs::create_dir_all(root).unwrap();
        let mut cfg = Config::default();
        cfg.server.data_dir = root.to_path_buf();
        let previous = db::MIGRATIONS.len() - 1;
        {
            let conn = db::open(&cfg.db_path()).unwrap();
            for (_, sql) in &db::MIGRATIONS[..previous] {
                conn.execute_batch(sql).unwrap();
            }
            db::set_meta(&conn, "schema_version", &previous.to_string()).unwrap();
            conn.execute(
                "INSERT INTO pref(account_id,device_id,key,value,hlc) VALUES ('alice','','stray','true','1-0-0')",
                [],
            )
            .unwrap();
        }
        cfg
    }

    /// Round 4 finding 2: publication has no schema exception. The copy an older database produces
    /// is migrated and rebuilt by the restore's own check like any other, so a snapshot a restore
    /// would refuse is never published - the old `projection_check` returned `Ok` for every older
    /// schema and published one anyway.
    #[test]
    fn an_older_schema_snapshot_restore_rejects_is_not_published() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-old-schema-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let cfg = data_at_the_previous_schema_with_a_stray_projection(&src.0.join("data"));
        fs::create_dir_all(cfg.backup_dir()).unwrap();
        fs::write(cfg.backup_dir().join(MARKER), b"Chorus backups\n").unwrap();

        let error = format!("{:#}", create(&cfg, None).unwrap_err());
        assert!(error.contains("would not restore"), "{error}");
        assert!(error.contains("projection mismatch"), "{error}");
        // nothing was published under a final or an unfinished name
        let left: Vec<String> = fs::read_dir(cfg.backup_dir())
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| is_snapshot_name(name) || is_unfinished_name(name))
            .collect();
        assert!(left.is_empty(), "a refused older-schema snapshot was published: {left:?}");
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 7 finding 4: the pool is reclaimed even when rotation has nothing older to delete, so a
    /// purge's copy that could not leave while a run held the pool does not wait for an unrelated
    /// deletion (the old rotation returned before reclaiming).
    #[test]
    fn rotation_reclaims_the_pool_when_it_deletes_no_snapshot() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-pool-idle-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 7;
        cfg.backup.keep_weekly = 7;
        cfg.backup.keep_monthly = 7;
        let root = cfg.backup_dir();
        let snapshot = create(&cfg, None).unwrap();
        let orphan = format!("{:x}", Sha256::digest(b"a purged attachment no retained snapshot names"));
        let pooled = blob_path(&root.join(BLOB_POOL), &orphan).unwrap();
        fs::create_dir_all(pooled.parent().unwrap()).unwrap();
        fs::write(&pooled, b"purged bytes").unwrap();

        rotate(&cfg).unwrap();
        assert!(snapshot.join(MANIFEST_NAME).is_file(), "rotation had nothing older to delete");
        assert!(!pooled.exists(), "the pool's unreferenced copy is reclaimed anyway");
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 7 finding 2: the attachment bytes are part of the restore's question. A snapshot whose
    /// pool copy is missing, or no longer its bytes, is not one a restore accepts, so rotation keeps
    /// the older copy - its verifier used to read the database alone.
    #[test]
    fn rotation_rejects_a_snapshot_with_a_missing_or_changed_pool_blob() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-pool-bytes-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let mut cfg = empty_data_dir(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        // the older copy holds no attachment, so it is a recovery point every restore takes
        let good = create(&cfg, None).unwrap();
        let older = root.join("chorus-20200101-040000-0000beef");
        fs::rename(&good, &older).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        let hash = add_attachment(&cfg);
        let newer = create(&cfg, None).unwrap();
        let pooled = blob_path(&root.join(BLOB_POOL), &hash).unwrap();
        assert!(pooled.is_file(), "the newer copy names the attachment's pool file");
        let work = src.0.join("work");
        fs::create_dir(&work).unwrap();

        fs::remove_file(&pooled).unwrap();
        let refused = check_restorable(&newer, &work).unwrap_err();
        assert!(format!("{refused:#}").contains("a shared backup pool attachment is missing"), "{refused:#}");
        assert!(!is_verified(&newer), "a snapshot missing a pool blob must lose its stale marker");
        rotate(&cfg).unwrap();
        assert!(!is_verified(&newer));
        assert_eq!(
            crate::health::latest_backup(&cfg).unwrap().unwrap()["at"],
            Snapshot::open(&older).unwrap().manifest().created_at_ms,
            "health must fall back to the verified older snapshot when the newer one lost a pool blob"
        );
        assert!(older.join(MANIFEST_NAME).is_file(), "a missing pool copy never displaces the last restorable copy");
        assert!(newer.join(MANIFEST_NAME).is_file(), "and the incomplete copy is kept, not reported as good");

        fs::write(&pooled, b"not the bytes the manifest names").unwrap();
        let refused = check_restorable(&newer, &work).unwrap_err();
        assert!(format!("{refused:#}").contains("backup blob mismatch"), "{refused:#}");
        assert!(!is_verified(&newer), "a snapshot with a corrupt pool blob must lose its stale marker");
        rotate(&cfg).unwrap();
        assert!(!is_verified(&newer));
        assert_eq!(
            crate::health::latest_backup(&cfg).unwrap().unwrap()["at"],
            Snapshot::open(&older).unwrap().manifest().created_at_ms,
            "health must fall back to the verified older snapshot when the newer one has wrong pool bytes"
        );
        assert!(
            older.join(MANIFEST_NAME).is_file(),
            "changed pool bytes never displace the last restorable copy either"
        );
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 7 finding 3 (D-443): the plaintext copies a crash can leave in the backup directory are
    /// named to a purge about to run. The snapshot being written and the pre-migration copy being
    /// written were known; the pre-migration staging name was not registered at all, and neither it
    /// nor the restore check rotation stages there was counted.
    #[test]
    fn a_purge_is_told_about_the_copies_an_interrupted_run_leaves() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = target.join(format!("backup-pre-purge-{:016x}", rand::random::<u64>()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(MARKER), b"Chorus backups\n").unwrap();
        let mut cfg = Config::default();
        cfg.backup.dir = Some(root.clone());
        let published = root.join("chorus-20260101-040000-00000001");
        fs::create_dir(&published).unwrap();
        fs::write(published.join(MANIFEST_NAME), b"{}").unwrap();
        let unfinished = root.join(format!("{UNFINISHED}chorus-20260102-040000-00000001"));
        fs::create_dir(&unfinished).unwrap();
        fs::write(unfinished.join(DATABASE_NAME), b"half a copy").unwrap();
        let pre_copy = root.join("pre-migrate-1790000000000.db");
        fs::write(&pre_copy, b"a rollback copy").unwrap();
        let staged_pre = root.join(format!("{UNFINISHED_PRE_MIGRATION}1790000000001.db"));
        fs::write(&staged_pre, b"a rollback copy being written").unwrap();
        // a restore check a killed run left in the backup directory: a snapshot's plaintext
        let leftover = root.join(format!("{}{:016x}", crate::private_fs::RESTORE_SCRATCH, rand::random::<u64>()));
        fs::create_dir(&leftover).unwrap();
        fs::create_dir(leftover.join("tree")).unwrap();
        fs::write(leftover.join("tree").join(DATABASE_NAME), b"a staged copy").unwrap();

        let (nightly, pre, checks) = snapshots_before_purge(&cfg);
        assert!(nightly.contains(&published) && nightly.contains(&unfinished), "{nightly:?}");
        assert_eq!(pre.len(), 2, "a finished pre-migration copy and one an upgrade was writing: {pre:?}");
        assert!(pre.contains(&pre_copy) && pre.contains(&staged_pre), "{pre:?}");
        assert_eq!(checks, vec![leftover.clone()], "a restore check an interrupted run left holds a copy too");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn rotation_keeps_configured_daily_count_and_never_touches_blob_pool() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-rotation-src-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 2;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let good = create(&cfg, None).unwrap();
        fs::write(root.join("blobs/keep"), b"immutable").unwrap();
        // a directory whose name only starts like a snapshot is not one, even with a manifest
        let stranger = root.join("chorus-notes");
        fs::create_dir(&stranger).unwrap();
        fs::write(stranger.join("manifest.json"), b"{}").unwrap();
        // one snapshot a day, each holding newer data than the day before (round 7: a keeper with
        // equal data order deletes nothing)
        for day in 1..=4 {
            advance_op_log(&cfg);
            let taken = create(&cfg, None).unwrap();
            fs::rename(&taken, root.join(format!("chorus-202601{day:02}-040000-00000001"))).unwrap();
        }
        fs::remove_dir_all(&good).unwrap();
        rotate(&cfg).unwrap();
        assert!(!root.join("chorus-20260101-040000-00000001").exists());
        assert!(!root.join("chorus-20260102-040000-00000001").exists());
        assert!(root.join("chorus-20260103-040000-00000001").exists());
        assert!(root.join("chorus-20260104-040000-00000001").exists());
        assert!(stranger.join("manifest.json").is_file(), "a stranger's chorus-notes/ is never listed or deleted");
        assert_eq!(fs::read(root.join("blobs/keep")).unwrap(), b"immutable");
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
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
        let mut cfg = empty_data_dir(&root.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let kept = create(&cfg, None).unwrap();
        // An operator-made alias with an older date, pointing at the newest snapshot.
        let alias = cfg.backup_dir().join("chorus-20260101-040000-00000002");
        make_dir_alias(&kept, &alias);

        rotate(&cfg).unwrap();
        assert!(kept.join("manifest.json").is_file(), "the snapshot rotation decided to keep survives");
        assert!(alias.symlink_metadata().is_ok(), "an alias is not a snapshot: rotation leaves it alone");
    }

    #[test]
    fn rotation_ignores_unicode_directory_names_without_panicking() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root =
            crate::private_fs::Tree(target.join(format!("backup-rotation-unicode-{:016x}", rand::random::<u64>())));
        let mut cfg = empty_data_dir(&root.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let ordinary = create(&cfg, None).unwrap();
        // "202é010" is 8 UTF-8 bytes (`name.get(7..15)` succeeds), with byte 4 inside 'é'.
        let unicode_dir = cfg.backup_dir().join("chorus-202\u{00e9}010-040000-00000001");
        fs::create_dir(&unicode_dir).unwrap();
        fs::write(unicode_dir.join("manifest.json"), b"{}").unwrap();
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
    /// chain that `restore` prints (Astra R8-12).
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
        let cfg = empty_data_dir(&src_root.0);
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
            branch_id: None,
            instance_id: None,
            captured_at_ms: None,
            capture_order: None,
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
            branch_id: None,
            instance_id: None,
            captured_at_ms: None,
            capture_order: None,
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
            branch_id: None,
            instance_id: None,
            captured_at_ms: None,
            capture_order: None,
        };
        fs::write(raw_snap.join("manifest.json"), serde_json::to_vec(&raw_manifest).unwrap()).unwrap();
        let mut none: Vec<BlobEntry> = Vec::new();
        check_inventory(&raw_db, &mut none).unwrap();
    }

    /// D7 r9 Finding 1: an unreadable `manifest.json` (or `read_dir` error) must fail
    /// `pool_references` closed, never silently omit the snapshot from the keep set and let pool
    /// reclaim or purge delete its blobs. Also verifies that a verified snapshot whose manifest
    /// is corrupt fails closed, while an unmarked half-written directory is still ignored.
    #[test]
    fn an_unreadable_snapshot_manifest_fails_pool_reclaim_closed() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src =
            crate::private_fs::Tree(target.join(format!("backup-unreadable-manifest-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, hash) = data_with_one_attachment(&src.0);
        let root = cfg.backup_dir();
        let snapshot = create(&cfg, None).unwrap();
        let pooled = blob_path(&root.join(BLOB_POOL), &hash).unwrap();
        assert!(pooled.is_file(), "the fixture has the attachment in the pool");

        let manifest = snapshot.join(MANIFEST_NAME);
        #[cfg(windows)]
        let lock_guard = {
            use std::os::windows::fs::OpenOptionsExt;
            Some(
                std::fs::OpenOptions::new()
                    .read(true)
                    .share_mode(0)
                    .open(&manifest)
                    .expect("hold manifest.json exclusively on Windows"),
            )
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&manifest, fs::Permissions::from_mode(0o000)).unwrap();
        }

        let can_lock_manifest = cfg!(windows) || File::open(&manifest).is_err();
        let refs_res = refs_at(&root);
        let reclaim_res = reclaim_pool(&cfg);
        let blob_stayed = pooled.is_file();

        #[cfg(windows)]
        drop(lock_guard);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&manifest, fs::Permissions::from_mode(0o600)).unwrap();
        }

        if can_lock_manifest {
            assert!(refs_res.is_err(), "pool_references must fail closed on unreadable manifest: {refs_res:?}");
            assert!(reclaim_res.is_err(), "reclaim_pool must fail closed on unreadable manifest: {reclaim_res:?}");
            assert!(blob_stayed, "pool blob must stay when manifest cannot be read");
        }

        // An unmarked directory with truncated JSON is ignored, while one exceeding manifest_limits
        // or a VERIFIED snapshot with corrupt JSON fails closed.
        let unmarked = root.join("chorus-20200102-040000-0000dead");
        fs::create_dir(&unmarked).unwrap();
        fs::write(unmarked.join(MANIFEST_NAME), b"").unwrap();
        assert!(refs_at(&root).unwrap().contains(&hash));

        let saved_manifest = fs::read(&manifest).unwrap();
        fs::write(unmarked.join(MANIFEST_NAME), &saved_manifest).unwrap();
        struct UnmarkedLimits(PathBuf);
        impl Drop for UnmarkedLimits {
            fn drop(&mut self) {
                TEST_LIMITS.lock().unwrap().retain(|(p, _)| p != &self.0);
            }
        }
        let _limit_guard = UnmarkedLimits(unmarked.clone());
        for limits in [(saved_manifest.len() as u64 - 1, MAX_INNER_MANIFEST_BLOBS), (MAX_INNER_MANIFEST_BYTES, 0)] {
            {
                let mut all = TEST_LIMITS.lock().unwrap();
                all.retain(|(p, _)| p != &unmarked);
                all.push((unmarked.clone(), limits));
            }
            assert!(
                refs_at(&root).is_err(),
                "manifest exceeding manifest_limits {limits:?} must fail pool_references closed"
            );
        }
        drop(_limit_guard);
        fs::remove_dir_all(&unmarked).unwrap();
        assert!(refs_at(&src.0.join("absent-backup-root")).is_err(), "read_dir error must fail closed");

        fs::write(&manifest, b"{truncated").unwrap();
        assert!(snapshot.join(VERIFIED).is_file());
        let corrupt_verified_res = refs_at(&root);
        fs::write(&manifest, &saved_manifest).unwrap();
        assert!(
            corrupt_verified_res.is_err(),
            "a verified snapshot with corrupt manifest must fail closed: {corrupt_verified_res:?}"
        );

        assert_eq!(reclaim_pool(&cfg).unwrap(), 0);
        assert!(pooled.is_file(), "the snapshot still names the attachment");
        let work = src.0.join("work");
        fs::create_dir(&work).unwrap();
        check_restorable(&snapshot, &work).unwrap();
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// D7 r10 Finding 1: once `stage` has verified `manifest.database_sha256`, every blob, and the
    /// attachment inventory, a post-checksum environment/resource failure (such as `verify_rebuild`
    /// failing when `chorus.verify.db` already exists or on disk exhaustion) must classify as
    /// `StageFailure::Infra` and preserve `verified.json`, so health and nightly scheduling keep
    /// trusting an otherwise certified snapshot.
    #[test]
    fn post_checksum_rebuild_infra_failure_keeps_verified_marker() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-rebuild-infra-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let older = rename_night(&root, create(&cfg, None).unwrap(), "20200101", "0000beef");
        advance_op_log(&cfg);
        let newer = create(&cfg, None).unwrap();
        assert!(newer.join(VERIFIED).is_file());
        assert!(is_verified(&newer));

        let work = src.0.join("work");
        fs::create_dir(&work).unwrap();
        before_verify_rebuild(Some(Box::new(|database: &Path| {
            fs::write(database.with_extension("verify.db"), b"preexisting staging conflict").unwrap();
        })));
        let err = check_restorable(&newer, &work).unwrap_err();
        assert!(format!("{err:#}").contains("the rebuild verification copy failed"), "{err:#}");
        assert!(
            newer.join(VERIFIED).is_file() && is_verified(&newer),
            "post-checksum infra failure in check_restorable must keep verified.json"
        );
        assert_eq!(
            crate::health::latest_backup(&cfg).unwrap().unwrap()["at"],
            Snapshot::open(&newer).unwrap().manifest().created_at_ms
        );

        rotate(&cfg).unwrap();
        before_verify_rebuild(None);
        assert!(older.join(MANIFEST_NAME).is_file(), "doomed copy stays when keeper check fails");
        assert!(
            newer.join(VERIFIED).is_file() && is_verified(&newer),
            "rotation hitting post-checksum infra error must keep verified.json on keeper"
        );
        assert_eq!(
            crate::health::latest_backup(&cfg).unwrap().unwrap()["at"],
            Snapshot::open(&newer).unwrap().manifest().created_at_ms
        );

        check_restorable(&newer, &work).unwrap();
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// D7 r10 Finding 2: a missing, invalid, or oversized `manifest.json` encountered by
    /// `check_restorable` must NOT delete `verified.json`; `marker_digest` already marks the
    /// snapshot unverified, and leaving `verified.json` intact keeps `pool_references` fail-closed
    /// so pool reclaim cannot delete its blobs during the same rotation pass.
    #[test]
    fn manifest_failure_in_check_restorable_preserves_verified_marker_for_pool_references() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src =
            crate::private_fs::Tree(target.join(format!("backup-manifest-keep-marker-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, hash) = data_with_one_attachment(&src.0);
        let root = cfg.backup_dir();
        let snapshot = create(&cfg, None).unwrap();
        let pooled = blob_path(&root.join(BLOB_POOL), &hash).unwrap();
        assert!(pooled.is_file());
        let saved_manifest = fs::read(snapshot.join(MANIFEST_NAME)).unwrap();
        let work = src.0.join("work");
        fs::create_dir(&work).unwrap();

        // Case 1: invalid manifest JSON before check_restorable
        fs::write(snapshot.join(MANIFEST_NAME), b"{truncated").unwrap();
        assert!(check_restorable(&snapshot, &work).is_err());
        assert!(!is_verified(&snapshot), "changed/corrupt manifest must not count as verified");
        assert!(
            snapshot.join(VERIFIED).is_file(),
            "manifest-level failure must leave verified.json so pool_references stays fail-closed"
        );
        assert!(refs_at(&root).is_err(), "pool_references must fail closed while marker stays");
        assert!(reclaim_pool(&cfg).is_err(), "reclaim_pool must fail closed");
        assert!(pooled.is_file(), "pool blob must not be reclaimed");

        // Case 2: missing manifest.json before check_restorable
        fs::remove_file(snapshot.join(MANIFEST_NAME)).unwrap();
        assert!(check_restorable(&snapshot, &work).is_err());
        assert!(!is_verified(&snapshot), "missing manifest must not count as verified");
        assert!(
            snapshot.join(VERIFIED).is_file(),
            "missing manifest must leave verified.json so pool_references stays fail-closed"
        );
        assert!(refs_at(&root).is_err(), "pool_references must fail closed on missing manifest with marker");
        assert!(reclaim_pool(&cfg).is_err());
        assert!(pooled.is_file(), "pool blob must survive missing manifest");

        fs::write(snapshot.join(MANIFEST_NAME), &saved_manifest).unwrap();
        check_restorable(&snapshot, &work).unwrap();
        assert!(is_verified(&snapshot));
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// D7 r10 Finding 3a: when attempt 0 is discarded because a purge committed mid-copy,
    /// `create_with` must keep its shared pool claim across the retry and reclaim the pool only
    /// after the retry finishes, so a concurrent rotation cannot steal the lock in between and
    /// fail attempt 1 with `"the backup pool is busy"`.
    #[test]
    fn create_keeps_shared_pool_claim_across_retry_and_reclaims_after_attempt_finishes() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-retry-claim-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, _hash) = data_with_one_attachment(&src.0);
        let root = cfg.backup_dir();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hook_calls = calls.clone();
        let seen_during_attempt_1 = std::sync::Arc::new(std::sync::Mutex::new(None::<(usize, usize)>));
        let seen_slot = seen_during_attempt_1.clone();

        after_db_copy(Some(Box::new(move |live: &Path| {
            let n = hook_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 {
                let c = Connection::open(live).unwrap();
                c.execute("DELETE FROM blob", []).unwrap();
                db::set_meta(&c, "purge_generation", "1").unwrap();
            } else {
                *seen_slot.lock().unwrap() = Some(take_pool_work_counts());
            }
        })));
        take_pool_work_counts();
        let snapshot = create(&cfg, None).unwrap();
        after_db_copy(None);
        let after = take_pool_work_counts();

        assert!(snapshot.is_dir());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2, "must run two attempts");
        assert_eq!(
            *seen_during_attempt_1.lock().unwrap(),
            Some((0, 0)),
            "create_with must not drop the shared claim and run reclaim_pool_in before attempt 1"
        );
        assert_eq!(after, (0, 1), "reclaim runs once after attempt 1 finishes and drops the shared claim");
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// D7 r10 Finding 3b: `create` waits briefly for a concurrent exclusive pool holder instead of
    /// failing immediately with `"the backup pool is busy"`.
    #[test]
    fn create_retries_briefly_when_pool_is_held_exclusively() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-pool-wait-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, _) = data_with_one_attachment(&src.0);
        let root = cfg.backup_dir();
        let pinned = private_root(&root).unwrap();
        let exclusive = PoolLock::try_exclusive(&pinned).unwrap().expect("pool free");
        drop(pinned);

        let bg_cfg = cfg.clone();
        let handle = std::thread::spawn(move || create(&bg_cfg, None));
        std::thread::sleep(Duration::from_millis(150));
        drop(exclusive);

        let snapshot = handle.join().unwrap().expect("create must wait briefly for exclusive pool claim");
        assert!(snapshot.is_dir());
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    type RestoreSnapshotAcl = Box<dyn FnOnce(&Path) + Send>;

    fn lock_snapshot_subentry(snapshot: &Path) -> RestoreSnapshotAcl {
        let lock_dir = snapshot.join("locked-sub");
        fs::create_dir(&lock_dir).unwrap();
        let locked = lock_dir.join("hold");
        fs::write(&locked, b"hold").unwrap();
        #[cfg(windows)]
        {
            let user = crate::private_fs::windows::tests::current_user_sid();
            crate::private_fs::windows::tests::set_dacl(&locked, "D:P");
            crate::private_fs::windows::tests::set_dacl(&lock_dir, "D:P");
            Box::new(move |current_snapshot: &Path| {
                let current_dir = current_snapshot.join("locked-sub");
                let current_locked = current_dir.join("hold");
                crate::private_fs::windows::tests::set_dacl(&current_dir, &format!("D:P(A;OICI;FA;;;{user})"));
                crate::private_fs::windows::tests::set_dacl(&current_locked, &format!("D:P(A;;FA;;;{user})"));
            })
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&lock_dir, fs::Permissions::from_mode(0o500)).unwrap();
            Box::new(move |current_snapshot: &Path| {
                let _ = fs::set_permissions(current_snapshot.join("locked-sub"), fs::Permissions::from_mode(0o700));
            })
        }
    }

    fn assert_leftover_abandoned_and_sweep(
        root: &Path,
        restore_acl: &std::sync::Mutex<Option<RestoreSnapshotAcl>>,
        msg: &str,
    ) {
        let unfinished: Vec<PathBuf> = fs::read_dir(root)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|n| is_unfinished_name(&n.to_string_lossy())))
            .collect();
        assert_eq!(unfinished.len(), 1, "expected leftover unfinished dir: {unfinished:?}");
        assert!(crate::private_fs::RunLock::abandoned(&unfinished[0].join(crate::private_fs::SCRATCH_MARKER)), "{msg}");
        if let Some(restore) = restore_acl.lock().unwrap().take() {
            restore(&unfinished[0]);
        }
        sweep_unfinished_path(root, Duration::ZERO);
        assert!(!unfinished[0].exists(), "sweep_unfinished must clean up the leftover directory");
    }

    /// D7 r10 Finding 7: when `take`'s cleanup fails to unlink a writer stage (including on
    /// the `sync_dir` undo path after renaming a published snapshot back), it must preserve
    /// `SCRATCH_MARKER` (unheld) so `sweep_unfinished` can clean up the leftover copy later.
    #[test]
    fn take_err_and_sync_undo_preserve_scratch_marker_when_remove_named_fails() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-undo-marker-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, hash) = data_with_one_attachment(&src.0);
        let root = cfg.backup_dir();
        let pinned = private_root(&root).unwrap();

        // Case 1: `sync_dir` fails after publication rename, undo renames back to `.unfinished-*`,
        // and `remove_named` fails because an entry inside the directory cannot be deleted.
        let restore_acl: std::sync::Arc<std::sync::Mutex<Option<RestoreSnapshotAcl>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let slot = restore_acl.clone();
        let err = take_with_sync_dir(
            &cfg,
            &PoolLock::share(&pinned).unwrap(),
            &read_pool_id(pinned.directory()).unwrap().unwrap(),
            &|file| file.sync_all(),
            &|dir| {
                let published = fs::read_dir(dir.display_path())
                    .unwrap()
                    .flatten()
                    .map(|e| e.path())
                    .find(|p| p.file_name().is_some_and(|n| is_snapshot_name(&n.to_string_lossy())))
                    .expect("published snapshot must exist before sync_dir");
                *slot.lock().unwrap() = Some(lock_snapshot_subentry(&published));
                Err(std::io::Error::other("injected sync_dir failure"))
            },
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("could not be made durable"), "{err:#}");
        assert_leftover_abandoned_and_sweep(
            pinned.path(),
            &restore_acl,
            "sync_dir undo must leave SCRATCH_MARKER intact and unheld when remove_named fails",
        );

        // Case 2: generic pre-publish `Err` (sync_file failure) when `remove_named` fails.
        // Clear Case 1's pooled blob so `copy_blobs` writes a new pool file and invokes `sync_file`.
        fs::remove_file(blob_path(&pinned.path().join(BLOB_POOL), &hash).unwrap()).unwrap();
        let restore_acl2: std::sync::Arc<std::sync::Mutex<Option<RestoreSnapshotAcl>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let slot2 = restore_acl2.clone();
        let root_for_hook = pinned.path().to_path_buf();
        after_db_copy(Some(Box::new(move |_| {
            let dir = fs::read_dir(&root_for_hook)
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|p| p.file_name().is_some_and(|n| is_unfinished_name(&n.to_string_lossy())))
                .expect("unfinished snapshot dir must exist after db copy");
            *slot2.lock().unwrap() = Some(lock_snapshot_subentry(&dir));
        })));
        let err2 = take_with_sync_dir(
            &cfg,
            &PoolLock::share(&pinned).unwrap(),
            &read_pool_id(pinned.directory()).unwrap().unwrap(),
            &|_| Err(std::io::Error::other("injected sync_file failure")),
            &|dir| dir.sync(),
        )
        .unwrap_err();
        after_db_copy(None);
        assert!(format!("{err2:#}").contains("injected sync_file failure"), "{err2:#}");
        assert_leftover_abandoned_and_sweep(
            pinned.path(),
            &restore_acl2,
            "take Err cleanup must leave SCRATCH_MARKER intact and unheld when remove_named fails",
        );

        drop(pinned);
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// D7 r12 Astra H1: snapshots whose installation `instance_id` cannot be established (absent in
    /// `server_meta` or disagreeing with the manifest) are excluded from automatic deletion, and
    /// two distinct installations on `legacy` branch sharing a backup root never rotate each other
    /// away or count each other as `backups_before_restore`.
    #[test]
    fn missing_instance_id_and_foreign_installations_are_excluded_from_rotation() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-h1-lineage-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let root = src.0.join("shared-backups");

        let mut cfg_a = empty_data_dir(&src.0.join("data-a"));
        cfg_a.backup.dir = Some(root.clone());
        cfg_a.backup.keep_daily = 1;
        cfg_a.backup.keep_weekly = 0;
        cfg_a.backup.keep_monthly = 0;
        let hash_a = add_attachment(&cfg_a);
        let snap_a = rename_night(&root, create(&cfg_a, None).unwrap(), "20260101", "0000000a");
        assert_eq!(read_bounded_manifest(&snap_a).unwrap().branch_id.as_deref(), Some(LEGACY_BRANCH));

        // Snapshot whose `instance_id` cannot be established (neither DB nor manifest names one).
        let mut cfg_unknown = Config::default();
        cfg_unknown.server.data_dir = src.0.join("data-unknown");
        cfg_unknown.backup.dir = Some(root.clone());
        {
            let mut conn = db::open(&cfg_unknown.db_path()).unwrap();
            db::migrate(&mut conn).unwrap();
        }
        let snap_unknown = rename_night(&root, create(&cfg_unknown, None).unwrap(), "20260102", "0000000b");
        assert!(snapshot_lineage(&snap_unknown).is_none());

        // Second ordinarily initialized installation with a strictly higher op seq in a later day.
        let mut cfg_b = empty_data_dir(&src.0.join("data-b"));
        cfg_b.backup.dir = Some(root.clone());
        cfg_b.backup.keep_daily = 1;
        cfg_b.backup.keep_weekly = 0;
        cfg_b.backup.keep_monthly = 0;
        advance_op_log(&cfg_b);
        advance_op_log(&cfg_b);
        let snap_b = rename_night(&root, create(&cfg_b, None).unwrap(), "20260103", "0000000c");

        // Before B rotates: B's health / scheduling must not see A's or unknown snapshots.
        assert!(
            crate::health::latest_backup(&cfg_b)
                .unwrap()
                .is_some_and(|v| v["at"] == Snapshot::open(&snap_b).unwrap().manifest().created_at_ms)
        );
        assert_eq!(kept_from_before_a_restore(&cfg_b), 0, "foreign installations are not pre-restore copies");

        assert_eq!(rotate_count(&root, &cfg_b).unwrap(), 0);
        assert!(snap_a.join(MANIFEST_NAME).is_file(), "installation A's snapshot must survive B's rotation");
        assert!(snap_unknown.join(MANIFEST_NAME).is_file(), "unknown-instance snapshot must not be deleted");
        assert!(snap_b.join(MANIFEST_NAME).is_file());
        assert!(blob_path(&root.join(BLOB_POOL), &hash_a).unwrap().is_file());

        // Even if the manifest is missing `instance_id` while `chorus.db` carries `B`'s `instance_id`
        // (an older build's manifest), B still recognizes and rotates its own older snapshot.
        let mut older_b_manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(snap_b.join(MANIFEST_NAME)).unwrap()).unwrap();
        older_b_manifest.as_object_mut().unwrap().remove("instance_id");
        fs::write(snap_b.join(MANIFEST_NAME), serde_json::to_vec_pretty(&older_b_manifest).unwrap()).unwrap();
        fs::remove_file(snap_b.join(VERIFIED)).unwrap();
        let work = src.0.join("work");
        fs::create_dir(&work).unwrap();
        check_restorable(&snap_b, &work).unwrap();

        advance_op_log(&cfg_b);
        let snap_b2 = rename_night(&root, create(&cfg_b, None).unwrap(), "20260104", "0000000d");
        rotate(&cfg_b).unwrap();
        assert!(!snap_b.exists(), "B's older snapshot (even with pre-r12 manifest) rotates out under newer B2");
        assert!(snap_b2.join(MANIFEST_NAME).is_file());
        assert!(snap_a.join(MANIFEST_NAME).is_file());
        assert!(snap_unknown.join(MANIFEST_NAME).is_file());

        // Both A and B still restore cleanly.
        restore(&snap_a, &src.0.join("restored-a")).unwrap();
        restore(&snap_b2, &src.0.join("restored-b")).unwrap();

        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    fn restored_quota(snapshot: &Path, work_root: &Path, label: &str) -> Option<u64> {
        let into = work_root.join(label);
        restore(snapshot, &into).unwrap();
        let mut cfg = Config::default();
        cfg.server.data_dir = into;
        let conn = db::open(&cfg.db_path()).unwrap();
        crate::accounts::status(&conn, "owner").unwrap().and_then(|s| s.quota_bytes)
    }

    fn published_snapshots_in(root: &Path) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = fs::read_dir(root)
            .unwrap()
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let name = e.file_name();
                is_snapshot_name(&name.to_string_lossy()).then_some(p)
            })
            .collect();
        out.sort();
        out
    }

    /// Astra D7 final H2: overlapping writers to the same backup root must serialize capture
    /// (naming + database image + capture timestamp) so a slower-starting or interleaved writer
    /// cannot outrank a newer quota change with an older SQLite read snapshot.
    #[test]
    fn overlapping_writers_preserve_newer_account_quota() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-overlap-h2-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        {
            let conn = db::open(&cfg.db_path()).unwrap();
            crate::accounts::set_quota(&conn, "owner", Some(100), 1_000).unwrap();
        }
        // Mark and initialize pool first so both threads contend strictly on snapshot capture.
        drop(create(&cfg, None).unwrap());
        for snap in published_snapshots_in(&cfg.backup_dir()) {
            fs::remove_dir_all(snap).unwrap();
        }

        let (a_ready_tx, a_ready_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (a_go_tx, a_go_rx) = std::sync::mpsc::channel::<()>();
        let (b_ready_tx, b_ready_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (b_go_tx, b_go_rx) = std::sync::mpsc::channel::<()>();

        let cfg_a = cfg.clone();
        let a_handle = std::thread::spawn(move || {
            let a_go_rx = std::sync::Mutex::new(a_go_rx);
            BEFORE_DB_COPY.with(|c| {
                *c.borrow_mut() = Some(Box::new(move |_| {
                    let _ = a_ready_tx.send(());
                    let _ = a_go_rx.lock().unwrap().recv();
                }));
            });
            let res = create(&cfg_a, None);
            BEFORE_DB_COPY.with(|c| *c.borrow_mut() = None);
            res
        });

        a_ready_rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(1100));

        let cfg_b = cfg.clone();
        let b_handle = std::thread::spawn(move || {
            let b_go_rx = std::sync::Mutex::new(b_go_rx);
            BEFORE_MANIFEST.with(|c| {
                *c.borrow_mut() = Some(Box::new(move |_| {
                    let _ = b_ready_tx.send(());
                    let _ = b_go_rx.lock().unwrap().recv();
                }));
            });
            let res = create(&cfg_b, None);
            BEFORE_MANIFEST.with(|c| *c.borrow_mut() = None);
            res
        });

        // In RED (unserialized), B finishes its DB copy in the later second and pauses before
        // manifest.json with quota=100; in GREEN, B blocks on CaptureLock until A finishes DB capture.
        let _ = b_ready_rx.recv_timeout(Duration::from_millis(1500));

        {
            let conn = db::open(&cfg.db_path()).unwrap();
            crate::accounts::set_quota(&conn, "owner", Some(200), 2_000).unwrap();
        }
        a_go_tx.send(()).unwrap();
        let snap_a = a_handle.join().unwrap().unwrap();
        b_go_tx.send(()).unwrap();
        let snap_b = b_handle.join().unwrap().unwrap();
        assert!(snap_a.is_dir() && snap_b.is_dir());

        rotate(&cfg).unwrap();
        let surviving = published_snapshots_in(&cfg.backup_dir());
        assert!(!surviving.is_empty());
        for (idx, snap) in surviving.iter().enumerate() {
            let q = restored_quota(snap, &src.0, &format!("restored-{idx}"));
            assert_eq!(q, Some(200), "surviving snapshot {snap:?} reverted account quota to stale value {q:?}");
        }

        fs::remove_dir_all(cfg.backup_dir()).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Astra D7 final H2: blob verification (`InBackup::Blobs`) stays outside the capture lock so a
    /// slow writer in blob verification never blocks a second writer, and a slow writer cannot
    /// delete the fresher capture.
    #[test]
    fn slow_blob_copy_does_not_block_capture_lock_or_delete_newer_quota() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-blob-out-h2-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        {
            let conn = db::open(&cfg.db_path()).unwrap();
            crate::accounts::set_quota(&conn, "owner", Some(100), 1_000).unwrap();
        }

        let (a_blob_tx, a_blob_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (a_go_tx, a_go_rx) = std::sync::mpsc::channel::<()>();
        let cfg_a = cfg.clone();
        let a_handle = std::thread::spawn(move || {
            let a_go_rx = std::sync::Mutex::new(a_go_rx);
            after_blob_copy(Some(Box::new(move |_| {
                let _ = a_blob_tx.send(());
                let _ = a_go_rx.lock().unwrap().recv();
            })));
            let res = create(&cfg_a, None);
            after_blob_copy(None);
            res
        });

        a_blob_rx.recv().unwrap();
        {
            let conn = db::open(&cfg.db_path()).unwrap();
            crate::accounts::set_quota(&conn, "owner", Some(200), 2_000).unwrap();
        }
        std::thread::sleep(Duration::from_millis(1100));
        // B must complete immediately without blocking on A's AFTER_BLOB_COPY pause.
        let snap_b = create(&cfg, None).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        a_go_tx.send(()).unwrap();
        let snap_a = a_handle.join().unwrap().unwrap();
        assert_ne!(snap_a, snap_b);

        rotate(&cfg).unwrap();
        assert!(snap_b.join(MANIFEST_NAME).is_file(), "newer capture B must survive");
        assert!(!snap_a.exists(), "newer capture B must delete older stale capture A");
        assert_eq!(restored_quota(&snap_b, &src.0, "restored-b"), Some(200));

        fs::remove_dir_all(cfg.backup_dir()).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Astra D7 final H2: legacy equal-counter snapshots missing `captured_at_ms` cannot prove
    /// database capture order, so rotation retains both safely.
    #[test]
    fn legacy_equal_order_snapshots_with_wall_times_but_no_capture_order_keep_both() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-legacy-cap-h2-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&src.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let older = rename_night(&root, create(&cfg, None).unwrap(), "20260106", "0000000b");
        std::thread::sleep(Duration::from_millis(20));
        let newer = rename_night(&root, create(&cfg, None).unwrap(), "20260107", "0000000a");
        let work = src.0.join("work");
        fs::create_dir(&work).unwrap();
        for snap in [&older, &newer] {
            let mut val: serde_json::Value =
                serde_json::from_slice(&fs::read(snap.join(MANIFEST_NAME)).unwrap()).unwrap();
            val.as_object_mut().unwrap().remove("capture_order");
            fs::remove_file(snap.join(CAPTURE_RECEIPT)).unwrap();
            fs::write(snap.join(MANIFEST_NAME), serde_json::to_vec_pretty(&val).unwrap()).unwrap();
            fs::remove_file(snap.join(VERIFIED)).unwrap();
            check_restorable(snap, &work).unwrap();
        }

        rotate(&cfg).unwrap();
        assert!(older.join(MANIFEST_NAME).is_file(), "legacy equal-order copy without capture order must stay");
        assert!(newer.join(MANIFEST_NAME).is_file(), "keeper must stay");

        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    fn bad_pool_siblings(pool_blob: &Path, hash: &str) -> Vec<PathBuf> {
        fs::read_dir(pool_blob.parent().unwrap())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|n| is_hash_sibling_name(&n.to_string_lossy(), hash)))
            .collect()
    }

    /// Astra D7 final H3: a transient I/O error reading an existing valid pool entry during backup
    /// must propagate without renaming the canonical blob aside or breaking existing verified
    /// snapshots, even when a replacement write/sync would also fail or reclaim runs next.
    #[test]
    fn transient_pool_read_error_preserves_canonical_blob_for_existing_snapshots() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-pool-ioerr-h3-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, hash) = data_with_one_attachment(&src.0);
        let snap1 = create(&cfg, None).unwrap();
        let pool_blob = blob_path(&cfg.backup_dir().join(BLOB_POOL), &hash).unwrap();
        assert!(pool_blob.is_file());

        // Inject a one-shot EIO when reading existing canonical pool blob H, paired with a failing
        // replacement sync (as on a full backup volume).
        let once = std::sync::atomic::AtomicBool::new(false);
        INSPECT_POOL_TARGET.with(|c| {
            *c.borrow_mut() = Some(Box::new(move |_| {
                if !once.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    Some(Err(anyhow::Error::new(std::io::Error::other("injected transient EIO"))))
                } else {
                    None
                }
            }));
        });
        let err = create_with(&cfg, None, |_| Err(std::io::Error::other("injected full-volume sync error")));
        INSPECT_POOL_TARGET.with(|c| *c.borrow_mut() = None);
        assert!(err.is_err(), "transient inspection EIO or sync failure must fail the second backup");

        // Reclaim runs on schedule/afterwards: the canonical blob must never have been moved to
        // `.bad-*` where reclaim would delete the earlier snapshot's only copy.
        let _ = reclaim_pool(&cfg);
        assert!(pool_blob.is_file(), "canonical pool blob must remain in place after transient inspection I/O error");
        assert!(
            bad_pool_siblings(&pool_blob, &hash).is_empty(),
            "transient read error must not quarantine valid pool blob"
        );
        let restored = src.0.join("restored-1");
        restore(&snap1, &restored).unwrap();
        assert_eq!(restored_blob_count(&restored).unwrap(), 1);

        fs::remove_dir_all(cfg.backup_dir()).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Astra D7 final H3: a proven mismatch in the pool must not remove or quarantine the existing
    /// canonical entry until the replacement has been completely written, verified, and synced.
    #[test]
    fn corrupt_pool_blob_is_not_removed_before_replacement_sync_succeeds() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src =
            crate::private_fs::Tree(target.join(format!("backup-pool-corrupt-h3-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, hash) = data_with_one_attachment(&src.0);
        let root = cfg.backup_dir();
        let _prior = create(&cfg, None).unwrap();
        let pool_blob = blob_path(&root.join(BLOB_POOL), &hash).unwrap();
        fs::write(&pool_blob, b"short").unwrap();

        let err = create_with(&cfg, None, |_| Err(std::io::Error::other("injected full-volume sync failure")));
        assert!(err.is_err());
        assert_eq!(
            fs::read(&pool_blob).unwrap(),
            b"short",
            "existing canonical entry must remain untouched when replacement sync fails"
        );
        assert!(bad_pool_siblings(&pool_blob, &hash).is_empty(), "must not quarantine or create .part- leftovers");

        // Once replacement succeeds, it atomically replaces the corrupt entry and restores cleanly.
        let snap = create(&cfg, None).unwrap();
        assert_eq!(digest(&pool_blob).unwrap(), (hash.clone(), b"attachment".len() as u64));
        assert!(bad_pool_siblings(&pool_blob, &hash).is_empty());
        restore(&snap, &src.0.join("restored")).unwrap();

        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Astra D7 final H3: a canonical pool blob published concurrently by another shared writer
    /// between initial target inspection and publish must not be misclassified as corrupt or moved
    /// to `.bad-*`.
    #[test]
    fn concurrent_shared_writer_publishing_pool_blob_is_not_quarantined_as_bad() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-pool-race-h3-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, hash) = data_with_one_attachment(&src.0);
        let root = cfg.backup_dir();
        private_root(&root).unwrap();
        let pool_blob = blob_path(&root.join(BLOB_POOL), &hash).unwrap();
        assert!(!pool_blob.exists());

        AFTER_TARGET_INSPECT.with(|c| {
            *c.borrow_mut() = Some(Box::new(|target_path| {
                fs::create_dir_all(target_path.parent().unwrap()).unwrap();
                fs::write(target_path, b"attachment").unwrap();
            }));
        });
        let snap = create(&cfg, None).unwrap();
        AFTER_TARGET_INSPECT.with(|c| *c.borrow_mut() = None);

        assert!(bad_pool_siblings(&pool_blob, &hash).is_empty(), "raced concurrent publication became .bad-*");
        assert_eq!(digest(&pool_blob).unwrap(), (hash, b"attachment".len() as u64));
        restore(&snap, &src.0.join("restored")).unwrap();

        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    #[test]
    fn an_upgrade_with_the_legacy_pool_unmounted_retains_debt_until_the_original_returns() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree =
            crate::private_fs::Tree(target.join(format!("backup-legacy-unmounted-{:016x}", rand::random::<u64>())));
        fs::create_dir(&tree.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&tree.0.join("live"));
        let root = cfg.backup_dir();
        let witness = create(&cfg, None).unwrap();
        let body = b"legacy orphan";
        let hash = format!("{:x}", Sha256::digest(body));
        let orphan = blob_path(&root.join(BLOB_POOL), &hash).unwrap();
        fs::create_dir_all(orphan.parent().unwrap()).unwrap();
        fs::write(&orphan, body).unwrap();

        let conn = db::open(&cfg.db_path()).unwrap();
        conn.execute(
            "DELETE FROM server_meta WHERE key IN (?1, ?2)",
            [POOL_IDENTITY_TRACKING, pool_identity_key(&root).as_str()],
        )
        .unwrap();
        db::set_meta(&conn, &format!("purge_pool_owed:{hash}"), "0").unwrap();
        drop(conn);
        fs::remove_file(root.join(POOL_ID_FILE)).unwrap();
        let parked = tree.0.join("original-disk");
        fs::rename(&root, &parked).unwrap();
        fs::create_dir(&root).unwrap();
        let alias = tree.0.join("configured-alias");
        make_dir_alias(&root, &alias);
        cfg.backup.dir = Some(alias.clone());

        let conn = crate::open_and_migrate(&cfg).unwrap();
        assert_eq!(db::meta(&conn, &pool_identity_key(&alias)).unwrap().as_deref(), Some(UNKNOWN_POOL));
        assert!(create(&cfg, None).is_err());
        assert!(create(&cfg, Some(&root)).is_err(), "the canonical spelling must not bypass legacy uncertainty");
        crate::purge::drain_pool_owed(&cfg);
        assert_eq!(crate::purge::pool_owed(&conn).unwrap().as_slice(), std::slice::from_ref(&hash));
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        drop(conn);

        fs::remove_dir(&root).unwrap();
        fs::rename(&parked, &root).unwrap();
        let conn = crate::open_and_migrate(&cfg).unwrap();
        assert!(pool_id_at(&root).unwrap().is_some());
        assert!(orphan.exists(), "installation evidence does not prove the debt origin");
        assert!(witness.is_dir(), "legacy enrollment must preserve the evidence and its bytes");
        assert_eq!(crate::purge::pool_owed(&conn).unwrap(), [hash]);
    }

    #[test]
    fn a_pool_switch_waits_for_the_original_pool_to_finish_purge_work() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("backup-pool-switch-{:016x}", rand::random::<u64>())));
        let (cfg, hash) = data_with_one_attachment(&tree.0.join("live"));
        let original = cfg.backup_dir();
        let snapshot = create(&cfg, None).unwrap();
        fs::remove_dir_all(snapshot).unwrap();
        let orphan = blob_path(&original.join(BLOB_POOL), &hash).unwrap();
        let mut switched = cfg.clone();
        switched.backup.dir = Some(tree.0.join("next"));
        fs::create_dir(switched.backup_dir()).unwrap();
        let conn = db::open(&cfg.db_path()).unwrap();
        queue_fixture_ticket(&conn, &original, &hash);

        crate::purge::drain_pool_owed(&switched);
        assert_eq!(crate::purge::pool_owed(&conn).unwrap(), [hash]);
        assert_eq!(fs::read(&orphan).unwrap(), b"attachment");

        // Exercise the successful barrier result on Windows too, where an unprivileged run may
        // be unable to confirm a directory flush and would correctly retain the queue row.
        SYNC_POOL_SHARD.with(|hook| *hook.borrow_mut() = Some(Box::new(|_| Ok(()))));
        crate::purge::drain_pool_owed(&cfg);
        SYNC_POOL_SHARD.with(|hook| *hook.borrow_mut() = None);
        assert!(crate::purge::pool_owed(&conn).unwrap().is_empty());
        assert!(!orphan.exists());

        drop(crate::open_and_migrate(&switched).unwrap());
        let snapshot = create(&switched, None).unwrap();
        assert!(switched.backup_dir().join(snapshot.file_name().unwrap()).is_dir());
    }

    #[test]
    fn a_batch_from_the_old_pool_cannot_settle_a_later_purges_row() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("backup-pool-switch-retry-{:016x}", rand::random::<u64>())));
        let (cfg, hash) = data_with_one_attachment(&tree.0.join("live"));
        fs::remove_dir_all(create(&cfg, None).unwrap()).unwrap();
        let orphan = blob_path(&cfg.backup_dir().join(BLOB_POOL), &hash).unwrap();
        let conn = db::open(&cfg.db_path()).unwrap();
        let owed = queue_fixture_ticket(&conn, &cfg.backup_dir(), &hash);

        let mut switched = cfg.clone();
        switched.backup.dir = Some(tree.0.join("next"));
        create(&cfg, Some(&switched.backup_dir())).unwrap();
        let new_root = switched.backup_dir();
        let new_hash = hash.clone();
        let changed = std::cell::Cell::new(false);
        SYNC_POOL_SHARD.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |_| {
                if !changed.replace(true) {
                    // Simulate a second finisher settling the tail of the old queue, followed
                    // by an operator switch and a later purge of the same hash.
                    let other = db::open(&switched.db_path()).unwrap();
                    other.execute("DELETE FROM server_meta WHERE key = ?1", [&owed]).unwrap();
                    remember_configured_pool(&switched, &other).unwrap();
                    db::set_meta(&other, "purge_generation", "1").unwrap();
                    queue_fixture_ticket(&other, &new_root, &new_hash);
                }
                Ok(())
            }));
        });
        crate::purge::drain_pool_owed(&cfg);
        SYNC_POOL_SHARD.with(|hook| *hook.borrow_mut() = None);
        assert!(!orphan.exists());
        assert_eq!(db::meta(&conn, "purge_generation").unwrap().as_deref(), Some("1"));
        assert_eq!(crate::purge::pool_owed(&conn).unwrap(), [hash]);
    }

    #[test]
    fn separate_path_spellings_keep_the_same_pool_binding() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = crate::private_fs::Tree(target.join(format!("backup-pool-alias-{:016x}", rand::random::<u64>())));
        fs::create_dir(&tree.0).unwrap();
        let mut cfg = empty_data_dir(&tree.0.join("live"));
        let root = tree.0.join("original");
        let alias = tree.0.join("alias");
        fs::create_dir(&root).unwrap();
        make_dir_alias(&root, &alias);
        cfg.backup.dir = Some(alias.clone());
        create(&cfg, None).unwrap();
        let pool = pool_id_at(&root).unwrap().unwrap();
        let conn = db::open(&cfg.db_path()).unwrap();
        for path in [&alias, &root] {
            assert_eq!(db::meta(&conn, &pool_identity_key(path)).unwrap().as_deref(), Some(pool.as_str()));
        }

        #[cfg(unix)]
        fs::remove_file(&alias).unwrap();
        #[cfg(windows)]
        fs::remove_dir(&alias).unwrap();
        fs::create_dir(&alias).unwrap();
        assert!(create(&cfg, None).is_err());
        assert_eq!(fs::read_dir(&alias).unwrap().count(), 0);
        assert_eq!(pool_id_at(&root).unwrap().as_deref(), Some(pool.as_str()));
    }

    #[test]
    fn an_interrupted_stale_repair_keeps_the_other_writers_canonical_blob_restorable() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = crate::private_fs::Tree(target.join(format!("backup-stale-repair-{:016x}", rand::random::<u64>())));
        fs::create_dir(&tree.0).unwrap();
        let (cfg, hash) = data_with_one_attachment(&tree.0);
        let before = create(&cfg, None).unwrap();
        let root = cfg.backup_dir();
        let canonical = blob_path(&root.join(BLOB_POOL), &hash).unwrap();
        fs::write(&canonical, b"corrupt").unwrap();

        let (inspected_tx, inspected_rx) = std::sync::mpsc::channel();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        let stale_cfg = cfg.clone();
        let stale_writer = std::thread::spawn(move || {
            AFTER_TARGET_INSPECT.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move |_| {
                    inspected_tx.send(()).unwrap();
                    resume_rx.recv_timeout(Duration::from_secs(30)).unwrap();
                }));
            });
            BEFORE_POOL_PUBLISH.with(|hook| *hook.borrow_mut() = Some(Box::new(|_| panic!("interrupted repair"))));
            let _ = create(&stale_cfg, None);
        });

        inspected_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        let repaired = create(&cfg, None).unwrap();
        assert!(is_verified(&repaired));
        resume_tx.send(()).unwrap();
        assert!(stale_writer.join().is_err(), "stale repair must reach the interrupted publish boundary");

        assert_eq!(fs::read(&canonical).unwrap(), b"attachment");
        for (copy, name) in [(before, "restore-before"), (repaired, "restore-repaired")] {
            restore(&copy, &tree.0.join(name)).unwrap();
        }
        assert!(pending_at(&root));
        create(&cfg, None).unwrap();
        assert!(bad_pool_siblings(&canonical, &hash).is_empty(), "the next writer cleans the staged file");
    }

    #[test]
    fn a_shared_pool_defect_invalidates_only_the_checked_snapshot() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = crate::private_fs::Tree(target.join(format!("backup-shared-defect-{:016x}", rand::random::<u64>())));
        fs::create_dir(&tree.0).unwrap();
        let (cfg, hash) = data_with_one_attachment(&tree.0);
        let first = create(&cfg, None).unwrap();
        let second = create(&cfg, None).unwrap();
        let canonical = blob_path(&cfg.backup_dir().join(BLOB_POOL), &hash).unwrap();
        fs::remove_file(canonical).unwrap();

        let error = restore(&second, &tree.0.join("target")).unwrap_err();
        assert!(format!("{error:#}").contains("a shared backup pool attachment is missing"));
        assert!(!is_verified(&second) && is_verified(&first));
        assert!(check_restorable(&first, &tree.0).is_err());
        assert!(!is_verified(&first));
    }

    #[test]
    fn reclaim_recovers_a_referenced_legacy_sibling_when_the_live_and_canonical_files_are_missing() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree =
            crate::private_fs::Tree(target.join(format!("backup-legacy-sibling-{:016x}", rand::random::<u64>())));
        fs::create_dir(&tree.0).unwrap();
        let (cfg, hash) = data_with_one_attachment(&tree.0);
        let snapshot = create(&cfg, None).unwrap();
        let canonical = blob_path(&cfg.backup_dir().join(BLOB_POOL), &hash).unwrap();
        let damaged = canonical.with_extension("part-legacy");
        fs::write(&damaged, b"incomplete").unwrap();
        let recoverable = canonical.with_extension("bad-legacy");
        fs::rename(&canonical, &recoverable).unwrap();
        fs::remove_file(blob_path(&cfg.blob_dir(), &hash).unwrap()).unwrap();

        reclaim_pool(&cfg).unwrap();
        assert_eq!(fs::read(&canonical).unwrap(), b"attachment");
        assert!(!damaged.exists() && !recoverable.exists());
        restore(&snapshot, &tree.0.join("restored")).unwrap();
    }

    #[test]
    fn an_alternate_pool_retries_interrupted_cleanup_and_a_failed_shard_barrier() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree =
            crate::private_fs::Tree(target.join(format!("backup-alt-interrupted-{:016x}", rand::random::<u64>())));
        fs::create_dir(&tree.0).unwrap();
        let (cfg, hash) = data_with_one_attachment(&tree.0);
        let alt = tree.0.join("alternate");
        let orphan = blob_path(&alt.join(BLOB_POOL), &hash).unwrap();
        after_blob_copy(Some(Box::new(|_| panic!("interrupted after orphan publication"))));
        let killed = std::panic::catch_unwind(|| create(&cfg, Some(&alt)));
        after_blob_copy(None);
        assert!(killed.is_err() && orphan.is_file());
        assert!(pending_at(&alt), "cleanup must be armed before the first orphan publication");
        {
            let _upload_guard = crate::blobs::UploadPurgeGuard::exclusive(&cfg).unwrap();
            let conn = db::open(&cfg.db_path()).unwrap();
            assert!(crate::purge::drop_unused_blob(&cfg, &conn, &hash, &[], &mut None).unwrap());
            let still_live: bool =
                conn.query_row("SELECT EXISTS (SELECT 1 FROM blob WHERE hash = ?1)", [&hash], |r| r.get(0)).unwrap();
            assert!(!still_live);
        }
        assert!(!blob_path(&cfg.blob_dir(), &hash).unwrap().exists());
        assert!(orphan.is_file() && pending_at(&alt));

        // First, fail the traversal deterministically. The shard has the right name but is a file.
        let shard = orphan.parent().unwrap();
        let moved = alt.join("temporarily-unavailable-shard");
        fs::rename(shard, &moved).unwrap();
        fs::write(shard, b"not a directory").unwrap();
        create(&cfg, Some(&alt)).unwrap();
        assert!(pending_at(&alt));
        assert!(moved.join(&hash).is_file());
        fs::remove_file(shard).unwrap();
        fs::rename(&moved, shard).unwrap();

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let blocked = fs::OpenOptions::new().read(true).share_mode(0x0000_0003).open(&orphan).unwrap();
            create(&cfg, Some(&alt)).unwrap();
            assert!(orphan.is_file() && pending_at(&alt), "a blocked unlink must leave recoverable work");
            drop(blocked);
        }

        let barrier_dir = shard.canonicalize().unwrap();
        let checked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let check = checked.clone();
        SYNC_POOL_SHARD.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |dir| {
                if dir.display_path().canonicalize()? == barrier_dir {
                    check.store(true, std::sync::atomic::Ordering::Relaxed);
                    return Err(std::io::Error::other("injected alternate shard flush failure"));
                }
                Ok(())
            }));
        });
        let outcome = create(&cfg, Some(&alt));
        SYNC_POOL_SHARD.with(|hook| *hook.borrow_mut() = None);
        outcome.unwrap();
        assert!(checked.load(std::sync::atomic::Ordering::Relaxed));
        assert!(!orphan.exists() && pending_at(&alt));

        let barrier_dir = shard.canonicalize().unwrap();
        let retried = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let retry = retried.clone();
        SYNC_POOL_SHARD.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |dir| {
                if dir.display_path().canonicalize()? == barrier_dir {
                    retry.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                dir.sync_cleanup()
            }));
        });
        let outcome = create(&cfg, Some(&alt));
        SYNC_POOL_SHARD.with(|hook| *hook.borrow_mut() = None);
        outcome.unwrap();
        // This fixture has just one populated shard, so it is the first Windows barrier too.
        assert!(retried.load(std::sync::atomic::Ordering::Relaxed), "retry owed a flush even after unlink");
        assert_eq!(pending_at(&alt), !cfg!(unix));
    }

    #[cfg(unix)]
    #[test]
    fn purge_root_swap_only_cleans_the_claimed_pool_and_keeps_the_receipt() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("backup-purge-root-swap-{:016x}", rand::random::<u64>())));
        let a = tree.0.join("a");
        let b = tree.0.join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let cfg_a = empty_data_dir(&a);
        let (cfg_b, hash) = data_with_one_attachment(&b);
        create(&cfg_a, None).unwrap();
        let snapshot_b = create(&cfg_b, None).unwrap();
        let root_a = cfg_a.backup_dir();
        let root_b = cfg_b.backup_dir();
        let parked_a = a.join("parked");
        let relative_blob = blob_path(Path::new(BLOB_POOL), &hash).unwrap();
        let blob_a = root_a.join(&relative_blob);
        let sibling = relative_blob.with_extension("part-stranded");
        fs::create_dir_all(blob_a.parent().unwrap()).unwrap();
        fs::write(&blob_a, b"only A may remove this orphan").unwrap();
        fs::write(root_a.join(&sibling), b"A stranded sibling").unwrap();
        fs::write(root_b.join(&sibling), b"B stranded sibling").unwrap();
        let verified = fs::read(snapshot_b.join(VERIFIED)).unwrap();
        let conn = db::open(&cfg_a.db_path()).unwrap();
        let receipt = queue_fixture_ticket(&conn, &root_a, &hash);

        let (configured, replacement, parked) = (root_a.clone(), root_b.clone(), parked_a.clone());
        AFTER_POOL_REFERENCES.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                fs::rename(&configured, &parked).unwrap();
                fs::rename(&replacement, &configured).unwrap();
            }));
        });
        let barriers = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = barriers.clone();
        let parked = parked_a.clone();
        SYNC_POOL_SHARD.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |dir| {
                let mut seen = seen.borrow_mut();
                let mut expected = parked.join(BLOB_POOL).join(&hash[..2]).join(&hash[2..4]);
                for _ in 0..seen.len() {
                    expected.pop();
                }
                assert!(dir.matches_entry(&expected), "the barrier must sync the opened A directory");
                seen.push(expected);
                dir.sync_cleanup()
            }));
        });
        crate::purge::finish_if_pending(&cfg_a, &conn);
        AFTER_POOL_REFERENCES.with(|hook| *hook.borrow_mut() = None);
        SYNC_POOL_SHARD.with(|hook| *hook.borrow_mut() = None);

        assert_eq!(barriers.borrow().len(), 4, "leaf, first shard, pool and root all owe a barrier");
        assert!(!parked_a.join(&relative_blob).exists());
        assert!(!parked_a.join(&sibling).exists());
        assert!(db::meta(&conn, &receipt).unwrap().is_some(), "a moved pool cannot settle the queue receipt");

        let installed_b = root_a.join(snapshot_b.file_name().unwrap());
        assert_eq!(fs::read(root_a.join(&relative_blob)).unwrap(), b"attachment");
        assert_eq!(fs::read(root_a.join(&sibling)).unwrap(), b"B stranded sibling");
        assert_eq!(fs::read(installed_b.join(VERIFIED)).unwrap(), verified);
        let restored = b.join("restored");
        restore(&installed_b, &restored).unwrap();
        assert_eq!(fs::read(restored.join(&relative_blob)).unwrap(), b"attachment");

        fs::rename(&root_a, &root_b).unwrap();
        fs::rename(&parked_a, &root_a).unwrap();
        crate::purge::finish_if_pending(&cfg_a, &conn);
        assert!(db::meta(&conn, &receipt).unwrap().is_none(), "the original pool can settle on retry");
    }

    #[cfg(unix)]
    #[test]
    fn writer_root_swap_publishes_the_pool_part_only_to_the_held_shard() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("backup-writer-root-swap-{:016x}", rand::random::<u64>())));
        let a = tree.0.join("a");
        let b = tree.0.join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let cfg_a = empty_data_dir(&a);
        create(&cfg_a, None).unwrap();
        let (cfg_b, _) = data_with_one_attachment(&b);
        let snapshot_b = create(&cfg_b, None).unwrap();
        let root_a = cfg_a.backup_dir();
        let root_b = cfg_b.backup_dir();
        let parked_a = a.join("parked");
        let hash = add_attachment_bytes(&cfg_a, b"new A attachment");
        let relative_blob = blob_path(Path::new(BLOB_POOL), &hash).unwrap();
        let unrelated = root_b.join(&relative_blob).with_extension("part-unrelated");
        fs::create_dir_all(unrelated.parent().unwrap()).unwrap();
        fs::write(&unrelated, b"B sibling").unwrap();
        let verified = fs::read(snapshot_b.join(VERIFIED)).unwrap();

        let (configured, replacement, parked) = (root_a.clone(), root_b.clone(), parked_a.clone());
        BEFORE_POOL_PUBLISH.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |_| {
                fs::rename(&configured, &parked).unwrap();
                fs::rename(&replacement, &configured).unwrap();
                let held = private_fs::pin_trusted_dir(&parked).unwrap();
                assert!(PoolLock::try_exclusive(&held).unwrap().is_none(), "A has a shared writer claim");
            }));
        });
        let result = create(&cfg_a, None);
        BEFORE_POOL_PUBLISH.with(|hook| *hook.borrow_mut() = None);

        assert!(format!("{:#}", result.unwrap_err()).contains("the opened directory was replaced"));
        assert_eq!(fs::read(parked_a.join(&relative_blob)).unwrap(), b"new A attachment");
        assert!(pending_at(&parked_a), "the unpublished attempt still owes reclaim on A");
        assert!(!root_a.join(&relative_blob).exists());
        assert_eq!(fs::read(root_a.join(unrelated.strip_prefix(&root_b).unwrap())).unwrap(), b"B sibling");
        let installed = root_a.join(snapshot_b.file_name().unwrap());
        assert_eq!(fs::read(installed.join(VERIFIED)).unwrap(), verified);
        restore(&installed, &b.join("restored")).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn capture_reports_the_data_directory_trust_requirement() {
        use std::os::unix::fs::PermissionsExt;
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("backup-capture-work-{:016x}", rand::random::<u64>())));
        let mut cfg = empty_data_dir(&tree.0.join("data"));
        cfg.backup.dir = Some(tree.0.join("backups"));
        fs::set_permissions(&cfg.server.data_dir, fs::Permissions::from_mode(0o775)).unwrap();
        let db = db::open(&cfg.db_path()).unwrap();
        for result in [create(&cfg, None).map(|_| ()), capture_pre_migration(&cfg, &db)] {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("the server data directory must be trusted for backup capture")
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_replaced_ancestor_does_not_receive_missing_backup_root_components() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("backup-create-root-swap-{:016x}", rand::random::<u64>())));
        let ancestor = tree.0.join("ancestor");
        let parked = tree.0.join("parked");
        fs::create_dir_all(&ancestor).unwrap();
        let (original, destination) = (ancestor.clone(), parked.clone());
        before_prepare(Some(Box::new(move || {
            fs::rename(&original, &destination).unwrap();
            fs::create_dir(&original).unwrap();
            fs::write(original.join("notes"), b"replacement ancestor").unwrap();
        })));
        let result = pin_new_root(&ancestor.join("new").join("pool"));
        before_prepare(None);
        assert!(result.is_err(), "the opened ancestor no longer has its original name");
        assert!(!ancestor.join("new").exists(), "no child was created under the replacement");
        assert_eq!(fs::read(ancestor.join("notes")).unwrap(), b"replacement ancestor");
        assert!(parked.join("new").join("pool").is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn writer_detects_the_directory_moved_in_place_of_its_stage() {
        for occupied in [false, true] {
            let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
            let tree = private_fs::Tree(target.join(format!("backup-writer-move-{:016x}", rand::random::<u64>())));
            let cfg = empty_data_dir(&tree.0);
            let root = cfg.backup_dir();
            let displaced = root.join("displaced");
            let original = displaced.clone();
            AT_WRITER_MOVE.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move |stage| {
                    let published = stage.file_name().unwrap().to_str().unwrap().strip_prefix(UNFINISHED).unwrap();
                    let recovery = stage.with_file_name(format!("{RETIREMENT_RECOVERY}{published}"));
                    if occupied {
                        fs::create_dir(&recovery).unwrap();
                        fs::write(recovery.join("keep"), b"existing recovery").unwrap();
                    }
                    fs::rename(stage, &original).unwrap();
                    fs::create_dir(stage).unwrap();
                    fs::write(stage.join("keep"), b"substitute").unwrap();
                }));
            });
            let result = create(&cfg, None);
            AT_WRITER_MOVE.with(|hook| *hook.borrow_mut() = None);
            let error = result.unwrap_err().to_string();
            let names: Vec<_> =
                fs::read_dir(&root).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
            let recovery = names.iter().find(|name| is_retirement_recovery_name(name)).unwrap();
            let published = recovery.strip_prefix(RETIREMENT_RECOVERY).unwrap();
            assert!(displaced.join(DATABASE_NAME).is_file());
            assert!(displaced.join(private_fs::SCRATCH_MARKER).exists());
            if occupied {
                assert!(error.contains("could not be moved to recovery"), "{error}");
                assert_eq!(fs::read(root.join(recovery).join("keep")).unwrap(), b"existing recovery");
                assert_eq!(fs::read(root.join(published).join("keep")).unwrap(), b"substitute");
            } else {
                assert!(error.contains("was moved to recovery"), "{error}");
                assert_eq!(fs::read(root.join(recovery).join("keep")).unwrap(), b"substitute");
                assert!(!root.join(published).exists());
            }
            assert!(pending_at(&root), "the recovery entry fences reclaim");
        }
    }

    #[cfg(unix)]
    #[test]
    fn legacy_evidence_uses_the_opened_pool_for_snapshots_and_rollback_databases() {
        for rollback in [false, true] {
            let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
            let tree =
                private_fs::Tree(target.join(format!("backup-legacy-evidence-swap-{:016x}", rand::random::<u64>())));
            let foreign = empty_data_dir(&tree.0.join("foreign"));
            let live = empty_data_dir(&tree.0.join("live"));
            let foreign_db = db::open(&foreign.db_path()).unwrap();
            let live_db = db::open(&live.db_path()).unwrap();
            if rollback {
                capture_pre_migration(&foreign, &foreign_db).unwrap();
                capture_pre_migration(&live, &live_db).unwrap();
            } else {
                create(&foreign, None).unwrap();
                create(&live, None).unwrap();
            }
            let root = foreign.backup_dir();
            let pinned = private_fs::pin_trusted_dir(&root).unwrap();
            let replacement = live.backup_dir();
            let parked = tree.0.join("parked");
            BEFORE_LEGACY_EVIDENCE.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move |path| {
                    fs::rename(path, &parked).unwrap();
                    fs::rename(&replacement, path).unwrap();
                }));
            });
            let installed = instance(&live_db).unwrap();
            let accepted = legacy_pool_evidence(pinned.directory(), installed.as_deref(), &live.server.data_dir);
            BEFORE_LEGACY_EVIDENCE.with(|hook| *hook.borrow_mut() = None);
            assert!(!accepted.unwrap(), "the replacement's installation ID proves nothing about the opened pool");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_durable_snapshot_succeeds_even_if_the_published_name_moves_before_marker_cleanup() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("backup-writer-marker-{:016x}", rand::random::<u64>())));
        let cfg = empty_data_dir(&tree.0);
        let root = cfg.backup_dir();
        let pinned = private_root(&root).unwrap();
        let parked = root.join("parked");
        let published = take_with_sync_dir(
            &cfg,
            &PoolLock::share(&pinned).unwrap(),
            &read_pool_id(pinned.directory()).unwrap().unwrap(),
            &File::sync_all,
            &|dir| {
                dir.sync()?;
                let path = fs::read_dir(&root)?
                    .map(|entry| entry.unwrap().path())
                    .find(|path| path.file_name().and_then(OsStr::to_str).is_some_and(is_snapshot_name))
                    .unwrap();
                fs::rename(&path, &parked)?;
                fs::create_dir(&path)?;
                fs::write(path.join(private_fs::SCRATCH_MARKER), b"replacement marker")
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(fs::read(published.join(private_fs::SCRATCH_MARKER)).unwrap(), b"replacement marker");
        assert!(!parked.join(private_fs::SCRATCH_MARKER).exists());
        assert!(is_verified(&parked));
    }

    #[cfg(unix)]
    #[test]
    fn a_discard_that_cannot_remove_its_empty_directory_leaves_a_sweepable_stage() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("backup-discard-rmdir-{:016x}", rand::random::<u64>())));
        fs::create_dir(&tree.0).unwrap();
        let root = private_fs::pin_trusted_dir(&tree.0).unwrap();
        let stage = OsStr::new(".unfinished-writer-chorus-20260101-040000-00000001");
        let dir = root.directory().create_child(stage).unwrap();
        dir.create_file(private_fs::SCRATCH_MARKER).unwrap();
        BEFORE_DISCARD_RMDIR.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(|path| fs::write(path.join("hold"), b"late entry").unwrap()));
        });
        discard_unfinished_snapshot(root.directory(), stage, dir.id().unwrap());
        BEFORE_DISCARD_RMDIR.with(|hook| *hook.borrow_mut() = None);
        assert!(private_fs::RunLock::abandoned(&tree.0.join(stage).join(private_fs::SCRATCH_MARKER)));
        sweep_unfinished_older(root.directory(), Duration::ZERO);
        assert!(!tree.0.join(stage).exists());
    }

    #[cfg(unix)]
    #[test]
    fn rollback_capture_writes_nothing_to_a_replacement_root() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("backup-rollback-root-swap-{:016x}", rand::random::<u64>())));
        let cfg = empty_data_dir(&tree.0);
        let cfg_b = empty_data_dir(&tree.0.join("b"));
        create(&cfg_b, None).unwrap();
        let root = cfg.backup_dir();
        let replacement = cfg_b.backup_dir();
        let parked = tree.0.join("parked");
        let park = parked.clone();
        BEFORE_ROLLBACK_COPY.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |path| {
                fs::rename(path, &park).unwrap();
                fs::rename(&replacement, path).unwrap();
            }));
        });
        let db = db::open(&cfg.db_path()).unwrap();
        let result = capture_pre_migration(&cfg, &db);
        BEFORE_ROLLBACK_COPY.with(|hook| *hook.borrow_mut() = None);
        assert!(result.is_err(), "a moved destination cannot authorize migration");
        let rollbacks = |root: &Path| {
            fs::read_dir(root)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .filter(|name| is_pre_migration_name(name) || is_unfinished_pre_migration_name(name))
                .collect::<Vec<_>>()
        };
        assert!(rollbacks(&root).is_empty(), "no writes reached the replacement");
        assert_eq!(rollbacks(&parked).len(), 1, "the captured image stays under the opened root");
    }

    #[test]
    fn rollback_publication_preserves_a_final_name_that_appeared_after_capture() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("backup-rollback-collision-{:016x}", rand::random::<u64>())));
        let cfg = empty_data_dir(&tree.0);
        let db = db::open(&cfg.db_path()).unwrap();
        let competing = std::sync::Arc::new(std::sync::Mutex::new(None));
        let captured = competing.clone();
        BEFORE_ROLLBACK_PUBLISH.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |path| {
                fs::write(path, b"existing rollback").unwrap();
                *captured.lock().unwrap() = Some(path.to_path_buf());
            }));
        });
        let result = capture_pre_migration(&cfg, &db);
        BEFORE_ROLLBACK_PUBLISH.with(|hook| *hook.borrow_mut() = None);
        result.unwrap();
        let competing = competing.lock().unwrap().take().unwrap();
        assert_eq!(fs::read(&competing).unwrap(), b"existing rollback");
        let published: Vec<_> = fs::read_dir(cfg.backup_dir())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path != &competing && path.file_name().and_then(OsStr::to_str).is_some_and(is_pre_migration_name)
            })
            .collect();
        assert_eq!(published.len(), 1);
        assert_eq!(rollback_instance(&published[0]), instance(&db).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn rollback_rotation_preserves_a_replacement_of_the_selected_file() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree =
            private_fs::Tree(target.join(format!("backup-rollback-retention-swap-{:016x}", rand::random::<u64>())));
        let cfg = empty_data_dir(&tree.0);
        let root = cfg.backup_dir();
        let db = db::open(&cfg.db_path()).unwrap();
        create(&cfg, None).unwrap();
        for stamp in 1..=3 {
            db::backup_to(&db, &root.join(format!("pre-migrate-{stamp}.db"))).unwrap();
        }
        let oldest = root.join("pre-migrate-1.db");
        let parked = root.join("parked.db");
        let destination = parked.clone();
        BEFORE_ROLLBACK_REMOVE.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |path| {
                fs::rename(path, &destination).unwrap();
                fs::write(path, b"replacement").unwrap();
            }));
        });
        let result = rotate_pre_migration(&cfg);
        BEFORE_ROLLBACK_REMOVE.with(|hook| *hook.borrow_mut() = None);
        assert_eq!(result.unwrap(), 0);
        assert_eq!(fs::read(oldest).unwrap(), b"replacement");
        assert_eq!(rollback_instance(&parked), instance(&db).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn interrupted_stage_sweeps_only_remove_the_directory_that_supplied_the_marker() {
        for name in [
            format!("{UNFINISHED}chorus-20260101-040000-00000001"),
            format!("{}0000000000000001", private_fs::RESTORE_SCRATCH),
        ] {
            let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
            let tree = private_fs::Tree(target.join(format!("backup-sweep-stage-swap-{:016x}", rand::random::<u64>())));
            fs::create_dir(&tree.0).unwrap();
            let scratch = tree.0.join(&name);
            let parked = tree.0.join("parked");
            fs::create_dir(&scratch).unwrap();
            fs::write(scratch.join(DATABASE_NAME), b"interrupted copy").unwrap();
            drop(private_fs::RunLock::hold(&scratch.join(private_fs::SCRATCH_MARKER)).unwrap());
            let destination = parked.clone();
            private_fs::before_scratch_sweep(Some(Box::new(move |path| {
                fs::rename(path, &destination).unwrap();
                fs::create_dir(path).unwrap();
                fs::write(path.join("notes"), b"unrelated contents").unwrap();
            })));
            sweep_unfinished_path(&tree.0, Duration::ZERO);
            private_fs::before_scratch_sweep(None);
            assert_eq!(fs::read(scratch.join("notes")).unwrap(), b"unrelated contents");
            assert_eq!(fs::read(parked.join(DATABASE_NAME)).unwrap(), b"interrupted copy");
            assert!(parked.join(private_fs::SCRATCH_MARKER).exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn standalone_check_changes_markers_only_in_the_opened_snapshot() {
        for damaged in [false, true] {
            let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
            let tree = private_fs::Tree(target.join(format!("backup-check-root-swap-{:016x}", rand::random::<u64>())));
            fs::create_dir(&tree.0).unwrap();
            let cfg = empty_data_dir(&tree.0);
            let root = cfg.backup_dir();
            let snapshot = create(&cfg, None).unwrap();
            let replacement = tree.0.join("replacement");
            let parked = tree.0.join("parked");
            let work = tree.0.join("work");
            fs::create_dir(&replacement).unwrap();
            fs::create_dir(&work).unwrap();
            let name = snapshot.file_name().unwrap();
            let substitute = replacement.join(name);
            fs::create_dir(&substitute).unwrap();
            for file in [DATABASE_NAME, MANIFEST_NAME] {
                fs::copy(snapshot.join(file), substitute.join(file)).unwrap();
            }
            let certificate = fs::read(snapshot.join(VERIFIED)).unwrap();
            if damaged {
                fs::write(snapshot.join(DATABASE_NAME), b"damaged copy").unwrap();
                fs::write(substitute.join(VERIFIED), &certificate).unwrap();
            } else {
                fs::remove_file(snapshot.join(VERIFIED)).unwrap();
            }
            let (configured, park) = (root.clone(), parked.clone());
            let swap: AfterStage = Box::new(move |_| {
                fs::rename(&configured, &park).unwrap();
                fs::rename(&replacement, &configured).unwrap();
            });
            if damaged {
                BEFORE_MARKER_INVALIDATION.with(|hook| *hook.borrow_mut() = Some(swap));
            } else {
                after_stage(Some(swap));
            }
            let outcome = check_restorable(&snapshot, &work);
            BEFORE_MARKER_INVALIDATION.with(|hook| *hook.borrow_mut() = None);
            after_stage(None);
            assert!(outcome.is_err(), "the original root moved");
            let original = parked.join(name).join(VERIFIED);
            let installed = snapshot.join(VERIFIED);
            if damaged {
                assert!(!original.exists(), "proven damage clears the original certificate");
                assert_eq!(fs::read(installed).unwrap(), certificate);
            } else {
                assert_eq!(fs::read(original).unwrap(), certificate);
                assert!(!installed.exists(), "the replacement was never checked");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn writer_stage_replacement_stays_untouched_at_capture_check_and_publication() {
        for phase in ["before capture", "after capture", "after check", "before publication"] {
            let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
            let tree =
                private_fs::Tree(target.join(format!("backup-writer-stage-swap-{:016x}", rand::random::<u64>())));
            fs::create_dir(&tree.0).unwrap();
            let cfg = empty_data_dir(&tree.0);
            let root = cfg.backup_dir();
            let parked = root.join("parked");
            let (hook_root, hook_parked) = (root.clone(), parked.clone());
            let swap: AfterDbCopy = Box::new(move |_| {
                let stage = fs::read_dir(&hook_root)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .find(|path| path.file_name().and_then(OsStr::to_str).is_some_and(is_unfinished_name))
                    .unwrap();
                fs::rename(&stage, &hook_parked).unwrap();
                fs::create_dir(&stage).unwrap();
                fs::write(stage.join("keep"), b"unrelated directory").unwrap();
            });
            match phase {
                "before capture" => BEFORE_DB_COPY.with(|hook| *hook.borrow_mut() = Some(swap)),
                "after capture" => after_db_copy(Some(swap)),
                "after check" => after_stage(Some(swap)),
                "before publication" => before_publish(Some(swap)),
                _ => unreachable!(),
            }
            let result = create(&cfg, None);
            BEFORE_DB_COPY.with(|hook| *hook.borrow_mut() = None);
            after_db_copy(None);
            after_stage(None);
            before_publish(None);

            assert!(result.is_err(), "{phase}: {result:?}");
            let names: Vec<_> = fs::read_dir(&root).unwrap().map(|entry| entry.unwrap().file_name()).collect();
            assert!(
                names.iter().all(|name| !name.to_str().is_some_and(is_snapshot_name)),
                "{phase}: nothing should be published"
            );
            let replacement = names.iter().find(|name| name.to_str().is_some_and(is_unfinished_name)).unwrap();
            let entries: Vec<_> =
                fs::read_dir(root.join(replacement)).unwrap().map(|entry| entry.unwrap().file_name()).collect();
            assert_eq!(entries, ["keep"], "{phase}: only the replacement's own entry should survive");
            assert_eq!(fs::read(root.join(replacement).join("keep")).unwrap(), b"unrelated directory");
            assert!(parked.join(DATABASE_NAME).is_file(), "{phase}: capture must use the original stage");
            assert!(parked.join(private_fs::SCRATCH_MARKER).is_file(), "{phase}: preserve the interrupted attempt");
        }
    }

    #[cfg(unix)]
    #[test]
    fn direct_reclaim_root_swap_only_mutates_the_claimed_pool() {
        assert_reclaim_root_swap(|cfg| {
            assert_eq!(reclaim_pool(cfg).unwrap(), 2, "A removes its orphan and stranded sibling");
        });
    }

    #[cfg(unix)]
    #[test]
    fn after_writer_reclaim_root_swap_only_mutates_the_claimed_pool() {
        assert_reclaim_root_swap(|cfg| {
            let error = create(cfg, None).unwrap_err();
            assert!(format!("{error:#}").contains("the opened directory was replaced"));
            assert_eq!(snapshot_dirs(&cfg.backup_dir().with_file_name("parked")).len(), 2);
        });
    }

    #[cfg(unix)]
    const OLD_ROTATION_NAME: &str = "chorus-20200101-040000-0000beef";
    #[cfg(unix)]
    const NEW_ROTATION_NAME: &str = "chorus-20210101-040000-0000beef";

    #[cfg(unix)]
    fn rotation_swap_fixture() -> (private_fs::Tree, Config, PathBuf, PathBuf, String, String) {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("backup-rotation-swap-{:016x}", rand::random::<u64>())));
        fs::create_dir(&tree.0).unwrap();
        let mut a = empty_data_dir(&tree.0.join("a"));
        let b = empty_data_dir(&tree.0.join("b"));
        a.backup.keep_daily = 1;
        a.backup.keep_weekly = 0;
        a.backup.keep_monthly = 0;
        let hash_a = add_attachment_bytes(&a, b"A has this attachment");
        let hash_b = add_attachment_bytes(&b, b"B has a different attachment");
        for cfg in [&a, &b] {
            let root = cfg.backup_dir();
            let snapshot = create(cfg, None).unwrap();
            fs::rename(snapshot, root.join(OLD_ROTATION_NAME)).unwrap();
            advance_op_log(cfg);
            let snapshot = create(cfg, None).unwrap();
            fs::rename(snapshot, root.join(NEW_ROTATION_NAME)).unwrap();
        }
        let parked = tree.0.join("parked-a");
        (tree, a, b.backup_dir(), parked, hash_a, hash_b)
    }

    #[cfg(unix)]
    fn preserved_snapshot(snapshot: &Path) -> [Vec<u8>; 3] {
        [DATABASE_NAME, MANIFEST_NAME, VERIFIED].map(|file| fs::read(snapshot.join(file)).unwrap())
    }

    #[cfg(unix)]
    fn restore_rotation_fixture(snapshot: &Path, into: &Path, hash: &str, bytes: &[u8]) {
        restore(snapshot, into).unwrap();
        assert_eq!(fs::read(blob_path(&into.join(BLOB_POOL), hash).unwrap()).unwrap(), bytes);
    }

    #[cfg(unix)]
    #[test]
    fn rotation_after_root_replacement_verifies_and_deletes_only_in_the_locked_pool() {
        let (tree, cfg, b, parked, hash_a, hash_b) = rotation_swap_fixture();
        let root = cfg.backup_dir();
        let old_b = preserved_snapshot(&b.join(OLD_ROTATION_NAME));
        let new_b = preserved_snapshot(&b.join(NEW_ROTATION_NAME));
        let id_b = fs::read(b.join(POOL_ID_FILE)).unwrap();
        let park_a = parked.clone();
        AFTER_ROTATION_SELECTION.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |root: &Path| {
                fs::rename(root, &park_a).unwrap();
                fs::rename(&b, root).unwrap();
            }));
        });
        let outcome = rotate(&cfg);
        AFTER_ROTATION_SELECTION.with(|hook| *hook.borrow_mut() = None);
        outcome.unwrap();

        assert!(!parked.join(OLD_ROTATION_NAME).exists(), "the original doomed copy was retired");
        assert_eq!(preserved_snapshot(&root.join(OLD_ROTATION_NAME)), old_b);
        assert_eq!(preserved_snapshot(&root.join(NEW_ROTATION_NAME)), new_b);
        assert_eq!(fs::read(root.join(POOL_ID_FILE)).unwrap(), id_b);
        assert!(!root.join(OLD_ROTATION_NAME).join(private_fs::SCRATCH_MARKER).exists());
        restore_rotation_fixture(
            &parked.join(NEW_ROTATION_NAME),
            &tree.0.join("restore-a"),
            &hash_a,
            b"A has this attachment",
        );
        restore_rotation_fixture(
            &root.join(OLD_ROTATION_NAME),
            &tree.0.join("restore-b"),
            &hash_b,
            b"B has a different attachment",
        );
    }

    #[cfg(unix)]
    #[test]
    fn rotation_clears_only_the_defective_keeper_marker_in_the_locked_pool() {
        let (tree, cfg, b, parked, hash_a, hash_b) = rotation_swap_fixture();
        let root = cfg.backup_dir();
        let keeper_b = preserved_snapshot(&b.join(NEW_ROTATION_NAME));
        let old_a = preserved_snapshot(&root.join(OLD_ROTATION_NAME));
        let park_a = parked.clone();
        let corrupt_hash = hash_a.clone();
        AFTER_ROTATION_SELECTION.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |root: &Path| {
                let blob = blob_path(&root.join(BLOB_POOL), &corrupt_hash).unwrap();
                fs::write(blob, b"damaged A bytes").unwrap();
                fs::rename(root, &park_a).unwrap();
                fs::rename(&b, root).unwrap();
            }));
        });
        let outcome = rotate(&cfg);
        AFTER_ROTATION_SELECTION.with(|hook| *hook.borrow_mut() = None);
        outcome.unwrap();

        assert!(!parked.join(NEW_ROTATION_NAME).join(VERIFIED).exists());
        assert_eq!(preserved_snapshot(&parked.join(OLD_ROTATION_NAME)), old_a);
        assert_eq!(preserved_snapshot(&root.join(NEW_ROTATION_NAME)), keeper_b);
        assert_eq!(fs::read(blob_path(&parked.join(BLOB_POOL), &hash_a).unwrap()).unwrap(), b"damaged A bytes");
        restore_rotation_fixture(
            &root.join(NEW_ROTATION_NAME),
            &tree.0.join("restore-b"),
            &hash_b,
            b"B has a different attachment",
        );
    }

    #[cfg(unix)]
    #[test]
    fn rotation_marks_only_the_opened_legacy_snapshot_after_a_root_replacement() {
        let (_tree, cfg, b, parked, _, _) = rotation_swap_fixture();
        let root = cfg.backup_dir();
        fs::remove_file(root.join(NEW_ROTATION_NAME).join(VERIFIED)).unwrap();
        let keeper_b = preserved_snapshot(&b.join(NEW_ROTATION_NAME));
        let root_a = root.clone();
        let park_a = parked.clone();
        let count = std::rc::Rc::new(std::cell::Cell::new(0));
        let visits = count.clone();
        after_stage(Some(Box::new(move |snapshot: &Path| {
            if snapshot.file_name().unwrap() == NEW_ROTATION_NAME && visits.replace(visits.get() + 1) == 0 {
                fs::rename(&root_a, &park_a).unwrap();
                fs::rename(&b, &root_a).unwrap();
            }
        })));
        let outcome = rotate(&cfg);
        after_stage(None);
        outcome.unwrap();
        assert!(count.get() > 0, "the hook replaced the root during verification");
        assert!(is_verified(&parked.join(NEW_ROTATION_NAME)));
        assert_eq!(preserved_snapshot(&root.join(NEW_ROTATION_NAME)), keeper_b);
    }

    #[cfg(unix)]
    #[test]
    fn rotation_aborts_retention_when_a_selected_child_is_replaced() {
        for name in [NEW_ROTATION_NAME, OLD_ROTATION_NAME] {
            let (tree, cfg, b, parked, hash_a, _) = rotation_swap_fixture();
            let root = cfg.backup_dir();
            let installed = root.join(name);
            let replacement = b.join(name);
            let replacement_bytes = preserved_snapshot(&replacement);
            let original_bytes = preserved_snapshot(&installed);
            let original = parked.clone();
            let slot = installed.clone();
            after_stage(Some(Box::new(move |snapshot: &Path| {
                assert_eq!(snapshot.file_name().unwrap(), NEW_ROTATION_NAME);
                fs::rename(&slot, &original).unwrap();
                fs::rename(&replacement, &slot).unwrap();
            })));
            let outcome = rotate(&cfg);
            after_stage(None);
            assert!(outcome.unwrap_err().to_string().contains("selected snapshot directory changed"));
            assert_eq!(preserved_snapshot(&installed), replacement_bytes);
            assert_eq!(preserved_snapshot(&parked), original_bytes);
            assert!(!installed.join(private_fs::SCRATCH_MARKER).exists());
            assert!(!root.join(format!("{RETIREMENT_RECOVERY}{OLD_ROTATION_NAME}")).exists());
            assert_eq!(fs::read(blob_path(&root.join(BLOB_POOL), &hash_a).unwrap()).unwrap(), b"A has this attachment");
            assert!(tree.0.join("b").is_dir());
        }
    }

    #[cfg(unix)]
    #[test]
    fn rotation_never_unlinks_a_replacement_at_the_recovery_name() {
        let (_tree, cfg, b, parked, _, _) = rotation_swap_fixture();
        let root = cfg.backup_dir();
        let old_a = preserved_snapshot(&root.join(OLD_ROTATION_NAME));
        let substitute = b.join(OLD_ROTATION_NAME);
        let old_b = preserved_snapshot(&substitute);
        let park_a = parked.clone();
        AFTER_ROTATION_RENAME.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |recovery: &Path| {
                fs::rename(recovery, &park_a).unwrap();
                fs::rename(&substitute, recovery).unwrap();
            }));
        });
        let outcome = rotate(&cfg);
        AFTER_ROTATION_RENAME.with(|hook| *hook.borrow_mut() = None);

        assert!(outcome.unwrap_err().to_string().contains("snapshot recovery directory was replaced"));
        let installed = root.join(format!("{RETIREMENT_RECOVERY}{OLD_ROTATION_NAME}"));
        assert_eq!(preserved_snapshot(&installed), old_b);
        assert_eq!(preserved_snapshot(&parked), old_a);
        assert!(!installed.join(private_fs::SCRATCH_MARKER).exists());
    }

    #[cfg(unix)]
    fn retirement_recovery_fixture() -> (private_fs::Tree, Config, String) {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("backup-retirement-recovery-{:016x}", rand::random::<u64>())));
        let (mut cfg, hash) = data_with_one_attachment(&tree.0.join("live"));
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let op = {
            let conn = db::open(&cfg.db_path()).unwrap();
            write_op(&conn, 1);
            let payload = serde_json::json!({ "blob_hash": hash }).to_string();
            conn.query_row("UPDATE op SET payload = ?1 WHERE seq = 1 RETURNING id", [payload], |row| {
                row.get::<_, String>(0)
            })
            .unwrap()
        };
        let doomed = root.join(OLD_ROTATION_NAME);
        fs::rename(create(&cfg, None).unwrap(), &doomed).unwrap();
        // A real purge commits the debt but cannot settle it while a writer holds the pool.
        let claim = hold_pool_share(&cfg).unwrap();
        let mut conn = db::open(&cfg.db_path()).unwrap();
        let target = crate::purge::Target::Op(op.clone());
        assert_eq!(crate::purge::run(&cfg, &mut conn, &target, "retirement fixture").unwrap(), [op]);
        assert_eq!(crate::purge::pool_owed(&conn).unwrap().as_slice(), std::slice::from_ref(&hash));
        drop(conn);
        drop(claim);
        assert!(!blob_path(&cfg.blob_dir(), &hash).unwrap().exists());
        advance_op_log(&cfg);
        add_attachment_bytes(&cfg, b"the keeper's own attachment");
        fs::rename(create(&cfg, None).unwrap(), root.join(NEW_ROTATION_NAME)).unwrap();
        assert!(refs_at(&root).unwrap().contains(&hash));
        assert!(!read_bounded_manifest(&root.join(NEW_ROTATION_NAME)).unwrap().blobs.iter().any(|b| b.hash == hash));
        // Prove that the doomed copy restores before installing the fault. The restored tree
        // goes away so its attachment cannot make the subsequent recovery test pass.
        let control = tree.0.join("before");
        restore_rotation_fixture(&doomed, &control, &hash, b"attachment");
        fs::remove_dir_all(control).unwrap();
        (tree, cfg, hash)
    }

    #[cfg(unix)]
    fn assert_retirement_recovery_fences_cleaners(cfg: &mut Config, recovery: &Path, hash: &str, only_sibling: bool) {
        use std::os::unix::fs::MetadataExt;

        let root = cfg.backup_dir();
        let canonical = blob_path(&root.join(BLOB_POOL), hash).unwrap();
        let sibling = canonical.with_extension("bad-recoverable");
        if only_sibling {
            fs::rename(&canonical, &sibling).unwrap();
        } else {
            fs::write(&sibling, b"incomplete repair bytes").unwrap();
        }
        let bytes_at = if only_sibling { &sibling } else { &canonical };
        let recovery_identity = fs::metadata(recovery).unwrap().ino();
        let pool_id = fs::read(root.join(POOL_ID_FILE)).unwrap();
        let control_hash = format!("{:x}", Sha256::digest(b"orphaned backup bytes"));
        let orphan = blob_path(&root.join(BLOB_POOL), &control_hash).unwrap();
        fs::create_dir_all(orphan.parent().unwrap()).unwrap();
        fs::write(&orphan, b"orphaned backup bytes").unwrap();
        let expect_bytes = || {
            assert_eq!(fs::read(bytes_at).unwrap(), b"attachment");
            assert_eq!(fs::read(&orphan).unwrap(), b"orphaned backup bytes");
            assert_eq!(fs::read(root.join(POOL_ID_FILE)).unwrap(), pool_id);
            assert_eq!(fs::metadata(recovery).unwrap().ino(), recovery_identity);
            assert!(pending_at(&root));
            assert_eq!(canonical.exists(), !only_sibling);
            if !only_sibling {
                assert_eq!(fs::read(&sibling).unwrap(), b"incomplete repair bytes");
            }
        };
        let expect_debt = |conn: &Connection| {
            let owed = crate::purge::pool_owed(conn).unwrap();
            assert_eq!(owed.len(), 1);
            assert_eq!(owed[0], hash);
        };

        assert!(snapshots_before_purge(cfg).0.iter().any(|path| path == recovery));
        sweep_unfinished_path(&root, Duration::ZERO);
        let pinned = private_fs::pin_trusted_dir(&root).unwrap();
        let name = recovery.file_name().unwrap();
        let id = pinned.directory().child(name).unwrap().id().unwrap();
        discard_unfinished_snapshot(pinned.directory(), name, id);
        assert!(recovery.exists());
        let error = reclaim_pool(cfg).unwrap_err();
        assert!(error.to_string().contains("blocked by snapshot recovery"), "{error:#}");
        expect_bytes();

        take_pool_work_counts();
        TEST_UNFINISHED_AFTER.set(Some(Duration::ZERO));
        let written = create(cfg, None);
        TEST_UNFINISHED_AFTER.set(None);
        written.unwrap();
        assert_eq!(take_pool_work_counts().1, 1, "after-writer reclaim ran the common scan");
        expect_bytes();

        // No retained copy needs to be retired in this pass.
        cfg.backup.keep_daily = 10;
        let error = rotate(cfg).unwrap_err();
        assert!(error.to_string().contains("blocked by snapshot recovery"), "{error:#}");
        expect_bytes();

        let conn = db::open(&cfg.db_path()).unwrap();
        assert!(crate::purge::finish_pending(cfg, &conn).unwrap().is_none());
        expect_debt(&conn);
        expect_bytes();
        drop(conn);
        let reopened = crate::open_and_migrate(cfg).unwrap();
        expect_debt(&reopened);
        expect_bytes();
        crate::purge::drain_pool_owed(cfg);
        expect_debt(&reopened);
        expect_bytes();
    }

    #[cfg(unix)]
    #[test]
    fn retirement_interrupted_at_the_move_preserves_the_only_usable_sibling() {
        let (tree, mut cfg, hash) = retirement_recovery_fixture();
        let root = cfg.backup_dir();
        let old = root.join(OLD_ROTATION_NAME);
        let evidence = preserved_snapshot(&old);
        let recovery = root.join(format!("{RETIREMENT_RECOVERY}{OLD_ROTATION_NAME}"));

        INTERRUPT_IN_ROTATION_DELETE.set(true);
        let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rotate(&cfg)));
        INTERRUPT_IN_ROTATION_DELETE.set(false);
        assert!(interrupted.is_err());
        assert!(!old.exists());
        assert_retirement_recovery_fences_cleaners(&mut cfg, &recovery, &hash, true);
        assert_eq!(preserved_snapshot(&recovery), evidence);

        // Simulate resolution in the fixture. Once published, the normal pool pass can recover
        // the checked sibling and remove the unrelated orphan.
        fs::rename(&recovery, &old).unwrap();
        assert_eq!(reclaim_pool(&cfg).unwrap(), 1);
        assert!(!pending_at(&root));
        crate::purge::drain_pool_owed(&cfg);
        assert!(crate::purge::pool_owed(&db::open(&cfg.db_path()).unwrap()).unwrap().is_empty());
        restore_rotation_fixture(&old, &tree.0.join("after"), &hash, b"attachment");
    }

    #[cfg(unix)]
    #[test]
    fn retirement_source_swap_with_an_occupied_original_preserves_the_displaced_snapshot() {
        let (tree, mut cfg, hash) = retirement_recovery_fixture();
        let root = cfg.backup_dir();
        let old = root.join(OLD_ROTATION_NAME);
        let original_evidence = preserved_snapshot(&old);
        let recovery = root.join(format!("{RETIREMENT_RECOVERY}{OLD_ROTATION_NAME}"));
        let displaced = tree.0.join("displaced");
        let substitute = tree.0.join("substitute");
        let occupant = tree.0.join("occupant");
        fs::rename(create(&cfg, None).unwrap(), &substitute).unwrap();
        add_attachment_bytes(&cfg, b"the occupant's own attachment");
        fs::rename(create(&cfg, None).unwrap(), &occupant).unwrap();
        let substitute_evidence = preserved_snapshot(&substitute);
        let occupant_evidence = preserved_snapshot(&occupant);
        let marker = substitute.join(private_fs::SCRATCH_MARKER);
        fs::write(&marker, b"an older writer's run marker").unwrap();

        let parked = displaced.clone();
        AT_ROTATION_MOVE.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |root, moved| {
                let original = root.join(OLD_ROTATION_NAME);
                if moved {
                    fs::rename(&occupant, original).unwrap();
                } else {
                    fs::rename(&original, &parked).unwrap();
                    fs::rename(&substitute, &original).unwrap();
                }
            }));
        });
        let result = rotate(&cfg);
        AT_ROTATION_MOVE.with(|hook| *hook.borrow_mut() = None);
        assert!(result.unwrap_err().to_string().contains("changed during its removal move"));
        assert_retirement_recovery_fences_cleaners(&mut cfg, &recovery, &hash, false);
        assert_eq!(preserved_snapshot(&displaced), original_evidence);
        assert_eq!(preserved_snapshot(&recovery), substitute_evidence);
        assert_eq!(preserved_snapshot(&old), occupant_evidence);
        assert_eq!(fs::read(recovery.join(private_fs::SCRATCH_MARKER)).unwrap(), b"an older writer's run marker");

        let free = root.join("chorus-20191231-040000-0000beef");
        fs::rename(&displaced, &free).unwrap();
        restore_rotation_fixture(&free, &tree.0.join("after"), &hash, b"attachment");
    }

    #[cfg(unix)]
    #[test]
    fn retirement_rolls_back_a_verified_identity_only_when_its_published_slot_is_free() {
        for occupied in [false, true] {
            let (tree, mut cfg, hash) = retirement_recovery_fixture();
            let root = cfg.backup_dir();
            let old = root.join(OLD_ROTATION_NAME);
            let keeper_marker = root.join(NEW_ROTATION_NAME).join(VERIFIED);
            let certificate = fs::read(&keeper_marker).unwrap();
            let evidence = preserved_snapshot(&old);
            let occupant = occupied.then(|| {
                let path = tree.0.join("occupant");
                fs::rename(create(&cfg, None).unwrap(), &path).unwrap();
                path
            });
            let occupant_evidence = occupant.as_deref().map(preserved_snapshot);
            let original = old.clone();
            let marker = keeper_marker.clone();
            AFTER_ROTATION_RENAME.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move |_| {
                    fs::write(&marker, b"interrupted keeper certificate").unwrap();
                    if let Some(occupant) = &occupant {
                        fs::rename(occupant, &original).unwrap();
                    }
                }));
            });
            let result = rotate(&cfg);
            AFTER_ROTATION_RENAME.with(|hook| *hook.borrow_mut() = None);
            assert!(result.is_err());
            let recovery = root.join(format!("{RETIREMENT_RECOVERY}{OLD_ROTATION_NAME}"));
            fs::write(keeper_marker, certificate).unwrap();
            if let Some(occupant_evidence) = occupant_evidence {
                assert_retirement_recovery_fences_cleaners(&mut cfg, &recovery, &hash, false);
                assert_eq!(preserved_snapshot(&recovery), evidence);
                assert_eq!(preserved_snapshot(&old), occupant_evidence);
                let free = root.join("chorus-20191231-040000-0000beef");
                fs::rename(recovery, &free).unwrap();
                restore_rotation_fixture(&free, &tree.0.join("after"), &hash, b"attachment");
            } else {
                assert!(!recovery.exists());
                assert_eq!(preserved_snapshot(&old), evidence);
                restore_rotation_fixture(&old, &tree.0.join("after"), &hash, b"attachment");
                rotate(&cfg).unwrap();
                assert!(!old.exists(), "the revalidated keeper can authorize a normal retirement");
                assert!(!blob_path(&root.join(BLOB_POOL), &hash).unwrap().exists());
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn ambiguous_legacy_unfinished_snapshots_preserve_complete_and_unknown_references() {
        for legacy_manifest in [Some(true), Some(false), None] {
            let (tree, mut cfg, hash) = retirement_recovery_fixture();
            let root = cfg.backup_dir();
            let old = root.join(OLD_ROTATION_NAME);
            let [database, manifest, verified] = preserved_snapshot(&old);
            let recovery = root.join(format!("{LEGACY_UNFINISHED}{OLD_ROTATION_NAME}"));
            fs::rename(&old, &recovery).unwrap();
            let marker = recovery.join(private_fs::SCRATCH_MARKER);
            let manifest_path = recovery.join(MANIFEST_NAME);
            let expected_manifest = match legacy_manifest {
                Some(true) => {
                    fs::write(&marker, b"generic run marker").unwrap();
                    Some(manifest.as_slice())
                }
                Some(false) => {
                    fs::write(&marker, b"generic run marker").unwrap();
                    fs::write(&manifest_path, b"{\"format\":").unwrap();
                    Some(b"{\"format\":".as_slice())
                }
                None => {
                    fs::remove_file(&manifest_path).unwrap();
                    None
                }
            };
            assert_retirement_recovery_fences_cleaners(&mut cfg, &recovery, &hash, false);
            assert_eq!(fs::read(recovery.join(DATABASE_NAME)).unwrap(), database);
            assert_eq!(fs::read(recovery.join(VERIFIED)).unwrap(), verified);
            assert_eq!(fs::read(&manifest_path).ok().as_deref(), expected_manifest);
            assert_eq!(marker.exists(), legacy_manifest.is_some());

            fs::write(manifest_path, manifest).unwrap();
            fs::rename(&recovery, &old).unwrap();
            restore_rotation_fixture(&old, &tree.0.join("after"), &hash, b"attachment");
        }
    }

    /// Round 14b L3: a retirement killed partway through unlinking its copy's files leaves an
    /// incomplete `.retiring-` entry. Its name still fences every cleaner, and nothing the keeper
    /// had not already authorised for deletion is touched.
    #[cfg(unix)]
    #[test]
    fn a_retirement_cut_partway_through_its_unlinks_still_fences_cleaners() {
        let (_tree, mut cfg, hash) = retirement_recovery_fixture();
        let root = cfg.backup_dir();
        let old = root.join(OLD_ROTATION_NAME);
        let recovery = root.join(format!("{RETIREMENT_RECOVERY}{OLD_ROTATION_NAME}"));
        INTERRUPT_IN_ROTATION_DELETE.set(true);
        let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rotate(&cfg)));
        INTERRUPT_IN_ROTATION_DELETE.set(false);
        assert!(interrupted.is_err());
        assert!(!old.exists());
        // The next pass unlinked the copy's database and its certificate, then was killed too.
        let manifest = fs::read(recovery.join(MANIFEST_NAME)).unwrap();
        fs::remove_file(recovery.join(DATABASE_NAME)).unwrap();
        fs::remove_file(recovery.join(VERIFIED)).unwrap();

        assert_retirement_recovery_fences_cleaners(&mut cfg, &recovery, &hash, false);
        assert_eq!(fs::read(recovery.join(MANIFEST_NAME)).unwrap(), manifest);
        assert!(!recovery.join(DATABASE_NAME).exists() && !recovery.join(VERIFIED).exists());
        // The incomplete copy cannot restore, so only an operator resolves it.
        fs::remove_dir_all(&recovery).unwrap();
        assert!(!recovery.exists());
    }

    /// Round 14b L3: snapshot content is flat. An unexpected nested directory inside a parked
    /// retirement is never walked, and its name keeps fencing every cleaner.
    #[cfg(unix)]
    #[test]
    fn an_unexpected_nested_entry_in_a_parked_retirement_is_never_walked() {
        let (_tree, mut cfg, hash) = retirement_recovery_fixture();
        let root = cfg.backup_dir();
        let old = root.join(OLD_ROTATION_NAME);
        let recovery = root.join(format!("{RETIREMENT_RECOVERY}{OLD_ROTATION_NAME}"));
        INTERRUPT_IN_ROTATION_DELETE.set(true);
        let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rotate(&cfg)));
        INTERRUPT_IN_ROTATION_DELETE.set(false);
        assert!(interrupted.is_err());
        assert!(!old.exists());
        let nested = recovery.join("nested").join("kept.txt");
        fs::create_dir_all(nested.parent().unwrap()).unwrap();
        fs::write(&nested, b"an entry this code never wrote").unwrap();

        assert_retirement_recovery_fences_cleaners(&mut cfg, &recovery, &hash, false);
        assert_eq!(fs::read(&nested).unwrap(), b"an entry this code never wrote");
        // The finisher refuses to walk it, so nothing around it is unlinked either.
        let pinned = private_fs::pin_trusted_dir(&root).unwrap();
        let parked = pinned.directory().child(recovery.file_name().unwrap()).unwrap();
        assert!(parked.remove_flat_files().is_err());
        assert_eq!(fs::read(&nested).unwrap(), b"an entry this code never wrote");
        assert!(recovery.join(DATABASE_NAME).is_file() && recovery.join(VERIFIED).is_file());
        fs::remove_dir_all(&recovery).unwrap();
        assert!(!recovery.exists());
    }

    /// Round 14b L3 (Windows): a keeper invalidated after the native move republishes the parked
    /// copy at its published name - the handle is dropped and the no-replace move goes back - and
    /// rotation reports the error without unlinking anything.
    #[cfg(windows)]
    #[test]
    fn windows_rolls_a_parked_snapshot_back_when_its_keeper_is_invalidated() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree =
            crate::private_fs::Tree(target.join(format!("backup-windows-rollback-{:016x}", rand::random::<u64>())));
        fs::create_dir(&tree.0).unwrap();
        let (mut cfg, hash) = data_with_one_attachment(&tree.0);
        cfg.backup.keep_daily = 1;
        cfg.backup.keep_weekly = 0;
        cfg.backup.keep_monthly = 0;
        let root = cfg.backup_dir();
        let old = root.join("chorus-20200101-040000-0000beef");
        let keeper = root.join("chorus-20210101-040000-0000beef");
        fs::rename(create(&cfg, None).unwrap(), &old).unwrap();
        advance_op_log(&cfg);
        fs::rename(create(&cfg, None).unwrap(), &keeper).unwrap();
        let evidence = [DATABASE_NAME, MANIFEST_NAME, VERIFIED].map(|file| fs::read(old.join(file)).unwrap());
        let keeper_marker = keeper.join(VERIFIED);
        let marker = keeper_marker.clone();
        AFTER_ROTATION_RENAME.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |_| {
                fs::write(&marker, b"interrupted keeper certificate").unwrap();
            }));
        });
        let result = rotate(&cfg);
        AFTER_ROTATION_RENAME.with(|hook| *hook.borrow_mut() = None);
        let error = result.unwrap_err();
        assert!(format!("{error:#}").contains("verification changed"), "{error:#}");

        let recovery = root.join(format!("{RETIREMENT_RECOVERY}chorus-20200101-040000-0000beef"));
        assert!(!recovery.exists(), "the parked copy went back to its published name");
        assert_eq!([DATABASE_NAME, MANIFEST_NAME, VERIFIED].map(|file| fs::read(old.join(file)).unwrap()), evidence);
        restore(&old, &tree.0.join("restored")).unwrap();
        assert!(
            blob_path(&root.join(BLOB_POOL), &hash).unwrap().is_file(),
            "a rolled-back retirement unlinked nothing from the pool"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rotation_reclaim_root_swap_only_mutates_the_claimed_pool() {
        assert_reclaim_root_swap(|cfg| rotate(cfg).unwrap());
    }

    #[cfg(unix)]
    fn assert_reclaim_root_swap(run: impl FnOnce(&Config)) {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("backup-reclaim-root-swap-{:016x}", rand::random::<u64>())));
        let a = tree.0.join("a");
        let b = tree.0.join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let (cfg_a, hash) = data_with_one_attachment(&a);
        let (cfg_b, _) = data_with_one_attachment(&b);
        let snapshot_a = create(&cfg_a, None).unwrap();
        let root_a = cfg_a.backup_dir();
        let root_b = cfg_b.backup_dir();
        let parked_a = root_a.with_file_name("parked");
        let relative_blob = blob_path(Path::new(BLOB_POOL), &hash).unwrap();
        // An orphan and a sibling for the same attachment are present at both roots. B's
        // snapshot refers to the orphan too, so using A's keep set in B would break restore.
        let orphan_hash = add_attachment_bytes(&cfg_b, b"only B references this");
        let snapshot_b = create(&cfg_b, None).unwrap();
        let orphan = blob_path(Path::new(BLOB_POOL), &orphan_hash).unwrap();
        fs::create_dir_all(root_a.join(orphan.parent().unwrap())).unwrap();
        fs::write(root_a.join(&orphan), b"orphan on A").unwrap();
        let sibling = relative_blob.with_extension("bad-recovery");
        fs::write(root_a.join(&sibling), b"A stranded sibling").unwrap();
        fs::write(root_b.join(&sibling), b"B stranded sibling").unwrap();
        fs::write(root_b.join(RECLAIM_PENDING), b"B pending marker").unwrap();
        let verified_b = fs::read(snapshot_b.join(VERIFIED)).unwrap();
        let id_b = fs::read(root_b.join(POOL_ID_FILE)).unwrap();

        let (configured, replacement, parked) = (root_a.clone(), root_b.clone(), parked_a.clone());
        AFTER_POOL_REFERENCES.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                assert!(configured.join(RECLAIM_PENDING).is_file());
                fs::rename(&configured, &parked).unwrap();
                fs::rename(&replacement, &configured).unwrap();
                let held = private_fs::pin_trusted_dir(&parked).unwrap();
                let other = private_fs::pin_trusted_dir(&configured).unwrap();
                assert!(PoolLock::try_exclusive(&held).unwrap().is_none(), "A must still be locked");
                assert!(PoolLock::try_exclusive(&other).unwrap().is_some(), "B has its own lock");
            }));
        });
        let barrier_count = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = barrier_count.clone();
        let (configured, parked) = (root_a.clone(), parked_a.clone());
        SYNC_POOL_SHARD.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |dir| {
                let suffix = dir.display_path().strip_prefix(&configured).unwrap();
                assert!(dir.matches_entry(&parked.join(suffix)), "every barrier must sync A");
                seen.set(seen.get() + 1);
                dir.sync_cleanup()
            }));
        });
        run(&cfg_a);
        AFTER_POOL_REFERENCES.with(|hook| *hook.borrow_mut() = None);
        SYNC_POOL_SHARD.with(|hook| *hook.borrow_mut() = None);

        assert!(barrier_count.get() >= 5, "the shard, its parents and marker removal owe barriers");
        assert_eq!(fs::read(parked_a.join(&relative_blob)).unwrap(), b"attachment");
        assert!(!parked_a.join(&orphan).exists());
        assert!(!parked_a.join(&sibling).exists());
        assert!(!parked_a.join(RECLAIM_PENDING).exists());
        assert_eq!(fs::read(root_a.join(&relative_blob)).unwrap(), b"attachment");
        assert_eq!(fs::read(root_a.join(&orphan)).unwrap(), b"only B references this");
        assert_eq!(fs::read(root_a.join(&sibling)).unwrap(), b"B stranded sibling");
        assert_eq!(fs::read(root_a.join(RECLAIM_PENDING)).unwrap(), b"B pending marker");
        assert_eq!(fs::read(root_a.join(POOL_ID_FILE)).unwrap(), id_b);
        let installed = root_a.join(snapshot_b.file_name().unwrap());
        assert_eq!(fs::read(installed.join(VERIFIED)).unwrap(), verified_b);
        restore(&parked_a.join(snapshot_a.file_name().unwrap()), &a.join("restored")).unwrap();
        let restored = b.join("restored");
        restore(&installed, &restored).unwrap();
        assert_eq!(fs::read(restored.join(&relative_blob)).unwrap(), b"attachment");
        assert_eq!(fs::read(restored.join(&orphan)).unwrap(), b"only B references this");
    }

    #[cfg(unix)]
    #[test]
    fn reclaim_rejects_a_symlinked_shard_and_keeps_the_marker_pending() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = private_fs::Tree(target.join(format!("backup-linked-shard-{:016x}", rand::random::<u64>())));
        let a = tree.0.join("a");
        let b = tree.0.join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let cfg_a = empty_data_dir(&a);
        create(&cfg_a, None).unwrap();
        let (cfg_b, file_b) = snapshot_with_one_attachment(&b);
        let hash = format!("{:x}", Sha256::digest(b"attachment"));
        let relative = blob_path(Path::new(BLOB_POOL), &hash).unwrap();
        let shard = relative.parent().unwrap();
        let linked = cfg_a.backup_dir().join(shard);
        fs::create_dir_all(linked.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(cfg_b.backup_dir().join(shard), &linked).unwrap();

        assert!(reclaim_pool(&cfg_a).is_err());
        assert!(pending_at(&cfg_a.backup_dir()));
        assert!(linked.is_symlink());
        assert_eq!(fs::read(cfg_b.backup_dir().join(&relative)).unwrap(), b"attachment");
        restore(&file_b, &b.join("restored")).unwrap();

        fs::remove_file(&linked).unwrap();
        assert_eq!(reclaim_pool(&cfg_a).unwrap(), 0);
        assert!(!pending_at(&cfg_a.backup_dir()));
    }

    /// A purge that already unlinked a referenced attachment's sibling owes the barrier even if
    /// a later busy or already-absent retry can no longer see that sibling.
    #[test]
    fn a_busy_retry_cannot_settle_a_referenced_sibling_after_its_shard_flush_failed() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = crate::private_fs::Tree(target.join(format!("backup-shard-barrier-{:016x}", rand::random::<u64>())));
        fs::create_dir(&tree.0).unwrap();
        let (cfg, hash) = data_with_one_attachment(&tree.0);
        let snapshot = create(&cfg, None).unwrap();
        let canonical = blob_path(&cfg.backup_dir().join(BLOB_POOL), &hash).unwrap();
        let sibling = canonical.with_extension("bad-incomplete");
        fs::write(&sibling, b"previous repair left this").unwrap();
        let conn = db::open(&cfg.db_path()).unwrap();
        queue_fixture_ticket(&conn, &cfg.backup_dir(), &hash);

        let sync_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls = sync_calls.clone();
        SYNC_POOL_SHARD.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |_| {
                calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Err(std::io::Error::other("injected shard flush failure"))
            }));
        });
        let owed = || crate::purge::pool_owed(&conn).unwrap();
        crate::purge::finish_if_pending(&cfg, &conn);
        assert!(!sibling.exists() && canonical.is_file());
        assert_eq!(sync_calls.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(owed().as_slice(), std::slice::from_ref(&hash));

        let claim = hold_pool_share(&cfg).unwrap();
        crate::purge::finish_if_pending(&cfg, &conn);
        assert_eq!(sync_calls.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(owed().as_slice(), std::slice::from_ref(&hash), "a busy retry cannot prove durability");
        drop(claim);

        crate::purge::finish_if_pending(&cfg, &conn);
        SYNC_POOL_SHARD.with(|hook| *hook.borrow_mut() = None);
        assert_eq!(sync_calls.load(std::sync::atomic::Ordering::Relaxed), 2);
        assert_eq!(owed().as_slice(), std::slice::from_ref(&hash), "an absent sibling still owes the barrier");

        crate::purge::finish_if_pending(&cfg, &conn);
        if cfg!(unix) {
            assert!(owed().is_empty(), "the native shard flush settles the debt");
        } else {
            assert_eq!(owed(), [hash], "without a native barrier the marker stays recoverable");
        }
        restore(&snapshot, &tree.0.join("restored")).unwrap();
    }

    /// Astra D7 final M8: a transient operational SQLite I/O error during `check_inventory` after
    /// the database checksum passes must classify as `Infra` (redacted, preserving `verified.json`),
    /// whereas a genuine manifest/inventory mismatch still clears `verified.json`.
    #[test]
    fn transient_inventory_sqlite_io_error_keeps_verified_marker_while_mismatch_clears_it() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src = crate::private_fs::Tree(target.join(format!("backup-inv-ioerr-m8-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, _) = data_with_one_attachment(&src.0);
        let root = cfg.backup_dir();
        let snap = create(&cfg, None).unwrap();
        assert!(snap.join(VERIFIED).is_file() && is_verified(&snap));
        let work = src.0.join("work");
        fs::create_dir(&work).unwrap();

        CHECK_INVENTORY_STEP.with(|c| {
            *c.borrow_mut() = Some(Box::new(|| {
                Err(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error {
                        code: rusqlite::ErrorCode::SystemIoFailure,
                        extended_code: 266, // SQLITE_IOERR_READ
                    },
                    Some("simulated disk sector read failure".into()),
                ))
            }));
        });
        let err = check_restorable(&snap, &work).unwrap_err();
        CHECK_INVENTORY_STEP.with(|c| *c.borrow_mut() = None);
        let text = format!("{err:#}");
        assert!(text.contains("could not read the restored database's blob inventory"), "{text}");
        assert!(!text.contains("simulated disk sector"), "raw SQLite text leaked: {text}");
        assert!(
            snap.join(VERIFIED).is_file() && is_verified(&snap),
            "transient SQLite IOERR during inventory query must preserve verified.json"
        );
        assert!(
            crate::health::latest_backup(&cfg).unwrap().is_some(),
            "health must continue reporting snapshot after transient inventory IOERR"
        );
        check_restorable(&snap, &work).unwrap();

        // Genuine mismatch: omit the blob from `manifest.json` and stamp a matching `verified.json`
        // for the tampered manifest -> check_restorable must fail AND clear `verified.json`.
        let mut tampered = read_bounded_manifest(&snap).unwrap();
        tampered.blobs.clear();
        let bytes = serde_json::to_vec_pretty(&tampered).unwrap();
        let digest_hex = format!("{:x}", Sha256::digest(&bytes));
        fs::write(snap.join(MANIFEST_NAME), &bytes).unwrap();
        fs::write(snap.join(VERIFIED), serde_json::to_vec(&Verified { manifest_sha256: digest_hex }).unwrap()).unwrap();
        assert!(is_verified(&snap));

        let defect = check_restorable(&snap, &work).unwrap_err();
        assert!(format!("{defect:#}").contains("differs from the complete blobs"), "{defect:#}");
        assert!(!snap.join(VERIFIED).exists(), "genuine inventory mismatch must clear verified.json");

        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Astra D7 final M9: a public `restore` that observes a proven snapshot defect on a writable
    /// snapshot must clear `verified.json` via the shared `stage_or_invalidate` helper so health
    /// stops trusting it and the nightly step creates a replacement, while a read-only source
    /// preserves the underlying restore error even if removing `verified.json` is refused.
    #[test]
    fn public_restore_defect_clears_verified_marker_for_health_and_nightly() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src =
            crate::private_fs::Tree(target.join(format!("backup-restore-inval-m9-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (mut cfg, hash) = data_with_one_attachment(&src.0);
        cfg.backup.time = "00:00".into();
        let root = cfg.backup_dir();
        let snap = create(&cfg, None).unwrap();
        assert!(snap.join(VERIFIED).is_file() && is_verified(&snap));
        assert!(crate::health::latest_backup(&cfg).unwrap().is_some());

        let pool_blob = blob_path(&root.join(BLOB_POOL), &hash).unwrap();
        fs::remove_file(&pool_blob).unwrap();

        let dest = src.0.join("fresh-restore");
        let restore_err = restore(&snap, &dest).unwrap_err();
        assert!(!dest.exists());
        assert!(!snap.join(VERIFIED).exists(), "failed restore on damaged snapshot must clear verified.json");
        assert!(!is_verified(&snap));
        assert!(
            crate::health::latest_backup(&cfg).unwrap().is_none(),
            "health must stop reporting damaged snapshot after failed restore: {restore_err:#}"
        );

        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let replacement = runtime.block_on(run_local_nightly_step(&cfg));
        assert!(
            replacement.is_some(),
            "nightly step must create a replacement once damaged snapshot was invalidated by restore"
        );
        let rep_path = replacement.unwrap();
        assert_ne!(rep_path, snap);
        assert!(is_verified(&rep_path));
        assert!(crate::health::latest_backup(&cfg).unwrap().is_some());

        // Read-only recovery source: `restore` must still return the staging defect cleanly even
        // when removing `verified.json` fails due to read-only permissions.
        let ro_root = src.0.join("readonly-src");
        let mut ro_cfg = cfg.clone();
        ro_cfg.backup.dir = Some(ro_root.clone());
        let ro_snap = create(&ro_cfg, Some(&ro_root)).unwrap();
        fs::remove_file(blob_path(&ro_root.join(BLOB_POOL), &hash).unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&ro_snap, fs::Permissions::from_mode(0o555)).unwrap();
        }
        #[cfg(not(unix))]
        let orig_perms = {
            let orig = fs::metadata(ro_snap.join(VERIFIED)).unwrap().permissions();
            let mut perms = orig.clone();
            perms.set_readonly(true);
            fs::set_permissions(ro_snap.join(VERIFIED), perms).unwrap();
            orig
        };
        let ro_err = format!("{:#}", restore(&ro_snap, &src.0.join("ro-dest")).unwrap_err());
        assert!(!ro_err.to_ascii_lowercase().contains("permission"), "masked defect with permission err: {ro_err}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&ro_snap, fs::Permissions::from_mode(0o700));
        }
        #[cfg(not(unix))]
        if ro_snap.join(VERIFIED).exists() {
            let _ = fs::set_permissions(ro_snap.join(VERIFIED), orig_perms);
        }

        fs::remove_dir_all(&ro_root).unwrap();
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Astra D7 final M10: crashing immediately after closing the scratch marker handle and before
    /// renaming `.unfinished-*` to its published name must leave `SCRATCH_MARKER` on disk so a
    /// later backup's `sweep_unfinished` removes the leftover plaintext copy cleanly.
    #[test]
    fn kill_between_marker_close_and_publish_rename_leaves_sweepable_unfinished_snapshot() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let src =
            crate::private_fs::Tree(target.join(format!("backup-pre-rename-kill-m10-{:016x}", rand::random::<u64>())));
        fs::create_dir(&src.0).unwrap();
        let (cfg, _) = data_with_one_attachment(&src.0);
        let root = cfg.backup_dir();
        private_root(&root).unwrap();

        INTERRUPT_BEFORE_PUBLISH_RENAME.set(true);
        let killed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| create(&cfg, None)));
        INTERRUPT_BEFORE_PUBLISH_RENAME.set(false);
        assert!(killed.is_err(), "crash hook must abort right before publish rename");

        let unfinished: Vec<PathBuf> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|n| is_unfinished_name(&n.to_string_lossy())))
            .collect();
        assert_eq!(unfinished.len(), 1, "expected one unfinished directory: {unfinished:?}");
        assert!(
            unfinished[0].join(crate::private_fs::SCRATCH_MARKER).is_file(),
            "SCRATCH_MARKER must remain on disk across handle close until post-rename unlink"
        );

        std::thread::sleep(Duration::from_millis(20));
        TEST_UNFINISHED_AFTER.set(Some(Duration::from_millis(10)));
        let next = create(&cfg, None);
        TEST_UNFINISHED_AFTER.set(None);
        let published = next.unwrap();
        assert!(!unfinished[0].exists(), "next backup sweep must remove orphaned unfinished snapshot");
        assert!(
            !published.join(crate::private_fs::SCRATCH_MARKER).exists(),
            "published snapshot must unlink SCRATCH_MARKER after publish sync"
        );
        restore(&published, &src.0.join("restored")).unwrap();

        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&src.0).unwrap();
    }

    /// Round 14b M1: a leftover recovery entry fences pool cleanup, not the night's backup. The
    /// published copy is still the night's backup, the pre-migration copies rotate anyway (they
    /// never touch the pool), and the recorded status names the entries that must be checked
    /// instead of reporting a published backup as failed.
    #[test]
    fn a_fenced_pool_publishes_the_nightly_backup_and_still_rotates_pre_migration_copies() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree =
            crate::private_fs::Tree(target.join(format!("backup-nightly-fenced-{:016x}", rand::random::<u64>())));
        fs::create_dir(&tree.0).unwrap();
        let (mut cfg, _) = data_with_one_attachment(&tree.0);
        cfg.backup.time = "00:00".into();
        let root = cfg.backup_dir();
        // Set the pool up once, then leave the night without a snapshot so the nightly runs.
        fs::remove_dir_all(create(&cfg, None).unwrap()).unwrap();
        let source = db::open(&cfg.db_path()).unwrap();
        for stamp in 2..=5 {
            db::backup_to(&source, &root.join(format!("pre-migrate-{stamp:013}.db"))).unwrap();
        }
        drop(source);
        let blocker = root.join(format!("{RETIREMENT_RECOVERY}chorus-20200101-040000-0000beef"));
        fs::create_dir(&blocker).unwrap();
        fs::write(blocker.join(DATABASE_NAME), b"a copy an interrupted retirement parked").unwrap();

        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let snapshot = runtime.block_on(run_local_nightly_step(&cfg));
        assert!(snapshot.is_some(), "the published copy is the night's backup");
        assert!(crate::health::latest_backup(&cfg).unwrap().is_some(), "health reports the published backup");
        // Pre-migration copies never touch the pool, so they rotate whatever rotation decided.
        assert!(!root.join("pre-migrate-0000000000002.db").exists());
        assert!(!root.join("pre-migrate-0000000000003.db").exists());
        assert!(root.join("pre-migrate-0000000000004.db").is_file());
        assert!(root.join("pre-migrate-0000000000005.db").is_file());
        // The entry that blocked rotation is untouched, and the status names it as the cause.
        assert!(blocker.join(DATABASE_NAME).is_file());
        let conn = db::open(&cfg.db_path()).unwrap();
        let recorded = db::meta(&conn, "last_error").unwrap().unwrap_or_default();
        assert!(!recorded.contains("local nightly backup failed"), "{recorded}");
        assert!(recorded.contains("blocked by snapshot recovery"), "{recorded}");
        assert!(recorded.contains("chorus-20200101-040000-0000beef"), "{recorded}");
        drop(conn);

        // Clearing the fence's record touches only that record, never another last_error.
        record_rotation_status(&cfg, &[]);
        let conn = db::open(&cfg.db_path()).unwrap();
        assert_eq!(db::meta(&conn, "last_error").unwrap(), None);
        db::set_meta(
            &conn,
            "last_error",
            &serde_json::json!({"source":"internal","at":1,"message":"unrelated"}).to_string(),
        )
        .unwrap();
        record_rotation_status(&cfg, &[]);
        let kept = db::meta(&conn, "last_error").unwrap().unwrap_or_default();
        assert!(kept.contains("unrelated"), "{kept}");
        drop(conn);
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&tree.0).unwrap();
    }

    /// Round 14b L2: the minute drain retries the pool queue every 60 s, so a fence that stays in
    /// place must warn once per state change, not once per pass. A different cause, or a pass that
    /// can prove the pool again, is a change.
    #[test]
    fn a_fenced_pool_warns_once_per_state_change() {
        let mut warning = PoolWarning::default();
        assert!(warning.is_new(Some("backup pool cleanup is blocked by snapshot recovery: .retiring-a")));
        assert!(!warning.is_new(Some("backup pool cleanup is blocked by snapshot recovery: .retiring-a")));
        assert!(warning.is_new(Some("backup pool cleanup is blocked by snapshot recovery: .retiring-b")));
        assert!(!warning.is_new(Some("backup pool cleanup is blocked by snapshot recovery: .retiring-b")));
        assert!(warning.is_new(None), "a provable pool is a change");
        assert!(!warning.is_new(None));
        assert!(
            warning.is_new(Some("backup pool cleanup is blocked by snapshot recovery: .retiring-b")),
            "blocked again after a pass proved the pool"
        );
    }
}
