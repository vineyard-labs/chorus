//! Unpublished snapshot pages, validated against the writer before joining live delivery.
use super::*;
#[cfg(test)]
use std::io::Read;
use std::io::{Seek, Write};
use std::sync::atomic::AtomicU64;

const MEMORY_PREFIX: usize = 64 * 1024;
/// Ops one handoff may fold in as a tail before asking for another segment.
const TAIL_OPS: usize = 4096;
const PAGE_BYTES: usize = 256 * 1024;
static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

/// Already serialized pages. Large prefixes spill into an unlinked file rather than retaining
/// the entire replica as typed ops. The socket drains this single FIFO item before live frames.
pub(super) struct Prefix {
    memory: Vec<String>,
    file: Option<std::fs::File>,
    bytes: usize,
    records: usize,
    pub(super) ops: usize,
}

impl Prefix {
    fn new() -> Self {
        Self { memory: Vec::new(), file: None, bytes: 0, records: 0, ops: 0 }
    }

    fn push(&mut self, dir: &std::path::Path, frame: Frame) -> anyhow::Result<()> {
        let ops = match &frame {
            Frame::Ops { ops, .. } => ops.len(),
            _ => 0,
        };
        let text = serde_json::to_string(&frame)?;
        if self.file.is_none() && self.bytes + text.len() > MEMORY_PREFIX {
            std::fs::create_dir_all(dir)?;
            let id = NEXT_FILE.fetch_add(1, Relaxed);
            let path = dir.join(format!("catchup-{}-{id}.tmp", std::process::id()));
            let file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&path)?;
            // std File shares delete access on Windows. Unlink now: crashes and cancellations
            // leave no spool pathname behind; the open handle remains usable until dropped.
            if let Err(error) = std::fs::remove_file(&path) {
                drop(file);
                let _ = std::fs::remove_file(&path);
                return Err(error.into());
            }
            self.file = Some(file);
            for old in self.memory.drain(..) {
                write_record(self.file.as_mut().unwrap(), &old)?;
            }
        }
        if let Some(file) = &mut self.file {
            write_record(file, &text)?;
        } else {
            self.memory.push(text.clone());
        }
        self.bytes += text.len();
        self.records += 1;
        self.ops += ops;
        Ok(())
    }

    fn rewind(&mut self) -> anyhow::Result<()> {
        if let Some(file) = &mut self.file {
            file.rewind()?;
        }
        Ok(())
    }

    /// What this prefix keeps in RAM: once it spills, only the file handle and this (empty) list.
    pub(super) fn resident_bytes(&self) -> usize {
        self.memory.iter().map(String::len).sum()
    }

    pub(super) async fn deliver<S>(mut self, sink: &mut S) -> Result<(), ()>
    where
        S: futures_util::Sink<Message> + Unpin,
    {
        use futures_util::SinkExt;
        use tokio::io::AsyncReadExt;
        if let Some(file) = self.file.take() {
            let mut file = tokio::fs::File::from_std(file);
            for _ in 0..self.records {
                let length = file.read_u64_le().await.map_err(|_| ())?;
                let mut bytes = vec![0; usize::try_from(length).map_err(|_| ())?];
                file.read_exact(&mut bytes).await.map_err(|_| ())?;
                let text = String::from_utf8(bytes).map_err(|_| ())?;
                sink.send(Message::Text(text.into())).await.map_err(|_| ())?;
            }
        } else {
            for text in self.memory {
                sink.send(Message::Text(text.into())).await.map_err(|_| ())?;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    fn frames(mut self) -> Vec<Frame> {
        self.rewind().unwrap();
        let texts = if let Some(mut file) = self.file {
            (0..self.records)
                .map(|_| {
                    let mut length = [0; 8];
                    file.read_exact(&mut length).unwrap();
                    let mut bytes = vec![0; u64::from_le_bytes(length) as usize];
                    file.read_exact(&mut bytes).unwrap();
                    String::from_utf8(bytes).unwrap()
                })
                .collect()
        } else {
            self.memory
        };
        texts.into_iter().map(|text| serde_json::from_str(&text).unwrap()).collect()
    }
}

fn write_record(file: &mut std::fs::File, text: &str) -> std::io::Result<()> {
    file.write_all(&(text.len() as u64).to_le_bytes())?;
    file.write_all(text.as_bytes())
}

/// Pages one segment may stage before the catch-up lane is given back: each segment opens its own
/// snapshot and drops it, which bounds how long one WAL read transaction stays open, and lets the
/// lane serve other devices between segments (the semaphore is fair: a waiter is admitted before
/// this socket's next segment).
pub(super) const PAGES_PER_SEGMENT: usize = 64;
/// A catch-up may start again this many times (a changed scope list; the witness, for a pull from
/// zero, which must be exact) before the device is told to reconnect.
pub(super) const MAX_RESTARTS: usize = 4;
/// Handoffs that found more tail than their allowance before the writer-held final pass.
pub(super) const MAX_TAIL_ATTEMPTS: usize = 8;

fn visible(conn: &Connection, account: &str, window: Option<i64>, ops: Vec<Op>) -> anyhow::Result<Vec<Op>> {
    ops.into_iter()
        .filter(|o| !chorus_core::sync::outside_window(o, window))
        .filter_map(|o| match crate::visibility::op_visible_to(conn, account, &o) {
            Ok(true) => Some(Ok(o)),
            Ok(false) => None,
            Err(error) => Some(Err(error)),
        })
        .collect()
}
/// One catch-up, kept across the segments that build it and the work-lane acquisitions between
/// them. It owns the pages built so far (the prefix, spilled past 64 KiB).
pub(super) struct Catchup {
    pub(super) account: String,
    pub(super) window: Option<i64>,
    /// The one scope a pull asked for; `None` for a hello (every scope the account holds).
    pub(super) only: Option<String>,
    /// Where a restart begins again: the client's cursors, or the one scope's `after`.
    origin: BTreeMap<String, i64>,
    /// Where the next page of each scope starts.
    next: BTreeMap<String, i64>,
    /// The scope list this catch-up was staged against (`None` before its first segment).
    access: Option<Vec<String>>,
    /// The visibility witness when the first page was read: a pull from zero must be exact, and
    /// the handoff checks it. A hello does not need it (its digest check repairs a divergence).
    witness: Option<String>,
    /// Each scope's end and the digest frames, filled by the handoff (`Welcome`'s maxima).
    pub(super) ends: BTreeMap<String, i64>,
    prefix: Prefix,
    restarts: usize,
    tail_attempts: usize,
}

impl Catchup {
    pub(super) fn new(account: &str, window: Option<i64>, only: Option<&str>, origin: BTreeMap<String, i64>) -> Self {
        Self {
            account: account.into(),
            window,
            only: only.map(str::to_string),
            next: origin.clone(),
            origin,
            access: None,
            witness: None,
            ends: BTreeMap::new(),
            prefix: Prefix::new(),
            restarts: 0,
            tail_attempts: 0,
        }
    }

    pub(super) fn scopes(&self) -> Vec<String> {
        self.access.clone().unwrap_or_default()
    }

    pub(super) fn take_prefix(&mut self) -> Prefix {
        std::mem::replace(&mut self.prefix, Prefix::new())
    }

    /// Whether the client's cursor for scope is past a sequence the log no longer has (it was
    /// restored): the hello must ask for reconciliation instead of paging.
    pub(super) fn origin_gt(&self, scope: &str, max: i64) -> bool {
        self.origin.get(scope).is_some_and(|cursor| *cursor > max)
    }

    /// The client's cursor for the one scope of a pull.
    pub(super) fn after(&self) -> Option<i64> {
        let only = self.only.as_ref()?;
        self.origin.get(only).copied()
    }

    /// Whether `restart` would still be within the attempt bound.
    fn can_restart(&self) -> bool {
        self.restarts < MAX_RESTARTS
    }

    /// Restart from the client's cursors, keeping no page of the discarded attempt.
    fn restart(&mut self) {
        self.restarts += 1;
        self.prefix = Prefix::new();
        self.next = self.origin.clone();
        self.access = None;
        self.witness = None;
        self.ends.clear();
    }
}

/// What one segment did.
pub(super) enum Staged {
    /// Every scope has no op after its staged cursor in this snapshot: the handoff may publish.
    Drained,
    /// The page budget ran out; another segment continues where this one stopped.
    More,
    /// The draft was discarded; another segment starts again from the client's cursors.
    Restarted,
    /// The account no longer holds the one scope this pull asked for.
    Gone,
    /// It kept restarting: the device is told to reconnect rather than hold the lane for ever.
    GiveUp,
}

/// Stage at most [`PAGES_PER_SEGMENT`] pages on a new read snapshot, starting where the previous
/// segment stopped. `cancel` is checked between pages, so a client that has gone costs no more.
pub(super) fn stage(s: &AppState, c: &mut Catchup, budget: usize, cancel: impl Fn() -> bool) -> anyhow::Result<Staged> {
    let conn = s.db.snapshot(Class::Catchup)?;
    let access = ingest::scopes_of(&conn, &c.account)?;
    match (&c.only, &c.access) {
        (None, None) => c.access = Some(access),
        // A hello reports the account's whole scope list, and a change invalidates every page
        // built against the old one (a new scope has no pages yet; a lost one must not be sent).
        (None, Some(staged)) if *staged != access => {
            if !c.can_restart() {
                return Ok(Staged::GiveUp);
            }
            c.restart();
            return Ok(Staged::Restarted);
        }
        // A pull depends only on its own scope, not on the rest of the list (SYNC §6.3).
        (Some(only), _) if !ingest::can_access(&conn, &c.account, only)? => return Ok(Staged::Gone),
        _ => {}
    }
    if c.witness.is_none() {
        c.witness = Some(crate::digests::visibility_version(&conn)?);
    }
    let scopes: Vec<String> = match &c.only {
        Some(only) => vec![only.clone()],
        None => c.access.clone().unwrap_or_default(),
    };
    let mut staged = 0usize;
    for scope in scopes {
        let mut cursor = *c.next.get(&scope).unwrap_or(&0);
        loop {
            let ops = oplog::scope_page(&conn, &scope, cursor, PAGE_OPS, PAGE_BYTES)?;
            let Some(last) = ops.last().and_then(|op| op.seq) else { break };
            let visible = visible(&conn, &c.account, c.window, ops)?;
            if !visible.is_empty() {
                c.prefix.push(&s.cfg.server.data_dir, Frame::Ops { scope: scope.clone(), ops: visible, to: last })?;
            }
            cursor = last;
            c.next.insert(scope.clone(), last);
            staged += 1;
            if staged >= budget {
                return Ok(Staged::More);
            }
            anyhow::ensure!(!cancel(), "socket closed during catch-up");
        }
    }
    Ok(Staged::Drained)
}

/// What the writer-held handoff decided.
pub(super) enum Fate {
    /// The staged pages are complete: their `Caught` frames are appended and the prefix rewound.
    Done,
    /// Ops arrived after the staged cursors: another segment pages them, and after
    /// [`MAX_TAIL_ATTEMPTS`] the writer-held final pass reads the rest here.
    More,
    /// Discarded (a changed scope list, or the witness for a pull that must be exact).
    Restarted,
    /// The account no longer holds the pulled scope.
    Gone,
    /// It kept restarting: the device is told to reconnect.
    GiveUp,
}

/// The handoff. Call it with the writer held: from the scope and witness checks to the digest
/// frames it appends, no accepted op can interleave, so what it approves is exactly the log as it
/// stood, and the digests are the truth at each `to` (a cache hit is the row for exactly that
/// sequence; a miss refolds, bounded in `visibility::filtered_digest`).
pub(super) fn finish(
    s: &AppState,
    conn: &Connection,
    c: &mut Catchup,
    exact: bool,
    cancel: impl Fn() -> bool,
) -> anyhow::Result<Fate> {
    let access = ingest::scopes_of(conn, &c.account)?;
    match (&c.only, &c.access) {
        (None, Some(staged)) if *staged != access => {
            if !c.can_restart() {
                return Ok(Fate::GiveUp);
            }
            c.restart();
            return Ok(Fate::Restarted);
        }
        (Some(only), _) if !ingest::can_access(conn, &c.account, only)? => return Ok(Fate::Gone),
        _ => {}
    }
    let scopes: Vec<String> = match &c.only {
        Some(only) => vec![only.clone()],
        None => access,
    };
    // A pull from zero is the repair path: the client sweeps whatever the re-pull did not deliver
    // and does not compare digests again (`chorus_core::sync`, `Frame::Caught`), so its pages must
    // be the visible set exactly. A hello, and a pull from a cursor, publish what they staged and
    // the digest below; if anything became hidden or visible meanwhile, that digest makes the
    // client re-pull the scope, which is the same repair that ends a normal catch-up.
    if exact {
        let witness = crate::digests::visibility_version(conn)?;
        if c.witness.as_deref() != Some(witness.as_str()) {
            if !c.can_restart() {
                return Ok(Fate::GiveUp);
            }
            c.restart();
            return Ok(Fate::Restarted);
        }
    }
    // The tail: ops accepted after the staged cursors. It is folded in here when it fits the
    // bounded allowance (one `TAIL_OPS` budget across the scopes, one `PAGE_BYTES` page each); a
    // longer one is paged by another segment, and after [`MAX_TAIL_ATTEMPTS`] the writer-held final
    // pass below reads whatever is left while the log is frozen.
    let mut allowance = TAIL_OPS;
    let mut tails: Vec<(String, Vec<Op>, i64)> = Vec::new();
    let mut behind = false;
    for scope in &scopes {
        let cursor = *c.next.get(scope).unwrap_or(&0);
        let tail = oplog::scope_page(conn, scope, cursor, allowance + 1, PAGE_BYTES)?;
        if tail.len() > allowance {
            behind = true;
            break;
        }
        let last = tail.last().and_then(|op| op.seq).unwrap_or(cursor);
        if !oplog::scope_after(conn, scope, last, 1)?.is_empty() {
            behind = true;
            break;
        }
        allowance -= tail.len();
        tails.push((scope.clone(), tail, last));
    }
    if behind {
        c.tail_attempts += 1;
        if c.tail_attempts <= MAX_TAIL_ATTEMPTS {
            return Ok(Fate::More);
        }
        // The tail keeps outrunning its allowance: read it here, under the writer, in the same
        // bounded pages. The log cannot grow while this guard is held, so this pass terminates.
        for scope in &scopes {
            let mut cursor = *c.next.get(scope).unwrap_or(&0);
            loop {
                let ops = oplog::scope_page(conn, scope, cursor, PAGE_OPS, PAGE_BYTES)?;
                let Some(last) = ops.last().and_then(|op| op.seq) else { break };
                let visible = visible(conn, &c.account, c.window, ops)?;
                if !visible.is_empty() {
                    c.prefix
                        .push(&s.cfg.server.data_dir, Frame::Ops { scope: scope.clone(), ops: visible, to: last })?;
                }
                cursor = last;
                c.next.insert(scope.clone(), last);
                anyhow::ensure!(!cancel(), "socket closed during catch-up");
            }
        }
    } else {
        for (scope, tail, last) in tails {
            c.next.insert(scope.clone(), last);
            let visible = visible(conn, &c.account, c.window, tail)?;
            if !visible.is_empty() {
                c.prefix.push(&s.cfg.server.data_dir, Frame::Ops { scope: scope.clone(), ops: visible, to: last })?;
            }
        }
    }
    for scope in scopes {
        let to = oplog::max_seq(conn, &scope)?;
        let digest = crate::digests::digest_in(conn, &c.account, &scope, c.window)?;
        c.ends.insert(scope.clone(), to);
        c.prefix.push(&s.cfg.server.data_dir, Frame::Caught { scope, to, digest })?;
    }
    c.prefix.rewind()?;
    Ok(Fate::Done)
}

pub(super) fn enqueue(queue: &queue::Queue, prefix: Prefix) {
    let ops = prefix.ops;
    if queue.paged(prefix) {
        crate::metrics::get().catchup_ops_sent.fetch_add(ops as u64, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chorus_core::sync::{ClientEngine, MemStore};
    use chorus_core::{hlc::Hlc, id::new_id, time::TimeSource};

    fn id(n: u8) -> String {
        new_id(1, [n; 10])
    }
    fn scope(n: u8) -> String {
        format!("space:{}", id(n))
    }

    fn apply(conn: &Connection, space: u8, kind: &str, entity: String, payload: serde_json::Value) -> Op {
        let next: i64 = conn.query_row("SELECT coalesce(max(seq),0)+1 FROM op", [], |r| r.get(0)).unwrap();
        let mut op = Op {
            id: new_id(next as u64 + 1000, [240; 10]),
            kind: kind.into(),
            v: 1,
            scope: scope(space),
            entity_id: Some(entity),
            hlc: Hlc::new(next as u64 * 10, 0, 1),
            device_at: next * 10,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload,
            seq: None,
            account_id: Some(id(1)),
            device_id: Some(id(200)),
            occurred_at: Some(next * 10),
            received_at: Some(next * 10),
        };
        chorus_core::op::validate(&op).unwrap();
        conn.execute_batch("SAVEPOINT paged_test").unwrap();
        op.seq = Some(oplog::insert(conn, &op, false, false).unwrap());
        crate::project::after_insert(conn, &op).unwrap();
        conn.execute_batch("RELEASE paged_test").unwrap();
        op
    }

    struct Fixture {
        s: AppState,
        dir: std::path::PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let root =
                std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
            let dir = root.join(format!("paged-{}-{}", std::process::id(), NEXT_FILE.fetch_add(1, Relaxed)));
            std::fs::create_dir_all(&dir).unwrap();
            let mut cfg = Config::default();
            cfg.server.data_dir = dir.clone();
            cfg.server.db_readers = 1;
            let mut conn = db::open(&cfg.db_path()).unwrap();
            db::migrate(&mut conn).unwrap();
            for account in [id(1), id(2)] {
                conn.execute("INSERT INTO account(id,kind,created_at) VALUES (?1,'system',0)", [account]).unwrap();
            }
            for space in [10, 11] {
                apply(&conn, space, "space.create", id(space), json!({"name":"room","kind":"shared"}));
                apply(&conn, space, "channel.create", id(space + 10), json!({"space_id":id(space),"kind":"text"}));
            }
            apply(&conn, 10, "space.join", id(10), json!({"account_id":id(2)}));
            conn.execute_batch("BEGIN").unwrap();
            for i in 0..PAGE_OPS + 8 {
                apply(
                    &conn,
                    10,
                    "message.send",
                    new_id(i as u64 + 100_000, [9; 10]),
                    json!({"channel_id":id(20),"text":"x".repeat(120)}),
                );
            }
            conn.execute_batch("COMMIT").unwrap();
            Self { s: Shared::new(conn, cfg).unwrap(), dir }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.s.shutdown();
            // Connections are dropped with the fixture; tests remove the DB separately below.
        }
    }

    /// One queued item, released as the socket writer would: whether it was a paged prefix, and
    /// its frames in order.
    fn take(queue: &super::queue::Queue, rx: &mut mpsc::UnboundedReceiver<super::queue::Queued>) -> (bool, Vec<Frame>) {
        let counters = queue.counters();
        let (item, written) = rx.try_recv().expect("an item is queued").take(&counters);
        written();
        match item {
            Outgoing::Paged(prefix) => (true, prefix.frames()),
            Outgoing::Sync(frame) => (false, vec![*frame]),
            _ => (false, Vec::new()),
        }
    }

    /// Everything else queued, in order.
    fn drain(queue: &super::queue::Queue, rx: &mut mpsc::UnboundedReceiver<super::queue::Queued>) -> Vec<Frame> {
        let mut frames = Vec::new();
        while !rx.is_empty() {
            frames.extend(take(queue, rx).1);
        }
        frames
    }

    /// Stage until a snapshot is drained, as the segments do, running `page` between segments.
    fn staged(
        s: &AppState,
        account: &str,
        cursors: &BTreeMap<String, i64>,
        window: Option<i64>,
        only: Option<&str>,
        mut page: impl FnMut() -> anyhow::Result<()>,
    ) -> anyhow::Result<Catchup> {
        let mut c = Catchup::new(account, window, only, cursors.clone());
        let mut restarts = 0;
        loop {
            match stage(s, &mut c, 1, || false)? {
                Staged::Drained => return Ok(c),
                Staged::More => page()?,
                // A scope-list change is what the hello restarts for; the test re-stages it.
                Staged::Restarted => {
                    restarts += 1;
                    assert!(restarts <= MAX_RESTARTS, "the test's catch-up kept restarting");
                    page()?;
                }
                // The pulled scope is gone, or the attempt bound was reached: the handoff
                // reports it (nothing to send), as the socket's dvance does.
                Staged::Gone | Staged::GiveUp => return Ok(c),
            }
        }
    }

    /// The writer-held handoff, retried the way the socket does: `More` stages another segment,
    /// `Restarted` discards. `None` therefore means "start again", not "nothing to send".
    fn publish(s: &AppState, c: &mut Catchup, exact: bool) -> anyhow::Result<Option<Prefix>> {
        loop {
            let conn = s.db.write(Class::Catchup);
            match finish(s, &conn, c, exact, || false)? {
                Fate::Done => return Ok(Some(c.take_prefix())),
                Fate::More => {
                    drop(conn);
                    match stage(s, c, PAGES_PER_SEGMENT, || false)? {
                        // The writer released, another segment could not be staged cleanly: the
                        // caller starts the catch-up again, as the socket does.
                        Staged::Restarted | Staged::Gone | Staged::GiveUp => return Ok(None),
                        _ => {}
                    }
                }
                Fate::Restarted | Fate::Gone | Fate::GiveUp => return Ok(None),
            }
        }
    }

    /// Apply the frames to a real client engine, in order. At each `Caught` it checks that the
    /// digest the server sent is the truth at the sequence it names (a stale one would let a
    /// client end incomplete while matching), and that a client which did not ask to re-pull holds
    /// exactly the server's visible ops up to that point. Returns the scopes it asked to re-pull.
    fn check(s: &AppState, scopes: Vec<String>, frames: Vec<Frame>, window: Option<i64>) -> BTreeSet<String> {
        let mut store = MemStore::default();
        let mut engine = ClientEngine::new(&id(200));
        engine.window = window;
        engine.on_frame(
            &mut store,
            Frame::Welcome {
                server_time: 0,
                epoch: "test".into(),
                account_id: id(2),
                offset_ms: 0,
                scopes: scopes.clone(),
                max_seq: BTreeMap::new(),
                reconcile: false,
                core_min: "0.1.0".into(),
            },
        );
        let mut cursors = BTreeMap::new();
        let mut repaired = BTreeSet::new();
        for frame in frames {
            if let Frame::Ops { scope, ops, to } = &frame {
                let previous = cursors.entry(scope.clone()).or_insert(0);
                assert!(*to >= *previous, "scope frames must remain ordered");
                *previous = *to;
                assert!(ops.windows(2).all(|pair| pair[0].seq < pair[1].seq));
            }
            let caught = match &frame {
                Frame::Caught { scope, to, digest } => Some((scope.clone(), *to, *digest)),
                _ => None,
            };
            let Some((scope, to, digest)) = caught else {
                for out in engine.on_frame(&mut store, frame) {
                    if let Frame::Pull { scope, .. } = out {
                        repaired.insert(scope);
                    }
                }
                continue;
            };
            // What the client holds for the scope right now, and what the server says it may see
            // up to `to`; the client compares the two digests itself.
            let conn = s.db.read(Class::Other);
            let at = visible(&conn, &id(2), window, oplog::scope_after(&conn, &scope, 0, 20_000).unwrap()).unwrap();
            let at: Vec<Op> = at.into_iter().filter(|op| op.seq.unwrap_or(0) <= to).collect();
            let mut reference = chorus_core::sync::Digest::default();
            let mut ids = BTreeSet::new();
            for op in &at {
                reference.add(&op.id);
                ids.insert(op.id.clone());
            }
            let held: BTreeSet<String> =
                store.ops.values().filter(|op| op.scope == scope).map(|op| op.id.clone()).collect();
            drop(conn);
            assert_eq!(digest, reference, "{scope}: the handoff digest must be the visible set at its `to`");
            let asked = engine.on_frame(&mut store, frame).into_iter().any(|out| {
                if let Frame::Pull { scope: asked, .. } = &out {
                    repaired.insert(asked.clone());
                    *asked == scope
                } else {
                    false
                }
            });
            if !asked {
                assert_eq!(held, ids, "{scope}: no repair was asked for, so the client must be exact");
                for op in at {
                    assert_eq!(serde_json::to_value(&store.ops[&op.id]).unwrap(), serde_json::to_value(op).unwrap());
                }
            }
        }
        repaired
    }

    /// The op each case accepts *between two pages*, after the first page's snapshot was taken.
    fn between_pages_change(s: &AppState, case: &str) -> anyhow::Result<()> {
        // A separate WAL reader stays available with db_readers=1, and the writer can commit.
        drop(s.db.read(Class::RestRead));
        let conn = s.db.write(Class::Ingest);
        match case {
            "deny" | "allow" => {
                apply(
                    &conn,
                    10,
                    "channel.set_permission",
                    id(20),
                    json!({"target_type":"account","target_id":id(2),
                    "allow":if case=="allow" {json!(["view"])} else {json!([])},
                    "deny":if case=="deny" {json!(["view"])} else {json!([])}}),
                );
            }
            "leave" => {
                apply(&conn, 10, "space.leave", id(10), json!({"account_id":id(2)}));
            }
            "join" => {
                apply(&conn, 11, "space.join", id(11), json!({"account_id":id(2)}));
            }
            "history" => {
                apply(
                    &conn,
                    10,
                    "space.set_permission",
                    id(10),
                    json!({"target_type":"role","target_id":"everyone","deny":["history"],"allow":[]}),
                );
            }
            "rejoin" => {
                apply(&conn, 10, "space.leave", id(10), json!({"account_id":id(2)}));
                apply(&conn, 10, "space.join", id(10), json!({"account_id":id(2)}));
            }
            "public" => {
                apply(&conn, 10, "message.send", id(90), json!({"channel_id":id(20),"text":"late"}));
            }
            // A send with attachments is witness-changing (the `attachment.create` it links can
            // live in another space, and an earlier reference to its id can become visible).
            // `message.edit` with a `visibility` payload is not: the core ignores that field on a
            // revision (it is create-only), which is what this case used to rely on by mistake.
            "private" => {
                apply(
                    &conn,
                    10,
                    "message.send",
                    new_id((PAGE_OPS + 7) as u64 + 100_000, [9; 10]),
                    json!({"channel_id": id(20), "text": "with a file", "attachments": [id(61)]}),
                );
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    #[test]
    fn visibility_changes_between_pages_publish_with_a_handoff_digest_and_an_exact_pull_discards() {
        for case in ["deny", "allow", "leave", "join", "history", "rejoin", "public", "private"] {
            for window in [None, Some(500)] {
                let fixture = Fixture::new();
                let s = &fixture.s;
                {
                    let conn = s.db.write(Class::Other);
                    if case == "allow" {
                        apply(
                            &conn,
                            10,
                            "channel.set_permission",
                            id(20),
                            json!({"target_type":"account","target_id":id(2),"allow":[],"deny":["view"]}),
                        );
                    }
                    if case == "history" {
                        apply(&conn, 10, "space.leave", id(10), json!({"account_id":id(2)}));
                        apply(&conn, 10, "space.join", id(10), json!({"account_id":id(2)}));
                    }
                    if case == "rejoin" {
                        apply(
                            &conn,
                            10,
                            "space.set_permission",
                            id(10),
                            json!({"target_type":"role","target_id":"everyone","deny":["history"],"allow":[]}),
                        );
                    }
                    if case == "public" {
                        apply(
                            &conn,
                            10,
                            "reaction.add",
                            id(90),
                            json!({"target_type":"message","target_id":id(90),"emoji":"x"}),
                        );
                    }
                    crate::digests::digest_in(&conn, &id(2), &scope(10), window).unwrap();
                }
                // A hello publishes what it staged. If the change hid an op it delivered or
                // revealed one it did not, the digest computed at the handoff disagrees with the
                // client's set and it re-pulls that scope: the repair a catch-up ends with.
                let mut changed = false;
                let mut hello = staged(s, &id(2), &BTreeMap::new(), window, None, || {
                    if changed {
                        return Ok(());
                    }
                    changed = true;
                    between_pages_change(s, case)
                })
                .unwrap();
                assert!(changed);
                let scopes = hello.scopes();
                let prefix = publish(s, &mut hello, false).unwrap().expect("a hello publishes");
                check(s, scopes, prefix.frames(), window);
                // A pull from zero is the repair path, whose end the client does not re-check:
                // a witness change must discard the draft instead of publishing it. A change to
                // another scope's membership is not one: the pull depends on its own scope only.
                // (The leave above already took the scope from the account, so a pull for it has
                // nothing to send; every other case can still be pulled.)
                if case != "leave" {
                    let mut changed = false;
                    let mut pull =
                        staged(s, &id(2), &BTreeMap::from([(scope(10), 0)]), window, Some(&scope(10)), || {
                            if changed {
                                return Ok(());
                            }
                            changed = true;
                            between_pages_change(s, case)
                        })
                        .unwrap();
                    assert!(changed, "{case}: the change must land between the pull's pages");
                    assert!(
                        publish(s, &mut pull, true).unwrap().is_none(),
                        "{case}: an exact pull must discard a draft it cannot prove"
                    );
                    if case == "join" {
                        // The witness is global (an op elsewhere can reveal or hide an earlier
                        // one here), but the scope *list* is not part of a pull's validation: a
                        // pull that is not the repair path still publishes after another scope
                        // changes.
                        let mut patch =
                            staged(s, &id(2), &BTreeMap::from([(scope(10), 1)]), window, Some(&scope(10)), || Ok(()))
                                .unwrap();
                        assert!(
                            publish(s, &mut patch, false).unwrap().is_some(),
                            "another scope's membership does not invalidate a pull for this one"
                        );
                    }
                }
                assert!(
                    !std::fs::read_dir(&fixture.dir).unwrap().any(|entry| entry
                        .unwrap()
                        .path()
                        .extension()
                        .is_some_and(|extension| extension == "tmp"))
                );
                let dir = fixture.dir.clone();
                drop(fixture);
                std::fs::remove_dir_all(dir).unwrap();
            }
        }
    }

    #[test]
    fn ordinary_pushes_between_pages_and_at_registration_keep_the_prefix_before_live_ops() {
        let fixture = Fixture::new();
        let s = &fixture.s;
        let mut pushed = false;
        let mut draft = staged(s, &id(2), &BTreeMap::new(), None, None, || {
            if !pushed {
                pushed = true;
                apply(
                    &s.db.write(Class::Ingest),
                    10,
                    "message.send",
                    id(80),
                    json!({"channel_id":id(20),"text":"tail"}),
                );
            }
            Ok(())
        })
        .unwrap();
        let scopes = draft.scopes();
        let (queue, mut rx) = super::queue::Queue::new(0, 0);
        // The handoff, the enqueue and the registration share one writer guard, as sync.rs does.
        let conn = s.db.write(Class::Catchup);
        assert!(matches!(finish(s, &conn, &mut draft, false, || false).unwrap(), Fate::Done));
        let prefix = draft.take_prefix();
        let worker = s.clone();
        let (started_tx, started) = std::sync::mpsc::channel();
        let pushing = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            let conn = worker.db.write(Class::Ingest);
            let op = apply(&conn, 10, "message.send", id(81), json!({"channel_id":id(20),"text":"live"}));
            super::super::sync::fan_out(&worker, &conn, &[ingest::Accepted { op, derived: vec![] }], None).unwrap();
        });
        started.recv().unwrap();
        enqueue(&queue, prefix);
        super::super::sync::register(s, &conn, &queue, &id(2), &id(200), scopes.clone(), None);
        drop(conn);
        pushing.join().unwrap();
        let (paged, first) = take(&queue, &mut rx);
        assert!(paged, "the prefix must come before any live frame");
        let mut frames = first;
        frames.extend(drain(&queue, &mut rx));
        check(s, scopes, frames, None);
        let dir = fixture.dir.clone();
        drop(fixture);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cold_snapshot_changes_are_witnessed_and_rolled_back_changes_do_not_move_the_version() {
        let fixture = Fixture::new();
        let s = &fixture.s;
        assert_eq!(crate::digests::verify(&s.db.read(Class::Other)).unwrap(), 0);
        let mut changed = false;
        let mut draft = staged(s, &id(2), &BTreeMap::new(), None, None, || {
            if !changed {
                changed = true;
                apply(
                    &s.db.write(Class::Ingest),
                    10,
                    "channel.set_permission",
                    id(20),
                    json!({"target_type":"account","target_id":id(2),"allow":[],"deny":["view"]}),
                );
            }
            Ok(())
        })
        .unwrap();
        // The witness moved during staging: a pull from zero cannot prove its pages, so it is
        // discarded rather than published, and nothing is seeded from the snapshot.
        assert!(publish(s, &mut draft, true).unwrap().is_none());
        let conn = s.db.write(Class::Catchup);
        assert_eq!(crate::digests::verify(&conn).unwrap(), 0, "nothing was seeded from a stale draft");
        let version = crate::digests::visibility_version(&conn).unwrap();
        conn.execute_batch("SAVEPOINT trial").unwrap();
        apply(&conn, 10, "space.leave", id(10), json!({"account_id":id(2)}));
        assert_ne!(crate::digests::visibility_version(&conn).unwrap(), version);
        conn.execute_batch("ROLLBACK TO trial; RELEASE trial").unwrap();
        assert_eq!(crate::digests::visibility_version(&conn).unwrap(), version);
        apply(&conn, 10, "message.send", id(91), json!({"channel_id":id(20),"text":"plain append"}));
        assert_eq!(crate::digests::visibility_version(&conn).unwrap(), version);
        drop(conn);
        let dir = fixture.dir.clone();
        drop(fixture);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn snapshot_hellos_refresh_the_window_lru_at_the_writer_handoff() {
        let fixture = Fixture::new();
        let s = &fixture.s;
        {
            let conn = s.db.write(Class::Other);
            crate::digests::digest_in(&conn, &id(2), &scope(10), None).unwrap();
            for window in [100, 200, 300, 400] {
                crate::digests::digest_in(&conn, &id(2), &scope(10), Some(window)).unwrap();
            }
        }
        for window in [100, 500] {
            let used = |conn: &Connection| -> i64 {
                conn.query_row(
                    "SELECT coalesce(max(used_at),0) FROM scope_digest WHERE account_id=?1 AND scope=?2",
                    rusqlite::params![id(2), scope(10)],
                    |r| r.get(0),
                )
                .unwrap()
            };
            let before = used(&s.db.read(Class::Other));
            // Staging reads the window row without touching its recency; the handoff is what
            // records that this device asked for the cutoff.
            let mut draft = staged(s, &id(2), &BTreeMap::new(), Some(window), None, || Ok(())).unwrap();
            assert_eq!(used(&s.db.read(Class::Other)), before, "staging must not write");
            let prefix = publish(s, &mut draft, false).unwrap().unwrap();
            assert!(used(&s.db.read(Class::Other)) > before);
            let scopes = ingest::scopes_of(&s.db.read(Class::Other), &id(2)).unwrap();
            check(s, scopes, prefix.frames(), Some(window));
        }
        let conn = s.db.read(Class::Other);
        let windows: Vec<i64> = conn
            .prepare("SELECT window_at FROM scope_digest WHERE account_id=?1 AND scope=?2 ORDER BY window_at")
            .unwrap()
            .query_map(rusqlite::params![id(2), scope(10)], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(windows, [i64::MIN, 100, 300, 400, 500]);
        drop(conn);
        let dir = fixture.dir.clone();
        drop(fixture);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_pull_pause_suppresses_only_that_scope_and_only_that_device() {
        let fixture = Fixture::new();
        let s = &fixture.s;
        let conn = s.db.write(Class::Ingest);
        apply(&conn, 11, "space.join", id(11), json!({"account_id":id(2)}));
        let scopes = ingest::scopes_of(&conn, &id(2)).unwrap();
        let (paused, mut paused_rx) = super::queue::Queue::new(0, 0);
        let (live, mut live_rx) = super::queue::Queue::new(0, 0);
        super::super::sync::register(s, &conn, &paused, &id(2), &id(200), scopes.clone(), None);
        super::super::sync::register(s, &conn, &live, &id(2), &id(201), scopes, None);
        s.peers.lock().unwrap().get_mut(&id(200)).unwrap().paused.insert(scope(10));
        let accepted: Vec<_> = [10, 11]
            .into_iter()
            .map(|space| {
                let op = apply(
                    &conn,
                    space,
                    "message.send",
                    id(space + 70),
                    json!({"channel_id":id(space+10),"text":"live"}),
                );
                ingest::Accepted { op, derived: vec![] }
            })
            .collect();
        super::super::sync::fan_out(s, &conn, &accepted, None).unwrap();
        let received = |queue: &super::queue::Queue, rx: &mut mpsc::UnboundedReceiver<super::queue::Queued>| {
            let mut scopes = Vec::new();
            for frame in drain(queue, rx) {
                if let Frame::Ops { scope, .. } = frame {
                    scopes.push(scope);
                }
            }
            scopes
        };
        assert_eq!(received(&paused, &mut paused_rx), [scope(11)]);
        assert_eq!(received(&live, &mut live_rx), [scope(10), scope(11)]);
        drop(conn);
        let dir = fixture.dir.clone();
        drop(fixture);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
