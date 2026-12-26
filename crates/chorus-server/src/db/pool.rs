//! One ordered writer and a small pool of read-only WAL snapshots (D-164).

use std::ops::{Deref, DerefMut};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Instant;

use rusqlite::{Connection, OpenFlags};

use crate::metrics::{self, Class};

/// Each reader gets a 2 MiB page cache. Reader mmap is disabled, so a pool of N readers
/// budgets N * 2 MiB for page caches (not result buffers, prepared statements or temp tables).
const CACHE_KIB: i64 = 2048;

/// The one writer's page cache. A transaction that changes more pages than fit writes them to the WAL
/// and reads them back, again and again, so a long one waits for the disk (numbers: OPS.md §7). 32 and
/// 64 MiB gained little more. SQLite takes the memory as pages come in, and keeps it.
pub const WRITER_CACHE_KIB: i64 = 16 * 1024;

/// All shared-state SQLite access. Catch-up validates its snapshot before the writer-held
/// tail/registration handoff; ordinary reads use the short-lease reader pool.
pub struct Db {
    writer: Mutex<Connection>,
    readers: Option<Readers>,
    bulk: Mutex<Option<Connection>>,
    /// Open bulk snapshots, and when the oldest of them began. A snapshot pins the WAL: while one
    /// is open SQLite cannot checkpoint past it (`/metrics` reports the age).
    snapshots: Snapshots,
}

#[derive(Default)]
struct Snapshots {
    open: std::sync::atomic::AtomicUsize,
    oldest_ms: std::sync::atomic::AtomicI64,
}

struct Readers {
    idle: Mutex<Vec<Option<Connection>>>,
    path: std::path::PathBuf,
    available: Condvar,
}

impl Db {
    pub fn new(mut conn: Connection, count: usize) -> anyhow::Result<Self> {
        anyhow::ensure!((1..=16).contains(&count), "server.db_readers must be between 1 and 16");
        anyhow::ensure!(conn.is_autocommit(), "Db needs a connection outside a transaction");
        // The writer's transactions take the write lock at BEGIN, however it was opened (D-519).
        super::write_immediately(&mut conn);
        conn.pragma_update(None, "cache_size", -WRITER_CACHE_KIB)?;
        let path = conn.path().unwrap_or_default();
        // Private in-memory and temporary databases cannot be reopened as WAL readers. Tests
        // retain their real private database and serialize reads on the writer in this mode.
        let readers = if path.is_empty() {
            None
        } else {
            let journal: String = conn.pragma_query_value(None, "journal_mode", |r| r.get(0))?;
            anyhow::ensure!(journal.eq_ignore_ascii_case("wal"), "Db readers require WAL journal mode");
            let mut idle = Vec::with_capacity(count);
            for _ in 0..count {
                idle.push(Some(open_reader(std::path::Path::new(path))?));
            }
            Some(Readers { idle: Mutex::new(idle), available: Condvar::new(), path: path.into() })
        };
        Ok(Self { writer: Mutex::new(conn), readers, bulk: Mutex::new(None), snapshots: Snapshots::default() })
    }

    /// How long the oldest bulk snapshot has been open, in milliseconds (`None` when none is).
    pub fn oldest_snapshot_ms(&self) -> Option<i64> {
        use std::sync::atomic::Ordering::Relaxed;
        let open = self.snapshots.open.load(Relaxed);
        let oldest = self.snapshots.oldest_ms.load(Relaxed);
        (open > 0 && oldest > 0).then(|| crate::now_ms() - oldest)
    }

    fn snapshot_opened(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        let now = crate::now_ms();
        if self.snapshots.open.fetch_add(1, Relaxed) == 0 {
            self.snapshots.oldest_ms.store(now, Relaxed);
        }
    }

    fn snapshot_closed(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        if self.snapshots.open.fetch_sub(1, Relaxed) == 1 {
            self.snapshots.oldest_ms.store(0, Relaxed);
        }
    }

    /// The single writer. Keep the guard through a transaction and its ordered fan-out.
    pub fn write(&self, class: Class) -> Guard<'_> {
        let asked = Instant::now();
        let conn = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let got = Instant::now();
        metrics::get().lock_wait[class as usize].observe_time(got - asked);
        Guard { db: self, held: Some(Held::Writer(conn)), class, got }
    }

    /// A short consistent snapshot. Never retain it across an await; returning the guard ends
    /// the transaction before releasing its connection. Memory databases use the writer.
    pub fn read(&self, class: Class) -> Guard<'_> {
        let Some(pool) = &self.readers else {
            let mut guard = self.write(class);
            let Some(Held::Writer(conn)) = guard.held.take() else { unreachable!() };
            guard.held = Some(Held::MemoryReader(conn));
            guard.execute_batch("PRAGMA query_only = ON; BEGIN DEFERRED").expect("memory reader snapshot");
            return guard;
        };
        let asked = Instant::now();
        let mut idle = pool.idle.lock().unwrap_or_else(|e| e.into_inner());
        let conn = loop {
            if let Some(slot) = idle.pop() {
                break slot;
            }
            idle = pool.available.wait(idle).unwrap_or_else(|e| e.into_inner());
        };
        drop(idle);
        let got = Instant::now();
        metrics::get().reader_wait[class as usize].observe_time(got - asked);
        let conn = conn.filter(|c| reset_reader(c).is_ok());
        let ready = (|| -> anyhow::Result<Connection> {
            let conn = match conn {
                Some(c) => c,
                None => open_reader(&pool.path)?,
            };
            conn.execute_batch("BEGIN DEFERRED")?;
            Ok(conn)
        })();
        let conn = match ready {
            Ok(conn) => conn,
            Err(error) => {
                // Keep the slot even when reopening fails (e.g. temporarily unavailable file).
                // The next acquisition retries; no waiter loses capacity or notification.
                pool.idle.lock().unwrap_or_else(|e| e.into_inner()).push(None);
                pool.available.notify_one();
                panic!("cannot acquire SQLite reader: {error}");
            }
        };
        Guard { db: self, held: Some(Held::Reader(conn)), class, got }
    }

    /// Compatibility for existing test/setup code that takes `state.db.lock().unwrap()`.
    /// Production call sites name their intent with `read` / `write` instead.
    pub fn lock(&self) -> Result<Guard<'_>, std::convert::Infallible> {
        Ok(self.write(Class::Other))
    }

    /// A bulk snapshot has its own connection so even a one-reader pool remains available for
    /// REST. The catch-up work lane bounds these connections. Private memory DBs still serialize.
    pub fn snapshot(&self, class: Class) -> anyhow::Result<Snapshot<'_>> {
        #[cfg(test)]
        SNAPSHOTS_TAKEN.set(SNAPSHOTS_TAKEN.get() + 1);
        let Some(pool) = &self.readers else { return Ok(Snapshot::Memory(self.read(class))) };
        let asked = Instant::now();
        let conn = match self.bulk.lock().unwrap_or_else(|e| e.into_inner()).take() {
            Some(conn) => conn,
            None => open_reader(&pool.path)?,
        };
        conn.execute_batch("BEGIN DEFERRED")?;
        let got = Instant::now();
        metrics::get().reader_wait[class as usize].observe_time(got - asked);
        self.snapshot_opened();
        Ok(Snapshot::File { conn: Some(conn), db: self, class, got })
    }
}

#[cfg(test)]
thread_local! {
    /// How many snapshots this thread asked for.
    pub(crate) static SNAPSHOTS_TAKEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub enum Snapshot<'a> {
    Memory(Guard<'a>),
    File { conn: Option<Connection>, db: &'a Db, class: Class, got: Instant },
}

impl Deref for Snapshot<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        match self {
            Self::Memory(guard) => guard,
            Self::File { conn, .. } => conn.as_ref().expect("snapshot connection"),
        }
    }
}

impl Drop for Snapshot<'_> {
    fn drop(&mut self) {
        if let Self::File { conn, db, class, got } = self {
            db.snapshot_closed();
            metrics::get().reader_hold[*class as usize].since(*got);
            if let Some(conn) = conn.take()
                && reset_reader(&conn).is_ok()
            {
                let mut slot = db.bulk.lock().unwrap_or_else(|e| e.into_inner());
                if slot.is_none() {
                    *slot = Some(conn);
                }
            }
        }
        // Failed resets close the connection; the next acquisition replaces it lazily.
    }
}

enum Held<'a> {
    MemoryReader(MutexGuard<'a, Connection>),
    Writer(MutexGuard<'a, Connection>),
    Reader(Connection),
}

/// A measured writer hold or reader lease. The writer variant also makes the guard !Send,
/// preventing pooled snapshots from escaping into async tasks across an await.
pub struct Guard<'a> {
    db: &'a Db,
    held: Option<Held<'a>>,
    class: Class,
    got: Instant,
}

impl Guard<'_> {
    pub(crate) fn is_reader(&self) -> bool {
        matches!(self.held, Some(Held::Reader(_) | Held::MemoryReader(_)))
    }

    fn release(&mut self) {
        match self.held.take() {
            Some(Held::Writer(conn)) => {
                metrics::get().lock_hold[self.class as usize].since(self.got);
                drop(conn);
            }
            Some(Held::MemoryReader(conn)) => {
                if !conn.is_autocommit()
                    && let Err(error) = conn.execute_batch("ROLLBACK")
                {
                    tracing::error!(%error, "cannot end memory read snapshot");
                }
                if let Err(error) = conn.pragma_update(None, "query_only", false) {
                    tracing::error!(%error, "cannot restore memory writer");
                }
                metrics::get().lock_hold[self.class as usize].since(self.got);
            }
            Some(Held::Reader(conn)) => {
                let Some(pool) = self.db.readers.as_ref() else { return };
                let conn = if reset_reader(&conn).is_ok() {
                    Some(conn)
                } else {
                    // Drop must not panic, especially while another panic is unwinding.
                    open_reader(&pool.path).ok()
                };
                metrics::get().reader_hold[self.class as usize].since(self.got);
                pool.idle.lock().unwrap_or_else(|e| e.into_inner()).push(conn);
                pool.available.notify_one();
            }
            None => {}
        }
    }
}

impl Deref for Guard<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        match self.held.as_ref().expect("guard holds a connection") {
            Held::Writer(conn) | Held::MemoryReader(conn) => conn,
            Held::Reader(conn) => conn,
        }
    }
}

impl DerefMut for Guard<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        match self.held.as_mut().expect("guard holds a connection") {
            Held::Writer(conn) | Held::MemoryReader(conn) => conn,
            Held::Reader(conn) => conn,
        }
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.release();
    }
}

// A released lease may have ended its transaction itself. Restore all reader invariants;
// reopening replaces a connection whose transaction/pragma state cannot be repaired.
fn reset_reader(conn: &Connection) -> rusqlite::Result<()> {
    if !conn.is_autocommit() {
        conn.execute_batch("ROLLBACK")?;
    }
    conn.pragma_update(None, "query_only", true)
}

fn open_reader(path: &std::path::Path) -> anyhow::Result<Connection> {
    let reader = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    reader.set_prepared_statement_cache_capacity(256);
    reader.execute_batch(
        "PRAGMA query_only = ON; PRAGMA foreign_keys = ON;
        PRAGMA busy_timeout = 5000; PRAGMA temp_store = MEMORY; PRAGMA mmap_size = 0;",
    )?;
    reader.pragma_update(None, "cache_size", -CACHE_KIB)?;
    Ok(reader)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_snapshot_is_read_only_and_a_writer_is_its_own_lease() {
        let db = Db::new(Connection::open_in_memory().unwrap(), 1).unwrap();
        let reader = db.read(Class::RestRead);
        assert!(reader.is_reader());
        assert!(reader.execute_batch("CREATE TABLE forbidden(n)").is_err());
        drop(reader);
        let writer = db.write(Class::RestRead);
        assert!(!writer.is_reader());
        assert!(writer.is_autocommit());
        writer.execute_batch("CREATE TABLE allowed(n)").unwrap();
    }

    /// Only the writer has the large page cache: not the readers, nor a connection outside the pool
    /// (backup, rebuild, a command).
    #[test]
    fn only_the_writer_has_the_large_page_cache() {
        let path = std::env::temp_dir().join(format!("chorus-page-cache-{}.db", std::process::id()));
        let cache = |c: &Connection| c.pragma_query_value(None, "cache_size", |r| r.get::<_, i64>(0)).unwrap();
        let db = Db::new(crate::db::open(&path).unwrap(), 2).unwrap();
        let (a, b) = (db.read(Class::Other), db.read(Class::Other));
        assert_eq!((cache(&a), cache(&b)), (-CACHE_KIB, -CACHE_KIB));
        assert_eq!(cache(&db.snapshot(Class::Other).unwrap()), -CACHE_KIB);
        assert_eq!(cache(&db.write(Class::Other)), -WRITER_CACHE_KIB);
        assert_eq!(cache(&crate::db::open(&path).unwrap()), -2000, "SQLite's own default");
        drop((a, b));
        drop(db);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn missing_slot_is_replaced_and_dirty_idle_transaction_is_repaired() {
        let path = std::env::temp_dir().join(format!("chorus-reader-recovery-{}.db", std::process::id()));
        let conn = crate::db::open(&path).unwrap();
        let db = Db::new(conn, 1).unwrap();
        let pool = db.readers.as_ref().unwrap();
        *pool.idle.lock().unwrap() = vec![None];
        drop(db.read(Class::Other));
        {
            let idle = pool.idle.lock().unwrap();
            let conn = idle[0].as_ref().unwrap();
            conn.execute_batch("BEGIN DEFERRED").unwrap();
        }
        drop(db.read(Class::Other));
        assert_eq!(pool.idle.lock().unwrap().len(), 1);
        drop(db);
        std::fs::remove_file(path).unwrap();
    }
}
