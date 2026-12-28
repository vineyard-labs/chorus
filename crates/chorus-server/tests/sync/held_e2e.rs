//! I2a2a step 5: held review end to end (IDENTITY §8, SYNC §7.3, D-544, D-546). A real server on a
//! data directory that is stopped, restarted, purged, backed up and restored, with `ident3` on through
//! its per-server switch; the account's devices are real core [`Replica`]s over real sockets, saved and
//! opened again as a host does. After every step a follower of the account must not see a held switch,
//! and at the end of each test every device agrees with the server on the held items, the own front,
//! the lineage and what may be erased, and no op a device wrote is lost.
use crate::common;

use std::collections::BTreeMap;
use std::time::Duration;

use base64::Engine as _;
use chorus_core::id::new_id;
use chorus_core::identity::held::HOLDS_ON;
use chorus_core::replica::{DeviceNow, NewOp, Replica};
use chorus_core::server_auth::Record;
use chorus_core::sync::{CAP_IDENT2, CAP_IDENT3, CAP_IDENT4, ClockReading, Frame, MemStore};
use chorus_server::config::Config;
use chorus_server::server_lock::ServerLock;
use chorus_server::{app, auth, backup, db, held};
use futures_util::{SinkExt, StreamExt};
use p256::pkcs8::EncodePublicKey;
use rusqlite::Connection;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub(crate) const Q: Duration = Duration::from_millis(300);

// ─── the server ──────────────────────────────────────────────────────────────

/// One server process on a data directory: stopped and started again on the same directory (a crash),
/// or on a directory a backup was restored into.
pub(crate) struct Srv {
    pub(crate) base: String,
    state: app::AppState,
    task: Option<tokio::task::JoinHandle<()>>,
    lock: Option<ServerLock>,
    cfg: Config,
}

pub(crate) fn config(data: std::path::PathBuf, backups: &std::path::Path) -> Config {
    let mut cfg = Config::default();
    cfg.server.data_dir = data;
    cfg.server.db_readers = 2;
    cfg.backup.dir = Some(backups.to_path_buf());
    cfg.security.rate_per_second = Some(0.0);
    cfg
}

/// Start a server on `cfg`'s data directory, as `chorus-server serve` opens it; `ident3` says
/// whether its lane threads run with held review's release gate on.
pub(crate) async fn serve(cfg: Config, ident3: bool) -> Srv {
    std::fs::create_dir_all(&cfg.server.data_dir).unwrap();
    let lock = ServerLock::hold(&cfg).unwrap();
    let conn = {
        let _g = held::set_ident3_for_test(ident3);
        chorus_server::open_for_server(&cfg, &lock).unwrap()
    };
    if db::meta(&conn, "instance_id").unwrap().is_none() {
        db::set_meta(&conn, "instance_id", "test").unwrap();
    }
    if db::meta(&conn, "epoch").unwrap().is_none() {
        db::set_meta(&conn, "epoch", "1").unwrap();
    }
    let state = app::Shared::new(conn, cfg.clone()).unwrap();
    state.ident3_for_test.store(ident3, std::sync::atomic::Ordering::Relaxed);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app::router(state.clone());
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Srv { base: format!("127.0.0.1:{}", addr.port()), state, task: Some(task), lock: Some(lock), cfg }
}

impl Srv {
    /// Stop at once: whatever a socket had queued and not written is lost, as in a crash.
    pub(crate) async fn stop(mut self) -> Config {
        self.halt().await;
        self.cfg.clone()
    }

    async fn halt(&mut self) {
        self.state.shutdown();
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
        // the socket tasks hold the state; give them a moment to see the stop and end
        tokio::time::sleep(Duration::from_millis(200)).await;
        self.lock.take();
    }

    pub(crate) fn conn(&self) -> chorus_server::db::Guard<'_> {
        self.state.db.lock().unwrap()
    }

    fn ident3(&self) -> bool {
        self.state.ident3_for_test.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl Drop for Srv {
    fn drop(&mut self) {
        self.state.shutdown();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

fn pubkey(seed: u8) -> String {
    let sk = p256::ecdsa::SigningKey::from_slice(&[seed; 32]).unwrap();
    base64::engine::general_purpose::STANDARD.encode(sk.verifying_key().to_public_key_der().unwrap().as_bytes())
}

pub(crate) async fn enrol(s: &Srv, kind: auth::InviteKind, seed: u8, handle: &str) -> Value {
    let code = {
        let c = s.conn();
        auth::create_invite(&c, kind, None, "t", auth::INVITE_TTL_MS, 1, chorus_server::now_ms()).unwrap()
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

/// A second device of `e`'s account, linked as the app links one.
pub(crate) async fn link(s: &Srv, e: &Value, seed: u8) -> Value {
    let http = reqwest::Client::new();
    let inv: Value = http
        .post(format!("http://{}/api/v1/devices/invite", s.base))
        .bearer_auth(e["session"].as_str().unwrap())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let body = json!({"code": inv["code"], "device": {"name": format!("dev{seed}"), "platform": "cli", "public_key": pubkey(seed)}});
    let r = http.post(format!("http://{}/api/v1/auth/redeem", s.base)).json(&body).send().await.unwrap();
    assert_eq!(r.status(), 201);
    r.json().await.unwrap()
}

// ─── a device ────────────────────────────────────────────────────────────────

/// One of the account's devices: a core replica that states `ident3`, saved after every frame.
pub(crate) struct Dev {
    name: &'static str,
    token: String,
    device_id: String,
    pub(crate) replica: Replica,
    ws: Option<Ws>,
    meta: Option<MemStore>,
    pub(crate) rows: BTreeMap<String, Record>,
    hlc: Option<chorus_core::hlc::Hlc>,
    /// Every op this device wrote.
    wrote: Vec<String>,
    /// Held evidence frames received over its lifetime.
    evidence_frames: usize,
}

fn caps() -> Vec<String> {
    vec![CAP_IDENT2.into(), CAP_IDENT3.into(), CAP_IDENT4.into()]
}

impl Dev {
    pub(crate) fn new(name: &'static str, e: &Value, node: u32) -> Dev {
        let device_id = e["device_id"].as_str().unwrap().to_string();
        let mut replica = Replica::new(&device_id, node);
        replica.set_caps(caps());
        Dev {
            name,
            token: e["session"].as_str().unwrap().into(),
            device_id,
            replica,
            ws: None,
            meta: None,
            rows: BTreeMap::new(),
            hlc: None,
            wrote: Vec::new(),
            evidence_frames: 0,
        }
    }

    async fn send(&mut self, frames: Vec<Frame>) {
        let Some(ws) = self.ws.as_mut() else { return };
        for f in frames {
            if ws.send(Message::Text(serde_json::to_string(&f).unwrap().into())).await.is_err() {
                return;
            }
        }
    }

    pub(crate) async fn connect(&mut self, s: &Srv) {
        self.connect_to(&s.base).await;
    }

    /// Connect to a server by its address.
    pub(crate) async fn connect_to(&mut self, base: &str) {
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/api/v1/sync")).await.unwrap();
        self.ws = Some(ws);
        let clock = ClockReading { wall: chorus_server::now_ms(), mono: None, boot_id: None };
        let hello = self.replica.connect(clock, &self.token);
        self.send(vec![hello]).await;
    }

    /// The socket goes away unread (a crash, a lost network): what the server had queued is lost.
    pub(crate) fn drop_socket(&mut self) {
        self.ws = None;
        self.replica.disconnect();
        self.save();
    }

    /// One frame from the server, handled; `None` once the socket is closed, or the server has nothing more: it was
    /// quiet for `quiet` and then answered a ping before it sent anything else. Quiet alone also means a server that
    /// has not got to our frames yet, on a machine busy with other builds.
    pub(crate) async fn step(&mut self, quiet: Duration) -> Option<Frame> {
        let ws = self.ws.as_mut()?;
        let (next, asked) = match tokio::time::timeout(quiet, ws.next()).await {
            Ok(next) => (next, false),
            Err(_) => {
                let clock = ClockReading { wall: chorus_server::now_ms(), mono: None, boot_id: None };
                self.send(vec![Frame::Ping { clock }]).await;
                (tokio::time::timeout(PATIENCE, self.ws.as_mut()?.next()).await.expect("no answer to a ping"), true)
            }
        };
        let msg = match next {
            Some(Ok(Message::Text(t))) => t,
            Some(Ok(_)) => return Some(Frame::Pong { server_time: 0 }),
            _ => return None,
        };
        let f: Frame = serde_json::from_str(&msg).unwrap();
        if asked && matches!(f, Frame::Pong { .. }) {
            return None;
        }
        if let Frame::Error { message, .. } = &f {
            panic!("{}: server error: {message}", self.name);
        }
        if matches!(f, Frame::HeldEvidence { .. }) {
            self.evidence_frames += 1;
        }
        let out = self.replica.on_frame(f.clone(), chorus_server::now_ms());
        self.save();
        self.send(out).await;
        Some(f)
    }

    pub(crate) async fn drain(&mut self) {
        while self.step(Q).await.is_some() {}
    }

    /// What the server sends until the socket is quiet, but for its pings.
    pub(crate) async fn frames(&mut self) -> Vec<Frame> {
        let mut out = Vec::new();
        while let Some(f) = self.step(Q).await {
            if !matches!(f, Frame::Pong { .. }) {
                out.push(f);
            }
        }
        out
    }

    /// Save what changed, as a host does after each call.
    fn save(&mut self) {
        let c = self.replica.take_record_changes();
        for r in c.ops {
            self.rows.insert(r.id.clone(), r);
        }
        for id in c.removed {
            self.rows.remove(&id);
        }
        if c.meta.is_some() {
            self.meta = c.meta;
        }
        self.hlc = Some(c.hlc_last);
    }

    /// The app is closed and opened again from what it saved.
    pub(crate) fn reload(&mut self) {
        self.save();
        self.ws = None;
        let rows: Vec<Record> = self.rows.values().cloned().collect();
        self.replica = Replica::restore(&self.device_id, 7, self.meta.clone(), rows, self.hlc);
        self.replica.set_caps(caps());
    }

    pub(crate) fn account(&self) -> String {
        self.replica.store.account.clone().expect("welcomed")
    }

    pub(crate) fn own_scope(&self) -> String {
        format!("account:{}", self.account())
    }

    /// Write an op as the app does; sent at once if connected.
    pub(crate) async fn write(&mut self, kind: &str, scope: &str, entity: Option<&str>, payload: Value) -> String {
        let n = NewOp {
            kind: kind.into(),
            scope: scope.into(),
            entity_id: entity.map(str::to_string),
            payload,
            member_id: None,
            user_time: None,
        };
        let d = DeviceNow { now: chorus_server::now_ms(), tz_offset_min: 0, mono: None, boot_id: None };
        let (op, out) = self.replica.create(n, &d, rand::random()).unwrap();
        self.save();
        self.send(out).await;
        self.wrote.push(op.id.clone());
        op.id
    }

    /// Write `ops` (as the apps' `RemapOp`s: with ids of their own) as one unit, through the hosts' own call.
    pub(crate) async fn write_unit(&mut self, ops: &Value) {
        let mut host = chorus_core::api::JsonReplica::new(&self.device_id, 0);
        std::mem::swap(&mut host.0, &mut self.replica);
        let now = json!({"now": chorus_server::now_ms(), "tz_offset_min": 0}).to_string();
        let out = host.create_unit(&ops.to_string(), &now);
        std::mem::swap(&mut host.0, &mut self.replica);
        let out: Value = serde_json::from_str(&out.unwrap()).unwrap();
        self.save();
        let frames = out["frames"].as_array().unwrap().iter();
        let frames = frames.map(|f| serde_json::from_str(f.as_str().unwrap()).unwrap()).collect();
        self.send(frames).await;
        self.wrote.extend(ops.as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap().to_string()));
    }
}

// ─── the account's front and held changes ────────────────────────────────────

/// What a test writes for the held account: members, held review on, a split, an applied switch.
pub(crate) struct Setup {
    members: BTreeMap<&'static str, String>,
}

impl Setup {
    pub(crate) fn id(&self, name: &str) -> &str {
        &self.members[name]
    }
}

pub(crate) async fn member(d: &mut Dev, name: &str) -> String {
    let id = new_id(chorus_server::now_ms() as u64, rand::random());
    let scope = d.own_scope();
    d.write("member.create", &scope, Some(&id), json!({"name": name})).await;
    id
}

/// A switch to `who`, a second ago.
pub(crate) async fn switch(d: &mut Dev, who: &str) -> String {
    let acct = d.account();
    let scope = d.own_scope();
    let at = chorus_server::now_ms() - 1000;
    let entries = json!([{"subject_type": "member", "subject_id": who, "layer_id": "front"}]);
    d.write("front.change", &scope, Some(&acct), json!({"action": "switch", "effective_at": at, "entries": entries}))
        .await
}

/// Members `names` (the first is split into the next two), held review on, the split, and a switch
/// to `fronting`. After this, a switch naming the split member is held `lineage` (IDENTITY §8.1).
pub(crate) async fn held_account(d: &mut Dev, names: [&'static str; 4]) -> Setup {
    let mut members = BTreeMap::new();
    for n in names {
        members.insert(n, member(d, n).await);
    }
    d.drain().await;
    let scope = d.own_scope();
    d.write("pref.set", &scope, None, json!({"device": "", "key": HOLDS_ON, "value": true})).await;
    d.drain().await;
    let [split, a, b, _] = names;
    let rm = new_id(chorus_server::now_ms() as u64, rand::random());
    let payload = json!({
        "effective_at": chorus_server::now_ms() - 60_000,
        "scope": "partial",
        "entries": [{"id": "e1", "from": [members[split]], "to": [members[a], members[b]], "mode": "recreated", "past": "heirs"}],
    });
    d.write("remap.create", &scope, Some(&rm), payload).await;
    d.drain().await;
    let fronting = members[names[3]].clone();
    switch(d, &fronting).await;
    d.drain().await;
    Setup { members }
}

// ─── what everyone must agree on ─────────────────────────────────────────────

/// The device shows what the server shows: held items, own front, lineage, and the erase answer of
/// every item.
pub(crate) fn agree(s: &Srv, d: &mut Dev, tag: &str) {
    let acct = d.account();
    let _g = held::set_ident3_for_test(s.ident3());
    let conn = s.conn();
    let ledger = held::load_whole_ledger(&conn, &acct).unwrap();
    let want = ledger.as_ref().map(|l| l.items.clone()).unwrap_or_default();
    let pulling = d.replica.own_scope_pulling();
    let view = d.replica.held_view_for_erase().cloned();
    assert_eq!(chorus_core::replica::held::items(view.as_ref()), want, "{tag}: {}'s held items", d.name);
    for item in &want {
        let server = ledger.as_ref().is_some_and(|l| l.never_applied.contains(&item.op_id));
        let device = chorus_core::replica::held::can_erase(view.as_ref(), &item.item_id, pulling);
        assert_eq!(device, server, "{tag}: {} may erase {}", d.name, item.item_id);
    }
    let server = chorus_server::fronts::current(&conn, &acct).unwrap();
    let device = d.replica.projection().front_systems.get(&acct).cloned();
    assert_eq!(
        device.as_ref().map(|c| (&c.system, &c.resolved)),
        server.as_ref().map(|c| (&c.system, &c.resolved)),
        "{tag}: {}'s own front",
        d.name
    );
    let lineage = chorus_server::remap::load(&conn, &acct).unwrap();
    assert_eq!(d.replica.remaps(&acct), lineage.remaps, "{tag}: {}'s lineage", d.name);
}

/// A device may never offer to erase what the server would refuse (at any step, settled or not).
fn never_erases_more(s: &Srv, d: &mut Dev, tag: &str) {
    let acct = d.account();
    let _g = held::set_ident3_for_test(s.ident3());
    let conn = s.conn();
    let ledger = held::load_whole_ledger(&conn, &acct).unwrap();
    let pulling = d.replica.own_scope_pulling();
    let view = d.replica.held_view_for_erase().cloned();
    for item in chorus_core::replica::held::items(view.as_ref()) {
        if chorus_core::replica::held::can_erase(view.as_ref(), &item.item_id, pulling) {
            let ok = ledger.as_ref().is_some_and(|l| l.never_applied.contains(&item.op_id));
            assert!(ok, "{tag}: {} offers to erase {} which the server refuses", d.name, item.item_id);
        }
    }
}

/// At any step, catching up or not: the device shows as applied nothing the server holds out now (a
/// replacement it did not select included), apart from its own writes not yet acked, and offers no
/// erase the server would refuse (step 4 fixes: rule 1 and `canEraseHeld`, frame by frame).
pub(crate) fn own_view_holds(s: &Srv, d: &mut Dev, tag: &str) {
    let acct = d.account();
    let scope = d.own_scope();
    {
        let _g = held::set_ident3_for_test(s.ident3());
        let ledger = held::load_ledger(&s.conn(), &acct).unwrap();
        let (out, chosen) = match &ledger {
            Some(l) => (
                l.mask.out.iter().chain(&l.excluded_reversals).cloned().collect::<std::collections::BTreeSet<_>>(),
                l.mask.selected.clone(),
            ),
            None => Default::default(),
        };
        let refused = d.replica.refusals();
        let view = d.replica.held_view().cloned();
        let (hidden, selected) = view.map(|v| (v.overlay.hidden, v.overlay.selected)).unwrap_or_default();
        for (id, r) in &d.rows {
            let o = r.op();
            if o.scope != scope || refused.contains_key(id) || chorus_core::op::is_purged(&o.payload) {
                continue;
            }
            let own_unacked = o.seq.is_none() && d.wrote.contains(id) && !d.replica.store.restoring.contains(id);
            if own_unacked {
                continue;
            }
            assert!(!out.contains(id) || hidden.contains(id), "{tag}: {} shows {} {id}, held out", d.name, o.kind);
            assert!(
                !selected.contains(id) || chosen.contains(id),
                "{tag}: {} takes the replacement {id}, not selected",
                d.name
            );
        }
    }
    never_erases_more(s, d, tag);
}

/// No op a device wrote is lost: the server has every one (a purged one as its tombstone), except
/// one the server refused (the device shows that refusal).
pub(crate) fn none_lost(s: &Srv, devices: &[&Dev], tag: &str) {
    let conn = s.conn();
    for d in devices {
        let refused = d.replica.refusals();
        for id in &d.wrote {
            if refused.contains_key(id) {
                continue;
            }
            let kind = d.rows.get(id).map(|r| format!("{r:?}").chars().take(300).collect::<String>());
            assert!(
                chorus_server::oplog::by_id(&conn, id).unwrap().is_some(),
                "{tag}: {}'s op {id} is lost: {kind:?}",
                d.name
            );
        }
    }
}

/// Everything that holds a follower's view of the account: the rows naming `follower`, as text.
fn follower_rows(conn: &Connection, follower: &str) -> Vec<String> {
    let tables = ["follower_front_view", "follower_front_log", "notification", "space_front_view"];
    let mut out = Vec::new();
    for t in tables {
        let Ok(mut st) = conn.prepare(&format!("SELECT * FROM {t}")) else { continue };
        let n = st.column_count();
        let rows = st
            .query_map([], |r| {
                let mut line = String::new();
                for i in 0..n {
                    let v: rusqlite::types::Value = r.get(i)?;
                    line.push_str(&format!("{v:?}|"));
                }
                Ok(line)
            })
            .unwrap();
        out.extend(rows.map(Result::unwrap).filter(|l| l.contains(follower)).map(|l| format!("{t}: {l}")));
    }
    out
}

/// A follower of an account: who follows, and whom.
pub(crate) struct Watch {
    pub(crate) follower: String,
    pub(crate) target: String,
}

/// The follower sees nothing of `held` (member ids and names), at this step and at any time later:
/// every planned reveal is delivered now (as the server's notifier loop delivers it once due), then
/// what the follower reads (`notifier::follower_view`, its revealed history) and every row kept for
/// it are searched. When `sees` names a member the follower must see, the check is not vacuous.
pub(crate) fn follower_never_sees(s: &Srv, w: &Watch, held: &[&str], sees: Option<&str>, tag: &str) {
    let _g = held::set_ident3_for_test(s.ident3());
    let conn = s.conn();
    chorus_server::notifier::process_due(&conn, chorus_server::now_ms() + 86_400_000).unwrap();
    let mut rows = follower_rows(&conn, &w.follower);
    if let Some(v) = chorus_server::notifier::follower_view(&conn, &w.follower, &w.target).unwrap() {
        rows.push(format!("view: {v}"));
    }
    for h in held {
        let leak: Vec<&String> = rows.iter().filter(|r| r.contains(h)).collect();
        assert!(leak.is_empty(), "{tag}: the follower sees held {h}: {leak:#?}");
    }
    if let Some(m) = sees {
        let view = rows.iter().filter(|r| r.starts_with("view: ") || r.starts_with("follower_front_view"));
        assert!(view.clone().any(|r| r.contains(m)), "{tag}: the follower should see {m}: {rows:#?}");
    }
}

/// `friend` follows the account `handle`; `phone` (one of its devices) accepts.
pub(crate) async fn follow(s: &Srv, friend: &Value, phone: &mut Dev, handle: &str) {
    let http = reqwest::Client::new();
    let r = http
        .post(format!("http://{}/api/v1/follows", s.base))
        .bearer_auth(friend["session"].as_str().unwrap())
        .json(&json!({"target": handle}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let id = r.json::<Value>().await.unwrap()["id"].as_str().unwrap().to_string();
    phone.drain().await;
    let scope = phone.own_scope();
    phone.write("follow.accept", &scope, Some(&id), json!({})).await;
    phone.drain().await;
    // switches reach the follower at once
    let prefs = json!({"delay": {"min_s": 0, "max_s": 0}});
    let r = http
        .put(format!("http://{}/api/v1/follows/{id}/prefs", s.base))
        .bearer_auth(friend["session"].as_str().unwrap())
        .json(&prefs)
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success(), "{}", r.status());
}

/// How long a test waits for what must come, however busy the PC is.
const PATIENCE: Duration = Duration::from_secs(60);

/// Wait until the server has op `id` (it was committed).
pub(crate) async fn committed(s: &Srv, id: &str) {
    let start = std::time::Instant::now();
    while start.elapsed() < PATIENCE {
        if chorus_server::oplog::by_id(&s.conn(), id).unwrap().is_some() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the server never committed {id}");
}

/// Read what the server sends `d`, which has something to send itself, until the server has op `id`.
pub(crate) async fn committed_by(s: &Srv, d: &mut Dev, id: &str) {
    let start = std::time::Instant::now();
    while chorus_server::oplog::by_id(&s.conn(), id).unwrap().is_none() {
        assert!(start.elapsed() < PATIENCE, "the server never committed {id} of {}", d.name);
        if d.step(Q).await.is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// Read what the server sends `d` until it has every op of `ids` and the held items the server has now, and
/// then until the socket is quiet. A quiet socket alone may only mean that the server is still busy.
pub(crate) async fn caught_up(s: &Srv, d: &mut Dev, ids: &[String]) {
    let start = std::time::Instant::now();
    loop {
        d.drain().await;
        let missing: Vec<&String> = ids.iter().filter(|id| !d.rows.contains_key(*id)).collect();
        let items = chorus_core::replica::held::items(d.replica.held_view_for_erase());
        if missing.is_empty() && items == held_items(s, &d.account()) {
            return;
        }
        assert!(start.elapsed() < PATIENCE, "{} never got {missing:?}, or the held items; it has {items:?}", d.name);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

pub(crate) fn held_items(s: &Srv, account: &str) -> Vec<chorus_core::identity::held::HeldItem> {
    let _g = held::set_ident3_for_test(s.ident3());
    held::load_whole_ledger(&s.conn(), account).unwrap().map(|l| l.items).unwrap_or_default()
}

// ─── 1. a crash after the commit, and a stale device after a purge ──────────

/// The server commits a held switch and stops before its ack or the evidence goes out; the device
/// sends it again to the restarted server. Then the operator purges that op while another device,
/// offline, still holds evidence that names it; that device comes back.
#[tokio::test(flavor = "multi_thread")]
async fn e2e_crash_after_commit_and_stale_device_purge() {
    let dir = common::TestDir::new("held-e2e-crash");
    let cfg = config(dir.join("data"), &dir.join("backups"));
    let mut s = serve(cfg, true).await;
    let sys = enrol(&s, auth::InviteKind::System, 51, "stars").await;
    let friend = enrol(&s, auth::InviteKind::Person, 52, "alex").await;
    let watch = Watch {
        follower: friend["account_id"].as_str().unwrap().to_string(),
        target: sys["account_id"].as_str().unwrap().to_string(),
    };
    let lap = link(&s, &sys, 53).await;
    let mut phone = Dev::new("phone", &sys, 1);
    let mut laptop = Dev::new("laptop", &lap, 2);
    phone.connect(&s).await;
    phone.drain().await;
    follow(&s, &friend, &mut phone, "stars").await;
    let set = held_account(&mut phone, ["Zed", "Zia", "Zoe", "Kit"]).await;
    laptop.connect(&s).await;
    laptop.drain().await;
    phone.drain().await;
    let held = [set.id("Zed"), set.id("Zia"), set.id("Zoe"), "Zed", "Zia", "Zoe"];
    follower_never_sees(&s, &watch, &held, Some(set.id("Kit")), "set up");
    agree(&s, &mut phone, "set up");
    agree(&s, &mut laptop, "set up");
    assert!(phone.evidence_frames > 0, "the phone reads held evidence");

    // the laptop goes offline with the evidence it has
    laptop.drop_socket();
    // the phone switches to Zed (split: held `lineage`); the server commits it and stops before the
    // ack or the evidence is written to the socket
    let zed = set.id("Zed").to_string();
    let held_switch = switch(&mut phone, &zed).await;
    committed(&s, &held_switch).await;
    phone.drop_socket();
    follower_never_sees(&s, &watch, &held, None, "committed, unacknowledged");
    let cfg = s.stop().await;

    // restarted on the same directory: the phone, opened again, sends its outbox again
    s = serve(cfg, true).await;
    follower_never_sees(&s, &watch, &held, Some(set.id("Kit")), "restarted");
    phone.reload();
    phone.connect(&s).await;
    phone.drain().await;
    follower_never_sees(&s, &watch, &held, None, "the phone is back");
    agree(&s, &mut phone, "after the crash");
    {
        let _g = held::enable_ident3_for_test();
        let ledger = held::load_whole_ledger(&s.conn(), &phone.account()).unwrap().unwrap();
        assert!(ledger.items.iter().any(|i| i.op_id == held_switch), "the switch to Zed is held");
    }

    // the laptop came back once, took the evidence naming the held switch, and went offline again
    laptop.reload();
    laptop.connect(&s).await;
    laptop.drain().await;
    agree(&s, &mut laptop, "the laptop has the held switch");
    laptop.drop_socket();
    phone.drop_socket();

    // the operator purges the held switch with the server stopped
    let cfg = s.stop().await;
    {
        let _g = held::enable_ident3_for_test();
        let lock = ServerLock::hold(&cfg).unwrap();
        let mut conn = chorus_server::open_for_server(&cfg, &lock).unwrap();
        chorus_server::purge::run(&cfg, &mut conn, &chorus_server::purge::Target::Op(held_switch.clone()), "test")
            .unwrap();
    }
    s = serve(cfg, true).await;
    // a purged front op takes the follower rows of its author with it (D-461): nothing is shown
    follower_never_sees(&s, &watch, &held, None, "purged");

    // the laptop, holding evidence that names a purged op, comes back
    // offline and while catching up, it never offers to erase the purged op (step 4 review M3) nor
    // shows what the server holds out: checked after every frame
    laptop.reload();
    own_view_holds(&s, &mut laptop, "the laptop, offline");
    laptop.connect(&s).await;
    while laptop.step(Q).await.is_some() {
        follower_never_sees(&s, &watch, &held, None, "the laptop is back");
        own_view_holds(&s, &mut laptop, "the laptop is back");
    }
    never_erases_more(&s, &mut laptop, "caught up");
    phone.reload();
    phone.connect(&s).await;
    phone.drain().await;
    laptop.drain().await;
    follower_never_sees(&s, &watch, &held, None, "both back");
    // an operator's purge leaves the devices their copy (D-463), and they show what the server shows
    for d in [&mut laptop, &mut phone] {
        agree(&s, d, "back after the purge");
        assert!(!chorus_core::op::is_purged(&d.rows[&held_switch].payload), "{} lost its copy", d.name);
    }
    // the next live switch is what the follower sees again
    let kit = set.id("Kit").to_string();
    switch(&mut phone, &kit).await;
    phone.drain().await;
    laptop.drain().await;
    follower_never_sees(&s, &watch, &held, Some(&kit), "end");
    agree(&s, &mut laptop, "after the purge");
    agree(&s, &mut phone, "after the purge");
    none_lost(&s, &[&phone, &laptop], "end");
    {
        let _g = held::enable_ident3_for_test();
        let ledger = held::load_whole_ledger(&s.conn(), &phone.account()).unwrap().unwrap();
        assert!(!ledger.items.iter().any(|i| i.op_id == held_switch), "a purged op holds nothing");
    }
    drop((phone, laptop));
    drop(s);
}

/// I2a2c E2: a held change deleted for good on one device while another is offline. No op says so to the
/// other (a purge has no op of its own, and no digest changes with it): the evidence it is sent when it
/// comes back does, and it drops the content, also from what it saved.
#[tokio::test(flavor = "multi_thread")]
async fn held_erase_reaches_offline_device_through_evidence() {
    let dir = common::TestDir::new("held-e2e-erase");
    let cfg = config(dir.join("data"), &dir.join("backups"));
    let s = serve(cfg, true).await;
    let sys = enrol(&s, auth::InviteKind::System, 61, "stars").await;
    let lap = link(&s, &sys, 62).await;
    let mut phone = Dev::new("phone", &sys, 1);
    let mut laptop = Dev::new("laptop", &lap, 2);
    phone.connect(&s).await;
    phone.drain().await;
    let set = held_account(&mut phone, ["Zed", "Zia", "Zoe", "Kit"]).await;
    let zed = set.id("Zed").to_string();
    let held_switch = switch(&mut phone, &zed).await;
    phone.drain().await;
    laptop.connect(&s).await;
    caught_up(&s, &mut laptop, std::slice::from_ref(&held_switch)).await;
    assert_eq!(held_items(&s, &phone.account()).len(), 1);
    laptop.drop_socket();
    assert!(laptop.rows[&held_switch].payload.to_string().contains(&zed), "the laptop has it, offline");

    // the person deletes it for good on the phone
    let item = held_items(&s, &phone.account())[0].item_id.clone();
    let scope = phone.own_scope();
    let erase =
        phone.write("front.review_resolve", &scope, None, json!({"review_id": item, "resolution": "erase"})).await;
    // (the evidence follows the ack: until it is here the phone still has the change)
    phone.drain().await;
    own_view_holds(&s, &mut phone, "after the erase");
    assert!(!phone.replica.refusals().contains_key(&erase));
    assert!(held_items(&s, &phone.account()).is_empty());
    let log = std::fs::read_to_string(s.cfg.server.data_dir.join("purge.log")).unwrap();
    assert!(log.lines().count() == 1 && log.contains(&held_switch) && !log.contains(&zed), "{log}");

    laptop.connect(&s).await;
    while laptop.step(Q).await.is_some() {
        own_view_holds(&s, &mut laptop, "back after the erase");
    }
    for d in [&mut laptop, &mut phone] {
        agree(&s, d, "after the erase");
        assert_eq!(d.rows[&held_switch].payload, chorus_core::op::held_erased_payload(), "{} saved it", d.name);
        d.reload();
        assert!(chorus_core::op::is_held_erased(&d.replica.store.ops[&held_switch].payload));
        d.connect(&s).await;
        d.drain().await;
        agree(&s, d, "opened again");
    }
    drop((phone, laptop));
    drop(s);
}

/// The person clears a long list of waiting changes, offline. One push deletes no more than so many of them, and
/// says "later" for the rest; the device brings all of them there by itself, without a refusal, an error shown or
/// a word from the person.
#[tokio::test(flavor = "multi_thread")]
async fn two_hundred_held_erases_get_through_by_themselves() {
    let dir = common::TestDir::new("held-e2e-many");
    let s = serve(config(dir.join("data"), &dir.join("backups")), true).await;
    let sys = enrol(&s, auth::InviteKind::System, 63, "stars").await;
    let mut phone = Dev::new("phone", &sys, 1);
    phone.connect(&s).await;
    phone.drain().await;
    let set = held_account(&mut phone, ["Zed", "Zia", "Zoe", "Kit"]).await;
    let zed = set.id("Zed").to_string();
    for _ in 0..200 {
        switch(&mut phone, &zed).await;
    }
    phone.drain().await;
    let items = held_items(&s, &phone.account());
    assert_eq!(items.len(), 200);

    phone.drop_socket();
    let scope = phone.own_scope();
    for item in &items {
        let payload = json!({"review_id": item.item_id, "resolution": "erase"});
        phone.write("front.review_resolve", &scope, None, payload).await;
    }
    phone.connect(&s).await;
    let (mut answered, started) = (Vec::new(), std::time::Instant::now());
    while !held_items(&s, &phone.account()).is_empty() {
        assert!(started.elapsed() < Duration::from_secs(60), "{} are left", held_items(&s, &phone.account()).len());
        // the host's timer
        let out = phone.replica.tick(chorus_server::now_ms());
        phone.send(out).await;
        for f in phone.frames().await {
            if let Frame::Ack { results, .. } = f {
                answered.extend(results.into_iter().filter_map(|r| r.error));
            }
        }
    }
    phone.drain().await;
    assert!(answered.len() >= 150 && answered.iter().all(|e| e.retry && e.code == "rate_limited"), "{answered:?}");
    assert!(phone.replica.refusals().is_empty(), "{:?}", phone.replica.refusals());
    agree(&s, &mut phone, "after them all");
    let log = std::fs::read_to_string(s.cfg.server.data_dir.join("purge.log")).unwrap();
    assert_eq!(log.lines().count(), 200, "each once");
    drop(phone);
    drop(s);
}

// ─── shared helpers of the restore tests ─────────────────────────────────────

/// Restore `snap` into a new data directory under `root` and serve it.
async fn restored(snap: &std::path::Path, root: &common::TestDir, name: &str, ident3: bool) -> Srv {
    let data = root.join(name);
    {
        let _g = held::set_ident3_for_test(ident3);
        backup::restore(snap, &data).unwrap();
    }
    serve(config(data, &root.join("backups")), ident3).await
}

/// A backup of the running server, as `chorus-server backup` makes one (the release gate as the server's).
pub(crate) fn backup_now(s: &Srv) -> std::path::PathBuf {
    let _g = held::set_ident3_for_test(s.ident3());
    backup::create(&s.cfg, None).unwrap()
}

/// `chorus-server check-backup`: the backup restores and verifies in a scratch directory.
pub(crate) fn check(s: &Srv, snap: &std::path::Path, root: &common::TestDir) {
    let _g = held::set_ident3_for_test(s.ident3());
    let work = root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    backup::check_restorable(snap, &work).unwrap();
}

fn max_seq(s: &Srv, account: &str) -> i64 {
    chorus_server::oplog::max_seq(&s.conn(), &format!("account:{account}")).unwrap()
}

fn quarantined(s: &Srv, account: &str) -> bool {
    s.conn()
        .query_row("SELECT quarantined FROM identity_ledger_checkpoint WHERE account_id = ?1", [account], |r| {
            r.get::<_, i64>(0)
        })
        .map(|q| q != 0)
        .unwrap_or(false)
}

/// Step `d` until quiet, checking the follower after every frame; true if a reconciling Welcome came.
async fn catch_up(s: &Srv, d: &mut Dev, w: &Watch, held: &[&str], tag: &str) -> bool {
    let mut reconciled = false;
    while let Some(f) = d.step(Q).await {
        reconciled |= matches!(f, Frame::Welcome { reconcile: true, .. });
        follower_never_sees(s, w, held, None, tag);
        own_view_holds(s, d, tag);
    }
    reconciled
}

// ─── 2. the same backup restored twice, and a quarantined account in a backup ─

/// Two restores of one backup each take a new write at the same next seq: equal highest seqs, different
/// ops. A device of the first comes to the second and must reconcile (its cursor equals the maximum),
/// sending its op back as a restore copy, which followers never see (D-544). Then another account is
/// quarantined (a damaged pin), and a backup still verifies and restores the healthy account.
#[tokio::test(flavor = "multi_thread")]
async fn e2e_double_restore_equal_maxima_and_quarantined_backup_verify() {
    let root = common::TestDir::new("held-e2e-double");
    let mut s = serve(config(root.join("a"), &root.join("backups")), true).await;
    let sys = enrol(&s, auth::InviteKind::System, 61, "stars").await;
    let friend = enrol(&s, auth::InviteKind::Person, 62, "alex").await;
    let moss = enrol(&s, auth::InviteKind::System, 64, "moss").await;
    let lap = link(&s, &sys, 63).await;
    let (acct, moss_acct) =
        (sys["account_id"].as_str().unwrap().to_string(), moss["account_id"].as_str().unwrap().to_string());
    let watch = Watch { follower: friend["account_id"].as_str().unwrap().to_string(), target: acct.clone() };
    let mut phone = Dev::new("phone", &sys, 1);
    let mut laptop = Dev::new("laptop", &lap, 2);
    let mut mossdev = Dev::new("moss", &moss, 3);
    phone.connect(&s).await;
    phone.drain().await;
    follow(&s, &friend, &mut phone, "stars").await;
    let set = held_account(&mut phone, ["Zed", "Zia", "Zoe", "Kit"]).await;
    let ash = member(&mut phone, "Ash").await;
    let bo = member(&mut phone, "Bo").await;
    let zed = set.id("Zed").to_string();
    let held_switch = switch(&mut phone, &zed).await;
    phone.drain().await;
    mossdev.connect(&s).await;
    mossdev.drain().await;
    let mset = held_account(&mut mossdev, ["Yan", "Yo", "Yu", "Lu"]).await;
    let yan = mset.id("Yan").to_string();
    switch(&mut mossdev, &yan).await;
    mossdev.drain().await;
    laptop.connect(&s).await;
    laptop.drain().await;
    let held = [set.id("Zed"), set.id("Zia"), set.id("Zoe"), "Zed", "Zia", "Zoe"];
    follower_never_sees(&s, &watch, &held, Some(set.id("Kit")), "set up");
    for d in [&mut phone, &mut laptop, &mut mossdev] {
        agree(&s, d, "set up");
    }
    let snap = backup_now(&s);
    assert!(snap.join("verified.json").exists());
    for d in [&mut phone, &mut laptop, &mut mossdev] {
        d.drop_socket();
    }
    s.stop().await;

    // restore 1: the phone takes it, and writes X
    s = restored(&snap, &root, "r1", true).await;
    phone.connect(&s).await;
    assert!(catch_up(&s, &mut phone, &watch, &held, "r1: the phone").await, "a new epoch reconciles");
    let x = switch(&mut phone, &ash).await;
    phone.drain().await;
    agree(&s, &mut phone, "r1");
    let top1 = max_seq(&s, &acct);
    phone.drop_socket();
    s.stop().await;

    // restore 2 of the same backup: the laptop takes it, and writes Y at the same seq
    s = restored(&snap, &root, "r2", true).await;
    let r2_watch_held: Vec<&str> = held.iter().copied().chain([ash.as_str(), "Ash"]).collect();
    laptop.connect(&s).await;
    catch_up(&s, &mut laptop, &watch, &r2_watch_held, "r2: the laptop").await;
    let y = switch(&mut laptop, &bo).await;
    laptop.drain().await;
    assert_eq!(max_seq(&s, &acct), top1, "both restores reach the same highest seq");
    assert!(chorus_server::oplog::by_id(&s.conn(), &x).unwrap().is_none(), "with different ops");
    follower_never_sees(&s, &watch, &r2_watch_held, Some(&bo), "r2: Y");

    // the phone, at r1's maximum (equal to r2's), comes to r2: it must reconcile and send X back
    phone.connect(&s).await;
    assert!(
        catch_up(&s, &mut phone, &watch, &r2_watch_held, "r2: the phone").await,
        "equal maxima of another restore reconcile"
    );
    laptop.drain().await;
    phone.drain().await;
    let (restored_flag, unproven): (i64, i64) = s
        .conn()
        .query_row("SELECT restored, unproven FROM op WHERE id = ?1", [&x], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert!(restored_flag == 1 || unproven == 1, "X came back as a restore copy");
    // each device's own view was checked after every frame of its catch-up (`catch_up`, step 4
    // review M1/M2); settled, it shows what the server shows
    agree(&s, &mut phone, "r2: both back");
    agree(&s, &mut laptop, "r2: both back");
    follower_never_sees(&s, &watch, &r2_watch_held, Some(&bo), "r2: both back");
    none_lost(&s, &[&phone, &laptop], "r2");
    {
        let _g = held::enable_ident3_for_test();
        let ledger = held::load_whole_ledger(&s.conn(), &acct).unwrap().unwrap();
        assert!(ledger.items.iter().any(|i| i.op_id == held_switch), "the held switch is still held");
        assert!(!ledger.never_applied.contains(&held_switch), "nothing before the restore may be erased");
    }
    assert!(chorus_server::oplog::by_id(&s.conn(), &y).unwrap().is_some(), "Y stays");

    // another account's pin is damaged on disk: it is quarantined when the server opens
    phone.drop_socket();
    laptop.drop_socket();
    let cfg = s.stop().await;
    {
        let c = Connection::open(cfg.db_path()).unwrap();
        let n =
            c.execute("UPDATE front_held SET detail = '[\"damaged\"]' WHERE account_id = ?1", [&moss_acct]).unwrap();
        assert!(n > 0, "moss has a pin to damage");
    }
    s = serve(cfg, true).await;
    assert!(quarantined(&s, &moss_acct), "the damaged account is quarantined");
    assert!(!quarantined(&s, &acct), "the other account is not");
    // a backup verifies the others and keeps the quarantine
    let snap2 = backup_now(&s);
    assert!(snap2.join("verified.json").exists(), "a quarantined account does not fail the backup");
    check(&s, &snap2, &root);
    s.stop().await;
    s = restored(&snap2, &root, "r3", true).await;
    assert!(quarantined(&s, &moss_acct), "the quarantine is kept by the restore");
    assert!(!quarantined(&s, &acct));
    for d in [&mut phone, &mut laptop, &mut mossdev] {
        d.reload();
        d.connect(&s).await;
        catch_up(&s, d, &watch, &r2_watch_held, "r3").await;
    }
    for d in [&mut phone, &mut laptop, &mut mossdev] {
        d.drain().await;
    }
    for d in [&mut phone, &mut laptop, &mut mossdev] {
        agree(&s, d, "r3");
    }
    follower_never_sees(&s, &watch, &r2_watch_held, Some(&bo), "r3");
    none_lost(&s, &[&phone, &laptop, &mossdev], "r3");
    drop((phone, laptop, mossdev));
    drop(s);
}

// ─── 3. a chunked catch-up, live ops between pages, and a restore part-way ───

/// Held evidence larger than a device's queue limit reaches a new device in chunks during a catch-up
/// of one page per segment, while another device writes between pages; the server is restored from
/// a backup part-way through. Both devices end agreeing with the restored server, the writer's ops
/// come back, and the follower never sees a held switch.
#[tokio::test(flavor = "multi_thread")]
async fn e2e_interleaved_restore_chunked_catchup_over_queue_limit() {
    let root = common::TestDir::new("held-e2e-chunked");
    let mut cfg = config(root.join("a"), &root.join("backups"));
    cfg.server.sync_queue_bytes = 16 * 1024;
    cfg.server.sync_catchup_pages = 1;
    let mut s = serve(cfg, true).await;
    let sys = enrol(&s, auth::InviteKind::System, 71, "stars").await;
    let friend = enrol(&s, auth::InviteKind::Person, 72, "alex").await;
    let acct = sys["account_id"].as_str().unwrap().to_string();
    let watch = Watch { follower: friend["account_id"].as_str().unwrap().to_string(), target: acct.clone() };
    let mut phone = Dev::new("phone", &sys, 1);
    phone.connect(&s).await;
    phone.drain().await;
    follow(&s, &friend, &mut phone, "stars").await;
    let set = held_account(&mut phone, ["Zed", "Zia", "Zoe", "Kit"]).await;
    let zed = set.id("Zed").to_string();
    let kit = set.id("Kit").to_string();
    // many held switches: the account's evidence is larger than a device's queue
    for _ in 0..80 {
        switch(&mut phone, &zed).await;
        while phone.step(Duration::from_millis(30)).await.is_some() {}
    }
    phone.drain().await;
    let held = [set.id("Zed"), set.id("Zia"), set.id("Zoe"), "Zed", "Zia", "Zoe"];
    follower_never_sees(&s, &watch, &held, Some(&kit), "set up");
    {
        let _g = held::enable_ident3_for_test();
        let snap = held::evidence::snapshot(&s.conn(), &acct, "e").unwrap();
        let size = serde_json::to_vec(&snap).unwrap().len();
        assert!(size > s.cfg.server.sync_queue_bytes, "the evidence ({size} bytes) is larger than the queue");
    }
    agree(&s, &mut phone, "set up");
    let tab = link(&s, &sys, 73).await;
    let snap = backup_now(&s);

    // a new tablet catches up; the phone writes between its pages
    let mut tablet = Dev::new("tablet", &tab, 3);
    tablet.connect(&s).await;
    let scope = format!("account:{acct}");
    let mut pages = 0;
    let mut after_backup = Vec::new();
    while let Some(f) = tablet.step(Q).await {
        follower_never_sees(&s, &watch, &held, None, "first catch-up");
        own_view_holds(&s, &mut tablet, "first catch-up");
        if matches!(&f, Frame::Ops { scope: sc, .. } if *sc == scope) {
            pages += 1;
            if pages <= 3 {
                after_backup.push(switch(&mut phone, &kit).await);
                after_backup.push(switch(&mut phone, &zed).await);
                member(&mut phone, "Pip").await;
                after_backup.push(phone.wrote.last().cloned().unwrap());
            }
            if pages == 4 {
                break;
            }
        }
    }
    assert_eq!(pages, 4, "the catch-up is paged");
    phone.drain().await;
    follower_never_sees(&s, &watch, &held, None, "live between pages");

    // the server is restored part-way through the tablet's catch-up
    phone.drop_socket();
    tablet.drop_socket();
    s.stop().await;
    s = restored(&snap, &root, "r1", true).await;
    tablet.reload();
    tablet.connect(&s).await;
    let before = tablet.evidence_frames;
    catch_up(&s, &mut tablet, &watch, &held, "the tablet after the restore").await;
    phone.reload();
    phone.connect(&s).await;
    catch_up(&s, &mut phone, &watch, &held, "the phone after the restore").await;
    tablet.drain().await;
    phone.drain().await;
    assert!(tablet.evidence_frames - before > 1, "the evidence came in chunks");
    // each device's own view was checked after every frame of its catch-up (`catch_up`, step 4
    // review M1/M2); settled, it shows what the server shows
    agree(&s, &mut phone, "restored");
    agree(&s, &mut tablet, "restored");
    follower_never_sees(&s, &watch, &held, None, "restored");
    none_lost(&s, &[&phone, &tablet], "restored");
    let refused = phone.replica.refusals();
    assert!(refused.is_empty(), "the phone's ops are refused: {refused:?}");
    for id in &after_backup {
        let (r, u): (i64, i64) = s
            .conn()
            .query_row("SELECT restored, unproven FROM op WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert!(r == 1 || u == 1, "an op written after the backup came back as a restore copy");
    }
    drop((phone, tablet));
    drop(s);
}

// ─── the release gate ─────────────────────────────────────────────────────────

/// What the owner and a follower see of an account, and what each device shows.
fn visible(s: &Srv, w: &Watch, devices: &mut [&mut Dev]) -> Vec<String> {
    let conn = s.conn();
    let acct = &w.target;
    let current = chorus_server::fronts::current(&conn, acct).unwrap().map(|c| (c.system, c.resolved));
    let p = chorus_server::api_data::Principal::owner(acct);
    let intervals = chorus_server::api_fronts::intervals(&conn, &p, &Default::default()).unwrap();
    let lineage = chorus_server::remap::load(&conn, acct).unwrap().remaps;
    let follower = chorus_server::notifier::follower_view(&conn, &w.follower, acct).unwrap();
    let mut out = vec![
        format!("current {current:?}"),
        format!("intervals {intervals}"),
        format!("lineage {lineage:?}"),
        format!("follower {follower:?}"),
    ];
    drop(conn);
    for d in devices.iter_mut() {
        let front = d.replica.projection().front_systems.get(acct).cloned().map(|c| (c.system, c.resolved));
        let remaps = d.replica.remaps(acct);
        let held = d.replica.held_view().is_some();
        let refused = d.replica.refusals();
        out.push(format!("{}: front {front:?} lineage {remaps:?} held view {held} refused {refused:?}", d.name));
    }
    out
}

/// As the release before held review (`CAP_IDENT3` off), a server whose database has 0049's tables backs up, verifies, restores and
/// serves again, and nothing anyone sees differs: the owner's front, history and lineage, a
/// follower's view, and every device's (which states `ident3` and gets no held evidence).
#[tokio::test(flavor = "multi_thread")]
async fn e2e_release_gate_cap_off_backup_verifies_restores_and_nothing_visible_differs() {
    let root = common::TestDir::new("held-e2e-gate");
    let mut s = serve(config(root.join("a"), &root.join("backups")), false).await;
    let sys = enrol(&s, auth::InviteKind::System, 81, "stars").await;
    let friend = enrol(&s, auth::InviteKind::Person, 82, "alex").await;
    let lap = link(&s, &sys, 83).await;
    let acct = sys["account_id"].as_str().unwrap().to_string();
    let watch = Watch { follower: friend["account_id"].as_str().unwrap().to_string(), target: acct.clone() };
    let mut phone = Dev::new("phone", &sys, 1);
    let mut laptop = Dev::new("laptop", &lap, 2);
    phone.connect(&s).await;
    phone.drain().await;
    follow(&s, &friend, &mut phone, "stars").await;
    // held review turned on (refused: "held review is not enabled on this server yet"), a split and a
    // switch naming the split member: with the cap off, nothing is held
    let set = held_account(&mut phone, ["Zed", "Zia", "Zoe", "Kit"]).await;
    let zed = set.id("Zed").to_string();
    switch(&mut phone, &zed).await;
    phone.drain().await;
    laptop.connect(&s).await;
    laptop.drain().await;
    let tables: i64 = s
        .conn()
        .query_row("SELECT count(*) FROM sqlite_master WHERE name IN ('identity_ledger_checkpoint','front_held','identity_ledger_win')", [], |r| r.get(0))
        .unwrap();
    assert_eq!(tables, 3, "the database has 0049's tables");
    let rows: i64 = s.conn().query_row("SELECT count(*) FROM identity_ledger_checkpoint", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0, "with the cap off nothing is written to them");
    chorus_server::notifier::process_due(&s.conn(), chorus_server::now_ms() + 86_400_000).unwrap();
    let before = visible(&s, &watch, &mut [&mut phone, &mut laptop]);
    assert!(before[3].contains(&zed), "with the cap off the follower sees the switch: {}", before[3]);

    let snap = backup_now(&s);
    assert!(snap.join("verified.json").exists(), "the backup verifies");
    check(&s, &snap, &root);
    phone.drop_socket();
    laptop.drop_socket();
    s.stop().await;
    s = restored(&snap, &root, "r", false).await;
    for d in [&mut phone, &mut laptop] {
        d.reload();
        d.connect(&s).await;
        d.drain().await;
    }
    phone.drain().await;
    let after = visible(&s, &watch, &mut [&mut phone, &mut laptop]);
    assert_eq!(after, before, "nothing visible differs after the backup and restore");
    for d in [&phone, &laptop] {
        assert_eq!(d.evidence_frames, 0, "{} got no held evidence", d.name);
        assert!(d.replica.store.held_sync.is_none(), "{} keeps no held state", d.name);
    }
    none_lost(&s, &[&phone, &laptop], "restored");
    drop((phone, laptop));
    drop(s);
}

#[tokio::test]
async fn e2e_held_pause_and_resume() {
    let dir = common::TestDir::new("held-pause");
    let s = serve(config(dir.join("data"), &dir.join("backups")), true).await;
    let sys = enrol(&s, auth::InviteKind::System, 61, "stars").await;
    let mut d = Dev::new("phone", &sys, 1);
    d.connect(&s).await;
    d.drain().await;
    let set = held_account(&mut d, ["Zed", "Zia", "Zoe", "Kit"]).await;
    let change = switch(&mut d, set.id("Zed")).await;
    d.drain().await;
    let item = held_items(&s, &d.account())[0].item_id.clone();
    db::set_meta(&s.conn(), held::PAUSE_KEY, "1").unwrap();
    let scope = d.own_scope();
    let erase = d.write("front.review_resolve", &scope, None, json!({"review_id": item, "resolution":"erase"})).await;
    d.drain().await;
    let wait = d.replica.held().into_iter().find(|h| h.id == erase).expect("held for resume");
    assert!(wait.review);
    assert!(!chorus_core::op::is_held_erased(&d.rows[&change].payload));
    let ordinary = switch(&mut d, set.id("Kit")).await;
    d.drain().await;
    assert!(d.rows[&ordinary].seq.is_some());
    d.reload();
    db::set_meta(&s.conn(), held::PAUSE_KEY, "0").unwrap();
    d.connect(&s).await;
    d.drain().await;
    assert!(d.replica.tick(wait.until - 1).is_empty());
    let frames = d.replica.tick(wait.until);
    d.send(frames).await;
    d.drain().await;
    assert!(d.rows[&erase].seq.is_some());
    assert!(chorus_core::op::is_held_erased(&d.rows[&change].payload));
    agree(&s, &mut d, "resumed");
}

// The separate CLI process has the shipped cap, so its server must use that same release (D-556).
#[tokio::test]
async fn held_cli_changes_the_live_setting() {
    let dir = common::TestDir::new("held-cli");
    let s = serve(config(dir.join("data"), &dir.join("backups")), held::is_enabled()).await;
    let cli = common::ServerProc::with_data(dir.join("cli"), s.cfg.server.data_dir.clone(), "");
    for (action, value) in [("pause", "1"), ("resume", "0")] {
        let output = cli.cli(&["held", action]);
        assert!(
            output.contains(action) && output.replace('\\', "/").contains(&common::toml_path(&s.cfg.db_path())),
            "{output}"
        );
        let paused = value == "1";
        assert!(cli.cli(&["check"]).contains(&format!("Held review paused: {paused}")));
        assert_eq!(chorus_server::health::snapshot_db(&s.conn(), 0).unwrap()["held_paused"], paused);
        assert_eq!(db::meta(&s.conn(), held::PAUSE_KEY).unwrap().as_deref(), Some(value));
    }
}
