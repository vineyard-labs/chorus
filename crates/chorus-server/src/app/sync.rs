//! Sync socket, catch-up and ordered fan-out.

use super::*;

// ─── sync socket ─────────────────────────────────────────────────────────────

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
    ws.max_message_size(8 << 20).on_upgrade(move |socket| run_socket(s, socket, slot))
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
    fn add(s: &AppState, account: &str, close: Arc<tokio::sync::Notify>) -> Signed {
        let limit = s.cfg.security.sync_limits().per_account;
        let mut sockets = s.sockets();
        sockets.next_id += 1;
        crate::metrics::get().peers_signed.fetch_add(1, Relaxed);
        let id = sockets.next_id;
        let list = sockets.by_account.entry(account.to_string()).or_default();
        list.push((id, close));
        if limit > 0 && list.len() > limit {
            for (_, oldest) in list.drain(..list.len() - limit) {
                oldest.notify_one();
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
            list.retain(|(id, _)| *id != self.id);
            if list.is_empty() {
                sockets.by_account.remove(&self.account);
            }
        }
    }
}

fn send(queue: &queue::Queue, f: Frame) {
    queue.frame(f);
}

enum SocketStep {
    Continue,
    Close,
}

struct SocketSession {
    unsigned: Option<Unsigned>,
    signed: Option<Signed>,
    me: Option<ingest::Session>,
    window: Option<i64>,
    close: Arc<tokio::sync::Notify>,
}

impl SocketSession {
    fn new(unsigned: Unsigned) -> Self {
        Self {
            unsigned: Some(unsigned),
            signed: None,
            me: None,
            window: None,
            close: Arc::new(tokio::sync::Notify::new()),
        }
    }

    fn dispatch(&mut self, s: &AppState, queue: &queue::Queue, frame: Frame) -> anyhow::Result<SocketStep> {
        // a device signed out from another one stops here, even mid-connection
        if let Some(sess) = &self.me
            && !auth::device_active(&s.db.read(crate::metrics::current_class()), &sess.device_id)
        {
            send(queue, Frame::Error { code: "unauthenticated".into(), message: "this device was signed out".into() });
            return Ok(SocketStep::Close);
        }
        match (&self.me, frame) {
            (None, Frame::Hello { token, epoch, cursors, clock, outbox, window, .. }) => {
                self.window = window;
                match hello(s, queue, &token, HelloIn { epoch, cursors, clock, outbox, window }) {
                    Ok(session) => {
                        self.unsigned = None;
                        self.signed = Some(Signed::add(s, &session.account_id, self.close.clone()));
                        self.me = Some(session);
                        Ok(SocketStep::Continue)
                    }
                    Err(e) => {
                        let code = if matches!(e, AuthError::Internal(_)) { "internal" } else { "unauthenticated" };
                        send(queue, Frame::Error { code: code.into(), message: e.to_string() });
                        Ok(SocketStep::Close)
                    }
                }
            }
            (None, _) => {
                send(queue, Frame::Error { code: "unauthenticated".into(), message: "send hello first".into() });
                Ok(SocketStep::Close)
            }
            (Some(sess), Frame::Push { batch, ops, restore }) => {
                push(s, queue, sess, batch, ops, restore)?;
                Ok(SocketStep::Continue)
            }
            (Some(sess), Frame::Pull { scope, after }) => match pull(s, queue, sess, scope, after, self.window) {
                Ok(step) => Ok(step),
                Err(error) => {
                    tracing::warn!(%error, "paged pull stopped");
                    send(
                        queue,
                        Frame::Error { code: "internal".into(), message: "catch-up stopped; reconnect".into() },
                    );
                    Ok(SocketStep::Close)
                }
            },
            (Some(_), Frame::Ping { .. }) => {
                send(queue, Frame::Pong { server_time: now_ms() });
                Ok(SocketStep::Continue)
            }
            (Some(_), _) => Ok(SocketStep::Continue),
        }
    }
}

async fn run_socket(s: AppState, socket: WebSocket, unsigned: Unsigned) {
    use futures_util::{SinkExt, StreamExt};
    let limits = s.cfg.security.sync_limits();
    // every frame the device sends takes one from its budget (OPS.md §9)
    let mut budget = crate::ratelimit::Bucket::full(limits.frame_burst, std::time::Instant::now());
    let mut session = SocketSession::new(unsigned);
    let (mut sink, mut stream) = socket.split();
    // Bounded in accounted bytes and ops (queue.rs): a slow device is closed, never waited for.
    let (queue, mut rx) = queue::Queue::new(s.cfg.server.sync_queue_bytes, s.cfg.server.sync_queue_ops);
    let queue_id = {
        let mut queues = s.queues.lock().unwrap_or_else(|e| e.into_inner());
        let id = queues.keys().max().map_or(0, |m| m + 1);
        queues.insert(id, queue.clone());
        id
    };
    let writer = {
        let queue = queue.clone();
        tokio::spawn(async move {
            while let Some(queued) = rx.recv().await {
                // what is still waiting behind this item, sampled as before
                let waiting = rx.len();
                crate::metrics::get().queue_seen(waiting);
                let (item, written) = queued.take(&queue);
                let sent = match item {
                    Outgoing::Paged(prefix) => prefix.deliver(&mut sink).await.is_ok(),
                    item => match serde_json::to_string(&item) {
                        Ok(text) => sink.send(Message::Text(text.into())).await.is_ok(),
                        Err(_) => true,
                    },
                };
                written();
                if !sent {
                    break;
                }
            }
            sink
        })
    };

    loop {
        // on a public server anyone can open a socket: one that hasn't signed in with a Hello
        // within HELLO_WITHIN is closed rather than held open
        let next = if session.me.is_none() {
            match tokio::time::timeout(HELLO_WITHIN, stream.next()).await {
                Ok(n) => n,
                Err(_) => break,
            }
        } else {
            tokio::select! {
                n = stream.next() => n,
                // a newer socket of this account went over its limit: this one is the oldest
                () = session.close.notified() => {
                    let message = "too many open connections for this account; closing the oldest".into();
                    send(&queue, Frame::Error { code: "too_many_connections".into(), message });
                    break;
                }
                // too far behind to catch up live: say so, close, and let the paged path do it
                () = queue.overflow() => {
                    let message = "this device is not keeping up; reconnect and catch up".into();
                    queue.closing(Frame::Error { code: "slow_consumer".into(), message });
                    tracing::info!("closing a sync socket that went past its queue bound");
                    break;
                }
            }
        };
        let Some(Ok(msg)) = next else { break };
        if matches!(msg, Message::Close(_)) {
            break;
        }
        if limits.frames_per_second > 0.0
            && budget.take(limits.frame_burst, limits.frames_per_second, std::time::Instant::now()).is_err()
        {
            send(&queue, Frame::Error { code: "rate_limited".into(), message: "too many frames; slow down".into() });
            break;
        }
        let Message::Text(text) = msg else { continue };
        let text = text.to_string();
        if serde_json::from_str::<serde_json::Value>(&text).ok().is_some_and(|v| v["t"] == "typing") {
            if let Some(sess) = &session.me {
                let device = sess.device_id.clone();
                let sender = queue.clone();
                let _ = s
                    .db_task(Class::Other, WorkLane::Read, move |s| {
                        let conn = s.db.read(crate::metrics::current_class());
                        let mut peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
                        if auth::device_active(&conn, &device)
                            && peers.get(&device).is_some_and(|p| p.queue.same_channel(&sender))
                            && let Ok(frame) = serde_json::from_str::<typing::Input>(&text)
                        {
                            typing::receive(
                                &conn,
                                &mut peers,
                                &device,
                                frame,
                                now_ms(),
                                &mut s.typing_starts.lock().unwrap_or_else(|e| e.into_inner()),
                            );
                        }
                    })
                    .await;
            }
            continue;
        }
        let frame: Frame = match serde_json::from_str(&text) {
            Ok(f) => f,
            Err(e) => {
                send(&queue, Frame::Error { code: "bad_request".into(), message: format!("bad frame: {e}") });
                continue;
            }
        };
        let (class, lane) = match &frame {
            Frame::Hello { .. } | Frame::Pull { .. } => (Class::Catchup, WorkLane::Catchup),
            Frame::Push { .. } => (Class::Ingest, WorkLane::Write),
            _ => (Class::Other, WorkLane::Read),
        };
        let sender = queue.clone();
        let dispatched = s
            .db_task(class, lane, move |s| {
                let result = session.dispatch(&s, &sender, frame);
                (session, result)
            })
            .await;
        let (returned, result) = match dispatched {
            Ok(result) => result,
            Err(e) => {
                tracing::error!(%e, "socket database task failed");
                disconnect_socket(&s, &queue).await;
                writer.abort();
                s.queues.lock().unwrap_or_else(|e| e.into_inner()).remove(&queue_id);
                return;
            }
        };
        session = returned;
        match result {
            Ok(SocketStep::Continue) => {}
            Ok(SocketStep::Close) => break,
            Err(e) => {
                tracing::error!(error = %e, "sync error");
                send(&queue, Frame::Error { code: "internal".into(), message: "internal error".into() });
            }
        }
    }
    disconnect_socket(&s, &queue).await;
    drop(session);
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
            let ids: Vec<String> =
                peers.iter().filter(|(_, p)| p.queue.same_channel(&sender)).map(|(id, _)| id.clone()).collect();
            for id in ids {
                typing::disconnect(&conn, &mut peers, &id, now_ms());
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
}

fn hello(s: &AppState, queue: &queue::Queue, token: &str, h: HelloIn) -> Result<ingest::Session, AuthError> {
    let HelloIn { epoch, mut cursors, clock, outbox, window } = h;
    let now = now_ms();
    let started = std::time::Instant::now();
    let sent_before = crate::metrics::get().catchup_ops_sent.load(Relaxed);
    let offset = now - clock.wall;
    let who = {
        let conn = s.db.write(Class::Catchup);
        let who = auth::authenticate(&conn, token, now, s.session_ttl())?;
        conn.execute("UPDATE device SET clock_offset_ms = ?2 WHERE id = ?1", rusqlite::params![who.device_id, offset])?;
        let scopes = ingest::scopes_of(&conn, &who.account_id)?;
        let max_seq: BTreeMap<String, i64> =
            scopes.iter().map(|sc| Ok((sc.clone(), oplog::max_seq(&conn, sc)?))).collect::<anyhow::Result<_>>()?;
        let server_epoch = s.epoch(&conn);
        if epoch.as_ref().is_some_and(|e| *e != server_epoch)
            || cursors.iter().any(|(sc, c)| *c > *max_seq.get(sc).unwrap_or(&0))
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
                },
            );
            register(s, &conn, queue, &who.account_id, &who.device_id, scopes, window);
            crate::metrics::get().hello_seconds.since(started);
            crate::metrics::get().hello_ops.observe(0);
            return Ok(ingest::Session {
                account_id: who.account_id,
                device_id: who.device_id,
                sample: ClockSample { server_time: now, mono: clock.mono, boot_id: clock.boot_id, offset_ms: offset },
            });
        }
        who
    };
    loop {
        let draft = super::paged::build(s, &who.account_id, &cursors, window, None, || {
            anyhow::ensure!(!queue.closed(), "socket closed during catch-up");
            Ok(())
        })?;
        let conn = s.db.write(Class::Catchup);
        if !auth::device_active(&conn, &who.device_id) {
            return Err(AuthError::UnknownDevice);
        }
        let scopes = draft.scopes();
        let max_seq = draft.ends();
        let server_epoch = s.epoch(&conn);
        let reconcile = epoch.as_ref().is_some_and(|e| *e != server_epoch)
            || cursors.iter().any(|(sc, c)| *c > *max_seq.get(sc).unwrap_or(&0));
        // A restore hello only requests reconciliation; its subsequent Pulls carry history.
        let prefix = if reconcile {
            None
        } else {
            let Some(prefix) = super::paged::finish(s, &conn, &who.account_id, window, draft)? else {
                cursors.values_mut().for_each(|cursor| *cursor = 0);
                continue;
            };
            Some(prefix)
        };
        send(
            queue,
            Frame::Welcome {
                server_time: now,
                epoch: server_epoch,
                account_id: who.account_id.clone(),
                offset_ms: offset,
                scopes: scopes.clone(),
                max_seq,
                reconcile,
                core_min: "0.1.0".into(),
            },
        );
        if let Some(prefix) = prefix {
            if let Err(e) = crate::reconcile::hello(&conn, &who.device_id, outbox, now) {
                tracing::warn!(error = %e, "can't note a reconciled device");
            }
            super::paged::enqueue(queue, prefix);
        }
        register(s, &conn, queue, &who.account_id, &who.device_id, scopes, window);
        break;
    }
    let m = crate::metrics::get();
    m.hello_seconds.since(started);
    m.hello_ops.observe(m.catchup_ops_sent.load(Relaxed).saturating_sub(sent_before));
    Ok(ingest::Session {
        account_id: who.account_id,
        device_id: who.device_id,
        sample: ClockSample { server_time: now, mono: clock.mono, boot_id: clock.boot_id, offset_ms: offset },
    })
}

pub(super) fn register(
    s: &AppState,
    conn: &Connection,
    queue: &queue::Queue,
    account: &str,
    device: &str,
    scopes: Vec<String>,
    window: Option<i64>,
) {
    // The prefix/tail is already queued. Still under the writer, register before any live push.
    let mut peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
    typing::disconnect(conn, &mut peers, device, now_ms());
    peers.insert(
        device.into(),
        Peer {
            account: account.into(),
            scopes: scopes.into_iter().collect(),
            paused: BTreeSet::new(),
            window,
            typing: typing::DeviceTyping::default(),
            queue: queue.clone(),
        },
    );
}

fn pull(
    s: &AppState,
    queue: &queue::Queue,
    sess: &ingest::Session,
    scope: String,
    after: i64,
    window: Option<i64>,
) -> anyhow::Result<SocketStep> {
    {
        let conn = s.db.write(Class::Catchup);
        if !auth::device_active(&conn, &sess.device_id) {
            send(queue, Frame::Error { code: "unauthenticated".into(), message: "this device was signed out".into() });
            return Ok(SocketStep::Close);
        }
        if !ingest::can_access(&conn, &sess.account_id, &scope)? {
            return Ok(SocketStep::Continue);
        }
        let mut peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
        let peer = peers
            .get_mut(&sess.device_id)
            .filter(|p| p.queue.same_channel(queue))
            .ok_or_else(|| anyhow::anyhow!("socket was replaced"))?;
        peer.paused.insert(scope.clone());
    }
    let mut cursors = BTreeMap::from([(scope.clone(), after)]);
    loop {
        let draft = super::paged::build(s, &sess.account_id, &cursors, window, Some(&scope), || {
            anyhow::ensure!(!queue.closed(), "socket closed during catch-up");
            Ok(())
        })?;
        let conn = s.db.write(Class::Catchup);
        if !auth::device_active(&conn, &sess.device_id) {
            send(queue, Frame::Error { code: "unauthenticated".into(), message: "this device was signed out".into() });
            return Ok(SocketStep::Close);
        }
        let Some(prefix) = super::paged::finish(s, &conn, &sess.account_id, window, draft)? else {
            cursors.insert(scope.clone(), 0);
            continue;
        };
        let mut peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
        let peer = peers
            .get_mut(&sess.device_id)
            .filter(|p| p.queue.same_channel(queue))
            .ok_or_else(|| anyhow::anyhow!("socket was replaced"))?;
        super::paged::enqueue(queue, prefix);
        peer.paused.remove(&scope);
        return Ok(SocketStep::Continue);
    }
}

fn push(
    s: &AppState,
    queue: &queue::Queue,
    sess: &ingest::Session,
    batch: String,
    ops: Vec<Op>,
    restore: bool,
) -> anyhow::Result<()> {
    let now = now_ms();
    let mut conn = s.db.write(Class::Ingest);
    if !auth::device_active(&conn, &sess.device_id) {
        send(queue, Frame::Error { code: "unauthenticated".into(), message: "this device was signed out".into() });
        return Ok(());
    }
    let batch_started = std::time::Instant::now();
    let t = conn.transaction()?;
    let mut results = Vec::with_capacity(ops.len());
    let mut fresh: Vec<ingest::Accepted> = Vec::new();
    for o in ops {
        let (r, new) = ingest::accept(&t, sess, o, now, restore)?;
        results.push(r);
        fresh.extend(new);
    }
    t.commit()?;
    crate::metrics::get().ingest_batch_seconds.since(batch_started);
    send(queue, Frame::Ack { batch, results });
    if fresh.is_empty() {
        return Ok(());
    }
    fan_out(s, &conn, &fresh, Some(&sess.device_id))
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
        for earlier in crate::visibility::backfill_for_public_send(conn, o)? {
            if let Some(seq) = earlier.seq {
                deliver.entry(seq).or_insert(earlier);
            }
        }
    }
    // Each op's serialized size, once per batch: a queued frame is charged its own bytes, and
    // serializing per device would be wasteful (queue.rs).
    let weights: BTreeMap<i64, usize> =
        deliver.iter().map(|(seq, o)| (*seq, serde_json::to_string(o).map_or(256, |text| text.len()))).collect();
    // ops that change who may view which channel (perms.rs): connected devices get the scope's
    // digest again, and one that gained or lost a channel repairs by re-pulling (SYNC.md §4.2)
    let rechecked: BTreeSet<&str> = fresh
        .iter()
        .filter(|o| {
            matches!(
                o.kind.as_str(),
                "channel.set_permission"
                    | "space.set_permission"
                    | "space.set_role"
                    | "space.set_roles"
                    | "space.join"
                    | "space.leave"
            )
        })
        .map(|o| o.scope.as_str())
        .collect();
    let mut peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
    // The caller holds the db lock, so scopes cannot change during this fan-out.
    let mut scopes_by_account: HashMap<&str, BTreeSet<String>> = HashMap::new();
    for (device, p) in peers.iter_mut() {
        // scope changes (e.g. someone was added to a space)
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
        let mut by_scope: BTreeMap<&str, Vec<Op>> = BTreeMap::new();
        for o in deliver.values().filter(|o| {
            (skip != Some(device.as_str()) || o.device_id.as_deref() != skip)
                && p.scopes.contains(&o.scope)
                && !p.paused.contains(&o.scope)
                && !chorus_core::sync::outside_window(o, p.window)
        }) {
            if crate::visibility::op_visible_to(conn, &p.account, o)? {
                by_scope.entry(o.scope.as_str()).or_default().push(o.clone());
            }
        }
        for (scope, ops) in by_scope {
            let to = ops.last().and_then(|o| o.seq).unwrap_or(0);
            let bytes: usize =
                ops.iter().filter_map(|o| o.seq).map(|seq| weights.get(&seq).copied().unwrap_or(256)).sum();
            let queued = ops.len();
            p.queue.ops(Frame::Ops { scope: scope.into(), ops, to }, queued, bytes);
        }
        for scope in rechecked.iter().filter(|sc| p.scopes.contains(**sc) && !p.paused.contains(**sc)) {
            let to = oplog::max_seq(conn, scope)?;
            let digest = crate::digests::digest_in(conn, &p.account, scope, p.window)?;
            p.queue.frame(Frame::Caught { scope: (*scope).into(), to, digest });
        }
    }
    // cross-account read receipts (D-131): live frames only, after the scopes above are current
    reads::relay(conn, &peers, &mut s.read_sent.lock().unwrap_or_else(|e| e.into_inner()), fresh);
    let m = crate::metrics::get();
    m.fanout_peers.observe(peers.len() as u64);
    m.fanout_seconds.since(started);
    Ok(())
}
