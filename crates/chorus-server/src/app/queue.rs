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
//! The account's held evidence (`held::evidence`) waits in one slot of its own ([`Queue::held`]),
//! outside the byte bound: it is what the device needs to show its own front, and it grows with the
//! account's held history, so a bound smaller than it must not refuse it (or the device would be
//! closed on every Welcome, for ever). A newer snapshot replaces one still waiting, at its place in
//! the queue, so a slow device holds at most one waiting and one being written, and is never closed
//! for it. The writer sends a head-only advance instead of the chunks when the lists are those it
//! last wrote on this socket ([`Counters::take_held`]).
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed};

use super::*;

/// Header, framing and enum allowance for one queued item.
const FRAME_OVERHEAD: usize = 64;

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
}

/// One device's held evidence, waiting to be written ([`Queue::held`]): the name of its lists, its
/// chunks, and the same as a head-only advance.
pub(super) type HeldWaiting = (String, Vec<Frame>, Frame);

/// The held-evidence slot of one socket.
#[derive(Default)]
struct HeldSlot {
    /// The newest snapshot not yet written; its place in the queue is the marker queued with the
    /// first one that found the slot empty.
    waiting: Option<HeldWaiting>,
    /// The lists of the last snapshot written whole or advanced on this socket: `None` at first, and
    /// after a catch-up prefix (which may carry evidence this slot did not see).
    written: Option<String>,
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
    /// Held evidence waiting, outside the byte bound: [`Queue::held`].
    held: std::sync::Mutex<HeldSlot>,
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
                held: Default::default(),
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

    /// A device's held evidence ([`HeldWaiting`]): admitted whatever its size, outside the byte
    /// bound. While an older one still waits, the newer replaces it at the older one's place: the
    /// device stages evidence that is ahead of its ops and keeps out what it does not cover yet, so
    /// arriving early is safe, and a slow device never holds more than one. Nothing to send (no
    /// chunks) is no change.
    pub(super) fn held(&self, waiting: HeldWaiting) -> bool {
        let c = &*self.counters;
        if waiting.1.is_empty() {
            return true;
        }
        if c.overflowed.load(Acquire) {
            return false;
        }
        let mut slot = c.held.lock().unwrap_or_else(|e| e.into_inner());
        let marker = slot.waiting.is_none();
        slot.waiting = Some(waiting);
        drop(slot);
        if marker && self.tx.send(Queued { item: Outgoing::Held, bytes: 0, ops: 0, paged: false }).is_err() {
            // the writer is gone: nothing will take it
            c.held.lock().unwrap_or_else(|e| e.into_inner()).waiting = None;
            return false;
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
            Outgoing::Paged(_) | Outgoing::Held => FRAME_OVERHEAD,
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
        if self.tx.send(Queued { item, bytes, ops, paged: false }).is_err() {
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
        if self.tx.send(Queued { item, bytes, ops, paged }).is_err() {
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
        let (bytes, ops, paged) = (self.bytes, self.ops, self.paged);
        let held = counters.clone();
        (self.item, move || Counters::release(&held, bytes, ops, paged))
    }

    /// Give back what a queued item was charged without delivering it: the writer has gone and
    /// nobody else holds these counts (`run_socket`'s drain wait watches them).
    pub(super) fn discard(self, counters: &Arc<Counters>) {
        Counters::release(counters, self.bytes, self.ops, self.paged);
    }
}

impl Counters {
    fn release(c: &Arc<Counters>, bytes: usize, ops: usize, paged: bool) {
        let _ = c.bytes.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(bytes)));
        let _ = c.ops.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(ops)));
        if paged {
            let _ = c.paged.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(1)));
        }
        c.progress.send_replace((c.bytes.load(Relaxed), c.ops.load(Relaxed)));
    }

    /// What the writer sends at a held marker: the waiting snapshot's chunks, or its head-only
    /// advance when this socket last wrote a snapshot with the same lists. Empty when nothing waits.
    pub(super) fn take_held(&self) -> Vec<Frame> {
        let mut slot = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let Some((lists, full, advance)) = slot.waiting.take() else { return Vec::new() };
        let out = if slot.written.as_deref() == Some(lists.as_str()) { vec![advance] } else { full };
        slot.written = Some(lists);
        out
    }

    /// A catch-up prefix was written: it may carry evidence the slot did not see, so the next
    /// snapshot goes whole.
    pub(super) fn forget_held_written(&self) {
        self.held.lock().unwrap_or_else(|e| e.into_inner()).written = None;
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

    fn waiting(lists: &str, chunks: usize) -> HeldWaiting {
        let full = (0..chunks).map(|i| frame(&format!("{lists} chunk {i} {}", "x".repeat(400)))).collect();
        (lists.to_string(), full, frame(&format!("{lists} advance")))
    }

    fn written(q: &Queue, rx: &mut mpsc::UnboundedReceiver<Queued>) -> Vec<String> {
        let counters = q.counters();
        let mut out = Vec::new();
        while let Ok(queued) = rx.try_recv() {
            let (item, done) = queued.take(&counters);
            match item {
                Outgoing::Held => out.extend(counters.take_held().into_iter().map(|f| match f {
                    Frame::Error { code, .. } => code,
                    _ => unreachable!(),
                })),
                Outgoing::Sync(f) => out.push(match *f {
                    Frame::Error { code, .. } => code,
                    _ => unreachable!(),
                }),
                _ => {}
            }
            done();
        }
        out.iter().map(|c| c.split(' ').take(3).collect::<Vec<_>>().join(" ")).collect()
    }

    /// Step 4 review M4 and item 7: held evidence larger than the whole bound goes in behind waiting
    /// frames, and the batch behind it still fits. A newer snapshot replaces one still waiting at its
    /// place, so a device that reads nothing holds one and is never closed for it; once written, the
    /// same lists go again as a head-only advance, other lists whole, and whole again after a
    /// catch-up prefix.
    #[test]
    fn held_evidence_waits_once_outside_the_bound_and_advances_when_its_lists_were_written() {
        let (q, mut rx) = Queue::new(1000, 0);
        assert!(q.ops(frame("waiting"), 1, 500));
        assert!(q.held(waiting("A", 6)), "a snapshot larger than the bound is admitted");
        assert!(q.ops(frame("batch1"), 1, 300), "the batch behind it is charged as if it were not there");
        for n in 0..50 {
            assert!(q.held(waiting(if n % 2 == 0 { "B" } else { "C" }, 6)), "a newer one replaces it");
        }
        assert!(!q.overflowed(), "never closed for held evidence");
        assert_eq!(q.counters().held.lock().unwrap().waiting.as_ref().map(|w| w.0.clone()), Some("C".into()));
        let sent = written(&q, &mut rx);
        assert_eq!(sent.first().map(String::as_str), Some("waiting"));
        assert_eq!(
            sent[1..7].iter().filter(|c| c.starts_with("C chunk")).count(),
            6,
            "the newest, whole, at the first place: {sent:?}"
        );
        assert_eq!(sent.last().map(String::as_str), Some("batch1"));
        // the same lists again: the head only; other lists: whole
        assert!(q.held(waiting("C", 6)));
        assert_eq!(written(&q, &mut rx), vec!["C advance"]);
        assert!(q.held(waiting("D", 2)));
        assert_eq!(written(&q, &mut rx), vec!["D chunk 0", "D chunk 1"]);
        // after a catch-up prefix the slot does not know what the device holds: whole
        q.counters().forget_held_written();
        assert!(q.held(waiting("D", 2)));
        assert_eq!(written(&q, &mut rx), vec!["D chunk 0", "D chunk 1"]);
        // nothing to send is no change
        assert!(q.held((String::new(), Vec::new(), frame("none"))));
        assert!(rx.try_recv().is_err());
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
