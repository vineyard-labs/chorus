//! A socket's outgoing queue: bounded in accounted bytes and in ops, and never waited on.
//!
//! Every sender (fan-out under the writer, the paged catch-up, a socket's own replies, typing and
//! live read receipts) only counts and enqueues; none of them can block on a slow device. When a
//! frame would take a queue past either bound the frame is refused, the queue is marked
//! overflowed, and `run_socket` closes that socket with `slow_consumer` (SYNC.md §6.6). The device
//! reconnects and catches up through the paged path, which is ordered and bounded on its own, so
//! nothing is lost and its per-connection order stays the log's order.
//!
//! What is counted is what the queue keeps in memory: an op frame's ops' serialized sizes (computed
//! once per fan-out, not once per device), a small fixed allowance per frame, and — for a paged
//! catch-up prefix — only its resident part, because anything past 64 KiB is already spilled to an
//! unlinked file (`paged.rs`). One frame is always admitted into an empty queue, so a single op
//! larger than the bound still makes progress (the same rule as `oplog::scope_page`).
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed};

use super::*;

/// Header, framing and enum allowance for one queued item.
const FRAME_OVERHEAD: usize = 64;

/// One queued item and what it costs while it waits.
pub(super) struct Queued {
    pub(super) item: Outgoing,
    bytes: usize,
    ops: usize,
}

/// A handle on one socket's queue. Clones share the counters; two handles are the same queue
/// exactly when they point at the same counters (`same_channel`).
#[derive(Clone)]
pub(crate) struct Queue {
    inner: Arc<Inner>,
}

struct Inner {
    tx: mpsc::UnboundedSender<Queued>,
    /// Accounted bytes and ops waiting (or being written) for this socket.
    bytes: AtomicUsize,
    ops: AtomicUsize,
    overflowed: AtomicBool,
    /// Wakes the socket so it can close itself; level-triggered, so a dropped waiter cannot lose
    /// the wake-up (a `Notify` permit can disappear that way).
    overflow: tokio::sync::watch::Sender<bool>,
    max_bytes: usize,
    max_ops: usize,
}

impl Queue {
    pub(super) fn new(max_bytes: usize, max_ops: usize) -> (Queue, mpsc::UnboundedReceiver<Queued>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let queue = Queue {
            inner: Arc::new(Inner {
                tx,
                bytes: AtomicUsize::new(0),
                ops: AtomicUsize::new(0),
                overflowed: AtomicBool::new(false),
                overflow: tokio::sync::watch::Sender::new(false),
                max_bytes,
                max_ops,
            }),
        };
        (queue, rx)
    }

    /// The same queue as `other` (the socket that sent a frame is identified by it).
    pub(super) fn same_channel(&self, other: &Queue) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    pub(super) fn queued_bytes(&self) -> usize {
        self.inner.bytes.load(Relaxed)
    }

    pub(super) fn queued_ops(&self) -> usize {
        self.inner.ops.load(Relaxed)
    }

    pub(super) fn overflowed(&self) -> bool {
        self.inner.overflowed.load(Acquire)
    }

    /// Gone or over its bound: catch-up work for this socket should stop.
    pub(super) fn closed(&self) -> bool {
        self.overflowed() || self.inner.tx.is_closed()
    }

    /// Resolves once the queue has overflowed (immediately if it already has).
    pub(super) async fn overflow(&self) {
        let mut seen = self.inner.overflow.subscribe();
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

    /// Give back what a dequeued item was charged, once it is no longer held.
    fn release(&self, bytes: usize, ops: usize) {
        let i = &*self.inner;
        let _ = i.bytes.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(bytes)));
        let _ = i.ops.fetch_update(Relaxed, Relaxed, |v| Some(v.saturating_sub(ops)));
    }

    fn admit(&self, item: Outgoing, bytes: usize, ops: usize) -> bool {
        let i = &*self.inner;
        if i.overflowed.load(Acquire) {
            return false;
        }
        let waiting = i.bytes.fetch_add(bytes, Relaxed) + bytes;
        let queued = i.ops.fetch_add(ops, Relaxed) + ops;
        let m = crate::metrics::get();
        m.queue_bytes_high.fetch_max(waiting as u64, Relaxed);
        m.queue_ops_high.fetch_max(queued as u64, Relaxed);
        let over = (i.max_bytes > 0 && waiting > i.max_bytes) || (i.max_ops > 0 && queued > i.max_ops);
        let alone = waiting == bytes && queued == ops;
        if over && !alone {
            i.bytes.fetch_sub(bytes, Relaxed);
            i.ops.fetch_sub(ops, Relaxed);
            self.mark_overflowed();
            return false;
        }
        self.push(Queued { item, bytes, ops })
    }

    /// Charge and enqueue without consulting the bound (a spooled prefix, the closing frame).
    fn admit_outside(&self, item: Outgoing, bytes: usize, ops: usize) -> bool {
        let i = &*self.inner;
        let waiting = i.bytes.fetch_add(bytes, Relaxed) + bytes;
        let queued = i.ops.fetch_add(ops, Relaxed) + ops;
        let m = crate::metrics::get();
        m.queue_bytes_high.fetch_max(waiting as u64, Relaxed);
        m.queue_ops_high.fetch_max(queued as u64, Relaxed);
        self.push(Queued { item, bytes, ops })
    }

    fn push(&self, queued: Queued) -> bool {
        let (bytes, ops) = (queued.bytes, queued.ops);
        if self.inner.tx.send(queued).is_err() {
            // the writer is gone: give back what was charged
            self.release(bytes, ops);
            return false;
        }
        true
    }

    fn mark_overflowed(&self) {
        if !self.inner.overflowed.swap(true, AcqRel) {
            crate::metrics::get().queue_closed.fetch_add(1, Relaxed);
            self.inner.overflow.send_replace(true);
        }
    }
}

/// The socket's writer task takes everything here; the item is released only once written.
impl Queued {
    pub(super) fn take(self, queue: &Queue) -> (Outgoing, impl FnOnce()) {
        let bytes = self.bytes;
        let ops = self.ops;
        let handle = queue.clone();
        (self.item, move || handle.release(bytes, ops))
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
        let (item, done) = rx.try_recv().unwrap().take(&q);
        assert!(matches!(item, Outgoing::Sync(_)));
        done();
        assert_eq!((q.queued_bytes(), q.queued_ops()), (0, 0));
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
