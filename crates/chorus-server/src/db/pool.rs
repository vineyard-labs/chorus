//! One ordered writer and a small pool of read-only WAL snapshots (D-164).

use std::ops::{Deref, DerefMut};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Instant;

use rusqlite::{Connection, OpenFlags};

use crate::metrics::{self, Class};

/// Each connection gets a 2 MiB page cache. Reader mmap is disabled, so a pool of N readers
/// budgets N * 2 MiB for page caches (not result buffers, prepared statements or temp tables).
const CACHE_KIB: i64 = 2048;

/// All shared-state SQLite access. Catch-up, registration and fan-out use the writer together:
/// a separate read snapshot for catch-up would break that ordering invariant (G3 owns that).
pub struct Db {
    writer: Mutex<Connection>,
    readers: Option<Readers>,
}

struct Readers {
    idle: Mutex<Vec<Connection>>,
    available: Condvar,
}

impl Db {
    pub fn new(conn: Connection, count: usize) -> anyhow::Result<Self> {
        anyhow::ensure!((1..=16).contains(&count), "server.db_readers must be between 1 and 16");
        anyhow::ensure!(conn.is_autocommit(), "Db needs a connection outside a transaction");
        conn.pragma_update(None, "cache_size", -CACHE_KIB)?;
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
                let reader = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
                reader.set_prepared_statement_cache_capacity(256);
                reader.execute_batch(
                    "PRAGMA query_only = ON;
                     PRAGMA foreign_keys = ON;
                     PRAGMA busy_timeout = 5000;
                     PRAGMA temp_store = MEMORY;
                     PRAGMA mmap_size = 0;",
                )?;
                reader.pragma_update(None, "cache_size", -CACHE_KIB)?;
                idle.push(reader);
            }
            Some(Readers { idle: Mutex::new(idle), available: Condvar::new() })
        };
        Ok(Self { writer: Mutex::new(conn), readers })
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
        let Some(pool) = &self.readers else { return self.write(class) };
        let asked = Instant::now();
        let mut idle = pool.idle.lock().unwrap_or_else(|e| e.into_inner());
        let conn = loop {
            if let Some(conn) = idle.pop() {
                break conn;
            }
            idle = pool.available.wait(idle).unwrap_or_else(|e| e.into_inner());
        };
        drop(idle);
        let got = Instant::now();
        metrics::get().reader_wait[class as usize].observe_time(got - asked);
        conn.execute_batch("BEGIN DEFERRED").expect("idle reader must be outside a transaction");
        Guard { db: self, held: Some(Held::Reader(conn)), class, got }
    }

    /// Compatibility for existing test/setup code that takes `state.db.lock().unwrap()`.
    /// Production call sites name their intent with `read` / `write` instead.
    pub fn lock(&self) -> Result<Guard<'_>, std::convert::Infallible> {
        Ok(self.write(Class::Other))
    }
}

enum Held<'a> {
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
        matches!(self.held, Some(Held::Reader(_)))
    }

    /// Session expiry refreshes and API-token use bookkeeping are writes even on GET. Release
    /// the read snapshot BEFORE waiting for the writer, then the caller revalidates credentials.
    /// No locks are nested and no stale read result is used to authorize a write.
    pub(crate) fn promote(&mut self) {
        if self.is_reader() {
            self.release();
            *self = self.db.write(self.class);
        }
    }

    fn release(&mut self) {
        match self.held.take() {
            Some(Held::Writer(conn)) => {
                metrics::get().lock_hold[self.class as usize].since(self.got);
                drop(conn);
            }
            Some(Held::Reader(conn)) => {
                conn.execute_batch("ROLLBACK").expect("reader must retain its snapshot transaction");
                metrics::get().reader_hold[self.class as usize].since(self.got);
                let pool = self.db.readers.as_ref().expect("reader belongs to a pool");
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
            Held::Writer(conn) => conn,
            Held::Reader(conn) => conn,
        }
    }
}

impl DerefMut for Guard<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        match self.held.as_mut().expect("guard holds a connection") {
            Held::Writer(conn) => conn,
            Held::Reader(conn) => conn,
        }
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.release();
    }
}
