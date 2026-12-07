//! Owner-private files and directories, and the private staging that the ordinary restore
//! (`backup::restore`) publishes from and the restore's checks verify. Shared by the local backup
//! path and the checks, so neither keeps its own copy of the protections.
//!
//! Threat model (D-424): other OS users on the same machine are in scope (modes and ACLs); a hostile
//! process running as the same OS user is not (it can already read the data directly).

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, ensure};

mod held;
pub(crate) use held::{HeldDir, exists};

#[cfg(windows)]
pub(crate) mod windows;

/// The staged tree's name inside a scratch directory.
const STAGING: &str = "tree";

/// The file that marks a directory as one this code created for a run (Astra R6-1). Sweeping only
/// ever removes a directory that carries it *and* that no live run still holds; a name is never
/// enough. A restore publishes `tree/` alone, so a published destination never carries it.
pub(crate) const SCRATCH_MARKER: &str = ".chorus-running";

/// An exclusive claim on the directory Chorus made for a run: the marker file, held open (and
/// locked) while the run can still write there. Another process can tell a run that is still going
/// from one whose process died, so an old scratch is never swept from under a live owner, and a
/// directory holding a marker nobody holds is what an interrupted run leaves (Astra R6-1).
pub(crate) struct RunLock(#[allow(dead_code)] File);

impl RunLock {
    /// Create the marker (when a crashed run left none) and hold it; fails when another run holds
    /// it and the runner cannot tell it apart — which is the safe answer.
    pub(crate) fn hold(path: &Path) -> std::io::Result<Self> {
        let file = open_lock_file(path, true)?;
        lock_exclusive(&file)?;
        Ok(Self(file))
    }

    pub(crate) fn hold_in(dir: &HeldDir<'_>) -> std::io::Result<Self> {
        let file = dir.open_or_create(SCRATCH_MARKER, 0)?;
        lock_exclusive(&file)?;
        Ok(Self(file))
    }

    /// Is `path` a marker file that no live run holds? False when it does not exist, is not a
    /// plain file, or cannot be opened — a directory only this code marked and nobody holds is the
    /// one an interrupted run left.
    #[cfg(any(test, not(unix)))]
    pub(crate) fn abandoned(path: &Path) -> bool {
        let Ok(meta) = std::fs::symlink_metadata(path) else { return false };
        if !meta.file_type().is_file() {
            return false;
        }
        let Ok(file) = open_lock_file(path, false) else { return false };
        try_lock_exclusive(&file)
    }

    /// Keep the abandoned marker locked through cleanup, without creating a missing marker.
    #[cfg(unix)]
    pub(crate) fn try_abandoned_in(dir: &HeldDir<'_>) -> Option<Self> {
        let file = dir.open_existing_for_sync(SCRATCH_MARKER).ok()?;
        try_lock_exclusive(&file).then_some(Self(file))
    }
}

/// Open the marker without following a link (or a reparse point), creating it when `create`.
fn open_lock_file(path: &Path, create: bool) -> std::io::Result<File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true);
    if create {
        options.create(true).truncate(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
        options.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // no sharing for the life of the handle: another process's marker probe fails while the run
        // lives and succeeds once it is gone; a reparse-point marker is never followed
        options.share_mode(0).custom_flags(0x0020_0000);
    }
    options.open(path)
}

#[cfg(unix)]
fn lock_exclusive(file: &File) -> std::io::Result<()> {
    rustix::fs::flock(file, rustix::fs::FlockOperation::LockExclusive).map_err(std::io::Error::from)
}

#[cfg(unix)]
fn try_lock_exclusive(file: &File) -> bool {
    matches!(rustix::fs::flock(file, rustix::fs::FlockOperation::NonBlockingLockExclusive), Ok(()))
}

#[cfg(windows)]
fn lock_exclusive(_file: &File) -> std::io::Result<()> {
    // the exclusive share mode taken by `open_lock_file` is the lock
    Ok(())
}

#[cfg(windows)]
fn try_lock_exclusive(_file: &File) -> bool {
    // only reached when this handle could be opened with no sharing at all: nobody holds it
    true
}

#[cfg(not(any(unix, windows)))]
fn lock_exclusive(_file: &File) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn try_lock_exclusive(_file: &File) -> bool {
    true
}

/// The file that coordinates a backup directory's shared blob pool: held shared by a run that copies
/// into it and exclusively by the reclaimer, which removes a pool file only when no run can be about
/// to use it (Astra R6-7).
pub(crate) const POOL_LOCK: &str = ".chorus-pool";

/// The file that serializes snapshot capture (naming, copying the database, and recording capture
/// order) across overlapping writers to the same backup root while leaving blob verification outside
/// the critical section (Astra D7 final H2).
pub(crate) const CAPTURE_LOCK: &str = ".chorus-capture";

/// Exclusive advisory claim held across snapshot naming, SQLite capture, and capture-time sampling.
pub(crate) struct CaptureLock {
    file: File,
    root: PinnedDir,
    #[cfg(test)]
    _resource_probe: crate::backup_resource_probe::Held,
}

impl CaptureLock {
    /// Acquire the capture lock for the held directory, blocking on a concurrent capture.
    pub(crate) fn acquire(root: &PinnedDir) -> std::io::Result<Self> {
        let file = root.directory().open_or_create(CAPTURE_LOCK, 3)?;
        #[cfg(unix)]
        lock_exclusive(&file)?;
        #[cfg(not(unix))]
        file.lock()?;
        Ok(Self {
            file,
            root: root.clone(),
            #[cfg(test)]
            _resource_probe: crate::backup_resource_probe::Held::new(crate::backup_resource_probe::Lock::BackupCapture),
        })
    }

    pub(crate) fn root(&self) -> &PinnedDir {
        &self.root
    }

    pub(crate) fn file(&mut self) -> &mut File {
        &mut self.file
    }
}

/// A claim on a backup directory's pool. Several backups may run at once (shared); the reclaim of
/// unreferenced pool files runs only when none does (exclusive), so it never removes a file a run is
/// copying or has just published.
pub(crate) struct Shared;
pub(crate) struct Exclusive;

pub(crate) struct PoolLock<Access> {
    _file: File,
    root: PinnedDir,
    access: std::marker::PhantomData<Access>,
    #[cfg(test)]
    _resource_probe: crate::backup_resource_probe::Held,
}

impl<Access> PoolLock<Access> {
    fn new(file: File, root: &PinnedDir) -> Self {
        Self {
            _file: file,
            root: root.clone(),
            access: std::marker::PhantomData,
            #[cfg(test)]
            _resource_probe: crate::backup_resource_probe::Held::new(crate::backup_resource_probe::Lock::BackupPool),
        }
    }

    pub(crate) fn root(&self) -> &PinnedDir {
        &self.root
    }

    pub(crate) fn directory(&self) -> &HeldDir<'_> {
        self.root.directory()
    }
}

impl PoolLock<Shared> {
    /// Join the runs copying into the pool; fails only when the pool cannot be locked at all.
    pub(crate) fn share(root: &PinnedDir) -> std::io::Result<Self> {
        let file = open_pool_lock(root, true)?;
        #[cfg(unix)]
        rustix::fs::flock(&file, rustix::fs::FlockOperation::LockShared).map_err(std::io::Error::from)?;
        Ok(Self::new(file, root))
    }

    /// Try once to join the runs copying into the pool without blocking. Returns `Ok(None)` when an
    /// exclusive holder owns the pool right now, and propagates non-contention I/O errors immediately.
    #[cfg_attr(unix, allow(dead_code))]
    pub(crate) fn try_share(root: &PinnedDir) -> std::io::Result<Option<Self>> {
        #[cfg(windows)]
        {
            match open_pool_lock(root, true) {
                Ok(file) => Ok(Some(Self::new(file, root))),
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        || matches!(error.raw_os_error(), Some(32 | 33)) =>
                {
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        }
        #[cfg(not(windows))]
        {
            let file = open_pool_lock(root, true)?;
            #[cfg(unix)]
            {
                use rustix::fs::{FlockOperation, flock};
                match flock(&file, FlockOperation::NonBlockingLockShared) {
                    Ok(()) => Ok(Some(Self::new(file, root))),
                    Err(err) => {
                        let io = std::io::Error::from(err);
                        if io.kind() == std::io::ErrorKind::WouldBlock { Ok(None) } else { Err(io) }
                    }
                }
            }
            #[cfg(not(any(unix, windows)))]
            {
                Ok(Some(Self::new(file, root)))
            }
        }
    }
}

impl PoolLock<Exclusive> {
    /// The reclaimer's claim: `None` while any run holds the pool, which is not a failure (the next
    /// rotation asks again).
    pub(crate) fn try_exclusive(root: &PinnedDir) -> std::io::Result<Option<Self>> {
        #[cfg(windows)]
        {
            // the exclusive share mode is taken by the open itself, and a run holding it makes this
            // one fail; any failure here means "someone may be using the pool", never an error
            Ok(open_pool_lock(root, false).ok().map(|file| Self::new(file, root)))
        }
        #[cfg(not(windows))]
        {
            let file = open_pool_lock(root, true)?;
            #[cfg(unix)]
            {
                use rustix::fs::{FlockOperation, flock};
                Ok(matches!(flock(&file, FlockOperation::NonBlockingLockExclusive), Ok(()))
                    .then_some(Self::new(file, root)))
            }
            #[cfg(not(any(unix, windows)))]
            {
                Ok(Some(Self::new(file, root)))
            }
        }
    }
}

/// Open the pool's lock file without following a link, in a directory Chorus marked. On Windows
/// `shared` is the claim itself: a shared open (all sharing allowed) coexists with other runs, an
/// exclusive one takes no sharing at all.
fn open_pool_lock(root: &PinnedDir, shared: bool) -> std::io::Result<File> {
    root.directory().open_or_create(POOL_LOCK, if shared { 7 } else { 0 })
}

/// The ordinary restore (and the check) stages into `chorus-restore-<16 hex>/` in the destination's
/// parent or the work directory (`data_locations::FILES`, "recovery scratch").
pub(crate) const RESTORE_SCRATCH: &str = "chorus-restore-";
/// A scratch an interrupted run left is removed by a later run in the same directory once it is this
/// old: never one a run still going is using (Astra R2-7, R6-1).
pub(crate) const ABANDONED_AFTER: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// A fresh scratch name: `prefix` and 16 random hex digits.
pub(crate) fn scratch_name(prefix: &str) -> std::ffi::OsString {
    std::ffi::OsString::from(format!("{prefix}{:016x}", rand::random::<u64>()))
}

/// Is `name` a scratch name this code makes: `prefix` and 16 lowercase hex digits ([`scratch_name`])?
pub(crate) fn is_scratch_name(prefix: &str, name: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|id| id.len() == 16 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

#[cfg(all(test, unix))]
type BeforeScratchSweep = Box<dyn Fn(&Path)>;

#[cfg(all(test, unix))]
thread_local! {
    static BEFORE_SCRATCH_SWEEP: std::cell::RefCell<Option<BeforeScratchSweep>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, unix))]
pub(crate) fn before_scratch_sweep(hook: Option<BeforeScratchSweep>) {
    BEFORE_SCRATCH_SWEEP.with(|slot| *slot.borrow_mut() = hook);
}

#[cfg(all(test, unix))]
pub(crate) fn run_scratch_sweep_hook(path: &Path) {
    BEFORE_SCRATCH_SWEEP.with(|slot| {
        if let Some(hook) = slot.borrow().as_ref() {
            hook(path);
        }
    });
}

/// Remove what interrupted runs left in `parent`: old, marked directories with this prefix
/// whose run lock can be acquired. Best effort. Returns how many were removed.
pub(crate) fn sweep_abandoned(parent: &Path, prefix: &str, older_than: std::time::Duration) -> usize {
    #[cfg(unix)]
    {
        pin_trusted_dir(parent).map_or(0, |parent| sweep_abandoned_in(parent.directory(), prefix, older_than))
    }
    #[cfg(not(unix))]
    sweep_abandoned_paths(parent, prefix, older_than)
}

#[cfg(not(unix))]
fn sweep_abandoned_paths(parent: &Path, prefix: &str, older_than: std::time::Duration) -> usize {
    let mut removed = 0;
    for entry in std::fs::read_dir(parent).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !is_scratch_name(prefix, name) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        // a symlink or a Windows reparse point is not a directory this code made, and `remove_dir_all`
        // on one is not a removal of what its name shows
        if !meta.file_type().is_dir() || EntryId::at(&path).is_none() {
            continue;
        }
        let old = meta.modified().ok().and_then(|at| at.elapsed().ok()).is_some_and(|age| age >= older_than);
        if old && RunLock::abandoned(&path.join(SCRATCH_MARKER)) && std::fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(unix)]
pub(crate) fn sweep_abandoned_in(parent: &HeldDir<'_>, prefix: &str, older_than: std::time::Duration) -> usize {
    sweep_abandoned_children(parent, older_than, |name| is_scratch_name(prefix, name))
}

/// Apply an age and abandoned-run check to the same opened child that will be cleaned.
#[cfg(unix)]
pub(crate) fn sweep_abandoned_children(
    parent: &HeldDir<'_>,
    older_than: std::time::Duration,
    matches_name: impl Fn(&str) -> bool,
) -> usize {
    let Ok(names) = parent.names() else { return 0 };
    let mut removed = 0;
    for name in names.flatten() {
        if !name.to_str().is_some_and(&matches_name) {
            continue;
        }
        let Ok(dir) = parent.child(&name) else { continue };
        if !dir.is_older_than(older_than) {
            continue;
        }
        let Some(_lock) = RunLock::try_abandoned_in(&dir) else { continue };
        #[cfg(test)]
        run_scratch_sweep_hook(dir.display_path());
        if parent.remove_scratch_child(&name, &dir, |dir| dir.remove_scratch_tree()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// File identity from the OS. Reparse points and symbolic links are never accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct EntryId(u64, u64);

impl EntryId {
    pub(crate) fn at(path: &Path) -> Option<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = std::fs::symlink_metadata(path).ok()?;
            (!metadata.is_symlink()).then(|| Self(metadata.dev(), metadata.ino()))
        }
        #[cfg(not(unix))]
        Self::of_handle(&open_entry(path).ok()?)
    }

    pub(crate) fn of_handle(file: &File) -> Option<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let metadata = file.metadata().ok()?;
            Some(Self(metadata.dev(), metadata.ino()))
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if file.metadata().ok()?.file_attributes() & 0x0400 != 0 {
                return None; // FILE_ATTRIBUTE_REPARSE_POINT
            }
            let info = winapi_util::file::information(winapi_util::HandleRef::from_file(file)).ok()?;
            Some(Self(info.volume_serial_number(), info.file_index()))
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = file;
            None
        }
    }
}

struct StagedEntry {
    path: PathBuf,
    id: EntryId,
    directory: bool,
}

/// An owner-private scratch directory created exclusively inside `parent`. The scratch and parent
/// handles pin their identities while it is in use. Every entry the run makes is recorded by
/// identity; cleanup checks directory identities from the outside in and unlinks only recorded
/// entries, from leaves to root, so a replaced directory or an unexpected file is left alone. The
/// staged tree (`tree/`) can be published once, with an exclusive native move.
pub(crate) struct Scratch {
    pub(crate) path: PathBuf,
    parent: PathBuf,
    dir: File,
    parent_dir: File,
    #[cfg(windows)]
    _ancestors: Vec<File>,
    tree: Option<File>,
    entries: Vec<StagedEntry>,
    /// The run's claim on the marker inside the scratch: held until cleanup, so another run's sweep
    /// can tell this one is still going (Astra R6-1).
    lock: Option<RunLock>,
}

impl Scratch {
    pub(crate) fn acquire(parent: &Path, name: &std::ffi::OsStr) -> std::io::Result<Self> {
        #[cfg(windows)]
        let (parent_dir, ancestors) = windows::pin_restore_parent(parent)?;
        #[cfg(not(windows))]
        let parent_dir = open_entry(parent)?;
        let path = parent.join(name);
        #[cfg(unix)]
        rustix::fs::mkdirat(&parent_dir, name, rustix::fs::Mode::RWXU)?;
        #[cfg(not(unix))]
        create_private_dir(&path)?;
        let dir = open_child_dir(&parent_dir, &path)?;
        // mark it as this code's own before anything else happens in it, so even a run that dies
        // immediately leaves something a later sweep may recognise and remove (Astra R6-1)
        let lock = RunLock::hold(&path.join(SCRATCH_MARKER))?;
        Ok(Self {
            path,
            parent: parent.to_path_buf(),
            dir,
            parent_dir,
            #[cfg(windows)]
            _ancestors: ancestors,
            tree: None,
            entries: Vec::new(),
            lock: Some(lock),
        })
    }

    pub(crate) fn unchanged(&self) -> bool {
        matches_handle(&self.parent, &self.parent_dir) && matches_handle(&self.path, &self.dir)
    }

    /// Give up the run's claim and remove its marker, so the directory can be renamed or removed
    /// (Windows will not let another process do either while this one holds the marker). Tests use
    /// it to model a stronger attacker than the one the claim protects against.
    #[cfg(test)]
    fn release(&mut self) {
        self.lock = None;
        let _ = std::fs::remove_file(self.path.join(SCRATCH_MARKER));
    }

    pub(crate) fn create_tree(&mut self) -> anyhow::Result<PathBuf> {
        ensure!(self.unchanged(), "the restore scratch directory was replaced");
        let path = self.path.join(STAGING);
        #[cfg(unix)]
        rustix::fs::mkdirat(&self.dir, STAGING, rustix::fs::Mode::RWXU)?;
        #[cfg(not(unix))]
        create_private_dir(&path)?;
        self.tree = Some(open_child_dir(&self.dir, &path)?);
        Ok(path)
    }

    /// Record an entry this run created: a file by its open handle, a directory by its path.
    /// Parents must be recorded before their descendants.
    pub(crate) fn record_entry(&mut self, path: &Path, file: Option<&File>) -> anyhow::Result<()> {
        let id = match file {
            Some(file) => EntryId::of_handle(file),
            None => EntryId::at(path),
        }
        .context("could not identify a newly extracted entry")?;
        self.entries.push(StagedEntry { path: path.to_path_buf(), id, directory: file.is_none() });
        Ok(())
    }

    pub(crate) fn publish(&self, target: &Path) -> anyhow::Result<()> {
        self.publish_with(target, native_move_no_replace)
    }

    fn publish_with(
        &self,
        target: &Path,
        native_move: impl FnOnce(&File, &File, &Path, &std::ffi::OsStr, &Path) -> std::io::Result<()>,
    ) -> anyhow::Result<()> {
        let staging = self.path.join(STAGING);
        ensure!(
            self.unchanged() && self.tree.as_ref().is_some_and(|tree| matches_handle(&staging, tree)),
            "the restore scratch directory or staged tree was replaced"
        );
        let count = |directory: &Path| -> std::io::Result<usize> {
            std::fs::read_dir(directory)?.try_fold(0, |count, entry| entry.map(|_| count + 1))
        };
        let mut entry_count = count(&staging)?;
        let mut recorded = 0;
        for entry in self.entries.iter().filter(|entry| entry.path.starts_with(&staging)) {
            ensure!(EntryId::at(&entry.path) == Some(entry.id), "an extracted entry was replaced");
            recorded += 1;
            if entry.directory {
                entry_count += count(&entry.path)?;
            }
        }
        ensure!(entry_count == recorded, "unexpected entries are present in the staged restore");
        let name = target.file_name().context("the restore destination has no name")?;
        publish_no_replace_with(&self.dir, &self.parent_dir, &staging, name, target, native_move)
    }

    fn cleanup(&mut self) {
        // The claim goes before anything is removed: on Windows the marker cannot be deleted while
        // this process holds it, and a sweep racing this cleanup can only do what cleanup does.
        self.lock = None;
        if !self.unchanged() {
            return;
        }
        let _ = std::fs::remove_file(self.path.join(SCRATCH_MARKER));
        let tree_path = self.path.join(STAGING);
        let tree_unchanged = self.tree.as_ref().is_some_and(|tree| matches_handle(&tree_path, tree));
        // Parents are recorded before their descendants. If a directory was swapped, skip
        // everything below it as well as that directory; nothing under a swapped tree is touched.
        let mut changed = std::collections::HashSet::new();
        for entry in &self.entries {
            if (!tree_unchanged && entry.path.starts_with(&tree_path))
                || entry.path.parent().is_some_and(|parent| changed.contains(parent))
                || EntryId::at(&entry.path) != Some(entry.id)
            {
                changed.insert(entry.path.as_path());
            }
        }
        for entry in self.entries.iter().rev().filter(|entry| !changed.contains(entry.path.as_path())) {
            if entry.directory {
                let _ = std::fs::remove_dir(&entry.path);
            } else {
                let _ = std::fs::remove_file(&entry.path);
            }
        }
        // remove_dir refuses a nonempty directory, including any entry not recorded above.
        if tree_unchanged {
            let _ = std::fs::remove_dir(&tree_path);
        }
        let _ = std::fs::remove_dir(&self.path);
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn matches_handle(path: &Path, handle: &File) -> bool {
    EntryId::of_handle(handle).is_some_and(|id| EntryId::at(path) == Some(id))
}

/// A writable immediate parent or replaceable ancestor would invalidate path-based IO inside the
/// scratch. Sticky root-owned ancestors such as /tmp protect entries owned by the operating user.
#[cfg(unix)]
pub(crate) fn refuse_unsafe_parent(parent: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let uid = rustix::process::geteuid().as_raw();
    for (depth, ancestor) in parent.ancestors().enumerate() {
        let info = std::fs::symlink_metadata(ancestor)?;
        let trusted_owner = info.uid() == uid || info.uid() == 0;
        let trusted_mode = info.mode() & 0o022 == 0 || (depth > 0 && info.mode() & 0o1000 != 0);
        ensure!(
            info.is_dir() && trusted_owner && trusted_mode,
            "the restore destination must have a trusted parent directory"
        );
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn refuse_unsafe_parent(_parent: &Path) -> anyhow::Result<()> {
    Ok(())
}

/// A directory that path-based IO goes on under, protected for as long as this value lives: the
/// protections the restore takes, in one place for the restore, its checks, the backup and the
/// pre-migration copy (Astra R2-9). On Unix every ancestor must belong to
/// this user or root and not be writable by others (sticky ancestors aside), so no other account can
/// replace one; on Windows the directory and each ancestor are held open without delete sharing (no
/// rename can swap them) and the directory's own ACL must not let another account replace children.
#[derive(Clone)]
pub(crate) struct PinnedDir {
    directory: Arc<HeldDir<'static>>,
    id: EntryId,
    #[cfg(windows)]
    _ancestors: Arc<Vec<File>>,
}

impl PinnedDir {
    /// The directory's canonical spelling at the time it was opened.
    pub(crate) fn path(&self) -> &Path {
        self.directory.display_path()
    }

    pub(crate) fn directory(&self) -> &HeldDir<'_> {
        &self.directory
    }

    #[cfg(unix)]
    pub(crate) fn ensure_child(&self, name: &std::ffi::OsStr) -> anyhow::Result<Self> {
        let directory = self.directory.ensure_child(name)?.into_anchor();
        let id = directory.id()?;
        Ok(Self { directory: Arc::new(directory), id })
    }

    pub(crate) fn verify(&self) -> anyhow::Result<()> {
        ensure!(EntryId::at(self.path()) == Some(self.id), "the opened directory was replaced");
        Ok(())
    }

    pub(crate) fn verify_location(&self, requested: &Path) -> anyhow::Result<()> {
        ensure!(EntryId::at(&plain_canonical(requested)?) == Some(self.id), "the configured directory was replaced");
        Ok(())
    }
}

/// Pin `dir` (an existing directory) and its ancestors; see [`PinnedDir`].
pub(crate) fn pin_trusted_dir(dir: &Path) -> anyhow::Result<PinnedDir> {
    let path = plain_canonical(dir).context("the directory does not exist")?;
    #[cfg(windows)]
    let (file, ancestors) = windows::pin_restore_parent(&path)
        .map_err(|_| anyhow::anyhow!("the restore destination must have a trusted parent directory"))?;
    refuse_unsafe_parent(&path)?;
    #[cfg(not(windows))]
    let file = open_entry(&path)?;
    let id = EntryId::of_handle(&file).context("identifying the opened directory")?;
    let pinned = PinnedDir {
        directory: Arc::new(HeldDir::new(path, file)),
        id,
        #[cfg(windows)]
        _ancestors: Arc::new(ancestors),
    };
    pinned.verify()?;
    Ok(pinned)
}

/// `canonicalize`, minus Windows' `\\?\` for a plain drive path (`\\?\C:\x` is `C:\x`).
fn plain_canonical(path: &Path) -> std::io::Result<PathBuf> {
    let canonical = path.canonicalize()?;
    #[cfg(windows)]
    {
        let text = canonical.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\")
            && rest.as_bytes().get(1) == Some(&b':')
            && !text.contains('\u{FFFD}')
        {
            return Ok(PathBuf::from(rest));
        }
    }
    Ok(canonical)
}

fn open_entry(path: &Path) -> std::io::Result<File> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags, open};
        Ok(open(path, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?.into())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Zero desired access can obtain identity without opening files for reading or writing.
        std::fs::OpenOptions::new().access_mode(0).custom_flags(0x0220_0000).open(path)
    }
    #[cfg(not(any(unix, windows)))]
    File::open(path)
}

fn open_child_dir(parent: &File, path: &Path) -> std::io::Result<File> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags, openat};
        let name = path.file_name().ok_or_else(|| std::io::Error::other("directory has no name"))?;
        Ok(openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?
        .into())
    }
    #[cfg(not(unix))]
    {
        let _ = parent;
        open_entry(path)
    }
}

#[cfg(windows)]
pub(crate) use windows::create_private_dir;

#[cfg(unix)]
pub(crate) fn create_private_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn create_private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir(path)
}

/// Sync directory entries on platforms that support it here. The Windows publishing paths use
/// their own native moves where needed. Pool cleanup requires the stricter barrier below.
pub(crate) fn sync_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        File::open(path)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// Make an existing directory owner-only when another account can read it. Unix: mode 0700 (the
/// entries inside become unreachable), verified via an `O_NOFOLLOW | O_DIRECTORY` descriptor owned
/// by the current user. Windows: a protected DACL with one inheritable entry for the current user,
/// which Windows propagates to what is already inside.
#[cfg(all(test, unix))]
pub(crate) fn ensure_private_dir(path: &Path) -> std::io::Result<()> {
    use rustix::fs::{Mode, OFlags, open};
    let fd = open(path, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?;
    make_dir_private(&fd)
}

#[cfg(unix)]
fn make_dir_private(fd: impl rustix::fd::AsFd) -> std::io::Result<()> {
    use rustix::fs::{Mode, fchmod, fstat};
    let stat = fstat(&fd)?;
    let uid = rustix::process::geteuid().as_raw();
    if u64::from(stat.st_uid) != u64::from(uid) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the directory is not owned by the current user",
        ));
    }
    if u64::from(stat.st_mode) & 0o077 != 0 {
        fchmod(&fd, Mode::RWXU)?;
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) use windows::ensure_private_dir;

#[cfg(not(any(unix, windows)))]
pub(crate) fn ensure_private_dir(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Create a file exclusively with owner-only mode/ACL, and keep it open: the caller writes and reads
/// through this handle (read+write, so decryption can rewind it), never through the path again.
pub(crate) fn create_private_file(path: &Path) -> std::io::Result<File> {
    #[cfg(windows)]
    {
        windows::create_private_file(path)
    }
    #[cfg(not(windows))]
    {
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(path)
    }
}

/// Publish a staged directory using an exclusive native move. A filesystem that cannot provide
/// that guarantee leaves the staging tree untouched.
#[cfg_attr(not(test), allow(dead_code))]
fn publish_no_replace(
    dir: &File,
    parent_dir: &File,
    staging: &Path,
    name: &std::ffi::OsStr,
    target: &Path,
) -> anyhow::Result<()> {
    publish_no_replace_with(dir, parent_dir, staging, name, target, native_move_no_replace)
}

fn publish_no_replace_with(
    dir: &File,
    parent_dir: &File,
    staging: &Path,
    name: &std::ffi::OsStr,
    target: &Path,
    native_move: impl FnOnce(&File, &File, &Path, &std::ffi::OsStr, &Path) -> std::io::Result<()>,
) -> anyhow::Result<()> {
    let outcome = native_move(dir, parent_dir, staging, name, target);
    finish_publication(outcome, target)
}

fn native_move_no_replace(
    dir: &File,
    parent_dir: &File,
    staging: &Path,
    name: &std::ffi::OsStr,
    target: &Path,
) -> std::io::Result<()> {
    move_no_replace(dir, STAGING.as_ref(), parent_dir, name, staging, target)
}

fn move_no_replace(
    dir: &File,
    source: &std::ffi::OsStr,
    parent_dir: &File,
    name: &std::ffi::OsStr,
    staging: &Path,
    target: &Path,
) -> std::io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    {
        let _ = (staging, target);
        rustix::fs::renameat_with(dir, source, parent_dir, name, rustix::fs::RenameFlags::NOREPLACE)
            .map_err(std::io::Error::from)
    }

    #[cfg(windows)]
    {
        let _ = (dir, source, parent_dir, name);
        use windows::path_text;
        winsafe::MoveFileEx(path_text(staging)?, Some(path_text(target)?), winsafe::co::MOVEFILE::WRITE_THROUGH)
            .map_err(|error| std::io::Error::from_raw_os_error(error.raw() as i32))
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "android", target_vendor = "apple")))]
    {
        let _ = (dir, source, parent_dir, name, staging, target);
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

fn finish_publication(outcome: std::io::Result<()>, target: &Path) -> anyhow::Result<()> {
    if outcome.is_err() && target.symlink_metadata().is_ok() {
        anyhow::bail!("the restore destination appeared while restoring");
    }
    outcome.context("publishing the restore with an exclusive move")
}

/// A guard that deletes a directory tree when dropped, pass or fail (for tests that make files). It
/// only ever removes what it was given, and only when it looks like a directory.
#[cfg(test)]
pub struct Tree(pub PathBuf);

#[cfg(test)]
impl Drop for Tree {
    fn drop(&mut self) {
        if self.0.is_dir() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    /// Astra R2-7 / R6-1: a scratch an interrupted *Chorus* run left is removed by the next run in
    /// that directory once it is old enough. Nothing else is, however its name reads: a completed
    /// restore whose name looks like scratch (its database and anything added there), an old one, a
    /// look-alike name, a file, a symlink to a directory, a fresh scratch and one a live run still
    /// holds are all kept. Only the marker this code writes at acquisition makes a directory
    /// Chorus's own (the blocker: a restore into a matching name was deleted by name and age).
    #[test]
    fn only_a_marked_and_unheld_scratch_is_swept() {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let parent = Tree(target.join(format!("sweep-{:016x}", rand::random::<u64>())));
        std::fs::create_dir(&parent.0).unwrap();
        let abandoned = parent.0.join(format!("{RESTORE_SCRATCH}0123456789abcdef"));
        std::fs::create_dir_all(abandoned.join("tree").join("snapshot")).unwrap();
        std::fs::write(abandoned.join("tree").join("snapshot").join("chorus.db"), b"plaintext").unwrap();
        std::fs::write(abandoned.join(SCRATCH_MARKER), b"").unwrap(); // what a killed run left
        let keep = [
            format!("{RESTORE_SCRATCH}ABCDEF0123456789"),
            format!("{RESTORE_SCRATCH}0123"),
            "chorus-offsite-0123456789abcdef".to_string(),
            "data".to_string(),
        ];
        for name in &keep {
            std::fs::create_dir(parent.0.join(name)).unwrap();
        }
        // a restore published into a directory whose name happens to match the scratch grammar:
        // an ordinary data directory, unmarked, with the database and files added afterwards
        let restored = parent.0.join(format!("{RESTORE_SCRATCH}00112233aabbccdd"));
        std::fs::create_dir_all(restored.join("snapshot")).unwrap();
        std::fs::write(restored.join("snapshot").join("chorus.db"), b"the restored database").unwrap();
        std::fs::write(restored.join("notes.txt"), b"added after the restore").unwrap();
        let restored_before = restored.clone();
        std::fs::write(parent.0.join(format!("{RESTORE_SCRATCH}fedcba9876543210")), b"a file").unwrap();
        // a plain directory with the marker but held by a run that is still going
        let live = parent.0.join(format!("{RESTORE_SCRATCH}5555666677778888"));
        std::fs::create_dir(&live).unwrap();
        let held = RunLock::hold(&live.join(SCRATCH_MARKER)).unwrap();
        // a symlink to a real, marked directory: never followed, never removed through
        let real = parent.0.join("real-scratch-target");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join(SCRATCH_MARKER), b"").unwrap();
        std::fs::write(real.join("kept.txt"), b"kept").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, parent.0.join(format!("{RESTORE_SCRATCH}9999888877776666"))).unwrap();

        assert_eq!(sweep_abandoned(&parent.0, RESTORE_SCRATCH, ABANDONED_AFTER), 0, "too fresh to be abandoned");
        assert!(abandoned.exists());
        assert_eq!(sweep_abandoned(&parent.0, RESTORE_SCRATCH, std::time::Duration::ZERO), 1);
        assert!(!abandoned.exists(), "the marked, unheld scratch of a killed run is swept");
        assert_eq!(
            std::fs::read(restored_before.join("snapshot").join("chorus.db")).unwrap(),
            b"the restored database",
            "a completed restore is never touched, whatever its name"
        );
        assert_eq!(std::fs::read(restored_before.join("notes.txt")).unwrap(), b"added after the restore");
        assert!(live.is_dir(), "a scratch a live run holds is never swept");
        assert_eq!(std::fs::read(real.join("kept.txt")).unwrap(), b"kept", "a symlink is never followed");
        for name in &keep {
            assert!(parent.0.join(name).is_dir(), "{name}");
        }
        assert!(parent.0.join(format!("{RESTORE_SCRATCH}fedcba9876543210")).is_file());
        drop(held);
    }

    /// The marker a restore scratch carries must never reach what it publishes: the published tree
    /// is the staging tree alone, and the scratch directory (marker and all) is gone afterwards.
    #[test]
    fn a_published_restore_carries_no_scratch_marker() {
        let root = temp("pub-marker");
        let mut scratch = Scratch::acquire(&root, &std::ffi::OsString::from("chorus-restore-0badf00d")).unwrap();
        let tree = scratch.create_tree().unwrap();
        let kept = tree.join("chorus.db");
        let mut file = File::create_new(&kept).unwrap();
        file.write_all(b"db").unwrap();
        scratch.record_entry(&kept, Some(&file)).unwrap();
        drop(file);
        let into = root.join("chorus-restore-00112233445566aa");
        scratch.publish(&into).unwrap();
        drop(scratch);
        assert!(into.join("chorus.db").is_file());
        assert!(!into.join(SCRATCH_MARKER).exists(), "the published restore holds no marker");
        // and a later sweep leaves the published restore alone
        assert_eq!(sweep_abandoned(&root, RESTORE_SCRATCH, std::time::Duration::ZERO), 0);
        assert!(into.join("chorus.db").is_file());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A directory for these tests: the target dir when there is one (the owner's C: is nearly
    /// full), else the system temporary directory.
    fn temp(name: &str) -> PathBuf {
        let root = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let dir = root.join(format!("private-fs-{name}-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The round-6 defect: the guard removed whatever directory was at its path when it dropped,
    /// because the scratch had been renamed away and a replacement had taken the name. Cleanup
    /// must leave that replacement (and its contents) exactly as it is.
    #[test]
    fn a_replaced_scratch_directory_is_never_removed() {
        let root = temp("replaced");
        let name = std::ffi::OsString::from("chorus-restore-0badf00d");
        let mut scratch = Scratch::acquire(&root, &name).unwrap();
        let tree = scratch.create_tree().unwrap();
        std::fs::write(tree.join("ours.txt"), b"ours").unwrap();
        let file_path = scratch.path.join("ciphertext.age");
        let file = create_private_file(&file_path).unwrap();
        scratch.record_entry(&file_path, Some(&file)).unwrap();

        drop(file);
        // Windows can block moving a directory while one of its descendants is open.
        drop(scratch.tree.take());
        scratch.release();
        // Someone with write access to the parent renames our scratch away and takes the name.
        let ours = root.join("ours-aside");
        std::fs::rename(&scratch.path, &ours).unwrap();
        let replacement = root.join(&name);
        std::fs::create_dir(&replacement).unwrap();
        std::fs::write(replacement.join("sentinel.txt"), b"sentinel").unwrap();

        drop(scratch);
        assert_eq!(
            std::fs::read(replacement.join("sentinel.txt")).unwrap(),
            b"sentinel",
            "a replacement directory and its contents survive the cleanup"
        );
        assert_eq!(
            std::fs::read(ours.join(STAGING).join("ours.txt")).unwrap(),
            b"ours",
            "the run's own tree is not chased to wherever its inode was moved"
        );
        assert!(ours.join("ciphertext.age").exists(), "nor is its own file");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A tree substituted inside the scratch is neither published nor recursively removed: the
    /// identity this run recorded is what may be published and what may be deleted.
    #[test]
    fn a_substituted_staging_tree_is_never_published_or_removed() {
        let root = temp("substituted");
        let name = std::ffi::OsString::from("chorus-restore-0badf00d");
        let mut scratch = Scratch::acquire(&root, &name).unwrap();
        let tree = scratch.create_tree().unwrap();
        std::fs::write(tree.join("ours.txt"), b"ours").unwrap();
        let file_path = scratch.path.join("ciphertext.age");
        let file = create_private_file(&file_path).unwrap();
        scratch.record_entry(&file_path, Some(&file)).unwrap();

        let ours = scratch.path.join("tree-aside");
        std::fs::rename(&tree, &ours).unwrap();
        std::fs::create_dir(&tree).unwrap();
        std::fs::write(tree.join("sentinel.txt"), b"sentinel").unwrap();

        let into = root.join("into");
        let error = scratch.publish(&into).unwrap_err();
        assert!(format!("{error:#}").contains("replaced"), "{error:#}");
        assert!(!into.exists(), "a substituted tree is never published");

        drop(file);
        drop(scratch);
        assert_eq!(std::fs::read(tree.join("sentinel.txt")).unwrap(), b"sentinel", "the substitution survives");
        assert_eq!(std::fs::read(ours.join("ours.txt")).unwrap(), b"ours");
        assert!(!file_path.exists(), "the file this run wrote is removed");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_unrecorded_entry_inside_the_staging_tree_survives_cleanup() {
        let root = temp("unrecorded");
        let mut scratch = Scratch::acquire(&root, std::ffi::OsStr::new("scratch")).unwrap();
        let tree = scratch.create_tree().unwrap();
        std::fs::write(tree.join("sentinel.txt"), b"sentinel").unwrap();
        drop(scratch);
        assert_eq!(std::fs::read(tree.join("sentinel.txt")).unwrap(), b"sentinel");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn unsupported_exclusive_publication_leaves_the_staging_tree_in_place() {
        for kind in [std::io::ErrorKind::Unsupported, std::io::ErrorKind::InvalidInput] {
            let root = Tree(temp("unsupported"));
            let mut scratch = Scratch::acquire(&root.0, std::ffi::OsStr::new("scratch")).unwrap();
            let stage = scratch.create_tree().unwrap();
            let staged_file = stage.join("keep.txt");
            let mut file = File::create_new(&staged_file).unwrap();
            file.write_all(b"staged").unwrap();
            scratch.record_entry(&staged_file, Some(&file)).unwrap();
            drop(file);

            let destination = root.0.join("into");
            let mut invoked_with_stage = false;
            let result = scratch.publish_with(&destination, |_dir, _parent, seen_stage, _name, seen_target| {
                invoked_with_stage = seen_stage == stage && seen_target == destination;
                Err(std::io::Error::from(kind))
            });
            assert!(invoked_with_stage, "publication must invoke the native move with the real staging path");
            assert!(result.is_err(), "unsupported exclusive move must fail closed");
            assert!(stage.is_dir(), "staging tree must remain in place rather than falling back to rename");
            assert_eq!(std::fs::read(&staged_file).unwrap(), b"staged");
            assert!(!destination.exists(), "no ordinary rename fallback may populate the destination");
            drop(scratch);
            assert!(!destination.exists());
        }
    }

    #[test]
    #[cfg(any(windows, target_os = "linux", target_os = "android", target_vendor = "apple"))]
    fn exclusive_move_preserves_an_empty_destination() {
        let root = Tree(temp("exclusive"));
        let mut scratch = Scratch::acquire(&root.0, std::ffi::OsStr::new("scratch")).unwrap();
        let stage = scratch.create_tree().unwrap();
        let destination = root.0.join("into");
        std::fs::create_dir(&destination).unwrap();
        let original = EntryId::at(&destination).unwrap();
        let result =
            publish_no_replace(&scratch.dir, &scratch.parent_dir, &stage, std::ffi::OsStr::new("into"), &destination);
        assert!(result.is_err());
        assert_eq!(EntryId::at(&destination), Some(original));
        assert!(stage.is_dir());
    }

    #[test]
    fn an_unrecorded_entry_inside_the_staging_tree_prevents_publication() {
        let root = Tree(temp("unrecorded-publish"));
        let mut scratch = Scratch::acquire(&root.0, std::ffi::OsStr::new("scratch")).unwrap();
        let stage = scratch.create_tree().unwrap();
        let foreign = stage.join("sentinel");
        std::fs::write(&foreign, b"existing data").unwrap();
        let target = root.0.join("into");
        assert!(scratch.publish(&target).is_err());
        drop(scratch);
        assert!(!target.exists());
        assert_eq!(std::fs::read(&foreign).unwrap(), b"existing data");
    }

    /// The ordinary path: the tree is published, and nothing of the run's own is left.
    #[test]
    fn a_published_tree_leaves_no_scratch_behind() {
        let root = temp("published");
        let name = std::ffi::OsString::from("chorus-restore-0badf00d");
        let mut scratch = Scratch::acquire(&root, &name).unwrap();
        let tree = scratch.create_tree().unwrap();
        let kept = tree.join("keep.txt");
        let mut file = File::create_new(&kept).unwrap();
        file.write_all(b"keep").unwrap();
        scratch.record_entry(&kept, Some(&file)).unwrap();
        drop(file);
        let outside = scratch.path.join("ciphertext.age");
        let outside_file = create_private_file(&outside).unwrap();
        scratch.record_entry(&outside, Some(&outside_file)).unwrap();
        let into = root.join("into");
        scratch.publish(&into).unwrap();
        let scratch_path = scratch.path.clone();
        drop(outside_file);
        drop(scratch);
        assert_eq!(std::fs::read(into.join("keep.txt")).unwrap(), b"keep");
        assert!(!scratch_path.exists(), "the scratch directory this run made is gone");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_publication_error_omits_the_destination_path() {
        let marker = "synthetic-publication-path-marker";
        let root = Tree(temp(&format!("err-{marker}")));
        let appeared = root.0.join(format!("target-{marker}"));
        std::fs::create_dir(&appeared).unwrap();
        let error = format!(
            "{:#}",
            finish_publication(Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists)), &appeared).unwrap_err()
        );
        assert!(!error.contains(marker), "finish_publication leaked destination path: {error}");
    }

    #[cfg(unix)]
    #[test]
    fn unix_ensure_private_dir_tightens_mode_and_refuses_symlinks() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let root = Tree(temp("ensure-dir"));
        let dir = root.0.join("open");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        ensure_private_dir(&dir).unwrap();
        assert_eq!(std::fs::symlink_metadata(&dir).unwrap().mode() & 0o777, 0o700);

        let target = root.0.join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        let link = root.0.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(ensure_private_dir(&link).is_err());
        assert_eq!(std::fs::symlink_metadata(&target).unwrap().mode() & 0o777, 0o755);
    }
}
