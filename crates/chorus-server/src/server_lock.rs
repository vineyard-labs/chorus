//! The running server's advisory lock (round 3 finding 9): `serve` holds an exclusive lock on
//! `<data_dir>/.server.lock` for the whole process, and the CLI asks it whether a server is running.
//! A `BEGIN EXCLUSIVE` in WAL mode takes only the write lock, so it succeeds against an idle server
//! whose connections are open and doing nothing; a held file lock answers the question reliably,
//! on every platform `std::fs::File::lock` supports.
//!
//! The file is empty: it says "a server is up", never anything about the data (registered in
//! `data_locations::FILES` as no content).

use std::fs::{self, File, OpenOptions};

use crate::config::Config;

/// The lock file's name in the data directory (`data_locations::FILES` declares it).
pub const FILE: &str = ".server.lock";

/// The lock `serve` holds for its whole run; dropping it (a clean exit) releases it.
pub struct ServerLock {
    _file: File,
}

/// Open (or create) the lock file, group-writable like the upload lock so an operator in the
/// service's group can open it (round 7 N1).
fn open(cfg: &Config) -> std::io::Result<File> {
    fs::create_dir_all(&cfg.server.data_dir)?;
    let path = cfg.server.data_dir.join(FILE);
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o664);
    }
    let file = options.open(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o664));
    }
    Ok(file)
}

impl ServerLock {
    /// Hold the lock as the running server. Blocking, like the upload/purge guard: a second server
    /// on one data directory is a configuration error the operator sees as a stuck start.
    pub fn hold(cfg: &Config) -> std::io::Result<Self> {
        let file = open(cfg)?;
        file.lock()?;
        Ok(Self { _file: file })
    }
}

/// Is a server holding the lock? A non-blocking exclusive try answers both a shared and an
/// exclusive holder; ours is released at once when nothing holds it.
pub fn held(cfg: &Config) -> std::io::Result<bool> {
    let file = open(cfg)?;
    match file.try_lock() {
        Ok(()) => Ok(false),
        Err(fs::TryLockError::WouldBlock) => Ok(true),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}
