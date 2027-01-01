//! Shared server state (docs/API.md, docs/SYNC.md §6).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use axum::extract::DefaultBodyLimit;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use chorus_core::op::Op;
use chorus_core::sync::{Frame, PAGE_OPS};
use chorus_core::time::ClockSample;
use rusqlite::Connection;
use serde_json::json;
use tokio::sync::mpsc;

use crate::auth::{self, AuthError};
use crate::config::Config;
use crate::metrics::Class;
use crate::{blobs, db, ingest, now_ms, oplog};

mod failure;
mod http;
mod jobs;
pub(crate) mod paged;
mod queue;
mod reads;
mod sync;
mod typing;
mod work;
pub(crate) use work::WorkLane;

pub use http::{ApiError, router};
use jobs::run_webhooks;
pub use jobs::serve;
pub(crate) use sync::fan_out;
pub use sync::should_reconcile;
use sync::sync_ws;

/// Whether `account` may send or receive live typing indicators in `channel` (exposed for the
/// per-site ancestry matrix test).
#[doc(hidden)]
pub fn typing_channel_eligible(conn: &Connection, account: &str, channel: &str) -> bool {
    typing::channel(conn, account, channel).is_some()
}

/// The typing frames a socket's `start` reaches, through the relay itself (`typing::receive`, its
/// sender check and each recipient's): `devices` are `(device, account)` peers that all hold
/// `scope`, and `sender` starts typing in `channel` to everyone (no member). Exposed for the caller
/// matrix (`tests/access_callers.rs`, Astra stage-A review finding 5); returns each device's frames.
#[doc(hidden)]
pub fn typing_relay_frames(
    conn: &Connection,
    devices: &[(&str, &str)],
    scope: &str,
    sender: &str,
    channel: &str,
    now: i64,
) -> BTreeMap<String, Vec<serde_json::Value>> {
    let mut peers = HashMap::new();
    let mut rx = Vec::new();
    for (device, account) in devices {
        let (queue, receiver) = queue::Queue::new(0, 0);
        rx.push((device.to_string(), queue.clone(), receiver));
        let peer = Peer {
            account: account.to_string(),
            scopes: [scope.to_owned()].into(),
            paused: BTreeSet::new(),
            window: None,
            caps: Vec::new(),
            ephemeral_gone: BTreeMap::new(),
            typing: typing::DeviceTyping::default(),
            queue,
        };
        peers.insert(device.to_string(), peer);
    }
    let input = typing::Input {
        channel: channel.to_owned(),
        member: None,
        audience: typing::Audience::All,
        state: typing::State::Start,
    };
    typing::receive(conn, &mut peers, sender, input, now, &mut typing::Starts::default());
    drain(rx)
}

/// The ops the live fan-out (`sync::fan_out`, the path every accepted push takes) sends each device,
/// by op id: `devices` are `(account, device)` pairs registered as a socket's hello registers them,
/// with the account's scopes; `ops` are stored ops fanned out as one accepted batch. Exposed for the
/// caller matrix (`tests/access_callers.rs`, Astra stage-A review finding 5).
#[doc(hidden)]
pub fn fan_out_op_ids(
    s: &AppState,
    devices: &[(&str, &str)],
    ops: Vec<Op>,
) -> anyhow::Result<BTreeMap<String, Vec<String>>> {
    let conn = s.db.write(Class::Ingest);
    let mut rx = Vec::new();
    for (account, device) in devices {
        let (queue, receiver) = queue::Queue::new(0, 0);
        let scopes = crate::access::scope::scopes_of(&conn, account)?;
        let gone = std::sync::atomic::AtomicBool::new(false);
        sync::register(s, &conn, &queue, account, device, scopes, None, Vec::new(), &gone);
        rx.push((device.to_string(), queue, receiver));
    }
    let accepted: Vec<ingest::Accepted> =
        ops.into_iter().map(|op| ingest::Accepted { op, derived: Vec::new() }).collect();
    sync::fan_out(s, &conn, &accepted, None)?;
    fn ids(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(m) => {
                if let Some(serde_json::Value::Array(ops)) = m.get("ops") {
                    out.extend(ops.iter().filter_map(|o| o["id"].as_str().map(str::to_owned)));
                }
                m.values().for_each(|x| ids(x, out));
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| ids(x, out)),
            _ => {}
        }
    }
    Ok(drain(rx)
        .into_iter()
        .map(|(device, frames)| {
            let mut out = Vec::new();
            frames.iter().for_each(|f| ids(f, &mut out));
            (device, out)
        })
        .collect())
}

/// Every frame queued on each test peer, in order (the two drivers above).
fn drain(
    rx: Vec<(String, queue::Queue, mpsc::UnboundedReceiver<queue::Queued>)>,
) -> BTreeMap<String, Vec<serde_json::Value>> {
    let mut out = BTreeMap::new();
    for (device, queue, mut receiver) in rx {
        let counters = queue.counters();
        let mut frames = Vec::new();
        while let Ok(queued) = receiver.try_recv() {
            let (item, written) = queued.take(&counters);
            written();
            frames.push(serde_json::to_value(&item).unwrap_or_default());
        }
        out.insert(device, frames);
    }
    out
}

/// Keep durable frames typed until the socket writer serializes them. Typing never enters core.
#[derive(serde::Serialize)]
#[serde(untagged)]
enum Outgoing {
    Sync(Box<Frame>),
    Typing(serde_json::Value),
    Read(serde_json::Value),
    #[serde(skip)]
    Paged(paged::Prefix),
    /// The place of the socket's waiting held evidence (`queue::Queue::held`): the writer sends
    /// what waits there when it reaches it.
    #[serde(skip)]
    Held,
}

/// A connected device.
struct Peer {
    account: String,
    scopes: BTreeSet<String>,
    paused: BTreeSet<String>,
    /// A windowed replica's window (SYNC §6.5), from its hello.
    window: Option<i64>,
    /// What its core stated in its hello (`hello.caps`, ENCRYPTION §9.1): the fan-out compares it
    /// with its account's needs on every batch (the version gate's reader).
    caps: Vec<String>,
    /// Ephemeral `gone` notices sent in this socket's `Welcome` (not persisted in
    /// `access_notice`), so a live re-grant on this connection still emits `back`.
    ephemeral_gone: BTreeMap<String, i64>,
    typing: typing::DeviceTyping,
    /// The socket's bounded outgoing queue (queue.rs). Sending through it never waits.
    queue: queue::Queue,
}

/// Registered devices, and the same set indexed by the scopes each holds (D-164: a fan-out
/// touches only the devices a batch can reach). The two are updated together.
#[derive(Default)]
pub(crate) struct Peers {
    by_device: HashMap<String, Peer>,
    access_devices: BTreeSet<String>,
    by_scope: HashMap<String, BTreeSet<String>>,
}

impl Peers {
    pub(crate) fn len(&self) -> usize {
        self.by_device.len()
    }

    fn get(&self, device: &str) -> Option<&Peer> {
        self.by_device.get(device)
    }

    fn get_mut(&mut self, device: &str) -> Option<&mut Peer> {
        self.by_device.get_mut(device)
    }

    fn iter_mut(&mut self) -> impl Iterator<Item = (&String, &mut Peer)> {
        self.by_device.iter_mut()
    }

    fn insert(&mut self, device: String, peer: Peer) {
        if crate::access::notices::enabled(&peer.caps) {
            self.access_devices.insert(device.clone());
        } else {
            self.access_devices.remove(&device);
        }
        let scopes = peer.scopes.clone();
        if self.by_device.insert(device.clone(), peer).is_some() {
            self.unindex(&device);
        }
        self.index(&device, &scopes);
    }

    fn remove(&mut self, device: &str) -> Option<Peer> {
        self.unindex(device);
        self.access_devices.remove(device);
        self.by_device.remove(device)
    }

    /// Note a device's new scope set after its `Peer` was updated in place.
    fn reindex(&mut self, device: &str) {
        let scopes = match self.by_device.get(device) {
            Some(peer) => peer.scopes.clone(),
            None => return,
        };
        self.unindex(device);
        self.index(device, &scopes);
    }

    /// The devices that hold `scope`, in id order (so a fan-out's order is deterministic).
    fn holders<'a>(&'a self, scope: &str) -> impl Iterator<Item = &'a String> {
        self.by_scope.get(scope).into_iter().flatten()
    }

    /// How large the index is: one entry per (scope, device) pair. Reported in /metrics.
    pub(crate) fn index_size(&self) -> usize {
        self.by_scope.values().map(BTreeSet::len).sum()
    }

    fn index(&mut self, device: &str, scopes: &BTreeSet<String>) {
        for scope in scopes {
            self.by_scope.entry(scope.clone()).or_default().insert(device.to_string());
        }
    }

    fn unindex(&mut self, device: &str) {
        self.by_scope.retain(|_, devices| {
            devices.remove(device);
            !devices.is_empty()
        });
    }
}

/// How another task closes a signed-in socket, and what the socket is told as it goes.
#[derive(Default)]
pub(crate) struct Closer {
    wake: tokio::sync::Notify,
    gated: std::sync::atomic::AtomicBool,
}

impl Closer {
    /// The account went over its socket limit and this socket is the oldest.
    fn evict(&self) {
        self.wake.notify_one();
    }

    /// The account was sealed and this socket's device is below its gate (ENCRYPTION §9.1).
    fn below_gate(&self) {
        self.gated.store(true, std::sync::atomic::Ordering::Release);
        self.wake.notify_one();
    }

    async fn notified(&self) {
        self.wake.notified().await;
    }

    /// The last frame the closed socket gets. A client reconnects after either.
    fn frame(&self) -> Frame {
        if self.gated.load(std::sync::atomic::Ordering::Acquire) {
            return gate_frame();
        }
        Frame::Error {
            code: "too_many_connections".into(),
            message: "too many open connections for this account; closing the oldest".into(),
        }
    }
}

/// What a socket whose device turned out to be below its account's version gate is told before it
/// is closed: its next welcome says `read_only: "upgrade_required"`.
fn gate_frame() -> Frame {
    Frame::Error { code: "upgrade_required".into(), message: chorus_core::sync::UPGRADE_REQUIRED_TEXT.into() }
}

/// One signed-in socket of an account.
struct SignedSocket {
    id: u64,
    close: Arc<Closer>,
    caps: Vec<String>,
    /// Its welcome already said `upgrade_required`: a later root changes nothing for it.
    told: bool,
}

/// Open sync sockets, for the per-address and per-account limits (OPS.md §9).
#[derive(Default)]
struct Sockets {
    next_id: u64,
    /// Sockets that haven't signed in yet, by client address.
    unsigned: HashMap<String, usize>,
    /// Signed-in sockets by account, oldest first, each with the way to close it and the caps its
    /// hello stated (so an account sealed meanwhile can close the ones below its gate, E2a).
    by_account: HashMap<String, Vec<SignedSocket>>,
    /// Web tabs' lock generations by device (D-481): the newest a hello said, and the device's
    /// signed-in sockets that said one, with the way to close each. Kept while the server runs (one
    /// entry per device that ever said one).
    fences: HashMap<String, DeviceFence>,
}

/// One device's web-tab fencing (D-481, SYNC §6.5).
#[derive(Default)]
struct DeviceFence {
    newest: u64,
    /// (socket id, the generation its hello said, the way to close it)
    sockets: Vec<(u64, u64, Arc<tokio::sync::Notify>)>,
}

pub struct Shared {
    pub db: db::Db,
    work_slots: [Arc<tokio::sync::Semaphore>; 3],
    pub cfg: Config,
    pub instance_id: String,
    peers: Mutex<Peers>,
    typing_starts: Mutex<typing::Starts>,
    read_sent: Mutex<reads::Sent>,
    /// Live events for `/api/v1/stream`: (account id, event JSON).
    pub events: tokio::sync::broadcast::Sender<(String, serde_json::Value)>,
    /// Webhook deliveries (and their retries) for the delivery task (webhooks.rs).
    hooks: mpsc::UnboundedSender<crate::webhooks::Delivery>,
    hook_rx: Mutex<Option<mpsc::UnboundedReceiver<crate::webhooks::Delivery>>>,
    pub(crate) limiter: crate::ratelimit::Limiter,
    sockets: Mutex<Sockets>,
    /// Every open socket's outgoing queue, for the live `/metrics` gauges (queue.rs).
    queues: Mutex<HashMap<u64, queue::Queue>>,
    /// Set by [`Shared::shutdown`]: the background tasks (webhook deliveries, the notifier) stop
    /// and let go of the state, and with it the database connection.
    stop: tokio::sync::watch::Sender<bool>,
    /// Export bundles building at once, server-wide (export_job.rs).
    export_slots: Arc<tokio::sync::Semaphore>,
    /// Catch-up spool accounting and its server-wide permit bound (paged.rs, N3 S2/H-2).
    pub(crate) spools: Arc<paged::SpoolStats>,
    /// Per-device wait after a slow-consumer close (A5, sync.rs).
    pub(crate) cooldowns: sync::Cooldowns,
    /// Blob uploads in progress, by `(hash, account)` (blobs.rs): one request per account's upload of
    /// a hash between its first writer phase and its last, so two requests cannot write the same part
    /// file (D-167 finding 3; per account since D1's second review, finding 3).
    pub(crate) open_uploads: Mutex<std::collections::HashSet<(String, String)>>,
    pub(crate) blob_sweep: blobs::SweepState,
    /// Tests only: whether every lane task runs with held review on (`held::set_ident3_for_test` is per thread, and
    /// a socket's work runs on lane threads; `app/work.rs`). Starts as the thread that opens the server has it.
    #[cfg(any(test, feature = "test-hooks"))]
    pub ident3_for_test: std::sync::atomic::AtomicBool,
    /// Tests only: whether every lane task runs with remap sharing on (`remap::share::set_enabled_for_test`).
    #[cfg(any(test, feature = "test-hooks"))]
    pub remap_sharing_for_test: std::sync::atomic::AtomicBool,
}

pub type AppState = Arc<Shared>;

impl Shared {
    pub fn new(conn: Connection, cfg: Config) -> anyhow::Result<AppState> {
        let instance_id = db::meta(&conn, "instance_id")?.unwrap_or_default();
        // browser push services want to know how to reach the operator (RFC 8292 `sub`)
        let url = &cfg.server.public_url;
        let sub = if url.starts_with("https://") { url.clone() } else { crate::push::DEFAULT_SUBJECT.into() };
        db::set_meta(&conn, "push_subject", &sub)?;
        let (events, _) = tokio::sync::broadcast::channel(256);
        let (hooks, hook_rx) = mpsc::unbounded_channel();
        let (burst, per_second) = cfg.security.rate();
        let spools = Arc::new(paged::SpoolStats::new(cfg.server.sync_catchup_spools));
        let cooldowns = sync::Cooldowns::new(cfg.server.sync_cooldown_ms);
        // export jobs that were running when the server stopped won't finish now
        crate::export_job::fail_interrupted(&conn, &cfg, now_ms())?;
        // and what they, or a purge cut short, left on disk (data_locations: bundles, scratch)
        crate::export_job::sweep(&conn, &cfg)?;
        crate::data_locations::clear_scratch(&cfg)?;
        // repair any orphaned blob promotion locks (and unattributed destinations) left by a crash,
        // and finish the durable uploads it left (blobs.rs, round 6)
        crate::blobs::recover_on_startup(&conn, &cfg)?;
        // the applied-op count `/metrics` and `/admin/health` report is maintained, not counted;
        // fill it once here for a database written before it existed
        crate::oplog::init_applied_count(&conn)?;
        Ok(Arc::new(Shared {
            limiter: crate::ratelimit::Limiter::new(burst, per_second),
            db: db::Db::new(conn, cfg.server.db_readers)?,
            work_slots: [
                Arc::new(tokio::sync::Semaphore::new(2)),
                Arc::new(tokio::sync::Semaphore::new(1)),
                Arc::new(tokio::sync::Semaphore::new(1)),
            ],
            cfg,
            instance_id,
            peers: Mutex::new(Peers::default()),
            typing_starts: Mutex::new(typing::Starts::default()),
            read_sent: Mutex::new(reads::Sent::default()),
            events,
            hooks,
            hook_rx: Mutex::new(Some(hook_rx)),
            sockets: Mutex::new(Sockets::default()),
            queues: Mutex::new(HashMap::new()),
            stop: tokio::sync::watch::channel(false).0,
            export_slots: Arc::new(tokio::sync::Semaphore::new(crate::export_job::SLOTS)),
            spools,
            cooldowns,
            open_uploads: Mutex::new(std::collections::HashSet::new()),
            blob_sweep: blobs::SweepState::default(),
            #[cfg(any(test, feature = "test-hooks"))]
            ident3_for_test: std::sync::atomic::AtomicBool::new(crate::held::is_enabled()),
            #[cfg(any(test, feature = "test-hooks"))]
            remap_sharing_for_test: std::sync::atomic::AtomicBool::new(crate::remap::share::is_enabled()),
        }))
    }

    /// Authenticate a session on a connection that may write. A GET must not use this on a read-only
    /// snapshot: a due refresh writes the session's expiry and the device's touch, and promoting the
    /// snapshot in place gives back the Read lane only to wait for the writer on the blocking thread
    /// (D2). GETs use [`Shared::authenticate_on_read`] and re-run on the writer instead.
    pub(crate) fn authenticate(
        &self,
        conn: &mut db::Guard<'_>,
        token: &str,
        now: i64,
    ) -> Result<auth::Authed, AuthError> {
        debug_assert!(!conn.is_reader(), "a read-only snapshot must authenticate through authenticate_on_read (D2)");
        auth::authenticate(conn, token, now, self.session_ttl())
    }

    /// API tokens record last_used_at on every use, so their whole handler uses the writer.
    fn principal(
        &self,
        conn: &mut db::Guard<'_>,
        token: &str,
        now: i64,
    ) -> Result<crate::api_data::Principal, crate::api_data::DataError> {
        if token.starts_with("chorus_") {
            // An API token records `last_used_at` on every use, so this is a write path (D2: a GET
            // reaches it only on the writer, through [`Shared::principal_on_read`]).
            debug_assert!(!conn.is_reader(), "a read-only snapshot must authenticate through principal_on_read (D2)");
            crate::api_data::principal(conn, token, now, self.session_ttl())
        } else {
            let who = self.authenticate(conn, token, now).map_err(|_| crate::api_data::DataError::Unauthenticated)?;
            Ok(crate::api_data::Principal::device(who))
        }
    }

    /// [`Shared::authenticate`] on a read-only snapshot, for a handler that starts on the Read lane
    /// and would rather stay there: `None` when the session is due for its once-a-minute refresh,
    /// which writes its expiry and the device's touch, so the caller takes the writer and checks
    /// again there. A token that is not a session fails exactly as `authenticate` fails it.
    pub(crate) fn authenticate_on_read(
        &self,
        conn: &db::Guard<'_>,
        token: &str,
        now: i64,
    ) -> Result<Option<auth::Authed>, AuthError> {
        let (who, touch) = auth::check_session(conn, token, now, self.session_ttl())?;
        Ok((!touch).then_some(who))
    }

    /// [`Shared::principal`] on a read-only snapshot, for a GET that would rather stay a read:
    /// `None` when the request needs the writer — an API token records `last_used_at` on every use,
    /// and a session due for its once-a-minute refresh moves its expiry and its device's touch.
    /// The credential is validated here and again on the writer, so nothing is used that was only
    /// checked on a snapshot.
    pub(crate) fn principal_on_read(
        &self,
        conn: &db::Guard<'_>,
        token: &str,
        now: i64,
    ) -> Result<Option<crate::api_data::Principal>, crate::api_data::DataError> {
        if token.starts_with("chorus_") {
            crate::api_data::check_token(conn, token)?;
            return Ok(None);
        }
        let (who, touch) = auth::check_session(conn, token, now, self.session_ttl())
            .map_err(|_| crate::api_data::DataError::Unauthenticated)?;
        Ok((!touch).then(|| crate::api_data::Principal::device(who)))
    }

    /// Stop the background tasks started with this state ([`router`], [`serve`]), so they drop
    /// their handle on it: once the caller's handles are gone too, the database is closed (tests
    /// delete their data directory right after; Windows won't while the file is open).
    pub fn shutdown(&self) {
        self.stop.send_replace(true);
    }

    fn sockets(&self) -> std::sync::MutexGuard<'_, Sockets> {
        self.sockets.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn session_ttl(&self) -> i64 {
        self.cfg.limits.session_days as i64 * 86_400_000
    }

    fn epoch(&self, conn: &Connection) -> String {
        let e = db::meta(conn, "epoch").ok().flatten().unwrap_or_else(|| "1".into());
        format!("{}:{e}", self.instance_id)
    }
}

/// A test's own data directory, deleted when it is dropped — pass or fail. Declare it before
/// whatever opens the database inside it, so it is dropped last; `Drop` retries briefly because
/// Windows will not delete a file a connection still holds.
#[cfg(test)]
pub(crate) struct TestDir(std::path::PathBuf);

#[cfg(test)]
impl TestDir {
    pub(crate) fn new(prefix: &str) -> Self {
        let root =
            std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let path = root.join(format!("{prefix}-{}-{:016x}", std::process::id(), rand::random::<u64>()));
        std::fs::create_dir_all(&path).expect("test data directory");
        Self(path)
    }

    pub(crate) fn path(&self) -> &std::path::Path {
        &self.0
    }
}

#[cfg(test)]
impl Drop for TestDir {
    fn drop(&mut self) {
        for _ in 0..250 {
            match std::fs::remove_dir_all(&self.0) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
                Ok(()) => return,
            }
        }
        eprintln!("test left {} behind: a file in it is still open", self.0.display());
    }
}
