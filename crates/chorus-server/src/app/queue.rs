//! A socket's outgoing queue: bounded in accounted bytes and in ops, and never waited on.
//!
//! Every sender (fan-out under the writer, the paged catch-up, a socket's own replies, typing and
//! live read receipts) only counts and enqueues; none of them can block on a slow device. When a
//! frame would take a queue past either bound the frame is refused, the queue is marked
//! overflowed, and `run_socket` closes that socket with `slow_consumer` (SYNC.md §6.3a). The device
//! reconnects and catches up through the paged path, which is ordered and bounded on its own, so
//! nothing is lost and its per-connection order stays the log's order.
//!
//! What is counted is what the queue keeps in memory: an op frame's ops' serialized sizes (computed
//! once per fan-out, not once per device), a small fixed allowance per frame, and — for a paged
//! catch-up prefix — only its resident part, because anything past 64 KiB is already spilled to an
//! unlinked file (`paged.rs`). One frame is always admitted into an empty queue, so a single op
//! larger than the bound still makes progress (the same rule as `oplog::scope_page`).
//!
//! The account's held evidence (`held::evidence`) goes in as one snapshot of chunks
//! ([`Queue::snapshot`]): it is what the device needs to show its own front, and it grows with the
//! account's held history, so a bound smaller than it must not refuse it (or the device would be
//! closed on every Welcome, for ever). Like a paged prefix it is counted on its own instead: at most
//! [`MAX_SNAPSHOTS`] wait at once, so a slow device holds a bounded number of them.
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed};

use super::*;

/// Header, framing and enum allowance for one queued item.
const FRAME_OVERHEAD: usize = 64;

/// The most held-evidence snapshots one socket may have waiting (one being written, one behind it): a
/// third means the device is not reading, and the socket is closed as for any other bound.
pub(crate) const MAX_SNAPSHOTS: usize = 2;

/// The most ops one fan-out frame may carry, however small they are (A4). The client's own batch
/// limit is [`chorus_core::sync::BATCH_OPS`] (500), and this is above it.
pub(crate) const MAX_FRAME_OPS: usize = 512;

/// One queued item and what it costs while it waits.
pub(super) struct Queued {
    pub(super) item: Outgoing,
    bytes: usize,
    ops: usize,
    /// A catch-up prefix: counted separately from its resident bytes, because a spilled prefix's
    /// memory part is 0 and its disk part is not in the queue's byte bound.
    paged: bool,
    /// The last chunk of a held-evidence snapshot: its release ends the snapshot ([`Queue::snapshot`]).
    snapshot_end: bool,
}

/// A handle on one socket's queue: the sender, and the counters both sides share. Clones are the
/// same queue exactly when they share the counters (`same_channel`).
#[derive(Clone)]
pub(crate) struct Queue {
    tx: mpsc::UnboundedSender<Queued>,
    counters: Arc<Counters>,
}

/// What the sender and the writer share. Deliberately *not* the sender: the channel closes when
/// every `Queue` is gone, and a writer that held one could never let it end.
pub(super) struct Counters {
    /// Accounted bytes and ops waiting (or being written) for this socket.
    bytes: AtomicUsize,
    ops: AtomicUsize,
    /// Catch-up prefixes waiting (or being written): a spilled one costs ~0 resident bytes, so it
    /// needs a count of its own to bound how many a slow device can hold.
    paged: AtomicUsize,
    /// Held-evidence snapshots waiting (or being written), outside the byte bound: [`Queue::snapshot`].
    snapshots: AtomicUsize,
    overflowed: AtomicBool,
    /// Wakes the socket so it can close itself; level-triggered, so a dropped waiter cannot lose
    /// the wake-up (a `Notify` permit can disappear that way).
    overflow: tokio::sync::watch::Sender<bool>,
    /// (bytes, ops) after every release, so a catch-up can wait for the queue to drain before
    /// staging its next segment without polling.
    progress: tokio::sync::watch::Sender<(usize, usize)>,
    max_bytes: usize,
    max_ops: usize,
}

impl Queue {
    pub(super) fn new(max_bytes: usize, max_ops: usize) -> (Queue, mpsc::UnboundedReceiver<Queued>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let queue = Queue {
            tx,
            counters: Arc::new(Counters {
                bytes: AtomicUsize::new(0),
                ops: AtomicUsize::new(0),
                paged: AtomicUsize::new(0),
                snapshots: AtomicUsize::new(0),
                overflowed: AtomicBool::new(false),
                overflow: tokio::sync::watch::Sender::new(false),
                progress: tokio::sync::watch::Sender::new((0, 0)),
                max_bytes,
                max_ops,
            }),
        };
        (queue, rx)
    }

    /// The same queue as `other` (the socket that sent a frame is identified by it).
    pub(super) fn same_channel(&self, other: &Queue) -> bool {
        Arc::ptr_eq(&self.counters, &other.counters)
    }

    pub(super) fn queued_bytes(&self) -> usize {
        self.counters.bytes.load(Relaxed)
    }

    pub(super) fn queued_ops(&self) -> usize {
        self.counters.ops.load(Relaxed)
    }

    /// Catch-up prefixes waiting or being written. A spilled one keeps ~0 resident bytes, so the
    /// catch-up stages its next segment only once this is 0 (S1/Ha1).
    pub(super) fn paged_outstanding(&self) -> usize {
        self.counters.paged.load(Relaxed)
    }

    pub(super) fn overflowed(&self) -> bool {
        self.counters.overflowed.load(Acquire)
    }

    /// Gone or over its bound: catch-up work for this socket should stop.
    pub(super) fn closed(&self) -> bool {
        self.overflowed() || self.tx.is_closed()
    }

    /// What the socket writer needs to charge back and to watch for overflow.
    pub(super) fn counters(&self) -> Arc<Counters> {
        self.counters.clone()
    }

    /// The byte bound this queue was made with (0 = none): a catch-up waits until its next segment
    /// fits before staging it (SYNC §6.3b).
    pub(super) fn max_bytes(&self) -> usize {
        self.counters.max_bytes
    }

    /// A receiver that changes whenever an item is released: the catch-up's drain wait
    /// (`SocketStep::Drain`) uses it instead of polling.
    pub(super) fn progress(&self) -> tokio::sync::watch::Receiver<(usize, usize)> {
        self.counters.progress.subscribe()
    }

    /// Resolves once the queue has overflowed (immediately if it already has).
    pub(super) async fn overflow(&self) {
        let mut seen = self.counters.overflow.subscribe();
        if *seen.borrow_and_update() {
            return;
        }
        let _ = seen.changed().await;
    }

    /// A frame with no ops: weighed by its own serialization. Small by construction (ack, caught,
    /// scope, welcome, pong, error, typing, read); an op frame goes through [`Queue::ops`].
    pub(super) fn frame(&self, f: Frame) -> bool {
        let bytes = serde_json::to_string(&f).map_or(FRAME_OVERHEAD, |s| s.len() + FRAME_OVERHEAD);
        self.admit(Outgoing::Sync(Box::new(f)), bytes, 0)
    }

    /// A frame carrying `ops` operations whose serialized sizes add up to `ops_bytes`.
    pub(super) fn ops(&self, f: Frame, ops: usize, ops_bytes: usize) -> bool {
        self.admit(Outgoing::Sync(Box::new(f)), ops_bytes + FRAME_OVERHEAD, ops)
    }

    /// A serialized catch-up prefix: one item, spooled to disk beyond 64 KiB. It is always
    /// accepted — its resident part is capped by `paged::MEMORY_PREFIX` and it is the catch-up the
    /// device needs, so a configured bound smaller than that must not refuse it.
    pub(super) fn paged(&self, prefix: paged::Prefix) -> bool {
        let bytes = prefix.resident_bytes();
        self.admit_outside(Outgoing::Paged(prefix), bytes + FRAME_OVERHEAD, 1)
    }

    /// The frame that explains why the socket is closing: admitted past the bound it just crossed.
    pub(super) fn closing(&self, f: Frame) {
        let bytes = serde_json::to_string(&f).map_or(FRAME_OVERHEAD, |s| s.len() + FRAME_OVERHEAD);
        self.admit_outside(Outgoing::Sync(Box::new(f)), bytes, 0);
    }

    /// The chunks of one held-evidence snapshot, in order, as one unit: admitted whatever their size
    /// (they are not charged to the byte bound, so the batch behind them still fits), unless
    /// [`MAX_SNAPSHOTS`] already wait, which refuses it and closes the socket like any other bound.
    pub(super) fn snapshot(&self, chunks: Vec<Frame>) -> bool {
        let c = &*self.counters;
        if chunks.is_empty() {
            return true;
        }
        if c.overflowed.load(Acquire) {
            return false;
        }
        if c.snapshots.fetch_add(1, Relaxed) >= MAX_SNAPSHOTS {
            c.snapshots.fetch_sub(1, Relaxed);
            self.mark_overflowed();
            return false;
        }
        let last = chunks.len() - 1;
        for (i, f) in chunks.into_iter().enumerate() {
            let item =
                Queued { item: Outgoing::Sync(Box::new(f)), bytes: 0, ops: 0, paged: false, snapshot_end: i == last };
            if self.tx.send(item).is_err() {
                // the writer is gone: nothing more of it will be released
                c.snapshots.fetch_sub(1, Relaxed);
                return false;
            }
        }
        true
    }

    /// A JSON value outside the op frames (typing, live read receipts).
    pub(super) fn value(&self, entity: impl FnOnce() -> Outgoing) -> bool {
        let item = entity();
        let bytes = match &item {
            Outgoing::Sync(f) => serde_json::to_string(&**f).map_or(FRAME_OVERHEAD, |s| s.len() + FRAME_OVERHEAD),
            Outgoing::Typing(v) | Outgoing::Read(v) => {
                serde_json::to_string(v).map_or(FRAME_OVERHEAD, |s| s.len() + FRAME_OVERHEAD)
            }
            Outgoing::Paged(_) => FRAME_OVERHEAD,
        };
        self.admit(item, bytes, 0)
    }

    fn admit(&self, item: Outgoing, bytes: usize, ops: usize) -> bool {
        let c = &*self.counters;
        if c.overflowed.load(Acquire) {
            return false;
        }
        let waiting = c.bytes.fetch_add(bytes, Relaxed) + bytes;
        let queued = c.ops.fetch_add(ops, Relaxed) + ops;
        let over = (c.max_bytes > 0 && waiting > c.max_bytes) || (c.max_ops > 0 && queued > c.max_ops);
        let alone = waiting == bytes && queued == ops;
        if over && !alone {
            c.bytes.fetch_sub(bytes, Relaxed);
            c.ops.fetch_sub(ops, Relaxed);
            self.mark_overflowed();
            return false;
        }
        if self.tx.send(Queued { item, bytes, ops, paged: false, snapshot_end: false }).is_err() {
            // the writer is gone: give back what was charged
            self.release(bytes, ops);
            return false;
        }
        // Only what is really queued counts towards the peak: a refused frame (above) or one the
        // writer has gone (below) must not raise the high-water mark (A7).
        let m = crate::metrics::get();
        m.queue_bytes_high.fetch_max(waiting as u64, Relaxed);
        m.queue_ops_high.fetch_max(queued as u64, Relaxed);
        true
    }

    /// Charge and enqueue without consulting the bound (a spooled prefix, the closing frame).
    fn admit_outside(&self, item: Outgoing, bytes: usize, ops: usize) -> bool {
        let c = &*self.counters;
        let paged = matches!(item, Outgoing::Paged(_));
        let waiting = c.bytes.fetch_add(bytes, Relaxed) + bytes;
        let queued = c.ops.fetch_add(ops, Relaxed) + ops;
        if paged {
            c.paged.fetch_add(1, Relaxed);
        }
        if self.tx.send(Queued { item, bytes, ops, paged, snapshot_end: false }).is_err() {
            self.release_item(bytes, ops, paged);
            return false;
        }
        let m = crate::metrics::get();
        m.queue_bytes_high.fetch_max(waiting as u64, Relaxed);
        m.queue_ops_high.fetch_max(queued as u64, Relaxed);
        true
    }

    /// Give back what a dequeued item was charged, once it is no longer held.
    pub(super) fn release(&self, bytes: usize, ops: usize) {
        self.release_item(bytes, ops, false);
    }

    fn release_item(&self, bytes: usize, ops: usize, paged: bool) {
        let c = &*self.counters;
        let _ = c.bytes.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(bytes)));
        let _ = c.ops.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(ops)));
        if paged {
            let _ = c.paged.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(1)));
        }
        c.progress.send_replace((c.bytes.load(Relaxed), c.ops.load(Relaxed)));
    }

    fn mark_overflowed(&self) {
        if !self.counters.overflowed.swap(true, AcqRel) {
            crate::metrics::get().queue_closed.fetch_add(1, Relaxed);
            self.counters.overflow.send_replace(true);
        }
    }
}

/// The socket's writer task takes everything here; the item is released only once written. It holds
/// the counters, never the sender, so the channel really ends when the socket's `Queue` is dropped.
impl Queued {
    pub(super) fn take(self, counters: &Arc<Counters>) -> (Outgoing, impl FnOnce()) {
        let (bytes, ops, paged, end) = (self.bytes, self.ops, self.paged, self.snapshot_end);
        let held = counters.clone();
        (self.item, move || Counters::release(&held, bytes, ops, paged, end))
    }

    /// Give back what a queued item was charged without delivering it: the writer has gone and
    /// nobody else holds these counts (`run_socket`'s drain wait watches them).
    pub(super) fn discard(self, counters: &Arc<Counters>) {
        Counters::release(counters, self.bytes, self.ops, self.paged, self.snapshot_end);
    }
}

impl Counters {
    fn release(c: &Arc<Counters>, bytes: usize, ops: usize, paged: bool, snapshot_end: bool) {
        let _ = c.bytes.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(bytes)));
        let _ = c.ops.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(ops)));
        if paged {
            let _ = c.paged.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(1)));
        }
        if snapshot_end {
            let _ = c.snapshots.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(1)));
        }
        c.progress.send_replace((c.bytes.load(Relaxed), c.ops.load(Relaxed)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(kind: &str) -> Frame {
        Frame::Error { code: kind.into(), message: "x".into() }
    }

    #[test]
    fn the_bound_is_enforced_at_enqueue_and_one_frame_always_makes_progress() {
        let (q, mut rx) = Queue::new(1000, 2);
        // A single oversized frame goes into an empty queue: one big op must make progress.
        assert!(q.ops(frame("big"), 1, 5000));
        assert_eq!((q.queued_ops(), q.queued_bytes()), (1, 5064));
        assert!(!q.overflowed());
        // The second op frame is refused: it would cross both bounds, and the queue is not empty.
        assert!(!q.ops(frame("second"), 1, 64));
        assert!(q.overflowed(), "the refusal closes the socket");
        // Nothing is admitted any more, not even a frame that would fit.
        let (bytes, ops) = (q.queued_bytes(), q.queued_ops());
        assert!(!q.ops(frame("third"), 1, 64));
        assert_eq!((q.queued_bytes(), q.queued_ops()), (bytes, ops), "a refused frame is not charged");
        // What was admitted is still queued and is released as it is written.
        let counters = q.counters();
        let (item, done) = rx.try_recv().unwrap().take(&counters);
        assert!(matches!(item, Outgoing::Sync(_)));
        done();
        assert_eq!((q.queued_bytes(), q.queued_ops()), (0, 0));
        assert!(rx.try_recv().is_err());
    }

    /// Step 5: a snapshot larger than the whole bound goes in behind waiting frames, and the batch
    /// behind it still fits; a third snapshot while two wait closes the socket.
    #[test]
    fn a_snapshot_over_the_bound_is_admitted_whole_and_only_two_wait() {
        let (q, mut rx) = Queue::new(1000, 0);
        assert!(q.ops(frame("waiting"), 1, 500));
        let chunks: Vec<Frame> = (0..6).map(|i| frame(&format!("chunk {i} {}", "x".repeat(400)))).collect();
        assert!(q.snapshot(chunks.clone()), "a snapshot larger than the bound is admitted");
        assert!(q.ops(frame("batch"), 1, 300), "the batch behind it is charged as if it were not there");
        assert!(q.snapshot(chunks.clone()), "a second may wait behind the first");
        assert!(!q.overflowed());
        assert!(!q.snapshot(chunks.clone()), "a third means the device is not reading");
        assert!(q.overflowed());
        // written, they are released: a new queue of the same shape admits again once one is out
        let (q, mut rx2) = Queue::new(1000, 0);
        let counters = q.counters();
        for _ in 0..2 {
            assert!(q.snapshot(chunks.clone()));
        }
        for _ in 0..6 {
            let (_, done) = rx2.try_recv().unwrap().take(&counters);
            done();
        }
        assert!(q.snapshot(chunks), "the first one written, a third fits");
        assert!(!q.overflowed());
        drop(rx.try_recv());
    }

    #[test]
    fn the_ops_bound_binds_on_its_own_and_zero_turns_a_bound_off() {
        let (q, _rx) = Queue::new(1 << 20, 3);
        for _ in 0..3 {
            assert!(q.ops(frame("m"), 1, 8));
        }
        assert_eq!(q.queued_ops(), 3);
        assert!(!q.ops(frame("m"), 1, 8), "the ops bound is reached first");
        assert!(q.overflowed());
        let (q, _rx) = Queue::new(0, 0);
        for _ in 0..1000 {
            assert!(q.ops(frame("m"), 1, 8), "0 = no bound");
        }
        assert!(!q.overflowed());
    }
}
