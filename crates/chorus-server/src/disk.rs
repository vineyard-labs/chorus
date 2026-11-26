//! Free space and the disk alarm (D-167). Two volumes matter to an operator: the one holding the
//! data directory (database, blobs, export work) and the one holding backups.
//!
//! Nothing here can fail a request: every answer is "bytes" or "the platform didn't say". The
//! syscall runs on the blocking pool where the callers already are (`admin_health`,
//! `metrics_text`, the CLI), never on an async worker; on a network share it can block for a
//! while, which is exactly why it must not be polled from one.

use std::path::{Path, PathBuf};

/// The nearest existing ancestor: a data directory that doesn't exist yet (or a backups directory
/// configured on a volume that isn't mounted) still reports the volume it would live on.
fn existing(path: &Path) -> Option<PathBuf> {
    let mut p = Some(path);
    while let Some(candidate) = p {
        if candidate.exists() {
            return Some(candidate.to_path_buf());
        }
        p = candidate.parent();
    }
    None
}

/// Free bytes where `path` lives.
///
/// Unix asks `statvfs` through `rustix`, the safe crate the export jobs already use. On Windows
/// there is no safe call among the crates this workspace pins (`GetDiskFreeSpaceExW` lives in
/// `windows-sys`, which is `unsafe`); the workspace forbids `unsafe_code`, so it answers `None`
/// and the alarm reads "unknown". The safe `sysinfo` crate would fill it in — see OPS §7, "To add
/// the Windows side".
pub fn free_space(path: &Path) -> Option<u64> {
    let path = existing(path)?;
    #[cfg(unix)]
    {
        let s = rustix::fs::statvfs(&path).ok()?;
        Some(s.f_bavail.saturating_mul(s.f_frsize))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// One volume's answer: how much is free, and whether that is below the threshold (`None` when the
/// platform didn't say).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Volume {
    pub free_bytes: Option<u64>,
    pub alarm: Option<bool>,
}

/// Is `free` below `threshold`? `None` when there is no number to compare; a threshold of 0 turns
/// the check off (never alarmed).
pub fn alarm(free: Option<u64>, threshold: u64) -> Option<bool> {
    let free = free?;
    Some(threshold != 0 && free < threshold)
}

/// The data and backups volumes, plus the threshold they are judged by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub threshold_bytes: u64,
    pub data: Volume,
    pub backups: Volume,
}

impl Report {
    /// Whether any known volume is below the threshold.
    pub fn alarm_any(&self) -> bool {
        self.data.alarm == Some(true) || self.backups.alarm == Some(true)
    }

    /// `(free, threshold)` pairs worth showing an operator, by name.
    pub fn volumes(&self) -> [(&'static str, Volume); 2] {
        [("data", self.data), ("backups", self.backups)]
    }
}

pub fn report(cfg: &crate::config::Config) -> Report {
    let threshold_bytes = cfg.server.disk_alarm_gb.saturating_mul(1 << 30);
    let volume = |path: &Path| {
        let free = free_space(path);
        Volume { free_bytes: free, alarm: alarm(free, threshold_bytes) }
    };
    Report { threshold_bytes, data: volume(&cfg.server.data_dir), backups: volume(&cfg.backup_dir()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_alarm_is_below_the_threshold_and_off_at_zero() {
        assert_eq!(alarm(Some(4 << 30), 5 << 30), Some(true));
        assert_eq!(alarm(Some(5 << 30), 5 << 30), Some(false), "at the line is not below it");
        assert_eq!(alarm(Some(9 << 30), 5 << 30), Some(false));
        assert_eq!(alarm(None, 5 << 30), None, "unknown is not an alarm");
        assert_eq!(alarm(Some(1), 0), Some(false), "0 turns the check off");
    }

    /// A directory that doesn't exist yet still names the volume it would be created on.
    #[test]
    fn a_missing_directory_reports_its_parent_volume() {
        let root = std::env::temp_dir().join(format!("chorus-disk-test-{:x}", rand::random::<u64>()));
        let missing = root.join("data").join("not-yet");
        let free = free_space(&missing);
        if cfg!(unix) {
            assert!(free.is_some_and(|bytes| bytes > 0), "statvfs answered for a missing child");
        } else {
            assert_eq!(free, None, "no safe call on this platform");
        }
    }
}
