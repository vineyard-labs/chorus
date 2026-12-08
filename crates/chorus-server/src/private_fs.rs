//! Owner-only files and directories, and the private scratch a restore (and the restore's check)
//! stages in.
//!
//! Threat model (D-424, D-517): other OS users on the same machine are in scope - they are kept out
//! by modes (0700/0600) and owner-only ACLs, and a world-writable backup folder is refused. A hostile
//! process running as the same OS user is not: it can already read the data directly.

#[cfg(not(windows))]
use std::fs::File;
use std::path::{Path, PathBuf};

use anyhow::Context;

#[cfg(windows)]
pub(crate) mod windows;

/// A restore (and its check) stages into `chorus-restore-<16 hex>/` in the destination's parent or
/// the work directory (`data_locations::FILES`, "recovery scratch").
pub(crate) const RESTORE_SCRATCH: &str = "chorus-restore-";
/// A scratch an interrupted run left is removed by a later run in the same directory once it is
/// this old: never one a run still going is using.
pub(crate) const ABANDONED_AFTER: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// The staged tree's name inside a scratch directory.
const STAGING: &str = "tree";

/// A fresh scratch name: `prefix` and 16 random hex digits.
pub(crate) fn scratch_name(prefix: &str) -> std::ffi::OsString {
    std::ffi::OsString::from(format!("{prefix}{:016x}", rand::random::<u64>()))
}

/// Is `name` a scratch name this code makes: `prefix` and 16 lowercase hex digits?
pub(crate) fn is_scratch_name(prefix: &str, name: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|id| id.len() == 16 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

/// Was `path` last changed at least `age` ago? False when that cannot be told.
pub(crate) fn older_than(path: &Path, age: std::time::Duration) -> bool {
    std::fs::symlink_metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|elapsed| elapsed >= age)
}

/// Remove the scratch directories named `prefix…` in `parent` that interrupted runs left (older than
/// `older_than`). Best effort; returns how many went.
pub(crate) fn sweep_abandoned(parent: &Path, prefix: &str, older_than_age: std::time::Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(parent) else { return 0 };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let plain_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if plain_dir
            && is_scratch_name(prefix, &entry.file_name().to_string_lossy())
            && older_than(&path, older_than_age)
            && std::fs::remove_dir_all(&path).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

/// An owner-only scratch directory a run creates inside `parent` and removes again when dropped.
/// Its `tree/` can be published once, to a destination that does not exist.
pub(crate) struct Scratch {
    path: PathBuf,
}

impl Scratch {
    pub(crate) fn create(parent: &Path) -> std::io::Result<Self> {
        sweep_abandoned(parent, RESTORE_SCRATCH, ABANDONED_AFTER);
        let path = parent.join(scratch_name(RESTORE_SCRATCH));
        create_private_dir(&path)?;
        let scratch = Self { path };
        create_private_dir(&scratch.tree())?;
        Ok(scratch)
    }

    pub(crate) fn tree(&self) -> PathBuf {
        self.path.join(STAGING)
    }

    /// Move the staged tree to `target`, which must not exist.
    pub(crate) fn publish(&self, target: &Path) -> anyhow::Result<()> {
        anyhow::ensure!(
            target.symlink_metadata().is_err(),
            "the restore destination {} appeared while restoring",
            target.display()
        );
        std::fs::rename(self.tree(), target).with_context(|| format!("publishing the restore to {}", target.display()))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(windows)]
pub(crate) use windows::{create_private_dir, create_private_file, ensure_private_dir};

/// Create a directory only its owner can use.
#[cfg(not(windows))]
pub(crate) fn create_private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    std::fs::create_dir(path)
}

/// Make an existing directory owner-only when another account can reach it (Unix: mode 0700).
/// Fails when this user may not change it.
#[cfg(not(windows))]
pub(crate) fn ensure_private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if std::fs::metadata(path)?.mode() & 0o077 != 0 {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Create a file exclusively, owner-only (mode 0600 / an owner-only ACL), opened read+write.
#[cfg(not(windows))]
pub(crate) fn create_private_file(path: &Path) -> std::io::Result<File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Refuse a directory every user may write to (D-517): anyone could plant or replace a backup there.
/// On Windows [`ensure_private_dir`] replaces any ACL that lets another account in.
pub(crate) fn refuse_world_writable(path: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mode = std::fs::symlink_metadata(path).with_context(|| format!("reading {}", path.display()))?.mode();
        anyhow::ensure!(
            mode & 0o002 == 0,
            "the backup directory {shown} is writable by every user on this machine, so Chorus will not use it; \
             run `chmod 700 {shown}` or choose another directory",
            shown = path.display()
        );
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Make a directory's entries durable (Unix: fsync the directory). Windows commits a rename's
/// directory entry with the operation itself.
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

/// A guard that deletes a directory tree when dropped, pass or fail (for tests that make files).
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
    use super::*;

    fn tree(name: &str) -> Tree {
        let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let tree = Tree(target.join(format!("{name}-{:016x}", rand::random::<u64>())));
        std::fs::create_dir_all(&tree.0).unwrap();
        tree
    }

    /// A scratch is owner-only, publishes its tree once to a destination that does not exist, and
    /// leaves nothing behind when dropped.
    #[test]
    fn a_scratch_publishes_once_and_cleans_up() {
        let parent = tree("scratch");
        let scratch = Scratch::create(&parent.0).unwrap();
        std::fs::write(scratch.tree().join("chorus.db"), b"db").unwrap();
        let target = parent.0.join("restored");
        scratch.publish(&target).unwrap();
        assert!(scratch.publish(&target).is_err(), "an existing destination is never replaced");
        drop(scratch);
        assert_eq!(std::fs::read(target.join("chorus.db")).unwrap(), b"db");
        let left: Vec<_> = std::fs::read_dir(&parent.0).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left, vec![std::ffi::OsString::from("restored")]);
    }

    /// Only an old scratch is swept: one a run is still using is younger than a day.
    #[test]
    fn only_an_abandoned_scratch_is_swept() {
        let parent = tree("sweep");
        let young = parent.0.join(scratch_name(RESTORE_SCRATCH));
        std::fs::create_dir(&young).unwrap();
        let other = parent.0.join("chorus-restore-notours");
        std::fs::create_dir(&other).unwrap();
        assert_eq!(sweep_abandoned(&parent.0, RESTORE_SCRATCH, ABANDONED_AFTER), 0);
        assert_eq!(sweep_abandoned(&parent.0, RESTORE_SCRATCH, std::time::Duration::ZERO), 1);
        assert!(!young.exists() && other.exists(), "only a name this code makes is swept");
    }

    #[cfg(unix)]
    #[test]
    fn private_entries_are_owner_only_and_a_world_writable_folder_is_refused() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let parent = tree("modes");
        let dir = parent.0.join("dir");
        create_private_dir(&dir).unwrap();
        assert_eq!(std::fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        let file = dir.join("file");
        drop(create_private_file(&file).unwrap());
        assert_eq!(std::fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        ensure_private_dir(&dir).unwrap();
        assert_eq!(std::fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        let error = format!("{:#}", refuse_world_writable(&dir).unwrap_err());
        assert!(error.contains("writable by every user") && error.contains(&dir.display().to_string()), "{error}");
    }
}
