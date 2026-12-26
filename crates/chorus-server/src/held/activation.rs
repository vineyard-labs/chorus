//! Which program may use which data (D-556; IDENTITY §8.2, OPS §6).
//!
//! The first release that runs held review writes [`ACTIVATED_SEQ`] into `server_meta`, in one transaction with
//! the first evidence, and nothing ever takes it away. A program without held review would show what waits, and
//! would write on over what it doesn't know. So it must not use such data at all, not even to copy, check or
//! back it up. [`may_use`] is the one answer, and it is asked before anything is written:
//! - `db::open` and `db::open_existing`, the only ways to open for writing a database that was there, ask it of the file;
//! - `project::rebuild_swap` and the recovery of an interrupted one ask it of every file they would move;
//! - a backup's check and a restore ask it of the staged copy, and of the data that is replaced;
//! - `chorus-server may-use` answers it for the operator and for `install.sh`.

use std::path::{Path, PathBuf};

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension};

/// `server_meta` key: the last op number when held review first ran here (0 counts). Only that it is there says
/// anything: it is no boundary of an account, no cursor and no switch.
pub const ACTIVATED_SEQ: &str = "held_activated_seq";

/// What the operator is told, with the path after it.
pub const NEEDS_UPGRADE: &str = "This data uses held changes. Upgrade Chorus Server to a version that supports held \
                                 changes before you start, verify or restore it.";

/// Why this program may not use a database.
#[derive(Debug, thiserror::Error)]
pub enum CannotUse {
    /// It has [`ACTIVATED_SEQ`], whatever that says, and this program doesn't run held review. Nothing is wrong
    /// with the data.
    #[error("{NEEDS_UPGRADE} ({})", .0.display())]
    NeedsUpgrade(PathBuf),
    /// This program runs held review, and [`ACTIVATED_SEQ`] is no op number: the data is damaged.
    #[error("the record of when held changes began ({ACTIVATED_SEQ}) is damaged, so this data is not used: {}", .0.display())]
    Damaged(PathBuf),
}

/// Whether this program may use the database `conn` reads (D-443: nothing else asks for the key). `path` is what
/// the operator is shown.
pub fn may_use(conn: &Connection, path: &Path) -> anyhow::Result<()> {
    if !crate::db::has_server_meta(conn)? {
        return Ok(());
    }
    let value: Option<Value> =
        conn.query_row("SELECT value FROM server_meta WHERE key = ?1", [ACTIVATED_SEQ], |r| r.get(0)).optional()?;
    match value {
        None => Ok(()),
        Some(_) if !super::is_enabled() => Err(CannotUse::NeedsUpgrade(path.into()).into()),
        Some(Value::Text(seq)) if seq.bytes().all(|b| b.is_ascii_digit()) && seq.parse::<i64>().is_ok() => Ok(()),
        Some(_) => Err(CannotUse::Damaged(path.into()).into()),
    }
}

/// [`may_use`] of the file at `path`, which is only read.
pub fn may_use_file(path: &Path) -> anyhow::Result<()> {
    may_use(&crate::db::look_at(path)?, path)
}
