//! Sync socket, catch-up and ordered fan-out.

use super::*;
use std::sync::atomic::Ordering::Acquire;

// ─── sync socket ─────────────────────────────────────────────────────────────

#[cfg(test)]
pub(crate) mod test_hooks {
    use super::*;
    /// The Hello token whose dispatch panics (tests only: the clean-close path of a failed task).
    pub(crate) static PANIC_WHEN: Mutex<Option<String>> = Mutex::new(None);
    /// A test-controlled gate: the hook clones it and waits **without** holding the hook's mutex
    /// (a lock held across the wait would stop every other test's sockets from signing in).
    pub(crate) struct Gate {
        open: Mutex<bool>,
        cv: std::sync::Condvar,
        pub(crate) entered: tokio::sync::Notify,
    }
    impl Gate {
        pub(crate) fn new() -> std::sync::Arc<Gate> {
            std::sync::Arc::new(Gate {
                open: Mutex::new(false),
                cv: std::sync::Condvar::new(),
                entered: tokio::sync::Notify::new(),
            })
        }
        pub(crate) fn wait(&self) {
            self.entered.notify_one();
            let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
            while !*open {
                open = self.cv.wait(open).unwrap_or_else(|e| e.into_inner());
            }
        }
        pub(crate) fn release(&self) {
            *self.open.lock().unwrap_or_else(|e| e.into_inner()) = true;
            self.cv.notify_all();
        }
    }
    /// A Hello token whose `hello_start` waits after authentication and before `Welcome` until the
    /// test releases it (the socket-closed-during-hello race, Hb3).
    pub(crate) static HOLD_HELLO: Mutex<Option<(String, std::sync::Arc<Gate>)>> = Mutex::new(None);
    /// A Hello token whose socket waits after its welcome and before it is listed (a root applied
    /// in between, ENCRYPTION §9.1).
    pub(crate) static HOLD_SIGNED: Mutex<Option<(String, std::sync::Arc<Gate>)>> = Mutex::new(None);
    /// A device whose staged catch-up segment waits just before it takes the writer to publish.
    pub(crate) static HOLD_PUBLISH: Mutex<Option<(String, std::sync::Arc<Gate>)>> = Mutex::new(None);
    /// A device whose catch-up handoff waits just before `register` until the test releases it (the
    /// register-versus-teardown race). `REGISTER_HELD` tells the test the hold was reached.
    pub(crate) static HOLD_REGISTER: Mutex<Option<(String, std::sync::Arc<Gate>)>> = Mutex::new(None);
    pub(crate) static REGISTER_HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    /// A push batch held immediately before it can acquire the database writer.
    pub(crate) static HOLD_PUSH: Mutex<Option<(String, std::sync::Arc<Gate>)>> = Mutex::new(None);
    /// Typing work that actually reached the database (tests only: a frame for a socket that has
    /// gone must be dropped, never run).
    pub(crate) static TYPING_RAN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// The gate for `key` when it matches, with the hook's lock already released.
    pub(crate) fn held(
        hook: &Mutex<Option<(String, std::sync::Arc<Gate>)>>,
        key: &str,
    ) -> Option<std::sync::Arc<Gate>> {
        hook.lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|(when, gate)| (when == key).then(|| gate.clone()))
    }
}

/// How long a new sync socket may stay open without a Hello.
const HELLO_WITHIN: std::time::Duration = std::time::Duration::from_secs(15);
/// How long the last frames may take to reach a closing device before its socket is dropped.
const CLOSE_WITHIN: std::time::Duration = std::time::Duration::from_secs(2);

pub(super) async fn sync_ws(
    State(s): State<AppState>,
    headers: axum::http::HeaderMap,
    extensions: axum::http::Extensions,
    ws: WebSocketUpgrade,
) -> Response {
    let peer = extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0);
    let addr = crate::ratelimit::client_addr(&headers, peer);
    let Some(slot) = Unsigned::take(&s, addr) else {
        let message = "too many sync connections from this address that haven't signed in".to_string();
        return ApiError(StatusCode::TOO_MANY_REQUESTS, "too_many_connections", message).into_response();
    };
    ws.max_message_size(chorus_core::sync::MESSAGE_MAX_BYTES).on_upgrade(move |socket| run_socket(s, socket, slot))
}

/// A sync socket that hasn't signed in yet, counted against its address until it does (or goes).
struct Unsigned {
    s: AppState,
    addr: Option<String>,
}

impl Unsigned {
    /// `None` when the address already has as many unsigned sockets as it may.
    fn take(s: &AppState, addr: String) -> Option<Unsigned> {
        let limit = s.cfg.security.sync_limits().per_address;
        // no address to tell clients apart (an embedded router): nothing to count
        if limit == 0 || addr == "unknown" {
            crate::metrics::get().peers_unsigned.fetch_add(1, Relaxed);
            return Some(Unsigned { s: s.clone(), addr: None });
        }
        let mut sockets = s.sockets();
        let n = sockets.unsigned.entry(addr.clone()).or_default();
        if *n >= limit {
            return None;
        }
        *n += 1;
        crate::metrics::get().peers_unsigned.fetch_add(1, Relaxed);
        Some(Unsigned { s: s.clone(), addr: Some(addr) })
    }
}

impl Drop for Unsigned {
    fn drop(&mut self) {
        crate::metrics::get().peers_unsigned.fetch_sub(1, Relaxed);
        let Some(addr) = self.addr.take() else { return };
        let mut sockets = self.s.sockets();
        if let Some(n) = sockets.unsigned.get_mut(&addr) {
            *n -= 1;
            if *n == 0 {
                sockets.unsigned.remove(&addr);
            }
        }
    }
}

/// A signed-in sync socket of an account; dropping it takes the socket off the account's list.
struct Signed {
    s: AppState,
    account: String,
    id: u64,
}

impl Signed {
    /// Count a socket that just signed in; past the account's limit, the oldest are told to close.
    fn add(s: &AppState, account: &str, close: Arc<Closer>, caps: Vec<String>, told: bool) -> Signed {
        let limit = s.cfg.security.sync_limits().per_account;
        let mut sockets = s.sockets();
        sockets.next_id += 1;
        crate::metrics::get().peers_signed.fetch_add(1, Relaxed);
        let id = sockets.next_id;
        let list = sockets.by_account.entry(account.to_string()).or_default();
        list.push(SignedSocket { id, close, caps, told });
        if limit > 0 && list.len() > limit {
            for oldest in list.drain(..list.len() - limit) {
                oldest.close.evict();
            }
        }
        Signed { s: s.clone(), account: account.to_string(), id }
    }
}

impl Drop for Signed {
    fn drop(&mut self) {
        crate::metrics::get().peers_signed.fetch_sub(1, Relaxed);
        let mut sockets = self.s.sockets();
        if let Some(list) = sockets.by_account.get_mut(&self.account) {
            list.retain(|socket| socket.id != self.id);
            if list.is_empty() {
                sockets.by_account.remove(&self.account);
            }
        }
    }
}

/// ENCRYPTION §9.1 (E2a): when an account is sealed, its devices already connected without a
/// capability it now needs hold a welcome that said they may write. Their sockets are closed, so the
/// next hello is told `read_only: "upgrade_required"`. Called after the root's commit. A socket not
/// listed yet checks for itself right after it is listed (`dispatch`), so a hello either is seen
/// here or sees the root; a catch-up checks again at every publish, under the writer
/// (`paged::publish`). A socket already told stays open: a rotation is no news to it.
fn close_below_gate(s: &AppState, account: &str, needs: &[String]) {
    let sockets = s.sockets();
    for socket in sockets.by_account.get(account).into_iter().flatten() {
        if !socket.told && crate::accounts::gate(&socket.caps, needs) == crate::accounts::Gate::Seal {
            socket.close.below_gate();
        }
    }
}

fn send(queue: &queue::Queue, f: Frame) {
    queue.frame(f);
}

// ─── web-tab fencing (D-481, SYNC §6.5) ─────────────────────────────────────────
//
// A web tab's hello carries its lock generation (`fence`). A check in the browser cannot close the
// gap between the check and the socket write, so the server keeps the newest generation each device
// has said and refuses an older one: its hello, every push it sends afterwards, and its socket
// (closed with `stale_tab`, which the tab never shows; it steps down and builds again). A hello
// without one (Android, an older web build, a browser without Web Locks) is not fenced.

const STALE_TAB: &str = "stale_tab";
const STALE_TAB_MESSAGE: &str = "another tab of this browser syncs now";

/// Admit a hello saying generation `fence` for `device`, or refuse it (older than the newest said).
/// A newer one closes the device's sockets of older ones.
fn fence_admit(s: &AppState, device: &str, fence: u64) -> bool {
    let mut sockets = s.sockets();
    let d = sockets.fences.entry(device.to_string()).or_default();
    if fence < d.newest {
        return false;
    }
    d.newest = fence;
    for (_, said, close) in &d.sockets {
        if *said < fence {
            close.notify_one();
        }
    }
    true
}

/// Whether generation `fence` is still current. A push must hold the database writer while
/// checking and writing, so hello cannot advance the generation in between.
fn fence_current(s: &AppState, device: &str, fence: u64) -> bool {
    s.sockets().fences.get(device).is_none_or(|d| fence >= d.newest)
}

/// A signed-in socket whose hello said a generation: listed for its device, so a newer hello closes
/// it; dropping it takes it off the list.
struct Fenced {
    s: AppState,
    device: String,
    id: u64,
}

impl Fenced {
    fn add(s: &AppState, device: &str, fence: u64, close: Arc<tokio::sync::Notify>) -> Fenced {
        let mut sockets = s.sockets();
        sockets.next_id += 1;
        let id = sockets.next_id;
        sockets.fences.entry(device.to_string()).or_default().sockets.push((id, fence, close));
        Fenced { s: s.clone(), device: device.to_string(), id }
    }
}

impl Drop for Fenced {
    fn drop(&mut self) {
        if let Some(d) = self.s.sockets().fences.get_mut(&self.device) {
            d.sockets.retain(|(id, ..)| *id != self.id);
        }
    }
}

/// A socket's fencing: the generation its hello said, its listing, and how a newer one closes it.
#[derive(Default)]
struct TabFence {
    said: Option<u64>,
    listed: Option<Fenced>,
    stale: Arc<tokio::sync::Notify>,
}

enum SocketStep {
    Continue,
    /// The socket has another segment of a catch-up to do; the work lane is released between
    /// segments, so other devices' catch-ups are admitted first (the lane semaphore is fair).
    Again,
    /// Wait for the socket's queue to drain below its bound before staging the next segment, so a
    /// slow device costs its own time and one segment of spool, nothing else.
    Drain,
    /// Every server-wide spool permit is held by a prefix still being delivered: wait for one in
    /// `run_socket` (no lane, no worker) before staging the next segment (N3 S2/H-2).
    WaitSpool,
    Close,
}

/// Per-device cooldowns after a socket was closed for not keeping up (A5). A persistently slow
/// device would otherwise loop close, reconnect, catch up and overflow, taking the one Catch-up lane
/// and the writer twice per round. Each slow close makes the device's next hello, pull or push wait
/// twice as long (up to [`COOLDOWN_MAX_MS`]), and a device that stops being slow is forgotten after
/// [`COOLDOWN_HOLD_MS`]. Bounded in memory: expired entries are pruned and the map keeps at most
/// [`COOLDOWN_ENTRIES`] devices, dropping the soonest to expire first.
pub(crate) struct Cooldowns {
    base_ms: i64,
    map: std::sync::Mutex<HashMap<String, Wait>>,
}

struct Wait {
    until: i64,
    strikes: u32,
}

const COOLDOWN_MAX_MS: i64 = 60_000;
const COOLDOWN_HOLD_MS: i64 = 300_000;
const COOLDOWN_ENTRIES: usize = 1_024;

#[allow(clippy::new_without_default)] // built with the configured base, never a default one
impl Cooldowns {
    pub(crate) fn new(base_ms: i64) -> Self {
        Self { base_ms, map: std::sync::Mutex::new(HashMap::new()) }
    }

    /// Record one slow-consumer close; returns how long the device must now wait.
    pub(crate) fn strike(&self, device: &str) -> i64 {
        if self.base_ms <= 0 {
            return 0;
        }
        let now = now_ms();
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, w| w.until.saturating_add(COOLDOWN_HOLD_MS) > now);
        let entry = map.entry(device.to_string()).or_insert(Wait { until: 0, strikes: 0 });
        entry.strikes = (entry.strikes + 1).min(20);
        let delay = self.base_ms.saturating_mul(1i64 << (entry.strikes - 1).min(20)).min(COOLDOWN_MAX_MS);
        entry.until = now.saturating_add(delay);
        while map.len() > COOLDOWN_ENTRIES {
            let Some(key) = map.iter().min_by_key(|(_, w)| w.until).map(|(k, _)| k.clone()) else { break };
            map.remove(&key);
        }
        delay
    }

    /// Milliseconds left before `device` may be admitted again (0: not cooling down).
    pub(crate) fn left(&self, device: &str) -> i64 {
        if self.base_ms <= 0 {
            return 0;
        }
        let now = now_ms();
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, w| w.until.saturating_add(COOLDOWN_HOLD_MS) > now);
        map.get(device).map_or(0, |w| w.until.saturating_sub(now).max(0))
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.map.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

/// Close a socket that went past a queue bound, and put its device on a cooldown (A5). Called from
/// every `slow_consumer` arm in `run_socket`; before the hello there is no device yet, and nothing to
/// cool down.
fn close_slow(s: &AppState, device: Option<&str>, queue: &queue::Queue) {
    if let Some(device) = device {
        s.cooldowns.strike(device);
    }
    let message = "this device is not keeping up; reconnect and catch up".into();
    queue.closing(Frame::Error { code: "slow_consumer".into(), message });
}

/// Milliseconds a device still has to wait, if any.
fn cooldown_left(s: &AppState, device: &str) -> Option<i64> {
    let left = s.cooldowns.left(device);
    (left > 0).then_some(left)
}

fn cooldown_message(left: i64) -> String {
    format!("this device is not keeping up; retry after {left} ms")
}

struct SocketSession {
    unsigned: Option<Unsigned>,
    signed: Option<Signed>,
    me: Option<ingest::Session>,
    window: Option<i64>,
    /// A web tab's lock generation (D-481).
    tab: TabFence,
    close: Arc<Closer>,
    /// Set by `run_socket` when the client closes or the connection dies, so a catch-up in flight
    /// stops at its next page instead of running to the end for nobody.
    gone: Arc<std::sync::atomic::AtomicBool>,
    catchup: Option<super::paged::Catchup>,
    /// A server-wide spool permit acquired while waiting (`SocketStep::WaitSpool`), handed to the
    /// catch-up on its next `advance` (paged.rs).
    spool: Option<super::paged::SpoolPermit>,
    /// Metrics for one hello across all its segments.
    hello_started: Option<std::time::Instant>,
    sent_before: u64,
}

impl SocketSession {
    fn new(unsigned: Unsigned, gone: Arc<std::sync::atomic::AtomicBool>) -> Self {
        Self {
            unsigned: Some(unsigned),
            signed: None,
            me: None,
            window: None,
            tab: TabFence::default(),
            close: Arc::default(),
            gone,
            catchup: None,
            spool: None,
            hello_started: None,
            sent_before: 0,
        }
    }

    fn dispatch(&mut self, s: &AppState, queue: &queue::Queue, frame: Frame) -> anyhow::Result<SocketStep> {
        #[cfg(test)]
        if let (Frame::Hello { token, .. }, Some(marker)) =
            (&frame, test_hooks::PANIC_WHEN.lock().unwrap_or_else(|e| e.into_inner()).as_ref())
            && token == marker
        {
            panic!("a test makes this socket's database work panic");
        }
        // a device signed out from another one stops here, even mid-connection
        if let Some(sess) = &self.me
            && !auth::device_active(&s.db.read(crate::metrics::current_class()), &sess.device_id)
        {
            send(queue, Frame::Error { code: "unauthenticated".into(), message: "this device was signed out".into() });
            return Ok(SocketStep::Close);
        }
        match (&self.me, frame) {
            (None, Frame::Hello { token, epoch, cursors, clock, outbox, window, fence, caps, .. }) => {
                self.window = window;
                let caps = crate::accounts::known_caps(&caps);
                let h = HelloIn { epoch, cursors, clock, outbox, window, fence, caps };
                match hello_start(s, queue, &token, &h, &self.gone) {
                    Ok(HelloStart::Ready { session, gated, catchup }) => {
                        if self.gone.load(Acquire) {
                            // The client went while authentication and `Welcome` ran on the blocking
                            // thread: taking a `Signed` slot now can evict a healthy socket of the
                            // same account (Hb3).
                            return Ok(SocketStep::Close);
                        }
                        #[cfg(test)]
                        if let Some(gate) = test_hooks::held(&test_hooks::HOLD_SIGNED, &token) {
                            gate.wait();
                        }
                        self.unsigned = None;
                        self.signed =
                            Some(Signed::add(s, &session.account_id, self.close.clone(), session.caps.clone(), gated));
                        // Listed first, checked after: a root applied since the welcome either finds
                        // this socket listed and closes it, or is seen here (ENCRYPTION §9.1).
                        if !gated
                            && crate::accounts::gate_of(
                                &s.db.read(crate::metrics::current_class()),
                                &session.account_id,
                                &session.caps,
                            )? == crate::accounts::Gate::Seal
                        {
                            send(queue, gate_frame());
                            return Ok(SocketStep::Close);
                        }
                        if let Some(said) = fence {
                            // listed first, checked after: a newer hello that came in between
                            // either closes this socket or is seen here
                            self.tab.said = Some(said);
                            self.tab.listed = Some(Fenced::add(s, &session.device_id, said, self.tab.stale.clone()));
                            if !fence_current(s, &session.device_id, said) {
                                send(queue, Frame::Error { code: STALE_TAB.into(), message: STALE_TAB_MESSAGE.into() });
                                return Ok(SocketStep::Close);
                            }
                        }
                        self.me = Some(session);
                        self.catchup = catchup;
                        if self.catchup.is_some() {
                            self.hello_started = Some(std::time::Instant::now());
                            self.sent_before = crate::metrics::get().catchup_ops_sent.load(Relaxed);
                            self.advance(s, queue)
                        } else {
                            Ok(SocketStep::Continue)
                        }
                    }
                    Ok(HelloStart::Refused { code, message }) => {
                        send(queue, Frame::Error { code: code.into(), message });
                        Ok(SocketStep::Close)
                    }
                    Err(AuthError::Internal(e)) => {
                        send(queue, super::failure::frame(&e));
                        Ok(SocketStep::Close)
                    }
                    Err(e) => {
                        send(queue, Frame::Error { code: "unauthenticated".into(), message: e.to_string() });
                        Ok(SocketStep::Close)
                    }
                }
            }
            (None, _) => {
                send(queue, Frame::Error { code: "unauthenticated".into(), message: "send hello first".into() });
                Ok(SocketStep::Close)
            }
            (Some(sess), Frame::Push { batch, ops, restore }) => {
                push(s, queue, sess, batch, ops, restore, self.tab.said)
            }
            (Some(sess), Frame::Pull { scope, after }) => {
                // A device still cooling down after a slow-consumer close is refused before the
                // catch-up lane is touched (A5).
                if let Some(left) = cooldown_left(s, &sess.device_id) {
                    send(queue, Frame::Error { code: "slow_consumer".into(), message: cooldown_message(left) });
                    return Ok(SocketStep::Close);
                }
                // Frames are handled in order, so no second catch-up can start before this one
                // finishes; a repeated pull for the same scope waits in the socket's buffer.
                match pull_start(s, queue, sess, &scope, after, self.window)? {
                    None => Ok(SocketStep::Continue),
                    Some(catchup) => {
                        self.catchup = Some(catchup);
                        self.advance(s, queue)
                    }
                }
            }
            (Some(_), Frame::Ping { .. }) => {
                send(queue, Frame::Pong { server_time: now_ms() });
                Ok(SocketStep::Continue)
            }
            (Some(_), _) => Ok(SocketStep::Continue),
        }
    }

    /// One segment of the catch-up in flight: stage it on a fresh snapshot, publish it under the
    /// writer if the state it was filtered against still holds, and finish when it drains the log.
    /// `Again` means another segment is needed (the lane is released in between).
    fn advance(&mut self, s: &AppState, queue: &queue::Queue) -> anyhow::Result<SocketStep> {
        let Some(mut c) = self.catchup.take() else { return Ok(SocketStep::Continue) };
        // A permit the caller waited for (`WaitSpool`) belongs to this catch-up now; one the last
        // segment did not spend is still here.
        if c.spool.is_none() {
            c.spool = self.spool.take();
        }
        let gone = self.gone.clone();
        let closed = queue.clone();
        let cancel = move || gone.load(Relaxed) || closed.closed();
        let pages = s.cfg.server.sync_catchup_pages.max(1);
        let mut need_stage = true;
        loop {
            if need_stage {
                // A segment may spill to disk; every spooled segment holds a server-wide permit
                // until it is delivered or dropped (N3 S2/H-2). Take one before staging: the caller
                // waits for it when none is free, so the catch-up lane and the worker are released
                // in the meantime, and an idle waiter never holds the permit a running catch-up
                // needs for its next segment.
                if c.spool.is_none() {
                    match s.spools.slots().try_acquire_owned() {
                        Ok(permit) => c.spool = Some(super::paged::SpoolPermit::new(permit, s.spools.clone())),
                        Err(_) => {
                            self.catchup = Some(c);
                            return Ok(SocketStep::WaitSpool);
                        }
                    }
                }
                match super::paged::stage(s, &mut c, pages, &cancel) {
                    Ok(super::paged::Staged::Gone) => {
                        self.catchup = None;
                        if let Some(only) = c.only.as_deref() {
                            self.unpause(s, queue, only);
                        }
                        self.finish_catchup();
                        return Ok(SocketStep::Continue);
                    }
                    Ok(super::paged::Staged::GiveUp) => return Ok(self.give_up(queue)),
                    // A changed scope list: stage again against the new one (one discard; the
                    // bound in `paged::MAX_DISCARDS` eventually closes the socket).
                    Ok(super::paged::Staged::Restarted) => continue,
                    Ok(super::paged::Staged::More) | Ok(super::paged::Staged::Drained) => {}
                    Err(e) => return Err(e),
                }
                need_stage = false;
            }
            let sess = self.me.clone().expect("a catch-up runs for a signed-in device");
            let mut prepare = false;
            #[cfg(test)]
            if let Some(gate) = test_hooks::held(&test_hooks::HOLD_PUBLISH, &sess.device_id) {
                gate.wait();
            }
            {
                let conn = s.db.write(Class::Catchup);
                if self.gone.load(Acquire) {
                    // The client went while this segment waited for the writer: nothing more is
                    // read for it and, above all, it is not registered (A1/4d).
                    return Ok(SocketStep::Close);
                }
                if !auth::device_active(&conn, &sess.device_id) {
                    send(
                        queue,
                        Frame::Error { code: "unauthenticated".into(), message: "this device was signed out".into() },
                    );
                    return Ok(SocketStep::Close);
                }
                // The handoff, the enqueue of everything it built and the registration share this
                // one writer hold: no accepted op can fall between the last frame and the peer.
                match super::paged::publish(s, &conn, &mut c, queue)? {
                    super::paged::Fate::Published | super::paged::Fate::More => {}
                    super::paged::Fate::NeedDigest => {
                        // A handoff that keeps asking for a base costs a round like a discard: each
                        // one refolds what `prepare` cannot read warm, under the catch-up lane
                        // (Hb1). Past the bound the device is told to reconnect.
                        if !c.note_discard() {
                            drop(conn);
                            return Ok(self.give_up(queue));
                        }
                        prepare = true;
                    }
                    super::paged::Fate::Restarted => {
                        self.catchup = Some(c);
                        return Ok(SocketStep::Again);
                    }
                    super::paged::Fate::Gone => {
                        drop(conn);
                        if let Some(only) = c.only.as_deref() {
                            self.unpause(s, queue, only);
                        }
                        self.finish_catchup();
                        return Ok(SocketStep::Continue);
                    }
                    super::paged::Fate::GiveUp => {
                        drop(conn);
                        return Ok(self.give_up(queue));
                    }
                    super::paged::Fate::BelowGate => {
                        send(queue, gate_frame());
                        return Ok(SocketStep::Close);
                    }
                    super::paged::Fate::Done => {
                        // Tests only: hold the handoff here so a test can close the socket between
                        // the last check and the registration.
                        #[cfg(test)]
                        if let Some(gate) = test_hooks::held(&test_hooks::HOLD_REGISTER, &sess.device_id) {
                            test_hooks::REGISTER_HELD.store(true, Relaxed);
                            gate.wait();
                        }
                        if let Some(only) = c.only.as_deref() {
                            // A pull: its pages are queued, so the scope is live again.
                            self.unpause(s, queue, only);
                        } else {
                            // The scopes the handoff ended with, so a scope gained during the
                            // catch-up is indexed before any live op (B2).
                            register(
                                s,
                                &conn,
                                queue,
                                &sess.account_id,
                                &sess.device_id,
                                c.scopes(),
                                self.window,
                                sess.caps.clone(),
                                &self.gone,
                            );
                        }
                        drop(conn);
                        self.finish_catchup();
                        return Ok(SocketStep::Continue);
                    }
                }
            }
            if prepare {
                // A cold digest: refold it outside the writer, then take the handoff again.
                super::paged::prepare(s, &mut c)?;
                continue;
            }
            // Another segment: let the socket write what is already queued first, so the next
            // segment's resident part fits within the queue's bound. A spilled prefix keeps ~0
            // resident bytes, so its presence is what the wait is for: one paged item at a time
            // (S1/Ha1 - otherwise a socket that reads nothing stacks spool files).
            self.catchup = Some(c);
            let room =
                if queue.max_bytes() == 0 { 0 } else { queue.max_bytes().saturating_sub(super::paged::MEMORY_PREFIX) };
            if queue.paged_outstanding() > 0 || queue.queued_bytes() > room {
                return Ok(SocketStep::Drain);
            }
            return Ok(SocketStep::Again);
        }
    }

    /// Take a pull's one scope out of this socket's paused set (it is live again, or gone).
    fn unpause(&self, s: &AppState, queue: &queue::Queue, only: &str) {
        let Some(sess) = &self.me else { return };
        let mut peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(peer) = peers.get_mut(&sess.device_id).filter(|p| p.queue.same_channel(queue)) {
            peer.paused.remove(only);
        }
    }

    /// Metrics for a finished (or abandoned) hello, once.
    fn finish_catchup(&mut self) {
        self.catchup = None;
        if let Some(started) = self.hello_started.take() {
            let m = crate::metrics::get();
            m.hello_seconds.since(started);
            m.hello_ops.observe(m.catchup_ops_sent.load(Relaxed).saturating_sub(self.sent_before));
        }
    }

    /// The attempt bound was reached: tell the device to reconnect (it keeps its cursors, so this
    /// costs no progress) and give the lane to the next catch-up.
    fn give_up(&mut self, queue: &queue::Queue) -> SocketStep {
        let message = "catch-up kept restarting; reconnect and try again".into();
        send(queue, Frame::Error { code: "catchup_restarting".into(), message });
        self.catchup = None;
        self.hello_started = None;
        SocketStep::Close
    }
}

async fn run_socket(s: AppState, socket: WebSocket, unsigned: Unsigned) {
    use futures_util::{SinkExt, StreamExt};
    let limits = s.cfg.security.sync_limits();
    // every frame the device sends takes one from its budget (OPS.md §9)
    let mut budget = crate::ratelimit::Bucket::full(limits.frame_burst, std::time::Instant::now());
    let (mut sink, mut stream) = socket.split();
    // Bounded in accounted bytes and ops (queue.rs): a slow device is closed, never waited for.
    let (queue, mut rx) = queue::Queue::new(s.cfg.server.sync_queue_bytes, s.cfg.server.sync_queue_ops);
    let queue_id = {
        let mut queues = s.queues.lock().unwrap_or_else(|e| e.into_inner());
        let id = queues.keys().max().map_or(0, |m| m + 1);
        queues.insert(id, queue.clone());
        id
    };
    let gone = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut session = SocketSession::new(unsigned, gone.clone());
    let writer = {
        let counters = queue.counters();
        let gone = gone.clone();
        tokio::spawn(async move {
            while let Some(queued) = rx.recv().await {
                // what is still waiting behind this item, sampled as before
                let waiting = rx.len();
                crate::metrics::get().queue_seen(waiting);
                let (item, written) = queued.take(&counters);
                let sent = match item {
                    Outgoing::Paged(prefix) => prefix.deliver(&mut sink).await.is_ok(),
                    item => match serde_json::to_string(&item) {
                        Ok(text) => sink.send(Message::Text(text.into())).await.is_ok(),
                        Err(_) => true,
                    },
                };
                written();
                if !sent {
                    gone.store(true, Relaxed);
                    break;
                }
            }
            // Whatever is still queued belongs to nobody now (the client went away, or a send
            // failed). Release its counts: a socket waiting in `Drain` watches them, and without
            // this it could wait for ever for an item no writer will ever take (Ha2/Hb4).
            while let Ok(queued) = rx.try_recv() {
                queued.discard(&counters);
            }
            sink
        })
    };

    // Frames that arrive while this socket waits for a work lane are kept (in order) for the next
    // turns; dropping one would lose a pipelined push and its ack. They are bounded (A6/4b): each
    // one is charged from the same frame budget as a frame read at once, and the kept frames are
    // capped in count and bytes, so a client cannot accumulate memory while its work waits for a
    // lane — not before its Hello, and not while a pull or catch-up holds the only catch-up lane.
    const BUFFERED_FRAMES: usize = 8;
    const BUFFERED_BYTES: usize = 4 << 20;
    let mut buffered: std::collections::VecDeque<Message> = std::collections::VecDeque::new();
    let mut buffered_bytes = 0usize;
    // A catch-up asks for another segment with `Again`; that runs before any buffered frame, so
    // nothing a client pipelined (a push and its ack) can overtake the Welcome.
    let mut resume = false;
    loop {
        let frame: Option<Frame> = if resume {
            resume = false;
            None
        } else {
            // on a public server anyone can open a socket: one that hasn't signed in with a Hello
            // within HELLO_WITHIN is closed rather than held open
            let mut from_buffer = false;
            let next = if let Some(msg) = buffered.pop_front() {
                if let Message::Text(text) = &msg {
                    buffered_bytes = buffered_bytes.saturating_sub(text.len());
                }
                from_buffer = true;
                Some(Ok(msg))
            } else if session.me.is_none() {
                match tokio::time::timeout(HELLO_WITHIN, stream.next()).await {
                    Ok(n) => n,
                    Err(_) => break,
                }
            } else {
                tokio::select! {
                    n = stream.next() => n,
                    // a newer tab of this browser said hello (D-481): this one no longer syncs
                    () = session.tab.stale.notified() => {
                        send(&queue, Frame::Error { code: STALE_TAB.into(), message: STALE_TAB_MESSAGE.into() });
                        break;
                    }
                    // a newer socket of this account went over its limit: this one is the oldest
                    // (or its account was sealed and its device is below the gate)
                    () = session.close.notified() => {
                        send(&queue, session.close.frame());
                        break;
                    }
                    // too far behind to catch up live: say so, close, and let the paged path do it
                    () = queue.overflow() => {
                        close_slow(&s, session.me.as_ref().map(|m| m.device_id.as_str()), &queue);
                        tracing::info!("closing a sync socket that went past its queue bound");
                        break;
                    }
                }
            };
            let Some(Ok(msg)) = next else { break };
            if matches!(msg, Message::Close(_)) {
                break;
            }
            // A frame kept while a work item was pending was charged when it arrived (A6/4b); one
            // read here is charged now.
            if !from_buffer
                && limits.frames_per_second > 0.0
                && budget.take(limits.frame_burst, limits.frames_per_second, std::time::Instant::now()).is_err()
            {
                send(
                    &queue,
                    Frame::Error { code: "rate_limited".into(), message: "too many frames; slow down".into() },
                );
                break;
            }
            let Message::Text(text) = msg else { continue };
            let text = text.to_string();
            if serde_json::from_str::<serde_json::Value>(&text).ok().is_some_and(|v| v["t"] == "typing") {
                if let Some(sess) = &session.me {
                    let device = sess.device_id.clone();
                    let sender = queue.clone();
                    // Typing work is dropped, not run, for a socket that has gone or overflowed
                    // (A2): it is a database round trip nobody is waiting for. It runs as a
                    // dispatched task so a close, a disconnect, an overflow or an eviction stops it
                    // instead of being queued behind it while it waits for a lane (Hb2).
                    let live = gone.clone();
                    let is_closed = queue.clone();
                    let state = s.clone();
                    let mut task = tokio::spawn(async move {
                        state
                            .db_task_while(
                                Class::Other,
                                WorkLane::Read,
                                move || !live.load(Acquire) && !is_closed.closed(),
                                move |s| {
                                    #[cfg(test)]
                                    test_hooks::TYPING_RAN.fetch_add(1, Relaxed);
                                    let conn = s.db.read(crate::metrics::current_class());
                                    let mut peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
                                    if auth::device_active(&conn, &device)
                                        && peers.get(&device).is_some_and(|p| p.queue.same_channel(&sender))
                                        && let Ok(frame) = serde_json::from_str::<typing::Input>(&text)
                                    {
                                        typing::receive(
                                            &conn,
                                            &mut peers.by_device,
                                            &device,
                                            frame,
                                            now_ms(),
                                            &mut s.typing_starts.lock().unwrap_or_else(|e| e.into_inner()),
                                        );
                                    }
                                },
                            )
                            .await
                    });
                    let watcher = queue.clone();
                    let close = session.close.clone();
                    loop {
                        tokio::select! {
                            joined = &mut task => {
                                let _ = joined;
                                break;
                            }
                            next = stream.next() => match next {
                                Some(Ok(ref msg @ Message::Text(ref text))) => {
                                    if limits.frames_per_second > 0.0
                                        && budget
                                            .take(
                                                limits.frame_burst,
                                                limits.frames_per_second,
                                                std::time::Instant::now(),
                                            )
                                            .is_err()
                                    {
                                        send(
                                            &queue,
                                            Frame::Error {
                                                code: "rate_limited".into(),
                                                message: "too many frames; slow down".into(),
                                            },
                                        );
                                        gone.store(true, Relaxed);
                                        task.abort();
                                        break;
                                    }
                                    buffered_bytes += text.len();
                                    buffered.push_back(msg.clone());
                                    if buffered.len() > BUFFERED_FRAMES || buffered_bytes > BUFFERED_BYTES {
                                        send(
                                            &queue,
                                            Frame::Error {
                                                code: "rate_limited".into(),
                                                message: "too many frames sent while the socket was busy".into(),
                                            },
                                        );
                                        gone.store(true, Relaxed);
                                        task.abort();
                                        break;
                                    }
                                }
                                Some(Ok(Message::Close(_))) => {
                                    gone.store(true, Relaxed);
                                    task.abort();
                                    break;
                                }
                                Some(Ok(_)) => {}
                                _ => {
                                    gone.store(true, Relaxed);
                                    task.abort();
                                    break;
                                }
                            },
                            () = watcher.overflow() => {
                                close_slow(&s, session.me.as_ref().map(|m| m.device_id.as_str()), &watcher);
                                gone.store(true, Relaxed);
                                task.abort();
                                break;
                            }
                            () = close.notified() => {
                                watcher.closing(close.frame());
                                gone.store(true, Relaxed);
                                task.abort();
                                break;
                            }
                        }
                    }
                    if gone.load(Relaxed) {
                        break;
                    }
                }
                continue;
            }
            match serde_json::from_str::<Frame>(&text) {
                Ok(f) => Some(f),
                Err(e) => {
                    send(&queue, Frame::Error { code: "bad_request".into(), message: format!("bad frame: {e}") });
                    continue;
                }
            }
        };
        let (class, lane) = match &frame {
            None | Some(Frame::Hello { .. } | Frame::Pull { .. }) => (Class::Catchup, WorkLane::Catchup),
            Some(Frame::Push { .. }) => (Class::Ingest, WorkLane::Write),
            Some(_) => (Class::Other, WorkLane::Read),
        };
        let sender = queue.clone();
        // Cloned before the session moves into the work task below: the pending loop watches it.
        let close = session.close.clone();
        // The device's id, cloned before the session moves: an overflow while the work waits must
        // cool the device down (A5).
        let device = session.me.as_ref().map(|m| m.device_id.clone());
        // The work may wait for a lane here; a client that goes away meanwhile must not be caught
        // up for and registered afterwards. The socket stays readable while the task is queued, so
        // a close (or a dead connection) cancels it, and the task itself checks that it is still
        // wanted once it holds its lane, before any database work.
        let dispatched = {
            let state = s.clone();
            let live = gone.clone();
            let is_closed = queue.clone();
            let mut task = tokio::spawn(async move {
                state
                    .db_task_while(
                        class,
                        lane,
                        move || !live.load(Relaxed) && !is_closed.closed(),
                        move |s| {
                            let result = match frame {
                                Some(frame) => session.dispatch(&s, &sender, frame),
                                None => session.advance(&s, &sender),
                            };
                            (session, result)
                        },
                    )
                    .await
            });
            let mut done = None;
            // The socket stays readable while the work waits for a lane, and it must also notice the
            // things that make the work pointless: a clean close frame (A2 — it used to match
            // `Some(Ok(_))` and be dropped, so the task still took the lane), an overflowing queue,
            // and a newer socket of this account going over its limit.
            let watcher = queue.clone();
            loop {
                tokio::select! {
                    joined = &mut task => {
                        done = Some(joined);
                        break;
                    }
                    next = stream.next() => match next {
                        // a pipelined frame: keep it for the next turn and keep waiting
                        Some(Ok(ref msg @ Message::Text(ref text))) => {
                            if limits.frames_per_second > 0.0
                                && budget
                                    .take(
                                        limits.frame_burst,
                                        limits.frames_per_second,
                                        std::time::Instant::now(),
                                    )
                                    .is_err()
                            {
                                send(
                                    &queue,
                                    Frame::Error {
                                        code: "rate_limited".into(),
                                        message: "too many frames; slow down".into(),
                                    },
                                );
                                gone.store(true, Relaxed);
                                task.abort();
                                break;
                            }
                            buffered_bytes += text.len();
                            buffered.push_back(msg.clone());
                            if buffered.len() > BUFFERED_FRAMES || buffered_bytes > BUFFERED_BYTES {
                                // More than the socket may hold while its work waits: close it
                                // rather than keep the memory. A reconnect resumes from cursors.
                                send(
                                    &queue,
                                    Frame::Error {
                                        code: "rate_limited".into(),
                                        message: "too many frames sent while the socket was busy".into(),
                                    },
                                );
                                gone.store(true, Relaxed);
                                task.abort();
                                break;
                            }
                        }
                        Some(Ok(Message::Close(_))) => {
                            gone.store(true, Relaxed);
                            task.abort();
                            break;
                        }
                        Some(Ok(_)) => {}
                        // the client closed, or the connection is gone
                        _ => {
                            gone.store(true, Relaxed);
                            task.abort();
                            break;
                        }
                    },
                    () = watcher.overflow() => {
                        close_slow(&s, device.as_deref(), &watcher);
                        gone.store(true, Relaxed);
                        task.abort();
                        break;
                    }
                    () = close.notified() => {
                        watcher.closing(close.frame());
                        gone.store(true, Relaxed);
                        task.abort();
                        break;
                    }
                }
            }
            match done {
                Some(joined) => joined.map_err(anyhow::Error::from).and_then(|inner| inner),
                // cancelled: the teardown below still reports and closes what it can
                None => break,
            }
        };
        let (returned, result) = match dispatched {
            Ok(Some(result)) => result,
            Ok(None) => break, // it closed before the work could start
            Err(e) => {
                // Close it the way a normal end closes it: the last frames (and the close frame)
                // are flushed, rather than dropping the socket out from under the writer.
                send(&queue, super::failure::frame(&e.context("socket database task failed")));
                break;
            }
        };
        session = returned;
        match result {
            Ok(SocketStep::Continue) => {}
            Ok(SocketStep::Again) => resume = true,
            Ok(SocketStep::Drain) => {
                // Let the writer task clear what is queued before the next segment is staged: a
                // slow device then costs its own time and one segment of spool, nothing else. Wait
                // on what can change that - a release, a frame (a close or a disconnect), an
                // overflow, an eviction - and on the writer ending: a writer that goes away with
                // items still queued releases them, and a wait that only watched `progress` could
                // outlive it for ever (Ha2/Hb4).
                let mut progress = queue.progress();
                let bound = queue.max_bytes();
                let room = if bound == 0 { 0 } else { bound.saturating_sub(super::paged::MEMORY_PREFIX) };
                let close = session.close.clone();
                loop {
                    if gone.load(Relaxed) || queue.closed() {
                        break;
                    }
                    if queue.paged_outstanding() == 0 && queue.queued_bytes() <= room {
                        break;
                    }
                    tokio::select! {
                        changed = progress.changed() => {
                            if changed.is_err() {
                                break;
                            }
                        }
                        next = stream.next() => match next {
                            Some(Ok(ref msg @ Message::Text(ref text))) => {
                                if limits.frames_per_second > 0.0
                                    && budget
                                        .take(limits.frame_burst, limits.frames_per_second, std::time::Instant::now())
                                        .is_err()
                                {
                                    send(
                                        &queue,
                                        Frame::Error {
                                            code: "rate_limited".into(),
                                            message: "too many frames; slow down".into(),
                                        },
                                    );
                                    gone.store(true, Relaxed);
                                    break;
                                }
                                buffered_bytes += text.len();
                                buffered.push_back(msg.clone());
                                if buffered.len() > BUFFERED_FRAMES || buffered_bytes > BUFFERED_BYTES {
                                    send(
                                        &queue,
                                        Frame::Error {
                                            code: "rate_limited".into(),
                                            message: "too many frames sent while the socket was busy".into(),
                                        },
                                    );
                                    gone.store(true, Relaxed);
                                    break;
                                }
                            }
                            Some(Ok(Message::Close(_))) => {
                                gone.store(true, Relaxed);
                                break;
                            }
                            Some(Ok(_)) => {}
                            _ => {
                                gone.store(true, Relaxed);
                                break;
                            }
                        },
                        () = queue.overflow() => {
                            close_slow(&s, session.me.as_ref().map(|m| m.device_id.as_str()), &queue);
                            gone.store(true, Relaxed);
                            break;
                        }
                        () = close.notified() => {
                            queue.closing(close.frame());
                            gone.store(true, Relaxed);
                            break;
                        }
                    }
                }
                if gone.load(Relaxed) {
                    break;
                }
                resume = true;
            }
            Ok(SocketStep::WaitSpool) => {
                // Every spool permit is held by a prefix still being delivered. Wait for one here,
                // outside the catch-up lane and the workers, and stop waiting the moment the socket
                // stops mattering (a close, a disconnect, an overflow, an eviction) — the same
                // watchers as the dispatch loop above.
                let slots = s.spools.slots();
                let mut acquire = std::pin::pin!(slots.acquire_owned());
                let close = session.close.clone();
                loop {
                    tokio::select! {
                        permit = &mut acquire => {
                            if let Ok(permit) = permit {
                                session.spool = Some(super::paged::SpoolPermit::new(permit, s.spools.clone()));
                                resume = true;
                            }
                            break;
                        }
                        next = stream.next() => match next {
                            Some(Ok(ref msg @ Message::Text(ref text))) => {
                                if limits.frames_per_second > 0.0
                                    && budget
                                        .take(limits.frame_burst, limits.frames_per_second, std::time::Instant::now())
                                        .is_err()
                                {
                                    send(
                                        &queue,
                                        Frame::Error {
                                            code: "rate_limited".into(),
                                            message: "too many frames; slow down".into(),
                                        },
                                    );
                                    gone.store(true, Relaxed);
                                    break;
                                }
                                buffered_bytes += text.len();
                                buffered.push_back(msg.clone());
                                if buffered.len() > BUFFERED_FRAMES || buffered_bytes > BUFFERED_BYTES {
                                    send(
                                        &queue,
                                        Frame::Error {
                                            code: "rate_limited".into(),
                                            message: "too many frames sent while the socket was busy".into(),
                                        },
                                    );
                                    gone.store(true, Relaxed);
                                    break;
                                }
                            }
                            Some(Ok(Message::Close(_))) => {
                                gone.store(true, Relaxed);
                                break;
                            }
                            Some(Ok(_)) => {}
                            _ => {
                                gone.store(true, Relaxed);
                                break;
                            }
                        },
                        () = queue.overflow() => {
                            close_slow(&s, session.me.as_ref().map(|m| m.device_id.as_str()), &queue);
                            gone.store(true, Relaxed);
                            break;
                        }
                        () = close.notified() => {
                            queue.closing(close.frame());
                            gone.store(true, Relaxed);
                            break;
                        }
                    }
                }
                if gone.load(Relaxed) {
                    break;
                }
            }
            Ok(SocketStep::Close) => break,
            Err(e) => {
                // A busy database is a retry (`busy`, D-519); anything else is `internal`.
                send(&queue, super::failure::frame(&e));
                break;
            }
        }
    }
    gone.store(true, Relaxed);
    disconnect_socket(&s, &queue).await;
    drop(queue);
    s.queues.lock().unwrap_or_else(|e| e.into_inner()).remove(&queue_id);
    // A device that reads is told politely and given a moment to read the last frames; one that
    // does not is dropped, which is what its reconnect handles anyway.
    let mut writer = writer;
    if let Ok(Ok(mut sink)) = tokio::time::timeout(CLOSE_WITHIN, &mut writer).await {
        // Close politely and read until the client closes too: dropping a socket with unread
        // data resets it (Windows), and the client loses the error frame that says why.
        let _ = sink.send(Message::Close(None)).await;
        let drain = async { while let Some(Ok(_)) = stream.next().await {} };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), drain).await;
    } else {
        writer.abort();
    }
}

async fn disconnect_socket(s: &AppState, queue: &queue::Queue) {
    let sender = queue.clone();
    let _ = s
        .db_task(Class::Other, WorkLane::Read, move |s| {
            let conn = s.db.read(Class::Other);
            let mut peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
            let ids: Vec<String> = peers
                .by_device
                .iter()
                .filter(|(_, p)| p.queue.same_channel(&sender))
                .map(|(id, _)| id.clone())
                .collect();
            for id in ids {
                typing::disconnect(&conn, &mut peers.by_device, &id, now_ms());
                peers.remove(&id);
            }
        })
        .await;
}

/// What a `hello` says about the device's state.
struct HelloIn {
    epoch: Option<String>,
    cursors: BTreeMap<String, i64>,
    clock: chorus_core::sync::ClockReading,
    outbox: usize,
    window: Option<i64>,
    /// A web tab's lock generation (D-481).
    fence: Option<u64>,
    /// What the device's core states (`hello.caps`, ENCRYPTION §9.1), of what this server knows
    /// (`accounts::known_caps`).
    caps: Vec<String>,
}

fn hello_start(
    s: &AppState,
    queue: &queue::Queue,
    token: &str,
    h: &HelloIn,
    gone: &std::sync::atomic::AtomicBool,
) -> Result<HelloStart, AuthError> {
    let started = std::time::Instant::now();
    let now = now_ms();
    let offset = now - h.clock.wall;
    let conn = s.db.write(Class::Catchup);
    let who = auth::authenticate(&conn, token, now, s.session_ttl())?;
    // An older web tab of this browser than one that already said hello (D-481): refused before
    // anything else, and never shown to the person (the tab steps down and builds again).
    if let Some(fence) = h.fence
        && !fence_admit(s, &who.device_id, fence)
    {
        drop(conn);
        return Ok(HelloStart::Refused { code: STALE_TAB, message: STALE_TAB_MESSAGE.into() });
    }
    // A device closed for not keeping up waits its cooldown out before another catch-up is
    // admitted (A5): its reconnect must not take the one Catch-up lane straight away. The check is
    // here, before the scopes, the digest and any session, and it costs only the authentication.
    if let Some(left) = cooldown_left(s, &who.device_id) {
        drop(conn);
        return Ok(HelloStart::Refused { code: "slow_consumer", message: cooldown_message(left) });
    }
    // D-167: the account may not write while suspended, and the socket says so once - the device
    // has authenticated, so this tells only the account itself. `upgrade_required` (ENCRYPTION
    // §9.1, D-487; IDENTITY §11.2): the device states less than its account needs; it wins over a
    // suspension. Only a missing seal capability withholds anything (`gated`): a device below its
    // identity level receives every op.
    let suspended = crate::accounts::suspended(&conn, &who.account_id)?;
    let gate = crate::accounts::gate_of(&conn, &who.account_id, &h.caps)?;
    let gated = gate == crate::accounts::Gate::Seal;
    let read_only =
        chorus_core::sync::read_only_value(gate != crate::accounts::Gate::Met, suspended).map(str::to_string);
    // D-536 / SYNC §6.2: the sorted exact names this release enables, acknowledged in both welcomes.
    let enabled_caps = chorus_core::sync::release_enabled_caps();
    // the device's latest caps, which its REST writes are judged by (`accounts::device_caps`)
    conn.execute(
        "UPDATE device SET clock_offset_ms = ?2, caps = ?3 WHERE id = ?1",
        rusqlite::params![who.device_id, offset, serde_json::to_string(&h.caps).map_err(anyhow::Error::from)?],
    )?;
    let scopes = ingest::scopes_of(&conn, &who.account_id)?;
    let max_seq: BTreeMap<String, i64> =
        scopes.iter().map(|sc| Ok((sc.clone(), oplog::max_seq(&conn, sc)?))).collect::<anyhow::Result<_>>()?;
    let server_epoch = s.epoch(&conn);
    let session = ingest::Session {
        caps: h.caps.clone(),
        account_id: who.account_id.clone(),
        device_id: who.device_id.clone(),
        sample: ClockSample {
            server_time: now,
            mono: h.clock.mono,
            boot_id: h.clock.boot_id.clone(),
            offset_ms: offset,
        },
    };
    // Tests only: hold the hello here so a test can close the socket first (Hb3).
    #[cfg(test)]
    if let Some(gate) = test_hooks::held(&test_hooks::HOLD_HELLO, token) {
        gate.wait();
    }
    // The client may have gone while this ran on the blocking thread. Say nothing and take no
    // `Signed` slot: a slot here can evict a healthy socket of the same account (Hb3). The caller
    // checks the same flag again before taking the slot.
    if gone.load(Acquire) {
        return Ok(HelloStart::Ready { session, gated, catchup: None });
    }
    // A restore hello (the epoch moved), or cursors past what the log has, only asks for
    // reconciliation: its subsequent Pulls carry the history. Only scopes the account still holds
    // count: a cursor left over from a scope it lost is not a cursor past the log (d2b item 3).
    if h.epoch.as_ref().is_some_and(|e| *e != server_epoch)
        || h.cursors.iter().filter(|(sc, _)| scopes.contains(sc)).any(|(sc, c)| *c > *max_seq.get(sc).unwrap_or(&0))
    {
        send(
            queue,
            Frame::Welcome {
                server_time: now,
                epoch: server_epoch,
                account_id: who.account_id.clone(),
                offset_ms: offset,
                scopes: scopes.clone(),
                max_seq,
                reconcile: true,
                core_min: "0.1.0".into(),
                read_only: read_only.clone(),
                enabled_caps: enabled_caps.clone(),
            },
        );
        register(s, &conn, queue, &who.account_id, &who.device_id, scopes, h.window, h.caps.clone(), gone);
        drop(conn);
        let m = crate::metrics::get();
        m.hello_seconds.since(started);
        m.hello_ops.observe(0);
        return Ok(HelloStart::Ready { session, gated, catchup: None });
    }
    // `Welcome` goes first, before any page: the client's epoch and scope handling runs, and the
    // device is not a peer until the handoff, so no live frame can interleave with its pages.
    send(
        queue,
        Frame::Welcome {
            server_time: now,
            epoch: server_epoch.clone(),
            account_id: who.account_id.clone(),
            offset_ms: offset,
            scopes: scopes.clone(),
            max_seq,
            reconcile: false,
            core_min: "0.1.0".into(),
            read_only: read_only.clone(),
            enabled_caps: enabled_caps.clone(),
        },
    );
    if let Err(e) = crate::reconcile::hello(&conn, &who.device_id, h.outbox, now) {
        tracing::warn!(error = %e, "can't note a reconciled device");
    }
    drop(conn);
    let mut catchup =
        super::paged::Catchup::new(&who.account_id, h.window, None, h.cursors.clone(), scopes, &server_epoch);
    catchup.gated = gated;
    catchup.caps = session.caps.clone();
    Ok(HelloStart::Ready { session, gated, catchup: Some(catchup) })
}
/// What `hello_start` decided: sign the socket in with its catch-up, or refuse it before any
/// session exists - a device still cooling down after a slow-consumer close (A5).
#[allow(clippy::large_enum_variant)] // one value per hello; boxing the catch-up would only add indirection
enum HelloStart {
    /// `gated`: the device lacks a seal capability its account needs (`accounts::Gate::Seal`), so
    /// the welcome said `upgrade_required` and ops holding envelopes are left out.
    Ready {
        session: ingest::Session,
        gated: bool,
        catchup: Option<super::paged::Catchup>,
    },
    Refused {
        code: &'static str,
        message: String,
    },
}

#[allow(clippy::too_many_arguments)] // the registration is exactly this: socket, device, scopes
pub(super) fn register(
    s: &AppState,
    conn: &Connection,
    queue: &queue::Queue,
    account: &str,
    device: &str,
    scopes: Vec<String>,
    window: Option<i64>,
    caps: Vec<String>,
    gone: &std::sync::atomic::AtomicBool,
) {
    // The prefix/tail is already queued. Still under the writer, register before any live push.
    let mut peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
    // A socket that has gone must not become a peer: teardown sets `gone` before it looks for a
    // registration, and the check is under the same lock, so either this returns and teardown has
    // nothing to remove, or the insert wins and teardown removes it (A1/4d).
    if gone.load(Acquire) {
        return;
    }
    typing::disconnect(conn, &mut peers.by_device, device, now_ms());
    peers.insert(
        device.into(),
        Peer {
            account: account.into(),
            scopes: scopes.into_iter().collect(),
            paused: BTreeSet::new(),
            window,
            caps,
            typing: typing::DeviceTyping::default(),
            queue: queue.clone(),
        },
    );
}

/// Start a pull: check the device and its access to the one scope, pause that scope and stage it on
/// later segments. `None` means there is nothing to send (the scope is not the account's any more).
fn pull_start(
    s: &AppState,
    queue: &queue::Queue,
    sess: &ingest::Session,
    scope: &str,
    after: i64,
    window: Option<i64>,
) -> anyhow::Result<Option<super::paged::Catchup>> {
    let conn = s.db.write(Class::Catchup);
    if !auth::device_active(&conn, &sess.device_id) {
        send(queue, Frame::Error { code: "unauthenticated".into(), message: "this device was signed out".into() });
        return Ok(None);
    }
    if !ingest::can_access(&conn, &sess.account_id, scope)? {
        return Ok(None);
    }
    let mut peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
    match peers.get_mut(&sess.device_id) {
        // A device that is still catching up is not a peer yet: its pull has nothing to send, and
        // the next `caught` or `scope` frame asks again (a pull is never sent on its own).
        None => {
            drop(peers);
            drop(conn);
            return Ok(None);
        }
        Some(peer) if !peer.queue.same_channel(queue) => {
            drop(peers);
            drop(conn);
            anyhow::bail!("socket was replaced");
        }
        Some(peer) => {
            peer.paused.insert(scope.to_string());
        }
    }
    drop(peers);
    let epoch = s.epoch(&conn);
    let gated = crate::accounts::gate_of(&conn, &sess.account_id, &sess.caps)? == crate::accounts::Gate::Seal;
    drop(conn);
    let mut catchup = super::paged::Catchup::new(
        &sess.account_id,
        window,
        Some(scope),
        BTreeMap::from([(scope.to_string(), after)]),
        vec![scope.to_string()],
        &epoch,
    );
    catchup.gated = gated;
    catchup.caps = sess.caps.clone();
    Ok(Some(catchup))
}
fn push(
    s: &AppState,
    queue: &queue::Queue,
    sess: &ingest::Session,
    batch: String,
    ops: Vec<Op>,
    restore: bool,
    fence: Option<u64>,
) -> anyhow::Result<SocketStep> {
    #[cfg(test)]
    if let Some(gate) = test_hooks::held(&test_hooks::HOLD_PUSH, &batch) {
        gate.wait();
    }
    // Keep the writer through commit and fan-out. Hello publishes its generation under the
    // same writer, and fence_current releases the socket lock as soon as it reads the generation.
    let fenced_writer = fence.map(|_| s.db.write(Class::Ingest));
    if let Some(said) = fence
        && !fence_current(s, &sess.device_id, said)
    {
        send(queue, Frame::Error { code: STALE_TAB.into(), message: STALE_TAB_MESSAGE.into() });
        return Ok(SocketStep::Close);
    }
    // Cooldown holds the batch with a retryable answer (A5). Unfenced devices can skip the
    // writer on this path.
    if let Some(left) = cooldown_left(s, &sess.device_id) {
        let message = cooldown_message(left);
        let results = ops
            .iter()
            .map(|o| chorus_core::sync::AckResult::later(o.id.clone(), "rate_limited", message.clone(), left))
            .collect();
        send(queue, Frame::Ack { batch, results });
        return Ok(SocketStep::Continue);
    }
    let now = now_ms();
    let mut conn = fenced_writer.unwrap_or_else(|| s.db.write(Class::Ingest));
    if !auth::device_active(&conn, &sess.device_id) {
        send(queue, Frame::Error { code: "unauthenticated".into(), message: "this device was signed out".into() });
        return Ok(SocketStep::Continue);
    }
    // A batch larger than an honest client sends is refused before any work: the client's own
    // limit is `BATCH_OPS` (500), so `MAX_PUSH_OPS` (four times it) only catches abuse. An 8 MiB
    // frame of tiny ops would otherwise be unbounded work under the writer and, in fan-out, one
    // huge frame per empty device queue (A4).
    const MAX_PUSH_OPS: usize = 4 * chorus_core::sync::BATCH_OPS;
    if ops.len() > MAX_PUSH_OPS {
        let message = format!("at most {MAX_PUSH_OPS} ops per batch; send them in smaller batches");
        let results = ops
            .iter()
            .map(|o| chorus_core::sync::AckResult::later(o.id.clone(), "rate_limited", message.clone(), 5_000))
            .collect();
        send(queue, Frame::Ack { batch, results });
        return Ok(SocketStep::Continue);
    }
    let batch_started = std::time::Instant::now();
    let t = conn.transaction()?;
    let mut results = Vec::with_capacity(ops.len());
    let mut fresh: Vec<ingest::Accepted> = Vec::new();
    // Creating ops this batch has just answered `later` (they are not stored):
    // `(table, entity id, code, retry ms)`.
    // A later op in the same batch that depends on one of them would be judged against a log the
    // parent is not in yet and refused for good ("no such message"), which the client then drops —
    // while the parent is accepted after the hold. It is answered the same way instead (SYNC §6.5).
    // Only creating ops (`op::creates`) enter `held`: a retryable hold on a non-creating op such as
    // `poll.nudge` (`nudge_cooldown`) must never hold other ops on that existing entity.
    let mut held: Held = Vec::new();
    let mut ops = ops.into_iter().peekable();
    while let Some(o) = ops.next() {
        if restore || o.unit.is_empty() {
            let (r, new) = accept_held(&t, sess, o, now, restore, &mut held, true)?;
            results.push(r);
            fresh.extend(new);
            continue;
        }
        // A unit (SYNC §6.5): the ops after it naming the same unit, taken all or none.
        let mut run = vec![o];
        while let Some(next) = ops.next_if(|n| n.unit == run[0].unit) {
            run.push(next);
        }
        let (rs, new, outcomes) = accept_unit(&t, sess, run, now, &mut held)?;
        // counted once, by the unit's final answers (Astra d547 r2)
        for o in &outcomes {
            o.count();
        }
        results.extend(rs);
        fresh.extend(new);
    }
    t.commit()?;
    crate::metrics::get().ingest_batch_seconds.since(batch_started);
    send(queue, Frame::Ack { batch, results });
    let fanned = if fresh.is_empty() { Ok(()) } else { fan_out(s, &conn, &fresh, Some(&sess.device_id)) };
    // An account this batch sealed (ENCRYPTION §9.1): close its sockets below the gate, after the
    // batch's own frames (which the fan-out filtered by the new needs), whatever became of them.
    let sealed: BTreeSet<&str> =
        fresh.iter().filter(|a| a.op.kind == "key.root").filter_map(|a| a.op.scope.strip_prefix("account:")).collect();
    for account in sealed {
        close_below_gate(s, account, &crate::accounts::needs(&conn, account)?);
    }
    fanned?;
    Ok(SocketStep::Continue)
}

/// Creating ops a batch has answered `later` (not stored): `(table, entity id, code, retry ms)`.
type Held = Vec<(&'static str, String, String, i64)>;

/// One op of a push, held when it names what an earlier op of the batch was held on (SYNC §6.5).
fn accept_held(
    t: &Connection,
    sess: &ingest::Session,
    o: Op,
    now: i64,
    restore: bool,
    held: &mut Held,
    count: bool,
) -> anyhow::Result<(chorus_core::sync::AckResult, Option<ingest::Accepted>)> {
    // a unit (D-547) is how a device sent it: never stored or sent on, a restore re-push included
    // (Helium r2 H2)
    let mut o = o;
    o.unit.clear();
    if !held.is_empty() {
        let op_deps = chorus_core::sync::deps(&o);
        if let Some((code, wait)) = held
            .iter()
            .find(|(table, entity, _, _)| op_deps.iter().any(|d| d.id == *entity && d.matches_table(table)))
            .map(|(_, _, code, wait)| (code.clone(), *wait))
        {
            let message = format!("{} names an entity this batch is still waiting for", o.kind);
            // A dependent that itself creates an entity is a parent to the ops after it, so hold
            // them on it too (ACCESS §3.1, I-D3c): an offline `[M1, T1, M3]` batch answers `M3`
            // the same way instead of judging it against a log without `T1` and refusing it for
            // good, and a retry while `M1` is still uploading holds the whole chain.
            if let Some((table, entity)) = held_entity(&o)
                && !held.iter().any(|(t, e, _, _)| *t == table && *e == entity)
            {
                held.push((table, entity, code.clone(), wait));
            }
            return Ok((chorus_core::sync::AckResult::later(o.id, &code, message, wait), None));
        }
    }
    let held_info = held_entity(&o);
    let (r, new) = if count {
        ingest::accept(t, sess, o, now, restore)?
    } else {
        ingest::accept_uncounted(t, sess, o, now, restore)?
    };
    if let Some(error) = &r.error
        && error.retry
        && let Some((table, entity)) = held_info
        && !held.iter().any(|(t, e, _, _)| *t == table && *e == entity)
    {
        held.push((table, entity, error.code.clone(), error.retry_after_ms.unwrap_or(30_000)));
    }
    Ok((r, new))
}

/// A unit `chorus_core::sync::unit_answers` refused: carried out of `db::savepoint` as an error so
/// the savepoint rolls the whole unit back, then answered as these acks.
#[derive(Debug)]
struct UnitRefused(Vec<chorus_core::sync::AckResult>);

impl std::fmt::Display for UnitRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the unit was refused")
    }
}

impl std::error::Error for UnitRefused {}

/// The ops of one unit (SYNC §6.5, `Op::unit`), taken all or none: each is judged in order inside a
/// savepoint (a later one sees what an earlier one stored); if any is refused or held, the savepoint
/// is rolled back and every op of the unit gets that answer — refused for good, or held for the
/// same wait, so the device sends them again together. A unit that did not arrive whole (an op of
/// it neither in this run nor stored already) is refused: never half of a change. What is stored
/// and sent on carries no unit.
fn accept_unit(
    t: &Connection,
    sess: &ingest::Session,
    run: Vec<Op>,
    now: i64,
    held: &mut Held,
) -> anyhow::Result<(Vec<chorus_core::sync::AckResult>, Vec<ingest::Accepted>, Vec<ingest::Outcome>)> {
    use ingest::Outcome;
    // the shape, then whether it arrived whole: the one check, the reference server's too (D-443);
    // only this account's own ops complete its unit (Helium r2 M5, H1)
    let stored = |id: &str| {
        t.query_row(
            "SELECT EXISTS(SELECT 1 FROM op WHERE id = ?1 AND account_id = ?2)",
            [id, sess.account_id.as_str()],
            |r| r.get::<_, bool>(0),
        )
    };
    if let Some(refused) = chorus_core::sync::unit_refusal(&run, stored)? {
        let outcomes = refused.iter().map(|r| Outcome::of(r, false)).collect();
        return Ok((refused, Vec::new(), outcomes));
    }
    let creates: Vec<(&'static str, String)> = run.iter().filter_map(held_entity).collect();
    let held_before = held.len();
    // one savepoint for the whole unit, through the one place a write transaction begins (D-519):
    // a refused unit leaves as an error, so `db::savepoint` rolls all of it back
    let decided = crate::db::savepoint(t, "push_unit", || {
        let mut results = Vec::with_capacity(run.len());
        let mut fresh = Vec::new();
        // stored before this push: a rollback cannot take them back, so they keep their answer (Astra
        // d547 M5)
        let mut before = BTreeSet::new();
        for o in run {
            // counted once, by the final answer, below
            let (r, new) = accept_held(t, sess, o, now, false, held, false)?;
            if r.error.is_none() && new.is_none() {
                before.insert(r.id.clone());
            }
            results.push(r);
            fresh.extend(new);
        }
        // one answer for the whole unit, decided where the reference server decides it (D-443)
        match chorus_core::sync::unit_answers(results, &before) {
            Ok(results) => Ok((results, fresh)),
            Err(answers) => Err(anyhow::Error::new(UnitRefused(answers))),
        }
    });
    let answers = match decided {
        Ok((results, fresh)) => {
            let taken: BTreeSet<&str> = fresh.iter().map(|a| a.op.id.as_str()).collect();
            let outcomes = results.iter().map(|r| Outcome::of(r, taken.contains(r.id.as_str()))).collect();
            return Ok((results, fresh, outcomes));
        }
        Err(e) => match e.downcast::<UnitRefused>() {
            Ok(UnitRefused(answers)) => answers,
            Err(e) => {
                // nothing of it was kept (nothing of it was counted either)
                held.truncate(held_before);
                return Err(e);
            }
        },
    };
    // nothing of it was kept: the holds its ops added go too
    held.truncate(held_before);
    if let Some(e) = answers.iter().filter_map(|r| r.error.as_ref()).find(|e| e.retry) {
        // nothing of it is stored: what it would create is held, for the ops after it in the batch
        let wait = e.retry_after_ms.unwrap_or(30_000);
        for (table, entity) in creates {
            if !held.iter().any(|(t, e, _, _)| *t == table && *e == entity) {
                held.push((table, entity, chorus_core::sync::UNIT_WAITING.to_string(), wait));
            }
        }
    }
    let outcomes = answers.iter().map(|r| Outcome::of(r, false)).collect();
    Ok((answers, Vec::new(), outcomes))
}

/// The `(table, entity)` a creating op would make, for holding later dependents in the same batch
/// (ACCESS §3.1, SYNC §6.5): `sync::stored_dep`, the one answer to "which entity does this op
/// create" (D-443), restricted to `op::creates` — a hold on an updated row never blocks other ops.
fn held_entity(o: &Op) -> Option<(&'static str, String)> {
    let dep = chorus_core::sync::stored_dep(o)?;
    Some((dep.table, dep.id))
}

fn emit_live_events(s: &AppState, conn: &Connection, fresh: &[Op]) {
    // the owner's live stream: one front event per account that just changed
    let changed: BTreeSet<&str> = fresh
        .iter()
        .filter(|o| o.kind.starts_with("front."))
        .filter_map(|o| o.scope.strip_prefix("account:"))
        .collect();
    for account in changed {
        if s.events.receiver_count() > 0
            && let Ok(v) = crate::api_data::current_front(conn, &crate::api_data::Principal::owner(account))
        {
            let event = json!({"type": "front", "at": now_ms(), "front": v["front"], "since": v["since"]});
            let _ = s.events.send((account.to_string(), event));
        }
    }
    // and each of its own new messages (API.md §6), as its author sees them
    if s.events.receiver_count() > 0 {
        for o in fresh.iter().filter(|o| matches!(o.kind.as_str(), "message.send" | "message.forward")) {
            let (Some(author), Some(id)) = (o.account_id.as_deref(), o.entity()) else { continue };
            let owner = crate::api_data::Principal::owner(author);
            if let Ok(Some(mut m)) = crate::messages::one(conn, &owner, id) {
                m["type"] = json!("message");
                m["at"] = m["occurred_at"].clone();
                m["channel"] = conn
                    .query_row(
                        "SELECT name FROM channel WHERE id = ?1",
                        [m["channel_id"].as_str().unwrap_or("")],
                        |r| r.get::<_, Option<String>>(0),
                    )
                    .ok()
                    .flatten()
                    .map_or(serde_json::Value::Null, |n| json!(n));
                let _ = s.events.send((author.to_string(), m));
            }
        }
    }
}

/// Send freshly accepted ops to every connected device that reads their scope (and tell devices
/// whose scopes changed). Call it while still holding the db lock so per-connection order matches
/// seq order. `skip` is the pushing device: it retains its inputs, but still needs derived ops.
pub(crate) fn fan_out(
    s: &AppState,
    conn: &Connection,
    accepted: &[ingest::Accepted],
    skip: Option<&str>,
) -> anyhow::Result<()> {
    let started = std::time::Instant::now();
    let fresh: Vec<Op> = accepted.iter().flat_map(|a| std::iter::once(&a.op).chain(&a.derived)).cloned().collect();
    let fresh = fresh.as_slice();
    emit_live_events(s, conn, fresh);
    match crate::webhooks::deliveries_for(conn, fresh, now_ms()) {
        Ok(ds) => ds.into_iter().for_each(|d| {
            let _ = s.hooks.send(d);
        }),
        Err(e) => tracing::error!(error = %e, "webhooks: can't build deliveries"),
    }
    let mut deliver: BTreeMap<i64, Op> = fresh.iter().filter_map(|o| o.seq.map(|seq| (seq, o.clone()))).collect();
    for o in fresh {
        for earlier in crate::access::read::backfill_for_public_send(conn, o)? {
            if let Some(seq) = earlier.seq {
                deliver.entry(seq).or_insert(earlier);
            }
        }
    }
    // What one queued op may cost, computed once per batch: its serialized length **counted at
    // what it keeps in memory**. A parsed `Op` (its Strings and its `serde_json::Value` payload
    // tree) is two to three times its JSON text; charging only the text undercounted a stalled
    // queue by that factor (A4). Serializing per device would be wasteful, so this is once per op.
    let weights: BTreeMap<i64, usize> = deliver
        .iter()
        .map(|(seq, o)| (*seq, serde_json::to_string(o).map_or(256, |text| 2 * text.len() + 256)))
        .collect();
    // ops that change who may view which channel (perms.rs): connected devices get the scope's
    // digest again, and one that gained or lost a channel repairs by re-pulling (SYNC.md §4.2).
    // Only a permission that names `view`/`history` can have moved a predicate (D8's audit).
    let rechecked: BTreeSet<&str> =
        fresh.iter().filter(|o| crate::digests::rechecking(o)).map(|o| o.scope.as_str()).collect();
    let mut peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
    // The caller holds the db lock, so scopes cannot change during this fan-out.
    //
    // An account's scope list can only change with a membership op or a guest's channel override
    // (`digests::scope_changing`), which is narrower than the witness: an edit or an ordinary
    // permission change must not cost a `scopes_of` query per connected account. Anything else
    // leaves every list alone.
    let mut changing = false;
    for o in fresh {
        if crate::digests::scope_changing(o) {
            changing = true;
            break;
        }
    }
    if changing {
        let mut scopes_by_account: HashMap<&str, BTreeSet<String>> = HashMap::new();
        let mut rescoped: Vec<String> = Vec::new();
        for (device, p) in peers.iter_mut() {
            let now_scopes = match scopes_by_account.entry(p.account.as_str()) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(ingest::scopes_of(conn, &p.account)?.into_iter().collect())
                }
            };
            if *now_scopes != p.scopes {
                let add: Vec<String> = now_scopes.difference(&p.scopes).cloned().collect();
                let remove: Vec<String> = p.scopes.difference(now_scopes).cloned().collect();
                p.scopes = now_scopes.clone();
                p.queue.frame(Frame::Scope { add, remove });
                rescoped.push(device.clone());
            }
        }
        for device in rescoped {
            peers.reindex(&device);
        }
    }
    // Only the devices that hold a scope this batch carries are considered at all (the index).
    let mut devices: BTreeSet<String> = BTreeSet::new();
    for scope in deliver.values().map(|o| o.scope.as_str()).chain(rechecked.iter().copied()) {
        devices.extend(peers.holders(scope).cloned());
    }
    // Visibility is a fact about (account, gate, op), not about the device asked: decide it once.
    // The gate (ENCRYPTION §9.1) is the device's: its account's needs are read here, per batch (they
    // can change while a socket is open), and two devices of one account may differ.
    let mut needs: HashMap<String, Vec<String>> = HashMap::new();
    let mut gated_of = |conn: &Connection, p: &Peer| -> anyhow::Result<bool> {
        let n = match needs.get(&p.account) {
            Some(n) => n,
            None => needs.entry(p.account.clone()).or_insert(crate::accounts::needs(conn, &p.account)?),
        };
        Ok(crate::accounts::gate(&p.caps, n) == crate::accounts::Gate::Seal)
    };
    let mut gates: HashMap<String, bool> = HashMap::new();
    let mut seen: HashMap<(String, bool, i64), bool> = HashMap::new();
    for device in &devices {
        let Some(p) = peers.get(device) else { continue };
        let gated = gated_of(conn, p)?;
        gates.insert(device.clone(), gated);
        let reader = crate::access::read::Reader { account: &p.account, gated };
        let mut by_scope: BTreeMap<&str, Vec<Op>> = BTreeMap::new();
        for o in deliver.values().filter(|o| {
            (skip != Some(device.as_str()) || o.device_id.as_deref() != skip)
                && p.scopes.contains(&o.scope)
                && !p.paused.contains(&o.scope)
                && !chorus_core::sync::outside_window(o, p.window)
        }) {
            let key = (p.account.clone(), gated, o.seq.unwrap_or(0));
            let visible = match seen.get(&key) {
                Some(visible) => *visible,
                None => {
                    let visible = crate::access::read::receives(conn, reader, o)?;
                    seen.insert(key, visible);
                    visible
                }
            };
            if visible {
                by_scope.entry(o.scope.as_str()).or_default().push(o.clone());
            }
        }
        for (scope, ops) in by_scope {
            queue_scope_ops(p, scope, ops, &weights);
        }
    }
    // The end-of-catch-up digest for a scope a batch re-checked, once per (account, scope, window).
    // Only the accounts whose rows that op dropped get here (see `invalidate`): their visible set
    // may have changed, so they need the truth. A warm row is one query; a cold one refolds the
    // scope (`filtered_digest` in 1 000-op pages, or `oplog::digest` for an account scope) - the
    // price of an exact digest for a `view`/`history` change. `rechecking` keeps the everyday
    // permission churn (`pin`, `send`, `invite`) out of this path entirely (D8's audit).
    let mut digests: HashMap<(String, bool, String, Option<i64>), chorus_core::sync::Digest> = HashMap::new();
    for scope in &rechecked {
        let to = oplog::max_seq(conn, scope)?;
        for device in &devices {
            let Some(p) = peers.get(device) else { continue };
            if !p.scopes.contains(*scope) || p.paused.contains(*scope) {
                continue;
            }
            let gated = gates.get(device.as_str()).copied().unwrap_or(true);
            let key = (p.account.clone(), gated, (*scope).to_string(), p.window);
            let digest = match digests.get(&key) {
                Some(digest) => *digest,
                None => {
                    let reader = crate::access::read::Reader { account: &p.account, gated };
                    let digest = crate::digests::digest_for(conn, reader, scope, p.window)?;
                    digests.insert(key, digest);
                    digest
                }
            };
            p.queue.frame(Frame::Caught { scope: (*scope).into(), to, digest });
        }
    }
    // cross-account read receipts (D-131): live frames only, after the scopes above are current
    reads::relay(conn, &peers.by_device, &mut s.read_sent.lock().unwrap_or_else(|e| e.into_inner()), fresh);
    let m = crate::metrics::get();
    m.fanout_peers.observe(devices.len() as u64);
    m.fanout_index.store(peers.index_size() as u64, Relaxed);
    m.fanout_seconds.since(started);
    Ok(())
}

/// Queue one scope's ops for one device, split so that a single frame never exceeds the socket's
/// byte bound and never carries more than [`queue::MAX_FRAME_OPS`] ops (A4): an 8 MiB frame of many
/// small ops would otherwise land whole in every empty device queue at once. The chunks keep seq
/// order and each names its own last seq, so the device sees the same ops in the same order.
fn queue_scope_ops(p: &Peer, scope: &str, ops: Vec<Op>, weights: &BTreeMap<i64, usize>) {
    let unit = if p.queue.max_bytes() == 0 { 64 * 1024 } else { p.queue.max_bytes() };
    queue_chunks(p, scope, ops, weights, unit);
}

/// [`queue_scope_ops`] with the byte unit given (the test drives it directly).
fn queue_chunks(p: &Peer, scope: &str, ops: Vec<Op>, weights: &BTreeMap<i64, usize>, unit: usize) {
    let mut chunk: Vec<Op> = Vec::new();
    let mut bytes = 0usize;
    let flush = |chunk: &mut Vec<Op>, bytes: &mut usize| {
        let to = chunk.last().and_then(|o| o.seq).unwrap_or(0);
        let queued = chunk.len();
        p.queue.ops(Frame::Ops { scope: scope.into(), ops: std::mem::take(chunk), to }, queued, *bytes);
        *bytes = 0;
    };
    for op in ops {
        let weight = op.seq.and_then(|seq| weights.get(&seq).copied()).unwrap_or(256);
        if !chunk.is_empty() && (bytes + weight > unit || chunk.len() >= queue::MAX_FRAME_OPS) {
            flush(&mut chunk, &mut bytes);
        }
        bytes += weight;
        chunk.push(op);
    }
    if !chunk.is_empty() {
        flush(&mut chunk, &mut bytes);
    }
}

/// The fan-out as it was before the scope index: every connected device, an account's scopes
/// recomputed on every batch, and visibility decided per (device, op). Kept only as the reference
/// the indexed version is compared against, frame for frame (`tests` below).
#[cfg(test)]
fn fan_out_reference(
    s: &AppState,
    conn: &Connection,
    accepted: &[ingest::Accepted],
    skip: Option<&str>,
) -> anyhow::Result<()> {
    let fresh: Vec<Op> = accepted.iter().flat_map(|a| std::iter::once(&a.op).chain(&a.derived)).cloned().collect();
    let fresh = fresh.as_slice();
    emit_live_events(s, conn, fresh);
    let mut deliver: BTreeMap<i64, Op> = fresh.iter().filter_map(|o| o.seq.map(|seq| (seq, o.clone()))).collect();
    for o in fresh {
        for earlier in crate::access::read::backfill_for_public_send(conn, o)? {
            if let Some(seq) = earlier.seq {
                deliver.entry(seq).or_insert(earlier);
            }
        }
    }
    let weights: BTreeMap<i64, usize> = deliver
        .iter()
        .map(|(seq, o)| (*seq, serde_json::to_string(o).map_or(256, |text| 2 * text.len() + 256)))
        .collect();
    let rechecked: BTreeSet<&str> =
        fresh.iter().filter(|o| crate::digests::rechecking(o)).map(|o| o.scope.as_str()).collect();
    let mut peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
    let mut scopes_by_account: HashMap<&str, BTreeSet<String>> = HashMap::new();
    for (device, p) in peers.iter_mut() {
        let now_scopes = match scopes_by_account.entry(p.account.as_str()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(ingest::scopes_of(conn, &p.account)?.into_iter().collect())
            }
        };
        if *now_scopes != p.scopes {
            let add: Vec<String> = now_scopes.difference(&p.scopes).cloned().collect();
            let remove: Vec<String> = p.scopes.difference(now_scopes).cloned().collect();
            p.scopes = now_scopes.clone();
            p.queue.frame(Frame::Scope { add, remove });
        }
        // the version gate (ENCRYPTION §9.1), as the indexed fan-out decides it
        let gated = crate::accounts::gate_of(conn, &p.account, &p.caps)? == crate::accounts::Gate::Seal;
        let reader = crate::access::read::Reader { account: &p.account, gated };
        let mut by_scope: BTreeMap<&str, Vec<Op>> = BTreeMap::new();
        for o in deliver.values().filter(|o| {
            (skip != Some(device.as_str()) || o.device_id.as_deref() != skip)
                && p.scopes.contains(&o.scope)
                && !p.paused.contains(&o.scope)
                && !chorus_core::sync::outside_window(o, p.window)
        }) {
            if crate::access::read::receives(conn, reader, o)? {
                by_scope.entry(o.scope.as_str()).or_default().push(o.clone());
            }
        }
        for (scope, ops) in by_scope {
            queue_scope_ops(p, scope, ops, &weights);
        }
        for scope in rechecked.iter().filter(|sc| p.scopes.contains(**sc) && !p.paused.contains(**sc)) {
            let to = oplog::max_seq(conn, scope)?;
            let digest = crate::digests::digest_for(conn, reader, scope, p.window)?;
            p.queue.frame(Frame::Caught { scope: (*scope).into(), to, digest });
        }
    }
    reads::relay(conn, &peers.by_device, &mut s.read_sent.lock().unwrap_or_else(|e| e.into_inner()), fresh);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chorus_core::hlc::Hlc;
    use chorus_core::id::new_id;
    use chorus_core::time::TimeSource;

    fn id(n: u8) -> String {
        new_id(1, [n; 10])
    }
    fn scope(n: u8) -> String {
        format!("space:{}", id(n))
    }

    /// One op a batch carries: author, space, kind, entity, payload.
    type TestOp = (u8, u8, &'static str, String, serde_json::Value);
    /// The same with an explicit scope (an `account:`/`server` op, or a second space).
    type ScopedOp = (u8, String, &'static str, String, serde_json::Value);

    struct Device {
        id: String,
        queue: queue::Queue,
        rx: mpsc::UnboundedReceiver<queue::Queued>,
    }

    struct Fixture {
        s: AppState,
        devices: Vec<Device>,
    }

    impl Fixture {
        fn new(accounts: &[u8], devices: &[(u8, u8)]) -> Self {
            let mut conn = crate::db::open_memory().unwrap();
            crate::db::migrate(&mut conn).unwrap();
            for a in accounts {
                conn.execute("INSERT INTO account(id,kind,created_at) VALUES (?1,'system',0)", [id(*a)]).unwrap();
            }
            let s = Shared::new(conn, Config::default()).unwrap();
            let mut fixture = Fixture { s, devices: Vec::new() };
            {
                let conn = fixture.s.db.write(Class::Ingest);
                // As auth does at enrolment: an account holds its own `account:` scope, so an
                // `account:` op has a scope to be delivered in.
                for a in accounts {
                    crate::access::scope::grant(&conn, &id(*a), &format!("account:{}", id(*a))).unwrap();
                }
                for (account, device) in devices {
                    // two devices of each account, all holding the same scopes as their account
                    conn.execute(
                        "INSERT OR IGNORE INTO device(id,account_id,short_id,name,platform,public_key,created_at)
                         VALUES (?1,?2,?1,?1,'cli','key',0)",
                        rusqlite::params![id(*device), id(*account)],
                    )
                    .unwrap();
                    let scopes = ingest::scopes_of(&conn, &id(*account)).unwrap();
                    let (queue, rx) = queue::Queue::new(0, 0);
                    register(
                        &fixture.s,
                        &conn,
                        &queue,
                        &id(*account),
                        &id(*device),
                        scopes,
                        None,
                        Vec::new(),
                        &std::sync::atomic::AtomicBool::new(false),
                    );
                    fixture.devices.push(Device { id: id(*device), queue, rx });
                }
            }
            fixture
        }

        /// Apply one op and fan it out with `fan`: the reference (`true`) or the indexed version.
        fn batch(&self, reference: bool, skip: Option<&str>, ops: Vec<TestOp>) -> anyhow::Result<()> {
            self.batch_at(
                reference,
                skip,
                ops.into_iter().map(|(a, s, kind, entity, payload)| (a, scope(s), kind, entity, payload)).collect(),
            )
        }

        /// [`Fixture::batch`] with an explicit scope per op: an `account:` or `server` op, or ops
        /// of two spaces in one batch.
        fn batch_at(&self, reference: bool, skip: Option<&str>, ops: Vec<ScopedOp>) -> anyhow::Result<()> {
            let conn = self.s.db.write(Class::Ingest);
            let accepted: Vec<ingest::Accepted> = ops
                .into_iter()
                .map(|(author, at, kind, entity, payload)| apply_at(&conn, author, &at, kind, &entity, payload))
                .collect();
            if reference {
                fan_out_reference(&self.s, &conn, &accepted, skip)
            } else {
                fan_out(&self.s, &conn, &accepted, skip)
            }
        }

        /// Space access as the API grants it when it creates a space (`spaces.rs`): a row only, so
        /// it is visible to the fan-out on the next scope-changing op.
        fn grant(&self, account: u8, at: &str) {
            let conn = self.s.db.write(Class::Other);
            crate::access::scope::grant(&conn, &id(account), at).unwrap();
        }

        /// One device's per-device delivery state. Neither field touches the scope index; both
        /// fixtures of a comparison must be set the same way.
        fn set_device(&self, device: u8, window: Option<i64>, paused: &[String]) {
            let mut peers = self.s.peers.lock().unwrap_or_else(|e| e.into_inner());
            let p = peers.by_device.get_mut(&id(device)).expect("a registered device");
            p.window = window;
            p.paused = paused.iter().cloned().collect();
        }

        /// Every frame each device was sent, in order.
        fn frames(&mut self) -> BTreeMap<String, Vec<serde_json::Value>> {
            let mut out = BTreeMap::new();
            for device in &mut self.devices {
                let mut frames = Vec::new();
                let counters = device.queue.counters();
                while let Ok(queued) = device.rx.try_recv() {
                    let (item, written) = queued.take(&counters);
                    written();
                    frames.push(serde_json::to_value(&item).unwrap());
                }
                out.insert(device.id.clone(), frames);
            }
            out
        }
    }

    /// A4: one scope's ops for one device are queued in frames no bigger than the socket's byte
    /// bound and no more than `MAX_FRAME_OPS` ops, in order, each naming its own last sequence.
    #[test]
    fn a_fan_out_frame_is_split_into_bounded_chunks() {
        let mut conn = crate::db::open_memory().unwrap();
        crate::db::migrate(&mut conn).unwrap();
        let s = Shared::new(conn, Config::default()).unwrap();
        let (queue, mut rx) = queue::Queue::new(0, 0);
        let peer = Peer {
            account: id(1),
            scopes: BTreeSet::new(),
            paused: BTreeSet::new(),
            window: None,
            caps: Vec::new(),
            typing: typing::DeviceTyping::default(),
            queue,
        };
        let op = |n: i64| Op {
            id: new_id(n as u64, [1; 10]),
            kind: "message.send".into(),
            v: 1,
            scope: scope(10),
            entity_id: Some(new_id(n as u64 + 100, [2; 10])),
            hlc: chorus_core::hlc::Hlc::new(n as u64, 0, 1),
            device_at: n,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload: json!({"text": "x".repeat(300)}),
            seq: Some(n),
            account_id: Some(id(1)),
            device_id: Some(id(2)),
            occurred_at: Some(n),
            received_at: Some(n),
            unit: Vec::new(),
        };
        // 1 KiB each against a 2 KiB bound: two per frame. The last few are tiny so the op bound
        // (512) has to bind on its own.
        let ops: Vec<Op> = (1..=600).map(op).collect();
        let weights: BTreeMap<i64, usize> =
            ops.iter().map(|o| (o.seq.unwrap_or(0), if o.seq.unwrap_or(0) <= 10 { 1024 } else { 8 })).collect();
        queue_chunks(&peer, &scope(10), ops, &weights, 2_048);
        let counters = peer.queue.counters();
        let mut frames = Vec::new();
        while let Ok(queued) = rx.try_recv() {
            let (item, written) = queued.take(&counters);
            written();
            if let Outgoing::Sync(frame) = item {
                frames.push(*frame);
            }
        }
        assert!(frames.len() > 2, "the batch was split into several frames");
        let mut seen = 0i64;
        for frame in &frames {
            let Frame::Ops { ops, to, .. } = frame else { panic!("only ops frames") };
            assert!(ops.len() <= queue::MAX_FRAME_OPS, "at most MAX_FRAME_OPS ops per frame");
            if ops.iter().any(|o| o.seq == Some(1) || o.seq == Some(9)) {
                assert!(ops.len() <= 2, "two 1 KiB ops fit a 2 KiB frame, not more");
            }
            for o in ops {
                assert!(o.seq.unwrap_or(0) > seen, "order within the scope");
                seen = o.seq.unwrap_or(0);
            }
            assert_eq!(*to, seen, "each frame names its own last sequence");
        }
        assert_eq!(seen, 600, "every op was queued exactly once");
        assert!(frames.len() >= 7, "five frames for the big ops and two for the tail: {}", frames.len());
        s.shutdown();
    }

    /// A4: a push batch beyond any honest client's (`BATCH_OPS` × 4) is refused before any work,
    /// with the retryable `rate_limited` the clients already understand, and nothing is stored.
    #[test]
    fn a_push_batch_over_the_op_cap_is_refused_before_any_work() {
        let fixture = Fixture::new(&[1], &[(1, 2)]);
        let s = &fixture.s;
        let conn = s.db.write(Class::Ingest);
        let session = ingest::Session {
            caps: Vec::new(),
            account_id: id(1),
            device_id: id(2),
            sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
        };
        drop(conn);
        let (queue, mut rx) = queue::Queue::new(0, 0);
        let ops: Vec<Op> = (0..4 * chorus_core::sync::BATCH_OPS + 1)
            .map(|n| Op {
                id: new_id(n as u64 + 5_000, [7; 10]),
                kind: "message.send".into(),
                v: 1,
                scope: scope(10),
                entity_id: Some(new_id(n as u64 + 6_000, [8; 10])),
                hlc: chorus_core::hlc::Hlc::new(n as u64, 0, 1),
                device_at: n as i64,
                tz_offset_min: 0,
                mono: None,
                boot_id: None,
                time_source: TimeSource::Auto,
                seen_seq: 0,
                member_id: None,
                payload: json!({}),
                seq: None,
                account_id: None,
                device_id: None,
                occurred_at: None,
                received_at: None,
                unit: Vec::new(),
            })
            .collect();
        let count = ops.len();
        push(s, &queue, &session, "b".into(), ops, false, None).unwrap();
        let counters = queue.counters();
        let (item, written) = rx.try_recv().expect("one ack").take(&counters);
        written();
        let Outgoing::Sync(frame) = item else { panic!("an ack frame") };
        let Frame::Ack { results, .. } = *frame else { panic!("an ack frame") };
        assert_eq!(results.len(), count, "one result per op");
        for r in results {
            let error = r.error.expect("refused");
            assert_eq!(error.code, "rate_limited");
            assert!(error.retry, "retryable, so a client that can split will");
        }
        let stored: i64 = s.db.read(Class::Other).query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap();
        assert_eq!(stored, 0, "nothing was stored");
    }

    /// R2d2b r2 (Astra High 1): the ops of a unit (SYNC §6.5) are taken all or none. A refused
    /// companion refuses the unit, a unit that did not arrive whole is refused, a held one is held
    /// whole, and what is stored and sent on carries no unit.
    #[test]
    fn a_unit_is_taken_whole_or_not_at_all() {
        let mut fixture = Fixture::new(&[1, 9], &[(1, 2), (1, 3)]);
        let s = &fixture.s;
        let session = ingest::Session {
            caps: Vec::new(),
            account_id: id(1),
            device_id: id(2),
            sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
        };
        let make = |n: u64, account: u8, name: &str| Op {
            id: new_id(n, [7; 10]),
            kind: "member.create".into(),
            v: 1,
            scope: format!("account:{}", id(account)),
            entity_id: Some(new_id(n, [8; 10])),
            hlc: Hlc::new(n, 0, 1),
            device_at: n as i64,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload: json!({"name": name}),
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        };
        let unit = |mut ops: Vec<Op>, ids: &[String]| {
            for o in &mut ops {
                o.unit = ids.to_vec();
            }
            ops
        };
        let send_as = |ops: Vec<Op>, restore: bool| {
            let (queue, mut rx) = queue::Queue::new(0, 0);
            push(s, &queue, &session, "b".into(), ops, restore, None).unwrap();
            let counters = queue.counters();
            let (item, written) = rx.try_recv().expect("one ack").take(&counters);
            written();
            let Outgoing::Sync(frame) = item else { panic!("an ack frame") };
            let Frame::Ack { results, .. } = *frame else { panic!("an ack frame") };
            results
        };
        let send = |ops: Vec<Op>| send_as(ops, false);
        let stored =
            || -> i64 { s.db.read(Class::Other).query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap() };
        // a companion in another account's scope is refused, and so is the op it came with
        let (a, b) = (make(10, 1, "Wren"), make(11, 9, "Ember"));
        let ids = [a.id.clone(), b.id.clone()];
        let results = send(unit(vec![a, b], &ids));
        assert_eq!(results.len(), 2);
        assert!(results.iter().all(|r| r.error.as_ref().is_some_and(|e| !e.retry)), "{results:?}");
        assert!(results[0].error.as_ref().unwrap().message.contains("goes with"), "{results:?}");
        assert_eq!(stored(), 0, "the valid one was not kept either");
        // a unit that did not arrive whole is refused: never half of it
        let (c, d) = (make(12, 1, "Ash"), make(13, 1, "Kai"));
        let ids = [c.id.clone(), d.id.clone(), new_id(14, [7; 10])];
        let results = send(unit(vec![c, d], &ids));
        assert!(results.iter().all(|r| r.error.is_some()), "{results:?}");
        assert_eq!(stored(), 0);
        // a whole unit of good ops is taken, and none of them keeps its unit
        let (e, f) = (make(15, 1, "Moss"), make(16, 1, "Kit"));
        let ids = [e.id.clone(), f.id.clone()];
        let results = send(unit(vec![e.clone(), f.clone()], &ids));
        assert!(results.iter().all(|r| r.error.is_none()), "{results:?}");
        assert_eq!(stored(), 2);
        // the account's other device gets them as stored: no unit
        let other = fixture.devices.iter_mut().find(|d| d.id == id(3)).unwrap();
        let counters = other.queue.counters();
        let mut seen = Vec::new();
        while let Ok(q) = other.rx.try_recv() {
            let (item, written) = q.take(&counters);
            written();
            seen.push(serde_json::to_string(&item).unwrap());
        }
        assert!(seen.iter().any(|t| t.contains(&ids[0])), "sent on: {seen:?}");
        assert!(seen.iter().all(|t| !t.contains("\"unit\"")), "{seen:?}");
        // the same unit again (its ack was lost) is answered as taken
        let results = send(unit(vec![e, f], &ids));
        assert!(results.iter().all(|r| r.error.is_none()), "{results:?}");
        assert_eq!(stored(), 2);
        // Helium r2 H1: an op of another account never completes a unit, and its existence is not
        // told: naming one is answered as naming nothing
        let foreign = {
            let conn = s.db.write(Class::Ingest);
            apply_at(
                &conn,
                9,
                &format!("account:{}", id(9)),
                "member.create",
                &new_id(30, [8; 10]),
                json!({"name": "Robin"}),
            )
            .op
            .id
        };
        let g = make(17, 1, "Fern");
        let ids = [g.id.clone(), foreign.clone()];
        let named = send(unit(vec![g.clone()], &ids));
        let nothing = send(unit(vec![g], &[new_id(17, [7; 10]), new_id(31, [7; 10])]));
        assert_eq!(named[0].error.as_ref().map(|e| e.code.clone()), Some("incomplete_unit".into()), "{named:?}");
        assert_eq!(named[0].error, nothing[0].error);
        assert_eq!(stored(), 3);
        // Helium r2 M5: a unit of the wrong shape is refused before anything is looked up
        for bad in [vec![new_id(18, [7; 10])], vec![new_id(18, [7; 10]), new_id(18, [7; 10])]] {
            let results = send(unit(vec![make(18, 1, "Bad")], &bad));
            assert!(results[0].error.as_ref().is_some_and(|e| !e.retry), "{bad:?}: {results:?}");
        }
        let many: Vec<String> = (0..=chorus_core::sync::MAX_UNIT as u64).map(|n| new_id(19, [n as u8; 10])).collect();
        let mut big = make(19, 1, "Big");
        big.id = many[0].clone();
        let results = send(unit(vec![big], &many));
        assert!(results[0].error.as_ref().is_some_and(|e| !e.retry), "{results:?}");
        assert_eq!(stored(), 3);
        // Helium r2 H2: a restore re-push never stores or sends on a unit
        let other = fixture.devices.iter_mut().find(|d| d.id == id(3)).unwrap();
        while other.rx.try_recv().is_ok() {}
        let r = make(20, 1, "Rue");
        let rid = r.id.clone();
        let results = send_as(unit(vec![r], &[rid.clone(), new_id(21, [7; 10])]), true);
        let counters = other.queue.counters();
        let mut seen = Vec::new();
        while let Ok(q) = other.rx.try_recv() {
            let (item, written) = q.take(&counters);
            written();
            seen.push(serde_json::to_string(&item).unwrap());
        }
        assert!(seen.iter().all(|t| !t.contains("\"unit\"")), "{results:?} {seen:?}");
    }

    /// Astra d547: another account's stored op is never a duplicate (H1, single ops and units), an op
    /// stored before keeps its answer when its unit is refused (M5), a run naming an op twice is
    /// refused (L6), and a unit held in a real hold (slow mode) is held whole and taken whole later.
    #[test]
    fn a_unit_meets_foreign_ids_stored_ops_repeats_and_holds() {
        let fixture = Fixture::new(&[1, 9], &[(1, 2), (9, 4)]);
        let s = &fixture.s;
        let session = |account: u8, device: u8| ingest::Session {
            caps: Vec::new(),
            account_id: id(account),
            device_id: id(device),
            sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
        };
        let make = |n: u64, scope: String, kind: &str, payload: serde_json::Value| Op {
            id: new_id(n, [7; 10]),
            kind: kind.into(),
            v: 1,
            scope,
            entity_id: Some(new_id(n, [8; 10])),
            hlc: Hlc::new(n, 0, 1),
            device_at: n as i64,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload,
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        };
        let member =
            |n: u64, account: u8| make(n, format!("account:{}", id(account)), "member.create", json!({"name": "x"}));
        let unit = |ops: &mut [&mut Op]| {
            let ids: Vec<String> = ops.iter().map(|o| o.id.clone()).collect();
            for o in ops.iter_mut() {
                o.unit = ids.clone();
            }
        };
        let send = |who: (u8, u8), ops: Vec<Op>| {
            let (queue, mut rx) = queue::Queue::new(0, 0);
            push(s, &queue, &session(who.0, who.1), "b".into(), ops, false, None).unwrap();
            let counters = queue.counters();
            let (item, written) = rx.try_recv().expect("one ack").take(&counters);
            written();
            let Outgoing::Sync(frame) = item else { panic!("an ack frame") };
            let Frame::Ack { results, .. } = *frame else { panic!("an ack frame") };
            results
        };
        let stored =
            || -> i64 { s.db.read(Class::Other).query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap() };
        // H1: account 9's op, then account 1 pushing an op with its id
        let theirs = member(40, 9);
        assert_eq!(send((9, 4), vec![theirs.clone()])[0].error, None);
        assert_eq!(stored(), 1);
        let mut forged = theirs.clone();
        forged.scope = scope(99); // a space account 1 may not write
        let mut free = forged.clone();
        free.id = new_id(41, [7; 10]);
        let named = send((1, 2), vec![forged]);
        let control = send((1, 2), vec![free]);
        assert_eq!(named[0].seq, None, "{named:?}");
        assert_eq!(named[0].error, control[0].error, "a taken id is answered as a free one");
        let mut mine = theirs.clone();
        mine.scope = format!("account:{}", id(1));
        mine.entity_id = Some(new_id(47, [8; 10])); // a member of its own
        let rs = send((1, 2), vec![mine.clone()]);
        assert!(rs[0].seq.is_none() && rs[0].account_id.is_none(), "{rs:?}");
        assert_eq!(rs[0].error.as_ref().map(|e| e.code.as_str()), Some("unprocessable"));
        let mut fresh = member(42, 1);
        unit(&mut [&mut fresh, &mut mine]);
        let rs = send((1, 2), vec![fresh, mine]);
        assert!(rs.iter().all(|r| r.seq.is_none() && r.error.is_some()), "{rs:?}");
        assert_eq!(stored(), 1, "nothing of the unit was kept");
        // M5: A stored alone, then [A, bad B] as a unit: A keeps its stamp
        let mut a = member(43, 1);
        let seeded = send((1, 2), vec![a.clone()]);
        assert_eq!(seeded[0].error, None);
        let mut b = member(44, 1);
        b.scope = scope(99);
        unit(&mut [&mut a, &mut b]);
        let rs = send((1, 2), vec![a, b]);
        assert_eq!(rs[0], seeded[0], "{rs:?}");
        assert!(rs[1].error.as_ref().is_some_and(|e| !e.retry && e.code != "unit_refused"), "{rs:?}");
        assert_eq!(stored(), 2);
        // L6: a run naming an op twice
        let (mut c, mut d) = (member(45, 1), member(46, 1));
        unit(&mut [&mut c, &mut d]);
        let rs = send((1, 2), vec![c.clone(), d.clone(), c, d]);
        assert!(rs.iter().all(|r| r.error.as_ref().is_some_and(|e| e.code == "bad_unit")), "{rs:?}");
        assert_eq!(stored(), 2);
        // a real hold: account 9 in a slow-mode channel of account 1's space
        let (x, ch) = (new_id(2, [60; 10]), new_id(2, [61; 10]));
        let sx = format!("space:{x}");
        {
            let conn = s.db.write(Class::Ingest);
            for who in [1, 9] {
                crate::access::scope::grant(&conn, &id(who), &sx).unwrap();
            }
            let owner = id(1);
            ingest::server_op(&conn, &owner, "space.create", &sx, Some(&x), json!({"kind": "shared", "name": "X"}), 0)
                .unwrap();
            for who in [1, 9] {
                ingest::server_op(&conn, &owner, "space.join", &sx, Some(&x), json!({"account_id": id(who)}), 0)
                    .unwrap();
            }
            ingest::server_op(
                &conn,
                &owner,
                "channel.create",
                &sx,
                Some(&ch),
                json!({"space_id": x, "name": "slow"}),
                0,
            )
            .unwrap();
            ingest::server_op(
                &conn,
                &owner,
                "channel.set",
                &sx,
                Some(&ch),
                json!({"settings": {"slow_mode_s": 30}}),
                0,
            )
            .unwrap();
        }
        let text = |n: u64| make(n, sx.clone(), "message.send", json!({"channel_id": ch, "text": "hi", "authors": []}));
        assert_eq!(send((9, 4), vec![text(50)])[0].error, None);
        let before = stored();
        let (mut m, mut r) = (text(51), member(52, 9));
        unit(&mut [&mut m, &mut r]);
        let rs = send((9, 4), vec![m.clone(), r.clone()]);
        let held: Vec<_> = rs.iter().map(|r| r.error.clone().map(|e| (e.code, e.retry, e.retry_after_ms))).collect();
        assert_eq!(held[0].as_ref().map(|h| (h.0.as_str(), h.1)), Some(("slow_mode", true)), "{rs:?}");
        assert_eq!(
            held[1].as_ref().map(|h| (h.0.as_str(), h.1, h.2)),
            Some(("unit_waiting", true, held[0].as_ref().unwrap().2))
        );
        assert_eq!(stored(), before, "nothing of a held unit is stored");
        // the wait over (slow mode off), the same unit is taken whole
        {
            let conn = s.db.write(Class::Ingest);
            ingest::server_op(&conn, &id(1), "channel.set", &sx, Some(&ch), json!({"settings": {"slow_mode_s": 0}}), 0)
                .unwrap();
        }
        let after = stored();
        let rs = send((9, 4), vec![m, r]);
        assert!(rs.iter().all(|r| r.error.is_none()), "{rs:?}");
        assert_eq!(stored(), after + 2);
    }

    /// Astra d547 r2 Low (metrics): a unit's ops are counted once, by their final answers, after
    /// the unit is decided: a held unit is all held, a refused one all refused, nothing of either
    /// counted as accepted, and an op stored before is a duplicate. Read from what `accept_unit`
    /// returns, not the process-wide counters other tests move.
    #[test]
    fn a_unit_counts_each_op_once_by_its_final_answer() {
        use ingest::Outcome;
        let fixture = Fixture::new(&[1, 9], &[(1, 2), (9, 4)]);
        let s = &fixture.s;
        let sess = ingest::Session {
            caps: Vec::new(),
            account_id: id(9),
            device_id: id(4),
            sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
        };
        let make = |n: u64, scope: String, kind: &str, payload: serde_json::Value| Op {
            id: new_id(n, [7; 10]),
            kind: kind.into(),
            v: 1,
            scope,
            entity_id: Some(new_id(n, [8; 10])),
            hlc: Hlc::new(n, 0, 1),
            device_at: n as i64,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload,
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        };
        let member = |n: u64| make(n, format!("account:{}", id(9)), "member.create", json!({"name": "x"}));
        let unit = |mut ops: Vec<Op>| {
            let ids: Vec<String> = ops.iter().map(|o| o.id.clone()).collect();
            for o in &mut ops {
                o.unit = ids.clone();
            }
            ops
        };
        let (x, ch) = (new_id(2, [60; 10]), new_id(2, [61; 10]));
        let sx = format!("space:{x}");
        let now = crate::now_ms();
        let conn = s.db.write(Class::Ingest);
        for who in [1, 9] {
            crate::access::scope::grant(&conn, &id(who), &sx).unwrap();
        }
        let owner = id(1);
        ingest::server_op(&conn, &owner, "space.create", &sx, Some(&x), json!({"kind": "shared", "name": "X"}), 0)
            .unwrap();
        for who in [1, 9] {
            ingest::server_op(&conn, &owner, "space.join", &sx, Some(&x), json!({"account_id": id(who)}), 0).unwrap();
        }
        ingest::server_op(&conn, &owner, "channel.create", &sx, Some(&ch), json!({"space_id": x, "name": "slow"}), 0)
            .unwrap();
        ingest::server_op(&conn, &owner, "channel.set", &sx, Some(&ch), json!({"settings": {"slow_mode_s": 30}}), 0)
            .unwrap();
        let text = |n: u64| make(n, sx.clone(), "message.send", json!({"channel_id": ch, "text": "hi", "authors": []}));
        assert_eq!(ingest::accept(&conn, &sess, text(50), now, false).unwrap().0.error, None);
        let mut held = Vec::new();
        let mut decide = |run: Vec<Op>| accept_unit(&conn, &sess, run, now, &mut held).unwrap().2;
        // [fresh, slow]: two held
        let outcomes = decide(unit(vec![member(51), text(52)]));
        assert_eq!(outcomes, vec![Outcome::Held("unit_waiting".into()), Outcome::Held("slow_mode".into())]);
        // [fresh, forbidden]: two refused
        let mut bad = member(54);
        bad.scope = scope(99);
        assert_eq!(decide(unit(vec![member(53), bad.clone()])), vec![Outcome::Rejected, Outcome::Rejected]);
        // [stored, refused]: the stored one is a duplicate
        let stored = member(55);
        assert!(ingest::accept(&conn, &sess, stored.clone(), now, false).unwrap().1.is_some());
        assert_eq!(decide(unit(vec![stored, bad])), vec![Outcome::Duplicate, Outcome::Rejected]);
        // the rest of a unit whose other op this account stored before and did not send again: whole
        // (a `stored` that never finds it would refuse this `incomplete_unit`; Astra d547 r3)
        let kept = member(58);
        assert!(ingest::accept(&conn, &sess, kept.clone(), now, false).unwrap().1.is_some());
        let rest = unit(vec![kept, member(59)]).remove(1);
        assert_eq!(decide(vec![rest]), vec![Outcome::Accepted]);
        // a whole unit taken: each accepted once
        assert_eq!(decide(unit(vec![member(56), member(57)])), vec![Outcome::Accepted, Outcome::Accepted]);
    }

    /// Astra d547 r2 High 1: a restore push of an op id this account cannot receive (an aside of
    /// another account) gets no stamp, inside or outside the restore window: the same stamp-free
    /// failure as the same submission under a free id. The per-op reader decision
    /// (`access::read::receives`) decides, not scope membership, and only while the window is
    /// open. Readable replay inside the window and the account's own retries, after the window
    /// too, still get the stored stamp.
    #[test]
    fn a_restore_push_never_gets_the_stamp_of_an_op_it_cannot_receive() {
        let fixture = Fixture::new(&[1, 2, 3], &[(1, 11), (2, 21), (3, 31)]);
        let s = &fixture.s;
        let chat = id(20);
        let (created, private, public, aside) = {
            let conn = s.db.write(Class::Ingest);
            for a in [1, 2] {
                crate::access::scope::grant(&conn, &id(a), &scope(10)).unwrap();
            }
            let private =
                apply_at(&conn, 1, &format!("account:{}", id(1)), "member.create", &id(30), json!({"name": "Ash"})).op;
            let created = apply(&conn, 1, 10, "space.create", &id(10), json!({"name": "Club", "kind": "shared"})).op;
            apply(&conn, 1, 10, "channel.create", &chat, json!({"space_id": id(10), "kind": "text", "name": "chat"}));
            apply(&conn, 1, 10, "space.join", &id(10), json!({"account_id": id(2)}));
            let public = apply(
                &conn,
                1,
                10,
                "message.send",
                &id(40),
                json!({"channel_id": chat, "text": "hello", "entities": []}),
            )
            .op;
            let aside = apply(
                &conn,
                1,
                10,
                "message.send",
                &id(41),
                json!({"channel_id": chat, "text": "an aside", "visibility": {"mode": "system_only"}, "entities": []}),
            )
            .op;
            assert!(crate::access::read::op_visible_to(&conn, &id(2), &public).unwrap());
            assert!(!crate::access::read::op_visible_to(&conn, &id(2), &aside).unwrap());
            (created, private, public, aside)
        };
        let session = |account: u8, device: u8| ingest::Session {
            caps: Vec::new(),
            account_id: id(account),
            device_id: id(device),
            sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
        };
        let send = |who: (u8, u8), op: Op, restore: bool| {
            let (queue, mut rx) = queue::Queue::new(0, 0);
            push(s, &queue, &session(who.0, who.1), "b".into(), vec![op], restore, None).unwrap();
            let counters = queue.counters();
            let (item, written) = rx.try_recv().expect("one ack").take(&counters);
            written();
            let Outgoing::Sync(frame) = item else { panic!("an ack frame") };
            let Frame::Ack { mut results, .. } = *frame else { panic!("an ack frame") };
            results.remove(0)
        };
        let stampless = |r: &chorus_core::sync::AckResult| {
            r.seq.is_none() && r.account_id.is_none() && r.device_id.is_none() && r.occurred_at.is_none()
        };
        // the hidden id in an otherwise invalid submission, against the same under a free id
        let mut forged = aside.clone();
        forged.scope = scope(99);
        let mut free = forged.clone();
        free.id = new_id(77, [7; 10]);
        let window = |open: bool| {
            let conn = s.db.write(Class::Ingest);
            if open {
                crate::reconcile::start(&conn, crate::now_ms()).unwrap();
            } else {
                crate::reconcile::close(&conn).unwrap();
            }
        };
        for open in [false, true] {
            window(open);
            let hidden = send((2, 21), forged.clone(), true);
            let control = send((2, 21), free.clone(), true);
            assert!(stampless(&hidden) && hidden.error.is_some(), "window open {open}: {hidden:?}");
            assert_eq!(hidden.error, control.error, "window open {open}");
            // its own scope, as stored: still no stamp
            let as_stored = send((2, 21), aside.clone(), true);
            assert!(stampless(&as_stored) && as_stored.error.is_some(), "window open {open}: {as_stored:?}");
        }
        // readable replay inside the window: the stored stamp
        window(true);
        let replay = send((2, 21), public.clone(), true);
        assert_eq!((replay.error.clone(), replay.seq, replay.account_id.clone()), (None, public.seq, Some(id(1))));
        // the author's own retries, inside the window and after it
        assert_eq!(send((1, 11), aside.clone(), true).seq, aside.seq);
        window(false);
        assert_eq!(send((1, 11), aside.clone(), true).seq, aside.seq);
        assert_eq!(send((1, 11), aside.clone(), false).seq, aside.seq);
        // a device back after the window closed: the readable copy still gets the stamp ordinary sync
        // would hand it, the hidden one still nothing
        let late = send((2, 21), public.clone(), true);
        assert_eq!((late.error.clone(), late.seq, late.account_id.clone()), (None, public.seq, Some(id(1))));
        let late = send((2, 21), aside.clone(), true);
        assert!(stampless(&late) && late.error.is_some(), "{late:?}");

        // Astra d547 r3: the per-op reader presumes the scope check ordinary sync makes first. An
        // account outside the stored op's scope gets nothing for a known id, whatever its kind.
        let outsider_gets_nothing = |who: (u8, u8), stored: &Op, case: &str| {
            for open in [false, true] {
                window(open);
                // under a scope nobody has, and as stored
                for at in [scope(99), stored.scope.clone()] {
                    let mut known = stored.clone();
                    known.scope = at;
                    let mut free = known.clone();
                    free.id = new_id(78, [7; 10]);
                    let (known, free) = (send(who, known, true), send(who, free, true));
                    assert!(stampless(&known) && known.error.is_some(), "{case}, window open {open}: {known:?}");
                    assert_eq!(known.error, free.error, "{case}, window open {open}");
                }
            }
        };
        // never granted the scope
        outsider_gets_nothing((3, 31), &created, "a space's creation, to an account never in it");
        outsider_gets_nothing((3, 31), &public, "a public message, to an account never in its space");
        // a private account-scope op
        outsider_gets_nothing((3, 31), &private, "another account's own op");
        outsider_gets_nothing((2, 21), &private, "another account's own op, to a co-member");
        // a member that had them by sync, before and after losing the scope
        assert_eq!(send((2, 21), created.clone(), true).seq, created.seq);
        crate::access::scope::revoke(&s.db.write(Class::Ingest), &id(2), &scope(10)).unwrap();
        outsider_gets_nothing((2, 21), &created, "a space's creation, after revocation");
        outsider_gets_nothing((2, 21), &public, "a public message, after revocation");
        // its author still settles its own
        assert_eq!(send((1, 11), created.clone(), true).seq, created.seq);
    }

    fn apply(
        conn: &Connection,
        author: u8,
        space: u8,
        kind: &str,
        entity: &str,
        payload: serde_json::Value,
    ) -> ingest::Accepted {
        apply_at(conn, author, &scope(space), kind, entity, payload)
    }

    /// [`apply`] in an explicit scope (an `account:` or `server` op, or a second space).
    fn apply_at(
        conn: &Connection,
        author: u8,
        at: &str,
        kind: &str,
        entity: &str,
        payload: serde_json::Value,
    ) -> ingest::Accepted {
        let next: i64 = conn.query_row("SELECT coalesce(max(seq),0)+1 FROM op", [], |r| r.get(0)).unwrap();
        let mut op = Op {
            id: new_id(next as u64 + 5000, [241; 10]),
            kind: kind.into(),
            v: 1,
            scope: at.into(),
            entity_id: Some(entity.to_string()),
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
            account_id: Some(id(author)),
            device_id: Some(id(200)),
            occurred_at: Some(next * 10),
            received_at: Some(next),
            unit: Vec::new(),
        };
        assert!(chorus_core::op::validate(&op).is_ok(), "{kind} must be projectable");
        conn.execute_batch("SAVEPOINT reference_op").unwrap();
        op.seq = Some(oplog::insert(conn, &op, false, false).unwrap());
        crate::project::after_insert(conn, &op).unwrap();
        conn.execute_batch("RELEASE reference_op").unwrap();
        ingest::Accepted { op, derived: vec![] }
    }

    /// The same batches through both fan-outs: every device must receive exactly the same frames,
    /// in the same order. Joins, leaves and permission changes move scope lists; a late public
    /// send backfills; an aside and a read mark reach only their own account.
    #[test]
    fn the_indexed_fan_out_sends_exactly_the_reference_frames() {
        let pushed = id(11);
        let mut both = [
            Fixture::new(&[1, 2, 3], &[(1, 11), (1, 12), (2, 21), (3, 31)]),
            Fixture::new(&[1, 2, 3], &[(1, 11), (1, 12), (2, 21), (3, 31)]),
        ];
        let chat = id(20);
        let other = id(21);
        let second = id(22);
        // The owner's space access is the API's, not a `space.join`'s (`spaces.rs` grants it before
        // the create), so both fixtures get it the same way before anything is fanned out.
        for f in both.iter() {
            for space in [10u8, 11] {
                f.grant(1, &scope(space));
            }
        }
        // The two fixtures must start from identical state.
        let setup: Vec<Vec<TestOp>> = vec![vec![
            (1, 10, "space.create", id(10), json!({"name": "Club", "kind": "shared"})),
            (1, 10, "channel.create", chat.clone(), json!({"space_id": id(10), "kind": "text", "name": "chat"})),
            (1, 10, "channel.create", other.clone(), json!({"space_id": id(10), "kind": "text", "name": "other"})),
            (1, 10, "space.join", id(10), json!({"account_id": id(2)})),
            // A second space the owner holds and account 2 does not: a batch may span both.
            (1, 11, "space.create", id(11), json!({"name": "Studio", "kind": "shared"})),
            (1, 11, "channel.create", second.clone(), json!({"space_id": id(11), "kind": "text", "name": "studio"})),
        ]];
        for (i, ops) in setup.into_iter().enumerate() {
            for (n, fixture) in both.iter_mut().enumerate() {
                fixture.batch(n == 1, None, ops.clone()).unwrap();
            }
            let (a, b) = (both[0].frames(), both[1].frames());
            assert_eq!(a, b, "batch {i} differs");
        }
        // A windowed device (old `message.*` ops are outside its window) and a device with the
        // first space paused: neither field touches the index, and every frame must still match.
        for f in both.iter() {
            f.set_device(12, Some(60), &[]);
            f.set_device(21, None, &[scope(10)]);
        }
        let raw: Vec<(Option<String>, Vec<TestOp>)> = vec![
            (None, vec![(1, 10, "message.send", id(40), json!({"channel_id": chat, "text": "hello", "entities": []}))]),
            (
                None,
                vec![(
                    1,
                    10,
                    "message.send",
                    id(41),
                    json!({"channel_id": chat, "text": "an aside", "visibility": {"mode": "system_only"}, "entities": []}),
                )],
            ),
            (
                Some(pushed.clone()),
                vec![(
                    1,
                    10,
                    "reaction.add",
                    id(40),
                    json!({"target_type": "message", "target_id": id(40), "member_id": id(90), "emoji": "x"}),
                )],
            ),
            (
                None,
                vec![
                    (
                        2,
                        10,
                        "message.send",
                        id(42),
                        json!({"channel_id": other, "text": "from account 2", "entities": []}),
                    ),
                    (1, 10, "message.edit", id(42), json!({"message_id": id(42), "text": "edited", "entities": []})),
                ],
            ),
            (
                None,
                vec![(
                    1,
                    10,
                    "channel.set_permission",
                    other.clone(),
                    json!({"target_type": "account", "target_id": id(2), "allow": [], "deny": ["view"]}),
                )],
            ),
            (
                None,
                vec![
                    // A guest: not a member, but an account override on one channel gives account 3
                    // the space's scope, so its scope list changes without any `space.*` op.
                    (
                        1,
                        10,
                        "channel.set_permission",
                        chat.clone(),
                        json!({"target_type": "account", "target_id": id(3), "allow": ["view"], "deny": []}),
                    ),
                ],
            ),
            (
                None,
                vec![(
                    1,
                    10,
                    "space.set_permission",
                    id(10),
                    json!({"target_type": "role", "target_id": "everyone", "deny": ["history"], "allow": []}),
                )],
            ),
            (None, vec![(1, 10, "space.leave", id(10), json!({"account_id": id(2)}))]),
            (None, vec![(1, 10, "space.join", id(10), json!({"account_id": id(2)}))]),
            (
                None,
                vec![(
                    1,
                    10,
                    "read.mark",
                    id(40),
                    json!({"channel_id": chat, "message_id": id(40), "reader_member_id": ""}),
                )],
            ),
            (None, vec![(1, 10, "message.delete", id(41), json!({})), (1, 10, "message.restore", id(41), json!({}))]),
            (None, vec![(1, 10, "space.set_role", id(10), json!({"account_id": id(2), "role": "admin"}))]),
            (
                None,
                vec![(
                    1,
                    10,
                    "message.send",
                    id(43),
                    json!({"channel_id": chat, "text": "public again", "entities": [], "reply_to": id(41)}),
                )],
            ),
        ];
        let mut batches: Vec<(Option<String>, Vec<ScopedOp>)> = raw
            .into_iter()
            .map(|(skip, ops)| {
                (
                    skip,
                    ops.into_iter().map(|(a, s, kind, entity, payload)| (a, scope(s), kind, entity, payload)).collect(),
                )
            })
            .collect();
        batches.push((
            None,
            vec![(
                1,
                scope(10),
                "channel.set_permission",
                chat.clone(),
                // The guest's last override: its scope list loses the space, and the index must
                // lose the pair too (that is what the final consistency check walks).
                json!({"target_type": "account", "target_id": id(3), "allow": [], "deny": ["view"]}),
            )],
        ));
        batches.push((
            None,
            vec![
                // The two scopes every device holds, neither of them a space's.
                (1, format!("account:{}", id(1)), "member.create", id(70), json!({"name": "Kai"})),
                (1, "server".to_string(), "emoji.create", id(71), json!({"name": "wave", "blob_hash": "a".repeat(64)})),
            ],
        ));
        batches.push((
            None,
            vec![
                // One batch spanning two spaces; account 2 is only in the first.
                (
                    1,
                    scope(10),
                    "message.send",
                    id(44),
                    json!({"channel_id": chat.clone(), "text": "in ten", "entities": []}),
                ),
                (
                    1,
                    scope(11),
                    "message.send",
                    id(45),
                    json!({"channel_id": second.clone(), "text": "in eleven", "entities": []}),
                ),
            ],
        ));
        for (i, (skip, ops)) in batches.into_iter().enumerate() {
            let (mut a, mut b) = (None, None);
            for (n, fixture) in both.iter_mut().enumerate() {
                let result = fixture.batch_at(n == 1, skip.as_deref(), ops.clone());
                if n == 0 {
                    a = Some(result.map(|_| fixture.frames()));
                } else {
                    b = Some(result.map(|_| fixture.frames()));
                }
            }
            let (a, b) = (a.unwrap().unwrap(), b.unwrap().unwrap());
            assert_eq!(a, b, "batch {i} ({skip:?}) sent different frames");
        }
        // And the index is in step with what the reference walked, guest included.
        let peers = both[0].s.peers.lock().unwrap();
        let pairs: usize = peers.by_device.values().map(|p| p.scopes.len()).sum();
        assert_eq!(peers.index_size(), pairs, "every scope of every device is indexed exactly once");
        assert!(
            !peers.by_device[&id(31)].scopes.contains(&scope(10)),
            "the guest lost the space with its last override, and the index lost it too"
        );
    }
    /// G3b step 5: a device signed out *while* its catch-up pages are being read cannot receive ops
    /// accepted after the sign-out. The pages come from a snapshot that knew nothing of the
    /// sign-out; the writer-held handoff rechecks the device before anything is queued, and because
    /// acceptance and the sign-out need that same writer, nothing accepted after it can be in the
    /// frames either. The test signs one device out in the middle of a long build.
    ///
    /// The database is file-backed so the build reads through its own snapshot connection, as it
    /// does in production: with a private in-memory database the snapshot borrows the writer, and
    /// the sign-out could then only land after the handoff (a race, not a test).
    #[test]
    fn a_device_signed_out_during_its_pages_receives_no_later_ops() {
        let dir = crate::app::TestDir::new("signed-out-pages");
        let mut cfg = Config::default();
        cfg.server.data_dir = dir.path().to_path_buf();
        cfg.server.db_readers = 1;
        let mut conn = crate::db::open(&cfg.db_path()).unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,created_at) VALUES (?1,'system',0)", [id(1)]).unwrap();
        conn.execute(
            "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
             VALUES (?1,?2,?1,?1,'cli','key',0)",
            rusqlite::params![id(9), id(1)],
        )
        .unwrap();
        let s = Shared::new(conn, cfg).unwrap();
        let (queue, mut rx) = queue::Queue::new(0, 0);
        let session = ingest::Session {
            caps: Vec::new(),
            account_id: id(1),
            device_id: id(9),
            sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
        };
        {
            let conn = s.db.write(Class::Ingest);
            apply(&conn, 1, 10, "space.create", &id(10), json!({"name": "Club", "kind": "shared"}));
            apply(&conn, 1, 10, "channel.create", &id(20), json!({"space_id": id(10), "kind": "text", "name": "chat"}));
            crate::access::scope::grant(&conn, &id(1), &scope(10)).unwrap();
            // A long scope, inserted without projection: the build only has to read and filter it
            // (a message whose row is not projected yet is visible to the space's members), which
            // keeps the pagination long enough for the sign-out to land inside it.
            for n in 0..40_000i64 {
                let mut op = Op {
                    id: new_id(n as u64 + 900_000, [242; 10]),
                    kind: "message.send".into(),
                    v: 1,
                    scope: scope(10),
                    entity_id: Some(new_id(n as u64 + 800_000, [243; 10])),
                    hlc: chorus_core::hlc::Hlc::new(n as u64 + 10, 0, 1),
                    device_at: n + 10,
                    tz_offset_min: 0,
                    mono: None,
                    boot_id: None,
                    time_source: TimeSource::Auto,
                    seen_seq: 0,
                    member_id: None,
                    payload: json!({"channel_id": id(20), "text": "x", "entities": []}),
                    seq: None,
                    account_id: Some(id(1)),
                    device_id: Some(id(200)),
                    occurred_at: Some(n + 10),
                    received_at: Some(n + 10),
                    unit: Vec::new(),
                };
                op.seq = Some(oplog::insert(&conn, &op, false, false).unwrap());
            }
            let scopes = ingest::scopes_of(&conn, &id(1)).unwrap();
            register(
                &s,
                &conn,
                &queue,
                &id(1),
                &id(9),
                scopes,
                None,
                Vec::new(),
                &std::sync::atomic::AtomicBool::new(false),
            );
        }
        let worker = s.clone();
        let q = queue.clone();
        let scope_id = scope(10);
        let socket_session = session.clone();
        let pulling = std::thread::spawn(move || {
            // The socket's own pull path: a segment or more, then the writer handoff, which
            // rechecks that the device is still signed in before anything is queued.
            let mut socket = SocketSession {
                unsigned: None,
                signed: None,
                me: Some(socket_session),
                window: None,
                tab: TabFence::default(),
                close: Arc::default(),
                gone: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                catchup: None,
                spool: None,
                hello_started: None,
                sent_before: 0,
            };
            let mut step = socket.dispatch(&worker, &q, Frame::Pull { scope: scope_id, after: 0 })?;
            while matches!(step, SocketStep::Again | SocketStep::Drain) {
                step = socket.advance(&worker, &q)?;
            }
            anyhow::Ok(step)
        });
        // Wait until the pull has paused the scope (its first writer block is done, so it is or is
        // about to be reading pages), then sign the device out and accept one more op, all under
        // the writer the handoff will have to wait for.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            assert!(std::time::Instant::now() < deadline, "the pull never started");
            if s.peers.lock().unwrap().get(&id(9)).is_some_and(|p| p.paused.contains(&scope(10))) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_micros(100));
        }
        {
            let conn = s.db.write(Class::Ingest);
            crate::auth::revoke_device(&conn, &id(9), now_ms(), false).unwrap();
            apply(
                &conn,
                1,
                10,
                "message.send",
                &new_id(123_456, [244; 10]),
                json!({"channel_id": id(20), "text": "after the sign-out", "entities": []}),
            );
            assert!(!crate::auth::device_active(&conn, &id(9)));
        }
        let step = pulling.join().unwrap().unwrap();
        assert!(matches!(step, SocketStep::Close), "the handoff closes a signed-out device instead of paging it");
        let mut frames = Vec::new();
        let counters = queue.counters();
        while let Ok(queued) = rx.try_recv() {
            let (item, written) = queued.take(&counters);
            written();
            if let Outgoing::Sync(frame) = item {
                frames.push(*frame);
            }
        }
        assert!(
            frames.iter().all(|f| !matches!(f, Frame::Ops { .. })),
            "no ops frame was queued for a device signed out during its pages: {} frames",
            frames.len()
        );
        assert!(
            frames.iter().any(|f| matches!(f, Frame::Error { code, .. } if code == "unauthenticated")),
            "it is told why"
        );
        drop(rx);
        s.shutdown();
        drop(s);
    }

    /// A real listener with the real router, one enrolled system device, and its token and id.
    async fn socket_server() -> (AppState, String, String, String) {
        socket_server_with(|_| {}).await
    }

    async fn socket_server_with(adjust: impl FnOnce(&mut Config)) -> (AppState, String, String, String) {
        let mut cfg = Config::default();
        adjust(&mut cfg);
        socket_server_on(crate::db::open_memory().unwrap(), cfg).await
    }

    /// [`socket_server`] on a connection the test opened (a file database another connection can
    /// lock, for one).
    async fn socket_server_on(mut conn: Connection, cfg: Config) -> (AppState, String, String, String) {
        use base64::Engine as _;
        use p256::pkcs8::EncodePublicKey as _;
        crate::db::migrate(&mut conn).unwrap();
        crate::db::set_meta(&conn, "instance_id", "test").unwrap();
        crate::db::set_meta(&conn, "epoch", "1").unwrap();
        let s = Shared::new(conn, cfg).unwrap();
        let (token, device) = {
            let mut conn = s.db.write(Class::Other);
            let code = crate::auth::create_invite(
                &conn,
                crate::auth::InviteKind::System,
                None,
                "t",
                crate::auth::INVITE_TTL_MS,
                1,
                now_ms(),
            )
            .unwrap();
            let sk = p256::ecdsa::SigningKey::from_slice(&[7u8; 32]).unwrap();
            let key = base64::engine::general_purpose::STANDARD
                .encode(sk.verifying_key().to_public_key_der().unwrap().as_bytes());
            let enrolled = crate::auth::redeem(
                &mut conn,
                &code,
                &crate::auth::DeviceIn { name: "d".into(), platform: "cli".into(), public_key: key },
                Some(&crate::auth::AccountIn {
                    display_name: Some("sys".into()),
                    handle: Some("sys".into()),
                    kind: None,
                }),
                now_ms(),
                30 * 86_400_000,
            )
            .unwrap();
            (enrolled.session.clone(), enrolled.device_id.clone())
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = listener.local_addr().unwrap().to_string();
        let router = super::super::router(s.clone());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (s, base, token, device)
    }

    fn hello_frame(device: &str, token: &str) -> String {
        let mut store = chorus_core::sync::MemStore::default();
        let hello = chorus_core::sync::ClientEngine::new(device).on_connect(
            &mut store,
            chorus_core::sync::ClockReading { wall: now_ms(), mono: None, boot_id: None },
            token,
        );
        serde_json::to_string(&hello).unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_push_waiting_for_the_writer_is_fenced_by_a_newer_hello() {
        fn take_frame(queue: &queue::Queue, rx: &mut mpsc::UnboundedReceiver<queue::Queued>) -> Frame {
            let counters = queue.counters();
            let (out, written) = rx.try_recv().expect("a queued frame").take(&counters);
            written();
            let Outgoing::Sync(frame) = out else { panic!("expected a sync frame") };
            *frame
        }

        let (s, _, token, device) = socket_server().await;
        let hello = |fence| {
            let mut frame: serde_json::Value = serde_json::from_str(&hello_frame(&device, &token)).unwrap();
            frame["fence"] = json!(fence);
            frame["epoch"] = json!("old epoch"); // registers during hello, no paged catch-up
            serde_json::from_value(frame).unwrap()
        };
        let new_session = || {
            SocketSession::new(
                Unsigned::take(&s, "fence-test".into()).unwrap(),
                Arc::new(std::sync::atomic::AtomicBool::new(false)),
            )
        };
        let (old_queue, mut old_rx) = queue::Queue::new(0, 0);
        let mut old = new_session();
        assert!(matches!(old.dispatch(&s, &old_queue, hello(1)).unwrap(), SocketStep::Continue));
        assert!(matches!(take_frame(&old_queue, &mut old_rx), Frame::Welcome { .. }));
        let account = old.me.as_ref().unwrap().account_id.clone();
        let scope = format!("account:{account}");

        // A separate device queue subscribed to this account's scope catches any live fan-out.
        let (observer, mut observer_rx) = queue::Queue::new(0, 0);
        register(
            &s,
            &s.db.write(Class::Other),
            &observer,
            &account,
            &id(99),
            vec![scope.clone()],
            None,
            Vec::new(),
            &std::sync::atomic::AtomicBool::new(false),
        );
        let now = now_ms();
        let member = new_id(now as u64, [99; 10]);
        let op = Op {
            id: new_id(now as u64, [100; 10]),
            kind: "member.create".into(),
            v: 1,
            scope,
            entity_id: Some(member.clone()),
            hlc: chorus_core::hlc::Hlc::new(now as u64, 0, 1),
            device_at: now,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload: json!({"name": "Kai"}),
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        };
        let push_frame = |batch: &str| Frame::Push { batch: batch.into(), ops: vec![op.clone()], restore: false };
        const BATCH: &str = "waiting-for-writer-fence-test";
        let gate = test_hooks::Gate::new();
        *test_hooks::HOLD_PUSH.lock().unwrap() = Some((BATCH.into(), gate.clone()));
        let waiting = {
            let s = s.clone();
            let queue = old_queue.clone();
            let frame = push_frame(BATCH);
            tokio::task::spawn_blocking(move || old.dispatch(&s, &queue, frame))
        };
        let entered = tokio::time::timeout(SETUP_WAIT, gate.entered.notified()).await;

        let (new_queue, mut new_rx) = queue::Queue::new(0, 0);
        let mut new = new_session();
        let admitted = entered.as_ref().ok().map(|_| new.dispatch(&s, &new_queue, hello(2)));
        gate.release();
        *test_hooks::HOLD_PUSH.lock().unwrap() = None;

        entered.expect("the old push reached the writer gate");
        assert!(matches!(admitted.unwrap().unwrap(), SocketStep::Continue));
        assert!(matches!(take_frame(&new_queue, &mut new_rx), Frame::Welcome { .. }));
        assert!(matches!(waiting.await.unwrap().unwrap(), SocketStep::Close));
        assert!(matches!(take_frame(&old_queue, &mut old_rx), Frame::Error { code, .. } if code == STALE_TAB));
        assert!(old_rx.try_recv().is_err(), "no ack for the stale batch");
        assert!(observer_rx.try_recv().is_err(), "no fan-out for the stale batch");
        {
            let conn = s.db.read(Class::Other);
            let counts: (i64, i64) = conn
                .query_row(
                    "SELECT (SELECT count(*) FROM op WHERE id = ?1), (SELECT count(*) FROM member WHERE id = ?2)",
                    rusqlite::params![op.id, member],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(counts, (0, 0), "no stored or projected row for the stale batch");
        }

        assert!(matches!(new.dispatch(&s, &new_queue, push_frame("current")).unwrap(), SocketStep::Continue));
        assert!(matches!(
            take_frame(&new_queue, &mut new_rx),
            Frame::Ack { results, .. } if results.len() == 1 && results[0].id == op.id && results[0].seq.is_some()
        ));
        assert!(matches!(
            take_frame(&observer, &mut observer_rx),
            Frame::Ops { ops, .. } if ops.iter().any(|o| o.id == op.id)
        ));
        s.shutdown();
    }

    /// The bound on a setup wait. The property each test asserts is never this wait: the hello is
    /// how the test gets to its subject.
    const SETUP_WAIT: std::time::Duration = std::time::Duration::from_secs(300);

    type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

    /// Wait until the server has registered `device` as a peer, discarding the hello's frames. The
    /// whole lib test binary runs in parallel, and a hello runs on a `spawn_blocking` thread: when
    /// the machine (or another lane's build) starves it the frames can be late by minutes, so the
    /// bound is generous and a timeout panics with what the server was doing - a real hang cannot
    /// hide behind the allowance.
    async fn wait_registered(s: &AppState, ws: &mut Ws, device: &str) {
        use futures_util::StreamExt;
        let deadline = tokio::time::Instant::now() + SETUP_WAIT;
        let mut check_peer = tokio::time::interval(std::time::Duration::from_millis(10));
        loop {
            if s.peers.lock().unwrap_or_else(|e| e.into_inner()).by_device.contains_key(device) {
                return;
            }
            // Registration can follow the last catch-up frame. Keep checking this device's
            // registration while the socket is idle as well as while draining its frames.
            let frame = tokio::select! {
                _ = check_peer.tick() => continue,
                frame = tokio::time::timeout_at(deadline, ws.next()) => frame,
            };
            match frame {
                Ok(Some(Ok(_))) => {}
                other => {
                    let signed: Vec<usize> = s.sockets().by_account.values().map(Vec::len).collect();
                    let queues: Vec<(usize, usize, bool)> = s
                        .queues
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .values()
                        .map(|q| (q.queued_bytes(), q.paged_outstanding(), q.closed()))
                        .collect();
                    panic!(
                        "the hello for {device} did not register ({other:?}): peers={}, signed={signed:?}, \
                         queues={queues:?}, spool permits={}",
                        s.peers.lock().unwrap_or_else(|e| e.into_inner()).len(),
                        s.spools.permits_in_use(),
                    );
                }
            }
        }
    }

    /// A hello whose work is still queued for its lane when the client goes away is not run, and the
    /// dead socket is never registered as a peer: reconnect churn must not spend the one catch-up
    /// lane on sockets nobody is reading.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_hello_queued_for_a_socket_that_closed_never_runs() {
        use futures_util::SinkExt;
        let (s, base, token, device) = socket_server().await;
        // hold the catch-up lane, so the hello waits for it
        let held = s.work_slots[WorkLane::Catchup as usize].clone().acquire_owned().await.unwrap();
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(s.peers.lock().unwrap().len(), 0, "nothing is registered while the hello waits");
        drop(ws); // the client goes away while its hello waits for the lane
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        drop(held);
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert_eq!(s.peers.lock().unwrap().len(), 0, "a socket that closed is never registered as a peer");
        // the hello never ran: it is the only thing that writes the device's clock offset
        let offset: i64 =
            s.db.read(Class::Other)
                .query_row("SELECT clock_offset_ms FROM device WHERE id=?1", [&device], |r| r.get(0))
                .unwrap();
        assert_eq!(offset, 0, "no catch-up or registration was done for it");
        s.shutdown();
    }

    /// A1/4d: the registration and the liveness decision are made together. `register` checks the
    /// socket's flag under the peers lock while still holding the writer, so a hello whose blocking
    /// work outlived its socket cannot insert a peer teardown has already passed.
    #[test]
    fn a_registration_for_a_socket_that_is_gone_leaves_no_peer() {
        let fixture = Fixture::new(&[1], &[(1, 2)]);
        let s = &fixture.s;
        let conn = s.db.write(Class::Ingest);
        let scopes = ingest::scopes_of(&conn, &id(1)).unwrap();
        let (queue, _rx) = queue::Queue::new(0, 0);
        let gone = std::sync::atomic::AtomicBool::new(true);
        register(s, &conn, &queue, &id(1), &id(3), scopes.clone(), None, Vec::new(), &gone);
        assert!(s.peers.lock().unwrap().get(&id(3)).is_none(), "a socket that is gone is never a peer");
        let live = std::sync::atomic::AtomicBool::new(false);
        register(s, &conn, &queue, &id(1), &id(3), scopes, None, Vec::new(), &live);
        assert!(s.peers.lock().unwrap().get(&id(3)).is_some(), "a live socket is registered");
        drop(conn);
    }

    /// A6/4b: frames pipelined while the socket's work waits for a lane are bounded, so one socket
    /// cannot accumulate memory before its Hello or during a catch-up. A client that keeps sending
    /// is closed (`rate_limited`) and is never registered as a peer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pipelined_frames_are_bounded_while_the_work_waits() {
        use futures_util::{SinkExt, StreamExt};
        let (s, base, token, device) = socket_server().await;
        // Hold the catch-up lane so the hello's dispatch stays queued while the frames arrive.
        let held = s.work_slots[WorkLane::Catchup as usize].clone().acquire_owned().await.unwrap();
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
        let padding = "y".repeat(64 * 1024);
        for _ in 0..24 {
            let frame = format!(r#"{{"t":"pull","scope":"space:x","after":0,"padding":"{padding}"}}"#);
            if ws.send(tokio_tungstenite::tungstenite::Message::Text(frame.into())).await.is_err() {
                break;
            }
        }
        let mut closed = false;
        for _ in 0..20 {
            match tokio::time::timeout(std::time::Duration::from_millis(500), ws.next()).await {
                Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                    if text.contains("rate_limited") {
                        closed = true;
                        break;
                    }
                }
                Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) => {
                    closed = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(closed, "the flooding socket was closed while its work waited for the lane");
        drop(held);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(s.peers.lock().unwrap().len(), 0, "nothing of it was registered");
        s.shutdown();
    }

    /// Ha2/Hb4: a socket waiting in `Drain` must notice that its client went away or that its
    /// writer ended, and the writer must release what is still queued when it goes; otherwise the
    /// wait outlives the socket and keeps its `Signed` slot for ever. Here a pull's paged segment
    /// is blocked in the writer and a second item is queued behind it, so the writer's failure
    /// releases only the prefix: a wait that watched `progress` alone would keep waiting forever.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_client_that_disappears_during_drain_is_torn_down() {
        use futures_util::SinkExt;
        let dir = crate::app::TestDir::new("drain-close");
        let (s, base, token, device) = socket_server_with(|cfg| {
            cfg.server.data_dir = dir.path().to_path_buf();
            // room 0: any queued byte (a paged prefix is charged 64) makes `advance` drain, and
            // one page per segment keeps the queue busy while the client reads nothing.
            cfg.server.sync_queue_bytes = 0;
            cfg.server.sync_catchup_pages = 1;
        })
        .await;
        let account: String = {
            let conn = s.db.read(Class::Other);
            conn.query_row("SELECT account_id FROM device WHERE id=?1", [&device], |r| r.get(0)).unwrap()
        };
        // A small history, so the hello's own catch-up completes and the socket is registered.
        {
            let conn = s.db.write(Class::Ingest);
            let now = now_ms();
            crate::access::scope::grant(&conn, &account, &scope(10)).unwrap();
            ingest::server_op(
                &conn,
                &account,
                "space.create",
                &scope(10),
                Some(&id(10)),
                json!({"name": "Club", "kind": "shared"}),
                now,
            )
            .unwrap();
            ingest::server_op(
                &conn,
                &account,
                "channel.create",
                &scope(10),
                Some(&id(20)),
                json!({"space_id": id(10), "kind": "text", "name": "chat"}),
                now,
            )
            .unwrap();
            ingest::server_op(
                &conn,
                &account,
                "message.send",
                &scope(10),
                Some(&id(30)),
                json!({"channel_id": id(20), "text": "hello", "entities": []}),
                now,
            )
            .unwrap();
        }
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
        // Read the hello's frames until it is registered as a peer.
        wait_registered(&s, &mut ws, &device).await;
        // A history worth many segments, inserted raw: the pull only has to read and page it.
        {
            let conn = s.db.write(Class::Ingest);
            conn.execute_batch("SAVEPOINT pull_drain").unwrap();
            for n in 0..8000u64 {
                let mut op = Op {
                    id: new_id(n + 900_000, [246; 10]),
                    kind: "message.send".into(),
                    v: 1,
                    scope: scope(10),
                    entity_id: Some(new_id(n + 800_000, [247; 10])),
                    hlc: Hlc::new(n + 10, 0, 1),
                    device_at: (n + 10) as i64,
                    tz_offset_min: 0,
                    mono: None,
                    boot_id: None,
                    time_source: TimeSource::Auto,
                    seen_seq: 0,
                    member_id: None,
                    payload: json!({"channel_id": id(20), "text": "x".repeat(1024), "entities": []}),
                    seq: None,
                    account_id: Some(account.clone()),
                    device_id: Some(device.clone()),
                    occurred_at: Some((n + 10) as i64),
                    received_at: Some((n + 10) as i64),
                    unit: Vec::new(),
                };
                op.seq = Some(oplog::insert(&conn, &op, false, false).unwrap());
            }
            conn.execute_batch("RELEASE pull_drain").unwrap();
        }
        // The pull: from here the client reads nothing, so the writer blocks on its first paged
        // segment and the socket waits in `Drain`.
        let pull = Frame::Pull { scope: scope(10), after: 0 };
        ws.send(tokio_tungstenite::tungstenite::Message::Text(serde_json::to_string(&pull).unwrap().into()))
            .await
            .unwrap();
        let start = std::time::Instant::now();
        loop {
            let stuck = s.queues.lock().unwrap().values().any(|q| q.paged_outstanding() > 0);
            if stuck {
                // Still in hand once the socket buffers had time to absorb what was already
                // written: the writer is blocked on a segment, so anything queued now stays queued.
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                if s.queues.lock().unwrap().values().any(|q| q.paged_outstanding() > 0) {
                    break;
                }
            }
            assert!(
                start.elapsed() < std::time::Duration::from_secs(60),
                "the writer never got stuck on the pull's segment"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        // One small item behind the blocked prefix. The writer's failure releases only the prefix,
        // so a wait that watches `progress` alone keeps waiting on this one.
        let queue =
            s.queues.lock().unwrap().values().find(|q| q.paged_outstanding() > 0).cloned().expect("the pull's queue");
        assert!(queue.ops(Frame::Pong { server_time: 0 }, 1, 4096), "a frame behind the prefix");
        let signed = || -> usize { s.sockets().by_account.values().map(Vec::len).sum() };
        assert!(signed() > 0, "the socket is signed in while it catches up");
        drop(ws); // the client goes away without a close frame
        let start = std::time::Instant::now();
        loop {
            if signed() == 0 {
                break;
            }
            assert!(
                start.elapsed() < std::time::Duration::from_secs(10),
                "a socket waiting in Drain was never torn down"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(s.peers.lock().unwrap().len(), 0, "nothing is left registered");
        s.shutdown();
    }

    /// Hb2: typing work is a droppable round trip, not a wait the socket cannot leave. With every
    /// Read permit held, a typing frame waits in the socket's select; the client then goes and the
    /// work is cancelled before it ever reaches the database. On the parent the loop awaited the
    /// lane outside its select, so the frame was still run for a socket that had gone.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn typing_work_stops_when_the_client_closes_while_it_waits() {
        use futures_util::SinkExt;
        let (s, base, token, device) = socket_server().await;
        test_hooks::TYPING_RAN.store(0, Relaxed);
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
        wait_registered(&s, &mut ws, &device).await;
        // Hold every Read permit: the typing work must be waiting for one.
        let mut held = Vec::new();
        while let Ok(permit) = s.work_slots[WorkLane::Read as usize].clone().try_acquire_owned() {
            held.push(permit);
        }
        assert!(!held.is_empty(), "the Read lane has permits to hold");
        ws.send(tokio_tungstenite::tungstenite::Message::Text(json!({"t": "typing"}).to_string().into()))
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        drop(ws);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        drop(held); // the lane frees up: the typing work must already have been cancelled
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(test_hooks::TYPING_RAN.load(Relaxed), 0, "typing work ran for a socket whose client had gone");
        s.shutdown();
    }

    /// Hb3: a socket that closes while its hello runs on the blocking thread must take no `Signed`
    /// slot - taking one past the account's limit evicts a healthy socket. The hello is held after
    /// authentication, the client goes, the hello is released: the healthy socket (the account's
    /// only slot) must stay.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_socket_that_closes_during_its_hello_cannot_evict_a_healthy_one() {
        use futures_util::{SinkExt, StreamExt};
        let (s, base, token, device) = socket_server_with(|cfg| {
            cfg.security.sync_sockets_per_account = Some(1);
        })
        .await;
        let (mut healthy, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        healthy.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
        wait_registered(&s, &mut healthy, &device).await;
        let gate = test_hooks::Gate::new();
        *test_hooks::HOLD_HELLO.lock().unwrap_or_else(|e| e.into_inner()) = Some((token.clone(), gate.clone()));
        let (mut dying, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        dying.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await; // it is held in hello_start
        drop(dying);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await; // the runner sees it
        gate.release();
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let signed: usize = s.sockets().by_account.values().map(Vec::len).sum();
        *test_hooks::HOLD_HELLO.lock().unwrap_or_else(|e| e.into_inner()) = None;
        assert_eq!(signed, 1, "the closed socket took no slot; the healthy one kept its only one");
        // and the healthy socket is still served
        healthy
            .send(tokio_tungstenite::tungstenite::Message::Text(
                serde_json::to_string(&Frame::Ping {
                    clock: chorus_core::sync::ClockReading { wall: now_ms(), mono: None, boot_id: None },
                })
                .unwrap()
                .into(),
            ))
            .await
            .unwrap();
        let mut pong = false;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while !pong {
            match tokio::time::timeout_at(deadline, healthy.next()).await {
                Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                    pong = serde_json::from_str::<Frame>(&text).is_ok_and(|f| matches!(f, Frame::Pong { .. }));
                }
                Ok(Some(Ok(_))) => {}
                _ => break,
            }
        }
        assert!(pong, "the healthy socket still answers");
        s.shutdown();
    }

    /// The account of `device`, sealed as its first root leaves it (`accounts::mark_sealed`), with an
    /// op holding an envelope right behind the root, in one commit. No projection runs, so the
    /// visibility witness does not move: the gate check alone has to stop the page.
    fn seal_with_an_envelope(s: &AppState, device: &str) -> (String, String) {
        let conn = s.db.write(Class::Other);
        let account: String =
            conn.query_row("SELECT account_id FROM device WHERE id = ?1", [device], |r| r.get(0)).unwrap();
        let now = now_ms();
        let sealed = Op {
            id: new_id(now as u64, rand::random()),
            kind: "member.create".into(),
            v: 1,
            scope: format!("account:{account}"),
            entity_id: Some(new_id(now as u64, rand::random())),
            hlc: Hlc::new(now as u64, 0, 1),
            device_at: now,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: chorus_core::time::TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload: json!({"name": {"$s": 1, "k": "AAAAAAAAAAAAAAAAAAAAAA", "n": "AAAAAAAAAAAAAAAA", "c": "AAAA"}}),
            seq: None,
            account_id: Some(account.clone()),
            device_id: Some("another".into()),
            occurred_at: Some(now),
            received_at: Some(now),
            unit: Vec::new(),
        };
        let key_root = Op { kind: "key.root".into(), payload: json!({"epoch": 1}), ..sealed.clone() };
        conn.execute_batch("BEGIN").unwrap();
        crate::accounts::mark_sealed(&conn, &account, &key_root).unwrap();
        oplog::insert(&conn, &sealed, false, true).unwrap();
        conn.execute_batch("COMMIT").unwrap();
        (account, sealed.id)
    }

    /// Every frame until the socket closes (or 5 s pass).
    async fn frames_until_closed(
        ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    ) -> (Vec<Frame>, bool) {
        use futures_util::StreamExt;
        let mut out = Vec::new();
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(5), ws.next()).await {
                Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(t)))) => {
                    out.push(serde_json::from_str(&t).unwrap())
                }
                Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_)) | Err(_))) | Ok(None) => {
                    return (out, true);
                }
                Ok(Some(Ok(_))) => {}
                Err(_) => return (out, false),
            }
        }
    }

    fn assert_stopped_at_the_gate(frames: &[Frame], closed: bool, sealed: &str, what: &str) {
        assert!(closed, "{what}: the socket is closed");
        assert!(
            !frames.iter().any(|f| matches!(f, Frame::Ops { ops, .. } if ops.iter().any(|o| o.id == sealed))),
            "{what}: no envelope went out"
        );
        assert!(
            matches!(frames.last(), Some(Frame::Error { code, .. }) if code == "upgrade_required"),
            "{what}: told why: {:?}",
            frames.last()
        );
    }

    /// E2a r2 (Astra 3, Hydrogen 4): a root applied after a hello's welcome and before its socket is
    /// listed finds nothing to close. The socket checks again once it is listed, so it goes too.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_root_during_hello_admission_closes_the_socket_below_the_gate() {
        use futures_util::SinkExt;
        let (s, base, token, device) = socket_server().await;
        let gate = test_hooks::Gate::new();
        *test_hooks::HOLD_SIGNED.lock().unwrap_or_else(|e| e.into_inner()) = Some((token.clone(), gate.clone()));
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
        gate.entered.notified().await;
        let (account, sealed) = seal_with_an_envelope(&s, &device);
        close_below_gate(&s, &account, &["seal1".to_string()]); // what the root's batch does: nobody is listed
        *test_hooks::HOLD_SIGNED.lock().unwrap_or_else(|e| e.into_inner()) = None;
        gate.release();
        let (frames, closed) = frames_until_closed(&mut ws).await;
        assert!(matches!(&frames[0], Frame::Welcome { read_only: None, .. }), "welcomed before the root");
        assert_stopped_at_the_gate(&frames, closed, &sealed, "admission");

        // the next hello is told, and a later root does not disconnect a socket already told
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        close_below_gate(&s, &account, &["seal1".to_string()]);
        let (frames, closed) = frames_until_closed(&mut ws).await;
        assert!(matches!(&frames[0], Frame::Welcome { read_only: Some(r), .. } if r == "upgrade_required"));
        assert!(!closed, "a rotation is no news to it");
        s.shutdown();
    }

    /// The same root while a staged catch-up segment waits for the writer, before the root's batch has
    /// closed anything: the publish asks the gate again under the writer, so neither the staged
    /// page nor the tail the handoff would read goes out.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_root_during_a_staged_catch_up_publishes_nothing_below_the_gate() {
        use futures_util::SinkExt;
        let (s, base, token, device) = socket_server().await;
        let gate = test_hooks::Gate::new();
        *test_hooks::HOLD_PUBLISH.lock().unwrap_or_else(|e| e.into_inner()) = Some((device.clone(), gate.clone()));
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
        gate.entered.notified().await;
        let (_, sealed) = seal_with_an_envelope(&s, &device);
        *test_hooks::HOLD_PUBLISH.lock().unwrap_or_else(|e| e.into_inner()) = None;
        gate.release();
        let (frames, closed) = frames_until_closed(&mut ws).await;
        assert_stopped_at_the_gate(&frames, closed, &sealed, "staged catch-up");
        assert!(!frames.iter().any(|f| matches!(f, Frame::Caught { .. })), "nor a capable digest");
        s.shutdown();
    }

    /// A close that lands between the handoff's last check and `register` must leave no peer: the
    /// registration checks the socket's flag under the peers lock while still holding the writer.
    /// Driven through the real `advance` - a test-only hold sits just before the registration, the
    /// client goes, the hold is released - rather than through `register` with the flag preset.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_close_before_the_registration_leaves_no_peer() {
        use futures_util::SinkExt;
        let (s, base, token, device) = socket_server().await;
        let gate = test_hooks::Gate::new();
        *test_hooks::HOLD_REGISTER.lock().unwrap_or_else(|e| e.into_inner()) = Some((device.clone(), gate.clone()));
        test_hooks::REGISTER_HELD.store(false, Relaxed);
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
        // The hello's catch-up is empty, so it reaches the handoff and is held before `register`.
        let start = std::time::Instant::now();
        while !test_hooks::REGISTER_HELD.load(Relaxed) {
            assert!(
                start.elapsed() < std::time::Duration::from_secs(10),
                "the hello never reached the registration hold"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(
            !s.peers.lock().unwrap().by_device.contains_key(&device),
            "nothing is registered before the hold is released"
        );
        drop(ws);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await; // the runner sets gone
        gate.release();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        *test_hooks::HOLD_REGISTER.lock().unwrap_or_else(|e| e.into_inner()) = None;
        assert!(
            !s.peers.lock().unwrap().by_device.contains_key(&device),
            "a socket that closed before its registration left a peer"
        );
        s.shutdown();
    }

    /// A clean close while a frame's work waits for a lane stops the socket: the pending loop sees
    /// the Close, marks the socket gone, cancels the queued work and tears down; the hello never
    /// runs (its device clock is untouched). (Hb5: nothing tested the Close arm of the pending
    /// loop.)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_close_frame_while_the_work_waits_stops_the_socket() {
        use futures_util::{SinkExt, StreamExt};
        let (s, base, token, device) = socket_server().await;
        let held = s.work_slots[WorkLane::Catchup as usize].clone().acquire_owned().await.unwrap();
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        ws.send(tokio_tungstenite::tungstenite::Message::Close(None)).await.unwrap();
        let closed = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(Ok(_)) = ws.next().await {}
        })
        .await;
        assert!(closed.is_ok(), "the socket is closed after the client's Close frame");
        drop(held);
        assert!(!s.peers.lock().unwrap().by_device.contains_key(&device), "the held hello never registered");
        let offset: i64 = {
            let conn = s.db.read(Class::Other);
            conn.query_row("SELECT clock_offset_ms FROM device WHERE id=?1", [&device], |r| r.get(0)).unwrap()
        };
        assert_eq!(offset, 0, "the held hello never ran");
        s.shutdown();
    }

    /// A queue overflow while a frame's work waits closes the socket with `slow_consumer`: the
    /// pending loop watches the queue, not only the client. (Hb5: the overflow arm had no test.)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_queue_overflow_while_the_work_waits_closes_the_socket() {
        use futures_util::{SinkExt, StreamExt};
        let (s, base, token, device) = socket_server().await;
        let held = s.work_slots[WorkLane::Catchup as usize].clone().acquire_owned().await.unwrap();
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        // Fill the socket's queue past its byte bound from its own sender, as a fan-out would.
        let queue = s.queues.lock().unwrap().values().next().cloned().expect("the socket's queue");
        assert!(queue.ops(Frame::Pong { server_time: 0 }, 1, 200_000), "one frame into an empty queue");
        assert!(!queue.ops(Frame::Pong { server_time: 0 }, 1, 200_000), "the next one crosses the bound");
        let mut code = None;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while code.is_none() {
            match tokio::time::timeout_at(deadline, ws.next()).await {
                Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                    if let Ok(Frame::Error { code: c, .. }) = serde_json::from_str::<Frame>(&text) {
                        code = Some(c);
                    }
                }
                Ok(Some(Ok(_))) => {}
                _ => break,
            }
        }
        drop(held);
        assert_eq!(code.as_deref(), Some("slow_consumer"), "the overflow is what closed the socket");
        s.shutdown();
    }

    /// A newer socket of the account evicts the oldest even while its work waits for a lane: the
    /// pending loop listens for the close notify. (Hb5: that arm had no test.)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_newer_socket_evicts_one_whose_work_waits() {
        use futures_util::{SinkExt, StreamExt};
        let (s, base, token, device) = socket_server_with(|cfg| {
            cfg.security.sync_sockets_per_account = Some(1);
        })
        .await;
        let (mut a, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        a.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
        wait_registered(&s, &mut a, &device).await;
        // A's typing work waits for every Read permit.
        let mut held = Vec::new();
        while let Ok(permit) = s.work_slots[WorkLane::Read as usize].clone().try_acquire_owned() {
            held.push(permit);
        }
        a.send(tokio_tungstenite::tungstenite::Message::Text(json!({"t": "typing"}).to_string().into())).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        // B signs in: the account's limit evicts A (the oldest), which is waiting.
        let (mut b, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        b.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
        let mut code = None;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while code.is_none() {
            match tokio::time::timeout_at(deadline, a.next()).await {
                Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                    if let Ok(Frame::Error { code: c, .. }) = serde_json::from_str::<Frame>(&text) {
                        code = Some(c);
                    }
                }
                Ok(Some(Ok(_))) => {}
                _ => break,
            }
        }
        drop(held);
        assert_eq!(code.as_deref(), Some("too_many_connections"), "the oldest socket is told why it goes");
        s.shutdown();
    }

    /// D-519. Another connection holding the write lock (a backup publishing its snapshot, `purge
    /// --online`, an operator command) used to reach a syncing device as `internal`: the push ran
    /// in a DEFERRED transaction, read first, and its upgrade to a write got `SQLITE_BUSY` at once,
    /// with no wait (`load_small` on Linux, the nightly backup's publish reservation). Now:
    /// 1. a lock held for less than `busy_timeout` is waited for, and the push is simply accepted;
    /// 2. a lock held longer is the retryable `busy` (never `internal`), for a push and for a hello;
    /// 3. once it is released, the device's reconnect and its resent push succeed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_database_locked_by_another_connection_is_waited_for_then_retried_never_internal() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message as WsMessage;

        /// The frames up to the first ack or error, which is returned (`None`: the socket ended).
        async fn answer(ws: &mut Ws) -> Option<Frame> {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                match tokio::time::timeout_at(deadline, ws.next()).await {
                    Ok(Some(Ok(WsMessage::Text(text)))) => {
                        if let Ok(f @ (Frame::Ack { .. } | Frame::Error { .. })) = serde_json::from_str::<Frame>(&text)
                        {
                            return Some(f);
                        }
                    }
                    Ok(Some(Ok(_))) => {}
                    _ => return None,
                }
            }
        }
        /// Hold the write lock on `path` the way another process does, until `release` is sent.
        fn hold_write_lock(path: std::path::PathBuf) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
            let (release, wait) = std::sync::mpsc::channel::<()>();
            let (held, is_held) = std::sync::mpsc::channel::<()>();
            let thread = std::thread::spawn(move || {
                let other = crate::db::open(&path).unwrap();
                other
                    .execute_batch(
                        "BEGIN IMMEDIATE; INSERT INTO server_meta(key, value) VALUES ('busy-test', '1')
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    )
                    .unwrap();
                held.send(()).unwrap();
                let _ = wait.recv();
                other.execute_batch("COMMIT").unwrap();
            });
            is_held.recv().expect("the other connection holds the write lock");
            (release, thread)
        }

        let dir = crate::app::TestDir::new("busy-sync");
        let mut cfg = Config::default();
        cfg.server.data_dir = dir.path().to_path_buf();
        let path = cfg.db_path();
        let (s, base, token, device) = socket_server_on(crate::db::open(&path).unwrap(), cfg).await;
        let set_timeout = |ms: u64| {
            s.db.write(Class::Other).busy_timeout(std::time::Duration::from_millis(ms)).unwrap();
        };
        let account: String =
            s.db.read(Class::Other)
                .query_row("SELECT account_id FROM device WHERE id = ?1", [&device], |r| r.get(0))
                .unwrap();
        let op = |n: u8| {
            let now = now_ms();
            Op {
                id: new_id(now as u64, [n; 10]),
                kind: "member.create".into(),
                v: 1,
                scope: format!("account:{account}"),
                entity_id: Some(new_id(now as u64, [n.wrapping_add(100); 10])),
                hlc: chorus_core::hlc::Hlc::new(now as u64, 0, 1),
                device_at: now,
                tz_offset_min: 0,
                mono: None,
                boot_id: None,
                time_source: TimeSource::Auto,
                seen_seq: 0,
                member_id: None,
                payload: json!({"name": format!("Kai {n}")}),
                seq: None,
                account_id: None,
                device_id: None,
                occurred_at: None,
                received_at: None,
                unit: Vec::new(),
            }
        };
        let push = |batch: &str, op: &Op| {
            let frame = Frame::Push { batch: batch.into(), ops: vec![op.clone()], restore: false };
            WsMessage::Text(serde_json::to_string(&frame).unwrap().into())
        };
        let stored = |op: &Op| -> bool {
            s.db.read(Class::Other)
                .query_row("SELECT count(*) FROM op WHERE id = ?1", [&op.id], |r| r.get::<_, i64>(0))
                .unwrap()
                == 1
        };
        let accepted = |frame: Option<Frame>, batch: &str| match frame {
            Some(Frame::Ack { batch: b, results }) => {
                assert_eq!(b, batch);
                assert!(results.iter().all(|r| r.error.is_none() && r.seq.is_some()), "accepted: {results:?}");
            }
            other => panic!("expected the ack of {batch}, got {other:?}"),
        };
        let connect = || async {
            let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
            ws.send(WsMessage::Text(hello_frame(&device, &token).into())).await.unwrap();
            ws
        };
        let mut ws = connect().await;
        wait_registered(&s, &mut ws, &device).await;

        // 1. Held for less than busy_timeout: waited for, not an error.
        set_timeout(30_000);
        let (release, holder) = hold_write_lock(path.clone());
        let first = op(1);
        ws.send(push("held-briefly", &first)).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        release.send(()).unwrap();
        holder.join().unwrap();
        accepted(answer(&mut ws).await, "held-briefly");
        assert!(stored(&first));

        // 2. Held for longer than busy_timeout: the retryable `busy`, then the socket closes.
        set_timeout(200);
        let (release, holder) = hold_write_lock(path.clone());
        let second = op(2);
        ws.send(push("held-long", &second)).await.unwrap();
        match answer(&mut ws).await {
            Some(Frame::Error { code, .. }) => assert_eq!(code, super::super::failure::BUSY, "a retry, not internal"),
            other => panic!("expected the busy error frame, got {other:?}"),
        }
        assert!(answer(&mut ws).await.is_none(), "the socket closes after busy");
        assert!(!stored(&second), "nothing of the refused batch was kept");
        // A hello while it is still held is told the same.
        let mut retry = connect().await;
        match answer(&mut retry).await {
            Some(Frame::Error { code, .. }) => {
                assert_eq!(code, super::super::failure::BUSY, "hello: a retry, not internal")
            }
            other => panic!("expected the busy error frame for the hello, got {other:?}"),
        }
        drop(retry);

        // 3. Released: the reconnect catches up and the resent batch is accepted.
        release.send(()).unwrap();
        holder.join().unwrap();
        set_timeout(5_000);
        let mut ws = connect().await;
        wait_registered(&s, &mut ws, &device).await;
        ws.send(push("held-long", &second)).await.unwrap();
        accepted(answer(&mut ws).await, "held-long");
        assert!(stored(&second));
        s.shutdown();
    }

    /// A panicking (or failing) database task closes the socket the way a normal end does — frames
    /// flushed, a close frame sent — instead of dropping it out from under its writer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_panicking_dispatch_closes_the_socket_cleanly() {
        use futures_util::{SinkExt, StreamExt};
        let (s, base, _token, device) = socket_server().await;
        *test_hooks::PANIC_WHEN.lock().unwrap_or_else(|e| e.into_inner()) = Some("panic-me".into());
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, "panic-me").into())).await.unwrap();
        let mut closed = false;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match tokio::time::timeout_at(deadline, ws.next()).await {
                Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_)))) => {
                    closed = true;
                    break;
                }
                Ok(Some(Ok(_))) => continue,
                Ok(Some(Err(error))) => panic!("the socket was reset instead of closed: {error}"),
                _ => break,
            }
        }
        assert!(closed, "the client is told with a close frame, not a dropped connection");
        *test_hooks::PANIC_WHEN.lock().unwrap_or_else(|e| e.into_inner()) = None;
        s.shutdown();
    }

    /// A file-backed server with one space holding 300 KiB of messages, `sync_catchup_pages = 1`
    /// (one page per segment, so segments spill) and `sync_catchup_spools` as given. Devices 9 and
    /// 10 are enrolled for account 1. Fields drop in order: the state (and its connections) before
    /// the directory.
    fn spool_server(spools: usize) -> (AppState, crate::app::TestDir) {
        let dir = crate::app::TestDir::new("spool");
        let mut cfg = Config::default();
        cfg.server.data_dir = dir.path().to_path_buf();
        cfg.server.db_readers = 1;
        cfg.server.sync_catchup_pages = 1;
        cfg.server.sync_catchup_spools = spools;
        let mut conn = crate::db::open(&cfg.db_path()).unwrap();
        crate::db::migrate(&mut conn).unwrap();
        conn.execute("INSERT INTO account(id,kind,created_at) VALUES (?1,'system',0)", [id(1)]).unwrap();
        for device in [9, 10] {
            conn.execute(
                "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
                 VALUES (?1,?2,?1,?1,'cli','key',0)",
                rusqlite::params![id(device), id(1)],
            )
            .unwrap();
        }
        {
            apply(&conn, 1, 10, "space.create", &id(10), json!({"name": "Club", "kind": "shared"}));
            apply(&conn, 1, 10, "channel.create", &id(20), json!({"space_id": id(10), "kind": "text", "name": "chat"}));
            crate::access::scope::grant(&conn, &id(1), &scope(10)).unwrap();
            // A page is capped at 256 KiB: ~1 KiB messages make the first segment spill and leave
            // a second page for another segment.
            conn.execute_batch("SAVEPOINT big_scope").unwrap();
            for n in 0..300u64 {
                apply(
                    &conn,
                    1,
                    10,
                    "message.send",
                    &new_id(n + 700_000, [245; 10]),
                    json!({"channel_id": id(20), "text": "x".repeat(1024), "entities": []}),
                );
            }
            conn.execute_batch("RELEASE big_scope").unwrap();
        }
        (Shared::new(conn, cfg).unwrap(), dir)
    }

    /// A hello-style catch-up session for account 1 on `device`, not yet advanced.
    fn spool_session(s: &AppState, device: u8) -> SocketSession {
        let scopes = {
            let c = s.db.read(Class::Other);
            ingest::scopes_of(&c, &id(1)).unwrap()
        };
        let epoch = {
            let c = s.db.read(Class::Other);
            s.epoch(&c)
        };
        SocketSession {
            unsigned: None,
            signed: None,
            me: Some(ingest::Session {
                caps: Vec::new(),
                account_id: id(1),
                device_id: id(device),
                sample: ClockSample { server_time: 0, mono: None, boot_id: None, offset_ms: 0 },
            }),
            window: None,
            tab: TabFence::default(),
            close: Arc::default(),
            gone: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            catchup: Some(super::paged::Catchup::new(&id(1), None, None, BTreeMap::new(), scopes, &epoch)),
            spool: None,
            hello_started: None,
            sent_before: 0,
        }
    }

    /// S1/Ha1: a spilled segment keeps 0 resident bytes (its disk part is not charged to the
    /// queue), so the byte bound alone let a socket that reads nothing stage segment after segment
    /// (one unlinked 2 MiB spool file and descriptor each). The next segment may only be staged
    /// once the previous paged item has been written or dropped.
    #[test]
    fn a_socket_that_reads_nothing_holds_one_spooled_segment() {
        let fixture = spool_server(16);
        let s = &fixture.0;
        let (queue, mut rx) = queue::Queue::new(128 * 1024, 512);
        let mut socket = spool_session(s, 9);
        let mut steps = 0;
        loop {
            steps += 1;
            assert!(steps < 50, "the catch-up finishes in a few segments");
            match socket.advance(s, &queue).unwrap() {
                SocketStep::Again => {}
                SocketStep::Drain | SocketStep::Continue => break,
                SocketStep::WaitSpool => panic!("the default spool bound is not reached by one catch-up"),
                SocketStep::Close => panic!("the catch-up closed instead of draining"),
            }
        }
        assert!(!rx.is_empty(), "the first segment is queued");
        assert!(rx.len() <= 1, "a socket that reads nothing holds one paged segment, but {} are queued", rx.len());
        assert_eq!(queue.paged_outstanding(), 1, "exactly one paged item is outstanding");
        // And that one item really is a spilled (file-backed) prefix: its resident half is empty,
        // which is why the queue's byte bound could not see it. (The spool gauges are process-wide,
        // so a parallel test's spools would make an absolute count here a race; the per-socket
        // count above is the bound.)
        let counters = queue.counters();
        let (item, written) = rx.try_recv().expect("the segment is queued").take(&counters);
        let Outgoing::Paged(prefix) = item else { panic!("a catch-up segment is a paged prefix") };
        assert_eq!(prefix.resident_bytes(), 0, "the segment spilled: its bytes are on disk, not in the queue");
        assert!(prefix.ops > 0, "the segment carries ops");
        written();
        assert_eq!(queue.paged_outstanding(), 0, "writing the item releases its slot");
        drop(prefix);
        socket.catchup = None;
        s.shutdown();
    }

    /// S2/H-2: a spooled segment holds one server-wide permit. A second device that cannot get one
    /// is told to wait (`SocketStep::WaitSpool`, handled outside the catch-up lane and the workers)
    /// and stages only once a prefix has been delivered or dropped.
    #[test]
    fn spooled_segments_share_a_server_wide_permit() {
        let fixture = spool_server(1);
        let s = &fixture.0;
        assert_eq!(s.spools.slots().available_permits(), 1);
        let (qa, mut rxa) = queue::Queue::new(128 * 1024, 512);
        let mut a = spool_session(s, 9);
        let mut steps = 0;
        loop {
            steps += 1;
            assert!(steps < 10, "A drains in a few segments");
            match a.advance(s, &qa).unwrap() {
                SocketStep::Again => {}
                SocketStep::Drain => break,
                _ => panic!("A must stage a spilled segment and then drain"),
            }
        }
        assert_eq!(s.spools.slots().available_permits(), 0, "A's spooled prefix holds the one permit");
        assert_eq!(s.spools.permits_in_use(), 1);
        let (qb, _rxb) = queue::Queue::new(128 * 1024, 512);
        let mut b = spool_session(s, 10);
        match b.advance(s, &qb).unwrap() {
            SocketStep::WaitSpool => {}
            _ => panic!("B must wait for the permit, not stage"),
        }
        assert!(b.catchup.is_some(), "B's catch-up is kept for after the wait");
        assert_eq!(s.spools.permits_in_use(), 1, "B holds nothing while it waits");
        // A's writer takes the prefix and drops it after delivery: the permit comes back.
        let counters = qa.counters();
        let (item, written) = rxa.try_recv().expect("A's segment is queued").take(&counters);
        written();
        drop(item);
        assert_eq!(s.spools.slots().available_permits(), 1, "the permit is back");
        assert_eq!(s.spools.permits_in_use(), 0);
        match b.advance(s, &qb).unwrap() {
            SocketStep::Drain | SocketStep::Again | SocketStep::Continue => {}
            _ => panic!("B must stage once the permit is free"),
        }
        assert_eq!(s.spools.permits_in_use(), 1, "B now holds the permit");
        s.shutdown();
    }

    /// A5: a device closed for not keeping up waits longer each time, the delay stops at the cap,
    /// 0 turns the cooldown off, and the map is bounded in memory.
    #[test]
    fn a_slow_device_waits_longer_each_time_and_the_map_is_bounded() {
        let c = Cooldowns::new(100);
        assert_eq!(c.strike("d"), 100);
        assert_eq!(c.strike("d"), 200);
        assert_eq!(c.strike("d"), 400);
        assert_eq!(c.strike("d"), 800);
        assert_eq!(c.strike("d"), 1_600);
        assert_eq!(c.strike("d"), 3_200);
        let left = c.left("d");
        assert!((1..=3_200).contains(&left), "a wait is in force: {left}");
        assert_eq!(c.left("other"), 0, "only the device that was slow waits");
        for i in 0..2_000u32 {
            c.strike(&format!("d{i}"));
        }
        assert!(c.len() <= COOLDOWN_ENTRIES, "the map is bounded: {}", c.len());
        let off = Cooldowns::new(0);
        assert_eq!(off.strike("d"), 0);
        assert_eq!(off.left("d"), 0, "0 turns the cooldown off");
        let capped = Cooldowns::new(5_000);
        let mut last = 0;
        for _ in 0..10 {
            last = capped.strike("d");
        }
        assert_eq!(last, COOLDOWN_MAX_MS, "the delay stops at the cap");
        // And it expires: a device that stops being slow is admitted again.
        let short = Cooldowns::new(20);
        assert_eq!(short.strike("d"), 20);
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(short.left("d"), 0, "an expired wait admits the device");
    }

    /// A5: a device closed for not keeping up is held off before its next catch-up, so a persistent
    /// close/reconnect/catch-up loop costs neither the one Catch-up lane nor a spool permit. The
    /// reconnect is refused with the existing `slow_consumer` error, whose message names the wait.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_slow_device_waits_before_its_next_catch_up() {
        use futures_util::{SinkExt, StreamExt};
        let (s, base, token, device) = socket_server_with(|cfg| {
            cfg.server.sync_cooldown_ms = 60_000;
        })
        .await;
        let account: String = {
            let conn = s.db.read(Class::Other);
            conn.query_row("SELECT account_id FROM device WHERE id=?1", [&device], |r| r.get(0)).unwrap()
        };
        let space = {
            let conn = s.db.read(Class::Other);
            ingest::scopes_of(&conn, &account)
                .unwrap()
                .into_iter()
                .find(|sc| sc.starts_with("space:"))
                .expect("the system invite's internal space")
        };
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        ws.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
        wait_registered(&s, &mut ws, &device).await;
        // A pull whose work waits for the Catch-up lane: the socket sits in its select, where the
        // queue's overflow is watched.
        let held = s.work_slots[WorkLane::Catchup as usize].clone().acquire_owned().await.unwrap();
        let pull = Frame::Pull { scope: space, after: 0 };
        ws.send(tokio_tungstenite::tungstenite::Message::Text(serde_json::to_string(&pull).unwrap().into()))
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let queue = s.queues.lock().unwrap().values().next().cloned().expect("the socket's queue");
        // Fill the queue past its bound from its own sender, as a fan-out would. One frame is
        // always admitted into an empty queue, so keep pushing until one is refused.
        let mut refused_push = false;
        for _ in 0..8 {
            if !queue.ops(Frame::Pong { server_time: 0 }, 1, 200_000) {
                refused_push = true;
                break;
            }
        }
        assert!(refused_push, "the queue's bound refuses a frame");
        let mut answer = None;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while answer.is_none() {
            match tokio::time::timeout_at(deadline, ws.next()).await {
                Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                    if let Frame::Error { code, message } = serde_json::from_str::<Frame>(&text).unwrap() {
                        answer = Some((code, message));
                    }
                }
                Ok(Some(Ok(_))) => {}
                _ => break,
            }
        }
        drop(held);
        let (code, message) = answer.expect("the overflow closes the socket with slow_consumer");
        assert_eq!(code, "slow_consumer");
        assert!(message.contains("reconnect"), "the close message is unchanged: {message}");
        // The reconnect inside the cooldown is refused before the lane, with the wait in the message.
        let (mut again, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        again.send(tokio_tungstenite::tungstenite::Message::Text(hello_frame(&device, &token).into())).await.unwrap();
        let mut refused = None;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while refused.is_none() {
            match tokio::time::timeout_at(deadline, again.next()).await {
                Ok(Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text)))) => {
                    let f: Frame = serde_json::from_str(&text).unwrap();
                    if let Frame::Error { code, message } = f {
                        refused = Some((code, message));
                    } else if matches!(f, Frame::Welcome { .. }) {
                        panic!("the cooldown let the hello through");
                    }
                }
                Ok(Some(Ok(_))) => {}
                _ => break,
            }
        }
        let (code, message) = refused.expect("the reconnect is refused inside the cooldown");
        assert_eq!(code, "slow_consumer");
        assert!(message.contains("retry after"), "the wait is in the message: {message}");
        assert!(
            s.work_slots[WorkLane::Catchup as usize].clone().try_acquire_owned().is_ok(),
            "the refusal took no Catch-up lane permit"
        );
        assert!(s.spools.slots().try_acquire_owned().is_ok(), "and no spool permit");
        s.shutdown();
    }
}
