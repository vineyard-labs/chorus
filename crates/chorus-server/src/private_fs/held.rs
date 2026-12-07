use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::marker::PhantomData;
use std::path::{Component, Path, PathBuf};

#[cfg(unix)]
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};

#[derive(PartialEq, Eq)]
pub(super) enum EntryKind {
    Directory,
    File,
    Other,
}

/// An opened directory. On Unix every child lookup uses its descriptor. On Windows a child
/// also holds a no-delete-share handle, and borrows its parent so the entire path stays pinned.
pub(crate) struct HeldDir<'parent> {
    path: PathBuf,
    file: File,
    parent: PhantomData<&'parent ()>,
}

impl<'parent> HeldDir<'parent> {
    pub(super) fn new(path: PathBuf, file: File) -> Self {
        Self { path, file, parent: PhantomData }
    }

    /// Unix child descriptors can outlive their parent after opening.
    #[cfg(unix)]
    pub(super) fn into_anchor(self) -> HeldDir<'static> {
        HeldDir::new(self.path, self.file)
    }

    /// The spelling used when opened, for messages and test hooks. It can go stale on Unix.
    pub(crate) fn display_path(&self) -> &Path {
        &self.path
    }

    #[cfg(unix)]
    pub(super) fn handle(&self) -> &File {
        &self.file
    }

    #[cfg(all(test, unix))]
    pub(crate) fn matches_entry(&self, path: &Path) -> bool {
        super::matches_handle(path, &self.file)
    }

    pub(crate) fn names(&self) -> io::Result<impl Iterator<Item = io::Result<OsString>>> {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            Ok(fs::Dir::read_from(&self.file)?.filter_map(|entry| match entry {
                Ok(entry) => {
                    let name = entry.file_name().to_bytes();
                    (!matches!(name, b"." | b"..")).then(|| Ok(OsStr::from_bytes(name).to_os_string()))
                }
                Err(error) => Some(Err(error.into())),
            }))
        }
        #[cfg(not(unix))]
        Ok(std::fs::read_dir(&self.path)?.map(|entry| entry.map(|entry| entry.file_name())))
    }

    #[cfg(unix)]
    fn kind(&self, name: &OsStr) -> io::Result<EntryKind> {
        let stat = fs::statat(&self.file, component(name)?, AtFlags::SYMLINK_NOFOLLOW)?;
        Ok(match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => EntryKind::Directory,
            FileType::RegularFile => EntryKind::File,
            _ => EntryKind::Other,
        })
    }

    #[cfg(not(unix))]
    fn kind(&self, name: &OsStr) -> io::Result<EntryKind> {
        let info = self.path.join(component(name)?).symlink_metadata()?;
        Ok(if info.is_dir() {
            // A directory with a non-link reparse tag can still contain a retained snapshot.
            // Classify it as a directory so a refused child open stops cleanup.
            EntryKind::Directory
        } else if info.is_file() && !is_link(&info) {
            EntryKind::File
        } else {
            EntryKind::Other
        })
    }

    pub(crate) fn has_entry(&self, name: impl AsRef<OsStr>) -> io::Result<bool> {
        exists(self.kind(name.as_ref())).map(|kind| kind.is_some())
    }

    pub(crate) fn is_file(&self, name: impl AsRef<OsStr>) -> io::Result<bool> {
        exists(self.kind(name.as_ref())).map(|kind| kind == Some(EntryKind::File))
    }

    pub(crate) fn is_dir(&self, name: impl AsRef<OsStr>) -> io::Result<bool> {
        exists(self.kind(name.as_ref())).map(|kind| kind == Some(EntryKind::Directory))
    }

    pub(crate) fn child(&self, name: impl AsRef<OsStr>) -> io::Result<HeldDir<'_>> {
        let name = component(name.as_ref())?;
        let path = self.path.join(name);
        #[cfg(unix)]
        let file = super::open_child_dir(&self.file, &path)?;
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .access_mode(1) // FILE_LIST_DIRECTORY
                .share_mode(3) // FILE_SHARE_READ | FILE_SHARE_WRITE
                .custom_flags(0x0220_0000) // FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
                .open(&path)?
        };
        #[cfg(not(any(unix, windows)))]
        let file = File::open(&path)?;
        let metadata = file.metadata()?;
        if !metadata.is_dir() || is_link(&metadata) {
            return Err(io::Error::other("a backup directory entry is not a plain directory"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.uid() != rustix::process::geteuid().as_raw() || metadata.mode() & 0o022 != 0 {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "a backup child directory is not trusted"));
            }
        }
        Ok(HeldDir::new(path, file))
    }

    pub(crate) fn create_child(&self, name: impl AsRef<OsStr>) -> io::Result<HeldDir<'_>> {
        let name = component(name.as_ref())?;
        self.mkdir(name)?;
        self.child(name)
    }

    pub(crate) fn ensure_child(&self, name: impl AsRef<OsStr>) -> io::Result<HeldDir<'_>> {
        let name = component(name.as_ref())?;
        match self.child(name) {
            Ok(dir) => return Ok(dir),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        match self.mkdir(name) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        self.child(name)
    }

    fn mkdir(&self, name: &OsStr) -> io::Result<()> {
        #[cfg(unix)]
        {
            fs::mkdirat(&self.file, name, Mode::RWXU).map_err(io::Error::from)
        }
        #[cfg(not(unix))]
        super::create_private_dir(&self.path.join(name))
    }

    pub(crate) fn read(&self, name: impl AsRef<OsStr>) -> io::Result<File> {
        self.open_regular(name.as_ref(), false, false, 7)
    }

    pub(crate) fn open_or_create(&self, name: impl AsRef<OsStr>, share: u32) -> io::Result<File> {
        self.open_regular(name.as_ref(), true, true, share)
    }

    pub(crate) fn open_existing_for_sync(&self, name: impl AsRef<OsStr>) -> io::Result<File> {
        self.open_regular(name.as_ref(), true, false, 7)
    }

    fn open_regular(&self, name: &OsStr, write: bool, create: bool, share: u32) -> io::Result<File> {
        let name = component(name)?;
        if matches!(exists(self.kind(name))?, Some(kind) if kind != EntryKind::File) {
            return Err(io::Error::other("a backup pool entry is not a regular file"));
        }
        #[cfg(unix)]
        let file = {
            let _ = share;
            let access = if write { OFlags::RDWR } else { OFlags::RDONLY };
            let create = if create { OFlags::CREATE } else { OFlags::empty() };
            fs::openat(
                &self.file,
                name,
                access | create | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
                Mode::RUSR | Mode::WUSR,
            )
            .map(File::from)?
        };
        #[cfg(not(unix))]
        let file = {
            let mut options = std::fs::OpenOptions::new();
            options.read(true).write(write).create(create).truncate(false);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                options.share_mode(share).custom_flags(0x0020_0000);
            }
            #[cfg(not(windows))]
            let _ = share;
            options.open(self.path.join(name))?
        };
        let info = file.metadata()?;
        if !info.is_file() || is_link(&info) {
            return Err(io::Error::other("a backup pool entry is not a regular file"));
        }
        Ok(file)
    }

    pub(crate) fn create_file(&self, name: impl AsRef<OsStr>) -> io::Result<File> {
        let name = component(name.as_ref())?;
        #[cfg(unix)]
        {
            Ok(fs::openat(
                &self.file,
                name,
                OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )?
            .into())
        }
        #[cfg(not(unix))]
        super::create_private_file(&self.path.join(name))
    }

    /// The rollback database uses a pathname in SQLite. Windows keeps the new entry pinned
    /// against deletion or rename until that write finishes.
    pub(crate) fn create_rollback_stage(&self, name: &str) -> io::Result<File> {
        #[cfg(windows)]
        {
            let name = component(name.as_ref())?;
            super::windows::create_private_file_pinned(&self.path.join(name))
        }
        #[cfg(not(windows))]
        self.create_file(name)
    }

    pub(crate) fn remove_file(&self, name: impl AsRef<OsStr>) -> io::Result<bool> {
        let name = component(name.as_ref())?;
        match exists(self.kind(name))? {
            Some(EntryKind::File) => {}
            None => return Ok(false),
            Some(_) => return Err(io::Error::other("a backup pool entry is not a regular file")),
        }
        #[cfg(unix)]
        let result = fs::unlinkat(&self.file, name, AtFlags::empty()).map_err(io::Error::from);
        #[cfg(not(unix))]
        let result = std::fs::remove_file(self.path.join(name));
        exists(result).map(|result| result.is_some())
    }

    pub(crate) fn replace_file(&self, source: impl AsRef<OsStr>, target: impl AsRef<OsStr>) -> io::Result<()> {
        let source = component(source.as_ref())?;
        let target = component(target.as_ref())?;
        if !self.is_file(source)? || matches!(exists(self.kind(target))?, Some(kind) if kind != EntryKind::File) {
            return Err(io::Error::other("a backup pool entry is not a regular file"));
        }
        #[cfg(unix)]
        {
            fs::renameat(&self.file, source, &self.file, target).map_err(io::Error::from)
        }
        #[cfg(not(unix))]
        std::fs::rename(self.path.join(source), self.path.join(target))
    }

    pub(crate) fn id(&self) -> io::Result<super::EntryId> {
        super::EntryId::of_handle(&self.file).ok_or_else(|| io::Error::other("could not identify the opened directory"))
    }

    /// Keep the file identity alive while a no-delete-share handle is released for a native move.
    #[cfg(windows)]
    pub(crate) fn keep_identity_for_move(&self) -> io::Result<File> {
        let file = super::open_entry(&self.path)?;
        if super::EntryId::of_handle(&file) != Some(self.id()?) {
            return Err(io::Error::other("the selected directory was replaced"));
        }
        Ok(file)
    }

    pub(crate) fn matches_child(&self, name: impl AsRef<OsStr>, expected: super::EntryId) -> io::Result<bool> {
        let name = component(name.as_ref())?;
        #[cfg(unix)]
        {
            exists(self.child(name))?.map(|dir| dir.id()).transpose().map(|id| id == Some(expected))
        }
        #[cfg(not(unix))]
        {
            Ok(self.is_dir(name)? && super::EntryId::at(&self.path.join(name)) == Some(expected))
        }
    }

    pub(crate) fn matches_file(&self, name: impl AsRef<OsStr>, expected: super::EntryId) -> io::Result<bool> {
        Ok(exists(self.read(name))?.as_ref().and_then(super::EntryId::of_handle) == Some(expected))
    }

    /// Snapshot content is flat. If an unexpected directory or link is present, leave the
    /// interrupted snapshot for later recovery instead of walking that entry.
    pub(crate) fn remove_flat_files(&self) -> io::Result<()> {
        let names: Vec<_> = self.names()?.collect::<io::Result<_>>()?;
        for name in &names {
            if !self.is_file(name)? {
                return Err(io::Error::other("the unfinished snapshot contains an unexpected entry"));
            }
        }
        let marker = OsStr::new(super::SCRATCH_MARKER);
        for name in names.iter().filter(|name| name.as_os_str() != marker) {
            self.remove_file(name)?;
        }
        self.remove_file(marker)?;
        Ok(())
    }

    pub(crate) fn remove_empty_child(&self, name: impl AsRef<OsStr>, expected: super::EntryId) -> io::Result<()> {
        let name = component(name.as_ref())?;
        if !self.matches_child(name, expected)? {
            return Err(io::Error::other("the unfinished snapshot directory was replaced"));
        }
        #[cfg(unix)]
        {
            fs::unlinkat(&self.file, name, AtFlags::REMOVEDIR).map_err(io::Error::from)
        }
        #[cfg(not(unix))]
        std::fs::remove_dir(self.path.join(name))
    }

    #[cfg(unix)]
    pub(crate) fn is_older_than(&self, age: std::time::Duration) -> bool {
        self.file
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|elapsed| elapsed >= age)
    }

    #[cfg(unix)]
    pub(crate) fn remove_scratch_child(
        &self,
        name: &OsStr,
        dir: &HeldDir<'_>,
        remove_contents: impl FnOnce(&HeldDir<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        let id = dir.id()?;
        if !self.matches_child(name, id)? {
            return Err(io::Error::other("the scratch directory was replaced"));
        }
        remove_contents(dir)?;
        self.remove_empty_child(name, id)
    }

    /// Restore scratch can contain a staged blob tree. Descend only through opened directories.
    #[cfg(unix)]
    pub(super) fn remove_scratch_tree(&self) -> io::Result<()> {
        let marker = OsStr::new(super::SCRATCH_MARKER);
        for name in self.names()? {
            let name = name?;
            if name == marker {
                continue;
            }
            if self.is_dir(&name)? {
                let dir = self.child(&name)?;
                self.remove_scratch_child(&name, &dir, |dir| dir.remove_scratch_tree())?;
            } else {
                fs::unlinkat(&self.file, &name, AtFlags::empty())?;
            }
        }
        self.remove_file(marker)?;
        Ok(())
    }

    pub(crate) fn rename_no_replace(&self, source: impl AsRef<OsStr>, target: impl AsRef<OsStr>) -> io::Result<()> {
        let source = component(source.as_ref())?;
        let target = component(target.as_ref())?;
        super::move_no_replace(&self.file, source, &self.file, target, &self.path.join(source), &self.path.join(target))
    }

    /// Publish a synced rollback file without replacing an occupied destination. Filesystems
    /// without an exclusive move can safely keep both linked names until the stage is swept.
    pub(crate) fn publish_file_no_replace(
        &self,
        source: &str,
        target: &str,
        expected: super::EntryId,
    ) -> io::Result<()> {
        self.publish_file_with(source, target, expected, || self.rename_no_replace(source, target))
    }

    fn publish_file_with(
        &self,
        source: &str,
        target: &str,
        expected: super::EntryId,
        rename: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        #[cfg(not(unix))]
        let _ = target;
        if !self.matches_file(source, expected)? {
            return Err(io::Error::other("the staged rollback database was replaced"));
        }
        let result = rename();
        #[cfg(unix)]
        if let Err(error) = &result
            && (error.kind() == io::ErrorKind::Unsupported
                || error.raw_os_error() == Some(rustix::io::Errno::NOSYS.raw_os_error())
                || error.raw_os_error() == Some(rustix::io::Errno::INVAL.raw_os_error()))
        {
            fs::linkat(&self.file, source, &self.file, target, AtFlags::empty())?;
            if !self.matches_file(target, expected)? {
                // There is no exclusive move available to undo this link. Preserve both names.
                return Err(io::Error::other("the staged rollback database changed during publication"));
            }
            self.sync()?;
            if self.matches_file(source, expected).unwrap_or(false) {
                let _ = self.remove_file(source);
            }
            return Ok(());
        }
        result
    }

    pub(crate) fn make_private(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            super::make_dir_private(self.handle())
        }
        #[cfg(not(unix))]
        super::ensure_private_dir(&self.path)
    }

    pub(crate) fn sync(&self) -> io::Result<()> {
        #[cfg(unix)]
        self.file.sync_all()?;
        Ok(())
    }

    pub(crate) fn sync_cleanup(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            self.sync()
        }
        #[cfg(not(unix))]
        Err(io::ErrorKind::Unsupported.into())
    }
}

pub(crate) fn exists<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn component(name: &OsStr) -> io::Result<&OsStr> {
    let mut parts = Path::new(name).components();
    // Equality rejects trailing separators and other spellings normalized by Path.
    if matches!(parts.next(), Some(Component::Normal(part)) if part == name) && parts.next().is_none() {
        return Ok(name);
    }
    Err(io::ErrorKind::InvalidInput.into())
}

fn is_link(info: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        info.file_attributes() & 0x0400 != 0
    }
    #[cfg(not(windows))]
    info.is_symlink()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::private_fs::{EntryId, Tree, pin_trusted_dir};

    #[test]
    fn pre_migration_hard_link_fallback_preserves_collisions_and_checks_the_linked_identity() {
        use std::io::Write;
        let base = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = Tree(base.join(format!("rollback-link-fallback-{:016x}", rand::random::<u64>())));
        std::fs::create_dir(&root.0).unwrap();
        let pinned = pin_trusted_dir(&root.0).unwrap();
        let dir = pinned.directory();
        let mut staged = dir.create_file("stage").unwrap();
        staged.write_all(b"captured rollback").unwrap();
        staged.sync_all().unwrap();
        let id = EntryId::of_handle(&staged).unwrap();
        dir.create_file("occupied").unwrap().write_all(b"older rollback").unwrap();
        let unsupported = || Err(io::ErrorKind::Unsupported.into());
        let collision = dir.publish_file_with("stage", "occupied", id, unsupported).unwrap_err();
        assert_eq!(collision.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(root.0.join("occupied")).unwrap(), b"older rollback");
        assert!(dir.matches_file("stage", id).unwrap());

        let result = dir.publish_file_with("stage", "mismatch", id, || {
            std::fs::rename(root.0.join("stage"), root.0.join("displaced"))?;
            dir.create_file("stage")?.write_all(b"replacement")?;
            unsupported()
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(root.0.join("stage")).unwrap(), b"replacement");
        assert_eq!(std::fs::read(root.0.join("mismatch")).unwrap(), b"replacement");
        assert!(dir.matches_file("displaced", id).unwrap());

        dir.publish_file_with("displaced", "published", id, unsupported).unwrap();
        assert!(dir.matches_file("published", id).unwrap());
        assert!(!dir.has_entry("displaced").unwrap());
        assert_eq!(std::fs::read(root.0.join("published")).unwrap(), b"captured rollback");
    }
}
