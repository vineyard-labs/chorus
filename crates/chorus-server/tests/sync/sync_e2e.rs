//! End to end: the real client engine (`chorus_core::sync::ClientEngine`) against the real server
//! over a real WebSocket. Two devices of one account plus a friend; ops flow both ways, a device
//! catches up after being offline, and invalid ops come back rejected.
use crate::common;

use std::time::Duration;

use base64::Engine as _;
use chorus_core::hlc::HlcClock;
use chorus_core::id::new_id;
use chorus_core::model;
use chorus_core::op::Op;
use chorus_core::sync::{ClientEngine, ClientStore, ClockReading, Frame, MemStore, ParentState};
use chorus_core::time::TimeSource;
use chorus_server::{accounts, app, auth, config::Config, db};
use futures_util::{SinkExt, StreamExt};
use p256::pkcs8::EncodePublicKey;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_tungstenite::tungstenite::Message;

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Server {
    base: String,
    state: app::AppState,
    /// The router task, so dropping the server ends it (and with it the state clone it holds).
    task: Option<tokio::task::JoinHandle<()>>,
    /// A file-backed server's data directory: deleted when the server is dropped, pass or fail.
    dir: Option<common::TestDir>,
}

impl Server {
    /// The data directory of a file-backed server (the WAL assertions read it).
    fn dir(&self) -> &std::path::Path {
        self.dir.as_ref().expect("a file-backed server").path()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.state.shutdown();
        // The router holds a clone of the state, and so does every open socket's task. End the
        // router here (its task is aborted rather than drained: a test's keep-alive sockets would
        // hold a graceful shutdown open); the directory guard's retries then wait out the socket
        // tasks the runtime is ending, so Windows can delete the database.
        if let Some(task) = self.task.take() {
            task.abort();
            // Only a directory needs the wait (and only a multi-thread runtime can make progress
            // on the aborted task while this drop runs on the test's own thread).
            if self.dir.is_some() {
                let end = std::time::Instant::now() + Duration::from_secs(5);
                while !task.is_finished() && std::time::Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
}

async fn start() -> Server {
    start_with(Config::default()).await
}

async fn start_with(cfg: Config) -> Server {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    db::set_meta(&conn, "instance_id", "test").unwrap();
    db::set_meta(&conn, "epoch", "1").unwrap();
    let state = app::Shared::new(conn, cfg).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app::router(state.clone());
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Server { base: format!("127.0.0.1:{}", addr.port()), state, task: Some(task), dir: None }
}

fn pubkey(seed: u8) -> String {
    let sk = p256::ecdsa::SigningKey::from_slice(&[seed; 32]).unwrap();
    base64::engine::general_purpose::STANDARD.encode(sk.verifying_key().to_public_key_der().unwrap().as_bytes())
}

async fn enrol(s: &Server, kind: auth::InviteKind, account: Option<&str>, seed: u8, handle: &str) -> Value {
    let code = {
        let c = s.state.db.lock().unwrap();
        auth::create_invite(&c, kind, account, "t", auth::INVITE_TTL_MS, 1, chorus_server::now_ms()).unwrap()
    };
    let body = json!({
        "code": code,
        "device": {"name": format!("dev{seed}"), "platform": "cli", "public_key": pubkey(seed)},
        "account": {"display_name": handle, "handle": handle},
    });
    let r =
        reqwest::Client::new().post(format!("http://{}/api/v1/auth/redeem", s.base)).json(&body).send().await.unwrap();
    assert_eq!(r.status(), 201);
    r.json().await.unwrap()
}

struct Device {
    token: String,
    store: MemStore,
    engine: ClientEngine,
    clock: HlcClock,
    ws: Option<Ws>,
}

impl Device {
    fn new(e: &Value, node: u32) -> Device {
        Device {
            token: e["session"].as_str().unwrap().into(),
            store: MemStore::default(),
            engine: ClientEngine::new(e["device_id"].as_str().unwrap()),
            clock: HlcClock::new(node),
            ws: None,
        }
    }

    async fn send(&mut self, frames: Vec<Frame>) {
        let ws = self.ws.as_mut().unwrap();
        for f in frames {
            ws.send(Message::Text(serde_json::to_string(&f).unwrap().into())).await.unwrap();
        }
    }

    async fn connect(&mut self, s: &Server) {
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/v1/sync", s.base)).await.unwrap();
        self.ws = Some(ws);
        let clock = ClockReading { wall: chorus_server::now_ms(), mono: None, boot_id: None };
        let hello = self.engine.on_connect(&mut self.store, clock, &self.token);
        self.send(vec![hello]).await;
    }

    fn disconnect(&mut self) {
        self.ws = None;
        self.engine.on_disconnect();
    }

    /// Process incoming frames until the socket is quiet for `quiet`.
    async fn drain(&mut self, quiet: Duration) {
        loop {
            let ws = self.ws.as_mut().unwrap();
            let msg = match tokio::time::timeout(quiet, ws.next()).await {
                Ok(Some(Ok(Message::Text(t)))) => t,
                Ok(Some(Ok(_))) => continue,
                _ => return,
            };
            let f: Frame = serde_json::from_str(&msg).unwrap();
            if let Frame::Error { message, .. } = &f {
                panic!("server error: {message}");
            }
            let out = self.engine.on_frame(&mut self.store, f);
            self.send(out).await;
        }
    }

    fn scope(&self, prefix: &str) -> String {
        self.store.scopes.iter().find(|s| s.starts_with(prefix)).cloned().unwrap()
    }

    async fn create(&mut self, kind: &str, scope: &str, entity: &str, payload: Value) -> String {
        let id = self.queue(kind, scope, entity, payload);
        self.flush().await;
        id
    }

    /// A local op kept unsent: two of them sent by [`Device::flush`] travel in one batch.
    fn queue(&mut self, kind: &str, scope: &str, entity: &str, payload: Value) -> String {
        let o = self.op(kind, scope, entity, payload);
        let id = o.id.clone();
        self.store.add_local(o);
        id
    }

    /// An op built exactly as [`Device::queue`] builds one, but not put in the outbox: for a batch
    /// pushed by hand, the way an installed client that does not separate dependents sends one.
    fn op(&mut self, kind: &str, scope: &str, entity: &str, payload: Value) -> Op {
        let now = chorus_server::now_ms();
        Op {
            id: new_id(now as u64, rand::random()),
            kind: kind.into(),
            v: 1,
            scope: scope.into(),
            entity_id: Some(entity.into()),
            hlc: self.clock.tick(now as u64),
            device_at: now,
            tz_offset_min: 60,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: self.store.cursor(scope),
            member_id: None,
            payload,
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        }
    }

    /// Push `ops` as one batch by hand and return its results: the server's same-batch hold for a
    /// client that sends a dependent with the op that creates what it names. This build's engine
    /// never does (P-3), so what is under test here is the server, not the send ordering. The ack
    /// is matched by its batch, not taken as the next one on the socket: an earlier batch's ack can
    /// still be unread (`settle_chain`, a slow ack under gate load), and then the results would be
    /// another batch's (the trap `5c4df394` fixed for `space.join`). A skipped ack was already fed
    /// to `engine.on_frame` by `next_ack`.
    async fn push_raw(&mut self, ops: Vec<Op>) -> Vec<chorus_core::sync::AckResult> {
        const BATCH: &str = "installed-client";
        self.send(vec![Frame::Push { batch: BATCH.into(), ops, restore: false }]).await;
        loop {
            let frame = next_ack(self).await;
            if matches!(&frame, Frame::Ack { batch, .. } if batch == BATCH) {
                return acks(frame);
            }
        }
    }

    /// Send whatever [`Device::pump`] would: the outbox, including an offline backlog.
    async fn flush(&mut self) {
        if self.ws.is_some() {
            let out = self.engine.pump(&self.store);
            self.send(out).await;
        }
    }

    /// [`Device::drain`], counting the frames that say how the server's digests were reached: a
    /// pull is one repair round trip, a caught frame one end of catch-up for a scope.
    async fn drain_counted(&mut self, quiet: Duration) -> Counts {
        let mut counts = Counts::default();
        loop {
            let ws = self.ws.as_mut().unwrap();
            let msg = match tokio::time::timeout(quiet, ws.next()).await {
                Ok(Some(Ok(Message::Text(t)))) => t,
                Ok(Some(Ok(_))) => continue,
                _ => return counts,
            };
            let f: Frame = serde_json::from_str(&msg).unwrap();
            if let Frame::Caught { .. } = &f {
                counts.caught += 1;
            }
            if let Frame::Scope { remove, .. } = &f
                && !remove.is_empty()
            {
                counts.scope_removed += remove.len();
            }
            if let Frame::Error { message, .. } = &f {
                panic!("server error: {message}");
            }
            // a repair is the engine's transition (`ClientEngine::repairs`), one pull from zero each;
            // every other pull is an ordinary one, whatever its cursor (a scope this device holds
            // nothing of is pulled from zero without being repaired)
            let repairs = self.engine.repairs;
            let out = self.engine.on_frame(&mut self.store, f);
            let repaired = (self.engine.repairs - repairs) as usize;
            let pulls = out.iter().filter(|f| matches!(f, Frame::Pull { .. })).count();
            let from_zero: Vec<&str> = out
                .iter()
                .filter_map(|f| match f {
                    Frame::Pull { scope, after: 0 } => Some(scope.as_str()),
                    _ => None,
                })
                .collect();
            assert!(from_zero.len() >= repaired, "a repair pulls from zero: {out:?}");
            counts.pulls += repaired;
            counts.checks += pulls - repaired;
            // which of them were the repairs: the scopes the engine is repairing now
            let repairing = self.engine.repairing();
            counts
                .zero_checks
                .extend(from_zero.into_iter().filter(|sc| !repairing.iter().any(|r| r == sc)).map(str::to_string));
            self.send(out).await;
        }
    }
}

#[derive(Default, Debug, Clone)]
struct Counts {
    /// Repair pulls: one round trip each, counted by the engine's repair transition
    /// (`ClientEngine::repairs`), not by the cursor a pull carries.
    pulls: usize,
    /// Every other pull: a scope checked again (a closing restore window, D-467), a scope added, a
    /// recheck. Counted whatever its cursor.
    checks: usize,
    /// The scopes of those `checks` that went from cursor zero (a scope this device holds nothing of).
    zero_checks: Vec<String>,
    /// Scope catch-ups that ended with the server's digest.
    caught: usize,
    /// Scopes the server took away (the reset the repair must not need).
    scope_removed: usize,
}

const Q: Duration = Duration::from_millis(250);

#[tokio::test(flavor = "multi_thread")]
async fn devices_sync_through_the_real_server() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 1, "stars").await;
    let acct = a["account_id"].as_str().unwrap().to_string();
    let phone_e = a.clone();
    let desk_e = enrol(&s, auth::InviteKind::Device, Some(&acct), 2, "").await;

    let mut phone = Device::new(&phone_e, 1);
    let mut desk = Device::new(&desk_e, 2);
    phone.connect(&s).await;
    phone.drain(Q).await;
    desk.connect(&s).await;
    desk.drain(Q).await;
    // both see the server-created internal space, #general, Handover and Notes (D-132)
    let space = phone.scope("space:");
    assert_eq!(phone.store.confirmed().filter(|o| o.scope == space).count(), 5);
    assert_eq!(desk.store.confirmed().filter(|o| o.scope == space).count(), 5);

    // phone creates a member; desk receives it live
    let acct_scope = format!("account:{acct}");
    let kai = new_id(1, [42; 10]);
    phone.create("member.create", &acct_scope, &kai, json!({"name": "Kai"})).await;
    phone.drain(Q).await;
    desk.drain(Q).await;
    assert!(desk.store.confirmed().any(|o| o.entity_id.as_deref() == Some(kai.as_str())), "live fan-out");

    // desk goes offline and switches; phone renames Kai meanwhile
    desk.disconnect();
    let sw = new_id(2, [43; 10]);
    desk.create(
        "front.switch",
        &acct_scope,
        &sw,
        json!({"entries": [{"subject_type": "member", "subject_id": kai, "is_primary": true}]}),
    )
    .await;
    phone.create("member.set", &acct_scope, &kai, json!({"name": "Kai R"})).await;
    phone.drain(Q).await;
    // an invalid op is rejected, not lost silently
    let bad = phone.create("member.set", &acct_scope, &kai, json!({"account_id": "evil"})).await;
    phone.drain(Q).await;
    assert!(phone.store.rejected.contains_key(&bad));

    // desk reconnects: pushes its switch, catches up on the rename
    desk.connect(&s).await;
    desk.drain(Q).await;
    phone.drain(Q).await;
    for d in [&phone, &desk] {
        assert!(d.store.pending(&Default::default(), 99, false).is_empty(), "nothing pending");
        let p = model::project(d.store.confirmed());
        assert_eq!(p.row("member", &kai).unwrap().fields["name"], "Kai R");
        let fold = &p.fronts[&acct];
        assert_eq!(fold.current[0].subject_id, kai);
    }
    assert_eq!(model::project(phone.store.confirmed()).canonical(), model::project(desk.store.confirmed()).canonical());
    // and the server's SQL agrees
    {
        let c = s.state.db.lock().unwrap();
        let name: String = c.query_row("SELECT name FROM member WHERE id = ?1", [&kai], |r| r.get(0)).unwrap();
        assert_eq!(name, "Kai R");
        let fronting: String =
            c.query_row("SELECT subject_id FROM front_interval WHERE end_at IS NULL", [], |r| r.get(0)).unwrap();
        assert_eq!(fronting, kai);
    }

    // a friend can't read the system's scopes
    let f = enrol(&s, auth::InviteKind::Person, None, 3, "friend").await;
    let mut friend = Device::new(&f, 3);
    friend.connect(&s).await;
    friend.drain(Q).await;
    assert!(!friend.store.scopes.contains(&acct_scope));
    assert!(friend.store.confirmed().all(|o| o.scope != acct_scope && o.scope != space));
}

#[tokio::test]
async fn bad_token_is_refused() {
    let s = start().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/v1/sync", s.base)).await.unwrap();
    let hello = Frame::Hello {
        device_id: "x".into(),
        token: "nope".into(),
        epoch: None,
        cursors: Default::default(),
        view_seq: 0,
        digests: Default::default(),
        clock: ClockReading { wall: 0, mono: None, boot_id: None },
        core: String::new(),
        app: String::new(),
        outbox: 0,
        window: None,
        fence: None,
        caps: Vec::new(),
        known_channels: Default::default(),
        lost_channels: Default::default(),
    };
    ws.send(Message::Text(serde_json::to_string(&hello).unwrap().into())).await.unwrap();
    let Some(Ok(Message::Text(t))) = ws.next().await else { panic!("no reply") };
    let f: Frame = serde_json::from_str(&t).unwrap();
    assert!(matches!(f, Frame::Error { code, .. } if code == "unauthenticated"));
}

#[tokio::test]
async fn a_device_links_another_device_to_its_account() {
    let s = start().await;
    let e = enrol(&s, auth::InviteKind::System, None, 21, "stars").await;
    let http = reqwest::Client::new();
    let url = format!("http://{}/api/v1/devices/invite", s.base);
    assert_eq!(http.post(&url).send().await.unwrap().status(), 401);
    let inv: Value =
        http.post(&url).bearer_auth(e["session"].as_str().unwrap()).send().await.unwrap().json().await.unwrap();
    let code = inv["code"].as_str().unwrap();
    assert!(inv["url"].as_str().unwrap().ends_with(code));
    let body = json!({"code": code, "device": {"name": "phone", "platform": "android", "public_key": pubkey(22)}});
    let r = http.post(format!("http://{}/api/v1/auth/redeem", s.base)).json(&body).send().await.unwrap();
    assert_eq!(r.status(), 201);
    let phone: Value = r.json().await.unwrap();
    assert_eq!(phone["account_id"], e["account_id"]);
    // one use only
    let body = json!({"code": code, "device": {"name": "again", "platform": "android", "public_key": pubkey(23)}});
    let r = http.post(format!("http://{}/api/v1/auth/redeem", s.base)).json(&body).send().await.unwrap();
    assert_eq!(r.status(), 400);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_friend_follows_a_system() {
    let s = start().await;
    let sys = enrol(&s, auth::InviteKind::System, None, 31, "stars").await;
    let friend = enrol(&s, auth::InviteKind::Person, None, 32, "alex").await;
    let mut phone = Device::new(&sys, 31);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let acct_scope = phone.scope("account:");

    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{}/api/v1{p}", s.base);
    let tok = |e: &Value| e["session"].as_str().unwrap().to_string();

    // the friend asks; the system's connected phone sees the request live
    let r =
        http.post(url("/follows")).bearer_auth(tok(&friend)).json(&json!({"target": "@Stars"})).send().await.unwrap();
    assert_eq!(r.status(), 201);
    let id = r.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string();
    // asking again while open returns the same follow
    let again: Value = http
        .post(url("/follows"))
        .bearer_auth(tok(&friend))
        .json(&json!({"target": "stars"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(again["id"], id.as_str());
    phone.drain(Q).await;
    let p = model::project(phone.store.confirmed());
    let row = &p.rows["follow"][&id];
    assert_eq!(row.fields["status"], "requested");
    assert_eq!(row.fields["follower_account_id"], friend["account_id"]);

    // the system accepts from its own device
    phone.create("follow.accept", &acct_scope, &id, json!({})).await;
    phone.drain(Q).await;
    let list: Value = http.get(url("/follows")).bearer_auth(tok(&friend)).send().await.unwrap().json().await.unwrap();
    assert_eq!(list["following"][0]["status"], "active");
    assert_eq!(list["following"][0]["account"]["handle"], "stars");
    let list: Value = http.get(url("/follows")).bearer_auth(tok(&sys)).send().await.unwrap().json().await.unwrap();
    assert_eq!(list["followers"][0]["account"]["handle"], "alex");

    // prefs: only the follower, and they must parse
    let prefs = json!({"levels": ["front"], "quiet_hours": {"from": "23:00", "to": "08:00"}});
    let r = http.put(url(&format!("/follows/{id}/prefs"))).bearer_auth(tok(&sys)).json(&prefs).send().await.unwrap();
    assert_eq!(r.status(), 403);
    let r = http
        .put(url(&format!("/follows/{id}/prefs")))
        .bearer_auth(tok(&friend))
        .json(&json!({"levels": 3}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let r = http.put(url(&format!("/follows/{id}/prefs"))).bearer_auth(tok(&friend)).json(&prefs).send().await.unwrap();
    assert_eq!(r.status(), 204);
    // the follower's prefs (quiet hours, mutes, time zone) never reach the followed system's
    // devices, but the server and the follower's own view have them
    phone.drain(Q).await;
    assert!(!phone.store.confirmed().any(|o| o.kind == "follow.set_prefs"), "prefs leaked to the followed system");
    let stored: String =
        s.state.db.lock().unwrap().query_row("SELECT prefs FROM follow WHERE id = ?1", [&id], |r| r.get(0)).unwrap();
    assert!(stored.contains("23:00"), "{stored}");
    let mine: Value = http.get(url("/follows")).bearer_auth(tok(&friend)).send().await.unwrap().json().await.unwrap();
    assert_eq!(mine["following"][0]["prefs"]["quiet_hours"]["from"], "23:00");
    let theirs: Value = http.get(url("/follows")).bearer_auth(tok(&sys)).send().await.unwrap().json().await.unwrap();
    assert_eq!(theirs["followers"][0]["prefs"], json!({}), "the followed account doesn't get them from the API either");

    // a client can't forge a follow request into its own scope for someone else
    let forged = phone
        .create("follow.request", &acct_scope, &new_id(9, [9; 10]), json!({"follower_account_id": "someone-else"}))
        .await;
    phone.drain(Q).await;
    assert!(phone.store.rejected.iter().any(|(op, _)| *op == forged));
    // nor publish made-up poll totals: tallies are derived by the server (D-086)
    let tally = phone
        .create("post.poll_tally", &acct_scope, &new_id(9, [8; 10]), json!({"counts": {"a": 99}, "voters": 99}))
        .await;
    phone.drain(Q).await;
    assert!(phone.store.rejected.iter().any(|(op, _)| *op == tally));

    // unfollow
    let r = http.delete(url(&format!("/follows/{id}"))).bearer_auth(tok(&friend)).send().await.unwrap();
    assert_eq!(r.status(), 204);
    phone.drain(Q).await;
    assert_eq!(model::project(phone.store.confirmed()).rows["follow"][&id].fields["status"], "ended");
    let list: Value = http.get(url("/follows")).bearer_auth(tok(&friend)).send().await.unwrap().json().await.unwrap();
    assert_eq!(list["following"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn the_server_hosts_the_android_update() {
    let dir = common::TestDir::new("chorus-apk");
    let mut cfg = Config::default();
    cfg.server.android_dir = Some(dir.path().to_path_buf());
    let s = start_with(cfg).await;
    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{}{p}", s.base);
    assert_eq!(http.get(url("/api/v1/android/latest")).send().await.unwrap().status(), 404);
    std::fs::write(dir.join("chorus.apk"), b"PK fake apk").unwrap();
    std::fs::write(
        dir.join("chorus.json"),
        br#"{"version_code": 42, "version_name": "0.2.0", "sha256": "ab", "size": 11}"#,
    )
    .unwrap();
    let meta: Value = http.get(url("/api/v1/android/latest")).send().await.unwrap().json().await.unwrap();
    assert_eq!(meta["version_code"], 42);
    assert!(meta["url"].as_str().unwrap().ends_with("/download/android"));
    let r = http.get(url("/download/android")).send().await.unwrap();
    assert_eq!(r.headers()["content-type"], "application/vnd.android.package-archive");
    assert_eq!(r.bytes().await.unwrap().as_ref(), b"PK fake apk");
    drop(http);
    drop(s);
}

#[tokio::test(flavor = "multi_thread")]
async fn api_tokens_read_the_front_and_stream_switches() {
    let s = start().await;
    let sys = enrol(&s, auth::InviteKind::System, None, 41, "stars").await;
    let mut phone = Device::new(&sys, 41);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let acct = phone.scope("account:");
    let kai = new_id(1, [42; 10]);
    phone.create("member.create", &acct, &kai, json!({"name": "Kai", "color": "#C0694E"})).await;
    phone.drain(Q).await;

    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{}/api/v1{p}", s.base);
    let session = sys["session"].as_str().unwrap().to_string();
    let r = http
        .post(url("/tokens"))
        .bearer_auth(&session)
        .json(&json!({"name": "obs", "scopes": ["read:front", "stream"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let created: Value = r.json().await.unwrap();
    let token = created["token"].as_str().unwrap().to_string();
    assert!(token.starts_with("chorus_"));
    // tokens can't mint tokens, and scopes are enforced
    let r = http
        .post(url("/tokens"))
        .bearer_auth(&token)
        .json(&json!({"name": "x", "scopes": ["stream"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    assert_eq!(http.get(url("/members")).bearer_auth(&token).send().await.unwrap().status(), 403);
    let front: Value = http.get(url("/front")).bearer_auth(&token).send().await.unwrap().json().await.unwrap();
    assert_eq!(front["front"].as_array().unwrap().len(), 0);

    // the stream: first event is the current front, then a live switch from the phone
    let mut sse = http.get(url(&format!("/stream?token={token}"))).send().await.unwrap();
    assert_eq!(sse.status(), 200);
    let mut buf = String::new();
    async fn until(sse: &mut reqwest::Response, buf: &mut String, needle: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !buf.contains(needle) {
            let chunk =
                tokio::time::timeout_at(deadline, sse.chunk()).await.expect("stream timed out").unwrap().unwrap();
            buf.push_str(&String::from_utf8_lossy(&chunk));
        }
    }
    until(&mut sse, &mut buf, "\n\n").await;
    assert!(buf.starts_with("event: front"), "{buf}");
    let sw = new_id(2, [43; 10]);
    phone
        .create(
            "front.switch",
            &acct,
            &sw,
            json!({"entries": [{"subject_type": "member", "subject_id": kai, "level": "front", "is_primary": true}]}),
        )
        .await;
    phone.drain(Q).await;
    until(&mut sse, &mut buf, "\"Kai\"").await;
    let front: Value = http.get(url("/front")).bearer_auth(&token).send().await.unwrap().json().await.unwrap();
    assert_eq!(front["front"][0]["name"], "Kai");
    let switches: Value =
        http.get(url("/front/switches")).bearer_auth(&token).send().await.unwrap().json().await.unwrap();
    assert_eq!(switches["items"].as_array().unwrap().len(), 1);

    // messages on the stream need read:messages; a message-only stream gets just messages
    assert_eq!(http.get(url(&format!("/stream?token={token}&events=message"))).send().await.unwrap().status(), 403);
    let (_, t) = {
        let r = http
            .post(url("/tokens"))
            .bearer_auth(&session)
            .json(&json!({"name": "log", "scopes": ["read:messages", "stream"]}))
            .send()
            .await
            .unwrap();
        (r.status(), r.json::<Value>().await.unwrap())
    };
    let logger = t["token"].as_str().unwrap().to_string();
    let mut msse = http.get(url(&format!("/stream?token={logger}&events=message"))).send().await.unwrap();
    assert_eq!(msse.status(), 200);
    let home = phone.scope("space:");
    let p = model::project(phone.store.confirmed());
    let general = p.rows["channel"].iter().find(|(_, r)| r.fields["name"] == "general").unwrap().0.clone();
    let m = new_id(3, [44; 10]);
    phone
        .create(
            "message.send",
            &home,
            &m,
            json!({"channel_id": general, "authors": [kai], "text": "on the stream", "entities": []}),
        )
        .await;
    phone.drain(Q).await;
    let mut mbuf = String::new();
    until(&mut msse, &mut mbuf, "on the stream").await;
    assert!(mbuf.starts_with("event: message"), "no front event first on a message-only stream: {mbuf}");
    assert!(mbuf.contains("\"channel\":\"general\""), "{mbuf}");

    // revoke: the token stops working
    let list: Value = http.get(url("/tokens")).bearer_auth(&session).send().await.unwrap().json().await.unwrap();
    let id = list["items"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(http.delete(url(&format!("/tokens/{id}"))).bearer_auth(&session).send().await.unwrap().status(), 204);
    assert_eq!(http.get(url("/front")).bearer_auth(&token).send().await.unwrap().status(), 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn webhooks_post_signed_events() {
    // a receiver on the loopback
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(axum::http::HeaderMap, String)>();
    let receiver = axum::Router::new().route(
        "/hook",
        axum::routing::post(move |h: axum::http::HeaderMap, body: String| {
            let tx = tx.clone();
            async move {
                let _ = tx.send((h, body));
                axum::http::StatusCode::NO_CONTENT
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook = format!("http://{}/hook", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, receiver).await.unwrap() });

    // the receiver is on loopback, which only `any` allows
    let mut cfg = Config::default();
    cfg.security.webhook_targets = Some(chorus_server::config::WebhookTargets::Any);
    let s = start_with(cfg).await;
    let sys = enrol(&s, auth::InviteKind::System, None, 51, "stars").await;
    let mut phone = Device::new(&sys, 51);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let acct = phone.scope("account:");
    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{}/api/v1{p}", s.base);
    let session = sys["session"].as_str().unwrap().to_string();

    // (which targets each `webhook_targets` mode refuses is covered by webhooks::tests::url_rules)
    let created: Value = http
        .post(url("/webhooks"))
        .bearer_auth(&session)
        .json(&json!({"url": hook, "events": ["front.switch", "member.created"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let secret = created["secret"].as_str().unwrap().to_string();
    let id = created["id"].as_str().unwrap().to_string();
    let listed: Value = http.get(url("/webhooks")).bearer_auth(&session).send().await.unwrap().json().await.unwrap();
    assert!(listed["items"][0].get("secret").is_none(), "the secret is shown once");

    async fn next(
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<(axum::http::HeaderMap, String)>,
    ) -> (axum::http::HeaderMap, Value, String) {
        let (h, body) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.expect("no webhook").unwrap();
        let v: Value = serde_json::from_str(&body).unwrap();
        (h, v, body)
    }
    let check = |h: &axum::http::HeaderMap, body: &str| {
        let sig = h["chorus-signature"].to_str().unwrap();
        let t: i64 = sig.split(',').next().unwrap().trim_start_matches("t=").parse().unwrap();
        assert_eq!(sig, chorus_server::webhooks::signature(&secret, t, body));
    };

    let kai = new_id(1, [52; 10]);
    phone.create("member.create", &acct, &kai, json!({"name": "Kai"})).await;
    phone.drain(Q).await;
    let (h, v, body) = next(&mut rx).await;
    check(&h, &body);
    assert_eq!(h["chorus-event"], "member.created");
    assert_eq!(v["data"]["name"], "Kai");

    // not subscribed to member.updated: nothing is sent for the edit; the switch is
    phone.create("member.set", &acct, &kai, json!({"pronouns": "they/them"})).await;
    phone
        .create(
            "front.switch",
            &acct,
            &new_id(2, [53; 10]),
            json!({"entries": [{"subject_type": "member", "subject_id": kai, "level": "front", "is_primary": true}]}),
        )
        .await;
    phone.drain(Q).await;
    let (h, v, body) = next(&mut rx).await;
    check(&h, &body);
    assert_eq!(v["event"], "front.switch");
    assert_eq!(v["data"]["front"][0]["name"], "Kai");

    // the test button
    let t: Value = http
        .post(url(&format!("/webhooks/{id}/test")))
        .bearer_auth(&session)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(t["ok"], true);
    let (h, _, body) = next(&mut rx).await;
    check(&h, &body);
    assert_eq!(h["chorus-event"], "ping");

    // turned off: no more deliveries
    let r = http
        .put(url(&format!("/webhooks/{id}")))
        .bearer_auth(&session)
        .json(&json!({"enabled": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    phone.create("member.create", &acct, &new_id(3, [54; 10]), json!({"name": "Rin"})).await;
    phone.drain(Q).await;
    assert!(tokio::time::timeout(Duration::from_millis(1500), rx.recv()).await.is_err());
    assert_eq!(http.delete(url(&format!("/webhooks/{id}"))).bearer_auth(&session).send().await.unwrap().status(), 204);
}

#[tokio::test(flavor = "multi_thread")]
async fn rest_reads_cover_members_groups_fields_and_days() {
    let s = start().await;
    let sys = enrol(&s, auth::InviteKind::System, None, 61, "stars").await;
    let mut phone = Device::new(&sys, 61);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let acct = phone.scope("account:");
    let (kai, grp, fld) = (new_id(1, [62; 10]), new_id(2, [63; 10]), new_id(3, [64; 10]));
    phone.create("member.create", &acct, &kai, json!({"name": "Kai", "pronouns": "they/them"})).await;
    phone.create("group.create", &acct, &grp, json!({"name": "Littles", "kind": "group"})).await;
    phone.create("group.add_member", &acct, &grp, json!({"member_id": kai})).await;
    phone.create("field.define", &acct, &fld, json!({"name": "Role", "type": "text"})).await;
    phone
        .create(
            "field.set_value",
            &acct,
            &new_id(4, [65; 10]),
            json!({"member_id": kai, "field_id": fld, "value": "host"}),
        )
        .await;
    phone
        .create(
            "front.switch",
            &acct,
            &new_id(5, [66; 10]),
            json!({"entries": [{"subject_type": "member", "subject_id": kai, "level": "front", "is_primary": true}]}),
        )
        .await;
    phone.drain(Q).await;

    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{}/api/v1{p}", s.base);
    let session = sys["session"].as_str().unwrap().to_string();
    let get = |path: String, auth: String| {
        let http = http.clone();
        async move {
            let r = http.get(path).bearer_auth(auth).send().await.unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap_or(Value::Null))
        }
    };

    let (st, m) = get(url(&format!("/members/{kai}")), session.clone()).await;
    assert_eq!(st, 200);
    assert_eq!(m["pronouns"], "they/them");
    assert_eq!(m["groups"], json!([grp]));
    assert_eq!(m["fields"][0]["name"], "Role");
    assert_eq!(m["fields"][0]["value"], "host");
    assert_eq!(get(url("/members/nope"), session.clone()).await.0, 404);
    let (_, g) = get(url("/groups"), session.clone()).await;
    assert_eq!(g["items"][0]["name"], "Littles");
    assert_eq!(g["items"][0]["member_ids"], json!([kai]));
    let (_, f) = get(url("/fields"), session.clone()).await;
    assert_eq!(f["items"][0]["type"], "text");
    let (_, i) = get(url(&format!("/front/intervals?subject={kai}&level=front")), session.clone()).await;
    assert_eq!(i["items"].as_array().unwrap().len(), 1);
    let (_, i) = get(url("/front/intervals?level=cocon"), session.clone()).await;
    assert_eq!(i["items"].as_array().unwrap().len(), 0);
    let (_, d) = get(url("/front/daily?level=front"), session.clone()).await;
    assert_eq!(d["items"][0]["subject_id"], kai.as_str());
    assert_eq!(get(url("/front/daily?from=yesterday"), session.clone()).await.0, 400);
    let (st, r) = get(url("/front/reviews?open=1"), session.clone()).await;
    assert_eq!((st, r["items"].as_array().unwrap().len()), (200, 0));
    let (_, me) = get(url("/me"), session.clone()).await;
    assert_eq!((me["via"].as_str(), me["account"]["handle"].as_str()), (Some("device"), Some("stars")));
    assert_eq!(me["devices"].as_array().unwrap().len(), 1);

    // a members-only token: members yes, front no; /me shows its scopes and no devices
    let created: Value = http
        .post(url("/tokens"))
        .bearer_auth(&session)
        .json(&json!({"name": "sheet", "scopes": ["read:members"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = created["token"].as_str().unwrap().to_string();
    assert_eq!(get(url(&format!("/members/{kai}")), token.clone()).await.0, 200);
    assert_eq!(get(url("/front/daily"), token.clone()).await.0, 403);
    assert_eq!(get(url("/states"), token.clone()).await.0, 403);
    let (_, me) = get(url("/me"), token.clone()).await;
    assert_eq!(me["scopes"], json!(["read:members"]));
    assert!(me["devices"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn named_front_history_routes_select_private_own_and_effective_views() {
    let s = start().await;
    let sys = enrol(&s, auth::InviteKind::System, None, 101, "named_history").await;
    let outsider = enrol(&s, auth::InviteKind::System, None, 102, "other_history").await;
    let mut phone = Device::new(&sys, 101);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let acct = phone.scope("account:");
    let body = sys["account_id"].as_str().unwrap();
    let source = new_id(1, [103; 10]);
    let member = new_id(1, [104; 10]);
    phone.create("member.create", &acct, &member, json!({"name":"Kai"})).await;
    let source_switch = phone
        .create(
            "front.change",
            &acct,
            &source,
            json!({"action":"switch","entries":[{"subject_type":"member","subject_id":member,"layer_id":"quiet"}]}),
        )
        .await;
    phone.create("front.define", &acct, body, json!({"follow_source":source})).await;
    phone.drain(Q).await;

    let http = reqwest::Client::new();
    let get = |path: String, session: String| {
        let http = http.clone();
        let url = format!("http://{}/api/v1{path}", s.base);
        async move {
            let r = http.get(url).bearer_auth(session).send().await.unwrap();
            let status = r.status().as_u16();
            let body = r.text().await.unwrap();
            (status, serde_json::from_str::<Value>(&body).unwrap_or(json!({"body":body})))
        }
    };
    let session = sys["session"].as_str().unwrap().to_owned();
    let (status, own) = get(format!("/front/switches?front={source}&history=own&limit=1"), session.clone()).await;
    assert_eq!(status, 200, "{own}");
    assert_eq!(own["items"][0]["id"], source_switch);
    assert_eq!(own["items"][0]["editable"], true);
    let (status, effective) = get("/front/switches?history=effective&limit=1".into(), session.clone()).await;
    assert_eq!(status, 200, "{effective}");
    assert_eq!(effective["items"][0]["entries"][0]["subject_id"], member);
    assert_eq!(effective["items"][0]["editable"], false);
    let (status, intervals) =
        get(format!("/front/intervals?front={body}&history=effective&layer_id=quiet"), session.clone()).await;
    assert_eq!(status, 200, "{intervals}");
    assert_eq!(intervals["items"][0]["layer_id"], "quiet");
    assert!(intervals["items"][0].get("level").is_none());
    let (status, days) =
        get(format!("/front/daily?front={body}&history=effective&layer_id=quiet&tz=480"), session.clone()).await;
    assert_eq!(status, 200, "{days}");
    assert_eq!(days["front_id"], body);
    assert_eq!(days["tz"], 480);
    assert_eq!(get(format!("/front/reviews?front={source}&open=1"), session.clone()).await.0, 200);
    assert_eq!(get("/front/switches?history=unknown".into(), session.clone()).await.0, 400);
    assert_eq!(
        get(format!("/front/intervals?front={source}"), outsider["session"].as_str().unwrap().into()).await.0,
        400
    );
    let token: Value = http
        .post(format!("http://{}/api/v1/tokens", s.base))
        .bearer_auth(&session)
        .json(&json!({"name":"members only","scopes":["read:members"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(get(format!("/front/switches?front={source}"), token["token"].as_str().unwrap().into()).await.0, 403);
    phone.disconnect();
    s.state.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_token_logs_switches_by_name() {
    let s = start().await;
    let sys = enrol(&s, auth::InviteKind::System, None, 71, "stars").await;
    let mut phone = Device::new(&sys, 71);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let acct = phone.scope("account:");
    let kai = new_id(1, [72; 10]);
    phone.create("member.create", &acct, &kai, json!({"name": "Kai"})).await;
    phone.create("member.create", &acct, &new_id(2, [73; 10]), json!({"name": "Rin"})).await;
    phone.create("member.create", &acct, &new_id(3, [74; 10]), json!({"name": "rin"})).await;
    phone.drain(Q).await;

    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{}/api/v1{p}", s.base);
    let session = sys["session"].as_str().unwrap().to_string();
    let mint = |scopes: Value| {
        let (http, url, session) = (http.clone(), url("/tokens"), session.clone());
        async move {
            let v: Value = http
                .post(url)
                .bearer_auth(session)
                .json(&json!({"name": "nfc", "scopes": scopes}))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            v["token"].as_str().unwrap().to_string()
        }
    };
    let writer = mint(json!(["write:front"])).await;
    let reader = mint(json!(["read:front"])).await;
    let post = |token: String, body: Value| {
        let (http, url) = (http.clone(), url("/front/switch"));
        async move {
            let r = http.post(url).bearer_auth(token).json(&body).send().await.unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap_or(Value::Null))
        }
    };

    assert_eq!(post(reader.clone(), json!({"entries": [{"member": "Kai"}]})).await.0, 403);
    assert_eq!(post(writer.clone(), json!({"entries": [{"member": "Nobody"}]})).await.0, 400);
    assert_eq!(post(writer.clone(), json!({"entries": [{"member": "RIN"}]})).await.0, 400, "ambiguous");
    assert_eq!(post(writer.clone(), json!({"entries": [{"subject_type": "member", "subject_id": "x"}]})).await.0, 400);
    let future = chorus_server::now_ms() + 3_600_000;
    assert_eq!(post(writer.clone(), json!({"entries": [], "occurred_at": future})).await.0, 400);

    let (st, v) = post(writer.clone(), json!({"entries": [{"member": "kai"}], "note": "tapped the tag"})).await;
    assert_eq!(st, 201);
    assert!(v.get("front").is_none(), "a write-only token doesn't read the front back");
    // the phone gets it like any other switch, attributed to the token's pseudo-device
    phone.drain(Q).await;
    let op = phone.store.confirmed().find(|o| o.kind == "front.switch").unwrap().clone();
    assert!(op.device_id.as_deref().unwrap().starts_with("token:"));
    assert_eq!(op.payload["entries"][0]["subject_id"], kai.as_str());
    assert_eq!(op.payload["entries"][0]["is_primary"], true);
    let front: Value = http.get(url("/front")).bearer_auth(&reader).send().await.unwrap().json().await.unwrap();
    assert_eq!(front["front"][0]["name"], "Kai");

    // a device session may switch out through the same endpoint and reads the result
    let (st, v) = post(session.clone(), json!({"entries": []})).await;
    assert_eq!(st, 201);
    assert_eq!(v["front"].as_array().unwrap().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn friends_share_spaces_and_dms() {
    let s = start().await;
    let sys = enrol(&s, auth::InviteKind::System, None, 81, "stars").await;
    let friend = enrol(&s, auth::InviteKind::Person, None, 82, "alex").await;
    let stranger = enrol(&s, auth::InviteKind::Person, None, 83, "sam").await;
    let mut phone = Device::new(&sys, 81);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let mut laptop = Device::new(&friend, 82);
    laptop.connect(&s).await;
    laptop.drain(Q).await;
    let acct = phone.scope("account:");
    let kai = new_id(1, [84; 10]);
    phone.create("member.create", &acct, &kai, json!({"name": "Kai", "color": "#C0694E"})).await;

    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{}/api/v1{p}", s.base);
    let tok = |e: &Value| e["session"].as_str().unwrap().to_string();
    let id_of = |e: &Value| e["account_id"].as_str().unwrap().to_string();
    let avatar = b"shared-avatar";
    let avatar_hash = format!("{:x}", Sha256::digest(avatar));
    let avatar_url = url(&format!("/blobs/{avatar_hash}"));
    let upload = http
        .put(&avatar_url)
        .bearer_auth(tok(&sys))
        .header("content-range", format!("bytes 0-{}/{}", avatar.len() - 1, avatar.len()))
        .header("content-type", "image/png")
        .body(avatar.as_slice())
        .send()
        .await
        .unwrap();
    assert_eq!(upload.status(), 201);
    phone.create("member.set", &acct, &kai, json!({"avatar_blob": avatar_hash})).await;
    phone.drain(Q).await;
    let post = |path: String, auth: String, body: Value| {
        let http = http.clone();
        async move {
            let r = http.post(path).bearer_auth(auth).json(&body).send().await.unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap_or(Value::Null))
        }
    };

    // alex follows stars and stars accepts: now they're connected
    let (_, f) = post(url("/follows"), tok(&friend), json!({"target": "stars"})).await;
    phone.drain(Q).await;
    phone.create("follow.accept", &acct, f["id"].as_str().unwrap(), json!({})).await;
    phone.drain(Q).await;

    // strangers can't be pulled into a DM
    let (st, _) = post(url("/spaces"), tok(&sys), json!({"kind": "dm", "accounts": [id_of(&stranger)]})).await;
    assert_eq!(st, 403);
    let (st, dm) = post(url("/spaces"), tok(&sys), json!({"kind": "dm", "accounts": [id_of(&friend)]})).await;
    assert_eq!(st, 201);
    let dm = dm["id"].as_str().unwrap().to_string();
    let (st, again) = post(url("/spaces"), tok(&sys), json!({"kind": "dm", "accounts": [id_of(&friend)]})).await;
    assert_eq!((st, again["id"].as_str()), (200, Some(dm.as_str())), "one DM per pair");

    // both sides get the space live; a message from Kai reaches alex
    phone.drain(Q).await;
    laptop.drain(Q).await;
    let scope = format!("space:{dm}");
    assert!(laptop.store.scopes.contains(&scope));
    let p = model::project(phone.store.confirmed());
    let chan = p.rows["channel"].iter().find(|(_, r)| r.fields["space_id"] == dm.as_str()).unwrap().0.clone();
    assert_eq!(
        http.get(&avatar_url).bearer_auth(tok(&friend)).send().await.unwrap().status(),
        404,
        "DM membership alone does not expose unrelated member avatars"
    );
    phone
        .create(
            "message.send",
            &scope,
            &new_id(2, [85; 10]),
            json!({"channel_id": chan, "authors": [kai], "text": "hi alex", "entities": []}),
        )
        .await;
    phone.drain(Q).await;
    laptop.drain(Q).await;
    let p = model::project(laptop.store.confirmed());
    assert!(p.rows["message"].values().any(|m| m.fields["text"] == "hi alex"));

    // alex sees Kai's author card, and nothing about stars' other members
    let cards: Value = http
        .get(url(&format!("/spaces/{dm}/authors")))
        .bearer_auth(tok(&friend))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cards["members"].as_array().unwrap().len(), 1);
    assert_eq!(cards["members"][0]["name"], "Kai");
    assert_eq!(cards["members"][0]["avatar_blob"], avatar_hash);
    assert_eq!(http.get(&avatar_url).bearer_auth(tok(&friend)).send().await.unwrap().status(), 200);
    assert_eq!(http.get(&avatar_url).bearer_auth(tok(&stranger)).send().await.unwrap().status(), 404);
    assert_eq!(cards["accounts"].as_array().unwrap().len(), 2);
    let r = http.get(url(&format!("/spaces/{dm}/authors"))).bearer_auth(tok(&stranger)).send().await.unwrap();
    assert_eq!(r.status(), 404);
    let list: Value = http.get(url("/spaces")).bearer_auth(tok(&friend)).send().await.unwrap().json().await.unwrap();
    assert!(list["items"].as_array().unwrap().iter().any(|i| i["id"] == dm.as_str() && i["kind"] == "dm"));

    // An aside and its pre-send attachment metadata stay on Stars' devices. A public send
    // backfills its attachment op to Alex; a fresh catch-up has the same filtered digest.
    let private_attachment = new_id(3, [91; 10]);
    phone
        .create(
            "attachment.create",
            &scope,
            &private_attachment,
            json!({"blob_hash": avatar_hash, "filename": "aside.png", "mime": "image/png", "size": avatar.len()}),
        )
        .await;
    phone.drain(Q).await;
    laptop.drain(Q).await;
    assert!(!laptop.store.confirmed().any(|o| o.entity_id.as_deref() == Some(private_attachment.as_str())));
    let aside = new_id(3, [92; 10]);
    phone
        .create(
            "message.send",
            &scope,
            &aside,
            json!({"channel_id": chan, "authors": [kai], "text": "system-only aside", "entities": [],
               "visibility": {"mode": "system_only"}, "attachments": [private_attachment]}),
        )
        .await;
    phone.drain(Q).await;
    laptop.drain(Q).await;
    assert!(phone.store.confirmed().any(|o| o.entity_id.as_deref() == Some(aside.as_str())));
    assert!(!laptop.store.confirmed().any(|o| o.entity_id.as_deref() == Some(aside.as_str())));
    assert!(!laptop.store.confirmed().any(|o| o.entity_id.as_deref() == Some(private_attachment.as_str())));
    // a thread under the aside is as private as the aside: neither it nor what's said in it leaks
    let aside_thread = new_id(3, [96; 10]);
    phone
        .create(
            "channel.create",
            &scope,
            &aside_thread,
            json!({"space_id": dm, "kind": "thread", "name": "about the aside", "parent_message_id": aside}),
        )
        .await;
    let in_thread = new_id(3, [97; 10]);
    phone
        .create(
            "message.send",
            &scope,
            &in_thread,
            json!({"channel_id": aside_thread, "authors": [kai], "text": "said in the aside's thread", "entities": []}),
        )
        .await;
    phone.drain(Q).await;
    laptop.drain(Q).await;
    for hidden in [&aside_thread, &in_thread] {
        assert!(phone.store.confirmed().any(|o| o.entity_id.as_deref() == Some(hidden.as_str())));
        assert!(!laptop.store.confirmed().any(|o| o.entity_id.as_deref() == Some(hidden.as_str())), "{hidden}");
    }
    laptop
        .create("message.edit", &scope, &aside, json!({"message_id": aside, "text": "guessed edit", "entities": []}))
        .await;
    laptop.drain(Q).await;
    let stored: String =
        s.state.db.lock().unwrap().query_row("SELECT text FROM message WHERE id=?1", [&aside], |r| r.get(0)).unwrap();
    assert_eq!(stored, "system-only aside", "a guessed id cannot change another account's aside");
    phone
        .create("message.edit", &scope, &aside, json!({"message_id": aside, "text": "aside revised", "entities": []}))
        .await;
    phone.drain(Q).await;
    laptop.drain(Q).await;
    assert!(!laptop.store.confirmed().any(|o| o.entity_id.as_deref() == Some(aside.as_str())));

    let public_attachment = new_id(3, [93; 10]);
    phone
        .create(
            "attachment.create",
            &scope,
            &public_attachment,
            json!({"blob_hash": avatar_hash, "filename": "hello.png", "mime": "image/png", "size": avatar.len()}),
        )
        .await;
    phone.drain(Q).await;
    laptop.drain(Q).await;
    assert!(!laptop.store.confirmed().any(|o| o.entity_id.as_deref() == Some(public_attachment.as_str())));
    let public = new_id(3, [94; 10]);
    phone
        .create(
            "message.send",
            &scope,
            &public,
            json!({"channel_id": chan, "authors": [kai], "text": "public with image", "entities": [],
               "visibility": {"mode": "all"}, "attachments": [public_attachment]}),
        )
        .await;
    phone.drain(Q).await;
    laptop.drain(Q).await;
    assert!(laptop.store.confirmed().any(|o| o.entity_id.as_deref() == Some(public.as_str())));
    assert!(laptop.store.confirmed().any(|o| o.entity_id.as_deref() == Some(public_attachment.as_str())));
    // a thread under a public message is public
    let public_thread = new_id(3, [98; 10]);
    phone
        .create(
            "channel.create",
            &scope,
            &public_thread,
            json!({"space_id": dm, "kind": "thread", "name": "about the image", "parent_message_id": public}),
        )
        .await;
    phone.drain(Q).await;
    laptop.drain(Q).await;
    assert!(laptop.store.confirmed().any(|o| o.entity_id.as_deref() == Some(public_thread.as_str())));

    // REST reads (API.md §3): the friend sees the channels and public messages, not the aside
    // or its thread
    let get = |path: String, auth: String| {
        let http = http.clone();
        async move {
            let r = http.get(path).bearer_auth(auth).send().await.unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    let (st, chans) = get(url(&format!("/spaces/{dm}/channels")), tok(&friend)).await;
    assert_eq!(st, 200);
    let ids: Vec<&str> = chans["items"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&chan.as_str()) && ids.contains(&public_thread.as_str()), "{ids:?}");
    assert!(!ids.contains(&aside_thread.as_str()), "a thread under an aside isn't listed");
    let (st, msgs) = get(url(&format!("/channels/{chan}/messages")), tok(&friend)).await;
    assert_eq!(st, 200);
    let texts: Vec<&str> = msgs["items"].as_array().unwrap().iter().map(|m| m["text"].as_str().unwrap()).collect();
    assert!(texts.contains(&"hi alex") && texts.contains(&"public with image"), "{texts:?}");
    assert!(!texts.iter().any(|t| t.contains("aside")), "{texts:?}");
    assert_eq!(get(url(&format!("/channels/{aside_thread}/messages")), tok(&friend)).await.0, 404);
    assert_eq!(get(url(&format!("/channels/{chan}/messages")), tok(&stranger)).await.0, 404);
    // `around` a message, and one page back
    let (_, around) = get(url(&format!("/channels/{chan}/messages?around={public}&limit=2")), tok(&friend)).await;
    assert!(around["items"].as_array().unwrap().iter().any(|m| m["id"] == public.as_str()));

    // a bot token writes as Kai (markup parsed); it reads only its own account's messages
    let (_, t) =
        post(url("/tokens"), tok(&sys), json!({"name": "bot", "scopes": ["read:messages", "write:messages"]})).await;
    let bot = t["token"].as_str().unwrap().to_string();
    let (st, sent) = post(
        url(&format!("/channels/{chan}/messages")),
        bot.clone(),
        json!({"text": "from a **bot**", "authors": ["Kai"]}),
    )
    .await;
    assert_eq!(st, 201, "{sent}");
    assert_eq!(sent["message"]["text"], "from a bot");
    assert_eq!(sent["message"]["entities"][0]["type"], "bold");
    laptop.drain(Q).await;
    assert!(laptop.store.confirmed().any(|o| o.entity_id.as_deref() == sent["message_id"].as_str()), "fanned out live");
    // a reply reads back with its link (reply_to_id was never projected before migration 0006)
    let first = sent["message_id"].as_str().unwrap().to_string();
    let (st, reply) = post(
        url(&format!("/channels/{chan}/messages")),
        bot.clone(),
        json!({"text": "and a reply", "authors": ["Kai"], "reply_to": first}),
    )
    .await;
    assert_eq!(st, 201, "{reply}");
    let (_, mine) = get(url(&format!("/channels/{chan}/messages")), bot.clone()).await;
    assert!(mine["items"].as_array().unwrap().iter().all(|m| m["account_id"] == id_of(&sys).as_str()));
    let got = mine["items"].as_array().unwrap().iter().find(|m| m["id"] == reply["message_id"]).unwrap();
    assert_eq!(got["reply_to"], first.as_str(), "{got}");
    let (st, _) = post(url(&format!("/channels/{chan}/messages")), tok(&stranger), json!({"text": "hi"})).await;
    assert_eq!(st, 404, "not in the space");

    laptop.disconnect();
    let later_aside = new_id(3, [95; 10]);
    phone
        .create(
            "message.send",
            &scope,
            &later_aside,
            json!({"channel_id": chan, "authors": [kai], "text": "offline aside", "entities": [],
               "visibility": {"mode": "system_only"}}),
        )
        .await;
    phone.drain(Q).await;
    laptop.connect(&s).await;
    laptop.drain(Q).await;
    assert!(!laptop.store.confirmed().any(|o| o.entity_id.as_deref() == Some(later_aside.as_str())));
    assert_eq!(laptop.engine.repairs, 0, "visible digest must match the received ops");
    let sys_id = id_of(&sys);
    let second = enrol(&s, auth::InviteKind::Device, Some(&sys_id), 89, "").await;
    let mut other_device = Device::new(&second, 89);
    other_device.connect(&s).await;
    other_device.drain(Q).await;
    assert!(other_device.store.confirmed().any(|o| o.entity_id.as_deref() == Some(aside.as_str())));
    assert!(other_device.store.confirmed().any(|o| o.entity_id.as_deref() == Some(later_aside.as_str())));

    // a shared space: only its owner adds people, and the owner can't leave it
    let (st, club) =
        post(url("/spaces"), tok(&sys), json!({"kind": "shared", "name": "Book club", "accounts": []})).await;
    assert_eq!(st, 201);
    let club = club["id"].as_str().unwrap().to_string();
    let (st, _) =
        post(url(&format!("/spaces/{club}/members")), tok(&friend), json!({"accounts": [id_of(&friend)]})).await;
    assert_eq!(st, 404, "alex isn't in it, so for alex it doesn't exist");
    let r = http
        .post(url(&format!("/spaces/{club}/members")))
        .bearer_auth(tok(&sys))
        .json(&json!({"accounts": [id_of(&friend)]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    laptop.drain(Q).await;
    assert!(laptop.store.scopes.contains(&format!("space:{club}")));
    let r = http.delete(url(&format!("/spaces/{club}/members/me"))).bearer_auth(tok(&sys)).send().await.unwrap();
    assert_eq!(r.status(), 400);

    // alex leaves the DM: the scope goes away and the cards with it
    let r = http.delete(url(&format!("/spaces/{dm}/members/me"))).bearer_auth(tok(&friend)).send().await.unwrap();
    assert_eq!(r.status(), 204);
    laptop.drain(Q).await;
    assert!(!laptop.store.scopes.contains(&scope));
    let r = http.get(url(&format!("/spaces/{dm}/authors"))).bearer_auth(tok(&friend)).send().await.unwrap();
    assert_eq!(r.status(), 404);
    assert_eq!(
        http.get(&avatar_url).bearer_auth(tok(&friend)).send().await.unwrap().status(),
        404,
        "leaving the space revokes access to its authors' avatars"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_space_reaches_both_devices_of_an_account() {
    let s = start().await;
    let first = enrol(&s, auth::InviteKind::System, None, 101, "stars").await;
    let account = first["account_id"].as_str().unwrap();
    let second = enrol(&s, auth::InviteKind::Device, Some(account), 102, "").await;
    let friend = enrol(&s, auth::InviteKind::Person, None, 103, "alex").await;
    let mut phone = Device::new(&first, 101);
    let mut desk = Device::new(&second, 102);
    let mut other = Device::new(&friend, 103);
    for device in [&mut phone, &mut desk, &mut other] {
        device.connect(&s).await;
        device.drain(Q).await;
    }

    let http = reqwest::Client::new();
    let base = format!("http://{}/api/v1", s.base);
    let follow: Value = http
        .post(format!("{base}/follows"))
        .bearer_auth(friend["session"].as_str().unwrap())
        .json(&json!({"target":"stars"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    phone.drain(Q).await;
    let account_scope = phone.scope("account:");
    phone.create("follow.accept", &account_scope, follow["id"].as_str().unwrap(), json!({})).await;
    phone.drain(Q).await;
    desk.drain(Q).await;

    let response = http
        .post(format!("{base}/spaces"))
        .bearer_auth(first["session"].as_str().unwrap())
        .json(&json!({"kind":"dm", "accounts":[friend["account_id"]]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 201);
    let space: Value = response.json().await.unwrap();
    let scope = format!("space:{}", space["id"].as_str().unwrap());
    for device in [&mut phone, &mut desk, &mut other] {
        device.drain(Q).await;
        assert!(device.store.scopes.contains(&scope));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_device_can_be_signed_out() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 91, "stars").await;
    let acct = a["account_id"].as_str().unwrap().to_string();
    let lost_e = enrol(&s, auth::InviteKind::Device, Some(&acct), 92, "").await;
    let other = enrol(&s, auth::InviteKind::Person, None, 93, "sam").await;
    let mut lost = Device::new(&lost_e, 92);
    lost.connect(&s).await;
    lost.drain(Q).await;

    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{}/api/v1{p}", s.base);
    let tok = |e: &Value| e["session"].as_str().unwrap().to_string();
    let dev = |e: &Value| e["device_id"].as_str().unwrap().to_string();
    let revoke = |who: &Value, id: String| {
        let (http, url, t) = (http.clone(), url(&format!("/devices/{id}/revoke")), tok(who));
        async move { http.post(url).bearer_auth(t).send().await.unwrap().status().as_u16() }
    };

    let me: Value = http.get(url("/me")).bearer_auth(tok(&a)).send().await.unwrap().json().await.unwrap();
    assert_eq!(me["devices"].as_array().unwrap().len(), 2);
    assert_eq!(revoke(&a, dev(&a)).await, 400, "not the device you're on");
    assert_eq!(revoke(&other, dev(&lost_e)).await, 404, "not someone else's device");
    assert_eq!(revoke(&a, dev(&lost_e)).await, 204);

    // its session no longer works, and its open socket is closed on the next frame
    assert_eq!(http.get(url("/me")).bearer_auth(tok(&lost_e)).send().await.unwrap().status(), 401);
    let ws = lost.ws.as_mut().unwrap();
    let ping = Frame::Ping { clock: ClockReading { wall: chorus_server::now_ms(), mono: None, boot_id: None } };
    ws.send(Message::Text(serde_json::to_string(&ping).unwrap().into())).await.unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(2), ws.next()).await.unwrap().unwrap().unwrap();
    let f: Frame = serde_json::from_str(reply.to_text().unwrap()).unwrap();
    assert!(matches!(f, Frame::Error { ref code, .. } if code == "unauthenticated"), "{f:?}");
    let me: Value = http.get(url("/me")).bearer_auth(tok(&a)).send().await.unwrap().json().await.unwrap();
    assert_eq!(me["devices"].as_array().unwrap().len(), 1);
}

/// Ask for a challenge for `device` and answer it signed with `seed`'s key → (status, body).
async fn renew(s: &Server, device: &str, seed: u8) -> (u16, Value) {
    use p256::ecdsa::signature::Signer as _;
    let http = reqwest::Client::new();
    let r = http
        .post(format!("http://{}/api/v1/auth/challenge", s.base))
        .json(&json!({"device_id": device}))
        .send()
        .await
        .unwrap();
    if r.status() != 200 {
        return (r.status().as_u16(), r.json::<Value>().await.unwrap());
    }
    let c: Value = r.json().await.unwrap();
    let nonce = c["nonce"].as_str().unwrap();
    let sk = p256::ecdsa::SigningKey::from_slice(&[seed; 32]).unwrap();
    let sig: p256::ecdsa::Signature =
        sk.sign(auth::challenge_message(nonce, device, c["instance_id"].as_str().unwrap()).as_bytes());
    let sig = base64::engine::general_purpose::STANDARD.encode(sig.to_bytes());
    let r = http
        .post(format!("http://{}/api/v1/auth/session", s.base))
        .json(&json!({"device_id": device, "nonce": nonce, "signature": sig}))
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.json::<Value>().await.unwrap())
}

/// D-153: a signature that doesn't verify against the device's key (the key was lost) is
/// `bad_key`, so a client can tell it from a stale nonce (`unauthenticated`) or a slow network.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_that_no_longer_matches_is_bad_key() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 101, "lanterns").await;
    let device = a["device_id"].as_str().unwrap();
    assert_eq!(renew(&s, device, 101).await.0, 200);
    let (code, body) = renew(&s, device, 9).await;
    assert_eq!((code, body["error"]["code"].as_str()), (401, Some("bad_key")), "{body}");
    assert_eq!(body["error"]["retry"], false);
    // a nonce that was never given (or has expired) stays unauthenticated
    let r = reqwest::Client::new()
        .post(format!("http://{}/api/v1/auth/session", s.base))
        .json(&json!({"device_id": device, "nonce": "nope", "signature": "AAAA"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    assert_eq!(r.json::<Value>().await.unwrap()["error"]["code"], "unauthenticated");
    // an unknown device gets no challenge
    let (code, body) = renew(&s, "0192f8c2-0000-7000-8000-00000000dead", 101).await;
    assert_eq!((code, body["error"]["code"].as_str()), (403, Some("forbidden")));
}

/// D-152: a signed-out device that still holds its key learns when it was signed out and when
/// to erase its copy: two days later, or at once if the person signing it out chose that. It
/// gets no session, and only the key's holder learns it.
#[tokio::test(flavor = "multi_thread")]
async fn a_signed_out_device_learns_when_to_erase() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 101, "lanterns").await;
    let acct = a["account_id"].as_str().unwrap().to_string();
    let kept = enrol(&s, auth::InviteKind::Device, Some(&acct), 102, "").await;
    let wiped = enrol(&s, auth::InviteKind::Device, Some(&acct), 103, "").await;
    let dev = |e: &Value| e["device_id"].as_str().unwrap().to_string();
    let revoke = |id: String, body: Option<Value>| {
        let url = format!("http://{}/api/v1/devices/{id}/revoke", s.base);
        let t = a["session"].as_str().unwrap().to_string();
        async move {
            let mut r = reqwest::Client::new().post(url).bearer_auth(t);
            if let Some(b) = body {
                r = r.json(&b);
            }
            r.send().await.unwrap().status().as_u16()
        }
    };
    let revoked_at = |id: String| -> i64 {
        let c = s.state.db.lock().unwrap();
        c.query_row("SELECT revoked_at FROM device WHERE id = ?1", [id], |r| r.get(0)).unwrap()
    };

    assert_eq!(revoke(dev(&kept), None).await, 204);
    assert_eq!(revoke(dev(&wiped), Some(json!({"wipe": true}))).await, 204);
    let (code, body) = renew(&s, &dev(&kept), 102).await;
    assert_eq!(code, 403, "{body}");
    assert_eq!(body["error"], json!({"code": "signed_out", "message": "this device was signed out", "retry": false}));
    let at = revoked_at(dev(&kept));
    assert_eq!(body["signed_out"], json!({"at": at, "wipe_at": at + 2 * 24 * 3_600_000}));
    assert!(body.get("session").is_none(), "no session");
    let (code, body) = renew(&s, &dev(&wiped), 103).await;
    let at = revoked_at(dev(&wiped));
    assert_eq!((code, &body["signed_out"]), (403, &json!({"at": at, "wipe_at": at})));
    // anyone without the key hears bad_key, and nothing about when
    let (code, body) = renew(&s, &dev(&kept), 9).await;
    assert_eq!((code, body["error"]["code"].as_str()), (401, Some("bad_key")));
    assert!(body.get("signed_out").is_none());
    // an explicit `false` is the default
    let third = enrol(&s, auth::InviteKind::Device, Some(&acct), 104, "").await;
    assert_eq!(revoke(dev(&third), Some(json!({"wipe": false}))).await, 204);
    let at = revoked_at(dev(&third));
    assert_eq!(renew(&s, &dev(&third), 104).await.1["signed_out"]["wipe_at"], at + 2 * 24 * 3_600_000);
}

/// D-153: the peek of a device link names the account it is for, so a signed-out device can
/// tell whether it is its own; nothing more for a new-account invite.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_invite_peek_names_its_account() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 101, "lanterns").await;
    let acct = a["account_id"].as_str().unwrap().to_string();
    let (device_code, system_code) = {
        let c = s.state.db.lock().unwrap();
        let now = chorus_server::now_ms();
        (
            auth::create_invite(&c, auth::InviteKind::Device, Some(&acct), "t", auth::INVITE_TTL_MS, 1, now).unwrap(),
            auth::create_invite(&c, auth::InviteKind::System, None, "t", auth::INVITE_TTL_MS, 1, now).unwrap(),
        )
    };
    let peek = |code: String| {
        let url = format!("http://{}/api/v1/auth/invite", s.base);
        async move {
            reqwest::Client::new()
                .post(url)
                .json(&json!({"code": code}))
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    assert_eq!(peek(device_code).await, json!({"kind": "device", "account_id": acct}));
    assert_eq!(peek(system_code).await, json!({"kind": "system"}));
}

/// A socket that never says Hello is closed, not held open (a public server gets strangers).
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_socket_is_closed() {
    let s = start().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/v1/sync", s.base)).await.unwrap();
    let t = std::time::Instant::now();
    let end = tokio::time::timeout(Duration::from_secs(25), async {
        while let Some(Ok(m)) = ws.next().await {
            if matches!(m, Message::Close(_)) {
                break;
            }
        }
    })
    .await;
    assert!(end.is_ok(), "still open after 25 s");
    assert!(t.elapsed() >= Duration::from_secs(14), "closed too early: {:?}", t.elapsed());
}

/// API.md §1: each credential gets a burst, then 429 `rate_limited` with Retry-After.
#[tokio::test]
async fn requests_over_the_rate_limit_get_429() {
    let mut cfg = Config::default();
    cfg.security.rate_burst = Some(3);
    cfg.security.rate_per_second = Some(0.01);
    let s = start_with(cfg).await;
    let http = reqwest::Client::new();
    let me = |token: &str| http.get(format!("http://{}/api/v1/me", s.base)).bearer_auth(token.to_string()).send();
    for _ in 0..3 {
        assert_ne!(me("one").await.unwrap().status(), 429);
    }
    let r = me("one").await.unwrap();
    assert_eq!(r.status(), 429);
    assert!(r.headers()["retry-after"].to_str().unwrap().parse::<u64>().unwrap() >= 1);
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["error"]["code"], "rate_limited");
    // another credential has its own bucket
    assert_ne!(me("two").await.unwrap().status(), 429);
}

/// Sign-in is limited per client address (the served app knows the peer address).
#[tokio::test]
async fn sign_in_is_limited_per_address() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    let state = app::Shared::new(conn, Config::default()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app::router(state).into_make_service_with_connect_info::<std::net::SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let http = reqwest::Client::new();
    let mut codes = Vec::new();
    for _ in 0..25 {
        let r = http.post(format!("http://{addr}/api/v1/auth/challenge")).json(&json!({})).send().await.unwrap();
        codes.push(r.status().as_u16());
    }
    assert!(codes[..20].iter().all(|c| *c != 429), "{codes:?}");
    assert_eq!(codes[24], 429, "{codes:?}");
}

impl Device {
    /// Process frames until `done` holds (true) or `max` passes (false).
    async fn until(&mut self, max: Duration, done: impl Fn(&MemStore) -> bool) -> bool {
        self.until_with_reconnect(max, done, None).await
    }

    /// SYNC §6.3a: an online peer can overflow during a burst. Only an explicit
    /// slow_consumer permits a retry. Use the clients' nominal exponential backoff
    /// (zero jitter), without reading the server's cooldown or extending the deadline.
    async fn until_with_reconnect(
        &mut self,
        max: Duration,
        done: impl Fn(&MemStore) -> bool,
        reconnect: Option<&Server>,
    ) -> bool {
        let end = tokio::time::Instant::now() + max;
        let mut delay = Duration::from_secs(1);
        while !done(&self.store) {
            let ws = self.ws.as_mut().unwrap();
            let msg = match tokio::time::timeout_at(end, ws.next()).await {
                Ok(Some(Ok(Message::Text(t)))) => t,
                Ok(Some(Ok(_))) => continue,
                Ok(Some(Err(err))) => {
                    eprintln!("socket read failed: {err}");
                    return false;
                }
                Ok(None) => {
                    eprintln!("socket ended before catch-up");
                    return false;
                }
                Err(_) => {
                    eprintln!("catch-up timeout");
                    return false;
                }
            };
            let f: Frame = serde_json::from_str(&msg).unwrap();
            if matches!(&f, Frame::Welcome { .. }) {
                delay = Duration::from_secs(1);
            }
            if let Frame::Error { code, .. } = &f {
                eprintln!("sync error: {code}");
                if code == "slow_consumer"
                    && let Some(server) = reconnect
                {
                    self.disconnect();
                    eprintln!("retrying after {delay:?}");
                    if tokio::time::timeout_at(end, async {
                        tokio::time::sleep(delay).await;
                        self.connect(server).await;
                    })
                    .await
                    .is_err()
                    {
                        return false;
                    }
                    delay = (delay * 2).min(Duration::from_secs(300));
                    continue;
                }
            }
            let out = self.engine.on_frame(&mut self.store, f);
            self.send(out).await;
        }
        true
    }
}

/// SPEC §9: a switch reaches the account's other online device within 1 s (p95), and a device
/// back from a week offline with 5 000 queued ops is fully synced within 10 s. Release build:
/// `cargo test --release -p chorus-server --test sync_e2e sync_budgets -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn sync_budgets() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 1, "stars").await;
    let acct = a["account_id"].as_str().unwrap().to_string();
    let desk_e = enrol(&s, auth::InviteKind::Device, Some(&acct), 2, "").await;
    let mut phone = Device::new(&a, 1);
    let mut desk = Device::new(&desk_e, 2);
    phone.connect(&s).await;
    phone.drain(Q).await;
    desk.connect(&s).await;
    desk.drain(Q).await;
    let acct_scope = format!("account:{acct}");
    let space = phone.scope("space:");
    let general =
        phone.store.confirmed().find(|o| o.kind == "channel.create").and_then(|o| o.entity_id.clone()).unwrap();
    let mut members = Vec::new();
    for i in 0..20u8 {
        let m = new_id(1, [i + 1; 10]);
        phone.create("member.create", &acct_scope, &m, json!({"name": format!("M{i}")})).await;
        members.push(m);
    }
    phone.drain(Q).await;
    desk.drain(Q).await;

    // switch → the other device
    let mut lat = Vec::new();
    for i in 0..40usize {
        let t = std::time::Instant::now();
        let sw = new_id(chorus_server::now_ms() as u64, rand::random());
        let entries = json!([{"subject_type": "member", "subject_id": members[i % 20], "is_primary": true}]);
        let op = phone.create("front.switch", &acct_scope, &sw, json!({"entries": entries})).await;
        let seen = desk.until(Duration::from_secs(5), |st| st.confirmed().any(|o| o.id == op)).await;
        assert!(seen, "switch {i} never arrived");
        lat.push(t.elapsed());
        phone.drain(Duration::from_millis(20)).await;
    }
    lat.sort();
    let p95 = lat[lat.len() * 95 / 100 - 1];
    println!("switch → other device: median {:?}, p95 {:?}", lat[lat.len() / 2], p95);

    // a week offline: 5 000 queued on the desk while the phone writes 1 000
    desk.disconnect();
    let msg = |i: usize| json!({"channel_id": general, "authors": [members[i % 20]], "text": format!("offline note {i}"), "entities": []});
    for i in 0..5000usize {
        let id = new_id(chorus_server::now_ms() as u64, rand::random());
        if i % 25 == 0 {
            let entries = json!([{"subject_type": "member", "subject_id": members[i % 20], "is_primary": true}]);
            desk.create("front.switch", &acct_scope, &id, json!({"entries": entries})).await;
        } else {
            desk.create("message.send", &space, &id, msg(i)).await;
        }
    }
    let expected = phone.store.confirmed().count() + 1000;
    for i in 0..1000usize {
        let id = new_id(chorus_server::now_ms() as u64, rand::random());
        phone.create("message.send", &space, &id, msg(i)).await;
    }
    // A quiet socket is not an acknowledgement. Establish the complete remote
    // backlog before starting the desk's timed reconnect.
    assert!(
        phone
            .until(Duration::from_secs(10), |st| {
                st.confirmed().count() == expected && st.pending(&Default::default(), 1, false).is_empty()
            })
            .await,
        "phone did not confirm its 1,000 setup writes"
    );
    let total = phone.store.confirmed().count() + 5000;
    let t = std::time::Instant::now();
    desk.connect(&s).await;
    // The phone stays online during the desk's upload. Keep both sockets serviced
    // from the same start time so this measures catch-up with two active readers.
    let done = |st: &MemStore| st.pending(&Default::default(), 1, false).is_empty() && st.confirmed().count() >= total;
    let ((synced, took), caught) = tokio::join!(
        async {
            let synced = desk.until(Duration::from_secs(60), done).await;
            (synced, t.elapsed())
        },
        phone.until_with_reconnect(Duration::from_secs(60), done, Some(&s)),
    );
    let both = t.elapsed();
    let metrics = chorus_server::metrics::get();
    println!(
        "phone {}/{total}, queue closures {}, peak ops {}",
        phone.store.confirmed().count(),
        metrics.queue_closed.load(std::sync::atomic::Ordering::Relaxed),
        metrics.queue_ops_high.load(std::sync::atomic::Ordering::Relaxed)
    );
    assert!(synced, "desk never caught up");
    assert!(caught, "phone never caught up");
    let ids = |d: &Device| d.store.confirmed().map(|o| o.id.clone()).collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ids(&phone), ids(&desk));
    println!("reconnect with 5 000 queued (+1 000 to fetch): desk synced in {took:?}, phone has them in {both:?}");
    assert!(p95 <= Duration::from_secs(1), "SPEC §9: switch visible on other devices ≤ 1 s p95");
    assert!(both <= Duration::from_secs(10), "SPEC §9: reconnect with 5 000 queued ops ≤ 10 s");
}

/// The web app is served with a strict Content-Security-Policy; API responses aren't pages.
#[tokio::test]
async fn the_web_app_carries_a_content_security_policy() {
    let dir = common::TestDir::new("chorus-web");
    std::fs::write(dir.join("index.html"), "<!doctype html><title>Chorus</title>").unwrap();
    let mut cfg = Config::default();
    cfg.server.web_dir = Some(dir.path().to_path_buf());
    let s = start_with(cfg).await;
    let http = reqwest::Client::new();
    for path in ["/", "/some/app/route"] {
        let r = http.get(format!("http://{}{path}", s.base)).send().await.unwrap();
        assert_eq!(r.status(), 200);
        let csp = r.headers()["content-security-policy"].to_str().unwrap().to_string();
        assert!(csp.contains("default-src 'self'") && csp.contains("'wasm-unsafe-eval'"), "{csp}");
    }
    let api = http.get(format!("http://{}/api/v1/server", s.base)).send().await.unwrap();
    assert!(api.headers().get("content-security-policy").is_none());
    drop(http);
    drop(s);
}

/// [`start_with`], but the server knows each client's address (as behind `serve`).
async fn start_with_addresses(cfg: Config) -> Server {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    db::set_meta(&conn, "instance_id", "test").unwrap();
    db::set_meta(&conn, "epoch", "1").unwrap();
    let state = app::Shared::new(conn, cfg).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app::router(state.clone()).into_make_service_with_connect_info::<std::net::SocketAddr>();
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Server { base: format!("127.0.0.1:{}", addr.port()), state, task: Some(task), dir: None }
}

/// A raw sync socket signed in with `token`, read up to its Welcome.
async fn signed_socket(s: &Server, token: &str, device: &str) -> Ws {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/v1/sync", s.base)).await.unwrap();
    let clock = ClockReading { wall: chorus_server::now_ms(), mono: None, boot_id: None };
    let hello = ClientEngine::new(device).on_connect(&mut MemStore::default(), clock, token);
    ws.send(Message::Text(serde_json::to_string(&hello).unwrap().into())).await.unwrap();
    loop {
        match next_frame(&mut ws).await {
            Some(Frame::Welcome { .. }) => return ws,
            Some(Frame::Error { message, .. }) => panic!("hello refused: {message}"),
            Some(_) => {}
            None => panic!("closed before welcome"),
        }
    }
}

/// The next frame, or `None` once the socket is closed (or quiet for 5 s).
async fn next_frame(ws: &mut Ws) -> Option<Frame> {
    loop {
        match tokio::time::timeout(Duration::from_secs(5), ws.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => return Some(serde_json::from_str(&t).unwrap()),
            Ok(Some(Ok(Message::Close(_)) | Err(_))) | Ok(None) | Err(_) => return None,
            Ok(Some(Ok(_))) => {}
        }
    }
}

/// A raw sync socket signed in with `token`, and the Welcome it answered.
async fn signed_socket_welcome(s: &Server, token: &str, device: &str) -> (Ws, Frame) {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/v1/sync", s.base)).await.unwrap();
    let clock = ClockReading { wall: chorus_server::now_ms(), mono: None, boot_id: None };
    let hello = ClientEngine::new(device).on_connect(&mut MemStore::default(), clock, token);
    ws.send(Message::Text(serde_json::to_string(&hello).unwrap().into())).await.unwrap();
    loop {
        match next_frame(&mut ws).await {
            Some(frame @ Frame::Welcome { .. }) => return (ws, frame),
            Some(Frame::Error { message, .. }) => panic!("hello refused: {message}"),
            Some(_) => {}
            None => panic!("closed before welcome"),
        }
    }
}

/// D-167: a suspended account's socket is told it may not write (`welcome.read_only`), after it has
/// authenticated; a normal account's welcome carries nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_welcome_says_when_the_account_may_not_write() {
    let s = start_with(Config::default()).await;
    let a = enrol(&s, auth::InviteKind::System, None, 1, "stars").await;
    let token = a["session"].as_str().unwrap().to_string();
    let device = a["device_id"].as_str().unwrap().to_string();
    let account = a["account_id"].as_str().unwrap().to_string();
    let (first, welcome) = signed_socket_welcome(&s, &token, &device).await;
    match welcome {
        Frame::Welcome { read_only, .. } => assert!(read_only.is_none(), "a normal account writes: {read_only:?}"),
        other => panic!("not a welcome: {other:?}"),
    }
    drop(first);
    {
        let conn = s.state.db.write(chorus_server::metrics::Class::Notifier);
        accounts::suspend(&conn, &account, "test", chorus_server::now_ms()).unwrap();
    }
    let (_second, welcome) = signed_socket_welcome(&s, &token, &device).await;
    match welcome {
        Frame::Welcome { read_only, .. } => assert_eq!(read_only.as_deref(), Some("suspended")),
        other => panic!("not a welcome: {other:?}"),
    }
    s.state.shutdown();
}

/// D-536 / SYNC §6.2: welcome acknowledges the sorted exact names this server release enables, on
/// normal and reconcile hellos alike, from the canonical release constant (never an unsorted set).
#[tokio::test(flavor = "multi_thread")]
async fn welcome_acknowledges_sorted_release_caps() {
    let s = start_with(Config::default()).await;
    let a = enrol(&s, auth::InviteKind::System, None, 1, "stars").await;
    let token = a["session"].as_str().unwrap();
    let device = a["device_id"].as_str().unwrap();
    let expected = chorus_core::sync::release_enabled_caps();
    let mut release: Vec<String> = chorus_core::sync::ENABLED_CAPS_FOR_RELEASE.iter().map(|c| c.to_string()).collect();
    release.sort();
    assert_eq!(expected, release, "welcome emission uses the canonical release constant, sorted");
    assert!(expected.contains(&chorus_core::sync::CAP_IDENT4.to_string()), "R2c ships ident4 enabled");
    assert!(expected.windows(2).all(|w| w[0] < w[1]), "sorted exact names, once each: {expected:?}");

    let (_normal, frame) = signed_socket_welcome(&s, token, device).await;
    match frame {
        Frame::Welcome { enabled_caps, reconcile, .. } => {
            assert!(!reconcile);
            assert_eq!(enabled_caps, expected, "normal welcome acknowledges this release's names");
        }
        other => panic!("not a welcome: {other:?}"),
    }

    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/v1/sync", s.base)).await.unwrap();
    let clock = ClockReading { wall: chorus_server::now_ms(), mono: None, boot_id: None };
    let mut hello = ClientEngine::new(device).on_connect(&mut MemStore::default(), clock, token);
    if let Frame::Hello { epoch, .. } = &mut hello {
        *epoch = Some("older-epoch".into());
    }
    ws.send(Message::Text(serde_json::to_string(&hello).unwrap().into())).await.unwrap();
    let reconcile = loop {
        match next_frame(&mut ws).await {
            Some(Frame::Welcome { enabled_caps, reconcile, .. }) => {
                assert_eq!(enabled_caps, expected, "reconcile welcome acknowledges the same names");
                break reconcile;
            }
            Some(Frame::Error { message, .. }) => panic!("hello refused: {message}"),
            Some(_) => {}
            None => panic!("closed before welcome"),
        }
    };
    assert!(reconcile, "a stale epoch asks for reconciliation");
    drop(ws);
    s.state.shutdown();
}

/// Is the socket still served? (A ping gets its pong.)
async fn answers(ws: &mut Ws) -> bool {
    let ping =
        serde_json::to_string(&Frame::Ping { clock: ClockReading { wall: 0, mono: None, boot_id: None } }).unwrap();
    if ws.send(Message::Text(ping.into())).await.is_err() {
        return false;
    }
    loop {
        match next_frame(ws).await {
            Some(Frame::Pong { .. }) => return true,
            Some(Frame::Error { .. }) | None => return false,
            Some(_) => {}
        }
    }
}

/// OPS.md §9: an account keeps at most `sync_sockets_per_account` sockets; a new one closes the
/// oldest with `too_many_connections`.
/// Hb1 (HIGH): one Pull whose cursor is far past the log must not hold the only catch-up lane (a
/// `Pull`'s `after` was never checked, and the handoff then asked for a digest for ever). The
/// device is told to reconnect - its next Hello sees the cursor past the log and reconciles - and
/// another device's hello catch-up, which takes the same lane, still finishes.
#[tokio::test(flavor = "multi_thread")]
async fn a_pull_past_the_log_gives_up_and_leaves_the_catch_up_lane_free() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 31, "stars").await;
    let account = a["account_id"].as_str().unwrap().to_string();
    let mut phone = Device::new(&a, 31);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let acct = phone.scope("account:");
    phone.create("member.create", &acct, &new_id(1, [77; 10]), json!({"name": "Kai"})).await;
    // A second device of the same account asks for a scope from far past its log.
    let second = enrol(&s, auth::InviteKind::Device, Some(&account), 32, "").await;
    let mut raw = signed_socket(&s, second["session"].as_str().unwrap(), second["device_id"].as_str().unwrap()).await;
    let pull = Frame::Pull { scope: acct.clone(), after: 10_000_000 };
    raw.send(Message::Text(serde_json::to_string(&pull).unwrap().into())).await.unwrap();
    let answer = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match next_frame(&mut raw).await {
                Some(Frame::Error { code, .. }) => break code,
                Some(_) => continue,
                None => break "closed without an answer".to_string(),
            }
        }
    })
    .await
    .expect("a cursor past the log must give up, not hold the catch-up lane asking for a digest");
    assert_eq!(answer, "catchup_restarting");
    // The lane is free: another device's hello (the same lane) completes.
    let friend = enrol(&s, auth::InviteKind::Person, None, 33, "alex").await;
    let mut laptop = Device::new(&friend, 33);
    laptop.connect(&s).await;
    laptop.drain(Q).await;
    assert!(
        laptop.store.scopes.iter().any(|sc| sc.starts_with("account:")),
        "a second device's hello completed: the catch-up lane was released"
    );
}

/// Hydrogen's third finding in the 76f5518a review, the streaming half: a guest's override that
/// named a channel which did not exist yet must reach the guest's live socket once the channel is
/// created - a `Scope` frame, the channel op, then the channel's messages - not only after a
/// reconnect.
#[tokio::test(flavor = "multi_thread")]
async fn a_guest_override_before_its_channel_streams_once_the_channel_arrives() {
    let s = start().await;
    let owner = enrol(&s, auth::InviteKind::System, None, 51, "owner").await;
    let mut me = Device::new(&owner, 51);
    me.connect(&s).await;
    me.drain(Q).await;
    // A system account gets its internal "Home" space from the invite; sharing one channel of it
    // with an outside account is what a guest is (perms.rs).
    let space = me.scope("space:");
    let space_id = space.strip_prefix("space:").unwrap().to_string();
    let chat = new_id(1, [94; 10]);
    let guest = enrol(&s, auth::InviteKind::Person, None, 52, "guest").await;
    let guest_account = guest["account_id"].as_str().unwrap().to_string();
    let mut g = Device::new(&guest, 52);
    g.connect(&s).await;
    g.drain(Q).await;
    assert!(!g.store.scopes.contains(&space), "the guest is not in the space yet");
    // The override names a channel that does not exist yet: it can grant nothing.
    me.create(
        "channel.set_permission",
        &space,
        &chat,
        json!({"target_type": "account", "target_id": guest_account, "allow": ["view"], "deny": []}),
    )
    .await;
    me.drain(Q).await;
    g.drain(Q).await;
    assert!(!g.store.scopes.contains(&space), "nothing is granted while the channel is unknown");
    // The channel arrives: the guest must be told, and its ops must stream from then on.
    me.create("channel.create", &space, &chat, json!({"space_id": space_id, "kind": "text", "name": "shared"})).await;
    me.drain(Q).await;
    g.drain(Q).await;
    assert!(g.store.scopes.contains(&space), "the created channel grants the early override");
    assert!(
        g.store.ops.values().any(|o| o.kind == "channel.create" && o.entity_id.as_deref() == Some(chat.as_str())),
        "the guest received the channel itself"
    );
    let msg = new_id(1, [95; 10]);
    me.create("message.send", &space, &msg, json!({"channel_id": chat, "text": "hello guest", "entities": []})).await;
    me.drain(Q).await;
    g.drain(Q).await;
    // The reference decides who may see it; if it says no, the stream is right and the setup wrong.
    // (`Device::create` names the entity; the op id is the device's own.)
    let (status, visible) = {
        let conn = s.state.db.lock().unwrap();
        let status: Option<String> = conn
            .query_row("SELECT status FROM op WHERE kind = 'message.send' AND entity_id = ?1", [&msg], |r| r.get(0))
            .ok();
        let op = me
            .store
            .ops
            .values()
            .find(|o| o.kind == "message.send" && o.entity_id.as_deref() == Some(msg.as_str()))
            .cloned();
        let visible = op.map(|o| chorus_server::access::read::op_visible_to(&conn, &guest_account, &o).unwrap());
        (status, visible)
    };
    assert_eq!(status.as_deref(), Some("applied"), "the server applied the message");
    assert_eq!(visible, Some(true), "the reference lets the guest see it");
    assert!(
        g.store.ops.values().any(|o| o.kind == "message.send" && o.entity_id.as_deref() == Some(msg.as_str())),
        "and a message in the shared channel keeps streaming"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_has_a_limited_number_of_sync_sockets() {
    let mut cfg = Config::default();
    cfg.security.sync_sockets_per_account = Some(2);
    let s = start_with(cfg).await;
    let a = enrol(&s, auth::InviteKind::System, None, 1, "stars").await;
    let (token, device) = (a["session"].as_str().unwrap(), a["device_id"].as_str().unwrap());
    let mut first = signed_socket(&s, token, device).await;
    let mut second = signed_socket(&s, token, device).await;
    assert!(answers(&mut first).await && answers(&mut second).await);
    let mut third = signed_socket(&s, token, device).await;
    let closed = loop {
        match next_frame(&mut first).await {
            Some(Frame::Error { code, .. }) => break code,
            Some(_) => {}
            None => panic!("closed without saying why"),
        }
    };
    assert_eq!(closed, "too_many_connections");
    assert!(next_frame(&mut first).await.is_none(), "the oldest socket is closed");
    assert!(answers(&mut second).await && answers(&mut third).await, "the newer ones stay");

    // the device's newest socket still gets live ops after the oldest went away
    let friend_e = enrol(&s, auth::InviteKind::Device, Some(a["account_id"].as_str().unwrap()), 2, "").await;
    let mut other = Device::new(&friend_e, 2);
    other.connect(&s).await;
    other.drain(Q).await;
    let acct_scope = format!("account:{}", a["account_id"].as_str().unwrap());
    other.create("member.create", &acct_scope, &new_id(1, [7; 10]), json!({"name": "Kai"})).await;
    let delivered = loop {
        match next_frame(&mut third).await {
            Some(Frame::Ops { ops, .. }) if ops.iter().any(|o| o.kind == "member.create") => break true,
            Some(_) => {}
            None => break false,
        }
    };
    assert!(delivered, "the newest socket stays registered for fan-out");
}

/// OPS.md §9: sockets that haven't signed in are limited per client address; signing in frees
/// the slot.
#[tokio::test(flavor = "multi_thread")]
async fn unsigned_sync_sockets_are_limited_per_address() {
    let mut cfg = Config::default();
    cfg.security.sync_sockets_per_address = Some(2);
    let s = start_with_addresses(cfg).await;
    let a = enrol(&s, auth::InviteKind::System, None, 1, "stars").await;
    let url = format!("ws://{}/api/v1/sync", s.base);
    let (mut one, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    let (_two, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    match tokio_tungstenite::connect_async(&url).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(r)) => assert_eq!(r.status(), 429),
        other => panic!("a third unsigned socket was let in: {:?}", other.map(|(_, r)| r.status())),
    }
    // signing in frees a slot
    let clock = ClockReading { wall: chorus_server::now_ms(), mono: None, boot_id: None };
    let hello = ClientEngine::new(a["device_id"].as_str().unwrap()).on_connect(
        &mut MemStore::default(),
        clock,
        a["session"].as_str().unwrap(),
    );
    one.send(Message::Text(serde_json::to_string(&hello).unwrap().into())).await.unwrap();
    assert!(matches!(next_frame(&mut one).await, Some(Frame::Welcome { .. })));
    let (_three, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    // and so does going away
    drop(_two);
    let mut let_in = false;
    for _ in 0..50 {
        if tokio_tungstenite::connect_async(&url).await.is_ok() {
            let_in = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(let_in, "a closed socket's slot comes back");
}

/// OPS.md §9: a socket sending frames faster than its budget is closed with `rate_limited`. Each
/// frame is charged when it is *received*, so the test paces itself one ping at a time: hello plus
/// four pings fit a burst of five, the fifth ping is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_socket_over_its_frame_budget_is_closed() {
    let mut cfg = Config::default();
    cfg.security.sync_frame_burst = Some(5);
    cfg.security.sync_frames_per_second = Some(1.0);
    let s = start_with(cfg).await;
    let a = enrol(&s, auth::InviteKind::System, None, 1, "stars").await;
    let mut ws = signed_socket(&s, a["session"].as_str().unwrap(), a["device_id"].as_str().unwrap()).await;
    let ping =
        serde_json::to_string(&Frame::Ping { clock: ClockReading { wall: 0, mono: None, boot_id: None } }).unwrap();
    let mut pongs = 0;
    let code = loop {
        if ws.send(Message::Text(ping.clone().into())).await.is_err() {
            panic!("closed without saying why");
        }
        let refused = loop {
            match next_frame(&mut ws).await {
                Some(Frame::Pong { .. }) => {
                    pongs += 1;
                    break None;
                }
                Some(Frame::Error { code, .. }) => break Some(code),
                // welcome and caught frames arrive while the catch-up finishes
                Some(_) => {}
                None => panic!("closed without saying why"),
            }
        };
        if let Some(code) = refused {
            break code;
        }
    };
    assert_eq!(code, "rate_limited");
    assert_eq!(pongs, 4, "hello + 4 pings fit the burst of 5");
    assert!(next_frame(&mut ws).await.is_none(), "then the socket is closed");
}

/// API.md §2: "Send a test" pushes to the calling device only, encrypted to its keys.
#[tokio::test]
async fn a_device_can_send_itself_a_test_notification() {
    use chorus_server::push;
    use p256::elliptic_curve::sec1::ToSec1Point;
    // a push service on the loopback
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let service = axum::Router::new().route(
        "/push/{who}",
        axum::routing::post(move |body: axum::body::Bytes| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(body.to_vec());
                axum::http::StatusCode::CREATED
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/push/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });

    // a default server refuses a push endpoint on its own machine (R16, push.rs `check_endpoint`)
    let http = reqwest::Client::new();
    let session = |d: &Value| d["session"].as_str().unwrap().to_string();
    let keys: Vec<p256::SecretKey> = [7u8, 9].iter().map(|b| p256::SecretKey::from_slice(&[*b; 32]).unwrap()).collect();
    let reg = |endpoint: String, key: &p256::SecretKey| {
        json!({
            "endpoint": endpoint,
            "p256dh": push::b64url(key.public_key().to_sec1_point(false).as_bytes()),
            "auth": push::b64url(&[3; 16]),
        })
    };
    let strict = start().await;
    let someone = enrol(&strict, auth::InviteKind::System, None, 63, "moon").await;
    for bad in [format!("{endpoint}x"), "https://127.0.0.1:9/push/x".to_string()] {
        let put = http.put(format!("http://{}/api/v1/devices/push", strict.base)).bearer_auth(session(&someone));
        let r = put.json(&reg(bad.clone(), &keys[0])).send().await.unwrap();
        assert_eq!(r.status(), 400, "{bad} refused");
    }

    // the rest runs with `webhook_targets = any` (tests, or an owner who knows what's listening)
    let mut cfg = Config::default();
    cfg.security.webhook_targets = Some(chorus_server::config::WebhookTargets::Any);
    let s = start_with(cfg).await;
    let phone = enrol(&s, auth::InviteKind::System, None, 61, "stars").await;
    let account = phone["account_id"].as_str().unwrap();
    let laptop = enrol(&s, auth::InviteKind::Device, Some(account), 62, "stars").await;
    let url = format!("http://{}/api/v1/devices/push/test", s.base);

    // no registration yet
    let r = http.post(&url).bearer_auth(session(&phone)).send().await.unwrap();
    assert_eq!(r.status(), 409);
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["error"]["code"], "no_push");

    // both devices register; only the caller gets the test
    for (dev, (key, who)) in [&phone, &laptop].into_iter().zip(keys.iter().zip(["phone", "laptop"])) {
        let put = http
            .put(format!("http://{}/api/v1/devices/push", s.base))
            .bearer_auth(session(dev))
            .json(&reg(format!("{endpoint}{who}"), key));
        assert_eq!(put.send().await.unwrap().status(), 204);
    }
    assert_eq!(http.post(&url).bearer_auth(session(&phone)).send().await.unwrap().status(), 204);
    let got = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap().unwrap();
    let plain = push::decrypt(&keys[0], &[3; 16], &got).expect("encrypted to the phone's keys");
    let v: Value = serde_json::from_slice(&plain).unwrap();
    assert_eq!(v["t"], "test");
    assert!(push::decrypt(&keys[1], &[3; 16], &got).is_none(), "not to the laptop's");
    assert!(rx.try_recv().is_err(), "one push, to the caller only");
}

/// A rule is replaced whole: with `view` set back to "—" it names nothing, and still shows the channel again. A
/// device that is connected then gets what was written meanwhile, without connecting anew.
#[tokio::test]
async fn taking_a_view_denial_back_shows_a_connected_device_what_it_missed() {
    view_denial(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn access_notices_survive_restart_and_reconcile_after_backup_restore() {
    view_denial(true).await;
}

async fn view_denial(capable: bool) {
    let s = if capable { start_file("access-notice").await } else { start().await };
    let sys = enrol(&s, auth::InviteKind::System, None, 91, "stars").await;
    let friend = enrol(&s, auth::InviteKind::Person, None, 92, "alex").await;
    let mut phone = Device::new(&sys, 91);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let mut laptop = Device::new(&friend, 92);
    if capable {
        laptop.engine.caps.push(chorus_core::sync::CAP_ACCESS1.into());
    }
    laptop.connect(&s).await;
    laptop.drain(Q).await;
    let kai = new_id(1, [93; 10]);
    let acct = phone.scope("account:");
    phone.create("member.create", &acct, &kai, json!({"name": "Kai"})).await;
    let http = reqwest::Client::new();
    let post = async |path: &str, who: &Value, body: Value| -> String {
        let url = format!("http://{}/api/v1{path}", s.base);
        let r = http.post(url).bearer_auth(who["session"].as_str().unwrap()).json(&body).send().await.unwrap();
        r.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string()
    };
    let follow = post("/follows", &friend, json!({"target": "stars"})).await;
    phone.drain(Q).await;
    phone.create("follow.accept", &acct, &follow, json!({})).await;
    phone.drain(Q).await;
    let shared = json!({"kind": "shared", "name": "Club", "accounts": [friend["account_id"]]});
    let club = post("/spaces", &sys, shared).await;
    let scope = format!("space:{club}");
    phone.drain(Q).await;
    laptop.drain(Q).await;
    let mods = new_id(3, [1; 10]);
    phone.create("channel.create", &scope, &mods, json!({"space_id": club, "kind": "text", "name": "mods"})).await;
    let first = phone
        .create(
            "message.send",
            &scope,
            &new_id(3, [4; 10]),
            json!({"channel_id":mods,"authors":[kai],"text":"before","entities":[]}),
        )
        .await;
    phone.drain(Q).await;
    laptop.drain(Q).await;
    assert!(laptop.store.ops.contains_key(&first));
    let rule = |deny: Value| json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": deny});
    let denial = phone.create("channel.set_permission", &scope, &mods, rule(json!(["view"]))).await;
    let message = new_id(3, [2; 10]);
    let said = json!({"channel_id": mods, "authors": [kai], "text": "mods only", "entities": []});
    phone.create("message.send", &scope, &message, said).await;
    phone.drain(Q).await;
    laptop.drain(Q).await;
    let has = |d: &Device| {
        model::project(d.store.confirmed()).rows.get("message").is_some_and(|rows| rows.contains_key(&message))
    };
    assert!(!has(&laptop), "hidden while the rule denies it");
    assert_eq!(laptop.store.kept.contains_key(&first), capable);
    assert_eq!(laptop.store.access.contains_key(&mods), capable);
    let backups = common::TestDir::new("access-backup");
    let backup = capable.then(|| chorus_server::backup::create(&s.state.cfg, Some(backups.path())).unwrap());
    phone.create("channel.set_permission", &scope, &mods, rule(json!([]))).await;
    phone.drain(Q).await;
    laptop.drain(Q).await;
    assert!(has(&laptop), "shown once the rule is taken back");
    let Some(backup) = backup else { return };
    assert!(laptop.store.access[&mods] < 0);
    assert!(laptop.store.ops.contains_key(&first));
    laptop.disconnect();
    laptop.engine = ClientEngine::new(friend["device_id"].as_str().unwrap());
    laptop.engine.caps.push(chorus_core::sync::CAP_ACCESS1.into());
    let mut cfg = s.state.cfg.clone();
    cfg.server.data_dir = backups.join("restored");
    chorus_server::backup::restore(&backup, &cfg.server.data_dir).unwrap();
    let conn = db::open(&cfg.db_path()).unwrap();
    let restored = serve_file(conn, cfg, backups).await;
    let epoch = laptop.store.epoch.clone();
    laptop.connect(&restored).await;
    laptop.drain(Q).await;
    assert_ne!(laptop.store.epoch, epoch);
    assert!(laptop.store.access[&mods] > 0, "reconcile replaces the newer back");
    assert!(laptop.store.kept.contains_key(&first));
    assert!(!has(&laptop));
    laptop.disconnect();
    {
        use chorus_server::{project, purge};
        let mut conn = restored.state.db.lock().unwrap();
        let count = |c: &rusqlite::Connection| {
            c.query_row("SELECT count(*) FROM access_notice", [], |r| r.get::<_, i64>(0)).unwrap()
        };
        let before = count(&conn);
        project::rebuild(&mut conn).unwrap();
        assert_eq!(count(&conn), before);
        purge::run(&restored.state.cfg, &mut conn, &purge::Target::Op(denial), "operator").unwrap();
        assert!(count(&conn) > before);
    }
    laptop.connect(&restored).await;
    laptop.drain(Q).await;
    assert!(laptop.store.access[&mods] < 0, "purge back without advancing the cursor");
    assert!(has(&laptop));
    laptop.disconnect();
    let mut conn = restored.state.db.lock().unwrap();
    let id = friend["account_id"].as_str().unwrap();
    chorus_server::purge::run(
        &restored.state.cfg,
        &mut conn,
        &chorus_server::purge::Target::Account(id.into()),
        "operator",
    )
    .unwrap();
    assert_eq!(
        conn.query_row("SELECT count(*) FROM access_notice WHERE account_id=?1", [id], |r| r.get::<_, i64>(0)).unwrap(),
        0
    );
}

/// Channel permissions (M5.10, perms.rs) end to end: a private channel in a shared space stays
/// out of a member's sync, REST and search; a member without `manage` can't make channels; and
/// one channel of the owner's internal space is shared with an outside account, which then gets
/// that channel and nothing else of the space, and can talk there once allowed to.
#[tokio::test(flavor = "multi_thread")]
async fn channel_permissions_through_the_real_server() {
    let s = start().await;
    let sys = enrol(&s, auth::InviteKind::System, None, 91, "stars").await;
    let friend = enrol(&s, auth::InviteKind::Person, None, 92, "alex").await;
    let mut phone = Device::new(&sys, 91);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let mut laptop = Device::new(&friend, 92);
    laptop.connect(&s).await;
    laptop.drain(Q).await;
    let acct = phone.scope("account:");
    let home = phone.scope("space:");
    let kai = new_id(1, [93; 10]);
    phone.create("member.create", &acct, &kai, json!({"name": "Kai"})).await;
    let alex_member = model::project(laptop.store.confirmed())
        .rows
        .get("member")
        .and_then(|m| m.keys().next().cloned())
        .expect("a person account has its own member");
    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{}/api/v1{p}", s.base);
    let tok = |e: &Value| e["session"].as_str().unwrap().to_string();
    let alex = friend["account_id"].as_str().unwrap().to_string();
    let r =
        http.post(url("/follows")).bearer_auth(tok(&friend)).json(&json!({"target": "stars"})).send().await.unwrap();
    let f: Value = r.json().await.unwrap();
    phone.drain(Q).await;
    phone.create("follow.accept", &acct, f["id"].as_str().unwrap(), json!({})).await;
    phone.drain(Q).await;
    let texts = |d: &Device| -> Vec<String> {
        model::project(d.store.confirmed())
            .rows
            .get("message")
            .map(|m| {
                m.values().filter_map(|r| r.fields.get("text").and_then(Value::as_str).map(str::to_string)).collect()
            })
            .unwrap_or_default()
    };
    let say = |id: u8, channel: &str, text: &str, author: &str| {
        (new_id(3, [id; 10]), json!({"channel_id": channel, "authors": [author], "text": text, "entities": []}))
    };

    // a shared space with a private channel only the owner (and admins) can see
    let r = http
        .post(url("/spaces"))
        .bearer_auth(tok(&sys))
        .json(&json!({"kind": "shared", "name": "Club", "accounts": [alex]}))
        .send()
        .await
        .unwrap();
    let club = r.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string();
    let club_scope = format!("space:{club}");
    phone.drain(Q).await;
    laptop.drain(Q).await;
    let secret = new_id(3, [1; 10]);
    phone
        .create("channel.create", &club_scope, &secret, json!({"space_id": club, "kind": "text", "name": "mods"}))
        .await;
    phone
        .create(
            "channel.set_permission",
            &club_scope,
            &secret,
            json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["view"]}),
        )
        .await;
    let (m, p) = say(2, &secret, "mods only", &kai);
    phone.create("message.send", &club_scope, &m, p).await;
    phone.drain(Q).await;
    laptop.drain(Q).await;
    assert!(!texts(&laptop).contains(&"mods only".to_string()), "not synced live");
    let r = http.get(url(&format!("/channels/{secret}/messages"))).bearer_auth(tok(&friend)).send().await.unwrap();
    assert_eq!(r.status(), 404, "nor over REST");
    let hits: Value =
        http.get(url("/search/messages?q=mods")).bearer_auth(tok(&friend)).send().await.unwrap().json().await.unwrap();
    assert_eq!(hits["items"], json!([]), "nor in search");
    // alex can't post there, nor make channels (members don't have `manage`)
    let (m, p) = say(3, &secret, "let me in", &alex_member);
    let refused = laptop.create("message.send", &club_scope, &m, p).await;
    let made = new_id(3, [4; 10]);
    let refused_channel = laptop
        .create("channel.create", &club_scope, &made, json!({"space_id": club, "kind": "text", "name": "mine"}))
        .await;
    laptop.drain(Q).await;
    // D-480: a send into a channel alex cannot see is a live hold (the same answer for a
    // never-seen one), so it stays in the outbox instead of being filed; the channel he may not
    // create is still a permanent refusal.
    assert!(
        laptop.engine.held.contains_key(&refused),
        "a hidden destination channel is held, not rejected: {:?}",
        laptop.store.rejected.get(&refused)
    );
    assert_eq!(laptop.store.rejected.get(&refused_channel).map(|e| e.code.as_str()), Some("forbidden"));
    // once allowed, a connected device repairs onto it live, and a fresh device catches up on it
    phone
        .create(
            "channel.set_permission",
            &club_scope,
            &secret,
            json!({"target_type": "account", "target_id": alex, "allow": ["view"], "deny": []}),
        )
        .await;
    phone.drain(Q).await;
    laptop.drain(Q).await;
    assert!(texts(&laptop).contains(&"mods only".to_string()), "gaining view repairs a connected device");
    let fresh = enrol(&s, auth::InviteKind::Device, Some(&alex), 94, "").await;
    let mut tablet = Device::new(&fresh, 94);
    tablet.engine.caps.push(chorus_core::sync::CAP_ACCESS1.into());
    tablet.connect(&s).await;
    tablet.drain(Q).await;
    assert!(texts(&tablet).contains(&"mods only".to_string()), "an allowed account gets it in catch-up");
    // and losing it again evicts the channel from every connected device
    phone
        .create(
            "channel.set_permission",
            &club_scope,
            &secret,
            json!({"target_type": "account", "target_id": alex, "allow": [], "deny": ["view"]}),
        )
        .await;
    phone.drain(Q).await;
    laptop.drain(Q).await;
    tablet.drain(Q).await;
    assert!(!texts(&laptop).contains(&"mods only".to_string()), "losing view evicts it");
    assert!(!texts(&tablet).contains(&"mods only".to_string()), "on every device");

    // one channel of the internal space, shared with alex (a guest: not in the space)
    let news = new_id(3, [5; 10]);
    phone
        .create(
            "channel.create",
            &home,
            &news,
            json!({"space_id": home.strip_prefix("space:").unwrap(), "kind": "text", "name": "news"}),
        )
        .await;
    let general = model::project(phone.store.confirmed()).rows["channel"]
        .iter()
        .find(|(_, r)| {
            r.fields.get("name").and_then(Value::as_str) == Some("general")
                && r.fields.get("space_id").and_then(Value::as_str) == home.strip_prefix("space:")
        })
        .map(|(id, _)| id.clone())
        .unwrap();
    for (i, (channel, text)) in [(&general, "inside only"), (&news, "we moved!")].into_iter().enumerate() {
        let (m, p) = say(10 + i as u8, channel, text, &kai);
        phone.create("message.send", &home, &m, p).await;
    }
    phone
        .create(
            "channel.set_permission",
            &home,
            &news,
            json!({"target_type": "account", "target_id": alex, "allow": ["view", "react"], "deny": []}),
        )
        .await;
    phone.drain(Q).await;
    laptop.drain(Q).await;
    assert!(laptop.store.scopes.contains(&home), "the guest gets the space's scope");
    let spaces: Value = http.get(url("/spaces")).bearer_auth(tok(&friend)).send().await.unwrap().json().await.unwrap();
    let listed =
        spaces["items"].as_array().unwrap().iter().find(|i| format!("space:{}", i["id"].as_str().unwrap()) == home);
    assert_eq!(listed.map(|i| i["guest"].clone()), Some(json!(true)), "listed as a space alex is a guest in");
    let seen = texts(&laptop);
    assert!(seen.contains(&"we moved!".to_string()), "and the shared channel");
    assert!(!seen.contains(&"inside only".to_string()), "but nothing else of the space");
    let r = http.get(url(&format!("/channels/{general}/messages"))).bearer_auth(tok(&friend)).send().await.unwrap();
    assert_eq!(r.status(), 404);
    // a guest may react but not talk until allowed
    let (m, p) = say(20, &news, "congrats", &alex_member);
    let refused = laptop.create("message.send", &home, &m, p).await;
    laptop.drain(Q).await;
    assert_eq!(laptop.store.rejected.get(&refused).map(|e| e.code.as_str()), Some("forbidden"));
    phone
        .create(
            "channel.set_permission",
            &home,
            &news,
            json!({"target_type": "account", "target_id": alex, "allow": ["view", "react", "send"], "deny": []}),
        )
        .await;
    phone.drain(Q).await;
    let (m, p) = say(21, &news, "congrats!", &alex_member);
    laptop.create("message.send", &home, &m, p).await;
    laptop.drain(Q).await;
    phone.drain(Q).await;
    assert!(texts(&phone).contains(&"congrats!".to_string()), "the owner hears the guest");
    tablet.drain(Q).await;
    assert!(tablet.store.scopes.contains(&home));
    // taking view away ends the guest's scope
    phone
        .create(
            "channel.set_permission",
            &home,
            &news,
            json!({"target_type": "account", "target_id": alex, "allow": [], "deny": []}),
        )
        .await;
    phone.drain(Q).await;
    laptop.drain(Q).await;
    assert!(!laptop.store.scopes.contains(&home), "no view left: no scope");
    assert!(laptop.store.access.is_empty());
    loop {
        let f = next_frame(tablet.ws.as_mut().unwrap()).await.unwrap();
        match &f {
            Frame::Access { channel, state, .. } if channel == &news && state == "gone" => break,
            Frame::Scope { remove, .. } if remove.contains(&home) => panic!("scope before gone"),
            Frame::Caught { scope, .. } if scope == &home => panic!("caught before gone"),
            _ => {}
        }
    }
}

/// SPEC §5.3: an edited message's history, over REST with the message's own read rule (API.md
/// §3): the friend sees every version of a public message, nothing of an aside's; a stranger
/// nothing. Posts keep theirs too.
#[tokio::test(flavor = "multi_thread")]
async fn edit_history_follows_the_message_read_rule() {
    let s = start().await;
    let sys = enrol(&s, auth::InviteKind::System, None, 101, "stars").await;
    let friend = enrol(&s, auth::InviteKind::Person, None, 102, "alex").await;
    let stranger = enrol(&s, auth::InviteKind::Person, None, 103, "sam").await;
    let mut phone = Device::new(&sys, 101);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let acct = phone.scope("account:");
    let kai = new_id(1, [104; 10]);
    phone.create("member.create", &acct, &kai, json!({"name": "Kai"})).await;
    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{}/api/v1{p}", s.base);
    let tok = |e: &Value| e["session"].as_str().unwrap().to_string();
    let f: Value = http
        .post(url("/follows"))
        .bearer_auth(tok(&friend))
        .json(&json!({"target": "stars"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    phone.drain(Q).await;
    phone.create("follow.accept", &acct, f["id"].as_str().unwrap(), json!({})).await;
    phone.drain(Q).await;
    let dm: Value = http
        .post(url("/spaces"))
        .bearer_auth(tok(&sys))
        .json(&json!({"kind": "dm", "accounts": [friend["account_id"]]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    phone.drain(Q).await;
    let scope = format!("space:{}", dm["id"].as_str().unwrap());
    let chan = model::project(phone.store.confirmed()).rows["channel"]
        .iter()
        .find(|(_, r)| r.fields["space_id"] == dm["id"])
        .map(|(id, _)| id.clone())
        .unwrap();
    let say = |text: &str, aside: bool| {
        let mut p = json!({"channel_id": chan, "authors": [kai], "text": text, "entities": []});
        if aside {
            p["visibility"] = json!({"mode": "system_only"});
        }
        p
    };
    let public = new_id(2, [105; 10]);
    let aside = new_id(2, [106; 10]);
    phone.create("message.send", &scope, &public, say("helo", false)).await;
    phone.create("message.send", &scope, &aside, say("secret", true)).await;
    for (m, text) in [(&public, "hello"), (&public, "hello!"), (&aside, "still secret")] {
        phone.create("message.edit", &scope, m, json!({"message_id": m, "text": text, "entities": []})).await;
    }
    phone.drain(Q).await;
    let get = |path: String, auth: String| {
        let http = http.clone();
        async move {
            let r = http.get(path).bearer_auth(auth).send().await.unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    let texts = |v: &Value| -> Vec<String> {
        v["items"].as_array().unwrap().iter().map(|i| i["text"].as_str().unwrap().to_string()).collect()
    };
    let (st, h) = get(url(&format!("/messages/{public}/revisions")), tok(&friend)).await;
    assert_eq!(st, 200, "{h}");
    assert_eq!(texts(&h), vec!["helo", "hello", "hello!"]);
    assert_eq!(h["items"][2]["rev"], 2);
    assert_eq!(get(url(&format!("/messages/{aside}/revisions")), tok(&friend)).await.0, 404, "not an aside's");
    assert_eq!(get(url(&format!("/messages/{public}/revisions")), tok(&stranger)).await.0, 404);
    let (_, mine) = get(url(&format!("/messages/{aside}/revisions")), tok(&sys)).await;
    assert_eq!(texts(&mine), vec!["secret", "still secret"], "its own account sees it");
    // an unedited message has one version: itself
    let plain = new_id(2, [107; 10]);
    phone.create("message.send", &scope, &plain, say("just once", false)).await;
    phone.drain(Q).await;
    let (_, once) = get(url(&format!("/messages/{plain}/revisions")), tok(&friend)).await;
    assert_eq!(texts(&once), vec!["just once"]);

    // posts: the author's own device reads a post's versions (titles included)
    let post = new_id(3, [108; 10]);
    let entry = |title: &str, text: &str| {
        json!({"kind": "entry", "authors": [kai], "title": title, "text": text, "entities": [],
               "visibility": {"mode": "private"}})
    };
    phone.create("post.create", &acct, &post, entry("Day", "a good day")).await;
    phone
        .create(
            "post.edit",
            &acct,
            &post,
            json!({"post_id": post, "title": "Day one", "text": "a good day", "entities": []}),
        )
        .await;
    phone.drain(Q).await;
    let (st, h) = get(url(&format!("/posts/{post}/revisions")), tok(&sys)).await;
    assert_eq!(st, 200, "{h}");
    let titles: Vec<&str> = h["items"].as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap()).collect();
    assert_eq!(titles, vec!["Day", "Day one"]);
    assert_eq!(get(url(&format!("/posts/{post}/revisions")), tok(&friend)).await.0, 404, "a private entry");
}

/// SPEC §5.3 reply elsewhere / reply privately: a reply in another channel (or another space's
/// DM) links back to its original only for readers who can read the original; nobody else learns
/// it exists, over REST or sync.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_elsewhere_links_back_only_for_those_who_can_read_the_original() {
    let s = start().await;
    let sys = enrol(&s, auth::InviteKind::System, None, 111, "stars").await;
    let friend = enrol(&s, auth::InviteKind::Person, None, 112, "alex").await;
    let mut phone = Device::new(&sys, 111);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let mut laptop = Device::new(&friend, 112);
    laptop.connect(&s).await;
    laptop.drain(Q).await;
    let acct = phone.scope("account:");
    let kai = new_id(1, [113; 10]);
    phone.create("member.create", &acct, &kai, json!({"name": "Kai"})).await;
    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{}/api/v1{p}", s.base);
    let tok = |e: &Value| e["session"].as_str().unwrap().to_string();
    let alex = friend["account_id"].as_str().unwrap().to_string();
    let f: Value = http
        .post(url("/follows"))
        .bearer_auth(tok(&friend))
        .json(&json!({"target": "stars"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    phone.drain(Q).await;
    phone.create("follow.accept", &acct, f["id"].as_str().unwrap(), json!({})).await;
    phone.drain(Q).await;
    let post = |path: String, body: Value| {
        let http = http.clone();
        let t = tok(&sys);
        async move { http.post(path).bearer_auth(t).json(&body).send().await.unwrap().json::<Value>().await.unwrap() }
    };
    let club = post(url("/spaces"), json!({"kind": "shared", "name": "Club", "accounts": [alex]})).await;
    let club_id = club["id"].as_str().unwrap().to_string();
    let dm = post(url("/spaces"), json!({"kind": "dm", "accounts": [alex]})).await;
    let dm_id = dm["id"].as_str().unwrap().to_string();
    phone.drain(Q).await;
    laptop.drain(Q).await;
    let club_scope = format!("space:{club_id}");
    let channel_in = |d: &Device, space: &str, name: Option<&str>| {
        model::project(d.store.confirmed()).rows["channel"]
            .iter()
            .find(|(_, r)| {
                r.fields["space_id"] == space
                    && name.is_none_or(|n| r.fields.get("name").and_then(Value::as_str) == Some(n))
            })
            .map(|(id, _)| id.clone())
            .unwrap()
    };
    let general = channel_in(&phone, &club_id, Some("general"));
    let dm_chan = channel_in(&phone, &dm_id, None);
    // #mods: nobody but the owner may view it
    let mods = new_id(4, [1; 10]);
    phone
        .create("channel.create", &club_scope, &mods, json!({"space_id": club_id, "kind": "text", "name": "mods"}))
        .await;
    phone
        .create(
            "channel.set_permission",
            &club_scope,
            &mods,
            json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["view"]}),
        )
        .await;
    let say = |channel: &str, text: &str, reply_to: Option<&str>| {
        let mut p = json!({"channel_id": channel, "authors": [kai], "text": text, "entities": []});
        if let Some(r) = reply_to {
            p["reply_to"] = json!(r);
        }
        p
    };
    let secret = new_id(4, [2; 10]);
    let open = new_id(4, [3; 10]);
    phone.create("message.send", &club_scope, &secret, say(&mods, "the secret plan", None)).await;
    phone.create("message.send", &club_scope, &open, say(&general, "an open question", None)).await;
    // replies in #general to #mods (elsewhere), and privately in the DM to #general
    let reply_mods = new_id(4, [4; 10]);
    phone.create("message.send", &club_scope, &reply_mods, say(&general, "about that plan", Some(&secret))).await;
    let private = new_id(4, [5; 10]);
    phone
        .create("message.send", &format!("space:{dm_id}"), &private, say(&dm_chan, "just between us", Some(&open)))
        .await;
    phone.drain(Q).await;
    laptop.drain(Q).await;

    let get = |path: String, e: Value| {
        let http = http.clone();
        async move { http.get(path).bearer_auth(tok(&e)).send().await.unwrap().json::<Value>().await.unwrap() }
    };
    let find = |v: &Value, id: &str| v["items"].as_array().unwrap().iter().find(|m| m["id"] == id).cloned().unwrap();
    let theirs = get(url(&format!("/channels/{general}/messages")), friend.clone()).await;
    let r = find(&theirs, &reply_mods);
    assert_eq!((r["reply_to"].clone(), r.get("reply_to_channel_id").cloned()), (Value::Null, None), "{r}");
    let mine = get(url(&format!("/channels/{general}/messages")), sys.clone()).await;
    let r = find(&mine, &reply_mods);
    assert_eq!(
        (r["reply_to"].as_str(), r["reply_to_channel_id"].as_str()),
        (Some(secret.as_str()), Some(mods.as_str()))
    );
    // the private reply links back to #general for the friend, who can read it
    let dm_msgs = get(url(&format!("/channels/{dm_chan}/messages")), friend.clone()).await;
    let r = find(&dm_msgs, &private);
    assert_eq!(
        (r["reply_to"].as_str(), r["reply_to_channel_id"].as_str()),
        (Some(open.as_str()), Some(general.as_str()))
    );
    // and over sync: the friend has the reply, never the original it can't see
    let held = |id: &str| laptop.store.confirmed().any(|o| o.entity_id.as_deref() == Some(id));
    assert!(held(&reply_mods) && held(&open) && !held(&secret));
}

/// Read marks are the account's own: another account in the space never gets them (they'd show
/// when it read and, per member, who of it was fronting), its other devices do.
#[tokio::test(flavor = "multi_thread")]
async fn read_marks_stay_with_their_account() {
    let s = start().await;
    let sys = enrol(&s, auth::InviteKind::System, None, 121, "stars").await;
    let friend = enrol(&s, auth::InviteKind::Person, None, 122, "alex").await;
    let sys_id = sys["account_id"].as_str().unwrap().to_string();
    let desk_e = enrol(&s, auth::InviteKind::Device, Some(&sys_id), 123, "").await;
    let (mut phone, mut desk, mut laptop) =
        (Device::new(&sys, 121), Device::new(&desk_e, 123), Device::new(&friend, 122));
    for d in [&mut phone, &mut desk, &mut laptop] {
        d.connect(&s).await;
        d.drain(Q).await;
    }
    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{}/api/v1{p}", s.base);
    let tok = |e: &Value| e["session"].as_str().unwrap().to_string();
    let acct = phone.scope("account:");
    let f: Value = http
        .post(url("/follows"))
        .bearer_auth(tok(&friend))
        .json(&json!({"target": "stars"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    phone.drain(Q).await;
    phone.create("follow.accept", &acct, f["id"].as_str().unwrap(), json!({})).await;
    phone.drain(Q).await;
    let club: Value = http
        .post(url("/spaces"))
        .bearer_auth(tok(&sys))
        .json(&json!({"kind": "shared", "name": "Club", "accounts": [friend["account_id"]]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    for d in [&mut phone, &mut desk, &mut laptop] {
        d.drain(Q).await;
    }
    let scope = format!("space:{}", club["id"].as_str().unwrap());
    let general = model::project(phone.store.confirmed()).rows["channel"]
        .iter()
        .find(|(_, r)| r.fields["space_id"] == club["id"])
        .map(|(id, _)| id.clone())
        .unwrap();
    let kai = new_id(1, [124; 10]);
    phone.create("member.create", &acct, &kai, json!({"name": "Kai"})).await;
    let hello = new_id(5, [1; 10]);
    phone
        .create(
            "message.send",
            &scope,
            &hello,
            json!({"channel_id": general, "authors": [kai], "text": "hi", "entities": []}),
        )
        .await;
    let mark = phone
        .create(
            "read.mark",
            &scope,
            &hello,
            json!({"channel_id": general, "message_id": hello, "reader_member_id": kai}),
        )
        .await;
    for d in [&mut phone, &mut desk, &mut laptop] {
        d.drain(Q).await;
    }
    assert!(desk.store.confirmed().any(|o| o.id == mark), "the account's other device has it");
    assert!(!laptop.store.confirmed().any(|o| o.id == mark), "another account never does");
    assert!(laptop.store.confirmed().any(|o| o.entity_id.as_deref() == Some(hello.as_str())));
    assert_eq!(laptop.engine.repairs, 0, "and its digest agrees without it");
}

/// SYNC §6.5 windowed replica: a tab keeping only what arrived since its window gets no older
/// messages, its digests still agree (no repair), and older history is there over REST.
#[tokio::test(flavor = "multi_thread")]
async fn a_windowed_tab_keeps_recent_messages_and_its_digest_agrees() {
    let s = start().await;
    let sys = enrol(&s, auth::InviteKind::System, None, 131, "stars").await;
    let sys_id = sys["account_id"].as_str().unwrap().to_string();
    let tab_e = enrol(&s, auth::InviteKind::Device, Some(&sys_id), 132, "").await;
    let mut phone = Device::new(&sys, 131);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let acct = phone.scope("account:");
    let space = phone.scope("space:");
    let general =
        phone.store.confirmed().find(|o| o.kind == "channel.create").and_then(|o| o.entity_id.clone()).unwrap();
    let kai = new_id(1, [133; 10]);
    phone.create("member.create", &acct, &kai, json!({"name": "Kai"})).await;
    let say = |text: &str| json!({"channel_id": general, "authors": [kai], "text": text, "entities": []});
    let old = new_id(6, [1; 10]);
    phone.create("message.send", &space, &old, say("before the window")).await;
    let old_mark = phone
        .create("read.mark", &space, &old, json!({"channel_id": general, "message_id": old, "reader_member_id": ""}))
        .await;
    phone.drain(Q).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    let window = chorus_server::now_ms();
    let fresh = new_id(6, [2; 10]);
    phone.create("message.send", &space, &fresh, say("inside the window")).await;
    phone.drain(Q).await;

    let mut tab = Device::new(&tab_e, 132);
    tab.engine.window = Some(window);
    tab.connect(&s).await;
    tab.drain(Q).await;
    let held = |d: &Device, id: &str| d.store.confirmed().any(|o| o.id == id || o.entity_id.as_deref() == Some(id));
    assert!(held(&tab, &fresh) && !held(&tab, &old) && !held(&tab, &old_mark));
    assert!(held(&tab, &general), "channels are always kept");
    assert!(tab.store.confirmed().any(|o| o.kind == "member.create"), "and the account scope");
    // live: a new message arrives; a recheck of every scope repairs nothing
    let live = new_id(6, [3; 10]);
    phone.create("message.send", &space, &live, say("live")).await;
    phone.drain(Q).await;
    tab.drain(Q).await;
    assert!(held(&tab, &live));
    let frames = tab.engine.recheck(&tab.store);
    tab.send(frames).await;
    tab.drain(Q).await;
    assert_eq!(tab.engine.repairs, 0, "the windowed digest agrees");
    // what the window leaves out is still readable over REST
    let page: Value = reqwest::Client::new()
        .get(format!("http://{}/api/v1/channels/{general}/messages", s.base))
        .bearer_auth(tab_e["session"].as_str().unwrap())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(page["items"].as_array().unwrap().iter().any(|m| m["id"] == old.as_str()));
    // and a tab without a window, on the same account, has everything
    let full_e = enrol(&s, auth::InviteKind::Device, Some(&sys_id), 134, "").await;
    let mut full = Device::new(&full_e, 134);
    full.connect(&s).await;
    full.drain(Q).await;
    assert!(held(&full, &old) && held(&full, &old_mark));
}

/// SPEC §9 on the chat path (R24): a device back after a week away from a busy shared space —
/// another account sent 20 000 messages meanwhile, with edits, reactions and permission changes
/// (some hiding a channel from it, so its digest has to filter) — is caught up within 10 s.
/// `cargo test --release -p chorus-server --test sync_e2e shared_space_catch_up -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn shared_space_catch_up_budget() {
    let s = start().await;
    let sys = enrol(&s, auth::InviteKind::System, None, 141, "stars").await;
    let friend = enrol(&s, auth::InviteKind::Person, None, 142, "alex").await;
    let mut phone = Device::new(&sys, 141);
    let mut laptop = Device::new(&friend, 142);
    phone.connect(&s).await;
    phone.drain(Q).await;
    laptop.connect(&s).await;
    laptop.drain(Q).await;
    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{}/api/v1{p}", s.base);
    let tok = |e: &Value| e["session"].as_str().unwrap().to_string();
    let acct = phone.scope("account:");
    let f: Value = http
        .post(url("/follows"))
        .bearer_auth(tok(&friend))
        .json(&json!({"target": "stars"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    phone.drain(Q).await;
    phone.create("follow.accept", &acct, f["id"].as_str().unwrap(), json!({})).await;
    phone.drain(Q).await;
    let club: Value = http
        .post(url("/spaces"))
        .bearer_auth(tok(&sys))
        .json(&json!({"kind": "shared", "name": "Club", "accounts": [friend["account_id"]]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let club_id = club["id"].as_str().unwrap().to_string();
    let scope = format!("space:{club_id}");
    phone.drain(Q).await;
    laptop.drain(Q).await;
    let kai = new_id(1, [143; 10]);
    phone.create("member.create", &acct, &kai, json!({"name": "Kai"})).await;
    let channels: Vec<String> = (0..8u8).map(|i| new_id(7, [i + 1; 10])).collect();
    for (i, c) in channels.iter().enumerate() {
        phone
            .create("channel.create", &scope, c, json!({"space_id": club_id, "kind": "text", "name": format!("c{i}")}))
            .await;
    }
    phone.drain(Q).await;
    laptop.drain(Q).await;

    // a week away
    laptop.disconnect();
    let t = std::time::Instant::now();
    let mut sent = Vec::new();
    for i in 0..20_000usize {
        let id = new_id(chorus_server::now_ms() as u64, rand::random());
        let c = &channels[i % channels.len()];
        phone
            .create(
                "message.send",
                &scope,
                &id,
                json!({"channel_id": c, "authors": [kai], "text": format!("busy {i}"), "entities": []}),
            )
            .await;
        sent.push(id.clone());
        if i % 10 == 3 {
            let m = &sent[i / 2];
            phone
                .create(
                    "message.edit",
                    &scope,
                    m,
                    json!({"message_id": m, "text": format!("edited {i}"), "entities": []}),
                )
                .await;
        }
        if i % 7 == 1 {
            let m = &sent[i / 3];
            phone
                .create(
                    "reaction.add",
                    &scope,
                    m,
                    json!({"target_type": "message", "target_id": m, "emoji": "💜", "member_id": kai}),
                )
                .await;
        }
        if i % 500 == 250 {
            // one channel hidden from everyone but the owner, and shown again, back and forth
            let deny: Vec<&str> = if (i / 500) % 2 == 0 { vec!["view"] } else { vec![] };
            phone
                .create(
                    "channel.set_permission",
                    &scope,
                    &channels[0],
                    json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": deny}),
                )
                .await;
        }
        if i % 200 == 0 {
            phone.drain(Duration::from_millis(1)).await;
        }
    }
    let last = sent.last().unwrap().clone();
    assert!(
        phone.until(Duration::from_secs(300), |st| st.pending(&Default::default(), 1, false).is_empty()).await,
        "the phone never finished sending"
    );
    println!("the busy week: {} ops in {:?}", phone.store.confirmed().count(), t.elapsed());

    let t = std::time::Instant::now();
    laptop.connect(&s).await;
    let caught = laptop
        .until(Duration::from_secs(60), |st| st.confirmed().any(|o| o.entity_id.as_deref() == Some(last.as_str())))
        .await;
    laptop.drain(Duration::from_millis(300)).await;
    let took = t.elapsed();
    assert!(caught, "never caught up");
    assert!(laptop.engine.repairing().is_empty());
    println!(
        "back after a week: {} ops caught up in {took:?} ({} repairs)",
        laptop.store.confirmed().count(),
        laptop.engine.repairs
    );
    assert!(took <= Duration::from_secs(10), "SPEC §9: reconnect ≤ 10 s");
}

#[tokio::test(flavor = "multi_thread")]
async fn poll_tallies_reach_live_devices_including_the_voter() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 101, "polls").await;
    let acct = a["account_id"].as_str().unwrap();
    let b = enrol(&s, auth::InviteKind::Device, Some(acct), 102, "").await;
    let mut voter = Device::new(&a, 101);
    let mut reader = Device::new(&b, 102);
    voter.connect(&s).await;
    voter.drain(Q).await;
    reader.connect(&s).await;
    reader.drain(Q).await;
    let account = format!("account:{acct}");
    let space = voter.scope("space:");
    let channel = voter.store.confirmed().find(|o| o.kind == "channel.create").unwrap().entity_id.clone().unwrap();
    let member = new_id(1, [103; 10]);
    voter.create("member.create", &account, &member, json!({"name":"Voter"})).await;
    voter.drain(Q).await;
    let poll = json!({"options":[{"id":"a","text":"Soup"},{"id":"b","text":"Rice"}]});
    for (kind, scope, payload) in [
        ("message.send", &space, json!({"channel_id":channel,"authors":[member],"text":"Dinner?","poll":poll})),
        ("post.create", &account, json!({"kind":"note","authors":[member],"text":"Dinner?","poll":poll})),
    ] {
        let id = new_id(2, rand::random());
        voter.create(kind, scope, &id, payload).await;
        voter.drain(Q).await;
        reader.drain(Q).await;
        voter.create("poll.vote", &account, &id, json!({"member_id":member,"choices":["a"]})).await;
        voter.drain(Q).await;
        reader.drain(Q).await;
        for device in [&voter, &reader] {
            let projection = model::project(device.store.confirmed());
            assert_eq!(
                projection.row("poll_tally", &id).map(|r| &r.fields["voters"]),
                Some(&json!(1)),
                "live {kind} tally, without reconnect/pull"
            );
        }
    }
}

/// The next `ack` frame, feeding everything before it to the engine (which is what records a
/// held op, so a second pump can send it again once its time has come).
async fn next_ack(device: &mut Device) -> Frame {
    next_ack_fed(device, true).await
}

/// [`next_ack`]; `feed_ack: false` keeps the ack itself from the engine: the answer of a batch
/// pushed by hand, which the engine never had in flight and so takes nothing from (r17).
async fn next_ack_fed(device: &mut Device, feed_ack: bool) -> Frame {
    loop {
        let next = {
            let ws = device.ws.as_mut().unwrap();
            tokio::time::timeout(Duration::from_secs(10), ws.next()).await
        };
        let Ok(Some(Ok(Message::Text(text)))) = next else { panic!("no ack arrived") };
        let frame: Frame = serde_json::from_str(&text).unwrap();
        let ack = matches!(frame, Frame::Ack { .. }).then(|| frame.clone());
        if ack.is_some() && !feed_ack {
            return frame;
        }
        let out = device.engine.on_frame(&mut device.store, frame);
        device.send(out).await;
        if let Some(ack) = ack {
            return ack;
        }
    }
}

/// A dependent of an op the same batch answers `later` is answered `later` too: the parent is not
/// stored yet, so judging the child now would refuse it for good and the client would drop it
/// while the parent is accepted after the hold (installed clients still batch them this way).
#[tokio::test(flavor = "multi_thread")]
async fn a_dependent_of_a_held_op_is_held_in_the_same_batch() {
    let s = start().await;
    let owner = enrol(&s, auth::InviteKind::System, None, 211, "blobby").await;
    let account = owner["account_id"].as_str().unwrap().to_string();
    let device_e = enrol(&s, auth::InviteKind::Device, Some(&account), 212, "").await;
    let mut phone = Device::new(&owner, 211);
    let mut device = Device::new(&device_e, 212);
    phone.connect(&s).await;
    phone.drain(Q).await;
    device.connect(&s).await;
    device.drain(Q).await;
    let space = phone.scope("space:");
    let channel = phone.store.confirmed().find(|o| o.kind == "channel.create").unwrap().entity_id.clone().unwrap();

    // A file another account stored: naming it is held (`blob_pending`) until this account has
    // uploaded the same bytes itself. Deterministic, needs no permission, and no real wait.
    let stranger = enrol(&s, auth::InviteKind::Person, None, 214, "stranger").await;
    let blob = b"a file another account uploaded";
    let hash = format!("{:x}", Sha256::digest(blob));
    let upload = |token: String, hash: String| {
        let url = format!("http://{}/api/v1/blobs/{hash}", s.base);
        let bytes = blob.to_vec();
        async move {
            reqwest::Client::new()
                .put(url)
                .bearer_auth(token)
                .header("content-range", format!("bytes 0-{}/{}", bytes.len() - 1, bytes.len()))
                .body(bytes)
                .send()
                .await
                .unwrap()
                .status()
        }
    };
    assert!(
        upload(stranger["session"].as_str().unwrap().to_string(), hash.clone()).await.is_success(),
        "the stranger uploads it"
    );
    let held_attachment = new_id(3, [213; 10]);
    let held_file = device.queue(
        "attachment.create",
        &space,
        &held_attachment,
        json!({"blob_hash": hash, "name": "from the stranger"}),
    );
    let held_message = device.queue(
        "message.send",
        &space,
        &new_id(4, [213; 10]),
        json!({"channel_id":channel,"text":"with a file","attachments":[held_attachment]}),
    );
    let unrelated = device.queue(
        "member.create",
        &format!("account:{account}"),
        &new_id(5, [213; 10]),
        json!({"name": "Unrelated"}),
    );
    // An installed client sends a dependent in the same batch as the op that creates what it names;
    // this build's engine deliberately never does (6b4e1be3, P-3), so the batch is built by hand.
    // The server's in-batch hold is what is under test here, not the client's ordering.
    let ops: Vec<Op> =
        [&held_file, &held_message, &unrelated].iter().map(|id| device.store.ops[*id].op().clone()).collect();
    device.send(vec![Frame::Push { batch: "installed-client".into(), ops, restore: false }]).await;
    // the engine never had this batch in flight: its answer settles nothing there (r17), so it is
    // read, not fed; the engine's own flights carry the ops after the hold
    let ack = next_ack_fed(&mut device, false).await;
    let results = match &ack {
        Frame::Ack { results, .. } => results.clone(),
        _ => unreachable!(),
    };
    let result = |id: &str| results.iter().find(|r| r.id == id).expect("one result per op").clone();
    for id in [&held_file, &held_message] {
        let error = result(id).error.expect("a dependent of a held op is held, not refused");
        assert!(error.retry, "it is retryable: {error:?}");
        assert_eq!(error.code, "blob_pending", "the same code as the op it depends on: {error:?}");
        assert!(error.retry_after_ms.is_some_and(|ms| ms > 0), "with the same wait: {error:?}");
    }
    assert!(result(&unrelated).seq.is_some(), "an unrelated op in the batch is accepted at once");
    assert!(result(&unrelated).error.is_none());
    // Nothing was stored for the held pair.
    {
        let conn = s.state.db.read(chorus_server::metrics::Class::Other);
        for id in [&held_file, &held_message] {
            let stored: bool =
                conn.query_row("SELECT EXISTS(SELECT 1 FROM op WHERE id=?1)", [id], |r| r.get(0)).unwrap();
            assert!(!stored, "a held op is not stored");
        }
        let stored: bool =
            conn.query_row("SELECT EXISTS(SELECT 1 FROM op WHERE id=?1)", [&unrelated], |r| r.get(0)).unwrap();
        assert!(stored, "the unrelated op was accepted");
    }
    // Upload the same bytes as this device, then the engine sends the two ops from its outbox
    // (they are still pending there): accepted.
    assert!(upload(device.token.clone(), hash.clone()).await.is_success(), "the device proves it holds the file");
    device.engine.now = chorus_server::now_ms() + 31_000;
    let again = device.engine.pump(&device.store);
    device.send(again).await;
    // This build's engine sends the attachment first and the message after its ack (it never batches
    // a dependent with its creator), so wait for a result for each rather than for one batch.
    let mut answered: Vec<(String, Option<i64>)> = Vec::new();
    while answered.len() < 2 {
        if let Frame::Ack { results, .. } = next_ack(&mut device).await {
            for r in results {
                if r.id == held_file || r.id == held_message {
                    answered.push((r.id, r.seq));
                }
            }
        }
    }
    for id in [&held_file, &held_message] {
        let seq = answered.iter().find(|(i, _)| i == id).map(|(_, s)| *s).expect("sent again");
        assert!(seq.is_some(), "{id} is stored after the hold");
    }
    {
        let conn = s.state.db.read(chorus_server::metrics::Class::Other);
        for id in [&held_file, &held_message] {
            let stored: bool =
                conn.query_row("SELECT EXISTS(SELECT 1 FROM op WHERE id=?1)", [id], |r| r.get(0)).unwrap();
            assert!(stored, "the op is stored after the hold");
        }
    }
}

/// A blob another account stored: naming it from this account is held `blob_pending` until this
/// account uploads the same bytes itself (deterministic, no real wait).
async fn stranger_blob(s: &Server, seed: u8, handle: &str, blob: &'static [u8]) -> String {
    let stranger = enrol(s, auth::InviteKind::Person, None, seed, handle).await;
    let hash = format!("{:x}", Sha256::digest(blob));
    assert!(upload(s, stranger["session"].as_str().unwrap(), &hash, blob).await, "the stranger stores the bytes");
    hash
}

async fn upload(s: &Server, token: &str, hash: &str, blob: &'static [u8]) -> bool {
    reqwest::Client::new()
        .put(format!("http://{}/api/v1/blobs/{hash}", s.base))
        .bearer_auth(token)
        .header("content-range", format!("bytes 0-{}/{}", blob.len() - 1, blob.len()))
        .body(blob.to_vec())
        .send()
        .await
        .unwrap()
        .status()
        .is_success()
}

/// The system's own internal space: its scope string and the id of its first channel (`#general`).
fn internal_space(device: &Device) -> (String, String) {
    let scope = device.scope("space:");
    let channel = device
        .store
        .confirmed()
        .find(|o| o.kind == "channel.create")
        .and_then(|o| o.entity_id.clone())
        .expect("the internal space's #general");
    (scope, channel)
}

fn acks(ack: Frame) -> Vec<chorus_core::sync::AckResult> {
    match ack {
        Frame::Ack { results, .. } => results,
        other => panic!("expected an ack, got {other:?}"),
    }
}

/// Pump once, then take acks until every id in `ids` has a sequence: this build's engine sends a
/// dependent only on the ack of the op that creates what it names (P-3), so a chain of three takes
/// three round trips, not one batch.
async fn settle_chain(device: &mut Device, ids: &[&String]) -> Vec<chorus_core::sync::AckResult> {
    device.flush().await;
    let mut answered: Vec<chorus_core::sync::AckResult> = Vec::new();
    while !ids.iter().all(|id| answered.iter().any(|r| &r.id == *id && r.seq.is_some())) {
        for r in acks(next_ack(device).await) {
            answered.push(r);
        }
    }
    answered
}

/// `reg_id3c_reply_to_own_uploading_message` (ACCESS §3.1, §7; R3-2): an honest device replying to
/// its own message whose upload has not landed yet. This build's engine sends the attachment alone
/// and holds the message and the reply behind it (`engine.waiting()`), never refused and never
/// batched with the op they name; a client that pushes all three in one batch (installed clients
/// do) gets the dependents held by the server the same way. Once the bytes are uploaded the chain
/// is accepted in order.
#[tokio::test(flavor = "multi_thread")]
async fn reg_id3c_reply_to_own_uploading_message() {
    let s = start().await;
    let owner = enrol(&s, auth::InviteKind::System, None, 231, "uploads").await;
    let mut phone = Device::new(&owner, 231);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let (space, channel) = internal_space(&phone);
    let blob: &'static [u8] = b"a file another account uploaded, and this one replied to";
    let hash = stranger_blob(&s, 232, "stranger1", blob).await;

    let attachment = new_id(1, [201; 10]);
    let message = new_id(2, [202; 10]);
    phone.disconnect();
    let file = phone.queue("attachment.create", &space, &attachment, json!({"blob_hash": hash, "name": "x.png"}));
    let send = phone.queue(
        "message.send",
        &space,
        &message,
        json!({"channel_id": channel, "text": "with a file", "attachments": [attachment]}),
    );
    let reply = phone.queue(
        "message.send",
        &space,
        &new_id(3, [203; 10]),
        json!({"channel_id": channel, "text": "about it", "reply_to": message}),
    );
    phone.connect(&s).await;
    let first = acks(next_ack(&mut phone).await);
    assert_eq!(first.len(), 1, "the attachment alone: a dependent never rides with what it names");
    assert_eq!(first[0].id, file);
    let held_error = first[0].error.as_ref().unwrap_or_else(|| panic!("held, not accepted: {:?}", first[0]));
    assert!(held_error.retry, "{held_error:?}");
    assert_eq!(held_error.code, "blob_pending", "the hold of the op it depends on: {held_error:?}");
    assert!(first[0].seq.is_none(), "nothing is stored while the upload is missing");
    assert_eq!(phone.engine.waiting(), 2, "the message and the reply wait their turn, not in Sync issues");
    assert!(phone.store.rejected.is_empty(), "a hold is not a Sync issue");
    assert_eq!(
        phone.store.parent_state(&reply),
        ParentState::Pending,
        "its own message is still on this device's way, so the reply waits uncapped"
    );

    // An installed client that pushes the three in one batch: the server holds the dependents with
    // the same code instead of judging them against a log whose parent it has not stored.
    let raw_attachment = new_id(11, [204; 10]);
    let raw_message = new_id(12, [205; 10]);
    let raw_reply = new_id(13, [206; 10]);
    let ops = vec![
        phone.op("attachment.create", &space, &raw_attachment, json!({"blob_hash": hash, "name": "y.png"})),
        phone.op(
            "message.send",
            &space,
            &raw_message,
            json!({"channel_id": channel, "text": "with a file", "attachments": [raw_attachment]}),
        ),
        phone.op(
            "message.send",
            &space,
            &raw_reply,
            json!({"channel_id": channel, "text": "about it", "reply_to": raw_message}),
        ),
    ];
    let pushed = phone.push_raw(ops).await;
    assert_eq!(pushed.len(), 3);
    for result in &pushed {
        let error = result.error.as_ref().unwrap_or_else(|| panic!("held, not accepted: {result:?}"));
        assert!(error.retry, "{error:?}");
        assert_eq!(error.code, "blob_pending", "the hold of the op it depends on: {error:?}");
        assert!(result.seq.is_none(), "nothing is stored while the upload is missing");
    }

    assert!(upload(&s, &phone.token, &hash, blob).await, "the device proves it holds the file");
    phone.engine.now = chorus_server::now_ms() + 31_000;
    let stored = settle_chain(&mut phone, &[&file, &send, &reply]).await;
    for id in [&file, &send, &reply] {
        let result = stored.iter().find(|r| &r.id == id).expect("sent again");
        assert!(result.seq.is_some(), "{id} is stored once the upload lands: {result:?}");
    }
    phone.drain(Q).await;
    assert!(phone.store.rejected.is_empty(), "{:?}", phone.store.rejected);
}

/// A reply and a forward written offline to a message that the server lost (it was restored from an older backup): they
/// wait until the device has put the message back, then land. Nothing goes to Sync issues.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_waits_for_a_message_the_restored_server_lost() {
    let s = start().await;
    let owner = enrol(&s, auth::InviteKind::System, None, 233, "lostandfound").await;
    let mut phone = Device::new(&owner, 233);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let (space, channel) = internal_space(&phone);
    let message = new_id(1, [211; 10]);
    let send = phone
        .create(
            "message.send",
            &space,
            &message,
            json!({"channel_id": channel, "text": "before the backup was put back"}),
        )
        .await;
    phone.drain(Q).await;
    assert!(phone.store.confirmed().any(|o| o.id == send));
    phone.disconnect();
    let answers =
        [("message.send", "reply_to", 212), ("message.forward", "forward_of_id", 213)].map(|(kind, key, n)| {
            let mut payload = json!({"channel_id": channel, "text": "about it"});
            payload[key] = json!(message);
            phone.queue(kind, &space, &new_id(2, [n; 10]), payload)
        });
    {
        let mut conn = s.state.db.lock().unwrap();
        assert_eq!(conn.execute("DELETE FROM op WHERE id = ?1", [&send]).unwrap(), 1);
        chorus_server::project::rebuild(&mut conn).unwrap();
        chorus_server::reconcile::start(&conn, chorus_server::now_ms()).unwrap();
    }
    phone.store.demote_for_restore(&space);
    phone.connect(&s).await;
    phone.drain(Q).await;
    assert!(phone.store.rejected.is_empty(), "{:?}", phone.store.rejected);
    assert!(phone.store.restoring.is_empty(), "every restore copy was answered");
    for id in &answers {
        assert!(phone.store.confirmed().any(|o| o.id == *id), "stored after the message it names");
    }
}

/// `reg_id3c_thread_and_reply_on_slow_mode_message` (ACCESS §3.1, §7; R3-2): a member's message is
/// held by slow mode (D-076), and the thread started on it plus the reply inside that thread are
/// held the same way in the same batch instead of being refused for naming a channel the log does
/// not have yet. Once the wait is over the whole chain lands in order.
#[tokio::test(flavor = "multi_thread")]
async fn reg_id3c_thread_and_reply_on_slow_mode_message() {
    let s = start().await;
    let sys = enrol(&s, auth::InviteKind::System, None, 241, "stars").await;
    let friend = enrol(&s, auth::InviteKind::Person, None, 242, "alex").await;
    let mut phone = Device::new(&sys, 241);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let mut laptop = Device::new(&friend, 242);
    laptop.connect(&s).await;
    laptop.drain(Q).await;
    let alex = friend["account_id"].as_str().unwrap().to_string();
    // A person may be brought into a shared space only once the two accounts follow each other.
    let http = reqwest::Client::new();
    let follow: Value = http
        .post(format!("http://{}/api/v1/follows", s.base))
        .bearer_auth(friend["session"].as_str().unwrap())
        .json(&json!({"target": "stars"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    phone.drain(Q).await;
    let account_scope = format!("account:{}", sys["account_id"].as_str().unwrap());
    phone.create("follow.accept", &account_scope, follow["id"].as_str().unwrap(), json!({})).await;
    phone.drain(Q).await;
    let club: Value = http
        .post(format!("http://{}/api/v1/spaces", s.base))
        .bearer_auth(sys["session"].as_str().unwrap())
        .json(&json!({"kind": "shared", "name": "Club", "accounts": [alex]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let club_id = club["id"].as_str().unwrap_or_else(|| panic!("space created: {club}")).to_string();
    phone.drain(Q).await;
    laptop.drain(Q).await;
    let club_scope = format!("space:{club_id}");
    let general = model::project(laptop.store.confirmed()).rows["channel"]
        .iter()
        .find(|(_, r)| {
            r.fields["space_id"] == club_id && r.fields.get("name").and_then(Value::as_str) == Some("general")
        })
        .map(|(id, _)| id.clone())
        .expect("the friend sees #general");
    // The owner sets slow mode: the member's next message is held, not refused.
    phone.create("channel.set", &club_scope, &general, json!({"settings": {"slow_mode_s": 1}})).await;
    phone.drain(Q).await;
    laptop.drain(Q).await;

    // Slow mode counts the account's last message in the channel, so the member says one thing
    // first; the next batch is then held until the second is over.
    let first = new_id(1, [210; 10]);
    laptop.create("message.send", &club_scope, &first, json!({"channel_id": general, "text": "hello"})).await;
    laptop.drain(Q).await;
    assert!(
        laptop.store.confirmed().any(|o| o.entity_id.as_deref() == Some(first.as_str())),
        "the first message is accepted"
    );

    let message = new_id(2, [211; 10]);
    let thread = new_id(3, [212; 10]);
    laptop.disconnect();
    let send = laptop.queue("message.send", &club_scope, &message, json!({"channel_id": general, "text": "second"}));
    let start = laptop.queue(
        "channel.create",
        &club_scope,
        &thread,
        json!({"space_id": club_id, "kind": "thread", "name": "about it", "parent_message_id": message}),
    );
    let reply = laptop.queue(
        "message.send",
        &club_scope,
        &new_id(4, [213; 10]),
        json!({"channel_id": thread, "text": "in the thread", "reply_to": message}),
    );
    laptop.connect(&s).await;
    let first = acks(next_ack(&mut laptop).await);
    assert_eq!(first.len(), 1, "the message alone: a dependent never rides with what it names");
    assert_eq!(first[0].id, send);
    let held_error = first[0].error.as_ref().unwrap_or_else(|| panic!("held, not accepted: {:?}", first[0]));
    assert!(held_error.retry, "{held_error:?}");
    assert_eq!(held_error.code, "slow_mode", "{held_error:?}");
    assert!(first[0].seq.is_none());
    assert_eq!(laptop.engine.waiting(), 2, "the thread and the reply wait behind the message, not refused");
    assert!(laptop.store.rejected.is_empty(), "the thread and its reply wait, not fail");
    assert_eq!(
        laptop.store.parent_state(&reply),
        ParentState::Pending,
        "the message and the thread are its own, still on their way"
    );

    // The same three ops as one batch, the way an installed client sends them, are covered below
    // once this chain is settled: the server holds the thread and the reply with the message's own
    // code instead of refusing them.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    laptop.engine.now = chorus_server::now_ms() + 31_000;
    let stored = settle_chain(&mut laptop, &[&send, &start, &reply]).await;
    for id in [&send, &start, &reply] {
        let result = stored.iter().find(|r| &r.id == id).expect("sent again");
        assert!(result.seq.is_some(), "{id} is stored once the wait is over: {result:?}");
    }
    laptop.drain(Q).await;
    assert!(laptop.store.rejected.is_empty(), "{:?}", laptop.store.rejected);

    // The same batch, built by hand: the server's own hold for a client that sends the dependents
    // with the message. A long slow mode makes the hold deterministic (the account's last stored
    // message in #general is `send` now).
    phone.create("channel.set", &club_scope, &general, json!({"settings": {"slow_mode_s": 600}})).await;
    phone.drain(Q).await;
    let raw_message = new_id(11, [214; 10]);
    let raw_thread = new_id(12, [215; 10]);
    let raw_reply = new_id(13, [216; 10]);
    let ops = vec![
        laptop.op("message.send", &club_scope, &raw_message, json!({"channel_id": general, "text": "third"})),
        laptop.op(
            "channel.create",
            &club_scope,
            &raw_thread,
            json!({"space_id": club_id, "kind": "thread", "name": "raw", "parent_message_id": raw_message}),
        ),
        laptop.op(
            "message.send",
            &club_scope,
            &raw_reply,
            json!({"channel_id": raw_thread, "text": "inside", "reply_to": raw_message}),
        ),
    ];
    let pushed = laptop.push_raw(ops).await;
    assert_eq!(pushed.len(), 3);
    for result in &pushed {
        let error = result.error.as_ref().unwrap_or_else(|| panic!("held, not refused: {result:?}"));
        assert!(error.retry, "{error:?}");
        assert_eq!(error.code, "slow_mode", "{error:?}");
        assert!(result.seq.is_none());
    }
    laptop.drain(Q).await;
}

/// `reg_id3c_transitive_hold_3op` (ACCESS §3.1, §7; R3-2): one offline batch `[attachment, M1, T1,
/// M3]` whose `M1` upload is missing. `M3` writes into the thread `T1` the same batch holds; without
/// the transitive propagation the server judges it against a log with no such channel and drops it
/// into *Sync issues* for good. Covers the single-batch offline push and the >30 s retry while `M1`
/// is still uploading.
#[tokio::test(flavor = "multi_thread")]
async fn reg_id3c_transitive_hold_3op() {
    let s = start().await;
    let owner = enrol(&s, auth::InviteKind::System, None, 251, "chain").await;
    let mut phone = Device::new(&owner, 251);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let (space, channel) = internal_space(&phone);
    let space_id = space.strip_prefix("space:").unwrap().to_string();
    let blob: &'static [u8] = b"three ops deep, all waiting on one upload";
    let hash = stranger_blob(&s, 252, "stranger3", blob).await;

    let attachment = new_id(1, [221; 10]);
    let message = new_id(2, [222; 10]);
    let thread = new_id(3, [223; 10]);
    let inner = new_id(4, [224; 10]);
    phone.disconnect();
    let file = phone.queue("attachment.create", &space, &attachment, json!({"blob_hash": hash, "name": "a.png"}));
    let send = phone.queue(
        "message.send",
        &space,
        &message,
        json!({"channel_id": channel, "text": "the parent", "attachments": [attachment]}),
    );
    let start = phone.queue(
        "channel.create",
        &space,
        &thread,
        json!({"space_id": space_id, "kind": "thread", "name": "about it", "parent_message_id": message}),
    );
    let reply = phone.queue("message.send", &space, &inner, json!({"channel_id": thread, "text": "in the thread"}));
    phone.connect(&s).await;
    let first = acks(next_ack(&mut phone).await);
    assert_eq!(first.len(), 1, "the attachment alone: a dependent never rides with what it names");
    assert_eq!(first[0].id, file);
    let error = first[0].error.as_ref().unwrap_or_else(|| panic!("held, not refused: {:?}", first[0]));
    assert_eq!(error.code, "blob_pending", "{error:?}");
    assert!(error.retry && first[0].seq.is_none(), "{:?}", first[0]);
    assert_eq!(phone.engine.waiting(), 3, "the message, the thread and M3 wait their turn");
    assert!(phone.store.rejected.is_empty(), "M3 is not dropped for naming an unlanded thread");

    // The retry after the hold, with the upload still missing: the attachment is held again and the
    // chain behind it still waits.
    phone.engine.now = chorus_server::now_ms() + 31_000;
    phone.flush().await;
    let again = acks(next_ack(&mut phone).await);
    assert_eq!(again.len(), 1, "the attachment alone again");
    let error = again[0].error.as_ref().unwrap_or_else(|| panic!("held, not refused: {:?}", again[0]));
    assert_eq!(error.code, "blob_pending", "{error:?}");
    assert!(error.retry && again[0].seq.is_none(), "{:?}", again[0]);
    assert!(phone.store.rejected.is_empty(), "{:?}", phone.store.rejected);

    // The same four ops in one batch, the way an installed client pushes them: the server holds the
    // dependents transitively (M3 names the thread T1 the same batch held) instead of dropping M3.
    let raw_file = new_id(11, [225; 10]);
    let raw_message = new_id(12, [226; 10]);
    let raw_thread = new_id(13, [227; 10]);
    let raw_inner = new_id(14, [228; 10]);
    let ops = vec![
        phone.op("attachment.create", &space, &raw_file, json!({"blob_hash": hash, "name": "b.png"})),
        phone.op(
            "message.send",
            &space,
            &raw_message,
            json!({"channel_id": channel, "text": "the parent", "attachments": [raw_file]}),
        ),
        phone.op(
            "channel.create",
            &space,
            &raw_thread,
            json!({"space_id": space_id, "kind": "thread", "name": "about it", "parent_message_id": raw_message}),
        ),
        phone.op("message.send", &space, &raw_inner, json!({"channel_id": raw_thread, "text": "in the thread"})),
    ];
    let pushed = phone.push_raw(ops).await;
    assert_eq!(pushed.len(), 4);
    for result in &pushed {
        let error = result.error.as_ref().unwrap_or_else(|| panic!("held, not refused: {result:?}"));
        assert_eq!(error.code, "blob_pending", "{error:?}");
        assert!(error.retry && result.seq.is_none(), "{result:?}");
    }

    // Now the bytes land: attachment, message, thread and the message inside it all accepted.
    assert!(upload(&s, &phone.token, &hash, blob).await);
    phone.engine.now = chorus_server::now_ms() + 62_000;
    let stored = settle_chain(&mut phone, &[&file, &send, &start, &reply]).await;
    for id in [&file, &send, &start, &reply] {
        let result = stored.iter().find(|r| &r.id == id).expect("sent again");
        assert!(result.seq.is_some(), "{id} is stored after the upload: {result:?}");
    }
    phone.drain(Q).await;
    let channel_of: String = s
        .state
        .db
        .lock()
        .unwrap()
        .query_row("SELECT channel_id FROM message WHERE id=?1", [&inner], |r| r.get(0))
        .unwrap();
    assert_eq!(channel_of, thread, "M3 landed in the thread the same batch held");
}

/// `reg_id3c_multi_dep_confirmed_plus_pending_or_unknown` (ACCESS §3.1, §7; R3-2): an op with
/// several dependencies takes the strictest state. One confirmed parent plus one still uploading
/// reads `Pending` (never `Confirmed`, which would send it to *Sync issues* at once); a dependency
/// this device has never had reads `Unknown`, whose hold is bounded by the retry cap.
#[tokio::test(flavor = "multi_thread")]
async fn reg_id3c_multi_dep_confirmed_plus_pending_or_unknown() {
    let s = start().await;
    let owner = enrol(&s, auth::InviteKind::System, None, 201, "lattice").await;
    let account = owner["account_id"].as_str().unwrap().to_string();
    let mut phone = Device::new(&owner, 261);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let (space, channel) = internal_space(&phone);
    let account_scope = format!("account:{account}");

    // A confirmed parent (on the server and in this device's store).
    let known = new_id(1, [231; 10]);
    phone.create("message.send", &space, &known, json!({"channel_id": channel, "text": "the known one"})).await;
    phone.drain(Q).await;
    // ... plus one still uploading: the forward names both.
    let blob: &'static [u8] = b"a forward waiting on one of two parents";
    let hash = stranger_blob(&s, 202, "stranger4", blob).await;
    let attachment = new_id(2, [232; 10]);
    let uploading = new_id(3, [233; 10]);
    phone.disconnect();
    let file = phone.queue("attachment.create", &space, &attachment, json!({"blob_hash": hash, "name": "b.png"}));
    let parent = phone.queue(
        "message.send",
        &space,
        &uploading,
        json!({"channel_id": channel, "text": "the pending one", "attachments": [attachment]}),
    );
    let forward = phone.queue(
        "message.forward",
        &space,
        &new_id(4, [234; 10]),
        json!({"channel_id": channel, "forward_of_id": uploading, "reply_to": known}),
    );
    phone.connect(&s).await;
    let first = acks(next_ack(&mut phone).await);
    assert_eq!(first.len(), 1, "the attachment alone: a dependent never rides with what it names");
    assert_eq!(first[0].id, file);
    let error = first[0].error.as_ref().unwrap_or_else(|| panic!("held, not accepted: {:?}", first[0]));
    assert_eq!(error.code, "blob_pending", "{error:?}");
    assert!(error.retry && first[0].seq.is_none(), "{:?}", first[0]);
    assert_eq!(phone.engine.waiting(), 2, "the message and the forward wait their turn, not in Sync issues");
    assert_eq!(
        phone.store.parent_state(&forward),
        ParentState::Pending,
        "its confirmed parent must not hide the one still uploading"
    );

    // The same three in one push, the way an installed client sends them: the server holds the
    // dependents on the message's own upload.
    let raw_file = new_id(11, [237; 10]);
    let raw_parent = new_id(12, [238; 10]);
    let raw_forward = new_id(13, [239; 10]);
    let ops = vec![
        phone.op("attachment.create", &space, &raw_file, json!({"blob_hash": hash, "name": "c.png"})),
        phone.op(
            "message.send",
            &space,
            &raw_parent,
            json!({"channel_id": channel, "text": "the pending one", "attachments": [raw_file]}),
        ),
        phone.op(
            "message.forward",
            &space,
            &raw_forward,
            json!({"channel_id": channel, "forward_of_id": raw_parent, "reply_to": known}),
        ),
    ];
    let pushed = phone.push_raw(ops).await;
    assert_eq!(pushed.len(), 3);
    for result in &pushed {
        let error = result.error.as_ref().unwrap_or_else(|| panic!("held, not accepted: {result:?}"));
        assert_eq!(error.code, "blob_pending", "{error:?}");
        assert!(error.retry && result.seq.is_none());
    }

    assert!(upload(&s, &phone.token, &hash, blob).await);
    phone.engine.now = chorus_server::now_ms() + 31_000;
    let stored = settle_chain(&mut phone, &[&file, &parent, &forward]).await;
    for id in [&file, &parent, &forward] {
        let result = stored.iter().find(|r| &r.id == id).expect("sent again");
        assert!(result.seq.is_some(), "{id} is stored: {result:?}");
    }
    phone.drain(Q).await;

    // An op whose only dependency this device has never had reads `Unknown`: held, then the
    // retry cap (not a rejection on the first answer) puts it in Sync issues.
    let member = new_id(5, [235; 10]);
    phone.create("member.create", &account_scope, &member, json!({"name": "Voter"})).await;
    phone.drain(Q).await;
    let unseen = new_id(6, [236; 10]);
    let vote = phone.queue("poll.vote", &account_scope, &unseen, json!({"member_id": member, "choices": ["a"]}));
    assert_eq!(phone.store.parent_state(&vote), ParentState::Unknown);
    for attempt in 1..=5 {
        phone.flush().await;
        let results = acks(next_ack(&mut phone).await);
        let result = results.iter().find(|r| r.id == vote).expect("one result");
        let error = result.error.as_ref().expect("still held, not accepted");
        assert_eq!(error.code, "unknown_parent", "attempt {attempt}: {error:?}");
        assert!(error.retry, "attempt {attempt}: {error:?}");
        if attempt < 5 {
            assert!(!phone.store.rejected.contains_key(&vote), "attempt {attempt} is inside the cap");
        }
        phone.engine.now += 31_000;
    }
    assert!(
        phone.store.rejected.contains_key(&vote),
        "after the cap an unknown parent is a Sync issue, not an endless hold"
    );
    phone.drain(Q).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn typing_uses_only_the_socket_and_disconnect_cleans_it_up() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 71, "typing").await;
    let account = a["account_id"].as_str().unwrap();
    let b = enrol(&s, auth::InviteKind::Device, Some(account), 72, "").await;
    let mut phone = Device::new(&a, 71);
    let mut desk = Device::new(&b, 72);
    phone.connect(&s).await;
    phone.drain(Q).await;
    desk.connect(&s).await;
    desk.drain(Q).await;
    let (channel, before): (String, i64) = {
        let c = s.state.db.lock().unwrap();
        (
            c.query_row(
                "SELECT c.id FROM channel c JOIN space s ON s.id=c.space_id WHERE s.owner_account_id=?1",
                [account],
                |r| r.get(0),
            )
            .unwrap(),
            c.query_row("SELECT count(*) FROM op", [], |r| r.get(0)).unwrap(),
        )
    };
    let frame = json!({"t":"typing","channel":channel,"member":null,"audience":"all","state":"start"});
    phone.ws.as_mut().unwrap().send(Message::Text(frame.to_string().into())).await.unwrap();
    let incoming =
        tokio::time::timeout(Duration::from_secs(3), desk.ws.as_mut().unwrap().next()).await.unwrap().unwrap().unwrap();
    let start: Value = serde_json::from_str(incoming.to_text().unwrap()).unwrap();
    assert_eq!(start["t"], "typing");
    assert_eq!(start["account"], account);
    assert_eq!(start["state"], "start");
    let remaining = start["until"].as_i64().unwrap() - chorus_server::now_ms();
    assert!(remaining > 4000 && remaining <= 6000);
    phone.disconnect();
    let incoming =
        tokio::time::timeout(Duration::from_secs(3), desk.ws.as_mut().unwrap().next()).await.unwrap().unwrap().unwrap();
    let stop: Value = serde_json::from_str(incoming.to_text().unwrap()).unwrap();
    assert_eq!(stop["state"], "stop");
    assert_eq!(stop["channel"], channel);
    assert_eq!(
        s.state.db.lock().unwrap().query_row("SELECT count(*) FROM op", [], |r| r.get::<_, i64>(0)).unwrap(),
        before
    );
    desk.disconnect();
    s.state.shutdown();
}

// ─── D-167: a suspended account keeps every offline write ──────────────────────────────────────

fn suspend(s: &Server, account: &str) {
    let conn = s.state.db.write(chorus_server::metrics::Class::Notifier);
    chorus_server::accounts::suspend(&conn, account, "test", chorus_server::now_ms()).unwrap();
}

fn resume(s: &Server, account: &str) {
    let conn = s.state.db.write(chorus_server::metrics::Class::Notifier);
    chorus_server::accounts::resume(&conn, account, chorus_server::now_ms()).unwrap();
}

/// The refusal a client sees is the D-076 "held" ack: the op is not rejected, so an unmodified
/// client keeps it and sends it again later. A pull still works: the device reads as before.
#[tokio::test(flavor = "multi_thread")]
async fn a_suspended_device_is_told_its_push_is_held_but_can_still_pull() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 1, "stars").await;
    let account = a["account_id"].as_str().unwrap().to_string();
    let account_scope = format!("account:{account}");
    let token = a["session"].as_str().unwrap().to_string();
    let device = a["device_id"].as_str().unwrap().to_string();
    suspend(&s, &account);

    let mut ws = signed_socket(&s, &token, &device).await;
    let now = chorus_server::now_ms();
    let op = Op {
        id: new_id(now as u64, rand::random()),
        kind: "pref.set".into(),
        v: 1,
        scope: account_scope.clone(),
        entity_id: Some(account.clone()),
        hlc: HlcClock::new(9).tick(now as u64),
        device_at: now,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({"device": "", "key": "suspended.test", "value": true}),
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    };
    let id = op.id.clone();
    let push = Frame::Push { batch: "b1".into(), ops: vec![op], restore: false };
    ws.send(Message::Text(serde_json::to_string(&push).unwrap().into())).await.unwrap();
    let ack = loop {
        match next_frame(&mut ws).await {
            Some(Frame::Ack { results, .. }) => break results,
            Some(Frame::Error { message, .. }) => panic!("socket error: {message}"),
            Some(_) => {}
            None => panic!("closed before the ack"),
        }
    };
    assert_eq!(ack.len(), 1);
    assert_eq!(ack[0].id, id);
    assert!(ack[0].seq.is_none(), "a held op is not stored");
    let error = ack[0].error.as_ref().expect("the push is refused");
    assert_eq!(error.code, "suspended");
    assert!(error.retry, "the client keeps the op");
    assert_eq!(error.retry_after_ms, Some(chorus_server::accounts::SUSPENDED_RETRY_MS), "held, not a spin");

    // reading is untouched: a pull answers for the account's own scope
    ws.send(Message::Text(serde_json::to_string(&Frame::Pull { scope: account_scope, after: 0 }).unwrap().into()))
        .await
        .unwrap();
    loop {
        match next_frame(&mut ws).await {
            Some(Frame::Caught { .. }) => break,
            Some(Frame::Error { message, .. }) => panic!("pull refused: {message}"),
            Some(_) => {}
            None => panic!("closed during the pull"),
        }
    }
    let stored: i64 = s
        .state
        .db
        .read(chorus_server::metrics::Class::Other)
        .query_row("SELECT count(*) FROM op WHERE id = ?1", [&id], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, 0, "nothing was written for a suspended account");
}

/// The whole point of D-167: a device that wrote while offline keeps those ops across a
/// suspension, does not lose them to a `retry: false` rejection, and syncs them after a resume.
#[tokio::test(flavor = "multi_thread")]
async fn offline_writes_survive_a_suspension_and_sync_after_resume() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 1, "stars").await;
    let account = a["account_id"].as_str().unwrap().to_string();
    let device_id = a["device_id"].as_str().unwrap().to_string();
    let mut phone = Device::new(&a, 1);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let scope = phone.scope("account:");
    phone.disconnect();

    // offline, the device writes
    let member = new_id(chorus_server::now_ms() as u64, [77; 10]);
    let written = phone.create("member.create", &scope, &member, json!({"name": "Kai"})).await;

    // the account is suspended while the device is away, then the device comes back
    suspend(&s, &account);
    phone.connect(&s).await;
    phone.drain(Q).await;
    assert!(phone.store.rejected.is_empty(), "a refused write must not be rejected: {:?}", phone.store.rejected);
    assert!(
        phone.store.ops.contains_key(&written) && phone.store.ops[&written].seq.is_none(),
        "the op is still pending on the device"
    );
    phone.disconnect();

    // resumed, and the app restarted (a new engine over the same store: the hold is in memory)
    resume(&s, &account);
    phone.engine = ClientEngine::new(&device_id);
    phone.connect(&s).await;
    phone.drain(Q).await;
    assert!(phone.store.rejected.is_empty());
    assert!(phone.store.ops[&written].seq.is_some(), "the offline write synced after the resume");
    let stored: i64 = s
        .state
        .db
        .read(chorus_server::metrics::Class::Other)
        .query_row("SELECT count(*) FROM op WHERE id = ?1", [&written], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, 1, "the op is in the server's log");
}

/// D-167 finding 6, with the real client engine and no restart: the order in which a held op and a
/// dependent one are answered around a resume must not lose either. A non-owner member writes a
/// message offline; the account is suspended, the device comes back and the send is held; the
/// operator resumes; the person reacts to that message, which is still held on the device. The
/// reaction reaches the server before its parent and is held there too (`unknown_parent`) instead
/// of being rejected for good — the old answer made the client drop it from its outbox, and the
/// change was gone even though the message arrived thirty seconds later.
#[tokio::test(flavor = "multi_thread")]
async fn a_resume_between_a_held_op_and_a_new_one_loses_neither() {
    let s = start().await;
    let sys = enrol(&s, auth::InviteKind::System, None, 161, "stars").await;
    let friend = enrol(&s, auth::InviteKind::Person, None, 162, "alex").await;
    let friend_id = friend["account_id"].as_str().unwrap().to_string();
    let mut phone = Device::new(&friend, 162);
    let mut owner = Device::new(&sys, 161);
    phone.connect(&s).await;
    phone.drain(Q).await;
    owner.connect(&s).await;
    owner.drain(Q).await;
    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{}/api/v1{p}", s.base);
    let tok = |e: &Value| e["session"].as_str().unwrap().to_string();
    let acct = phone.scope("account:");
    let owner_acct = owner.scope("account:");
    // a shared space needs the two accounts connected first (spaces.rs check_invitees)
    let f: Value = http
        .post(url("/follows"))
        .bearer_auth(tok(&friend))
        .json(&json!({"target": "stars"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    owner.drain(Q).await;
    owner.create("follow.accept", &owner_acct, f["id"].as_str().unwrap(), json!({})).await;
    owner.drain(Q).await;
    phone.drain(Q).await;
    let club_res = http
        .post(url("/spaces"))
        .bearer_auth(tok(&sys))
        .json(&json!({"kind": "shared", "name": "Club", "accounts": [friend_id]}))
        .send()
        .await
        .unwrap();
    let status = club_res.status();
    let club: Value = club_res.json().await.unwrap();
    assert!(club["id"].is_string(), "space creation: {status} {club}");
    let scope = format!("space:{}", club["id"].as_str().unwrap());
    let channel: String = {
        let c = s.state.db.lock().unwrap();
        c.query_row(
            "SELECT id FROM channel WHERE space_id = ?1 AND kind = 'text'",
            [&club["id"].as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap()
    };
    phone.drain(Q).await;
    owner.drain(Q).await;
    let kai = new_id(5, [161; 10]);
    phone.create("member.create", &acct, &kai, json!({"name": "Kai"})).await;
    phone.drain(Q).await;
    owner.drain(Q).await;

    // a day offline: the message is written, and the account is suspended meanwhile
    phone.disconnect();
    let msg = new_id(6, [162; 10]);
    let written = phone.queue(
        "message.send",
        &scope,
        &msg,
        json!({"channel_id": channel, "authors": [kai], "text": "hello", "entities": []}),
    );
    suspend(&s, &friend_id);
    phone.connect(&s).await;
    phone.drain(Q).await;
    assert!(phone.store.rejected.is_empty(), "a held write is not rejected: {:?}", phone.store.rejected);
    assert!(phone.store.ops[&written].seq.is_none(), "the send is held, not stored");

    // resumed: the user reacts to the message that is still held on the device
    resume(&s, &friend_id);
    let reaction = phone.queue(
        "reaction.add",
        &scope,
        &msg,
        json!({"target_type": "message", "target_id": msg, "emoji": "💜", "member_id": kai}),
    );
    phone.flush().await;
    phone.drain(Q).await;
    assert!(
        phone.store.rejected.is_empty(),
        "the reaction waits for its message instead of being rejected: {:?}",
        phone.store.rejected
    );
    assert!(phone.store.ops[&reaction].seq.is_none(), "held by the server, still pending");

    // the hold is thirty seconds; when it is over both go out again, the message first
    phone.engine.now += 31_000;
    phone.flush().await;
    phone.drain(Q).await;
    assert!(phone.store.rejected.is_empty(), "nothing was lost: {:?}", phone.store.rejected);
    assert!(phone.store.ops[&written].seq.is_some(), "the offline send synced");
    assert!(phone.store.ops[&reaction].seq.is_some(), "the reaction synced after its message");
    let stored: i64 = s
        .state
        .db
        .read(chorus_server::metrics::Class::Other)
        .query_row("SELECT count(*) FROM op WHERE id IN (?1, ?2)", [&written, &reaction], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, 2, "both are in the server's log");
    owner.disconnect();
    phone.disconnect();
    s.state.shutdown();
}

/// P-3 of the review of `c02ea715` (D-167 finding 6), against the real server: a message and a
/// reaction to it, written together offline, sent into a slow-mode channel by someone who is not
/// the channel's manager. The server answers the send `slow_mode` (`later`) without storing it; if
/// the reaction rode in the same batch it would be judged against a log without its message and
/// refused for good, which is what happened on `c02ea715`. The client sends the send alone, holds
/// the reaction, and both land once the wait is over.
#[tokio::test(flavor = "multi_thread")]
async fn a_send_and_its_reaction_do_not_ride_in_one_batch() {
    let s = start().await;
    let sys = enrol(&s, auth::InviteKind::System, None, 171, "batches").await;
    let friend = enrol(&s, auth::InviteKind::Person, None, 172, "robin").await;
    let friend_id = friend["account_id"].as_str().unwrap().to_string();
    let mut phone = Device::new(&friend, 172);
    let mut owner = Device::new(&sys, 171);
    phone.connect(&s).await;
    phone.drain(Q).await;
    owner.connect(&s).await;
    owner.drain(Q).await;
    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{}/api/v1{p}", s.base);
    let tok = |e: &Value| e["session"].as_str().unwrap().to_string();
    let acct = phone.scope("account:");
    let owner_acct = owner.scope("account:");
    // a shared space: the two accounts must be connected first (spaces.rs check_invitees)
    let f: Value = http
        .post(url("/follows"))
        .bearer_auth(tok(&friend))
        .json(&json!({"target": "batches"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    owner.drain(Q).await;
    owner.create("follow.accept", &owner_acct, f["id"].as_str().unwrap(), json!({})).await;
    owner.drain(Q).await;
    phone.drain(Q).await;
    let club: Value = http
        .post(url("/spaces"))
        .bearer_auth(tok(&sys))
        .json(&json!({"kind": "shared", "name": "Club", "accounts": [friend_id]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let scope = format!("space:{}", club["id"].as_str().unwrap());
    let channel: String = {
        let c = s.state.db.lock().unwrap();
        c.query_row(
            "SELECT id FROM channel WHERE space_id = ?1 AND kind = 'text'",
            [&club["id"].as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap()
    };
    phone.drain(Q).await;
    owner.drain(Q).await;
    let kai = new_id(5, [172; 10]);
    phone.create("member.create", &acct, &kai, json!({"name": "Robin"})).await;
    phone.drain(Q).await;
    owner.drain(Q).await;
    // one message a minute here (the owner may manage it, so only the friend waits)
    owner.create("channel.set", &scope, &channel, json!({"settings": {"slow_mode_s": 1}})).await;
    owner.drain(Q).await;
    phone.drain(Q).await;
    let first = new_id(6, [175; 10]);
    phone
        .create(
            "message.send",
            &scope,
            &first,
            json!({"channel_id": channel, "authors": [kai], "text": "one", "entities": []}),
        )
        .await;
    phone.drain(Q).await;
    assert!(phone.store.rejected.is_empty(), "{:?}", phone.store.rejected);

    // offline, the second message and a reaction to it
    phone.disconnect();
    let msg = new_id(7, [176; 10]);
    let sent = phone.queue(
        "message.send",
        &scope,
        &msg,
        json!({"channel_id": channel, "authors": [kai], "text": "two", "entities": []}),
    );
    let react = phone.queue(
        "reaction.add",
        &scope,
        &msg,
        json!({"target_type": "message", "target_id": msg, "emoji": "💜", "member_id": kai}),
    );
    phone.connect(&s).await;
    phone.drain(Q).await;
    assert!(phone.store.rejected.is_empty(), "the reaction waits for its message: {:?}", phone.store.rejected);
    assert!(phone.store.ops[&sent].seq.is_none(), "the send is held by slow mode, not stored");

    // the wait is a second here: past it (on the server's clock and the device's), the send
    // goes, then the reaction
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    phone.engine.now += 2_000;
    phone.flush().await;
    phone.drain(Q).await;
    assert!(phone.store.rejected.is_empty(), "nothing was lost: {:?}", phone.store.rejected);
    assert!(phone.store.ops[&sent].seq.is_some(), "the send synced");
    assert!(phone.store.ops[&react].seq.is_some(), "the reaction synced after its message");
    phone.disconnect();
    owner.disconnect();
    s.state.shutdown();
}

/// Every op id of `scope` the account may receive in catch-up, from the server itself.
fn visible_ops(state: &app::AppState, account: &str, scope: &str) -> Vec<String> {
    let conn = state.db.lock().unwrap();
    let mut ids = Vec::new();
    let mut after = 0;
    loop {
        let page = chorus_server::oplog::scope_after(&conn, scope, after, 1000).unwrap();
        let Some(last) = page.last().and_then(|o| o.seq) else { break };
        after = last;
        for o in &page {
            if chorus_server::access::read::op_visible_to(&conn, account, o).unwrap() {
                ids.push(o.id.clone());
            }
        }
    }
    ids.sort();
    ids
}

fn held_in(device: &Device, scope: &str) -> Vec<String> {
    let mut ids: Vec<String> = device.store.confirmed().filter(|o| o.scope == scope).map(|o| o.id.clone()).collect();
    ids.sort();
    ids
}

/// Astra r6 finding 3: "outbox empty" — what tells the operator a device is back after a restore
/// (SYNC §7.3, `reconcile-status`) — counts the restore copies too. A device with the new epoch
/// saved and its restore copies not yet accepted, and no new writes, reconnects: its hello must
/// not say the outbox is empty, and the server must not mark it back until the copies are answered.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_with_restore_copies_pending_is_not_back() {
    let s = start().await;
    let sys = enrol(&s, auth::InviteKind::System, None, 161, "lark").await;
    let device_id = sys["device_id"].as_str().unwrap().to_string();
    let mut phone = Device::new(&sys, 161);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let acct = phone.scope("account:");
    phone.create("member.create", &acct, &new_id(1, [162; 10]), json!({"name": "Wren"})).await;
    phone.create("member.create", &acct, &new_id(1, [163; 10]), json!({"name": "Ash"})).await;
    phone.drain(Q).await;
    assert!(phone.store.confirmed().filter(|o| o.scope == acct).count() >= 2);
    let back = |s: &Server| -> Option<String> {
        let conn = s.state.db.lock().unwrap();
        db::meta(&conn, &format!("reconciled:{device_id}")).unwrap()
    };
    {
        let conn = s.state.db.lock().unwrap();
        chorus_server::reconcile::start(&conn, chorus_server::now_ms()).unwrap();
    }
    // the device has been through a reconcile welcome: its ops are restore copies, none answered
    phone.disconnect();
    phone.store.demote_for_restore(&acct);
    assert!(phone.store.pending(&Default::default(), usize::MAX, false).is_empty(), "no new writes");
    let copies = phone.store.restoring.len();
    assert!(copies >= 2, "restore copies wait to be accepted");

    // it says hello and goes before the welcome is processed (no push leaves)
    let clock = ClockReading { wall: chorus_server::now_ms(), mono: None, boot_id: None };
    let Frame::Hello { outbox, .. } = phone.engine.on_connect(&mut phone.store, clock, &phone.token) else {
        panic!("a hello")
    };
    phone.engine.on_disconnect();
    assert_eq!(outbox, copies, "the hello counts the restore copies");
    phone.connect(&s).await;
    tokio::time::sleep(Q).await;
    phone.disconnect();
    assert_eq!(back(&s), None, "not back while its restore copies are unanswered");

    // the copies are pushed and answered; the next hello is empty and the device is back
    phone.connect(&s).await;
    phone.drain(Q).await;
    assert!(phone.store.restoring.is_empty(), "every restore copy was answered");
    assert_eq!(back(&s), None, "the hello of this connection still counted them");
    phone.disconnect();
    phone.connect(&s).await;
    phone.drain(Q).await;
    assert!(back(&s).is_some(), "back once a hello says nothing is left");
}

/// G3b step 1 (D-164: no behaviour a client can see changes): a reconnecting device that already
/// holds confirmed ops its account may no longer see — one through a view denial, the rest through
/// the history rule after a rejoin — is cleaned up by the existing digest repair of the paged
/// catch-up, at one repair round trip per affected scope, and loses no pending op (unsent or one
/// queued for restore).
#[tokio::test(flavor = "multi_thread")]
async fn a_hidden_confirmed_op_is_evicted_by_the_digest_repair() {
    let s = start().await;
    let sys = enrol(&s, auth::InviteKind::System, None, 151, "stars").await;
    let friend = enrol(&s, auth::InviteKind::Person, None, 152, "alex").await;
    let friend_id = friend["account_id"].as_str().unwrap().to_string();
    let alex: String = {
        let c = s.state.db.lock().unwrap();
        c.query_row("SELECT id FROM member WHERE account_id = ?1 AND deleted_at IS NULL", [&friend_id], |r| r.get(0))
            .unwrap()
    };
    let mut phone = Device::new(&sys, 151);
    let mut laptop = Device::new(&friend, 152);
    phone.connect(&s).await;
    phone.drain(Q).await;
    laptop.connect(&s).await;
    laptop.drain(Q).await;

    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{}/api/v1{p}", s.base);
    let tok = |e: &Value| e["session"].as_str().unwrap().to_string();
    // alex follows stars and stars accepts, so a shared space may name it
    let f: Value = http
        .post(url("/follows"))
        .bearer_auth(tok(&friend))
        .json(&json!({"target": "stars"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    phone.drain(Q).await;
    let acct = phone.scope("account:");
    phone.create("follow.accept", &acct, f["id"].as_str().unwrap(), json!({})).await;
    phone.drain(Q).await;
    let club: Value = http
        .post(url("/spaces"))
        .bearer_auth(tok(&sys))
        .json(&json!({"kind": "shared", "name": "Club", "accounts": [friend_id]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let club_id = club["id"].as_str().unwrap().to_string();
    let scope = format!("space:{club_id}");
    phone.drain(Q).await;
    laptop.drain(Q).await;
    let (open, secret) = (new_id(21, [1; 10]), new_id(21, [2; 10]));
    phone.create("channel.create", &scope, &open, json!({"space_id": club_id, "kind": "text", "name": "open"})).await;
    phone
        .create("channel.create", &scope, &secret, json!({"space_id": club_id, "kind": "text", "name": "secret"}))
        .await;
    let kai = new_id(1, [153; 10]);
    phone.create("member.create", &acct, &kai, json!({"name": "Kai"})).await;
    let say =
        |channel: &str, text: &str| json!({"channel_id": channel, "authors": [kai], "text": text, "entities": []});
    let say_alex =
        |channel: &str, text: &str| json!({"channel_id": channel, "authors": [alex], "text": text, "entities": []});
    let kept = phone.create("message.send", &scope, &new_id(22, [3; 10]), say(&open, "in the open")).await;
    let hidden = phone.create("message.send", &scope, &new_id(22, [4; 10]), say(&secret, "in secret")).await;
    phone.drain(Q).await;
    laptop.drain(Q).await;
    assert!(laptop.store.confirmed().any(|o| o.id == hidden), "the device holds the op that will be hidden");
    assert!(laptop.store.confirmed().any(|o| o.id == kept));

    // The device goes away. It writes one message it has not sent yet, and a view denial hides the
    // other channel from its account while it is offline.
    laptop.disconnect();
    let pending = laptop.queue("message.send", &scope, &new_id(23, [5; 10]), say_alex(&open, "written offline"));
    tokio::time::sleep(Duration::from_millis(5)).await;
    phone
        .create(
            "channel.set_permission",
            &scope,
            &secret,
            json!({"target_type": "account", "target_id": friend_id, "allow": [], "deny": ["view"]}),
        )
        .await;
    phone.drain(Q).await;

    // Reconnect through the paged catch-up: the digest the device holds includes an op it may no
    // longer see, so the existing repair re-pulls the scope and sweeps what the pull did not send.
    laptop.connect(&s).await;
    let counts = laptop.drain_counted(Q * 2).await;
    assert_eq!(laptop.engine.repairs, 1, "one digest check failed: {counts:?}");
    assert_eq!(counts.pulls, 1, "one repair round trip for the affected scope: {counts:?}");
    assert!(counts.caught >= 2, "the catch-up ended for every scope: {counts:?}");
    let visible = visible_ops(&s.state, &friend_id, &scope);
    assert!(!visible.contains(&hidden), "the server no longer offers the hidden message");
    assert_eq!(held_in(&laptop, &scope), visible, "exactly the ops the server says it may see");
    assert!(!laptop.store.confirmed().any(|o| o.id == hidden), "the hidden confirmed op was evicted");
    assert!(laptop.store.confirmed().any(|o| o.id == kept), "the visible one stayed");
    assert!(
        laptop.store.confirmed().any(|o| o.id == pending),
        "the op written offline was pushed, acknowledged and kept"
    );
    assert!(laptop.store.pending(&Default::default(), usize::MAX, false).is_empty());
    {
        let conn = s.state.db.lock().unwrap();
        let expected = chorus_server::access::read::visible_digest_in(&conn, &friend_id, &scope, None).unwrap();
        assert_eq!(laptop.store.digest(&scope), expected, "the device's digest equals the server's");
    }

    // The other way an op the device already holds becomes hidden: messages it was present for are
    // no longer readable once it leaves and rejoins without the `history` permission (D-133). Both
    // leave and join travel in one batch, so the account never loses the scope and no scope-removal
    // reset happens: only the digest repair is left to clean up.
    laptop.disconnect();
    tokio::time::sleep(Duration::from_millis(5)).await;
    phone
        .create(
            "space.set_permission",
            &scope,
            &club_id,
            json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["history"]}),
        )
        .await;
    phone.queue("space.leave", &scope, &club_id, json!({"account_id": friend_id}));
    phone.queue("space.join", &scope, &club_id, json!({"account_id": friend_id}));
    phone.flush().await;
    phone.drain(Q).await;
    laptop.connect(&s).await;
    let counts = laptop.drain_counted(Q * 2).await;
    assert_eq!(laptop.engine.repairs, 2, "one more repair, for the history change: {counts:?}");
    assert_eq!(counts.pulls, 1, "one repair round trip for the second hiding: {counts:?}");
    assert_eq!(counts.scope_removed, 0, "the account never lost the scope, so no reset was used");
    let visible = visible_ops(&s.state, &friend_id, &scope);
    assert!(!visible.contains(&kept), "history hides the message it was present for");
    assert!(visible.contains(&pending), "its own message stays: the sender always keeps its own ops");
    assert_eq!(held_in(&laptop, &scope), visible, "again exactly what the server says it may see");

    // Restore copies survive the same sweep: a device queuing a whole scope back for restore keeps
    // them, and the repair that runs in that scope does not discard them.
    laptop.disconnect();
    laptop.store.demote_for_restore(&scope);
    assert!(laptop.store.pending(&Default::default(), usize::MAX, true).len() > 1, "the scope is queued for restore");
    let copies: Vec<String> = laptop.store.restoring.to_vec();
    tokio::time::sleep(Duration::from_millis(5)).await;
    phone
        .create(
            "channel.set_permission",
            &scope,
            &open,
            json!({"target_type": "account", "target_id": friend_id, "allow": [], "deny": ["view"]}),
        )
        .await;
    phone.drain(Q).await;
    let repairs = laptop.engine.repairs;
    laptop.connect(&s).await;
    let counts = laptop.drain_counted(Q * 2).await;
    // The restore window is closed here, as for a device back late: every copy this account still
    // receives is settled by its stamp all the same (SYNC §1 invariant 2).
    // Astra d547 r2 High 1: a copy of another account's op that this account no longer receives (the
    // phone's `channel.create` of the channel it was just denied) is refused without a stamp, like
    // any unusable id: it never comes back confirmed, so no digest differs and no repair runs. The
    // device keeps it, refused: a copy is never dropped on a refusal that cannot say the server has it.
    let refused: Vec<String> = laptop.store.restoring.iter().map(str::to_string).collect();
    assert_eq!(refused.len(), 1, "only the copy it can no longer receive is refused: {refused:?}");
    let refused = refused[0].clone();
    assert_eq!(laptop.store.ops[&refused].kind, "channel.create");
    assert!(laptop.store.ops[&refused].seq.is_none(), "never confirmed by a stamp it may not have");
    let e = &laptop.store.rejected[&refused];
    // judged as this account's own new channel, which it may not add: what an unused id would get
    assert!(e.code == "forbidden" && !e.retry, "a stamp-free refusal: {e:?}");
    // D-467: nothing is compared while the copies are pending; when the last is answered each scope
    // gets one check. Repairs are the engine's (`ClientEngine::repairs`); every other pull, whatever
    // its cursor, is an ordinary one.
    let new_repairs = laptop.engine.repairs - repairs;
    assert_eq!(new_repairs, 0, "every digest agrees once the copies are answered: {counts:?}");
    assert_eq!(counts.pulls as u64, new_repairs, "every repair pull is one the engine recorded: {counts:?}");
    // Astra r7 #11 / Kimi r8–r10 finding 5, the empty visible scope: the `server` scope holds nothing
    // this account sees (on this test server, nothing at all), so its cursor is zero and its check
    // when the window closed was a pull from zero. It is an ordinary check, not a repair.
    assert!(visible_ops(&s.state, &friend_id, "server").is_empty(), "the server scope shows this account nothing");
    assert_eq!(laptop.store.cursor("server"), 0);
    assert_eq!(counts.zero_checks, vec!["server".to_string()], "one ordinary check from cursor zero: {counts:?}");
    println!(
        "repairs: {new_repairs}, repair pulls: {}, ordinary pulls: {} (from cursor zero: {:?})",
        counts.pulls, counts.checks, counts.zero_checks
    );
    assert!(laptop.store.restoring.iter().all(|id| id == refused), "every other restore copy was re-sent and answered");
    // The sweep keeps what the account may still see, and never silently drops a copy the server
    // does not have: a copy it no longer shows goes only after the server acknowledged it.
    let (mut kept_copies, mut known) = (0, 0);
    {
        let conn = s.state.db.lock().unwrap();
        for id in &copies {
            if laptop.store.ops.contains_key(id) {
                kept_copies += 1;
            } else {
                assert!(
                    chorus_server::oplog::by_id(&conn, id).unwrap().is_some(),
                    "a restore copy was dropped before the server had it: {id}"
                );
                known += 1;
            }
        }
    }
    println!("restore copies: {} kept, {} swept after the server acknowledged them", kept_copies, known);
    let visible = visible_ops(&s.state, &friend_id, &scope);
    for id in [&kept, &hidden] {
        assert!(!visible.contains(id), "both of the other account's messages are hidden now");
    }
    assert_eq!(held_in(&laptop, &scope), visible);
    s.state.shutdown();
}

/// G3b step 2: a device that stops reading is closed at its queue bound, without slowing any other
/// device, and ends complete and in order when it reconnects and catches up.
///
/// The bound here is 96 KiB / 128 ops (the defaults are `[server] sync_queue_bytes = 131072` and
/// `sync_queue_ops = 512`). The device under test sends a real hello and then never reads its socket
/// again, while another device of the same account watches delivery latency. Kernel socket buffers
/// take a while to fill, so the flood is about 1 MB in 8 KiB messages.
#[tokio::test(flavor = "multi_thread")]
async fn a_stalled_device_is_closed_at_its_queue_bound_and_catches_up_in_order() {
    use std::sync::{Arc, Mutex};

    let mut cfg = Config::default();
    cfg.server.metrics = true;
    cfg.server.sync_queue_bytes = 96 * 1024;
    cfg.server.sync_queue_ops = 128;
    // This test is about the queue bound and the catch-up order, not the A5 cooldown: it reconnects
    // the stalled device immediately, which the cooldown would refuse.
    cfg.server.sync_cooldown_ms = 0;
    let s = start_with(cfg).await;
    let sys = enrol(&s, auth::InviteKind::System, None, 161, "stars").await;
    let acct = sys["account_id"].as_str().unwrap().to_string();
    let healthy_e = enrol(&s, auth::InviteKind::Device, Some(&acct), 162, "").await;
    let stalled_e = enrol(&s, auth::InviteKind::Device, Some(&acct), 163, "").await;
    let http = reqwest::Client::new();
    let scrape = |token: String| {
        let http = http.clone();
        let base = s.base.clone();
        async move {
            let text = http
                .get(format!("http://{base}/api/v1/metrics"))
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();
            chorus_server::metrics::parse(&text)
        }
    };
    let admin = sys["session"].as_str().unwrap().to_string();
    let before = scrape(admin.clone()).await;

    let mut sender = Device::new(&sys, 161);
    let mut healthy = Device::new(&healthy_e, 162);
    sender.connect(&s).await;
    sender.drain(Q).await;
    healthy.connect(&s).await;
    healthy.drain(Q).await;
    let space = sender.scope("space:");
    let channel =
        sender.store.confirmed().find(|o| o.kind == "channel.create").and_then(|o| o.entity_id.clone()).unwrap();
    let kai = new_id(1, [164; 10]);
    let acct_scope = sender.scope("account:");
    sender.create("member.create", &acct_scope, &kai, json!({"name": "Kai"})).await;
    sender.drain(Q).await;
    healthy.drain(Q).await;

    // The stalled device: it signs in and reads an initial batch (so its cursors have advanced),
    // then nothing is read from it again while the others keep sending.
    let mut stalled = Device::new(&stalled_e, 163);
    stalled.connect(&s).await;
    stalled.drain(Q).await;
    let stalled_cursor = stalled.store.cursor(&space);
    assert!(stalled_cursor > 0, "the stalled device read a first batch before it stalled");

    let total = 120usize;
    let text = "x".repeat(8 * 1024);
    let sent: Arc<Mutex<std::collections::HashMap<String, std::time::Instant>>> = Default::default();
    let latencies: Arc<Mutex<Vec<f64>>> = Default::default();
    let got: Arc<Mutex<std::collections::HashSet<String>>> = Default::default();
    /// Read whatever is available for up to `budget`, feeding the device's engine and measuring
    /// each delivery of a message we sent.
    async fn read_affordable(
        dev: &mut Device,
        budget: Duration,
        measure: bool,
        sent: &Mutex<std::collections::HashMap<String, std::time::Instant>>,
        latencies: &Mutex<Vec<f64>>,
        got: &Mutex<std::collections::HashSet<String>>,
    ) {
        let until = tokio::time::Instant::now() + budget;
        loop {
            let next = {
                let ws = dev.ws.as_mut().expect("the socket stays open");
                tokio::time::timeout_at(until, ws.next()).await
            };
            let Ok(Some(Ok(msg))) = next else { break };
            let Message::Text(t) = msg else { continue };
            let f: Frame = serde_json::from_str(&t).unwrap();
            if measure && let Frame::Ops { ops, .. } = &f {
                let now = std::time::Instant::now();
                for o in ops {
                    if let Some(t0) = sent.lock().unwrap().get(&o.id) {
                        latencies.lock().unwrap().push((now - *t0).as_secs_f64() * 1000.0);
                        got.lock().unwrap().insert(o.id.clone());
                    }
                }
            }
            let out = dev.engine.on_frame(&mut dev.store, f);
            dev.send(out).await;
        }
    }
    for i in 0..total {
        let id = sender
            .create(
                "message.send",
                &space,
                &new_id(31, [i as u8; 10]),
                json!({"channel_id": channel, "authors": [kai], "text": text, "entities": []}),
            )
            .await;
        sent.lock().unwrap().insert(id, std::time::Instant::now());
        // The sender reads its acks (or its pipeline fills), and the healthy device keeps up.
        read_affordable(&mut sender, Duration::from_millis(5), false, &sent, &latencies, &got).await;
        read_affordable(&mut healthy, Duration::from_millis(20), true, &sent, &latencies, &got).await;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while got.lock().unwrap().len() < total {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the healthy device got {} of {total}",
            got.lock().unwrap().len()
        );
        read_affordable(&mut healthy, Duration::from_millis(200), true, &sent, &latencies, &got).await;
    }
    assert_eq!(got.lock().unwrap().len(), total, "the healthy device received every message");
    let mut lat = latencies.lock().unwrap().clone();
    lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p95 = lat[(lat.len() as f64 * 0.95).ceil() as usize - 1];
    println!(
        "stalled peer: {} deliveries, p50 {:.1} ms, p95 {:.1} ms, max {:.1} ms",
        lat.len(),
        lat[lat.len() / 2],
        p95,
        lat[lat.len() - 1]
    );
    assert!(p95 <= 2000.0, "other devices' delivery must not be slowed by a stalled one: p95 {p95:.1} ms");

    // The bound held: that device was closed for it, and its queue never held much more than it.
    let after = scrape(admin).await;
    let delta = |m: &std::collections::BTreeMap<String, f64>, key: &str| {
        after.get(key).copied().unwrap_or(0.0) - m.get(key).copied().unwrap_or(0.0)
    };
    assert!(delta(&before, "chorus_socket_queue_closed_total") >= 1.0, "the stalled device was closed");
    let high = after.get("chorus_socket_queue_bytes_high_water").copied().unwrap_or(0.0);
    println!("queue high-water {high} bytes (bound {} + one frame admitted alone)", 96 * 1024);
    assert!(
        high <= (96 * 1024 + 16 * 1024) as f64,
        "a socket's queue stayed within its bound (plus the one frame admitted into an empty queue): {high}"
    );
    // The device's socket stalls here (it is simply never read again); the server closes it for
    // its queue bound. Reconnecting *the same replica* settles it: the real client engine catches
    // up through the paged path from the cursor it had, in seq order, and ends with exactly the
    // ops the server says it may see.
    stalled.disconnect();
    let mut back = stalled;
    back.connect(&s).await;
    let mut last: std::collections::HashMap<String, i64> = Default::default();
    loop {
        let next = {
            let ws = back.ws.as_mut().unwrap();
            tokio::time::timeout(Q, ws.next()).await
        };
        let Ok(Some(Ok(Message::Text(t)))) = next else { break };
        let f: Frame = serde_json::from_str(&t).unwrap();
        if let Frame::Ops { scope, ops, to } = &f {
            assert!(*to >= *last.entry(scope.clone()).or_insert(0), "per-scope order is the log's");
            assert!(ops.windows(2).all(|pair| pair[0].seq < pair[1].seq), "ops within a frame ascend");
            *last.get_mut(scope).unwrap() = *to;
        }
        let out = back.engine.on_frame(&mut back.store, f);
        back.send(out).await;
    }
    assert!(back.engine.repairing().is_empty(), "the device is done repairing");
    let first_to = last.get(&space).copied().unwrap_or(0);
    assert!(first_to > stalled_cursor, "the catch-up continued past the cursor it had ({stalled_cursor})");
    let visible = visible_ops(&s.state, &acct, &space);
    assert_eq!(held_in(&back, &space), visible, "complete: exactly the ops the server offers");
    for id in got.lock().unwrap().iter() {
        assert!(back.store.confirmed().any(|o| o.id == *id), "the stalled device caught up on {id}");
    }
    let conn = s.state.db.lock().unwrap();
    let expected = chorus_server::access::read::visible_digest_in(&conn, &acct, &space, None).unwrap();
    assert_eq!(back.store.digest(&space), expected, "its digest agrees with the server's");
    drop(conn);
    s.state.shutdown();
}

// ─── the paged catch-up finishes under load (G3b step 1b) ────────────────────────────────────

/// A file-backed server, so a catch-up stages from real WAL read snapshots (as on the VPS) and the
/// writer stays available for steady writes. Its directory is deleted when the server is dropped
/// (pass or fail), which is why the tests drop their devices before the server.
async fn start_file(prefix: &str) -> Server {
    start_file_with(prefix, 64).await
}

/// [`start_file`] with a segment size in pages: one page per segment makes a short history many
/// segments, which is what the segment-level tests need.
async fn start_file_with(prefix: &str, pages: usize) -> Server {
    let dir = common::TestDir::new(prefix);
    let mut cfg = Config::default();
    cfg.server.data_dir = dir.path().to_path_buf();
    cfg.server.db_readers = 2;
    cfg.server.metrics = true;
    cfg.server.sync_catchup_pages = pages;
    // Steady writes at 100/s: the server's REST rate limit is for clients, not for a test that
    // measures the catch-up behind them.
    cfg.security.rate_per_second = Some(0.0);
    let mut conn = db::open(&cfg.db_path()).unwrap();
    db::migrate(&mut conn).unwrap();
    db::set_meta(&conn, "instance_id", "test").unwrap();
    db::set_meta(&conn, "epoch", "1").unwrap();
    serve_file(conn, cfg, dir).await
}

async fn serve_file(conn: rusqlite::Connection, cfg: Config, dir: common::TestDir) -> Server {
    let state = app::Shared::new(conn, cfg).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app::router(state.clone());
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Server { base: format!("127.0.0.1:{}", addr.port()), state, task: Some(task), dir: Some(dir) }
}

/// Insert `n` applied message ops directly (no projection: the visibility fallback treats a
/// message without a row as the space's own), so a long history costs no HTTP round trips.
fn seed_history(s: &Server, scope: &str, channel: &str, author: &str, account: &str, n: usize) {
    let conn = s.state.db.lock().unwrap();
    let base: i64 = conn.query_row("SELECT coalesce(max(seq),0) FROM op", [], |r| r.get(0)).unwrap();
    let device: String = conn
        .query_row("SELECT id FROM device WHERE account_id=?1 ORDER BY created_at, id LIMIT 1", [account], |r| r.get(0))
        .unwrap();
    conn.execute_batch("BEGIN").unwrap();
    for i in 0..n {
        let seq = base + 1 + i as i64;
        let op = Op {
            id: new_id(seq as u64 + 5_000_000, [30; 10]),
            kind: "message.send".into(),
            v: 1,
            scope: scope.into(),
            entity_id: Some(new_id(seq as u64 + 6_000_000, [31; 10])),
            hlc: chorus_core::hlc::Hlc::new(seq as u64 * 10 + 1, 0, 250),
            device_at: seq * 10,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload: json!({"channel_id": channel, "authors": [author], "text": "x".repeat(120), "entities": []}),
            seq: None,
            account_id: Some(account.into()),
            device_id: Some(device.clone()),
            occurred_at: Some(seq * 10),
            received_at: Some(seq),
            unit: Vec::new(),
        };
        chorus_server::oplog::insert(&conn, &op, false, false).unwrap();
    }
    conn.execute_batch("COMMIT").unwrap();
}

/// A shared space with one channel and a long history, written by `phone`; returns the space scope,
/// the channel id and a member id that may author messages.
async fn history_fixture(
    s: &Server,
    phone: &mut Device,
    account: &str,
    seed: u8,
    n: usize,
) -> (String, String, String) {
    let sys = phone.store.scopes.iter().find(|sc| sc.starts_with("account:")).cloned().unwrap();
    let friend = enrol(s, auth::InviteKind::Person, None, seed, "alex").await;
    let friend_id = friend["account_id"].as_str().unwrap().to_string();
    let http = reqwest::Client::new();
    let url = |p: &str| format!("http://{}/api/v1{p}", s.base);
    let f: Value = http
        .post(url("/follows"))
        .bearer_auth(friend["session"].as_str().unwrap())
        .json(&json!({"target": "stars"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    phone.drain(Q).await;
    phone.create("follow.accept", &sys, f["id"].as_str().unwrap(), json!({})).await;
    phone.drain(Q).await;
    let club: Value = http
        .post(url("/spaces"))
        .bearer_auth(phone.token.clone())
        .json(&json!({"kind": "shared", "name": "Club", "accounts": [friend_id]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let club_id = club["id"].as_str().unwrap().to_string();
    let scope = format!("space:{club_id}");
    phone.drain(Q).await;
    let channel = new_id(41, [seed; 10]);
    phone
        .create("channel.create", &scope, &channel, json!({"space_id": club_id, "kind": "text", "name": "chat"}))
        .await;
    let kai = new_id(42, [seed; 10]);
    phone.create("member.create", &sys, &kai, json!({"name": "Kai"})).await;
    phone.drain(Q).await;
    seed_history(s, &scope, &channel, &kai, account, n);
    (scope, channel, kai)
}

/// Read the newcomer's frames until every scope it was told about has had its `Caught` and it is
/// not repairing, or the stated bound passes. The engine must never ask for a repair (a stale
/// digest would make it re-pull silently, which is what this used to miss: it only checked frames
/// the *server* sent, and the server never sends a `Pull`).
async fn catch_up_within(device: &mut Device, bound: Duration) -> std::collections::BTreeSet<String> {
    let mut caught = std::collections::BTreeSet::new();
    let deadline = tokio::time::Instant::now() + bound;
    loop {
        let next = {
            let ws = device.ws.as_mut().unwrap();
            tokio::time::timeout_at(deadline, ws.next()).await
        };
        let Ok(Some(Ok(Message::Text(text)))) = next else {
            panic!(
                "the catch-up did not finish in {} s: caught {caught:?}, repairing {:?}",
                bound.as_secs(),
                device.engine.repairing()
            );
        };
        let frame: Frame = serde_json::from_str(&text).unwrap();
        if let Frame::Caught { scope, .. } = &frame {
            caught.insert(scope.clone());
        }
        if let Frame::Error { message, .. } = &frame {
            panic!("server error: {message}");
        }
        let out = device.engine.on_frame(&mut device.store, frame);
        assert!(
            out.iter().all(|f| !matches!(f, Frame::Pull { .. })),
            "the engine asked for a repair: the handoff digest did not match {out:?}"
        );
        device.send(out).await;
        if !device.store.scopes.is_empty()
            && device.store.scopes.iter().all(|sc| caught.contains(sc))
            && device.engine.repairing().is_empty()
        {
            assert_eq!(device.engine.repairs, 0, "the catch-up needed no repair");
            return caught;
        }
    }
}

/// Steady writes, at a rate no single 4 096-op tail page could keep up with, while a device with a
/// long history catches up from zero. It must register within the stated bound, complete and in
/// order, without a repair: the old design discarded its draft on every tail overrun and every
/// witness bump, so it never finished (the scenario-b stall).
#[tokio::test(flavor = "multi_thread")]
async fn a_long_history_catch_up_finishes_under_steady_writes() {
    let s = start_file("catchup-writes").await;
    let sys = enrol(&s, auth::InviteKind::System, None, 141, "stars").await;
    let account = sys["account_id"].as_str().unwrap().to_string();
    let mut phone = Device::new(&sys, 141);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let (scope, channel, kai) = history_fixture(&s, &mut phone, &account, 143, 60_000).await;

    // A second device of the same account sends through REST (no socket to keep up with), so the
    // writes continue at their own rate whatever the catch-up is doing.
    let writer = enrol(&s, auth::InviteKind::Device, Some(&account), 142, "").await;
    let http = reqwest::Client::new();
    let url = format!("http://{}/api/v1/channels/{channel}/messages", s.base);
    let token = writer["session"].as_str().unwrap().to_string();
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let writing = {
        let http = http.clone();
        let url = url.clone();
        let kai = kai.clone();
        tokio::spawn(async move {
            let mut sent = 0usize;
            loop {
                if *stop_rx.borrow() {
                    break;
                }
                let r = http
                    .post(&url)
                    .bearer_auth(&token)
                    .json(&json!({"authors": [kai], "text": format!("steady {sent}")}))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(r.status(), 201, "steady write");
                sent += 1;
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            sent
        })
    };

    // The newcomer: a third device of the same account, with an empty replica.
    let newcomer_e = enrol(&s, auth::InviteKind::Device, Some(&account), 144, "").await;
    let mut newcomer = Device::new(&newcomer_e, 144);
    newcomer.connect(&s).await;
    let bound = Duration::from_secs(90);
    let caught = catch_up_within(&mut newcomer, bound).await;
    // Stop the writes, then read whatever live frames were already on the way before comparing.
    let _ = stop_tx.send(true);
    let sent = writing.await.unwrap();
    newcomer.drain(Q).await;
    assert!(caught.contains(&scope), "the space's catch-up ended");
    let visible = visible_ops(&s.state, &account, &scope);
    let held = held_in(&newcomer, &scope);
    assert_eq!(held.len(), visible.len(), "complete: {} held, {} visible", held.len(), visible.len());
    assert_eq!(held, visible, "exactly the server's visible ops");
    {
        let conn = s.state.db.lock().unwrap();
        let expected = chorus_server::access::read::visible_digest_in(&conn, &account, &scope, None).unwrap();
        assert_eq!(newcomer.store.digest(&scope), expected, "the device's digest equals the server's");
    }
    println!("{sent} steady writes during the catch-up; {} pages caught", caught.len());
    // Close every socket before the server: its directory is deleted when it is dropped, and an
    // open socket's task holds the state (and the database) alive.
    drop(newcomer);
    drop(phone);
    drop(s);
}

/// Two empty replicas catching up at once both finish, in order.
#[tokio::test(flavor = "multi_thread")]
async fn two_new_devices_finish_their_catch_ups_together() {
    let s = start_file("catchup-two").await;
    let sys = enrol(&s, auth::InviteKind::System, None, 151, "stars").await;
    let account = sys["account_id"].as_str().unwrap().to_string();
    let mut phone = Device::new(&sys, 151);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let (scope, ..) = history_fixture(&s, &mut phone, &account, 153, 30_000).await;
    let mut first = Device::new(&enrol(&s, auth::InviteKind::Device, Some(&account), 152, "").await, 152);
    let mut second = Device::new(&enrol(&s, auth::InviteKind::Device, Some(&account), 154, "").await, 154);
    first.connect(&s).await;
    second.connect(&s).await;
    let bound = Duration::from_secs(90);
    let (a, b) = tokio::join!(catch_up_within(&mut first, bound), catch_up_within(&mut second, bound));
    assert!(a.contains(&scope) && b.contains(&scope), "both caught the space up");
    let visible = visible_ops(&s.state, &account, &scope);
    assert_eq!(held_in(&first, &scope), visible);
    assert_eq!(held_in(&second, &scope), visible);
    let conn = s.state.db.lock().unwrap();
    let expected = chorus_server::access::read::visible_digest_in(&conn, &account, &scope, None).unwrap();
    assert_eq!(first.store.digest(&scope), expected);
    assert_eq!(second.store.digest(&scope), expected);
    drop(conn);
    drop(first);
    drop(second);
    drop(phone);
    drop(s);
}

/// A read snapshot is opened per segment and closed before the lane is given back, so catch-up
/// after catch-up does not pin the WAL: its size stays within a stated bound of the first, and no
/// snapshot is left open afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn many_catch_ups_do_not_grow_the_wal() {
    let s = start_file("catchup-wal").await;
    let sys = enrol(&s, auth::InviteKind::System, None, 161, "stars").await;
    let account = sys["account_id"].as_str().unwrap().to_string();
    let mut phone = Device::new(&sys, 161);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let (scope, ..) = history_fixture(&s, &mut phone, &account, 163, 20_000).await;
    let wal = s.dir().join("chorus.db-wal");
    let wal_len = || std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0);
    let bound = Duration::from_secs(90);
    let mut first = 0u64;
    for round in 0..6u8 {
        let mut device = Device::new(
            &enrol(&s, auth::InviteKind::Device, Some(&account), 170 + round, "").await,
            170 + round as u32,
        );
        device.connect(&s).await;
        let caught = catch_up_within(&mut device, bound).await;
        assert!(caught.contains(&scope));
        assert_eq!(held_in(&device, &scope), visible_ops(&s.state, &account, &scope));
        assert_eq!(s.state.db.oldest_snapshot_ms(), None, "no snapshot is left open after a catch-up");
        let size = wal_len();
        if round == 0 {
            first = size;
            assert!(first < 128 * 1024 * 1024, "the first catch-up's WAL is bounded: {first}");
        } else {
            assert!(size <= first + 8 * 1024 * 1024, "catch-up {round} grew the WAL from {first} to {size} bytes");
        }
        device.disconnect();
        device.store = MemStore::default();
    }
    println!("WAL after six catch-ups: {} bytes (first: {first})", wal_len());
    drop(phone);
    drop(s);
}

/// The server's `/metrics`, parsed (needs an admin session; `start_file_with` turns metrics on).
async fn gauges(s: &Server, token: &str) -> std::collections::BTreeMap<String, f64> {
    let text = reqwest::Client::new()
        .get(format!("http://{}/api/v1/metrics", s.base))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    chorus_server::metrics::parse(&text)
}

/// Read until every scope has its `Caught` and the engine is not repairing. A repair is allowed —
/// this is the path after a change or a dropped socket — so, unlike [`catch_up_within`], it keeps
/// answering the engine's pulls.
async fn read_until_settled(device: &mut Device, bound: Duration) -> std::collections::BTreeSet<String> {
    let mut caught = std::collections::BTreeSet::new();
    let deadline = tokio::time::Instant::now() + bound;
    loop {
        let next = {
            let ws = device.ws.as_mut().unwrap();
            tokio::time::timeout_at(deadline, ws.next()).await
        };
        let Ok(Some(Ok(Message::Text(text)))) = next else {
            panic!(
                "the catch-up did not settle in {} s: caught {caught:?}, repairing {:?}",
                bound.as_secs(),
                device.engine.repairing()
            );
        };
        let frame: Frame = serde_json::from_str(&text).unwrap();
        if let Frame::Caught { scope, .. } = &frame {
            caught.insert(scope.clone());
        }
        if let Frame::Error { message, .. } = &frame {
            panic!("server error: {message}");
        }
        let out = device.engine.on_frame(&mut device.store, frame);
        device.send(out).await;
        if !device.store.scopes.is_empty()
            && device.store.scopes.iter().all(|sc| caught.contains(sc))
            && device.engine.repairing().is_empty()
        {
            return caught;
        }
    }
}

/// N1-1, over a real socket: a permission change accepted while a catch-up runs is never followed
/// by an op it hides. A segment published after the change (its `to` is past the change's sequence)
/// was staged after it, so it cannot carry the channel's messages; and the device still ends with
/// exactly the visible set and the server's digest. On `e5a59794` the draft was published at the
/// handoff whatever had moved, so the hidden messages arrived after the change.
#[tokio::test(flavor = "multi_thread")]
async fn a_permission_change_between_segments_never_sends_what_it_hides() {
    let s = start_file_with("catchup-hide", 2).await;
    let sys = enrol(&s, auth::InviteKind::System, None, 181, "stars").await;
    let account = sys["account_id"].as_str().unwrap().to_string();
    let mut phone = Device::new(&sys, 181);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let (scope, channel, kai) = history_fixture(&s, &mut phone, &account, 183, 30_000).await;
    // A second channel with its own history: after channel A is denied, the rest of the space is
    // still visible, so the catch-up keeps publishing segments the assertion can look at.
    let other = new_id(43, [183; 10]);
    let space_id = scope.strip_prefix("space:").unwrap().to_string();
    phone
        .create("channel.create", &scope, &other, json!({"space_id": space_id, "kind": "text", "name": "elsewhere"}))
        .await;
    phone.drain(Q).await;
    seed_history(&s, &scope, &other, &kai, &account, 30_000);
    let hidden: std::collections::BTreeSet<String> = {
        let conn = s.state.db.read(chorus_server::metrics::Class::Other);
        conn.prepare("SELECT id FROM op WHERE scope=?1 AND json_extract(payload,'$.channel_id')=?2")
            .unwrap()
            .query_map(rusqlite::params![scope, channel], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    // A guest member: the owner can never lose `view` (the rule grants it everything), so the
    // revocation has to hit someone for whom the override decides.
    let guest = enrol(&s, auth::InviteKind::Person, None, 185, "noor").await;
    let guest_account = guest["account_id"].as_str().unwrap().to_string();
    let join_op = phone.create("space.join", &scope, &space_id, json!({"account_id": guest_account})).await;
    // Settle the join with the ack that names it (a quiet gap can miss it under load, and its
    // unread ack would otherwise satisfy the permission change's wait) — Neon r3 #3.
    let joined = loop {
        let ack = acks(next_ack(&mut phone).await);
        if ack.iter().any(|r| r.id == join_op) {
            break ack;
        }
    };
    assert!(joined.iter().all(|r| r.seq.is_some() && r.error.is_none()), "the join is accepted: {joined:?}");
    let newcomer_e = enrol(&s, auth::InviteKind::Device, Some(&guest_account), 184, "").await;
    let mut newcomer = Device::new(&newcomer_e, 184);
    newcomer.connect(&s).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    let mut changed = false;
    let mut repaired = false;
    let mut ops_frames = 0usize;
    let mut caught = std::collections::BTreeSet::new();
    loop {
        let next = {
            let ws = newcomer.ws.as_mut().unwrap();
            tokio::time::timeout_at(deadline, ws.next()).await
        };
        let Ok(Some(Ok(Message::Text(text)))) = next else { panic!("the catch-up did not finish: caught {caught:?}") };
        let frame: Frame = serde_json::from_str(&text).unwrap();
        if let Frame::Ops { ops, .. } = &frame {
            ops_frames += 1;
            if ops_frames == 2 {
                // The catch-up is running and has published pages: deny this account `view` on
                // channel A, mid-catch-up.
                let perm_op = phone
                    .create(
                        "channel.set_permission",
                        &scope,
                        &channel,
                        json!({"target_type":"account","target_id":guest_account,"allow":[],"deny":["view"]}),
                    )
                    .await;
                // The change must be committed before the catch-up can finish, so take the ack that
                // names this change (not any ack) instead of a 250 ms quiet gap (Neon r2 #4, r3 #3).
                let acked = loop {
                    let ack = acks(next_ack(&mut phone).await);
                    if ack.iter().any(|r| r.id == perm_op) {
                        break ack;
                    }
                };
                assert!(acked.iter().all(|r| r.seq.is_some() && r.error.is_none()), "{acked:?}");
                changed = true;
            } else if changed && newcomer.engine.repairing().iter().any(|sc| sc == &scope) {
                // The digest mismatch has started a repair that re-pulls the scope from zero. Those
                // pages were staged after the change, so they must not carry one of its hidden ops.
                repaired = true;
                let leaked: Vec<&str> = ops.iter().filter(|o| hidden.contains(&o.id)).map(|o| o.id.as_str()).collect();
                assert!(leaked.is_empty(), "the repair re-delivered revoked ops: {leaked:?}");
            }
        }
        if let Frame::Caught { scope, .. } = &frame {
            caught.insert(scope.clone());
        }
        if let Frame::Error { message, .. } = &frame {
            panic!("server error: {message}");
        }
        let out = newcomer.engine.on_frame(&mut newcomer.store, frame);
        newcomer.send(out).await;
        if !newcomer.store.scopes.is_empty()
            && newcomer.store.scopes.iter().all(|sc| caught.contains(sc))
            && newcomer.engine.repairing().is_empty()
        {
            break;
        }
    }
    assert!(changed, "the change landed during the catch-up");
    assert!(repaired, "the change hid ops the device already had, so the digest started a repair");
    assert!(newcomer.engine.repairs > 0, "the repair was the one the change forced");
    let visible = visible_ops(&s.state, &guest_account, &scope);
    assert_eq!(held_in(&newcomer, &scope), visible, "the device ends with exactly the visible set");
    let conn = s.state.db.lock().unwrap();
    let expected = chorus_server::access::read::visible_digest_in(&conn, &guest_account, &scope, None).unwrap();
    assert_eq!(newcomer.store.digest(&scope), expected, "its digest matches the server's");
    drop(conn);
    drop(newcomer);
    drop(phone);
    drop(s);
}

/// N1-2 over a real socket: one segment per page, writes continuing, then the socket dies mid-way.
/// The device's cursor advances while writes continue; the spool holds one segment, not a history;
/// and the reconnect resumes from the cursor the device has — not from zero.
#[tokio::test(flavor = "multi_thread")]
async fn a_catch_up_holds_one_segment_and_resumes_from_its_published_cursor() {
    let s = start_file_with("catchup-segments", 1).await;
    let sys = enrol(&s, auth::InviteKind::System, None, 191, "stars").await;
    let account = sys["account_id"].as_str().unwrap().to_string();
    let admin = sys["session"].as_str().unwrap().to_string();
    let mut phone = Device::new(&sys, 191);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let (scope, channel, _) = history_fixture(&s, &mut phone, &account, 193, 20_000).await;
    // Writes continue at their own rate while the device catches up.
    let writer = enrol(&s, auth::InviteKind::Device, Some(&account), 192, "").await;
    let url = format!("http://{}/api/v1/channels/{channel}/messages", s.base);
    let token = writer["session"].as_str().unwrap().to_string();
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let writing = tokio::spawn(async move {
        let http = reqwest::Client::new();
        let mut sent = 0usize;
        loop {
            if *stop_rx.borrow() {
                break;
            }
            assert_eq!(
                http.post(&url)
                    .bearer_auth(&token)
                    .json(&json!({"text": format!("steady {sent}")}))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                201
            );
            sent += 1;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        sent
    });
    let mut newcomer = Device::new(&enrol(&s, auth::InviteKind::Device, Some(&account), 194, "").await, 194);
    newcomer.connect(&s).await;
    // Read a few pages, then drop the socket mid-catch-up.
    let mut applied = 0i64;
    let mut pages = 0;
    while pages < 3 {
        let next = {
            let ws = newcomer.ws.as_mut().unwrap();
            tokio::time::timeout(Duration::from_secs(120), ws.next()).await
        };
        let Ok(Some(Ok(Message::Text(text)))) = next else { panic!("the catch-up stopped early") };
        let frame: Frame = serde_json::from_str(&text).unwrap();
        if let Frame::Ops { to, .. } = &frame {
            applied = applied.max(*to);
            pages += 1;
        }
        assert!(!matches!(frame, Frame::Caught { .. }), "the catch-up finished before the socket was dropped");
        let out = newcomer.engine.on_frame(&mut newcomer.store, frame);
        newcomer.send(out).await;
    }
    assert!(applied > 0);
    newcomer.disconnect();
    newcomer.connect(&s).await;
    // The next page starts after the cursor the device has, not at zero.
    let mut first = None;
    let mut pages = 0;
    while pages < 3 {
        let next = {
            let ws = newcomer.ws.as_mut().unwrap();
            tokio::time::timeout(Duration::from_secs(120), ws.next()).await
        };
        let Ok(Some(Ok(Message::Text(text)))) = next else { panic!("the catch-up did not resume") };
        let frame: Frame = serde_json::from_str(&text).unwrap();
        if let Frame::Ops { ops, to, .. } = &frame {
            first.get_or_insert(ops.first().and_then(|o| o.seq));
            applied = applied.max(*to);
            pages += 1;
        }
        let out = newcomer.engine.on_frame(&mut newcomer.store, frame);
        newcomer.send(out).await;
    }
    assert!(first.flatten().unwrap_or(0) > applied - 4000, "the reconnect resumed near the cursor it had: {first:?}");
    // One segment (plus the one being delivered) is spooled per catch-up. The gauges are process
    // wide and this test binary runs other tests' catch-ups at the same time, so the assertion is
    // on what one prefix can be: nothing above one segment, whatever the number of prefixes.
    let m = gauges(&s, &admin).await;
    let files = m.get("chorus_catchup_spooled_files").copied().unwrap_or(0.0);
    let bytes = m.get("chorus_catchup_spooled_bytes").copied().unwrap_or(0.0);
    assert!(files <= 64.0, "spool files are one per catch-up, not one per segment: {files}");
    assert!(
        bytes <= files.max(1.0) * 2.5 * 1024.0 * 1024.0,
        "no prefix is bigger than one segment: {bytes} bytes over {files} files"
    );
    read_until_settled(&mut newcomer, Duration::from_secs(180)).await;
    let _ = stop_tx.send(true);
    let sent = writing.await.unwrap();
    newcomer.drain(Q).await;
    assert_eq!(held_in(&newcomer, &scope), visible_ops(&s.state, &account, &scope), "complete after the reconnect");
    let conn = s.state.db.lock().unwrap();
    let expected = chorus_server::access::read::visible_digest_in(&conn, &account, &scope, None).unwrap();
    assert_eq!(newcomer.store.digest(&scope), expected);
    drop(conn);
    println!("{sent} writes during a one-page-per-segment catch-up that lost its socket");
    drop(newcomer);
    drop(phone);
    drop(s);
}

/// N1-3: the work under the writer at a handoff does not grow with the history. A cold digest (a
/// new device, nothing cached) is refolded outside the writer, so every catch-up writer hold is
/// short at 10 000 ops and at 40 000: the histogram's 250 ms bucket holds every one of them.
#[tokio::test(flavor = "multi_thread")]
async fn a_cold_digest_handoff_holds_the_writer_within_a_bound_at_two_sizes() {
    for (seed, ops) in [(201u8, 10_000usize), (203, 40_000)] {
        let s = start_file_with(&format!("catchup-hold-{ops}"), 64).await;
        let sys = enrol(&s, auth::InviteKind::System, None, seed, "stars").await;
        let account = sys["account_id"].as_str().unwrap().to_string();
        let admin = sys["session"].as_str().unwrap().to_string();
        let mut phone = Device::new(&sys, seed as u32);
        phone.connect(&s).await;
        phone.drain(Q).await;
        let (scope, ..) = history_fixture(&s, &mut phone, &account, seed + 1, ops).await;
        let before = gauges(&s, &admin).await;
        let mut newcomer =
            Device::new(&enrol(&s, auth::InviteKind::Device, Some(&account), seed + 2, "").await, seed as u32 + 2);
        newcomer.connect(&s).await;
        catch_up_within(&mut newcomer, Duration::from_secs(120)).await;
        let after = gauges(&s, &admin).await;
        let key = |m: &std::collections::BTreeMap<String, f64>, k: &str| m.get(k).copied().unwrap_or(0.0);
        let held = key(&after, "chorus_db_lock_hold_seconds_count{class=\"catchup\"}")
            - key(&before, "chorus_db_lock_hold_seconds_count{class=\"catchup\"}");
        let under = key(&after, "chorus_db_lock_hold_seconds_bucket{class=\"catchup\",le=\"0.25\"}")
            - key(&before, "chorus_db_lock_hold_seconds_bucket{class=\"catchup\",le=\"0.25\"}");
        assert!(held > 2.0, "{ops} ops: the catch-up took the writer {held} times");
        assert_eq!(under, held, "{ops} ops: every catch-up writer hold must stay within 250 ms");
        assert_eq!(held_in(&newcomer, &scope), visible_ops(&s.state, &account, &scope));
        drop(newcomer);
        drop(phone);
        drop(s);
    }
}

/// D2: a GET whose session is due for its once-a-minute refresh still answers, and it gets there by
/// taking the Write lane for the refresh rather than promoting its read snapshot in place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_get_whose_session_is_due_for_its_refresh_still_answers_and_moves_the_expiry() {
    let s = start_with(Config::default()).await;
    let sys = enrol(&s, auth::InviteKind::System, None, 171, "stars").await;
    let token = sys["session"].as_str().unwrap().to_string();
    // `check_session` asks for the refresh once the session was last moved over a minute ago.
    let before: i64 = {
        let c = s.state.db.lock().unwrap();
        c.execute("UPDATE session SET expires_at = expires_at - 120000", []).unwrap();
        c.query_row("SELECT max(expires_at) FROM session", [], |r| r.get(0)).unwrap()
    };
    let r = reqwest::Client::new()
        .get(format!("http://{}/api/v1/follows", s.base))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200, "a GET whose session is due for its refresh still answers");
    let after: i64 = {
        let c = s.state.db.lock().unwrap();
        c.query_row("SELECT max(expires_at) FROM session", [], |r| r.get(0)).unwrap()
    };
    assert!(after > before, "the refresh moved the session's expiry forward ({before} -> {after})");
}

/// Group 3: while online (no `disconnect()`), an `attachment.create` held on `blob_pending` keeps
/// a queued `message.send` home locally with `ParentState::Pending` until the blob uploads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reg_id3c_online_attachment_send_waits_for_attachment_create() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 101, "online_att").await;
    let acct = a["account_id"].as_str().unwrap().to_string();
    let acct_scope = format!("account:{acct}");
    let mut phone = Device::new(&a, 101);
    phone.connect(&s).await;
    phone.drain(Q).await;

    let (space, chan) = internal_space(&phone);
    let kai = new_id(10, [101; 10]);
    phone.create("member.create", &acct_scope, &kai, json!({"name": "Kai"})).await;
    phone.drain(Q).await;

    let blob = b"online-pending-attachment-bytes";
    let hash = stranger_blob(&s, 102, "stranger_att", blob).await;
    let att_id = new_id(10, [103; 10]);
    let att_op = phone.queue(
        "attachment.create",
        &space,
        &att_id,
        json!({"blob_hash": hash, "filename": "pending.png", "mime": "image/png", "size": blob.len()}),
    );
    phone.flush().await;
    let ack = acks(next_ack(&mut phone).await);
    assert_eq!(ack.len(), 1);
    assert_eq!(ack[0].id, att_op);
    assert_eq!(ack[0].error.as_ref().map(|e| (e.code.as_str(), e.retry)), Some(("blob_pending", true)));

    // Still online (no disconnect): queueing message.send must wait locally and never touch the server.
    let send_id = new_id(10, [104; 10]);
    let send_op = phone.queue(
        "message.send",
        &space,
        &send_id,
        json!({"channel_id": chan, "authors": [kai], "text": "waits for online upload", "entities": [], "attachments": [att_id]}),
    );
    assert!(phone.engine.pump(&phone.store).is_empty(), "online send must wait while attachment is held");
    assert_eq!(phone.store.parent_state(&send_op), ParentState::Pending);
    let early_server_count: i64 = s
        .state
        .db
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM op WHERE id = ?1", [&send_op], |r| r.get(0))
        .unwrap();
    assert_eq!(early_server_count, 0, "server must not see send before attachment unblocks");

    assert!(upload(&s, &phone.token, &hash, blob).await);
    phone.engine.now += 60_000;
    phone.flush().await;
    let released = acks(next_ack(&mut phone).await);
    assert!(released.iter().all(|r| r.seq.is_some() && r.error.is_none()), "{released:?}");
    phone.drain(Q).await;
    assert!(phone.store.rejected.is_empty(), "{:?}", phone.store.rejected);
    assert!(phone.store.confirmed().any(|o| o.id == att_op));
    assert!(phone.store.confirmed().any(|o| o.id == send_op));
}

/// Group 3: non-creating ops targeting held (`blob_pending` and `slow_mode`) or in-flight
/// creating parents wait cleanly over the real WebSocket server without hitting `unknown_parent`,
/// and release once their parents land.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_creating_dependents_wait_for_held_or_in_flight_creating_parents() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 105, "non_create_deps").await;
    let f = enrol(&s, auth::InviteKind::Person, None, 106, "non_create_friend").await;
    let acct = a["account_id"].as_str().unwrap().to_string();
    let acct_scope = format!("account:{acct}");
    let friend_acct = f["account_id"].as_str().unwrap().to_string();
    let mut phone = Device::new(&a, 105);
    let mut friend = Device::new(&f, 106);
    phone.connect(&s).await;
    friend.connect(&s).await;
    phone.drain(Q).await;
    friend.drain(Q).await;

    let (space, _general) = internal_space(&phone);
    let space_id = space.strip_prefix("space:").unwrap().to_string();
    let kai = new_id(11, [105; 10]);
    phone.create("member.create", &acct_scope, &kai, json!({"name": "Kai"})).await;
    let ch_fast = new_id(11, [106; 10]);
    phone
        .create("channel.create", &space, &ch_fast, json!({"space_id": space_id, "kind": "text", "name": "fast"}))
        .await;
    phone.drain(Q).await;

    // 1. Hold att1 on blob_pending; queue creating poll message m1 (citing att1), transitive thread t1,
    //    and non-creating dependents targeting att1, m1, and t1. All stay home until blob uploads.
    let blob = b"att-dep-bytes";
    let hash = stranger_blob(&s, 109, "stranger_att2", blob).await;
    let att_id = new_id(11, [109; 10]);
    let att_op = phone.queue(
        "attachment.create",
        &space,
        &att_id,
        json!({"blob_hash": hash, "filename": "img.png", "mime": "image/png", "size": blob.len()}),
    );
    phone.flush().await;
    let ack_att = acks(next_ack(&mut phone).await);
    assert_eq!(ack_att[0].error.as_ref().map(|e| e.code.as_str()), Some("blob_pending"));

    let m1_id = new_id(11, [108; 10]);
    let m1_op = phone.queue(
        "message.send",
        &space,
        &m1_id,
        json!({
            "channel_id": ch_fast,
            "authors": [kai],
            "text": "held poll",
            "entities": [],
            "attachments": [att_id],
            "poll": {"question": "Tea?", "options": [{"id": "a", "text": "Green"}, {"id": "b", "text": "Mint"}]}
        }),
    );
    let t1_id = new_id(11, [110; 10]);
    let t1_op = phone.queue(
        "channel.create",
        &space,
        &t1_id,
        json!({"space_id": space_id, "kind": "thread", "name": "thread", "parent_message_id": m1_id}),
    );
    let ch_set = phone.queue("channel.set", &space, &t1_id, json!({"name": "renamed"}));
    let ch_perm = phone.queue(
        "channel.set_permission",
        &space,
        &t1_id,
        json!({"target_type": "role", "target_id": "everyone", "allow": ["attach"]}),
    );
    let react = phone.queue(
        "reaction.add",
        &space,
        &new_id(11, [111; 10]),
        json!({"target_type": "message", "target_id": m1_id, "emoji": "👍"}),
    );
    let pin = phone.queue("message.pin", &space, &m1_id, json!({"message_id": m1_id}));
    let edit = phone.queue("message.edit", &space, &m1_id, json!({"text": "held poll edited", "entities": []}));
    let vote = phone.queue("poll.vote", &acct_scope, &m1_id, json!({"member_id": kai, "choices": ["a"]}));
    let att_set = phone.queue("attachment.set", &space, &att_id, json!({"alt_text": "Tea mug"}));

    assert!(
        phone.engine.pump(&phone.store).is_empty(),
        "every non-creating dependent must wait while att1/m1/t1 are held"
    );
    for op_id in [&m1_op, &t1_op, &ch_set, &ch_perm, &react, &pin, &edit, &vote, &att_set] {
        let count: i64 = s
            .state
            .db
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM op WHERE id = ?1", [op_id], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0, "dependent {op_id} must not be pushed early");
    }

    // 2. Also verify a server slow_mode hold on a non-owner member holds dependents cleanly too.
    let http = reqwest::Client::new();
    let follow_resp = http
        .post(format!("http://{}/api/v1/follows", s.base))
        .bearer_auth(&friend.token)
        .json(&json!({"target": "non_create_deps"}))
        .send()
        .await
        .unwrap();
    assert_eq!(follow_resp.status(), 201);
    let follow_id = follow_resp.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string();
    phone.drain(Q).await;
    phone.create("follow.accept", &acct_scope, &follow_id, json!({})).await;
    phone.drain(Q).await;
    let resp = http
        .post(format!("http://{}/api/v1/spaces", s.base))
        .bearer_auth(&phone.token)
        .json(&json!({"kind": "shared", "name": "Club", "accounts": [friend_acct]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    let club = resp.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string();
    let club_scope = format!("space:{club}");
    let club_ch = new_id(11, [113; 10]);
    phone
        .create(
            "channel.create",
            &club_scope,
            &club_ch,
            json!({"space_id": club, "kind": "text", "name": "slow", "settings": {"slow_mode_s": 2}}),
        )
        .await;
    phone.drain(Q).await;
    friend.drain(Q).await;

    let fm0 = new_id(11, [114; 10]);
    friend
        .create("message.send", &club_scope, &fm0, json!({"channel_id": club_ch, "text": "prime", "entities": []}))
        .await;
    friend.drain(Q).await;
    let fm1_id = new_id(11, [115; 10]);
    let fm1_op = friend.queue(
        "message.send",
        &club_scope,
        &fm1_id,
        json!({"channel_id": club_ch, "text": "slow", "entities": []}),
    );
    friend.flush().await;
    let ack_fm1 = acks(next_ack(&mut friend).await);
    assert_eq!(ack_fm1[0].error.as_ref().map(|e| e.code.as_str()), Some("slow_mode"));
    let pin_fm1 = friend.queue("message.pin", &club_scope, &fm1_id, json!({"message_id": fm1_id}));
    assert!(friend.engine.pump(&friend.store).is_empty(), "pin_fm1 must wait while fm1 is slow_mode held");

    // 3. Also verify an in-flight parent in ch_fast holds pin_m2 until next_ack completes m2.
    let m2_id = new_id(11, [112; 10]);
    let m2_op = phone.queue(
        "message.send",
        &space,
        &m2_id,
        json!({"channel_id": ch_fast, "authors": [kai], "text": "in flight", "entities": []}),
    );
    phone.flush().await; // m2_op is now in engine.in_flight
    let pin_m2 = phone.queue("message.pin", &space, &m2_id, json!({"message_id": m2_id}));
    assert!(phone.engine.pump(&phone.store).is_empty(), "pin_m2 must wait while m2 is in flight");
    let ack_m2 = acks(next_ack(&mut phone).await);
    assert_eq!(ack_m2[0].id, m2_op);
    assert!(ack_m2[0].seq.is_some());
    // The ack above released `pin_m2` (its parent is confirmed now): take its own ack, not a
    // 250 ms quiet gap that a loaded host can miss (Neon r2 #4).
    let ack_pin_m2 = acks(next_ack(&mut phone).await);
    assert_eq!(ack_pin_m2[0].id, pin_m2);
    assert!(ack_pin_m2[0].seq.is_some(), "{:?}", ack_pin_m2[0]);
    phone.drain(Q).await;

    // 4. Unblock att1 and let slow_mode_s=2 expire; flush & confirm everything.
    assert!(upload(&s, &phone.token, &hash, blob).await);
    tokio::time::sleep(Duration::from_millis(2200)).await;
    phone.engine.now += 60_000;
    friend.engine.now += 60_000;
    phone.flush().await;
    friend.flush().await;
    // The dependents come in as many batches as the engine makes of them: read acks until the last one is in, not
    // until a 250 ms quiet gap that a loaded host can have between two of them. `next_ack` fails after 10 s of silence.
    let phone_ops = [&att_op, &m1_op, &t1_op, &ch_set, &ch_perm, &react, &pin, &edit, &vote, &att_set, &m2_op, &pin_m2];
    for (device, ops) in [(&mut phone, &phone_ops[..]), (&mut friend, &[&fm1_op, &pin_fm1][..])] {
        while !ops.iter().all(|id| device.store.confirmed().any(|o| o.id == **id)) {
            let released = acks(next_ack(device).await);
            assert!(released.iter().all(|r| r.seq.is_some() && r.error.is_none()), "{released:?}");
        }
    }
    assert!(phone.store.rejected.is_empty(), "{:?}", phone.store.rejected);
    assert!(friend.store.rejected.is_empty(), "{:?}", friend.store.rejected);
}

/// Group 3 / Neon r2 #1 (ACCESS §3.1, D-443): a `post.react` and a `relationship.set` naming a
/// member whose `member.create` is held `blob_pending` are children of that create — in one
/// offline batch and in separate online batches — so they wait instead of being refused for good
/// (`forbidden`, `retry: false`) for naming a member the log does not have yet, and both confirm
/// once the avatar blob is uploaded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn post_react_and_relationship_wait_for_held_member_create() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 130, "post_react_deps").await;
    let acct = a["account_id"].as_str().unwrap().to_string();
    let acct_scope = format!("account:{acct}");
    let mut phone = Device::new(&a, 130);
    phone.connect(&s).await;
    phone.drain(Q).await;

    let kai = new_id(13, [130; 10]);
    let kai_op = phone.queue("member.create", &acct_scope, &kai, json!({"name": "Kai"}));
    let rt = new_id(13, [131; 10]);
    let rt_op = phone.queue("reltype.set", &acct_scope, &rt, json!({"name": "friend"}));
    let post_id = new_id(13, [132; 10]);
    let post_op = phone.queue("post.create", &acct_scope, &post_id, json!({"text": "a post to react to"}));
    // One batch, one ack, and every setup op settled: nothing else may still be pending when the
    // first phase's `parent_state` is read (Neon r3 #1).
    phone.flush().await;
    let settled = acks(next_ack(&mut phone).await);
    assert_eq!(settled.len(), 3, "{settled:?}");
    assert!(settled.iter().all(|r| r.seq.is_some() && r.error.is_none()), "{settled:?}");
    for id in [&kai_op, &rt_op, &post_op] {
        assert!(phone.store.confirmed().any(|o| o.id == *id), "setup op {id} must be confirmed");
    }

    // 1. Offline single batch: [member.create(M, unproven avatar), post.react, relationship.set].
    let blob1: &'static [u8] = b"post-react-relationship member avatar one";
    let hash1 = stranger_blob(&s, 133, "stranger_react_one", blob1).await;
    let m1 = new_id(13, [134; 10]);
    phone.disconnect();
    let m1_op = phone.queue("member.create", &acct_scope, &m1, json!({"name": "Mira", "avatar_blob": hash1}));
    let react = phone.queue(
        "post.react",
        &acct_scope,
        &post_id,
        json!({"target_type": "post", "target_id": post_id, "emoji": "💜", "member_id": m1}),
    );
    let rel1 = new_id(13, [135; 10]);
    let rel_op = phone.queue(
        "relationship.set",
        &acct_scope,
        &rel1,
        json!({"from_member_id": kai, "to_kind": "member", "to_id": m1, "type_id": rt}),
    );
    assert_eq!(phone.store.parent_state(&react), ParentState::Pending, "post.react waits for its member");
    assert_eq!(phone.store.parent_state(&rel_op), ParentState::Pending, "relationship waits for its member");

    phone.connect(&s).await;
    let first = acks(next_ack(&mut phone).await);
    assert_eq!(first.len(), 1, "the member alone: dependents never ride with what they name");
    assert_eq!(first[0].id, m1_op);
    let error = first[0].error.as_ref().unwrap_or_else(|| panic!("held, not refused: {:?}", first[0]));
    assert_eq!(error.code, "blob_pending", "{error:?}");
    assert!(error.retry && first[0].seq.is_none(), "{:?}", first[0]);
    assert_eq!(phone.engine.waiting(), 2, "the reaction and the relationship wait for their member");
    assert!(phone.store.rejected.is_empty(), "{:?}", phone.store.rejected);

    // The same three in one push, the way an installed client sends them: the server holds the
    // reaction and the relationship with the member's own code, never refusing them.
    let raw_member = new_id(13, [139; 10]);
    let raw_rel = new_id(13, [141; 10]);
    let ops = vec![
        phone.op("member.create", &acct_scope, &raw_member, json!({"name": "Rae", "avatar_blob": hash1})),
        phone.op(
            "post.react",
            &acct_scope,
            &post_id,
            json!({"target_type": "post", "target_id": post_id, "emoji": "🤍", "member_id": raw_member}),
        ),
        phone.op(
            "relationship.set",
            &acct_scope,
            &raw_rel,
            json!({"from_member_id": kai, "to_kind": "member", "to_id": raw_member, "type_id": rt}),
        ),
    ];
    let pushed = phone.push_raw(ops).await;
    assert_eq!(pushed.len(), 3);
    for result in &pushed {
        let error = result.error.as_ref().unwrap_or_else(|| panic!("held, not refused: {result:?}"));
        assert_eq!(error.code, "blob_pending", "{error:?}");
        assert!(error.retry && result.seq.is_none(), "{result:?}");
    }

    assert!(upload(&s, &phone.token, &hash1, blob1).await);
    phone.engine.now += 60_000;
    let released = settle_chain(&mut phone, &[&m1_op, &react, &rel_op]).await;
    for id in [&m1_op, &react, &rel_op] {
        let result = released.iter().find(|r| &r.id == id).expect("sent again");
        assert!(result.seq.is_some() && result.error.is_none(), "{id}: {result:?}");
        assert!(phone.store.confirmed().any(|o| o.id == *id), "offline batch op {id} should confirm");
    }

    // 2. Online, separate batches: the held member's dependents stay home and never touch the server.
    let blob2: &'static [u8] = b"post-react-relationship member avatar two";
    let hash2 = stranger_blob(&s, 136, "stranger_react_two", blob2).await;
    let m2 = new_id(13, [137; 10]);
    let m2_op = phone.queue("member.create", &acct_scope, &m2, json!({"name": "Nia", "avatar_blob": hash2}));
    phone.flush().await;
    let ack_m2 = acks(next_ack(&mut phone).await);
    assert_eq!(ack_m2[0].error.as_ref().map(|e| e.code.as_str()), Some("blob_pending"));

    let react2 = phone.queue(
        "post.react",
        &acct_scope,
        &post_id,
        json!({"target_type": "post", "target_id": post_id, "emoji": "💚", "member_id": m2}),
    );
    let rel2 = new_id(13, [138; 10]);
    let rel2_op = phone.queue(
        "relationship.set",
        &acct_scope,
        &rel2,
        json!({"from_member_id": kai, "to_kind": "member", "to_id": m2, "type_id": rt}),
    );
    assert!(
        phone.engine.pump(&phone.store).is_empty(),
        "online post.react and relationship.set must stay home while member.create(m2) is held"
    );
    assert_eq!(phone.store.parent_state(&react2), ParentState::Pending);
    assert_eq!(phone.store.parent_state(&rel2_op), ParentState::Pending);
    for op_id in [&react2, &rel2_op] {
        let early: i64 = s
            .state
            .db
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM op WHERE id = ?1", [op_id], |r| r.get(0))
            .unwrap();
        assert_eq!(early, 0, "the server must not judge {op_id} before its member exists");
    }

    assert!(upload(&s, &phone.token, &hash2, blob2).await);
    phone.engine.now += 60_000;
    let released2 = settle_chain(&mut phone, &[&m2_op, &react2, &rel2_op]).await;
    for id in [&m2_op, &react2, &rel2_op] {
        let result = released2.iter().find(|r| &r.id == id).expect("sent again");
        assert!(result.seq.is_some() && result.error.is_none(), "{id}: {result:?}");
        assert!(phone.store.confirmed().any(|o| o.id == *id), "online op {id} should confirm");
    }
    assert!(phone.store.rejected.is_empty(), "{:?}", phone.store.rejected);
}

/// Group 3: a non-creating op failing with a retryable hold (2nd `poll.nudge` hitting
/// `nudge_cooldown`) must NEVER cause other ops on that same existing poll in the same batch
/// (such as `poll.vote`, a reply `message.send`, or a thread `channel.create`) to be held.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_creating_hold_does_not_hold_other_ops_on_existing_entity() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 115, "nudge_batch").await;
    let acct = a["account_id"].as_str().unwrap().to_string();
    let acct_scope = format!("account:{acct}");
    let mut phone = Device::new(&a, 115);
    phone.connect(&s).await;
    phone.drain(Q).await;

    let (space, general) = internal_space(&phone);
    let space_id = space.strip_prefix("space:").unwrap().to_string();
    let kai = new_id(12, [115; 10]);
    let lee = new_id(12, [116; 10]);
    phone.create("member.create", &acct_scope, &kai, json!({"name": "Kai"})).await;
    phone.create("member.create", &acct_scope, &lee, json!({"name": "Lee"})).await;

    let poll_id = new_id(12, [117; 10]);
    phone
        .create(
            "message.send",
            &space,
            &poll_id,
            json!({
                "channel_id": general,
                "authors": [kai],
                "text": "Dinner?",
                "entities": [],
                "poll": {"question": "Dinner?", "options": [{"id": "a", "text": "Soup"}, {"id": "b", "text": "Rice"}]}
            }),
        )
        .await;
    phone.create("poll.nudge", &acct_scope, &poll_id, json!({"member_ids": [kai], "by_member_id": lee})).await;
    phone.drain(Q).await;

    // Offline single batch: [2nd poll.nudge (hits cooldown), poll.vote, reply message.send, thread channel.create].
    phone.disconnect();
    let nudge2 = phone.queue("poll.nudge", &acct_scope, &poll_id, json!({"member_ids": [kai], "by_member_id": lee}));
    let vote = phone.queue("poll.vote", &acct_scope, &poll_id, json!({"member_id": kai, "choices": ["a"]}));
    let reply_id = new_id(12, [118; 10]);
    let reply = phone.queue(
        "message.send",
        &space,
        &reply_id,
        json!({"channel_id": general, "authors": [kai], "text": "Soup please", "entities": [], "reply_to": poll_id}),
    );
    let thread_id = new_id(12, [119; 10]);
    let thread = phone.queue(
        "channel.create",
        &space,
        &thread_id,
        json!({"space_id": space_id, "kind": "thread", "name": "menu", "parent_message_id": poll_id}),
    );

    phone.connect(&s).await;
    let results = acks(next_ack(&mut phone).await);
    let by_id: std::collections::HashMap<&str, &chorus_core::sync::AckResult> =
        results.iter().map(|r| (r.id.as_str(), r)).collect();

    assert_eq!(
        by_id[nudge2.as_str()].error.as_ref().map(|e| (e.code.as_str(), e.retry)),
        Some(("nudge_cooldown", true))
    );
    for ok_id in [&vote, &reply, &thread] {
        let res = by_id[ok_id.as_str()];
        assert!(res.seq.is_some() && res.error.is_none(), "{ok_id} must accept in the same batch: {res:?}");
    }
}

/// Group 3: a thread `channel.create` whose `entity_id` matches a confirmed message `M1`
/// (same-UUID thread, e.g. thread sharing `parent_message_id`) never falsely holds or poisons edits
/// or pins on `M1` when the thread is either batch-held or permanently rejected.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn thread_sharing_parent_message_id_ws_held_and_rejected_cases() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 120, "same_uuid_ws").await;
    let acct = a["account_id"].as_str().unwrap().to_string();
    let acct_scope = format!("account:{acct}");
    let mut phone = Device::new(&a, 120);
    phone.connect(&s).await;
    phone.drain(Q).await;

    let (space, general) = internal_space(&phone);
    let space_id = space.strip_prefix("space:").unwrap().to_string();
    let kai = new_id(13, [120; 10]);
    phone.create("member.create", &acct_scope, &kai, json!({"name": "Kai"})).await;

    let shared_id = new_id(13, [121; 10]);
    phone
        .create(
            "message.send",
            &space,
            &shared_id,
            json!({"channel_id": general, "authors": [kai], "text": "root msg", "entities": []}),
        )
        .await;
    // Settle both before Phase 1: their acks were not read, and an unconfirmed `M1` would leave
    // the clean edit waiting on it instead of proving the same-UUID thread does not hold it.
    phone.drain(Q).await;
    assert!(
        phone.store.confirmed().any(|o| o.entity_id.as_deref() == Some(shared_id.as_str())),
        "M1 is confirmed before the offline batch"
    );
    // 1. Offline batch: att_held (blob_pending) -> m_held (held) -> thread t1 with entity_id=shared_id
    //    (batch-held on channel) -> ch_set on shared_id (held) -> message.edit on confirmed M1 with
    //    entity_id=shared_id (ACCEPTED!).
    let blob = b"same-uuid-held-blob";
    let hash = stranger_blob(&s, 122, "stranger_same_uuid", blob).await;
    phone.disconnect();
    let att_held_id = new_id(13, [122; 10]);
    let att_held_op = phone.queue(
        "attachment.create",
        &space,
        &att_held_id,
        json!({"blob_hash": hash, "filename": "hold.png", "mime": "image/png", "size": blob.len()}),
    );
    let m_held_id = new_id(13, [124; 10]);
    let m_held_op = phone.queue(
        "message.send",
        &space,
        &m_held_id,
        json!({"channel_id": general, "authors": [kai], "text": "att held msg", "entities": [], "attachments": [att_held_id]}),
    );
    let t1_op = phone.queue(
        "channel.create",
        &space,
        &shared_id,
        json!({"space_id": space_id, "kind": "thread", "name": "same-uuid", "parent_message_id": m_held_id}),
    );
    let ch_set = phone.queue("channel.set", &space, &shared_id, json!({"name": "renamed-thread"}));
    let m1_edit =
        phone.queue("message.edit", &space, &shared_id, json!({"text": "root msg edited cleanly", "entities": []}));

    phone.connect(&s).await;
    // This build's engine sends the attachment and the clean edit (neither names an unlanded op)
    // and holds the rest behind their creators; take its batch as it comes.
    let first = acks(next_ack(&mut phone).await);
    let by_id: std::collections::HashMap<&str, &chorus_core::sync::AckResult> =
        first.iter().map(|r| (r.id.as_str(), r)).collect();
    assert!(by_id.contains_key(att_held_op.as_str()), "the attachment goes at once: {first:?}");
    assert_eq!(by_id[att_held_op.as_str()].error.as_ref().map(|e| e.code.as_str()), Some("blob_pending"));
    let edit_res = by_id[m1_edit.as_str()];
    assert!(edit_res.seq.is_some() && edit_res.error.is_none(), "M1 edit must not be held by T1: {edit_res:?}");
    assert_eq!(phone.engine.waiting(), 3, "the message, the thread and the channel.set wait behind them");
    assert_eq!(phone.store.parent_state(&ch_set), ParentState::Pending);
    for id in [&m_held_op, &t1_op] {
        assert!(!phone.store.confirmed().any(|o| o.id == *id), "held behind the attachment: {id}");
    }

    // The same five ops in one push, the way an installed client sends them: the server holds the
    // message, the same-UUID thread and the channel.set, and still accepts the M1 edit — the thread
    // and the message share an id but not a table (D-443).
    let raw_att = new_id(13, [127; 10]);
    let raw_m_held = new_id(13, [128; 10]);
    let ops = vec![
        phone.op(
            "attachment.create",
            &space,
            &raw_att,
            json!({"blob_hash": hash, "filename": "hold2.png", "mime": "image/png", "size": blob.len()}),
        ),
        phone.op(
            "message.send",
            &space,
            &raw_m_held,
            json!({"channel_id": general, "authors": [kai], "text": "att held again", "entities": [], "attachments": [raw_att]}),
        ),
        phone.op(
            "channel.create",
            &space,
            &shared_id,
            json!({"space_id": space_id, "kind": "thread", "name": "same-uuid again", "parent_message_id": raw_m_held}),
        ),
        phone.op("channel.set", &space, &shared_id, json!({"name": "renamed again"})),
        phone.op("message.edit", &space, &shared_id, json!({"text": "root msg edited in batch", "entities": []})),
    ];
    let pushed = phone.push_raw(ops).await;
    assert_eq!(pushed.len(), 5, "{pushed:?}");
    let held_codes: Vec<Option<&str>> = pushed.iter().map(|r| r.error.as_ref().map(|e| e.code.as_str())).collect();
    assert_eq!(
        held_codes,
        vec![Some("blob_pending"); 4].into_iter().chain([None]).collect::<Vec<_>>(),
        "the attachment, its message, the same-UUID thread and the channel.set are held: {pushed:?}"
    );
    assert!(
        pushed[4].seq.is_some(),
        "the M1 edit in the same batch must not be held by the same-UUID thread: {:?}",
        pushed[4]
    );

    // 2. Rejected thread t2 sharing shared_id_2 with confirmed M2 does not poison M2 or pin on M2.
    let shared_id_2 = new_id(13, [125; 10]);
    phone
        .create(
            "message.send",
            &space,
            &shared_id_2,
            json!({"channel_id": general, "authors": [kai], "text": "m2", "entities": []}),
        )
        .await;
    phone.drain(Q).await;

    let bogus_space = new_id(13, [126; 10]);
    let t2_op = phone.queue(
        "channel.create",
        &space,
        &shared_id_2,
        json!({"space_id": bogus_space, "kind": "thread", "name": "bad", "parent_message_id": shared_id_2}),
    );
    phone.flush().await;
    let t2_ack = acks(next_ack(&mut phone).await);
    assert!(t2_ack[0].error.as_ref().is_some_and(|e| !e.retry), "t2 must fail permanently: {:?}", t2_ack[0]);
    assert!(phone.store.rejected.contains_key(&t2_op));

    let ch_after_reject = phone.queue("channel.set", &space, &shared_id_2, json!({"name": "never"}));
    assert_eq!(phone.store.parent_state(&ch_after_reject), ParentState::Rejected);

    let pin_m2 = phone.create("message.pin", &space, &shared_id_2, json!({"message_id": shared_id_2})).await;
    // The pin's ack may arrive after the earlier `ch_after_reject` ack (both were pushed near each
    // other): take real acks, never a 250 ms quiet gap (Neon r2 #4).
    let mut pin_confirmed = false;
    for _ in 0..2 {
        let ack = acks(next_ack(&mut phone).await);
        pin_confirmed |= ack.iter().any(|r| r.id == pin_m2 && r.seq.is_some() && r.error.is_none());
        if pin_confirmed {
            break;
        }
    }
    assert!(pin_confirmed, "the M2 pin must be accepted after T2's rejection");
    phone.drain(Q).await;
    assert_eq!(phone.store.parent_state(&pin_m2), ParentState::Confirmed);
    assert!(phone.store.confirmed().any(|o| o.id == pin_m2), "M2 pin must confirm after T2 rejection");
}

/// A raw sync socket whose hello carries `fence` (a web tab's lock generation, D-481), read up to
/// its Welcome; `Err(code)` when the hello is refused.
async fn fenced_socket(s: &Server, token: &str, device: &str, fence: u64) -> Result<Ws, String> {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/v1/sync", s.base)).await.unwrap();
    let clock = ClockReading { wall: chorus_server::now_ms(), mono: None, boot_id: None };
    let hello = ClientEngine::new(device).on_connect(&mut MemStore::default(), clock, token);
    // as JSON, so the field is the wire's and not this build's struct
    let mut hello = serde_json::to_value(&hello).unwrap();
    hello["fence"] = json!(fence);
    ws.send(Message::Text(hello.to_string().into())).await.unwrap();
    loop {
        match next_frame(&mut ws).await {
            Some(Frame::Welcome { .. }) => return Ok(ws),
            Some(Frame::Error { code, .. }) => return Err(code),
            Some(_) => {}
            None => return Err("closed".into()),
        }
    }
}

/// D-481 (SYNC §6.5 fencing, server side): a web tab's `hello` carries its lock generation; the
/// server keeps the newest it has seen per device, and refuses every push from, and closes, a
/// socket of an older one (`stale_tab`, never shown to people), and a hello from an older one. A
/// check in the browser cannot close the gap between the check and the socket write; this does.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_from_an_older_tab_generation_is_refused() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 1, "stars").await;
    let (token, device) = (a["session"].as_str().unwrap(), a["device_id"].as_str().unwrap());
    let scope = format!("account:{}", a["account_id"].as_str().unwrap());
    let mut maker = Device::new(&a, 1);
    let mut old = fenced_socket(&s, token, device, 1).await.expect("the first tab signs in");
    let mut new = fenced_socket(&s, token, device, 2).await.expect("the tab that took the lock signs in");
    // the old tab pushes what it captured before the lock went: refused and closed, nothing stored
    let op = maker.op("member.create", &scope, &new_id(1, [41; 10]), json!({"name": "Kai"}));
    let push = Frame::Push { batch: "stale".into(), ops: vec![op.clone()], restore: false };
    let _ = old.send(Message::Text(serde_json::to_string(&push).unwrap().into())).await;
    let mut said = None;
    while let Some(f) = next_frame(&mut old).await {
        match f {
            Frame::Error { code, .. } => said = Some(code),
            Frame::Ack { results, .. } => panic!("an older generation's push was answered: {results:?}"),
            _ => {}
        }
    }
    assert_eq!(said.as_deref(), Some("stale_tab"), "the old tab is told why, and closed");
    let stored: i64 = {
        let c = s.state.db.lock().unwrap();
        c.query_row("SELECT count(*) FROM op WHERE id = ?1", [&op.id], |r| r.get(0)).unwrap()
    };
    assert_eq!(stored, 0, "nothing of the older generation's push is stored");
    // a hello from the older generation is refused too
    assert_eq!(fenced_socket(&s, token, device, 1).await.err().as_deref(), Some("stale_tab"));
    // the newest generation pushes as usual
    let push = Frame::Push { batch: "current".into(), ops: vec![op.clone()], restore: false };
    new.send(Message::Text(serde_json::to_string(&push).unwrap().into())).await.unwrap();
    let accepted = loop {
        match next_frame(&mut new).await {
            Some(Frame::Ack { results, .. }) => break results.iter().any(|r| r.id == op.id && r.seq.is_some()),
            Some(_) => {}
            None => panic!("the current tab's socket closed"),
        }
    };
    assert!(accepted, "the current generation's push is stored");
    // and a hello without a generation (Android, an older web build) is not fenced
    let _plain = signed_socket(&s, token, device).await;
    s.state.shutdown();
}

/// Helper: drain all incoming frames on `d` until quiet, feeding each to `d.engine`, and return them.
async fn drain_frames(d: &mut Device, quiet: Duration) -> Vec<Frame> {
    drain_with_outbound(d, quiet).await.0
}

/// Helper: drain all incoming frames on `d` until quiet, returning `(incoming, outbound)`.
async fn drain_with_outbound(d: &mut Device, quiet: Duration) -> (Vec<Frame>, Vec<Frame>) {
    let mut got = Vec::new();
    let mut outbound = Vec::new();
    loop {
        let ws = d.ws.as_mut().unwrap();
        let msg = match tokio::time::timeout(quiet, ws.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => t,
            Ok(Some(Ok(_))) => continue,
            _ => return (got, outbound),
        };
        let f: Frame = serde_json::from_str(&msg).unwrap();
        if let Frame::Error { message, .. } = &f {
            panic!("server error: {message}");
        }
        got.push(f.clone());
        let out = d.engine.on_frame(&mut d.store, f);
        outbound.extend(out.iter().cloned());
        d.send(out).await;
    }
}

/// D-453 B2 Finding 1: a temporary grant + revoke, or channel create + immediate deny-everyone,
/// inside one push transaction must never persist or send a `gone` notice (live or on reconnect),
/// while a true loss of a previously readable channel in the same push still emits `gone`.
#[tokio::test(flavor = "multi_thread")]
async fn temporary_grant_or_create_revoked_in_one_push_emits_no_gone_notice() {
    let s = start().await;
    let owner = enrol(&s, auth::InviteKind::System, None, 101, "owner1").await;
    let member = enrol(&s, auth::InviteKind::Person, None, 102, "member1").await;
    let guest = enrol(&s, auth::InviteKind::Person, None, 103, "guest1").await;
    let mut phone = Device::new(&owner, 101);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let mut member_dev = Device::new(&member, 102);
    member_dev.engine.caps.push(chorus_core::sync::CAP_ACCESS1.into());
    member_dev.connect(&s).await;
    member_dev.drain(Q).await;
    let mut guest_dev = Device::new(&guest, 103);
    guest_dev.engine.caps.push(chorus_core::sync::CAP_ACCESS1.into());
    guest_dev.connect(&s).await;
    guest_dev.drain(Q).await;

    let http = reqwest::Client::new();
    let post = async |path: &str, who: &Value, body: Value| -> String {
        let url = format!("http://{}/api/v1{path}", s.base);
        let r = http.post(url).bearer_auth(who["session"].as_str().unwrap()).json(&body).send().await.unwrap();
        r.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string()
    };
    let owner_acct = phone.scope("account:");
    let follow = post("/follows", &member, json!({"target": "owner1"})).await;
    phone.drain(Q).await;
    phone.create("follow.accept", &owner_acct, &follow, json!({})).await;
    phone.drain(Q).await;

    let club =
        post("/spaces", &owner, json!({"kind": "shared", "name": "Club", "accounts": [member["account_id"]]})).await;
    let scope = format!("space:{club}");
    phone.drain(Q).await;
    member_dev.drain(Q).await;

    // Pre-existing channels: `ch_existing` is granted to guest before the batch; `ch_private` is not.
    let ch_existing = new_id(10, [1; 10]);
    let ch_private = new_id(10, [2; 10]);
    let ch_new_denied = new_id(10, [3; 10]);
    let guest_id = guest["account_id"].as_str().unwrap().to_string();
    phone
        .create("channel.create", &scope, &ch_existing, json!({"space_id": club, "kind": "text", "name": "existing"}))
        .await;
    phone
        .create("channel.create", &scope, &ch_private, json!({"space_id": club, "kind": "text", "name": "private"}))
        .await;
    phone
        .create(
            "channel.set_permission",
            &scope,
            &ch_existing,
            json!({"target_type": "account", "target_id": guest_id, "allow": ["view"], "deny": []}),
        )
        .await;
    phone.drain(Q).await;
    member_dev.drain(Q).await;
    guest_dev.drain(Q).await;

    // One multi-op push:
    // 1. Grant guest `ch_private` (not readable pre-tx) + immediately revoke it.
    // 2. Revoke guest `ch_existing` (WAS readable pre-tx -> must still get `gone`).
    // 3. Create `ch_new_denied` + immediately deny `view` to everyone (not readable pre-tx -> no `gone`).
    let ops = vec![
        phone.op(
            "channel.set_permission",
            &scope,
            &ch_private,
            json!({"target_type": "account", "target_id": guest_id, "allow": ["view"], "deny": []}),
        ),
        phone.op(
            "channel.set_permission",
            &scope,
            &ch_private,
            json!({"target_type": "account", "target_id": guest_id, "allow": [], "deny": ["view"]}),
        ),
        phone.op(
            "channel.set_permission",
            &scope,
            &ch_existing,
            json!({"target_type": "account", "target_id": guest_id, "allow": [], "deny": ["view"]}),
        ),
        phone.op("channel.create", &scope, &ch_new_denied, json!({"space_id": club, "kind": "text", "name": "secret"})),
        phone.op(
            "channel.set_permission",
            &scope,
            &ch_new_denied,
            json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["view"]}),
        ),
    ];
    let res = phone.push_raw(ops).await;
    assert!(res.iter().all(|r| r.error.is_none()), "all ops accepted: {res:?}");

    let guest_live = drain_frames(&mut guest_dev, Q).await;
    let member_live = drain_frames(&mut member_dev, Q).await;

    let guest_access_channels: Vec<String> = guest_live
        .iter()
        .filter_map(|f| match f {
            Frame::Access { channel, state, .. } if state == "gone" => Some(channel.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        guest_access_channels,
        vec![ch_existing.clone()],
        "guest must only get gone for pre-tx readable channel"
    );

    let member_access_channels: Vec<String> = member_live
        .iter()
        .filter_map(|f| match f {
            Frame::Access { channel, .. } => Some(channel.clone()),
            _ => None,
        })
        .collect();
    assert!(
        member_access_channels.is_empty(),
        "member must not get gone for channel created+denied in one push: {member_access_channels:?}"
    );

    // Reconnect both devices and verify `welcome.access` has the same exact set.
    guest_dev.disconnect();
    guest_dev.connect(&s).await;
    let guest_reconn = drain_frames(&mut guest_dev, Q).await;
    let guest_welcome = guest_reconn
        .iter()
        .find_map(|f| match f {
            Frame::Welcome { access, .. } => Some(access.list()),
            _ => None,
        })
        .expect("guest welcome");
    assert_eq!(guest_welcome.len(), 1);
    assert_eq!(guest_welcome[0].channel, ch_existing);
    assert_eq!(guest_welcome[0].state, "gone");

    member_dev.disconnect();
    member_dev.connect(&s).await;
    let member_reconn = drain_frames(&mut member_dev, Q).await;
    let member_welcome = member_reconn
        .iter()
        .find_map(|f| match f {
            Frame::Welcome { access, .. } => Some(access.list()),
            _ => None,
        })
        .expect("member welcome");
    assert!(member_welcome.is_empty(), "member welcome.access must stay empty: {member_welcome:?}");
}

/// D-453 B2 Finding 2: when a guest holds a soft-deleted channel A (and its thread T) alongside B:
/// 1. Revoking B drops the guest's entire space scope; A, T, and B must all get `gone` BEFORE `Scope { remove }`.
/// 2. Re-granting B (reverse transition) brings the space scope back; A and T must get `back`.
/// 3. An unrelated account override not naming `view` triggers `scope::refresh` and drops the scope when only
///    soft-deleted A remains; A and T must still get `gone` BEFORE `Scope { remove }`.
#[tokio::test(flavor = "multi_thread")]
async fn guest_scope_loss_with_soft_deleted_channel_emits_gone_for_whole_space() {
    let s = start().await;
    let owner = enrol(&s, auth::InviteKind::System, None, 111, "owner2").await;
    let guest = enrol(&s, auth::InviteKind::Person, None, 112, "guest2").await;
    let mut phone = Device::new(&owner, 111);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let mut guest_dev = Device::new(&guest, 112);
    guest_dev.engine.caps.push(chorus_core::sync::CAP_ACCESS1.into());
    guest_dev.connect(&s).await;
    guest_dev.drain(Q).await;

    let owner_acct = phone.scope("account:");
    let home = phone.scope("space:");
    let space_id = home.strip_prefix("space:").unwrap().to_string();
    let kai = new_id(1, [113; 10]);
    phone.create("member.create", &owner_acct, &kai, json!({"name": "Kai"})).await;
    let guest_id = guest["account_id"].as_str().unwrap().to_string();

    let ch_a = new_id(11, [1; 10]);
    let ch_b = new_id(11, [2; 10]);
    let msg_a = new_id(11, [3; 10]);
    let thread_t = new_id(11, [4; 10]);
    let msg_t = new_id(11, [5; 10]);
    phone.create("channel.create", &home, &ch_a, json!({"space_id": space_id, "kind": "text", "name": "A"})).await;
    phone.create("channel.create", &home, &ch_b, json!({"space_id": space_id, "kind": "text", "name": "B"})).await;
    phone
        .create(
            "channel.set_permission",
            &home,
            &ch_a,
            json!({"target_type": "account", "target_id": guest_id, "allow": ["view"], "deny": []}),
        )
        .await;
    phone
        .create(
            "channel.set_permission",
            &home,
            &ch_b,
            json!({"target_type": "account", "target_id": guest_id, "allow": ["view"], "deny": []}),
        )
        .await;
    let send_a = phone
        .create(
            "message.send",
            &home,
            &msg_a,
            json!({"channel_id": ch_a, "authors": [kai], "text": "in A", "entities": []}),
        )
        .await;
    phone
        .create(
            "channel.create",
            &home,
            &thread_t,
            json!({"space_id": space_id, "kind": "thread", "name": "T", "parent_message_id": msg_a}),
        )
        .await;
    let send_t = phone
        .create(
            "message.send",
            &home,
            &msg_t,
            json!({"channel_id": thread_t, "authors": [kai], "text": "in T", "entities": []}),
        )
        .await;
    phone.drain(Q).await;
    guest_dev.drain(Q).await;
    assert!(guest_dev.store.ops.contains_key(&send_a) && guest_dev.store.ops.contains_key(&send_t));

    // Soft-delete A. Guest still holds the space scope via B, and Receive still includes A and T.
    phone.create("channel.delete", &home, &ch_a, json!({})).await;
    phone.drain(Q).await;
    guest_dev.drain(Q).await;

    // Case 1 (forward): revoke B -> scope::refresh removes the whole space scope.
    phone
        .create(
            "channel.set_permission",
            &home,
            &ch_b,
            json!({"target_type": "account", "target_id": guest_id, "allow": [], "deny": ["view"]}),
        )
        .await;
    phone.drain(Q).await;
    let frames = drain_frames(&mut guest_dev, Q).await;
    let scope_pos = frames
        .iter()
        .position(|f| matches!(f, Frame::Scope { remove, .. } if remove.contains(&home)))
        .expect("Scope remove frame");
    let gone_before_scope: std::collections::BTreeSet<String> = frames[..scope_pos]
        .iter()
        .filter_map(|f| match f {
            Frame::Access { channel, state, .. } if state == "gone" => Some(channel.clone()),
            _ => None,
        })
        .collect();
    for ch in [&ch_a, &thread_t, &ch_b] {
        assert!(
            gone_before_scope.contains(ch),
            "expected gone for {ch} before Scope remove, got {gone_before_scope:?}"
        );
    }
    assert!(guest_dev.store.kept.contains_key(&send_a), "A's message must be kept hidden, not evicted");
    assert!(guest_dev.store.kept.contains_key(&send_t), "T's message must be kept hidden, not evicted");

    // Case 2 (reverse): re-grant B -> scope::refresh re-adds the space scope; A and T must get `back`.
    phone
        .create(
            "channel.set_permission",
            &home,
            &ch_b,
            json!({"target_type": "account", "target_id": guest_id, "allow": ["view"], "deny": []}),
        )
        .await;
    phone.drain(Q).await;
    let rev_frames = drain_frames(&mut guest_dev, Q).await;
    let backs: std::collections::BTreeSet<String> = rev_frames
        .iter()
        .filter_map(|f| match f {
            Frame::Access { channel, state, .. } if state == "back" => Some(channel.clone()),
            _ => None,
        })
        .collect();
    for ch in [&ch_a, &thread_t, &ch_b] {
        assert!(backs.contains(ch), "expected back for {ch} on reverse transition, got {backs:?}");
    }

    // Case 3 (unrelated override without naming `view`):
    // Soft-delete B as well so the guest holds ONLY soft-deleted channels (A and B) while still holding scope_access.
    // Then send a `send`-only `channel.set_permission` on a third channel C for this guest (never naming `view`).
    let ch_c = new_id(11, [6; 10]);
    phone.create("channel.create", &home, &ch_c, json!({"space_id": space_id, "kind": "text", "name": "C"})).await;
    phone.create("channel.delete", &home, &ch_b, json!({})).await;
    phone.drain(Q).await;
    guest_dev.drain(Q).await;
    assert!(guest_dev.store.scopes.contains(&home), "guest still holds scope before refresh");

    phone
        .create(
            "channel.set_permission",
            &home,
            &ch_c,
            json!({"target_type": "account", "target_id": guest_id, "allow": ["send"], "deny": []}),
        )
        .await;
    phone.drain(Q).await;
    let unrelated_frames = drain_frames(&mut guest_dev, Q).await;
    let scope_pos = unrelated_frames
        .iter()
        .position(|f| matches!(f, Frame::Scope { remove, .. } if remove.contains(&home)))
        .expect("unrelated override triggers scope::refresh and removes scope");
    let gone_before: std::collections::BTreeSet<String> = unrelated_frames[..scope_pos]
        .iter()
        .filter_map(|f| match f {
            Frame::Access { channel, state, .. } if state == "gone" => Some(channel.clone()),
            _ => None,
        })
        .collect();
    for ch in [&ch_a, &thread_t, &ch_b] {
        assert!(
            gone_before.contains(ch),
            "unrelated override must emit gone for {ch} before Scope remove, got {gone_before:?}"
        );
    }
    assert!(guest_dev.store.kept.contains_key(&send_a) && guest_dev.store.kept.contains_key(&send_t));
}

/// D-453 B2 Finding 3a: backup taken BEFORE a guest's first grant -> grant & sync messages ->
/// restore that older backup -> reconcile. The backup has neither the grant nor a `gone` row,
/// and the server must not enumerate hidden channels; the `access1` device must keep the
/// previously synced messages hidden in `kept` rather than forgetting/evicting them.
#[tokio::test(flavor = "multi_thread")]
async fn reconcile_after_backup_predating_first_grant_keeps_messages_hidden() {
    let s = start_file("access-reconcile-pregrant").await;
    let owner = enrol(&s, auth::InviteKind::System, None, 121, "owner3").await;
    let guest = enrol(&s, auth::InviteKind::Person, None, 122, "guest3").await;
    let mut phone = Device::new(&owner, 121);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let mut guest_dev = Device::new(&guest, 122);
    guest_dev.engine.caps.push(chorus_core::sync::CAP_ACCESS1.into());
    guest_dev.connect(&s).await;
    guest_dev.drain(Q).await;

    let owner_acct = phone.scope("account:");
    let home = phone.scope("space:");
    let space_id = home.strip_prefix("space:").unwrap().to_string();
    let kai = new_id(1, [123; 10]);
    let ch = new_id(12, [1; 10]);
    let ch_unseen = new_id(12, [9; 10]);
    phone.create("member.create", &owner_acct, &kai, json!({"name": "Kai"})).await;
    phone.create("channel.create", &home, &ch, json!({"space_id": space_id, "kind": "text", "name": "priv"})).await;
    phone
        .create("channel.create", &home, &ch_unseen, json!({"space_id": space_id, "kind": "text", "name": "unseen"}))
        .await;
    phone.drain(Q).await;

    // Backup BEFORE guest has EVER had the space or channel.
    let backups = common::TestDir::new("access-pregrant-backup");
    let backup = chorus_server::backup::create(&s.state.cfg, Some(backups.path())).unwrap();

    // Grant guest access AFTER the backup and sync a message.
    let guest_id = guest["account_id"].as_str().unwrap().to_string();
    phone
        .create(
            "channel.set_permission",
            &home,
            &ch,
            json!({"target_type": "account", "target_id": guest_id, "allow": ["view"], "deny": []}),
        )
        .await;
    let msg_id = new_id(12, [2; 10]);
    let sent = phone
        .create(
            "message.send",
            &home,
            &msg_id,
            json!({"channel_id": ch, "authors": [kai], "text": "synced after backup", "entities": []}),
        )
        .await;
    phone.drain(Q).await;
    guest_dev.drain(Q).await;
    assert!(guest_dev.store.ops.contains_key(&sent));

    // Restore the older backup (neither grant nor access_notice row exists).
    guest_dev.disconnect();
    guest_dev.engine = ClientEngine::new(guest["device_id"].as_str().unwrap());
    guest_dev.engine.caps.push(chorus_core::sync::CAP_ACCESS1.into());
    let mut cfg = s.state.cfg.clone();
    cfg.server.data_dir = backups.join("restored");
    chorus_server::backup::restore(&backup, &cfg.server.data_dir).unwrap();
    let conn = db::open(&cfg.db_path()).unwrap();
    let restored = serve_file(conn, cfg, backups).await;

    guest_dev.connect(&restored).await;
    let frames = drain_frames(&mut guest_dev, Q).await;
    let welcome = frames
        .iter()
        .find_map(|f| match f {
            Frame::Welcome { reconcile, access, scopes, .. } => Some((*reconcile, access.list(), scopes.clone())),
            _ => None,
        })
        .expect("reconcile welcome");
    assert!(welcome.0, "must be a reconcile welcome");
    assert!(
        welcome.1.iter().any(|n| n.channel == ch && n.state == "gone"),
        "known channel must get authoritative gone notice: {:?}",
        welcome.1
    );
    assert!(
        welcome.1.iter().all(|n| n.channel != ch_unseen),
        "server must never enumerate unseen channels: {:?}",
        welcome.1
    );
    assert!(!welcome.2.contains(&home), "restored backup has no grant for guest");

    let shown =
        model::project(guest_dev.store.confirmed()).rows.get("message").is_some_and(|rows| rows.contains_key(&msg_id));
    assert!(!shown, "message from ungranted space must not be shown");
    assert!(
        guest_dev.store.kept.contains_key(&sent),
        "previously synced message must be kept hidden on the access1 device, not evicted"
    );
}

/// D-453 B2 Round 2 High 1: backup has channel A granted to guest in space S (so S survives restore),
/// plus channel B (not yet granted) and unseen channel U. After backup, grant B in S and sync B.
/// Restore backup: space S survives with no pre-existing notice for B. On `reconcile`, the server
/// answers current channel eligibility for the device's already-known channels (without enumerating U)
/// so outbound pushes from `Welcome` onward contain ZERO ops from B.
#[tokio::test(flavor = "multi_thread")]
async fn reconcile_retained_space_never_pushes_restore_copies_from_lost_channel() {
    let s = start_file("access-reconcile-retained-space").await;
    let owner = enrol(&s, auth::InviteKind::System, None, 151, "owner6").await;
    let guest = enrol(&s, auth::InviteKind::Person, None, 152, "guest6").await;
    let mut phone = Device::new(&owner, 151);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let mut guest_dev = Device::new(&guest, 152);
    guest_dev.engine.caps.push(chorus_core::sync::CAP_ACCESS1.into());
    guest_dev.connect(&s).await;
    guest_dev.drain(Q).await;

    let owner_acct = phone.scope("account:");
    let home = phone.scope("space:");
    let space_id = home.strip_prefix("space:").unwrap().to_string();
    let guest_id = guest["account_id"].as_str().unwrap().to_string();
    let kai = new_id(1, [153; 10]);
    let ch_a = new_id(15, [1; 10]);
    let ch_b = new_id(15, [2; 10]);
    let ch_unseen = new_id(15, [3; 10]);
    phone.create("member.create", &owner_acct, &kai, json!({"name": "Kai"})).await;
    phone.create("channel.create", &home, &ch_a, json!({"space_id": space_id, "kind": "text", "name": "chan-a"})).await;
    let create_b = phone
        .create("channel.create", &home, &ch_b, json!({"space_id": space_id, "kind": "text", "name": "chan-b"}))
        .await;
    phone
        .create("channel.create", &home, &ch_unseen, json!({"space_id": space_id, "kind": "text", "name": "unseen"}))
        .await;
    // Guest has view on A BEFORE the backup, so space S survives restore.
    phone
        .create(
            "channel.set_permission",
            &home,
            &ch_a,
            json!({"target_type": "account", "target_id": guest_id, "allow": ["view"], "deny": []}),
        )
        .await;
    let msg_a_id = new_id(15, [4; 10]);
    let msg_a = phone
        .create(
            "message.send",
            &home,
            &msg_a_id,
            json!({"channel_id": ch_a, "authors": [kai], "text": "in A", "entities": []}),
        )
        .await;
    phone.drain(Q).await;
    guest_dev.drain(Q).await;
    assert!(guest_dev.store.ops.contains_key(&msg_a));

    // Backup with guest having A in space S, NOT B, and NO access_notice rows.
    let backups = common::TestDir::new("access-retained-space-backup");
    let backup = chorus_server::backup::create(&s.state.cfg, Some(backups.path())).unwrap();

    // After backup: grant B in the SAME space S, post in B, and sync B to guest.
    phone
        .create(
            "channel.set_permission",
            &home,
            &ch_b,
            json!({"target_type": "account", "target_id": guest_id, "allow": ["view"], "deny": []}),
        )
        .await;
    let msg_b_id = new_id(15, [5; 10]);
    let msg_b = phone
        .create(
            "message.send",
            &home,
            &msg_b_id,
            json!({"channel_id": ch_b, "authors": [kai], "text": "in B after backup", "entities": []}),
        )
        .await;
    phone.drain(Q).await;
    guest_dev.drain(Q).await;
    assert!(guest_dev.store.ops.contains_key(&msg_b));
    assert!(guest_dev.store.ops.contains_key(&create_b));

    // Restore the backup: space S survives in guest's scopes, no prior notice for B exists.
    guest_dev.disconnect();
    guest_dev.engine = ClientEngine::new(guest["device_id"].as_str().unwrap());
    guest_dev.engine.caps.push(chorus_core::sync::CAP_ACCESS1.into());
    let mut cfg = s.state.cfg.clone();
    cfg.server.data_dir = backups.join("restored");
    chorus_server::backup::restore(&backup, &cfg.server.data_dir).unwrap();
    let conn = db::open(&cfg.db_path()).unwrap();
    let restored = serve_file(conn, cfg, backups).await;

    guest_dev.connect(&restored).await;
    let (incoming, outbound) = drain_with_outbound(&mut guest_dev, Q).await;
    let welcome = incoming
        .iter()
        .find_map(|f| match f {
            Frame::Welcome { reconcile, access, scopes, .. } => Some((*reconcile, access.list(), scopes.clone())),
            _ => None,
        })
        .expect("reconcile welcome");
    assert!(welcome.0, "must be a reconcile welcome");
    assert!(welcome.2.contains(&home), "space S must survive restore in guest scopes");
    assert!(
        welcome.1.iter().any(|n| n.channel == ch_b && n.state == "gone"),
        "welcome must establish gone for known lost channel B: {:?}",
        welcome.1
    );
    assert!(
        welcome.1.iter().all(|n| n.channel != ch_unseen),
        "welcome must never enumerate unseen channel U: {:?}",
        welcome.1
    );

    // Inspect EVERY outbound push from Welcome onward: ZERO ops from B may be pushed.
    let pushed_b: Vec<&Op> = outbound
        .iter()
        .filter_map(|f| match f {
            Frame::Push { ops, .. } => Some(ops.iter()),
            _ => None,
        })
        .flatten()
        .filter(|o| {
            o.id == create_b
                || o.id == msg_b
                || o.entity_id.as_deref() == Some(ch_b.as_str())
                || o.payload.get("channel_id").and_then(|v| v.as_str()) == Some(ch_b.as_str())
        })
        .collect();
    assert!(pushed_b.is_empty(), "must push ZERO ops from lost channel B on reconcile, got: {pushed_b:?}");

    // Channel A remains visible; channel B is hidden and kept.
    let proj = model::project(guest_dev.store.visible());
    let msgs = proj.rows.get("message").expect("messages table");
    assert!(msgs.contains_key(&msg_a_id), "retained channel A must stay shown");
    assert!(!msgs.contains_key(&msg_b_id), "lost channel B must not be shown");
    assert!(guest_dev.store.kept.contains_key(&msg_b), "lost channel B message must be kept hidden");
    assert!(guest_dev.store.access.get(&ch_b).copied().unwrap_or(0) > 0, "persistent loss state recorded for B");
}

/// D-453 B2 Round 2 High 2: pre-0055 offline upgrade (empty `access_notice` log) for BOTH an
/// own-created channel and an other-created channel with mixed authors, a pending draft, reopen
/// from saved state, and clean restoration on re-grant.
#[tokio::test(flavor = "multi_thread")]
async fn pre_0055_upgrade_offline_creator_and_non_creator_with_draft_reopen_and_regrant() {
    let s = start().await;
    let owner = enrol(&s, auth::InviteKind::System, None, 161, "owner7").await;
    let member = enrol(&s, auth::InviteKind::Person, None, 162, "member7").await;
    let mut phone = Device::new(&owner, 161);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let mut member_dev = Device::new(&member, 162);
    member_dev.engine.caps.push(chorus_core::sync::CAP_ACCESS1.into());
    member_dev.connect(&s).await;
    member_dev.drain(Q).await;

    let http = reqwest::Client::new();
    let post = async |path: &str, who: &Value, body: Value| -> String {
        let url = format!("http://{}/api/v1{path}", s.base);
        let r = http.post(url).bearer_auth(who["session"].as_str().unwrap()).json(&body).send().await.unwrap();
        r.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string()
    };
    let owner_acct = phone.scope("account:");
    let kai = new_id(1, [163; 10]);
    phone.create("member.create", &owner_acct, &kai, json!({"name": "Kai"})).await;
    let follow = post("/follows", &member, json!({"target": "owner7"})).await;
    phone.drain(Q).await;
    phone.create("follow.accept", &owner_acct, &follow, json!({})).await;
    phone.drain(Q).await;
    let club =
        post("/spaces", &owner, json!({"kind": "shared", "name": "Club", "accounts": [member["account_id"]]})).await;
    let scope = format!("space:{club}");
    phone.drain(Q).await;
    member_dev.drain(Q).await;

    // Promote member to admin so they can create `ch_own`, then demote back to `member`.
    let member_id = member["account_id"].as_str().unwrap().to_string();
    phone.create("space.set_role", &scope, &club, json!({"account_id": member_id, "role": "admin"})).await;
    phone.drain(Q).await;
    member_dev.drain(Q).await;

    // Channel 1: created by MEMBER; Channel 2: created by OWNER; Channel 3: unseen by member.
    let ch_own = new_id(16, [1; 10]);
    let ch_other = new_id(16, [2; 10]);
    let ch_unseen = new_id(16, [3; 10]);
    member_dev
        .create("channel.create", &scope, &ch_own, json!({"space_id": club, "kind": "text", "name": "own-ch"}))
        .await;
    phone
        .create("channel.create", &scope, &ch_other, json!({"space_id": club, "kind": "text", "name": "other-ch"}))
        .await;
    phone.drain(Q).await;
    member_dev.drain(Q).await;
    phone.create("space.set_role", &scope, &club, json!({"account_id": member_id, "role": "member"})).await;
    phone.drain(Q).await;
    member_dev.drain(Q).await;

    // Mixed authors in BOTH channels.
    let own_by_member_id = new_id(16, [10; 10]);
    let own_by_member = member_dev
        .create(
            "message.send",
            &scope,
            &own_by_member_id,
            json!({"channel_id": ch_own, "authors": [], "text": "member in own-ch", "entities": []}),
        )
        .await;
    let own_by_owner_id = new_id(16, [11; 10]);
    let own_by_owner = phone
        .create(
            "message.send",
            &scope,
            &own_by_owner_id,
            json!({"channel_id": ch_own, "authors": [kai], "text": "owner in own-ch", "entities": []}),
        )
        .await;
    let other_by_member_id = new_id(16, [12; 10]);
    let other_by_member = member_dev
        .create(
            "message.send",
            &scope,
            &other_by_member_id,
            json!({"channel_id": ch_other, "authors": [], "text": "member in other-ch", "entities": []}),
        )
        .await;
    let other_by_owner_id = new_id(16, [13; 10]);
    let other_by_owner = phone
        .create(
            "message.send",
            &scope,
            &other_by_owner_id,
            json!({"channel_id": ch_other, "authors": [kai], "text": "owner in other-ch", "entities": []}),
        )
        .await;
    phone.drain(Q).await;
    member_dev.drain(Q).await;
    for op_id in [&own_by_member, &own_by_owner, &other_by_member, &other_by_owner] {
        assert!(member_dev.store.ops.contains_key(op_id));
    }

    // Member goes offline and drafts a pending message in each channel.
    member_dev.disconnect();
    let draft_own_id = new_id(16, [14; 10]);
    let draft_own = member_dev.queue(
        "message.send",
        &scope,
        &draft_own_id,
        json!({"channel_id": ch_own, "authors": [], "text": "draft in own-ch", "entities": []}),
    );
    let draft_other_id = new_id(16, [15; 10]);
    let draft_other = member_dev.queue(
        "message.send",
        &scope,
        &draft_other_id,
        json!({"channel_id": ch_other, "authors": [], "text": "draft in other-ch", "entities": []}),
    );

    // While member is offline: owner creates an unseen hidden channel and denies view on both known channels.
    phone
        .create("channel.create", &scope, &ch_unseen, json!({"space_id": club, "kind": "text", "name": "secret"}))
        .await;
    for ch in [&ch_own, &ch_other, &ch_unseen] {
        phone
            .create(
                "channel.set_permission",
                &scope,
                ch,
                json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["view"]}),
            )
            .await;
    }
    phone.drain(Q).await;

    // Simulate pre-0055 upgrade: empty `access_notice` table.
    {
        let c = s.state.db.lock().unwrap();
        c.execute("DELETE FROM access_notice", []).unwrap();
    }

    // Member reconnects after upgrade (non-reconcile).
    member_dev.connect(&s).await;
    let frames = drain_frames(&mut member_dev, Q).await;
    let welcome_access = frames
        .iter()
        .find_map(|f| match f {
            Frame::Welcome { reconcile, access, .. } => {
                assert!(!reconcile, "must be a non-reconcile reconnect");
                Some(access.list())
            }
            _ => None,
        })
        .expect("welcome");
    assert!(
        welcome_access.iter().any(|n| n.channel == ch_own && n.state == "gone"),
        "own-created channel must get gone notice: {welcome_access:?}"
    );
    assert!(
        welcome_access.iter().any(|n| n.channel == ch_other && n.state == "gone"),
        "other-created channel must get gone notice: {welcome_access:?}"
    );
    assert!(
        welcome_access.iter().all(|n| n.channel != ch_unseen),
        "unseen channel must never be enumerated: {welcome_access:?}"
    );
    // `welcome` must never persist rows into `access_notice` from client-supplied `known_channels`.
    {
        let c = s.state.db.lock().unwrap();
        let rows: i64 = c.query_row("SELECT count(*) FROM access_notice", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "upgrade welcome must not write access_notice rows from known_channels");
        let server_digest = chorus_server::digests::digest_in(&c, &member_id, &scope, None).unwrap();
        assert_eq!(
            member_dev.store.digest(&scope),
            server_digest,
            "client and server digests must converge while channels are denied"
        );
        assert!(
            member_dev.engine.repairs < u64::from(chorus_core::sync::REPAIR_ATTEMPTS),
            "digest convergence must not hit the repair cap: repairs={}",
            member_dev.engine.repairs
        );
    }

    // Also queue a fresh unsent draft while lost (not yet pushed) to verify pending draft hiding.
    let offline_draft_own_id = new_id(16, [16; 10]);
    let offline_draft_own = member_dev.queue(
        "message.send",
        &scope,
        &offline_draft_own_id,
        json!({"channel_id": ch_own, "authors": [], "text": "unsent draft in own-ch", "entities": []}),
    );
    let offline_draft_other_id = new_id(16, [17; 10]);
    let offline_draft_other = member_dev.queue(
        "message.send",
        &scope,
        &offline_draft_other_id,
        json!({"channel_id": ch_other, "authors": [], "text": "unsent draft in other-ch", "entities": []}),
    );

    let check_hidden = |store: &MemStore, label: &str| {
        assert!(store.access.get(&ch_own).copied().unwrap_or(0) > 0, "{label}: persistent loss for ch_own");
        assert!(store.access.get(&ch_other).copied().unwrap_or(0) > 0, "{label}: persistent loss for ch_other");
        for op_id in [&own_by_member, &own_by_owner, &other_by_member, &other_by_owner] {
            assert!(store.kept.contains_key(op_id), "{label}: mixed-author op {op_id} must be kept, not evicted");
            assert!(store.shown(op_id).is_none(), "{label}: mixed-author op {op_id} must be hidden");
        }
        for draft in [&draft_own, &draft_other, &offline_draft_own, &offline_draft_other] {
            assert!(store.shown(draft).is_none(), "{label}: pending draft {draft} must be hidden");
        }
        let proj = model::project(store.visible());
        let msgs = proj.rows.get("message");
        for msg_id in [
            &own_by_member_id,
            &own_by_owner_id,
            &other_by_member_id,
            &other_by_owner_id,
            &draft_own_id,
            &draft_other_id,
            &offline_draft_own_id,
            &offline_draft_other_id,
        ] {
            assert!(
                !msgs.is_some_and(|m| m.contains_key(msg_id)),
                "{label}: message {msg_id} must not appear in projection"
            );
        }
    };
    check_hidden(&member_dev.store, "after reconnect");

    // Reopen from persisted metadata + stored rows (ops + kept) via Replica::restore.
    let meta: MemStore = serde_json::from_str(&serde_json::to_string(&member_dev.store).unwrap()).unwrap();
    let saved_rows: Vec<Op> =
        member_dev.store.ops.values().chain(member_dev.store.kept.values()).map(|r| r.op().clone()).collect();
    let reopened = chorus_core::replica::Replica::restore(
        member["device_id"].as_str().unwrap(),
        162,
        Some(meta),
        saved_rows,
        None,
    );
    check_hidden(&reopened.store, "after reopen");

    // Re-grant view on BOTH channels: member receives live `back` and cleanly restores all 4 messages.
    for ch in [&ch_own, &ch_other] {
        phone
            .create(
                "channel.set_permission",
                &scope,
                ch,
                json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": []}),
            )
            .await;
    }
    phone.drain(Q).await;
    member_dev.drain(Q).await;

    assert!(member_dev.store.access.get(&ch_own).copied().unwrap_or(0) < 0, "ch_own must be back");
    assert!(member_dev.store.access.get(&ch_other).copied().unwrap_or(0) < 0, "ch_other must be back");
    let proj = model::project(member_dev.store.visible());
    let msgs = proj.rows.get("message").expect("messages table after re-grant");
    for msg_id in [&own_by_member_id, &own_by_owner_id, &other_by_member_id, &other_by_owner_id] {
        assert!(msgs.contains_key(msg_id), "message {msg_id} must be cleanly restored after re-grant");
    }
}

/// D-453 B2 Finding 3b: pre-0055 upgrade with an offline `access1` device (empty `access_notice` table)
/// keeps previously synced messages hidden both when a whole space was lost and when a channel inside
/// a retained space was lost while offline.
#[tokio::test(flavor = "multi_thread")]
async fn pre_0055_upgrade_with_offline_device_keeps_lost_chats_hidden() {
    let s = start().await;
    let owner = enrol(&s, auth::InviteKind::System, None, 131, "owner4").await;
    let member = enrol(&s, auth::InviteKind::Person, None, 132, "member4").await;
    let guest = enrol(&s, auth::InviteKind::Person, None, 133, "guest4").await;
    let mut phone = Device::new(&owner, 131);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let mut member_dev = Device::new(&member, 132);
    member_dev.engine.caps.push(chorus_core::sync::CAP_ACCESS1.into());
    member_dev.connect(&s).await;
    member_dev.drain(Q).await;
    let mut guest_dev = Device::new(&guest, 133);
    guest_dev.engine.caps.push(chorus_core::sync::CAP_ACCESS1.into());
    guest_dev.connect(&s).await;
    guest_dev.drain(Q).await;

    let http = reqwest::Client::new();
    let post = async |path: &str, who: &Value, body: Value| -> String {
        let url = format!("http://{}/api/v1{path}", s.base);
        let r = http.post(url).bearer_auth(who["session"].as_str().unwrap()).json(&body).send().await.unwrap();
        r.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string()
    };
    let owner_acct = phone.scope("account:");
    let kai = new_id(1, [134; 10]);
    phone.create("member.create", &owner_acct, &kai, json!({"name": "Kai"})).await;
    let follow = post("/follows", &member, json!({"target": "owner4"})).await;
    phone.drain(Q).await;
    phone.create("follow.accept", &owner_acct, &follow, json!({})).await;
    phone.drain(Q).await;
    let club =
        post("/spaces", &owner, json!({"kind": "shared", "name": "Club", "accounts": [member["account_id"]]})).await;
    let scope = format!("space:{club}");
    phone.drain(Q).await;
    member_dev.drain(Q).await;

    let ch_shared = new_id(13, [1; 10]);
    let ch_guest = new_id(13, [2; 10]);
    let guest_id = guest["account_id"].as_str().unwrap().to_string();
    phone.create("channel.create", &scope, &ch_shared, json!({"space_id": club, "kind": "text", "name": "mods"})).await;
    phone.create("channel.create", &scope, &ch_guest, json!({"space_id": club, "kind": "text", "name": "lobby"})).await;
    phone
        .create(
            "channel.set_permission",
            &scope,
            &ch_guest,
            json!({"target_type": "account", "target_id": guest_id, "allow": ["view"], "deny": []}),
        )
        .await;
    let msg_member_id = new_id(13, [3; 10]);
    let msg_member = phone
        .create(
            "message.send",
            &scope,
            &msg_member_id,
            json!({"channel_id": ch_shared, "authors": [kai], "text": "member msg", "entities": []}),
        )
        .await;
    let msg_guest_id = new_id(13, [4; 10]);
    let msg_guest = phone
        .create(
            "message.send",
            &scope,
            &msg_guest_id,
            json!({"channel_id": ch_guest, "authors": [kai], "text": "guest msg", "entities": []}),
        )
        .await;
    phone.drain(Q).await;
    member_dev.drain(Q).await;
    guest_dev.drain(Q).await;
    assert!(member_dev.store.ops.contains_key(&msg_member));
    assert!(guest_dev.store.ops.contains_key(&msg_guest));

    // Both devices go offline.
    member_dev.disconnect();
    guest_dev.disconnect();

    // Losses happen while offline (simulating pre-0055 server: clear `access_notice` after).
    phone
        .create(
            "channel.set_permission",
            &scope,
            &ch_shared,
            json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["view"]}),
        )
        .await;
    phone
        .create(
            "channel.set_permission",
            &scope,
            &ch_guest,
            json!({"target_type": "account", "target_id": guest_id, "allow": [], "deny": ["view"]}),
        )
        .await;
    phone.drain(Q).await;
    {
        let c = s.state.db.lock().unwrap();
        c.execute("DELETE FROM access_notice", []).unwrap();
    }

    // Reconnect after upgrade (non-reconcile welcome with empty `access`).
    guest_dev.connect(&s).await;
    guest_dev.drain(Q).await;
    assert!(
        !model::project(guest_dev.store.confirmed()).rows.get("message").is_some_and(|r| r.contains_key(&msg_guest_id))
    );
    assert!(guest_dev.store.kept.contains_key(&msg_guest), "offline guest's lost space message kept hidden");

    member_dev.connect(&s).await;
    member_dev.drain(Q).await;
    assert!(
        !model::project(member_dev.store.confirmed())
            .rows
            .get("message")
            .is_some_and(|r| r.contains_key(&msg_member_id))
    );
    assert!(
        member_dev.store.kept.contains_key(&msg_member),
        "offline member's lost channel message kept hidden on repair"
    );
}

/// D-453 B2 Finding 4: a `view`-only `space.set_permission` invalidates digests and sends `Access`+`Caught`
/// to `access1` peers, while preserving the exact legacy wire frame sequence (no extra `Caught`) for
/// non-`access1` peers. A `history`-naming `space.set_permission` still sends `Caught` to both.
#[tokio::test(flavor = "multi_thread")]
async fn view_only_space_permission_preserves_legacy_peer_frames() {
    let s = start().await;
    let owner = enrol(&s, auth::InviteKind::System, None, 141, "owner5").await;
    let legacy = enrol(&s, auth::InviteKind::Person, None, 142, "legacy5").await;
    let capable = enrol(&s, auth::InviteKind::Person, None, 143, "access5").await;
    let mut phone = Device::new(&owner, 141);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let mut legacy_dev = Device::new(&legacy, 142);
    legacy_dev.connect(&s).await;
    legacy_dev.drain(Q).await;
    let mut access_dev = Device::new(&capable, 143);
    access_dev.engine.caps.push(chorus_core::sync::CAP_ACCESS1.into());
    access_dev.connect(&s).await;
    access_dev.drain(Q).await;

    let http = reqwest::Client::new();
    let post = async |path: &str, who: &Value, body: Value| -> String {
        let url = format!("http://{}/api/v1{path}", s.base);
        let r = http.post(url).bearer_auth(who["session"].as_str().unwrap()).json(&body).send().await.unwrap();
        r.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string()
    };
    let owner_acct = phone.scope("account:");
    for (who, handle) in [(&legacy, "owner5"), (&capable, "owner5")] {
        let f = post("/follows", who, json!({"target": handle})).await;
        phone.drain(Q).await;
        phone.create("follow.accept", &owner_acct, &f, json!({})).await;
        phone.drain(Q).await;
    }
    let club = post(
        "/spaces",
        &owner,
        json!({"kind": "shared", "name": "Club", "accounts": [legacy["account_id"], capable["account_id"]]}),
    )
    .await;
    let scope = format!("space:{club}");
    phone.drain(Q).await;
    legacy_dev.drain(Q).await;
    access_dev.drain(Q).await;
    let ch = new_id(14, [1; 10]);
    phone.create("channel.create", &scope, &ch, json!({"space_id": club, "kind": "text", "name": "gen"})).await;
    phone.drain(Q).await;
    legacy_dev.drain(Q).await;
    access_dev.drain(Q).await;

    // Warm scope_digest for legacy peer so we can verify invalidation on view-only space.set_permission.
    {
        let c = s.state.db.lock().unwrap();
        let reader =
            chorus_server::access::read::Reader { account: legacy["account_id"].as_str().unwrap(), gated: false };
        let _ = chorus_server::digests::digest_for(&c, reader, &scope, None).unwrap();
        let cached: i64 = c
            .query_row(
                "SELECT count(*) FROM scope_digest WHERE scope=?1 AND account_id=?2",
                rusqlite::params![&scope, legacy["account_id"].as_str().unwrap()],
                |r| r.get(0),
            )
            .unwrap();
        assert!(cached > 0, "digest warmed");
    }

    // Push view-only `space.set_permission` (never naming `history`).
    phone
        .create(
            "space.set_permission",
            &scope,
            &club,
            json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["view"]}),
        )
        .await;
    phone.drain(Q).await;

    // Digest row was invalidated for correctness even though legacy peer gets no extra Caught.
    {
        let c = s.state.db.lock().unwrap();
        let cached: i64 = c
            .query_row(
                "SELECT count(*) FROM scope_digest WHERE scope=?1 AND account_id=?2",
                rusqlite::params![&scope, legacy["account_id"].as_str().unwrap()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cached, 0, "view-only space.set_permission must still invalidate scope_digest");
    }

    let legacy_frames = drain_frames(&mut legacy_dev, Q).await;
    let access_frames = drain_frames(&mut access_dev, Q).await;
    let tags = |fs: &[Frame]| -> Vec<&'static str> {
        fs.iter()
            .map(|f| match f {
                Frame::Access { .. } => "access",
                Frame::Ops { .. } => "ops",
                Frame::Caught { .. } => "caught",
                Frame::Scope { .. } => "scope",
                _ => "other",
            })
            .collect()
    };
    assert_eq!(tags(&legacy_frames), vec!["ops"], "legacy peer must receive only Ops (no Access, no extra Caught)");
    let access_tags = tags(&access_frames);
    let ops_pos = access_tags.iter().position(|&t| t == "ops").expect("access1 peer receives Ops");
    let caught_pos = access_tags.iter().position(|&t| t == "caught").expect("access1 peer receives Caught");
    assert!(
        ops_pos > 0 && access_tags[..ops_pos].iter().all(|&t| t == "access"),
        "access frames precede Ops: {access_tags:?}"
    );
    assert!(ops_pos < caught_pos, "Ops precedes Caught: {access_tags:?}");
    assert!(
        access_frames
            .iter()
            .any(|f| matches!(f, Frame::Access { channel, state, .. } if channel == &ch && state == "gone")),
        "access1 peer must receive gone for channel {ch}"
    );

    // Push a `history`-naming `space.set_permission` -> BOTH peers receive Caught.
    phone
        .create(
            "space.set_permission",
            &scope,
            &club,
            json!({"target_type": "role", "target_id": "everyone", "allow": ["history"], "deny": []}),
        )
        .await;
    phone.drain(Q).await;
    let legacy_hist = drain_frames(&mut legacy_dev, Q).await;
    let access_hist = drain_frames(&mut access_dev, Q).await;
    assert!(
        legacy_hist.iter().any(|f| matches!(f, Frame::Caught { .. })),
        "history-naming space.set_permission must still send Caught to legacy peers"
    );
    assert!(
        access_hist.iter().any(|f| matches!(f, Frame::Caught { .. })),
        "history-naming space.set_permission must send Caught to access1 peers"
    );
}

/// D-453 B2 Round 3 High 1: crafted `Hello.known_channels` probing a real hidden channel ID
/// (both inside the account's space and outside it) vs a nonexistent ID must return identical
/// `welcome.access` on both ordinary `Hello` and `reconcile`, persist ZERO `access_notice` rows,
/// and leave reconnects (empty `known_channels`) and a second device completely unaffected.
#[tokio::test(flavor = "multi_thread")]
async fn crafted_known_channels_cannot_probe_hidden_channels_or_poison_notice_log() {
    let s = start().await;
    let owner = enrol(&s, auth::InviteKind::System, None, 171, "owner8").await;
    let member = enrol(&s, auth::InviteKind::Person, None, 172, "member8").await;
    let member_acct = member["account_id"].as_str().unwrap().to_string();
    let member_second = enrol(&s, auth::InviteKind::Device, Some(&member_acct), 173, "").await;

    let mut phone = Device::new(&owner, 171);
    phone.connect(&s).await;
    phone.drain(Q).await;

    let http = reqwest::Client::new();
    let post = async |path: &str, who: &Value, body: Value| -> String {
        let url = format!("http://{}/api/v1{path}", s.base);
        let r = http.post(url).bearer_auth(who["session"].as_str().unwrap()).json(&body).send().await.unwrap();
        r.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string()
    };
    let owner_acct = phone.scope("account:");
    let follow = post("/follows", &member, json!({"target": "owner8"})).await;
    phone.drain(Q).await;
    phone.create("follow.accept", &owner_acct, &follow, json!({})).await;
    phone.drain(Q).await;

    // Space `club` includes `member`; `ch_hidden_in` is denied to everyone before member ever sees it.
    let club =
        post("/spaces", &owner, json!({"kind": "shared", "name": "Club", "accounts": [member["account_id"]]})).await;
    let club_scope = format!("space:{club}");
    // Space `secret_space` does NOT include `member`; `ch_hidden_out` exists there.
    let secret_space = post("/spaces", &owner, json!({"kind": "shared", "name": "Secret", "accounts": []})).await;
    let secret_scope = format!("space:{secret_space}");
    phone.drain(Q).await;

    let ch_hidden_in = new_id(17, [1; 10]);
    let ch_fake_in = new_id(17, [2; 10]);
    let ch_hidden_out = new_id(17, [3; 10]);
    let ch_fake_out = new_id(17, [4; 10]);
    phone
        .create("channel.create", &club_scope, &ch_hidden_in, json!({"space_id": club, "kind": "text", "name": "hid"}))
        .await;
    phone
        .create(
            "channel.set_permission",
            &club_scope,
            &ch_hidden_in,
            json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": ["view"]}),
        )
        .await;
    phone
        .create(
            "channel.create",
            &secret_scope,
            &ch_hidden_out,
            json!({"space_id": secret_space, "kind": "text", "name": "ext"}),
        )
        .await;
    phone.drain(Q).await;

    // Clear any notice created when `ch_hidden_in` was denied (simulate never-visible / pre-0055).
    {
        let c = s.state.db.lock().unwrap();
        c.execute("DELETE FROM access_notice", []).unwrap();
    }

    let send_hello = |who: &Value, known: chorus_core::sync::KnownChannels, reconcile: bool| {
        let base = s.base.clone();
        let device_id = who["device_id"].as_str().unwrap().to_string();
        let token = who["session"].as_str().unwrap().to_string();
        async move {
            let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
            let hello = Frame::Hello {
                device_id,
                token,
                epoch: if reconcile { Some("stale-epoch".into()) } else { None },
                cursors: Default::default(),
                view_seq: 0,
                digests: Default::default(),
                clock: ClockReading { wall: chorus_server::now_ms(), mono: None, boot_id: None },
                core: "0.1.0".into(),
                app: "test".into(),
                outbox: 0,
                window: None,
                fence: None,
                caps: vec![chorus_core::sync::CAP_ACCESS1.into()],
                known_channels: known,
                lost_channels: Default::default(),
            };
            ws.send(Message::Text(serde_json::to_string(&hello).unwrap().into())).await.unwrap();
            let msg = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap();
            let frame: Frame = serde_json::from_str(msg.to_text().unwrap()).unwrap();
            let _ = ws.close(None).await;
            match frame {
                Frame::Welcome { reconcile: r, access, .. } => {
                    assert_eq!(r, reconcile, "unexpected reconcile flag");
                    access.list()
                }
                other => panic!("expected Welcome, got {other:?}"),
            }
        }
    };

    let normalize = |list: Vec<chorus_core::sync::AccessNotice>, probed: &str| -> Vec<(String, String, bool)> {
        list.into_iter().map(|n| (n.space, n.state, n.channel == probed)).collect()
    };

    for reconcile in [false, true] {
        for proof in [vec![], vec![new_id(17, [9; 10])]] {
            let probe = |space: &String, ch: &String| [(space.clone(), [(ch.clone(), proof.clone())].into())].into();
            // Inside member's space (`can_space_view == true`).
            let real_in = send_hello(&member, probe(&club, &ch_hidden_in), reconcile).await;
            let fake_in = send_hello(&member, probe(&club, &ch_fake_in), reconcile).await;
            assert_eq!(
                normalize(real_in, &ch_hidden_in),
                normalize(fake_in, &ch_fake_in),
                "reconcile={reconcile}: real hidden vs nonexistent inside space must be indistinguishable"
            );

            // Outside member's spaces.
            let real_out = send_hello(&member, probe(&secret_space, &ch_hidden_out), reconcile).await;
            let fake_out = send_hello(&member, probe(&secret_space, &ch_fake_out), reconcile).await;
            assert_eq!(
                normalize(real_out, &ch_hidden_out),
                normalize(fake_out, &ch_fake_out),
                "reconcile={reconcile}: real hidden vs nonexistent outside space must be indistinguishable"
            );
        }
    }

    // Zero rows persisted in `access_notice`.
    {
        let c = s.state.db.lock().unwrap();
        let rows: i64 = c.query_row("SELECT count(*) FROM access_notice", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "crafted known_channels must persist ZERO access_notice rows");
    }

    // Reconnect with empty `known_channels` and second device both see empty `welcome.access`.
    for reconcile in [false, true] {
        assert!(send_hello(&member, Default::default(), reconcile).await.is_empty());
        assert!(send_hello(&member_second, Default::default(), reconcile).await.is_empty());
    }
}

/// What a stale-epoch upgrade must do for a member whose space survived (D-453 B2 round 4): the notice
/// table is empty, one known chat (with its thread) is denied and another is merely missing from the
/// backup. Nothing of the denied one is ever offered as a restore copy, the missing one comes back whole,
/// and a later grant while the device is away is heard. `cut`: the connection drops right after the
/// reconcile welcome, so the restore goes on over an ordinary hello.
async fn stale_epoch_upgrade_with_a_denied_and_a_missing_channel(name: &str, cut: bool) {
    let s = start_file(name).await;
    let owner = enrol(&s, auth::InviteKind::System, None, 181, "owner9").await;
    let member = enrol(&s, auth::InviteKind::Person, None, 182, "member9").await;
    let mut phone = Device::new(&owner, 181);
    phone.connect(&s).await;
    phone.drain(Q).await;
    let mut member_dev = Device::new(&member, 182);
    member_dev.engine.caps.push(chorus_core::sync::CAP_ACCESS1.into());
    member_dev.connect(&s).await;
    member_dev.drain(Q).await;

    let http = reqwest::Client::new();
    let post = async |path: &str, who: &Value, body: Value| -> String {
        let url = format!("http://{}/api/v1{path}", s.base);
        let r = http.post(url).bearer_auth(who["session"].as_str().unwrap()).json(&body).send().await.unwrap();
        r.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string()
    };
    let owner_acct = phone.scope("account:");
    let kai = new_id(1, [183; 10]);
    phone.create("member.create", &owner_acct, &kai, json!({"name": "Kai"})).await;
    let follow = post("/follows", &member, json!({"target": "owner9"})).await;
    phone.drain(Q).await;
    phone.create("follow.accept", &owner_acct, &follow, json!({})).await;
    phone.drain(Q).await;
    let club =
        post("/spaces", &owner, json!({"kind": "shared", "name": "Club", "accounts": [member["account_id"]]})).await;
    let scope = format!("space:{club}");
    phone.drain(Q).await;
    member_dev.drain(Q).await;

    // In the backup: a chat with both people's words, and a thread under one of them.
    let (ch_denied, ch_thread, ch_missing) = (new_id(18, [1; 10]), new_id(18, [2; 10]), new_id(18, [3; 10]));
    let (msg_root, msg_own, msg_reply) = (new_id(18, [4; 10]), new_id(18, [5; 10]), new_id(18, [6; 10]));
    let (msg_missing, msg_missing_own) = (new_id(18, [7; 10]), new_id(18, [8; 10]));
    let say = |channel: &str, authors: Value| json!({"channel_id": channel, "authors": authors, "text": "words", "entities": []});
    let mut denied_ops = Vec::new();
    denied_ops.push(
        phone
            .create("channel.create", &scope, &ch_denied, json!({"space_id": club, "kind": "text", "name": "mods"}))
            .await,
    );
    denied_ops.push(phone.create("message.send", &scope, &msg_root, say(&ch_denied, json!([kai]))).await);
    phone.drain(Q).await;
    denied_ops.push(
        phone
            .create(
                "channel.create",
                &scope,
                &ch_thread,
                json!({"space_id": club, "kind": "thread", "name": "aside", "parent_message_id": msg_root}),
            )
            .await,
    );
    phone.drain(Q).await;
    denied_ops.push(phone.create("message.send", &scope, &msg_reply, say(&ch_thread, json!([kai]))).await);
    phone.drain(Q).await;
    member_dev.drain(Q).await;
    denied_ops.push(member_dev.create("message.send", &scope, &msg_own, say(&ch_denied, json!([]))).await);
    member_dev.drain(Q).await;

    let backups = common::TestDir::new(&format!("{name}-backup"));
    let backup = chorus_server::backup::create(&s.state.cfg, Some(backups.path())).unwrap();

    // After it: a whole new chat, which only the member's device will still have.
    let mut missing_ops = vec![
        phone
            .create("channel.create", &scope, &ch_missing, json!({"space_id": club, "kind": "text", "name": "new"}))
            .await,
    ];
    missing_ops.push(phone.create("message.send", &scope, &msg_missing, say(&ch_missing, json!([kai]))).await);
    phone.drain(Q).await;
    member_dev.drain(Q).await;
    missing_ops.push(member_dev.create("message.send", &scope, &msg_missing_own, say(&ch_missing, json!([]))).await);
    member_dev.drain(Q).await;
    for id in denied_ops.iter().chain(&missing_ops) {
        assert!(member_dev.store.ops.get(id).is_some_and(|o| o.seq.is_some()), "{id} must be synced first");
    }
    member_dev.disconnect();
    phone.disconnect();

    let mut cfg = s.state.cfg.clone();
    cfg.server.data_dir = backups.join("restored");
    chorus_server::backup::restore(&backup, &cfg.server.data_dir).unwrap();
    let conn = db::open(&cfg.db_path()).unwrap();
    let restored = serve_file(conn, cfg, backups).await;

    // The owner's device was wiped; the restored server takes the chat from the member, before 0055.
    phone.store = MemStore::default();
    phone.engine = ClientEngine::new(owner["device_id"].as_str().unwrap());
    phone.connect(&restored).await;
    phone.drain(Q).await;
    let everyone = |deny: Value| json!({"target_type": "role", "target_id": "everyone", "allow": [], "deny": deny});
    phone.create("channel.set_permission", &scope, &ch_denied, everyone(json!(["view"]))).await;
    phone.drain(Q).await;
    restored.state.db.lock().unwrap().execute("DELETE FROM access_notice", []).unwrap();

    member_dev.connect(&restored).await;
    let mut outbound = Vec::new();
    let welcome = loop {
        let Some(frame) = next_frame(member_dev.ws.as_mut().unwrap()).await else { panic!("no welcome") };
        let out = member_dev.engine.on_frame(&mut member_dev.store, frame.clone());
        outbound.extend(out.iter().cloned());
        if let Frame::Welcome { reconcile, scopes, access, .. } = frame {
            assert!(reconcile && scopes.contains(&scope), "a reconcile that keeps the space");
            if !cut {
                member_dev.send(out).await;
            }
            break access.list();
        }
    };
    if cut {
        // nothing of what it offered arrived: the new epoch is saved, the copies still wait
        member_dev.disconnect();
        member_dev.connect(&restored).await;
    }
    let gone: std::collections::BTreeSet<&str> =
        welcome.iter().filter(|n| n.state == "gone").map(|n| n.channel.as_str()).collect();
    assert_eq!(gone, [ch_denied.as_str(), ch_thread.as_str()].into(), "gone: the denied chat and its thread only");
    let (frames, more) = drain_with_outbound(&mut member_dev, Q).await;
    if cut {
        let again = frames.iter().any(|f| matches!(f, Frame::Welcome { reconcile: false, .. }));
        assert!(again, "the second hello must be an ordinary one");
    }
    outbound.extend(more);

    // From the first batch on, every push.
    let pushed: std::collections::BTreeSet<&str> = outbound
        .iter()
        .filter_map(|f| match f {
            Frame::Push { ops, .. } => Some(ops),
            _ => None,
        })
        .flatten()
        .map(|o| o.id.as_str())
        .collect();
    for id in &denied_ops {
        assert!(!pushed.contains(id.as_str()), "{id} of the denied chat must never be offered");
        assert!(member_dev.store.kept.contains_key(id), "{id} of the denied chat must be kept");
    }
    for id in &missing_ops {
        assert!(pushed.contains(id.as_str()), "{id} of the missing chat must be offered");
        assert!(member_dev.store.ops.get(id).is_some_and(|o| o.seq.is_some()), "{id} must be confirmed again");
    }
    let shown = |d: &Device, message: &str| {
        model::project(d.store.visible()).rows.get("message").is_some_and(|m| m.contains_key(message))
    };
    assert!(shown(&member_dev, &msg_missing) && shown(&member_dev, &msg_missing_own));
    for message in [&msg_root, &msg_own, &msg_reply] {
        assert!(!shown(&member_dev, message));
    }
    phone.drain(Q).await;
    assert!(shown(&phone, &msg_missing) && shown(&phone, &msg_missing_own), "the chat is back for everybody");
    let digest = |d: &Device| d.store.digest(&scope);
    let member_id = member["account_id"].as_str().unwrap().to_string();
    let server = |s: &Server| {
        let c = s.state.db.lock().unwrap();
        let rows: i64 = c.query_row("SELECT count(*) FROM access_notice", [], |r| r.get(0)).unwrap();
        (rows, chorus_server::digests::digest_in(&c, &member_id, &scope, None).unwrap())
    };
    assert_eq!(server(&restored), (0, digest(&member_dev)), "no row written by a hello, and equal digests");

    // The loss was only ever said in the welcome: a grant made while the device is away is heard too.
    member_dev.disconnect();
    phone.create("channel.set_permission", &scope, &ch_denied, everyone(json!([]))).await;
    phone.drain(Q).await;
    member_dev.connect(&restored).await;
    member_dev.drain(Q).await;
    for message in [&msg_root, &msg_own, &msg_reply, &msg_missing] {
        assert!(shown(&member_dev, message), "{message} must show after the grant");
    }
    assert_eq!(server(&restored).1, digest(&member_dev));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stale_epoch_upgrade_never_offers_a_denied_channel_and_recovers_a_missing_one() {
    stale_epoch_upgrade_with_a_denied_and_a_missing_channel("access-stale-epoch", false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restore_cut_off_after_its_welcome_still_recovers_a_missing_channel() {
    stale_epoch_upgrade_with_a_denied_and_a_missing_channel("access-stale-epoch-cut", true).await;
}
