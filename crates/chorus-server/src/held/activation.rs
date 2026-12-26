//! Which program may use which data, and the start that decides it (D-556, D-558; IDENTITY §8.2, OPS §6).
//!
//! The first start of a server that runs held review writes [`ACTIVATED_SEQ`] into `server_meta` ([`begin`]), before
//! there can be any evidence, and nothing ever takes it away or writes it again. A program without held review would
//! show what waits, and would write on over what it doesn't know. So it must not use such data at all, not even to
//! copy, check or back it up. [`may_use`] is the one answer, and it is asked before anything is written:
//! - `db::open` and `db::open_existing`, the only ways to open for writing a database that was there, ask it of the file;
//! - `project::rebuild_swap` and the recovery of an interrupted one ask it of every file they would move;
//! - a backup's check and a restore ask it of the staged copy, and of the data that is replaced;
//! - `chorus-server may-use` answers it for the operator and for `install.sh`.
//!
//! The releases before it store nothing that only held review understands ([`only_held_review`]). So with held review
//! on, data without the key has none of it. If it has some all the same, no release made it, and [`may_use`] refuses it
//! too: nobody can tell what was waiting there and what was not, so nothing is worked out afterwards.

use std::path::{Path, PathBuf};

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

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
    /// This program runs held review, [`ACTIVATED_SEQ`] is not there, and yet there is this much that only held
    /// review understands.
    #[error(
        "This data has {found} records of held changes, but held changes never began on it. No release of Chorus \
         Server leaves data like that: it is from a test version, or it is damaged. Nothing was changed. Go on with \
         the version that ran on it before, or restore a backup. ({})", .path.display()
    )]
    NeverBegan { found: i64, path: PathBuf },
}

/// What the data says of when held review began on it.
fn recorded(conn: &Connection) -> anyhow::Result<Option<Value>> {
    if !crate::db::has_server_meta(conn)? {
        return Ok(None);
    }
    Ok(conn.query_row("SELECT value FROM server_meta WHERE key = ?1", [ACTIVATED_SEQ], |r| r.get(0)).optional()?)
}

/// The op number, if a value of the key is one.
fn as_seq(value: &Value) -> Option<i64> {
    let Value::Text(seq) = value else { return None };
    seq.parse().ok().filter(|_| seq.bytes().all(|b| b.is_ascii_digit()))
}

/// The last op number when held review began on this data; `None`: it never did.
pub fn began_at(conn: &Connection) -> anyhow::Result<Option<i64>> {
    Ok(recorded(conn)?.as_ref().and_then(as_seq))
}

/// Whether this program may use the database `conn` reads (D-443: nothing else asks for the key). `path` is what
/// the operator is shown.
pub fn may_use(conn: &Connection, path: &Path) -> anyhow::Result<()> {
    match recorded(conn)? {
        Some(_) if !super::is_enabled() => Err(CannotUse::NeedsUpgrade(path.into()).into()),
        Some(value) if as_seq(&value).is_none() => Err(CannotUse::Damaged(path.into()).into()),
        None if super::is_enabled() => match held_records(conn)? {
            0 => Ok(()),
            found => Err(CannotUse::NeverBegan { found, path: path.into() }.into()),
        },
        _ => Ok(()),
    }
}

/// Whether an op means something only where held review runs: a turn-on or its tombstone, a remap with a plan
/// (D-548), a held decision and a placement (`front.review_resolve` and `front.change` v2). While held review is off
/// nobody may bring one ([`super::waits_for_held_review`]), so the first start with it finds none.
pub(super) fn only_held_review(kind: &str, v: u32, payload: &serde_json::Value) -> bool {
    match kind {
        "remap.create" => v >= 2,
        "front.review_resolve" | "front.change" => v == 2,
        "pref.set" => super::pref_payload_is_holds_on_or_tombstone(v, payload),
        _ => false,
    }
}

/// How much there is that only held review understands: such ops, and the ledger's own rows. The database may be of
/// an older schema.
fn held_records(conn: &Connection) -> anyhow::Result<i64> {
    let mut there = conn.prepare("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)")?;
    let mut found = 0;
    for table in ["identity_ledger_checkpoint", "front_held", "identity_ledger_win"] {
        if there.query_row([table], |r| r.get(0))? {
            found += conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get::<_, i64>(0))?;
        }
    }
    if there.query_row(["op"], |r| r.get(0))? {
        let mut ops = conn.prepare(
            "SELECT kind, v, payload FROM op
             WHERE kind IN ('remap.create', 'front.review_resolve', 'front.change') AND v >= 2
                OR kind = 'pref.set' AND instr(payload, 'identity.holds_on') > 0",
        )?;
        let mut rows = ops.query([])?;
        while let Some(r) = rows.next()? {
            let payload = crate::oplog::parse_payload(&r.get::<_, String>(2)?);
            found += i64::from(only_held_review(&r.get::<_, String>(0)?, r.get(1)?, &payload));
        }
    }
    Ok(found)
}

/// The first start of a server that runs held review on this data (D-558): in one transaction, what every account needs
/// under this release's capabilities, and the key. A stop before the commit leaves neither, and the next start does it;
/// after it, this never does anything again. Refused, with nothing written, where [`may_use`] refuses.
///
/// Only a serving start gets here without the key ([`must_have_begun`]): no command begins it.
pub(crate) fn begin(conn: &Connection, path: &Path) -> anyhow::Result<()> {
    if !super::is_enabled() || recorded(conn)?.is_some() {
        return Ok(());
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    // the file was asked when it was opened; now nobody else can write
    may_use(&tx, path)?;
    crate::accounts::ensure_release_needs(&tx)?;
    let last: i64 = tx.query_row("SELECT coalesce(max(seq), 0) FROM op", [], |r| r.get(0))?;
    tx.execute("INSERT INTO server_meta(key, value) VALUES (?1, ?2)", params![ACTIVATED_SEQ, last.to_string()])?;
    tx.commit()?;
    tracing::info!(last, "held changes begin on this data; from now on only a version that supports them may use it");
    Ok(())
}

/// For a command that is no server: with held review on, the data must be one it has begun on.
pub(crate) fn must_have_begun(conn: &Connection) -> anyhow::Result<()> {
    anyhow::ensure!(
        !super::is_enabled() || recorded(conn)?.is_some(),
        "held changes have not begun on this data yet: start the server once, then run this again"
    );
    Ok(())
}

/// Judge `conn`'s data as the release that wrote it did: without the key, held review never ran on it, so it is off
/// here for as long as the answer lives, on this thread. For a backup's check; such a restored copy gets the key at its
/// first serving start.
pub(crate) fn as_it_was_written(conn: &Connection) -> anyhow::Result<Option<super::HeldOff>> {
    Ok(recorded(conn)?.is_none().then(super::HeldOff::new))
}

/// [`may_use`] of the file at `path`, which is only read.
pub fn may_use_file(path: &Path) -> anyhow::Result<()> {
    may_use(&crate::db::look_at(path)?, path)
}
