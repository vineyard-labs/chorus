//! Catch-up segments: pages filtered on a read snapshot, published only while the writer holds the
//! state they were filtered against, and a bounded handoff into live delivery.
//!
//! A catch-up is a series of segments rather than one draft. Each segment stages at most
//! [`PAGES_PER_SEGMENT`] pages (and [`SEGMENT_BYTES`]) from its own read snapshot, recording the
//! visibility witness read from that same snapshot; it is then published under a short writer hold
//! only if the witness and the account's scopes still say what the snapshot said, so nothing that
//! the account may no longer see is ever queued (SYNC.md §6.4). A changed witness costs that one
//! segment, not the whole catch-up: the client's published cursors are what a restart resumes from,
//! so a reconnect loses at most one segment.
//!
//! The last segment's handoff folds a bounded tail (ops accepted while the page was read), the
//! `caught` digests and any scope change into one writer hold. A digest that is not cached is
//! refolded **outside** the writer ([`prepare`]), so the work done under the writer at a handoff is
//! bounded in ops ([`HANDOFF_OPS`]) whatever the history's size.
use super::*;
#[cfg(test)]
use std::io::Read;
use std::io::{Seek, Write};
use std::sync::atomic::AtomicU64;

/// The resident part of one spooled prefix: past this the rest goes to an unlinked file, so a
/// socket's queue never holds more than this much of a segment.
pub(super) const MEMORY_PREFIX: usize = 64 * 1024;
/// Ops one page may hold, and the page's byte budget (`oplog::scope_page`).
const PAGE_BYTES: usize = 256 * 1024;
/// Pages one segment may stage before the catch-up lane is given back, and the byte cap on what it
/// holds: one prefix of at most this much (plus the one page that crossed the cap). `[server]
/// sync_catchup_pages` overrides the page count (a test sets it small to force many segments).
const SEGMENT_BYTES: usize = 2 * 1024 * 1024;
/// The most work one handoff may do under the writer, in ops: the tail folded into the segment and
/// the digest delta from the base [`prepare`] computed outside. A longer tail is another segment; a
/// longer delta asks for a fresh base.
const HANDOFF_OPS: usize = 2048;
/// Segments a catch-up may throw away in a row (a changed witness or scope list, or a handoff that
/// keeps asking for a fresh digest base) before the device is told to reconnect. Publishing a
/// segment is progress and resets the count. Published segments are kept, so the reconnect resumes
/// from the cursors it has.
pub(super) const MAX_DISCARDS: usize = 8;

/// Server-wide catch-up spool accounting, owned by one `Shared`: the permit semaphore and what the
/// spooled prefixes hold. Per state rather than a process global, so `/metrics` reports this server
/// and a test sees only its own.
pub(crate) struct SpoolStats {
    slots: std::sync::Arc<tokio::sync::Semaphore>,
    permits_in_use: std::sync::atomic::AtomicUsize,
    /// Catch-up pages currently spooled to unlinked files, and their bytes, server-wide.
    files: AtomicU64,
    bytes: AtomicU64,
}

impl SpoolStats {
    /// `slots` 0 turns the bound off (the semaphore starts with its largest count).
    pub(super) fn new(slots: usize) -> Self {
        let permits = if slots == 0 { tokio::sync::Semaphore::MAX_PERMITS } else { slots };
        Self {
            slots: std::sync::Arc::new(tokio::sync::Semaphore::new(permits)),
            permits_in_use: std::sync::atomic::AtomicUsize::new(0),
            files: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
        }
    }

    pub(super) fn slots(&self) -> std::sync::Arc<tokio::sync::Semaphore> {
        self.slots.clone()
    }

    pub(super) fn permits_in_use(&self) -> usize {
        self.permits_in_use.load(Relaxed)
    }

    /// (files, bytes) spooled right now.
    pub(super) fn get(&self) -> (u64, u64) {
        (self.files.load(Relaxed), self.bytes.load(Relaxed))
    }
}

/// One server-wide permit for a spooled catch-up segment: taken before a segment is staged, moved
/// into the [`Prefix`] when it spills, and released when that prefix is delivered or dropped (N3
/// S2/H-2). RAII, so every path - delivery, a witness discard, a socket that goes away - returns it.
pub(super) struct SpoolPermit {
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    stats: std::sync::Arc<SpoolStats>,
}

impl SpoolPermit {
    pub(super) fn new(permit: tokio::sync::OwnedSemaphorePermit, stats: std::sync::Arc<SpoolStats>) -> Self {
        stats.permits_in_use.fetch_add(1, Relaxed);
        Self { permit: Some(permit), stats }
    }
}

impl Drop for SpoolPermit {
    fn drop(&mut self) {
        self.permit.take();
        self.stats.permits_in_use.fetch_sub(1, Relaxed);
    }
}
static NEXT_FILE: AtomicU64 = AtomicU64::new(0);
// ─── spooled prefixes ────────────────────────────────────────────────────────

/// Already serialized pages. Large prefixes spill into an unlinked file rather than retaining the
/// entire replica as typed ops. The socket drains this single FIFO item before live frames.
pub(super) struct Prefix {
    memory: Vec<String>,
    file: Option<std::fs::File>,
    bytes: usize,
    /// The part of `bytes` written to the spool file (what the global gauge counts).
    spooled: u64,
    records: usize,
    pub(super) ops: usize,
    /// The server-wide spool permit this prefix holds while it has a file (taken from the catch-up
    /// when it spills; dropped with the prefix, after delivery or a drop).
    spool_permit: Option<SpoolPermit>,
    /// The state whose spool gauges this prefix is counted in, once it has a file. Kept apart from
    /// `file` so delivery (`file.take()`) cannot make `Drop` skip the decrement (N3 S3/Ha3).
    spool_stats: Option<std::sync::Arc<SpoolStats>>,
}

impl Prefix {
    fn new() -> Self {
        Self {
            memory: Vec::new(),
            file: None,
            bytes: 0,
            spooled: 0,
            records: 0,
            ops: 0,
            spool_permit: None,
            spool_stats: None,
        }
    }

    fn push(
        &mut self,
        dir: &std::path::Path,
        frame: Frame,
        spool: &mut Option<SpoolPermit>,
        stats: &std::sync::Arc<SpoolStats>,
    ) -> anyhow::Result<()> {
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
            self.spool_permit = spool.take();
            self.spool_stats = Some(stats.clone());
            stats.files.fetch_add(1, Relaxed);
            for old in self.memory.drain(..) {
                write_record(self.file.as_mut().unwrap(), &old)?;
                self.spooled += old.len() as u64;
                // The records migrated from memory are spooled now too, and were never charged to
                // the byte gauge while resident (S3/Ha3).
                stats.bytes.fetch_add(old.len() as u64, Relaxed);
            }
        }
        if let Some(file) = &mut self.file {
            write_record(file, &text)?;
            self.spooled += text.len() as u64;
            if let Some(stats) = &self.spool_stats {
                stats.bytes.fetch_add(text.len() as u64, Relaxed);
            }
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

    /// Whether this prefix holds anything to send.
    fn is_empty(&self) -> bool {
        self.records == 0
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
        // The spool stays counted until its handle closes: a slow socket can hold this delivery - and
        // the file's disk bytes - for minutes, and the gauges must show that (review round 2, Sol-9).
        // `self` lives until this future ends, delivered, failed or cancelled, and its drop releases
        // the gauges; the reader is a second handle on the same file.
        if let Some(file) = &self.file {
            let mut file = tokio::fs::File::from_std(file.try_clone().map_err(|_| ())?);
            for _ in 0..self.records {
                let length = file.read_u64_le().await.map_err(|_| ())?;
                let mut bytes = vec![0; usize::try_from(length).map_err(|_| ())?];
                file.read_exact(&mut bytes).await.map_err(|_| ())?;
                let text = String::from_utf8(bytes).map_err(|_| ())?;
                sink.send(Message::Text(text.into())).await.map_err(|_| ())?;
            }
        } else {
            for text in std::mem::take(&mut self.memory) {
                sink.send(Message::Text(text.into())).await.map_err(|_| ())?;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn frames(mut self) -> Vec<Frame> {
        self.rewind().unwrap();
        let texts = if let Some(mut file) = self.file.take() {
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
            std::mem::take(&mut self.memory)
        };
        texts.into_iter().map(|text| serde_json::from_str(&text).unwrap()).collect()
    }
}

impl Drop for Prefix {
    fn drop(&mut self) {
        // Counted from the moment the file was created, and released exactly once here - however
        // the prefix ended: delivered (`deliver`/`frames` take the file), dropped undelivered, or
        // the socket went away. The flag is `spool_stats`, not `file`, precisely because delivery
        // clears `file` first (S3/Ha3).
        if let Some(stats) = &self.spool_stats {
            stats.files.fetch_sub(1, Relaxed);
            let _ = stats.bytes.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(self.spooled)));
        }
    }
}

fn write_record(file: &mut std::fs::File, text: &str) -> std::io::Result<()> {
    file.write_all(&(text.len() as u64).to_le_bytes())?;
    file.write_all(text.as_bytes())
}

fn visible(
    conn: &Connection,
    reader: crate::access::read::Reader<'_>,
    window: Option<i64>,
    ops: Vec<Op>,
) -> anyhow::Result<Vec<Op>> {
    ops.into_iter()
        .filter(|o| !chorus_core::sync::outside_window(o, window))
        .filter_map(|o| match crate::access::read::receives(conn, reader, &o) {
            Ok(true) => Some(Ok(o)),
            Ok(false) => None,
            Err(error) => Some(Err(error)),
        })
        .collect()
}

/// One catch-up, kept across the segments that build it and the work-lane acquisitions between
/// them. It owns at most one segment's pages at a time (spilled past [`MEMORY_PREFIX`]) and the
/// cursors the device has actually been sent.
pub(super) struct Catchup {
    pub(super) account: String,
    /// Whether this device is below its account's version gate (ENCRYPTION §9.1), decided at its
    /// hello or pull: it then gets no op holding an envelope and its digests leave them out. The
    /// account can be sealed while the catch-up runs, so [`publish`] asks again with `caps`, under
    /// the writer, before anything staged with the old answer goes out.
    pub(super) gated: bool,
    /// What the device's hello stated.
    pub(super) caps: Vec<String>,
    /// Last notice at welcome. Pulls are already registered for live changes.
    pub(super) notice_cursor: Option<i64>,
    /// The losses only the welcome told of, handed to the `Peer` on register.
    pub(super) unlogged: crate::access::notices::Unlogged,
    pub(super) window: Option<i64>,
    /// The one scope a pull asked for; `None` for a hello (every scope the account holds).
    pub(super) only: Option<String>,
    /// The server epoch `Welcome` announced: a change means these pages belong to another epoch.
    epoch: String,
    /// The client's cursors (where a reconnect would resume from), and the one scope's `after`.
    origin: BTreeMap<String, i64>,
    /// Where the next page of each scope starts, and what the device has been sent.
    next: BTreeMap<String, i64>,
    published: BTreeMap<String, i64>,
    /// The scopes `Welcome` carried and the latest list a snapshot saw.
    welcome: Vec<String>,
    access: Vec<String>,
    /// The visibility witness read from the current segment's snapshot.
    witness: Option<String>,
    /// The pages staged for the segment being published.
    segment: Prefix,
    /// The server-wide spool permit this catch-up holds for its next segment (moved into the
    /// `Prefix` when the segment spills; taken from the socket on the next `advance`).
    pub(super) spool: Option<SpoolPermit>,
    /// Whether the staged segment reached the end of the log (it then goes to the handoff).
    drained: bool,
    /// Each scope's digest as of a sequence, with the witness it was computed under: refolded
    /// outside the writer by [`prepare`], extended under it by a bounded delta.
    bases: BTreeMap<String, (String, i64, chorus_core::sync::Digest)>,
    discards: usize,
}

impl Catchup {
    pub(super) fn new(
        account: &str,
        window: Option<i64>,
        only: Option<&str>,
        origin: BTreeMap<String, i64>,
        welcome: Vec<String>,
        epoch: &str,
    ) -> Self {
        let access = match only {
            Some(scope) => vec![scope.to_string()],
            None => welcome.clone(),
        };
        Self {
            account: account.into(),
            gated: false,
            caps: Vec::new(),
            notice_cursor: None,
            unlogged: Default::default(),
            window,
            only: only.map(str::to_string),
            epoch: epoch.into(),
            next: origin.clone(),
            published: origin.clone(),
            origin,
            welcome,
            access,
            witness: None,
            segment: Prefix::new(),
            spool: None,
            drained: false,
            bases: BTreeMap::new(),
            discards: 0,
        }
    }

    /// The version gate's reader for this catch-up.
    pub(super) fn reader(&self) -> crate::access::read::Reader<'_> {
        crate::access::read::Reader { account: &self.account, gated: self.gated }
    }

    /// The scopes the catch-up is responsible for right now.
    pub(super) fn scopes(&self) -> Vec<String> {
        self.access.clone()
    }

    /// Whether the client's cursor for scope is past a sequence the log no longer has (it was
    /// restored): the hello must ask for reconciliation instead of paging.
    pub(super) fn origin_gt(&self, scope: &str, max: i64) -> bool {
        self.origin.get(scope).is_some_and(|cursor| *cursor > max)
    }

    /// Discard what was staged (never what was published) and take on a new scope list.
    fn reshape(&mut self, access: Vec<String>) {
        self.next = self.published.clone();
        self.next.retain(|scope, _| access.contains(scope));
        for scope in &access {
            self.next.entry(scope.clone()).or_insert(0);
        }
        self.access = access;
        self.segment = Prefix::new();
        self.drained = false;
        self.witness = None;
    }

    /// Count one discard, or one handoff that asked for a fresh digest base: both cost the
    /// catch-up a round. False once the catch-up has restarted too often and must give up.
    pub(super) fn note_discard(&mut self) -> bool {
        if self.discards >= MAX_DISCARDS {
            return false;
        }
        self.discards += 1;
        true
    }
}

/// What one segment did.
pub(super) enum Staged {
    /// Every scope has no op after its staged cursor in this snapshot: the handoff may publish.
    Drained,
    /// The page or byte budget ran out; another segment continues where this one stopped.
    More,
    /// The draft was discarded for a changed scope list; another segment starts again.
    Restarted,
    /// The account no longer holds the one scope this pull asked for.
    Gone,
    /// It kept restarting: the device is told to reconnect rather than hold the lane for ever.
    GiveUp,
}

/// Stage one segment on a fresh read snapshot, starting where the last published segment stopped.
/// `cancel` is checked between pages, so a client that has gone costs no more.
pub(super) fn stage(s: &AppState, c: &mut Catchup, pages: usize, cancel: impl Fn() -> bool) -> anyhow::Result<Staged> {
    let conn = s.db.snapshot(Class::Catchup)?;
    match &c.only {
        Some(only) if !crate::access::scope::can_access(&conn, &c.account, only)? => return Ok(Staged::Gone),
        Some(_) => {}
        None => {
            let access = crate::access::scope::scopes_of(&conn, &c.account)?;
            if access != c.access {
                // A scope gained or lost: pages staged against the old list may belong to a scope
                // the account no longer holds. Published cursors are kept; this segment is not.
                if !c.note_discard() {
                    return Ok(Staged::GiveUp);
                }
                c.reshape(access);
                return Ok(Staged::Restarted);
            }
        }
    }
    // The witness of this snapshot. No visibility input can move between this read and the
    // writer's check below without the witness moving with it (`digests::before_project`).
    c.witness = Some(crate::digests::visibility_version(&conn)?);
    let scopes: Vec<String> = match &c.only {
        Some(only) => vec![only.clone()],
        None => c.access.clone(),
    };
    let mut staged = 0usize;
    for scope in scopes {
        let mut cursor = *c.next.get(&scope).unwrap_or(&0);
        loop {
            let ops = oplog::scope_page(&conn, &scope, cursor, PAGE_OPS, PAGE_BYTES)?;
            let Some(last) = ops.last().and_then(|op| op.seq) else { break };
            let visible = visible(&conn, c.reader(), c.window, ops)?;
            if !visible.is_empty() {
                c.segment.push(
                    &s.cfg.server.data_dir,
                    Frame::Ops { scope: scope.clone(), ops: visible, to: last },
                    &mut c.spool,
                    &s.spools,
                )?;
            }
            cursor = last;
            c.next.insert(scope.clone(), last);
            staged += 1;
            anyhow::ensure!(!cancel(), "socket closed during catch-up");
            if staged >= pages || c.segment.bytes >= SEGMENT_BYTES {
                c.drained = false;
                return Ok(Staged::More);
            }
        }
    }
    c.drained = true;
    Ok(Staged::Drained)
}

/// What the writer-held step decided.
pub(super) enum Fate {
    /// The staged segment is queued and the device has not reached the end of the log yet.
    Published,
    /// The staged segment (if any) is queued, but more ops follow: another segment.
    More,
    /// The catch-up is complete: the tail, the digests and any scope change are queued.
    Done,
    /// A digest base must be computed outside the writer before the handoff can finish.
    NeedDigest,
    /// The staged segment was discarded (a changed witness or scope list).
    Restarted,
    /// The account no longer holds the pulled scope.
    Gone,
    /// It kept restarting, or the epoch moved: the device is told to reconnect.
    GiveUp,
    /// The account was sealed since the welcome and this device is below its gate (ENCRYPTION §9.1):
    /// nothing staged goes out, the socket is closed, and the next welcome says so.
    BelowGate,
}

/// Publish the staged segment, and finish the catch-up when it drained the log. Call it with the
/// writer held: from the scope and witness checks to the enqueue, no accepted op can interleave, so
/// what it publishes is exactly what the account may see under the state that writer holds.
pub(super) fn publish(s: &AppState, conn: &Connection, c: &mut Catchup, queue: &queue::Queue) -> anyhow::Result<Fate> {
    // The epoch: a restore during the catch-up makes every page part of another log.
    if s.epoch(conn) != c.epoch {
        return Ok(Fate::GiveUp);
    }
    // The version gate, under the same writer hold as the enqueue: these pages were filtered by the
    // answer of the hello (or the pull), and a root may have been applied since.
    if !c.gated && crate::accounts::gate_of(conn, &c.account, &c.caps)? == crate::accounts::Gate::Seal {
        return Ok(Fate::BelowGate);
    }
    match &c.only {
        Some(only) if !crate::access::scope::can_access(conn, &c.account, only)? => return Ok(Fate::Gone),
        Some(_) => {}
        None => {
            let access = crate::access::scope::scopes_of(conn, &c.account)?;
            if access != c.access {
                if !c.note_discard() {
                    return Ok(Fate::GiveUp);
                }
                c.reshape(access);
                return Ok(Fate::Restarted);
            }
        }
    }
    // Anything that could change what these pages show has bumped the witness since the snapshot
    // (`digests::before_project`). An unchanged witness proves the pages are what the account may
    // see now; a changed one costs this segment only.
    let witness = crate::digests::visibility_version(conn)?;
    if c.witness.as_deref() != Some(witness.as_str()) {
        if !c.note_discard() {
            return Ok(Fate::GiveUp);
        }
        c.next = c.published.clone();
        c.segment = Prefix::new();
        c.drained = false;
        return Ok(Fate::Restarted);
    }
    // The segment itself: validated, so it goes out now whatever the handoff decides.
    if !c.segment.is_empty() {
        let prefix = std::mem::replace(&mut c.segment, Prefix::new());
        enqueue(queue, prefix);
        c.published = c.next.clone();
        // Progress: the restarts that came before this published segment do not count against the
        // ones after it. Without this a large catch-up on a busy server (whose unrelated witness
        // bumps do not concern it) gave up after `MAX_DISCARDS` bumps in total and the reconnect
        // repeated the same fate (Ha5).
        c.discards = 0;
    }
    if !c.drained {
        return Ok(Fate::Published);
    }
    handoff(s, conn, c, queue)
}

/// The end of a catch-up: a bounded tail, the `caught` digests and any scope change, in the writer
/// hold the caller already has. Nothing in here grows with the history's size.
fn handoff(s: &AppState, conn: &Connection, c: &mut Catchup, queue: &queue::Queue) -> anyhow::Result<Fate> {
    let scopes: Vec<String> = match &c.only {
        Some(only) => vec![only.clone()],
        None => c.access.clone(),
    };
    // The tail: ops accepted after the staged cursors. More than the allowance is another segment
    // (the staged pages are already queued), so a long tail never becomes a writer-held drain.
    let mut allowance = HANDOFF_OPS;
    let mut tails: Vec<(String, Vec<Op>, i64)> = Vec::new();
    for scope in &scopes {
        let cursor = *c.next.get(scope).unwrap_or(&0);
        // A cursor past what the log has is a restore this device has not reconciled (its Hello
        // should have asked for reconciliation). Checked before the digest step: `last` starts at
        // the cursor, so the old check could never fire, and the far-past delta then asked for a
        // fresh base for ever, holding the one catch-up lane (Hb1).
        let end = oplog::max_seq(conn, scope)?;
        if c.origin_gt(scope, end) {
            return Ok(Fate::GiveUp);
        }
        let tail = oplog::scope_page(conn, scope, cursor, allowance + 1, PAGE_BYTES)?;
        if tail.len() > allowance {
            return Ok(Fate::More);
        }
        let last = tail.last().and_then(|op| op.seq).unwrap_or(cursor);
        if !oplog::scope_after(conn, scope, last, 1)?.is_empty() {
            return Ok(Fate::More);
        }
        allowance -= tail.len();
        tails.push((scope.clone(), tail, last));
    }
    // Each scope's digest at its new end: the base computed outside the writer, plus the bounded
    // delta since. A base that is missing, stale or too far back is refolded outside.
    let witness = crate::digests::visibility_version(conn)?;
    let mut ends = Vec::with_capacity(tails.len());
    for (scope, _, last) in &tails {
        let Some((base_witness, base_at, base)) = c.bases.get(scope) else { return Ok(Fate::NeedDigest) };
        if *base_witness != witness || *base_at > *last {
            return Ok(Fate::NeedDigest);
        }
        let mut digest = *base;
        if *last > *base_at {
            // The bound is this scope's own work, not global seq arithmetic: `op.seq` is shared by
            // every scope, so a busy server moved it far past a quiet scope's base and turned a
            // one-op delta into a cold refold (Hb1). The count is the same indexed query the delta
            // itself reads, capped at the allowance.
            if oplog::scope_after(conn, scope, *base_at, HANDOFF_OPS + 1)?.len() > HANDOFF_OPS {
                return Ok(Fate::NeedDigest);
            }
            let delta = crate::access::read::digest_between(conn, c.reader(), scope, c.window, *base_at, *last)?;
            for (total, part) in digest.xor.iter_mut().zip(delta.xor) {
                *total ^= part;
            }
            digest.count += delta.count;
        }
        ends.push((scope.clone(), *last, digest));
    }
    for (scope, tail, last) in tails {
        c.next.insert(scope.clone(), last);
        let visible = visible(conn, c.reader(), c.window, tail)?;
        if !visible.is_empty() {
            c.segment.push(
                &s.cfg.server.data_dir,
                Frame::Ops { scope: scope.clone(), ops: visible, to: last },
                &mut c.spool,
                &s.spools,
            )?;
        }
    }
    // I2a2a step 4: the account's own held evidence, covering the tail, before its scope's `caught`
    // (`held::evidence`), on a hello's catch-up and on a pull of that scope alike.
    let own = format!("account:{}", c.account);
    if ends.iter().any(|(scope, ..)| *scope == own) {
        let budget = crate::held::evidence::budget(MEMORY_PREFIX);
        for f in crate::held::evidence::frames(conn, &c.account, &c.epoch, &c.caps, budget)? {
            c.segment.push(&s.cfg.server.data_dir, f, &mut c.spool, &s.spools)?;
        }
    }
    // Changes since welcome can precede registration. Close the gap
    // under the writer, before either caught or a scope removal.
    if let Some(cursor) = c.notice_cursor {
        for n in crate::access::notices::since(conn, &c.account, cursor)? {
            c.unlogged.remove(&n.channel);
            c.segment.push(&s.cfg.server.data_dir, crate::access::notices::frame(n), &mut c.spool, &s.spools)?;
        }
        for f in crate::access::notices::ended(conn, &c.account, &mut c.unlogged, crate::now_ms())? {
            c.segment.push(&s.cfg.server.data_dir, f, &mut c.spool, &s.spools)?;
        }
    }
    for (scope, to, digest) in &ends {
        crate::digests::remember(conn, c.reader(), scope, c.window, *digest)?;
        c.segment.push(
            &s.cfg.server.data_dir,
            Frame::Caught { scope: scope.clone(), to: *to, digest: *digest },
            &mut c.spool,
            &s.spools,
        )?;
    }
    // A scope gained or lost since `Welcome`: the client pulls the one it gained and forgets the
    // one it lost (SYNC §6.5, `Frame::Scope`). Pages for a lost scope were never published.
    if c.only.is_none() && c.access != c.welcome {
        let add: Vec<String> = c.access.iter().filter(|scope| !c.welcome.contains(scope)).cloned().collect();
        let remove: Vec<String> = c.welcome.iter().filter(|scope| !c.access.contains(scope)).cloned().collect();
        if !add.is_empty() || !remove.is_empty() {
            c.segment.push(&s.cfg.server.data_dir, Frame::Scope { add, remove }, &mut c.spool, &s.spools)?;
        }
        c.welcome = c.access.clone();
    }
    c.segment.rewind()?;
    let prefix = std::mem::replace(&mut c.segment, Prefix::new());
    enqueue(queue, prefix);
    c.published = c.next.clone();
    // The catch-up finished: any restarts it survived are history, not a reason to fail the next.
    c.discards = 0;
    Ok(Fate::Done)
}

/// Compute each scope's digest at the log's end, outside the writer, so the handoff only adds a
/// bounded delta. A current cached row is read as it is (no refold); a cold one is refolded in
/// `oplog`-sized pages, which is bounded in memory and does not hold the writer.
pub(super) fn prepare(s: &AppState, c: &mut Catchup) -> anyhow::Result<()> {
    let conn = s.db.snapshot(Class::Catchup)?;
    let witness = crate::digests::visibility_version(&conn)?;
    let scopes: Vec<String> = match &c.only {
        Some(only) => vec![only.clone()],
        None => c.access.clone(),
    };
    for scope in scopes {
        let (seq, digest) = crate::digests::digest_at_for(&conn, c.reader(), &scope, c.window)?;
        c.bases.insert(scope, (witness.clone(), seq, digest));
    }
    Ok(())
}

pub(super) fn enqueue(queue: &queue::Queue, mut prefix: Prefix) {
    let ops = prefix.ops;
    if prefix.rewind().is_err() {
        // The spool file went away: nothing can be delivered from it.
        return;
    }
    if queue.paged(prefix) {
        crate::metrics::get().catchup_ops_sent.fetch_add(ops as u64, Relaxed);
    }
}

#[cfg(test)]
mod tests;
