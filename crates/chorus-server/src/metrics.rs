//! Aggregate server metrics in the Prometheus text format (docs/OPS.md §7, docs/SCALING.md §2).
//!
//! Counters, gauges and fixed-bucket histograms live in one process-wide set of atomics, so the
//! hot paths (the database lock, the sync socket, fan-out, digests, push) record into it without
//! being handed a handle. They are always collected (a few atomic adds per event); only the
//! route that serves them is optional (`[server] metrics = true`, admin sessions only).
//!
//! Privacy: nothing here carries an account, handle, device or scope id, as a label or a value.
//! Labels are fixed sets (lock class, transport, outcome).
//!
//! The set is process-wide, so a test that runs several servers in one process sees their sum;
//! compare before and after.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// Buckets in microseconds: 50 µs to 10 s.
const TIME_US: &[u64] = &[
    50, 100, 250, 500, 1_000, 2_500, 5_000, 10_000, 25_000, 50_000, 100_000, 250_000, 500_000, 1_000_000, 2_500_000,
    5_000_000, 10_000_000,
];
/// Buckets for counts of things (queue depth, ops, peers).
const COUNT: &[u64] = &[0, 1, 2, 5, 10, 25, 50, 100, 250, 500, 1_000, 2_500, 5_000, 10_000, 50_000, 100_000];

const MAX_BUCKETS: usize = 20;

/// A fixed-bucket histogram of `u64` observations (microseconds or counts).
pub struct Hist {
    bounds: &'static [u64],
    buckets: [AtomicU64; MAX_BUCKETS],
    sum: AtomicU64,
    count: AtomicU64,
    /// Printed values are raw / scale (1e6 turns microseconds into seconds).
    scale: f64,
}

impl Hist {
    const fn new(bounds: &'static [u64], scale: f64) -> Hist {
        Hist {
            bounds,
            buckets: [const { AtomicU64::new(0) }; MAX_BUCKETS],
            sum: AtomicU64::new(0),
            count: AtomicU64::new(0),
            scale,
        }
    }

    const fn time() -> Hist {
        Hist::new(TIME_US, 1e6)
    }

    const fn counts() -> Hist {
        Hist::new(COUNT, 1.0)
    }

    pub fn observe(&self, v: u64) {
        let i = self.bounds.iter().position(|b| v <= *b).unwrap_or(self.bounds.len());
        self.buckets[i].fetch_add(1, Relaxed);
        self.sum.fetch_add(v, Relaxed);
        self.count.fetch_add(1, Relaxed);
    }

    pub fn observe_time(&self, d: Duration) {
        self.observe(d.as_micros() as u64);
    }

    /// Time since `start`.
    pub fn since(&self, start: Instant) {
        self.observe_time(start.elapsed());
    }

    pub fn count(&self) -> u64 {
        self.count.load(Relaxed)
    }

    pub fn sum(&self) -> f64 {
        self.sum.load(Relaxed) as f64 / self.scale
    }

    /// The upper bound of the first bucket that holds `q` of the observations (an estimate; the
    /// last bucket answers its lower bound). `None` with no observations.
    pub fn quantile(&self, q: f64) -> Option<f64> {
        let total = self.count();
        if total == 0 {
            return None;
        }
        let want = (total as f64 * q).ceil().max(1.0) as u64;
        let mut seen = 0;
        for (i, b) in self.buckets.iter().take(self.bounds.len() + 1).enumerate() {
            seen += b.load(Relaxed);
            if seen >= want {
                let raw = self.bounds.get(i).copied().unwrap_or(*self.bounds.last().unwrap());
                return Some(raw as f64 / self.scale);
            }
        }
        None
    }

    fn write(&self, out: &mut String, name: &str, labels: &str) {
        let mut cumulative = 0;
        for (i, bound) in self.bounds.iter().enumerate() {
            cumulative += self.buckets[i].load(Relaxed);
            let le = *bound as f64 / self.scale;
            let sep = if labels.is_empty() { "" } else { "," };
            let _ = writeln!(out, "{name}_bucket{{{labels}{sep}le=\"{le}\"}} {cumulative}");
        }
        cumulative += self.buckets[self.bounds.len()].load(Relaxed);
        let sep = if labels.is_empty() { "" } else { "," };
        let _ = writeln!(out, "{name}_bucket{{{labels}{sep}le=\"+Inf\"}} {cumulative}");
        let braces = if labels.is_empty() { String::new() } else { format!("{{{labels}}}") };
        let _ = writeln!(out, "{name}_sum{braces} {}", self.sum());
        let _ = writeln!(out, "{name}_count{braces} {}", self.count());
    }
}

/// What a hold of the database lock was for. The big holders show up by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Class {
    /// A `hello` and `pull`: authentication, catch-up and the scope digests.
    Catchup,
    /// A pushed batch and its fan-out.
    Ingest,
    /// A REST read (GET, HEAD) other than blobs.
    RestRead,
    /// A REST write.
    RestWrite,
    /// The notifier tick and the pushes it records.
    Notifier,
    /// Blob access checks.
    Blob,
    /// Everything else: the sockets' own housekeeping, webhooks, exports, start-up.
    Other,
}

const CLASSES: [(Class, &str); 7] = [
    (Class::Catchup, "catchup"),
    (Class::Ingest, "ingest"),
    (Class::RestRead, "rest_read"),
    (Class::RestWrite, "rest_write"),
    (Class::Notifier, "notifier"),
    (Class::Blob, "blob"),
    (Class::Other, "other"),
];

/// Where a push went.
#[derive(Clone, Copy, Debug)]
#[repr(usize)]
pub enum Transport {
    Fcm,
    WebPush,
    Ntfy,
}

const TRANSPORTS: [&str; 3] = ["fcm", "webpush", "ntfy"];
const OUTCOMES: [&str; 3] = ["ok", "gone", "failed"];
/// Why an op was held for a later retry (the `code` of its `later` ack, D-076/D-167).
const HELD_REASONS: [&str; 6] = ["suspended", "slow_mode", "blob_pending", "unknown_parent", "rate_limited", "other"];

pub struct Metrics {
    pub lock_wait: [Hist; 7],
    pub lock_hold: [Hist; 7],
    pub reader_wait: [Hist; 7],
    pub reader_hold: [Hist; 7],
    pub peers_unsigned: AtomicI64,
    pub peers_signed: AtomicI64,
    /// Whole `hello`s: authentication through the last catch-up page.
    pub hello_seconds: Hist,
    pub hello_ops: Hist,
    pub catchup_ops_sent: AtomicU64,
    pub queue_depth: Hist,
    pub queue_depth_high: AtomicU64,
    /// The true peak of a socket's queued data, taken when a frame is admitted (queue.rs).
    pub queue_bytes_high: AtomicU64,
    pub queue_ops_high: AtomicU64,
    /// Sockets closed because a device went past its queue bound.
    pub queue_closed: AtomicU64,
    pub digest_filtered: Hist,
    pub digest_plain: Hist,
    pub digests_cached: AtomicU64,
    pub digests_recomputed: AtomicU64,
    pub digests_dropped: AtomicU64,
    pub fanout_seconds: Hist,
    pub fanout_peers: Hist,
    /// The scope index's size (scope→device pairs), set by the last fan-out.
    pub fanout_index: AtomicU64,
    pub notify_lag: Hist,
    pub push_seconds: [Hist; 3],
    pub push_total: [[AtomicU64; 3]; 3],
    pub push_timeouts: [AtomicU64; 3],
    pub ops_accepted: AtomicU64,
    pub ops_duplicate: AtomicU64,
    pub ops_rejected: AtomicU64,
    pub ops_held: [AtomicU64; 6],
    pub ingest_batch_seconds: Hist,
    pub blob_bytes: AtomicU64,
    pub blob_seconds: Hist,
    started: OnceLock<Instant>,
}

use std::sync::OnceLock;

static METRICS: Metrics = Metrics {
    lock_wait: [const { Hist::time() }; 7],
    lock_hold: [const { Hist::time() }; 7],
    reader_wait: [const { Hist::time() }; 7],
    reader_hold: [const { Hist::time() }; 7],
    peers_unsigned: AtomicI64::new(0),
    peers_signed: AtomicI64::new(0),
    hello_seconds: Hist::time(),
    hello_ops: Hist::counts(),
    catchup_ops_sent: AtomicU64::new(0),
    queue_depth: Hist::counts(),
    queue_depth_high: AtomicU64::new(0),
    queue_bytes_high: AtomicU64::new(0),
    queue_ops_high: AtomicU64::new(0),
    queue_closed: AtomicU64::new(0),
    digest_filtered: Hist::time(),
    digest_plain: Hist::time(),
    digests_cached: AtomicU64::new(0),
    digests_recomputed: AtomicU64::new(0),
    digests_dropped: AtomicU64::new(0),
    fanout_seconds: Hist::time(),
    fanout_peers: Hist::counts(),
    fanout_index: AtomicU64::new(0),
    notify_lag: Hist::time(),
    push_seconds: [const { Hist::time() }; 3],
    push_total: [const { [const { AtomicU64::new(0) }; 3] }; 3],
    push_timeouts: [const { AtomicU64::new(0) }; 3],
    ops_accepted: AtomicU64::new(0),
    ops_duplicate: AtomicU64::new(0),
    ops_rejected: AtomicU64::new(0),
    ops_held: [const { AtomicU64::new(0) }; 6],
    ingest_batch_seconds: Hist::time(),
    blob_bytes: AtomicU64::new(0),
    blob_seconds: Hist::time(),
    started: OnceLock::new(),
};

/// The process-wide metrics.
pub fn get() -> &'static Metrics {
    METRICS.started.get_or_init(Instant::now);
    &METRICS
}

impl Metrics {
    pub fn push_sent(&self, t: Transport, outcome: usize, took: Duration) {
        self.push_seconds[t as usize].observe_time(took);
        self.push_total[t as usize][outcome.min(2)].fetch_add(1, Relaxed);
    }

    /// A push the endpoint never answered. It is also counted as a failed push: a timeout is the
    /// failure an unreachable endpoint already gets, and this counter is the one thing that tells
    /// the two apart.
    pub fn push_timeout(&self, t: Transport) {
        self.push_timeouts[t as usize].fetch_add(1, Relaxed);
    }

    /// A socket's writer saw `depth` frames waiting behind the one it just took.
    /// An op held for a later retry rather than stored or refused (a suspended account, slow mode,
    /// an unproven file, an unseen poll, a rate limit): counted by why, and summed as
    /// `chorus_ops_total{result="held"}`.
    pub fn hold(&self, reason: &str) {
        let i = HELD_REASONS.iter().position(|r| *r == reason).unwrap_or(HELD_REASONS.len() - 1);
        self.ops_held[i].fetch_add(1, Relaxed);
    }

    pub fn queue_seen(&self, depth: usize) {
        self.queue_depth.observe(depth as u64);
        self.queue_depth_high.fetch_max(depth as u64, Relaxed);
    }
}

/// Values only the running server can read (set by the route handler).
#[derive(Default)]
pub struct Live {
    pub peers: usize,
    /// The deepest single socket queue right now, in accounted queued ops.
    pub queue_max: usize,
    /// Accounted bytes and ops queued across every open socket right now.
    pub queue_bytes: usize,
    pub queue_ops: usize,
    pub db_bytes: u64,
    pub wal_bytes: u64,
    pub op_count: i64,
    /// The data and backups volumes (D-167): free space and the alarm for each. `None` where the
    /// platform can't say.
    pub disk: crate::disk::Report,
    /// Free space on the data volume alone.
    pub disk_free: Option<u64>,
    /// Offsite backups (D-165, D-425): the newest receipt's time and the last recorded failure, both
    /// from the database the request already holds - the same source as `/admin/health` (L3).
    pub offsite_last_success_ms: Option<i64>,
    pub offsite_last_failure_ms: Option<i64>,
    /// Catch-up spool permits held right now (server-wide; paged.rs).
    pub spool_permits: usize,
    /// Catch-up pages spooled to unlinked files right now: files and bytes.
    pub spool_files: u64,
    pub spool_bytes: u64,
    /// Age of the oldest open bulk snapshot (a catch-up segment): while one is open the WAL
    /// cannot be checkpointed past it.
    pub snapshot_oldest_ms: Option<i64>,
}

fn gauge(out: &mut String, name: &str, help: &str, value: impl std::fmt::Display) {
    let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} gauge\n{name} {value}");
}

fn counter(out: &mut String, name: &str, help: &str, value: u64) {
    let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} counter\n{name} {value}");
}

fn header(out: &mut String, name: &str, help: &str, kind: &str) {
    let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} {kind}");
}

/// Resident memory of this process in bytes, where `/proc` says (Linux).
pub fn resident_bytes() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    Some(pages * 4096)
}

/// The Prometheus text exposition.
pub fn render(live: &Live) -> String {
    let m = get();
    let mut o = String::with_capacity(16 * 1024);
    gauge(
        &mut o,
        "chorus_uptime_seconds",
        "Seconds since the server started.",
        m.started.get().map_or(0, |s| s.elapsed().as_secs()),
    );

    header(
        &mut o,
        "chorus_db_lock_wait_seconds",
        "Time spent waiting for the database writer, by what asked.",
        "histogram",
    );
    for (c, name) in CLASSES {
        m.lock_wait[c as usize].write(&mut o, "chorus_db_lock_wait_seconds", &format!("class=\"{name}\""));
    }
    header(&mut o, "chorus_db_lock_hold_seconds", "Time the database writer was held, by what held it.", "histogram");
    for (c, name) in CLASSES {
        m.lock_hold[c as usize].write(&mut o, "chorus_db_lock_hold_seconds", &format!("class=\"{name}\""));
    }

    header(&mut o, "chorus_db_reader_wait_seconds", "Time waiting for a pooled WAL reader, by class.", "histogram");
    for (c, name) in CLASSES {
        m.reader_wait[c as usize].write(&mut o, "chorus_db_reader_wait_seconds", &format!("class=\"{name}\""));
    }
    header(&mut o, "chorus_db_reader_hold_seconds", "Time a pooled WAL snapshot was held, by class.", "histogram");
    for (c, name) in CLASSES {
        m.reader_hold[c as usize].write(&mut o, "chorus_db_reader_hold_seconds", &format!("class=\"{name}\""));
    }

    gauge(&mut o, "chorus_peers", "Devices registered for live sync.", live.peers);
    header(&mut o, "chorus_sockets_open", "Open sync sockets, by whether the device has signed in.", "gauge");
    let _ = writeln!(o, "chorus_sockets_open{{state=\"signed\"}} {}", m.peers_signed.load(Relaxed).max(0));
    let _ = writeln!(o, "chorus_sockets_open{{state=\"unsigned\"}} {}", m.peers_unsigned.load(Relaxed).max(0));

    header(
        &mut o,
        "chorus_hello_seconds",
        "A hello, from the token check to the last catch-up frame queued.",
        "histogram",
    );
    m.hello_seconds.write(&mut o, "chorus_hello_seconds", "");
    header(&mut o, "chorus_hello_ops", "Ops queued for one device by its hello.", "histogram");
    m.hello_ops.write(&mut o, "chorus_hello_ops", "");
    counter(
        &mut o,
        "chorus_catchup_ops_sent_total",
        "Ops queued by catch-up (hello and pull).",
        m.catchup_ops_sent.load(Relaxed),
    );

    header(
        &mut o,
        "chorus_socket_queue_depth",
        "Frames waiting behind the one a socket's writer took (sampled at dequeue).",
        "histogram",
    );
    m.queue_depth.write(&mut o, "chorus_socket_queue_depth", "");
    gauge(&mut o, "chorus_socket_queue_depth_max", "Deepest queue across sockets right now.", live.queue_max);
    gauge(
        &mut o,
        "chorus_socket_queue_depth_high_water",
        "Deepest queue seen since start.",
        m.queue_depth_high.load(Relaxed),
    );
    gauge(&mut o, "chorus_socket_queue_bytes", "Accounted bytes queued for every open socket now.", live.queue_bytes);
    gauge(&mut o, "chorus_socket_queue_ops", "Ops queued for every open socket now.", live.queue_ops);
    gauge(
        &mut o,
        "chorus_socket_queue_bytes_high_water",
        "Most accounted bytes one socket's queue held, taken when a frame was admitted.",
        m.queue_bytes_high.load(Relaxed),
    );
    gauge(
        &mut o,
        "chorus_socket_queue_ops_high_water",
        "Most ops one socket's queue held, taken when a frame was admitted.",
        m.queue_ops_high.load(Relaxed),
    );
    counter(
        &mut o,
        "chorus_socket_queue_closed_total",
        "Sockets closed because a device went past its queue bound (code slow_consumer).",
        m.queue_closed.load(Relaxed),
    );

    header(
        &mut o,
        "chorus_digest_seconds",
        "Scope digests: filtered (per-op visibility) or plain (every op).",
        "histogram",
    );
    m.digest_filtered.write(&mut o, "chorus_digest_seconds", "kind=\"filtered\"");
    m.digest_plain.write(&mut o, "chorus_digest_seconds", "kind=\"plain\"");
    header(&mut o, "chorus_digests_total", "Table answers, full refolds and invalidated digest rows.", "counter");
    for (result, counter) in
        [("cached", &m.digests_cached), ("recomputed", &m.digests_recomputed), ("dropped", &m.digests_dropped)]
    {
        let _ = writeln!(&mut o, "chorus_digests_total{{result=\"{result}\"}} {}", counter.load(Relaxed));
    }

    header(&mut o, "chorus_fanout_seconds", "Fan-out of one accepted batch to connected devices.", "histogram");
    m.fanout_seconds.write(&mut o, "chorus_fanout_seconds", "");
    header(
        &mut o,
        "chorus_fanout_peers",
        "Devices a fan-out considered (those holding a scope it carries).",
        "histogram",
    );
    m.fanout_peers.write(&mut o, "chorus_fanout_peers", "");
    gauge(
        &mut o,
        "chorus_fanout_scope_index",
        "Size of the fan-out index: (scope, device) pairs across connected devices.",
        m.fanout_index.load(Relaxed),
    );
    let (spool_files, spool_bytes) = (live.spool_files, live.spool_bytes);
    gauge(
        &mut o,
        "chorus_catchup_spooled_files",
        "Catch-up prefixes currently spooled to an unlinked file (one segment per socket at most).",
        spool_files,
    );
    gauge(&mut o, "chorus_catchup_spooled_bytes", "Bytes of catch-up pages currently spooled to disk.", spool_bytes);
    gauge(
        &mut o,
        "chorus_catchup_spool_permits_in_use",
        "Catch-up spool permits held (a spooled segment, or one about to be staged), server-wide.",
        live.spool_permits,
    );

    header(
        &mut o,
        "chorus_notify_lag_seconds",
        "How long after its due time a follower notification was handled.",
        "histogram",
    );
    m.notify_lag.write(&mut o, "chorus_notify_lag_seconds", "");
    header(&mut o, "chorus_push_seconds", "Time to deliver one push, by transport.", "histogram");
    for (i, t) in TRANSPORTS.iter().enumerate() {
        m.push_seconds[i].write(&mut o, "chorus_push_seconds", &format!("transport=\"{t}\""));
    }
    header(&mut o, "chorus_push_total", "Pushes attempted, by transport and outcome.", "counter");
    for (i, t) in TRANSPORTS.iter().enumerate() {
        for (j, outcome) in OUTCOMES.iter().enumerate() {
            let _ = writeln!(
                o,
                "chorus_push_total{{transport=\"{t}\",outcome=\"{outcome}\"}} {}",
                m.push_total[i][j].load(Relaxed)
            );
        }
    }
    header(
        &mut o,
        "chorus_push_timeouts_total",
        "Pushes that got no answer before their timeout, by transport (also counted as failed).",
        "counter",
    );
    for (i, t) in TRANSPORTS.iter().enumerate() {
        let _ = writeln!(o, "chorus_push_timeouts_total{{transport=\"{t}\"}} {}", m.push_timeouts[i].load(Relaxed));
    }

    header(&mut o, "chorus_ops_total", "Ops offered to ingest, by result.", "counter");
    let _ = writeln!(o, "chorus_ops_total{{result=\"accepted\"}} {}", m.ops_accepted.load(Relaxed));
    let _ = writeln!(o, "chorus_ops_total{{result=\"duplicate\"}} {}", m.ops_duplicate.load(Relaxed));
    let _ = writeln!(o, "chorus_ops_total{{result=\"rejected\"}} {}", m.ops_rejected.load(Relaxed));
    let _ =
        writeln!(o, "chorus_ops_total{{result=\"held\"}} {}", m.ops_held.iter().map(|a| a.load(Relaxed)).sum::<u64>());
    header(
        &mut o,
        "chorus_ops_held_total",
        "Ops held for a later retry rather than stored or refused, by why (also chorus_ops_total{result=\"held\"}).",
        "counter",
    );
    for (i, reason) in HELD_REASONS.iter().enumerate() {
        let _ = writeln!(o, "chorus_ops_held_total{{reason=\"{reason}\"}} {}", m.ops_held[i].load(Relaxed));
    }
    header(
        &mut o,
        "chorus_ingest_batch_seconds",
        "A pushed batch: validation, writes and commit (not fan-out).",
        "histogram",
    );
    m.ingest_batch_seconds.write(&mut o, "chorus_ingest_batch_seconds", "");

    counter(&mut o, "chorus_blob_sent_bytes_total", "Blob bytes served.", m.blob_bytes.load(Relaxed));
    header(
        &mut o,
        "chorus_blob_download_seconds",
        "A blob download, from the request to the last chunk sent (or the client leaving).",
        "histogram",
    );
    m.blob_seconds.write(&mut o, "chorus_blob_download_seconds", "");

    // Offsite backups (D-165, D-425): when the last upload's receipt was recorded, and when the last
    // failure was recorded (the database's own times, so a restart does not reset them). The monthly
    // check is the owner's, where the private key is, so the server has no gauge for it.
    gauge(
        &mut o,
        "chorus_offsite_last_success_timestamp",
        "When the newest offsite receipt was recorded, seconds since the epoch (0 = never).",
        live.offsite_last_success_ms.unwrap_or(0).max(0) / 1000,
    );
    gauge(
        &mut o,
        "chorus_offsite_last_failure_timestamp",
        "When the last offsite failure was recorded, seconds since the epoch (0 = never).",
        live.offsite_last_failure_ms.unwrap_or(0).max(0) / 1000,
    );

    if let Some(rss) = resident_bytes() {
        gauge(&mut o, "chorus_process_resident_bytes", "Resident memory of the server process.", rss);
    }
    gauge(&mut o, "chorus_db_bytes", "Size of the database file.", live.db_bytes);
    gauge(&mut o, "chorus_wal_bytes", "Size of the write-ahead log.", live.wal_bytes);
    if let Some(age) = live.snapshot_oldest_ms {
        gauge(
            &mut o,
            "chorus_snapshot_oldest_seconds",
            "Age of the oldest open catch-up snapshot; it pins the WAL until it closes.",
            age as f64 / 1000.0,
        );
    }
    gauge(&mut o, "chorus_ops", "Applied ops in the log.", live.op_count);
    // D-167. A series is absent where the platform can't say, so a scrape shows "unknown" rather
    // than a false 0. `chorus_disk_alarm` is 1 below the threshold, 0 at or above it.
    gauge(
        &mut o,
        "chorus_disk_alarm_configured_bytes",
        "Free space below which the disk alarm is on (0: off).",
        live.disk.threshold_bytes,
    );
    disk_lines(&mut o, &live.disk);
    o
}

/// The two volumes' series (D-167). One `# HELP`/`# TYPE` per metric, before the loop: a second copy
/// is invalid exposition and a scrape drops the whole family (D1 review, finding 6).
fn disk_lines(o: &mut String, disk: &crate::disk::Report) {
    let volumes = disk.volumes();
    if volumes.iter().any(|(_, v)| v.free_bytes.is_some()) {
        let _ = writeln!(
            o,
            "# HELP chorus_disk_free_bytes Free space where a volume's directory lives.\n\
             # TYPE chorus_disk_free_bytes gauge"
        );
    }
    if volumes.iter().any(|(_, v)| v.alarm.is_some()) {
        let _ = writeln!(
            o,
            "# HELP chorus_disk_alarm 1 when a volume is below the disk alarm threshold.\n\
             # TYPE chorus_disk_alarm gauge"
        );
    }
    for (name, volume) in volumes {
        if let Some(free) = volume.free_bytes {
            let _ = writeln!(o, "chorus_disk_free_bytes{{volume=\"{name}\"}} {free}");
        }
        if let Some(on) = volume.alarm {
            let _ = writeln!(o, "chorus_disk_alarm{{volume=\"{name}\"}} {}", u8::from(on));
        }
    }
}

#[cfg(test)]
mod disk_tests {
    use super::*;

    /// D1's second review (finding 6): the HELP/TYPE lines were written inside the per-volume loop,
    /// so a scrape saw each of them twice - invalid exposition. One pair, whatever the volume count.
    #[test]
    fn the_disk_help_lines_are_written_once() {
        let disk = crate::disk::Report {
            threshold_bytes: 5,
            data: crate::disk::Volume { free_bytes: Some(100), alarm: Some(false) },
            backups: crate::disk::Volume { free_bytes: Some(20), alarm: Some(true) },
        };
        let mut out = String::new();
        disk_lines(&mut out, &disk);
        for line in [
            "# HELP chorus_disk_free_bytes",
            "# TYPE chorus_disk_free_bytes",
            "# HELP chorus_disk_alarm ",
            "# TYPE chorus_disk_alarm ",
        ] {
            assert_eq!(out.matches(line).count(), 1, "{line} appears once: {out}");
        }
        assert!(out.contains("chorus_disk_free_bytes{volume=\"data\"} 100"), "{out}");
        assert!(out.contains("chorus_disk_free_bytes{volume=\"backups\"} 20"), "{out}");
        assert!(out.contains("chorus_disk_alarm{volume=\"data\"} 0"), "{out}");
        assert!(out.contains("chorus_disk_alarm{volume=\"backups\"} 1"), "{out}");

        // an unknown value is a missing series, and then no HELP/TYPE either
        let unknown = crate::disk::Report {
            threshold_bytes: 0,
            data: crate::disk::Volume { free_bytes: None, alarm: None },
            backups: crate::disk::Volume { free_bytes: None, alarm: None },
        };
        let mut out = String::new();
        disk_lines(&mut out, &unknown);
        assert!(out.is_empty(), "{out}");
    }
}

/// Parse an exposition into `name{labels} → value` (tests and the load harness).
pub fn parse(text: &str) -> std::collections::BTreeMap<String, f64> {
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| {
            let (key, value) = l.rsplit_once(' ')?;
            Some((key.to_string(), value.parse().ok()?))
        })
        .collect()
}

// The lock class of the work the current task is doing (set per request by `app`'s middleware;
// sockets and background tasks pass theirs to `Db::read` / `Db::write`).
tokio::task_local! {
    pub static CLASS: Class;
}

/// The class in effect for a request's [`crate::db::Db`] access.
pub fn current_class() -> Class {
    CLASS.try_with(|c| *c).unwrap_or(Class::Other)
}
