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
    /// A push batch held immediately before what it deletes for good is read ahead.
    pub(crate) static HOLD_AHEAD: Mutex<Option<(String, std::sync::Arc<Gate>)>> = Mutex::new(None);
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
    /// What the push that comes next deletes for good asks the whole log, read before its turn to write.
    ahead: Option<ingest::PushErases>,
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
            ahead: None,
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
            (
                None,
                Frame::Hello {
                    token,
                    epoch,
                    cursors,
                    clock,
                    outbox,
                    window,
                    fence,
                    caps,
                    known_channels,
                    lost_channels,
                    ..
                },
            ) => {
                self.window = window;
                let caps = crate::accounts::known_caps(&caps);
                let h = HelloIn { epoch, cursors, clock, outbox, window, fence, caps, known_channels, lost_channels };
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
                let ahead = self.ahead.take().unwrap_or_default();
                push(s, queue, sess, batch, ops, restore, self.tab.said, ahead)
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
                            if !c.ephemeral_gone.is_empty() {
                                set_ephemeral_gone(s, &sess.device_id, std::mem::take(&mut c.ephemeral_gone));
                            }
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
                    Outgoing::Paged(prefix) => {
                        counters.forget_held_written();
                        prefix.deliver(&mut sink).await.is_ok()
                    }
                    Outgoing::Held => {
                        let mut ok = true;
                        for f in counters.take_held() {
                            let item = Outgoing::Sync(Box::new(f));
                            let Ok(text) = serde_json::to_string(&item) else { continue };
                            if sink.send(Message::Text(text.into())).await.is_err() {
                                ok = false;
                                break;
                            }
                        }
                        ok
                    }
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
            let mut task = tokio::spawn(work_on(s.clone(), class, lane, queue.clone(), session, frame));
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
    /// The chats this `access1` device holds, and those of them it hides (D-453).
    known_channels: chorus_core::sync::KnownChannels,
    lost_channels: BTreeMap<String, i64>,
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
    let enabled_caps = crate::held::welcome_caps();
    // the device's latest caps, which its REST writes are judged by (`accounts::device_caps`)
    conn.execute(
        "UPDATE device SET clock_offset_ms = ?2, caps = ?3 WHERE id = ?1",
        rusqlite::params![who.device_id, offset, serde_json::to_string(&h.caps).map_err(anyhow::Error::from)?],
    )?;
    let scopes = crate::access::scope::scopes_of(&conn, &who.account_id)?;
    let max_seq: BTreeMap<String, i64> =
        scopes.iter().map(|sc| Ok((sc.clone(), oplog::max_seq(&conn, sc)?))).collect::<anyhow::Result<_>>()?;
    let server_epoch = s.epoch(&conn);
    let reconcile = should_reconcile(h.epoch.as_deref(), &server_epoch, &scopes, &h.cursors, &max_seq);
    let welcome_notices = crate::access::notices::welcome(
        &conn,
        &who.account_id,
        &h.caps,
        &h.known_channels,
        &h.lost_channels,
        reconcile,
        now,
    )?;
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
    // A restore hello (the epoch moved), an unbound nonempty cursor on a retained scope, or
    // cursors past what the log has only asks for reconciliation: its subsequent Pulls carry the
    // history. Only scopes the account still holds count (d2b item 3).
    if reconcile {
        send(
            queue,
            Frame::Welcome {
                server_time: now,
                epoch: server_epoch.clone(),
                account_id: who.account_id.clone(),
                offset_ms: offset,
                scopes: scopes.clone(),
                max_seq,
                reconcile: true,
                core_min: "0.1.0".into(),
                read_only: read_only.clone(),
                enabled_caps: enabled_caps.clone(),
                access: welcome_notices.notices,
            },
        );
        send_held_evidence(queue, &conn, &who.account_id, &server_epoch, &h.caps)?;
        register(s, &conn, queue, &who.account_id, &who.device_id, scopes, h.window, h.caps.clone(), gone);
        if !welcome_notices.ephemeral_gone.is_empty() {
            set_ephemeral_gone(s, &who.device_id, welcome_notices.ephemeral_gone);
        }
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
            access: welcome_notices.notices,
        },
    );
    send_held_evidence(queue, &conn, &who.account_id, &server_epoch, &h.caps)?;
    if let Err(e) = crate::reconcile::hello(&conn, &who.device_id, h.outbox, now) {
        tracing::warn!(error = %e, "can't note a reconciled device");
    }
    drop(conn);
    let mut catchup =
        super::paged::Catchup::new(&who.account_id, h.window, None, h.cursors.clone(), scopes, &server_epoch);
    catchup.notice_cursor = welcome_notices.cursor;
    catchup.ephemeral_gone = welcome_notices.ephemeral_gone;
    catchup.gated = gated;
    catchup.caps = session.caps.clone();
    Ok(HelloStart::Ready { session, gated, catchup: Some(catchup) })
}
/// The device's own held evidence, right after its `Welcome` (I2a2a step 4, `held::evidence`): its
/// pages need not wait for the handoff's to be folded. Nothing unless the device reads it.
fn send_held_evidence(
    queue: &queue::Queue,
    conn: &Connection,
    account: &str,
    epoch: &str,
    caps: &[String],
) -> anyhow::Result<()> {
    let budget = crate::held::evidence::budget(queue.max_bytes());
    if let Some(waiting) = crate::held::evidence::welcome(conn, account, epoch, caps, budget)? {
        queue.held(waiting);
    }
    Ok(())
}

/// Whether a `Hello` must trigger `Welcome { reconcile: true }` (SYNC §7.3, I2a2a D-544):
/// - `hello_epoch` is present and differs from `server_epoch` (catches single & double restores,
///   even with equal maxima);
/// - `hello_epoch` is absent (`None`) while any retained scope has a positive cursor (brand-new
///   clients with `epoch: None` and cursor `0` do not reconcile);
/// - any retained scope's cursor is above the server's maximum `seq` for that scope.
pub fn should_reconcile(
    hello_epoch: Option<&str>,
    server_epoch: &str,
    scopes: &[String],
    cursors: &BTreeMap<String, i64>,
    max_seq: &BTreeMap<String, i64>,
) -> bool {
    let epoch_mismatch = hello_epoch.is_some_and(|e| e != server_epoch);
    let unbound_positive_cursor = hello_epoch.is_none() && cursors.iter().any(|(sc, c)| scopes.contains(sc) && *c > 0);
    let cursor_past_max =
        cursors.iter().filter(|(sc, _)| scopes.contains(sc)).any(|(sc, c)| *c > *max_seq.get(sc).unwrap_or(&0));
    epoch_mismatch || unbound_positive_cursor || cursor_past_max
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
            ephemeral_gone: BTreeMap::new(),
            typing: typing::DeviceTyping::default(),
            queue: queue.clone(),
        },
    );
}

fn set_ephemeral_gone(s: &AppState, device: &str, gone: BTreeMap<String, i64>) {
    if let Some(p) = s.peers.lock().unwrap_or_else(|e| e.into_inner()).get_mut(device) {
        p.ephemeral_gone = gone;
    }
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
    if !crate::access::scope::can_access(&conn, &sess.account_id, scope)? {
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
/// One turn of a socket, in its lane: `frame`, or the next part of its catch-up. `None`: nobody waits for it any
/// more, and nothing was done.
async fn work_on(
    state: AppState,
    class: Class,
    lane: WorkLane,
    queue: queue::Queue,
    mut session: SocketSession,
    frame: Option<Frame>,
) -> anyhow::Result<Option<(SocketSession, anyhow::Result<SocketStep>)>> {
    let (gone, closed) = (session.gone.clone(), queue.clone());
    let wanted = move || !gone.load(Relaxed) && !closed.closed();
    // What a push that deletes for good asks the whole log is read before it has its turn to write, so nobody
    // waits for that: in the lane of the other long readings, on a snapshot. Whether this device and tab may still
    // write is asked in its turn; what is read here only says that much, and nothing is answered by it alone.
    let mut frame = frame;
    if let (Some(sess), Some(Frame::Push { ops, restore, .. })) = (&session.me, &frame)
        && asks_the_log(&state, sess, ops, *restore)
    {
        let read = move |s: AppState| {
            if let (Some(sess), Some(Frame::Push { ops, batch, .. })) = (&session.me, &frame) {
                session.ahead = Some(read_erases_ahead(&s, sess, batch, ops));
            }
            (session, frame)
        };
        let Some(back) = state.db_task_while(class, WorkLane::Catchup, wanted.clone(), read).await? else {
            return Ok(None);
        };
        (session, frame) = back;
    }
    let work = move |s: AppState| {
        let result = match frame {
            Some(frame) => session.dispatch(&s, &queue, frame),
            None => session.advance(&s, &queue),
        };
        (session, result)
    };
    state.db_task_while(class, lane, wanted, work).await
}

/// Take a push: judge its ops, store what is taken, answer and send it on. `erases`: what [`read_erases_ahead`]
/// read for it; without that it reads the same under the write lock.
#[allow(clippy::too_many_arguments)]
fn push(
    s: &AppState,
    queue: &queue::Queue,
    sess: &ingest::Session,
    batch: String,
    ops: Vec<Op>,
    restore: bool,
    fence: Option<u64>,
    erases: ingest::PushErases,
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
    let notices_batch = crate::access::notices::Batch::start();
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
            let (r, new) =
                accept_held(&t, sess, o, now, restore, &mut held, ingest::InPush { erases: &erases, unit: None })?;
            results.push(r);
            fresh.extend(new);
            continue;
        }
        // A unit (SYNC §6.5): the ops after it naming the same unit, taken all or none.
        let mut run = vec![o];
        while let Some(next) = ops.next_if(|n| n.unit == run[0].unit) {
            run.push(next);
        }
        let (rs, new, outcomes) = accept_unit(&t, sess, run, now, &mut held, &erases)?;
        // counted once, by the unit's final answers (Astra d547 r2)
        for o in &outcomes {
            o.count();
        }
        results.extend(rs);
        fresh.extend(new);
    }
    // a change that was deleted for good in the batch it came with: nobody is sent what it said
    let deleted: BTreeSet<String> = fresh
        .iter()
        .filter(|a| chorus_core::identity::held::is_erase(&a.op))
        .filter_map(|a| chorus_core::identity::held::parse_item(a.op.payload["review_id"].as_str()?))
        .map(|item| item.op_id.to_string())
        .collect();
    for a in fresh.iter_mut().filter(|a| deleted.contains(&a.op.id)) {
        if let Some(stored) = crate::oplog::by_id(&t, &a.op.id)? {
            a.op.payload = stored.payload;
        }
    }
    let emitted_notices = if fresh.is_empty() {
        drop(notices_batch);
        crate::access::notices::BatchOut::default()
    } else {
        let last_seq = fresh.last().and_then(|a| a.op.seq);
        let at = fresh.last().and_then(|a| a.op.received_at).unwrap_or(now);
        notices_batch.finish(&t, last_seq, at)?
    };
    t.commit()?;
    crate::metrics::get().ingest_batch_seconds.since(batch_started);
    send(queue, Frame::Ack { batch, results });
    let fanned = if fresh.is_empty() {
        Ok(())
    } else {
        fan_out_with(s, &conn, &fresh, Some(&sess.device_id), Some(&emitted_notices))
    };
    // An account this batch sealed (ENCRYPTION §9.1): close its sockets below the gate, after the
    // batch's own frames (which the fan-out filtered by the new needs), whatever became of them.
    let sealed: BTreeSet<&str> =
        fresh.iter().filter(|a| a.op.kind == "key.root").filter_map(|a| a.op.scope.strip_prefix("account:")).collect();
    for account in sealed {
        close_below_gate(s, account, &crate::accounts::needs(&conn, account)?);
    }
    drop(conn);
    if !deleted.is_empty() {
        finish_held_erases(s);
    }
    fanned?;
    Ok(SocketStep::Continue)
}

/// A batch larger than an honest client sends is refused before any work: the client's own
/// limit is `BATCH_OPS` (500), so this (four times it) only catches abuse. An 8 MiB
/// frame of tiny ops would otherwise be unbounded work under the writer and, in fan-out, one
/// huge frame per empty device queue (A4).
const MAX_PUSH_OPS: usize = 4 * chorus_core::sync::BATCH_OPS;

/// Whether a push may ask the account's whole log what it deletes for good (IDENTITY §8.7): it deletes something,
/// and is not refused or held as a whole anyhow. Nothing is read to say so.
fn asks_the_log(s: &AppState, sess: &ingest::Session, ops: &[Op], restore: bool) -> bool {
    // (the server's switch, as its lanes have it)
    let on = s.lanes_have_ident3();
    on && !restore
        && ops.len() <= MAX_PUSH_OPS
        && ops.iter().any(chorus_core::identity::held::is_erase)
        && cooldown_left(s, &sess.device_id).is_none()
}

/// What such a push asks, read while others can write. If it can't be read here, the push reads it under the
/// write lock.
fn read_erases_ahead(s: &AppState, sess: &ingest::Session, _batch: &str, ops: &[Op]) -> ingest::PushErases {
    #[cfg(test)]
    if let Some(gate) = test_hooks::held(&test_hooks::HOLD_AHEAD, _batch) {
        gate.wait();
    }
    let read =
        s.db.snapshot(Class::Ingest).and_then(|conn| ingest::PushErases::read_ahead(&conn, &sess.account_id, ops));
    read.unwrap_or_else(|error| {
        tracing::warn!(error = %format!("{error:#}"), "the held changes could not be read before the push");
        ingest::PushErases::default()
    })
}

/// What "Delete forever" leaves to do once it is committed and the devices are told (IDENTITY §8.7): export
/// files, `purge.log`. The writer is free while files are written. Nothing is lost if it fails or if another
/// finisher is at work: the record stays in the database for the next deletion, purge, backup or start.
fn finish_held_erases(s: &AppState) {
    let finished = (|| -> anyhow::Result<()> {
        let Some(work) = crate::purge::Unlogged::take(&s.cfg, &s.db.write(Class::Ingest), false)? else {
            return Ok(());
        };
        work.write(&s.cfg, &s.db.read(Class::Ingest))?;
        work.clear(&s.db.write(Class::Ingest))
    })();
    if let Err(error) = finished {
        tracing::error!(error = %format!("{error:#}"), "a deleted held change is not in purge.log yet; it is tried again");
    }
}

/// Creating ops a batch has answered `later` (not stored): `(table, entity id, code, retry ms)`.
type Held = Vec<(&'static str, String, String, i64)>;

/// One op of a push, held when it names what an earlier op of the batch was held on (SYNC §6.5).
/// `push`: what the push deletes for good. An op of a unit (D-547) is not counted yet.
fn accept_held(
    t: &Connection,
    sess: &ingest::Session,
    o: Op,
    now: i64,
    restore: bool,
    held: &mut Held,
    push: ingest::InPush<'_>,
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
    let (r, new) = ingest::accept_uncounted(t, sess, o, now, restore, push)?;
    if push.unit.is_none() {
        ingest::Outcome::of(&r, new.is_some()).count();
    }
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
    erases: &ingest::PushErases,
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
    let group = ingest::EraseGroup::of(&run);
    let push = ingest::InPush { erases, unit: Some(&group) };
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
            let (r, new) = accept_held(t, sess, o, now, false, held, push)?;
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
    fan_out_with(s, conn, accepted, skip, None)
}

fn fan_out_with(
    s: &AppState,
    conn: &Connection,
    accepted: &[ingest::Accepted],
    skip: Option<&str>,
    emitted_notices: Option<&crate::access::notices::BatchOut>,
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
    // ops that change who may view which channel (`access::rights`): connected devices get the scope's
    // digest again, and one that gained or lost a channel repairs by re-pulling (SYNC.md §4.2).
    // Only a rule that names `view`/`history`, or did, can have moved a predicate (D8's audit).
    let mut rechecked: BTreeMap<&str, bool> = BTreeMap::new();
    for o in fresh {
        match crate::digests::rechecking(conn, o)? {
            crate::digests::Recheck::None => {}
            crate::digests::Recheck::AccessOnly => {
                rechecked.entry(o.scope.as_str()).or_insert(false);
            }
            crate::digests::Recheck::All => {
                rechecked.insert(o.scope.as_str(), true);
            }
        }
    }
    let mut owed = HeldOwed::new(s, conn, fresh)?;
    let mut peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
    // Include the pushing device, even when its ops echo is skipped.
    // On a push batch (`emitted_notices = Some`), skip any DB query when no notices were emitted.
    if !peers.access_devices.is_empty() {
        let owned;
        let frames: &[(String, Frame)] = match emitted_notices {
            Some(out) => &out.persisted,
            None => {
                owned = crate::access::notices::live(conn, fresh)?;
                &owned
            }
        };
        for (account, frame) in frames {
            let ch = crate::access::notices::channel_of(frame);
            let devices: Vec<String> = peers.holders(&format!("account:{account}")).into_iter().cloned().collect();
            for device in devices {
                if let Some(p) = peers.get_mut(&device)
                    && p.account == *account
                    && crate::access::notices::enabled(&p.caps)
                {
                    if let Some(ch) = ch {
                        p.ephemeral_gone.remove(ch);
                    }
                    p.queue.frame(frame.clone());
                }
            }
        }
        if let Some(out) = emitted_notices {
            for (account, channel, space, at) in &out.gained {
                let devices: Vec<String> = peers.holders(&format!("account:{account}")).into_iter().cloned().collect();
                for device in devices {
                    if let Some(p) = peers.get_mut(&device)
                        && p.account == *account
                        && crate::access::notices::enabled(&p.caps)
                        && let Some(prev_since) = p.ephemeral_gone.remove(channel)
                    {
                        let since = (*at).max(1).max(prev_since.saturating_add(1));
                        p.queue.frame(crate::access::notices::back_frame(channel, space, since));
                    }
                }
            }
        }
    }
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
                    entry.insert(crate::access::scope::scopes_of(conn, &p.account)?.into_iter().collect())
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
    for scope in deliver.values().map(|o| o.scope.as_str()).chain(rechecked.keys().copied()) {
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
        owed.queue(conn, p)?;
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
    for (&scope, &all_peers) in &rechecked {
        let to = oplog::max_seq(conn, scope)?;
        for device in &devices {
            let Some(p) = peers.get(device) else { continue };
            if !p.scopes.contains(scope)
                || p.paused.contains(scope)
                || (!all_peers && !crate::access::notices::enabled(&p.caps))
            {
                continue;
            }
            let gated = gates.get(device.as_str()).copied().unwrap_or(true);
            let key = (p.account.clone(), gated, scope.to_string(), p.window);
            let digest = match digests.get(&key) {
                Some(digest) => *digest,
                None => {
                    let reader = crate::access::read::Reader { account: &p.account, gated };
                    let digest = crate::digests::digest_for(conn, reader, scope, p.window)?;
                    digests.insert(key, digest);
                    digest
                }
            };
            p.queue.frame(Frame::Caught { scope: scope.into(), to, digest });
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

/// The held evidence a batch owes the devices of the accounts whose own scope it moved (I2a2a step
/// 4, `held::evidence`): queued before the batch's `Ops`, on every device of such an account that
/// reads it, the pusher among them (it gets no `Ops` of its own ops, but its `Ack` is already queued).
/// Read once per account and chunk size.
struct HeldOwed<'a> {
    moved: BTreeSet<&'a str>,
    epoch: String,
    /// Each moved account's evidence, read once: before the peers lock for the accounts a device
    /// then read it for (the fan-out runs under the writer, so nothing commits in between, and the
    /// queue order is the order the lock gives), under it for one that connected meanwhile.
    read: HashMap<String, crate::held::evidence::Snapshot>,
    packed: HashMap<(String, usize), queue::HeldWaiting>,
}

impl<'a> HeldOwed<'a> {
    fn new(s: &AppState, conn: &Connection, fresh: &'a [Op]) -> anyhow::Result<Self> {
        let moved: BTreeSet<&str> = if crate::held::is_enabled() {
            fresh
                .iter()
                .filter(|o| crate::held::is_held_relevant_op(o))
                .filter_map(|o| o.scope.strip_prefix("account:"))
                .collect()
        } else {
            BTreeSet::new()
        };
        let epoch = if moved.is_empty() { String::new() } else { s.epoch(conn) };
        let mut owed = Self { moved, epoch, read: HashMap::new(), packed: HashMap::new() };
        if owed.moved.is_empty() {
            return Ok(owed);
        }
        let readers: Vec<String> = {
            let peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
            owed.moved
                .iter()
                .filter(|a| {
                    peers
                        .holders(&format!("account:{a}"))
                        .filter_map(|d| peers.get(d))
                        .any(|p| p.account == **a && crate::held::evidence::wanted(&p.caps))
                })
                .map(|a| a.to_string())
                .collect()
        };
        for account in readers {
            let snap = crate::held::evidence::snapshot(conn, &account, &owed.epoch)?;
            owed.read.insert(account, snap);
        }
        Ok(owed)
    }

    fn queue(&mut self, conn: &Connection, p: &Peer) -> anyhow::Result<()> {
        if !self.moved.contains(p.account.as_str())
            || !crate::held::evidence::wanted(&p.caps)
            || p.paused.contains(&format!("account:{}", p.account))
        {
            return Ok(());
        }
        if !self.read.contains_key(&p.account) {
            let snap = crate::held::evidence::snapshot(conn, &p.account, &self.epoch)?;
            self.read.insert(p.account.clone(), snap);
        }
        let budget = crate::held::evidence::budget(p.queue.max_bytes());
        let key = (p.account.clone(), budget);
        if !self.packed.contains_key(&key) {
            let waiting = crate::held::evidence::package(&self.read[&p.account], budget);
            self.packed.insert(key.clone(), waiting);
        }
        p.queue.held(self.packed[&key].clone());
        Ok(())
    }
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
    let mut rechecked: BTreeMap<&str, bool> = BTreeMap::new();
    for o in fresh {
        match crate::digests::rechecking(conn, o)? {
            crate::digests::Recheck::None => {}
            crate::digests::Recheck::AccessOnly => {
                rechecked.entry(o.scope.as_str()).or_insert(false);
            }
            crate::digests::Recheck::All => {
                rechecked.insert(o.scope.as_str(), true);
            }
        }
    }
    let mut owed = HeldOwed::new(s, conn, fresh)?;
    let mut peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
    let mut scopes_by_account: HashMap<&str, BTreeSet<String>> = HashMap::new();
    for (device, p) in peers.iter_mut() {
        let now_scopes = match scopes_by_account.entry(p.account.as_str()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(crate::access::scope::scopes_of(conn, &p.account)?.into_iter().collect())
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
        owed.queue(conn, p)?;
        for (scope, ops) in by_scope {
            queue_scope_ops(p, scope, ops, &weights);
        }
        for (&scope, &_all_peers) in rechecked.iter().filter(|&(&sc, &all)| {
            p.scopes.contains(sc) && !p.paused.contains(sc) && (all || crate::access::notices::enabled(&p.caps))
        }) {
            let to = oplog::max_seq(conn, scope)?;
            let digest = crate::digests::digest_for(conn, reader, scope, p.window)?;
            p.queue.frame(Frame::Caught { scope: scope.into(), to, digest });
        }
    }
    reads::relay(conn, &peers.by_device, &mut s.read_sent.lock().unwrap_or_else(|e| e.into_inner()), fresh);
    Ok(())
}

#[cfg(test)]
mod tests;
