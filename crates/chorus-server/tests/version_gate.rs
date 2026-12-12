//! The version gate (ENCRYPTION.md §9.1, D-487, D-503; E2a), end to end over the sync socket.
//!
//! Two devices of one sealed account, one stating `seal1` and one stating nothing: the second gets
//! no op holding an envelope (the envelope ops are put straight into the log, as nothing can push
//! one before E3), its digests equal its own filtered view at hello and after a fan-out recheck (so
//! no repair loop), every push it makes is refused `upgrade_required` (its account scope and a
//! plain space alike), its welcome says `upgrade_required` even when the account is suspended, and
//! its socket is closed when the account's first root is applied. The capable device sees
//! everything and the digest cache keeps only its rows. A plain account's device stating nothing
//! is unaffected.

use std::time::Duration;

use base64::Engine as _;
use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::sync::{AckResult, ClientEngine, ClockReading, Frame, MemStore, read_only_value};
use chorus_core::time::TimeSource;
use chorus_server::access::read::Reader;
use chorus_server::{accounts, app, auth, config::Config, db, digests, metrics::Class, oplog};
use futures_util::{SinkExt, StreamExt};
use p256::pkcs8::EncodePublicKey;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Server {
    base: String,
    state: app::AppState,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.state.shutdown();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn start() -> Server {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    db::set_meta(&conn, "instance_id", "test").unwrap();
    db::set_meta(&conn, "epoch", "1").unwrap();
    let state = app::Shared::new(conn, Config::default()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app::router(state.clone());
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Server { base: format!("127.0.0.1:{}", addr.port()), state, task: Some(task) }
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

/// A device's socket, signed in with a hello stating `caps`: its welcome's `read_only`, and every
/// frame of its catch-up up to the last `caught` of the scopes it was welcomed with.
struct Socket {
    ws: Ws,
    read_only: Option<String>,
    ops: Vec<Op>,
    caught: Vec<(String, chorus_core::sync::Digest)>,
}

async fn connect(s: &Server, e: &Value, caps: &[&str]) -> Socket {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/v1/sync", s.base)).await.unwrap();
    let mut engine = ClientEngine::new(e["device_id"].as_str().unwrap());
    engine.caps = caps.iter().map(|c| c.to_string()).collect();
    let clock = ClockReading { wall: chorus_server::now_ms(), mono: None, boot_id: None };
    let hello = engine.on_connect(&mut MemStore::default(), clock, e["session"].as_str().unwrap());
    ws.send(Message::Text(serde_json::to_string(&hello).unwrap().into())).await.unwrap();
    let mut out = Socket { ws, read_only: None, ops: Vec::new(), caught: Vec::new() };
    let scopes = loop {
        match next_frame(&mut out.ws).await {
            Some(Frame::Welcome { read_only, scopes, .. }) => {
                out.read_only = read_only;
                break scopes;
            }
            Some(Frame::Error { message, .. }) => panic!("hello refused: {message}"),
            Some(_) => {}
            None => panic!("closed before welcome"),
        }
    };
    let wanted = scopes.iter().filter(|s| s.as_str() != "server").count();
    while out.caught.len() < wanted {
        match next_frame(&mut out.ws).await {
            Some(Frame::Ops { ops, .. }) => out.ops.extend(ops),
            Some(Frame::Caught { scope, digest, .. }) => out.caught.push((scope, digest)),
            Some(_) => {}
            None => break,
        }
    }
    out
}

fn op(kind: &str, scope: &str, entity: Option<&str>, payload: Value) -> Op {
    let now = chorus_server::now_ms();
    Op {
        id: new_id(now as u64, rand::random()),
        kind: kind.into(),
        v: 1,
        scope: scope.into(),
        entity_id: entity.map(str::to_string),
        hlc: Hlc::new(now as u64, 0, 7),
        device_at: now,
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
    }
}

/// Push `ops` in one batch and read its ack (other frames on the way are dropped).
async fn push(sock: &mut Socket, ops: Vec<Op>) -> Vec<AckResult> {
    let batch = format!("b-{}", rand::random::<u32>());
    let frame = Frame::Push { batch: batch.clone(), ops, restore: false };
    sock.ws.send(Message::Text(serde_json::to_string(&frame).unwrap().into())).await.unwrap();
    loop {
        match next_frame(&mut sock.ws).await {
            Some(Frame::Ack { batch: b, results }) if b == batch => return results,
            Some(_) => {}
            None => panic!("closed before the ack"),
        }
    }
}

fn envelope() -> Value {
    json!({"$s": 1, "k": "AAAAAAAAAAAAAAAAAAAAAA", "n": "AAAAAAAAAAAAAAAA", "c": "AAAA"})
}

/// Put an op straight into the log, stamped as the server would (nothing can push an envelope
/// before E3).
fn insert(s: &Server, mut o: Op, account: &str, device: &str) -> Op {
    let conn = s.state.db.write(Class::Other);
    let now = chorus_server::now_ms();
    o.account_id = Some(account.into());
    o.device_id = Some(device.into());
    o.occurred_at = Some(now);
    o.received_at = Some(now);
    let seq = oplog::insert(&conn, &o, false, true).unwrap();
    o.seq = Some(seq);
    o
}

fn alg_fixture() -> Value {
    serde_json::from_str(include_str!("../../../fixtures/keys/alg.json")).unwrap()
}

/// D-508: the server verifies a root's `self` (and `chain`), a statement of its own account, so a
/// root built from the D-504 fixture's base for another account is signed again with the base's key
/// (`root_sign_scalar`).
fn resign(fx: &Value, account: &str, root: &mut Value) {
    let scalar = chorus_core::seal::enc::unb64_arr::<32>(fx["root_sign_scalar"].as_str().unwrap(), "scalar").unwrap();
    let key = chorus_core::keys::crypto::pkcs8(&chorus_core::keys::crypto::secret_from_scalar(&scalar).unwrap());
    chorus_core::keys::records::sign_root(root, account, &key, Some(&key)).unwrap();
}

/// The fixture's base setup root, wrapped to `device` (whose seal key is the fixture's).
fn setup_root(account: &str, device: &str) -> Value {
    let mut root = alg_fixture()["bases"]["key.root"].clone();
    root["self"]["by"] = json!(account);
    root["wraps"][0][0] = json!(format!("device:{device}"));
    root["roster"][0][0] = json!(format!("device:{device}"));
    resign(&alg_fixture(), account, &mut root);
    root
}

fn register_seal(s: &Server, device: &str) {
    let key = alg_fixture()["registered"]["seal_key"].as_str().unwrap().to_string();
    let conn = s.state.db.write(Class::Other);
    conn.execute(
        "UPDATE device SET seal_key = ?2, seal_alg = 'p256', seal_sig = 'sig' WHERE id = ?1",
        rusqlite::params![device, key],
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_below_its_sealed_accounts_gate_reads_no_envelope_and_writes_nothing() {
    let s = start().await;
    let a1 = enrol(&s, auth::InviteKind::System, None, 1, "stars").await;
    let account = a1["account_id"].as_str().unwrap().to_string();
    let a2 = enrol(&s, auth::InviteKind::Device, Some(&account), 2, "").await;
    let b = enrol(&s, auth::InviteKind::System, None, 3, "moons").await;
    let d1 = a1["device_id"].as_str().unwrap().to_string();
    let acct_scope = format!("account:{account}");

    // before sealing: both devices write; the old device stays connected
    let mut capable = connect(&s, &a1, &["seal1"]).await;
    let mut old = connect(&s, &a2, &[]).await;
    assert_eq!((capable.read_only.as_deref(), old.read_only.as_deref()), (None, None));

    // the first root, pushed by the capable device: the old device's socket is closed
    register_seal(&s, &d1);
    let r = push(&mut capable, vec![op("key.root", &acct_scope, None, setup_root(&account, &d1))]).await;
    assert!(r[0].error.is_none(), "the setup root applies: {:?}", r[0].error);
    {
        let conn = s.state.db.read(Class::Other);
        assert_eq!(accounts::needs(&conn, &account).unwrap(), vec!["seal1".to_string()]);
    }
    let mut last = None;
    while let Some(frame) = next_frame(&mut old.ws).await {
        last = Some(frame);
    }
    assert!(
        matches!(&last, Some(Frame::Error { code, .. }) if code == "upgrade_required"),
        "told why it goes: {last:?}"
    );
    // quiet is not closed: a ping on a live socket would get its pong
    let ping =
        serde_json::to_string(&Frame::Ping { clock: ClockReading { wall: 0, mono: None, boot_id: None } }).unwrap();
    let answered = old.ws.send(Message::Text(ping.into())).await.is_ok()
        && matches!(tokio::time::timeout(Duration::from_secs(2), old.ws.next()).await, Ok(Some(Ok(Message::Text(_)))));
    assert!(!answered, "a socket below the new gate is closed");

    // a shared space the account makes, with a channel; then sealed values straight into the log:
    // one in the account scope, one in the space; and a plain one in the account scope
    let space = new_id(chorus_server::now_ms() as u64, rand::random());
    let space_scope = format!("space:{space}");
    let channel = new_id(chorus_server::now_ms() as u64, rand::random());
    {
        // as `POST /spaces` does before the device's create arrives
        let conn = s.state.db.write(Class::Other);
        chorus_server::access::scope::grant(&conn, &account, &space_scope).unwrap();
    }
    let r = push(
        &mut capable,
        vec![
            op("space.create", &space_scope, Some(&space), json!({"kind": "shared", "name": "Club"})),
            op("channel.create", &space_scope, Some(&channel), json!({"space_id": space, "kind": "text", "name": "c"})),
        ],
    )
    .await;
    assert!(r.iter().all(|r| r.error.is_none()), "{r:?}");
    let member = new_id(chorus_server::now_ms() as u64, rand::random());
    let sealed_member =
        insert(&s, op("member.create", &acct_scope, Some(&member), json!({"name": envelope()})), &account, &d1);
    let plain_member = new_id(chorus_server::now_ms() as u64, rand::random());
    let plain =
        insert(&s, op("member.create", &acct_scope, Some(&plain_member), json!({"name": "Kai"})), &account, &d1);
    let sealed_channel =
        insert(&s, op("channel.set", &space_scope, Some(&channel), json!({"name": envelope()})), &account, &d1);

    // the capable device fills the digest cache with its own rows
    drop(capable);
    let capable = connect(&s, &a1, &["seal1"]).await;
    let seen: Vec<&str> = capable.ops.iter().map(|o| o.id.as_str()).collect();
    for o in [&sealed_member, &plain, &sealed_channel] {
        assert!(seen.contains(&o.id.as_str()), "the capable device gets {}", o.kind);
    }
    let rows = |s: &Server| -> Vec<(String, String, i64, i64)> {
        let conn = s.state.db.read(Class::Other);
        let mut st =
            conn.prepare("SELECT scope, account_id, window_at, op_count FROM scope_digest ORDER BY 1, 2, 3").unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().map(Result::unwrap).collect()
    };
    let cache_before = rows(&s);

    // the old device reconnects: told upgrade_required, sent no envelope, digests its own view
    let mut old = connect(&s, &a2, &[]).await;
    assert_eq!(old.read_only.as_deref(), Some("upgrade_required"));
    let got: Vec<&str> = old.ops.iter().map(|o| o.id.as_str()).collect();
    assert!(got.contains(&plain.id.as_str()), "plain ops still reach it");
    assert!(
        got.iter().any(|id| capable.ops.iter().any(|o| o.id == *id && o.kind == "key.root")),
        "key records reach it"
    );
    assert!(!got.contains(&sealed_member.id.as_str()) && !got.contains(&sealed_channel.id.as_str()), "no envelope");
    {
        let conn = s.state.db.read(Class::Other);
        for (scope, digest) in &old.caught {
            let gated = chorus_server::access::read::visible_digest_for(
                &conn,
                Reader { account: &account, gated: true },
                scope,
                None,
            )
            .unwrap();
            assert_eq!(*digest, gated, "{scope}: the gated digest is its own filtered view (no repair loop)");
            if *scope == acct_scope || *scope == space_scope {
                let full = chorus_server::access::read::visible_digest_in(&conn, &account, scope, None).unwrap();
                assert_ne!(*digest, full, "{scope}: the envelope is left out");
            }
        }
        assert!(digests::verify(&conn).unwrap() > 0, "every cached row is a capable reader's refold");
    }
    assert_eq!(rows(&s), cache_before, "a gated reader never reads, stores or touches a cached row");

    // a fan-out recheck of the space (a membership change): the gated digest again, no repair
    let r = push(&mut { capable }, vec![op("space.join", &space_scope, Some(&space), json!({"account_id": account}))])
        .await;
    assert!(r[0].error.is_none(), "{:?}", r[0].error);
    let rechecked = loop {
        match next_frame(&mut old.ws).await {
            Some(Frame::Caught { scope, digest, .. }) if scope == space_scope => break digest,
            Some(Frame::Ops { ops, .. }) => {
                assert!(ops.iter().all(|o| o.id != sealed_channel.id), "no envelope live either");
            }
            Some(_) => {}
            None => panic!("the old device's socket closed before the recheck"),
        }
    };
    {
        let conn = s.state.db.read(Class::Other);
        let gated = chorus_server::access::read::visible_digest_for(
            &conn,
            Reader { account: &account, gated: true },
            &space_scope,
            None,
        )
        .unwrap();
        assert_eq!(rechecked, gated, "the recheck's digest is the gated view");
    }

    // every push from it is refused upgrade_required, its account scope and a plain space alike
    let other = new_id(chorus_server::now_ms() as u64, rand::random());
    let r = push(
        &mut old,
        vec![
            op("member.create", &acct_scope, Some(&other), json!({"name": "Rin"})),
            op("channel.set", &space_scope, Some(&channel), json!({"name": "plain"})),
            op("key.root", &acct_scope, None, json!({"exchange_alg": "p384"})),
        ],
    )
    .await;
    for r in &r {
        let e = r.error.as_ref().expect("refused");
        assert_eq!((e.code.as_str(), e.retry), ("upgrade_required", false));
        assert_eq!(e.message, chorus_core::sync::UPGRADE_REQUIRED_TEXT);
    }

    // suspended: the old device is still told upgrade_required, the capable one suspended
    {
        let conn = s.state.db.write(Class::Other);
        accounts::suspend(&conn, &account, "test", chorus_server::now_ms()).unwrap();
    }
    assert_eq!(connect(&s, &a2, &[]).await.read_only.as_deref(), read_only_value(true, true));
    assert_eq!(connect(&s, &a1, &["seal1"]).await.read_only.as_deref(), Some("suspended"));

    // a plain account's device stating nothing is unaffected
    let mut plain_device = connect(&s, &b, &[]).await;
    assert_eq!(plain_device.read_only, None);
    let b_member = new_id(chorus_server::now_ms() as u64, rand::random());
    let b_scope = format!("account:{}", b["account_id"].as_str().unwrap());
    let r = push(&mut plain_device, vec![op("member.create", &b_scope, Some(&b_member), json!({"name": "Mo"}))]).await;
    assert!(r[0].error.is_none(), "{:?}", r[0].error);
}

/// A REST write is judged by the caps of the device's latest hello (`device.caps`); the seal-key
/// route has no gate (§4.9 "Algorithm checks").
#[tokio::test(flavor = "multi_thread")]
async fn rest_writes_meet_the_gate_with_the_devices_latest_caps() {
    let s = start().await;
    let a1 = enrol(&s, auth::InviteKind::System, None, 1, "stars").await;
    let account = a1["account_id"].as_str().unwrap().to_string();
    let a2 = enrol(&s, auth::InviteKind::Device, Some(&account), 2, "").await;
    let d1 = a1["device_id"].as_str().unwrap().to_string();
    let mut capable = connect(&s, &a1, &["seal1"]).await;
    register_seal(&s, &d1);
    let r =
        push(&mut capable, vec![op("key.root", &format!("account:{account}"), None, setup_root(&account, &d1))]).await;
    assert!(r[0].error.is_none(), "{:?}", r[0].error);
    let _old = connect(&s, &a2, &[]).await;
    let client = reqwest::Client::new();
    let follow = |token: &str| {
        client
            .post(format!("http://{}/api/v1/follows", s.base))
            .bearer_auth(token.to_string())
            .json(&json!({"target": "@nobody"}))
            .send()
    };
    let refused = follow(a2["session"].as_str().unwrap()).await.unwrap();
    assert_eq!(refused.status(), 403);
    let body: Value = refused.json().await.unwrap();
    assert_eq!(body["error"]["code"], "upgrade_required");
    let allowed = follow(a1["session"].as_str().unwrap()).await.unwrap();
    assert_ne!(allowed.status(), 403, "the capable device's REST write passes the gate");
    // the seal-key route has no gate: a junk body from the gated device gets its shape answer
    let r = client
        .put(format!("http://{}/api/v1/devices/seal-key", s.base))
        .bearer_auth(a2["session"].as_str().unwrap().to_string())
        .json(&json!({"seal_alg": "p384", "seal_key": "x", "seal_sig": "y"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["error"]["code"], "unsupported_alg");
}

/// Astra 11 (E2a r2): a hello may be as long as a frame; the server keeps only the capabilities it
/// knows, once each, and the rest neither opens the gate nor stays anywhere.
#[tokio::test(flavor = "multi_thread")]
async fn a_hello_leaves_only_the_caps_the_server_knows() {
    let s = start().await;
    let a = enrol(&s, auth::InviteKind::System, None, 1, "stars").await;
    let account = a["account_id"].as_str().unwrap().to_string();
    let device = a["device_id"].as_str().unwrap().to_string();
    let stored = || -> String {
        s.state
            .db
            .write(Class::Other)
            .query_row("SELECT caps FROM device WHERE id = ?1", [&device], |r| r.get(0))
            .unwrap()
    };
    let junk: Vec<String> = (0..100_000).map(|i| format!("cap{i}")).chain(["x".repeat(1 << 20)]).collect();
    let mut stated: Vec<&str> = junk.iter().map(String::as_str).collect();
    let welcomed = connect(&s, &a, &stated).await;
    assert_eq!(stored(), "[]");
    drop(welcomed);
    stated.extend(["seal1", "SEAL1", "seal1"]);
    let mut capable = connect(&s, &a, &stated).await;
    assert_eq!(stored(), r#"["seal1"]"#);
    register_seal(&s, &device);
    let root = || op("key.root", &format!("account:{account}"), None, setup_root(&account, &device));
    assert!(push(&mut capable, vec![root()]).await[0].error.is_none());
    let mut old = connect(&s, &a, &stated[..100_001]).await;
    let refused = push(&mut old, vec![root()]).await;
    assert_eq!(refused[0].error.as_ref().map(|e| e.code.as_str()), Some("upgrade_required"));
}

/// E2a's digest option B, measured (docs/NOTES.md, "A gated device's hello"): a gated reader's
/// account-scope digest is a full refold of the scope's log with the gate's filter, where a capable
/// one is a cached row (or `oplog::digest`). Run with `--ignored --nocapture`; sizes from
/// `CHORUS_GATE_OPS` (default 50 000 and 200 000), 1 % of them holding an envelope.
#[test]
#[ignore]
fn measure_a_gated_hello_digest() {
    let sizes: Vec<usize> = std::env::var("CHORUS_GATE_OPS")
        .ok()
        .map(|v| v.split(',').filter_map(|n| n.trim().parse().ok()).collect())
        .unwrap_or_else(|| vec![50_000, 200_000]);
    for n in sizes {
        let mut conn = db::open_memory().unwrap();
        db::migrate(&mut conn).unwrap();
        let account = new_id(1, [1; 10]);
        conn.execute("INSERT INTO account(id, kind, created_at) VALUES (?1, 'system', 0)", [&account]).unwrap();
        let scope = format!("account:{account}");
        let tx = conn.transaction().unwrap();
        for i in 0..n {
            let name = if i % 100 == 0 { envelope() } else { json!(format!("member {i}")) };
            let mut o = op("member.set", &scope, Some(&new_id(2, rand::random())), json!({"name": name}));
            o.id = new_id(3 + i as u64, rand::random());
            o.account_id = Some(account.clone());
            o.device_id = Some("dev".into());
            o.occurred_at = Some(i as i64);
            o.received_at = Some(i as i64);
            oplog::insert(&tx, &o, false, true).unwrap();
        }
        tx.commit().unwrap();
        let t = std::time::Instant::now();
        let plain = oplog::digest(&conn, &scope).unwrap();
        let capable_ms = t.elapsed().as_secs_f64() * 1e3;
        let t = std::time::Instant::now();
        let gated = chorus_server::access::read::visible_digest_for(
            &conn,
            Reader { account: &account, gated: true },
            &scope,
            None,
        )
        .unwrap();
        let gated_ms = t.elapsed().as_secs_f64() * 1e3;
        assert_eq!(plain.count - gated.count, n.div_ceil(100) as u64);
        println!(
            "gated hello digest: {n} ops in the account scope: capable (oplog::digest) {capable_ms:.1} ms, gated refold {gated_ms:.1} ms"
        );
    }
}

/// Every mutating REST route (read from `app/http.rs`), and what a device below its sealed
/// account's gate gets from it (D-487: it "may not write at all until it updates"). A route missing
/// here fails the test, so a new one has to decide.
type Mutation = (&'static str, &'static str, Option<&'static str>, Result<(), &'static str>);
const MUTATIONS: &[Mutation] = &[
    // (method, path, body, Ok = refused upgrade_required | Err(why it is outside the gate))
    ("post", "/auth/invite", None, Err("no session: an invite is looked at")),
    ("post", "/auth/redeem", None, Err("no session: enrolment")),
    ("post", "/auth/challenge", None, Err("no session: signing in")),
    ("post", "/auth/session", None, Err("no session: signing in")),
    ("post", "/devices/invite", Some(""), Ok(())),
    (
        "put",
        "/devices/seal-key",
        None,
        Err("ENCRYPTION §4.9: the registration has no gate (a device registers before it states seal1)"),
    ),
    (
        "post",
        "/devices/{id}/revoke",
        None,
        Err("only removes access, as under a suspension: a lost phone can always be signed out"),
    ),
    ("post", "/follows", Some(r#"{"target": "@nobody"}"#), Ok(())),
    ("put", "/follows/{id}/prefs", Some("{}"), Ok(())),
    ("delete", "/follows/{id}", None, Ok(())),
    ("put", "/devices/push", Some(r#"{"endpoint": "https://1.1.1.1/x", "p256dh": "AAAA", "auth": "AAAA"}"#), Ok(())),
    ("delete", "/devices/push", None, Ok(())),
    ("post", "/devices/push/test", None, Ok(())),
    ("post", "/tokens", Some(r#"{"name": "t", "scopes": ["read:front"]}"#), Ok(())),
    ("delete", "/tokens/{id}", None, Err("only removes access, as under a suspension")),
    ("post", "/exports", None, Err("a read: the account's own archive (§6.8)")),
    ("delete", "/jobs/{id}", None, Err("drops an export file the account asked for")),
    ("post", "/admin/reconcile/close", None, Ok(())),
    ("post", "/webhooks", Some(r#"{"url": "http://100.64.0.1/x", "events": ["front"]}"#), Ok(())),
    ("put", "/webhooks/{id}", Some("{}"), Ok(())),
    ("delete", "/webhooks/{id}", None, Ok(())),
    ("post", "/webhooks/{id}/test", None, Ok(())),
    ("post", "/front/switch", Some("SWITCH"), Ok(())),
    ("post", "/channels/{id}/messages", Some("MESSAGE"), Ok(())),
    ("post", "/spaces", Some(r#"{"kind": "shared", "name": "s"}"#), Ok(())),
    ("post", "/spaces/{id}/members", Some(r#"{"accounts": []}"#), Ok(())),
    ("delete", "/spaces/{id}/members/me", None, Ok(())),
    ("put", "/accounts/{id}/members/{member}/alerts", Some("{}"), Ok(())),
    ("delete", "/accounts/{id}/members/{member}/alerts", None, Ok(())),
    ("put", "/accounts/{id}/alerts", Some("{}"), Ok(())),
    ("delete", "/accounts/{id}/alerts", None, Ok(())),
    ("put", "/alerts/{member}/{account}", Some("{}"), Ok(())),
    ("delete", "/alerts/{member}/{account}", None, Ok(())),
    ("put", "/blobs/{hash}", Some("BLOB"), Ok(())),
];

/// The `(method, path)` of every post, put, delete and patch route in `app/http.rs`.
fn mutating_routes() -> std::collections::BTreeSet<(String, String)> {
    let src = include_str!("../src/app/http.rs");
    let mut out = std::collections::BTreeSet::new();
    for (at, _) in src.match_indices(".route(") {
        let (mut depth, mut end) = (0i32, at);
        for (i, c) in src[at..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = at + i;
                        break;
                    }
                }
                _ => {}
            }
        }
        let call = &src[at..end];
        let path = call.split('"').nth(1).unwrap_or_default();
        for m in ["post", "put", "delete", "patch"] {
            let standalone = |i: usize| !call[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_');
            if call.match_indices(&format!("{m}(")).any(|(i, _)| standalone(i)) {
                out.insert((m.to_string(), path.to_string()));
            }
        }
    }
    out
}

/// Astra r1 finding 2, Hydrogen r1 finding 1: a REST write is stored as the server's op, so ingest's
/// gate cannot see the device that asked. Every mutating route refuses the gated device itself, a
/// message, a front switch and an upload included, and nothing is stored.
#[tokio::test(flavor = "multi_thread")]
async fn every_rest_mutation_refuses_a_device_below_the_gate() {
    let listed: std::collections::BTreeSet<(String, String)> =
        MUTATIONS.iter().map(|(m, p, _, _)| (m.to_string(), p.to_string())).collect();
    assert_eq!(mutating_routes(), listed, "a mutating route must be decided in MUTATIONS");

    let s = start().await;
    let a1 = enrol(&s, auth::InviteKind::System, None, 1, "stars").await;
    let account = a1["account_id"].as_str().unwrap().to_string();
    let a2 = enrol(&s, auth::InviteKind::Device, Some(&account), 2, "").await;
    let d1 = a1["device_id"].as_str().unwrap().to_string();
    let scope = format!("account:{account}");
    let mut capable = connect(&s, &a1, &["seal1"]).await;
    let member = new_id(chorus_server::now_ms() as u64, rand::random());
    register_seal(&s, &d1);
    let r = push(
        &mut capable,
        vec![
            op("member.create", &scope, Some(&member), json!({"name": "Kai"})),
            op("key.root", &scope, None, setup_root(&account, &d1)),
        ],
    )
    .await;
    assert!(r.iter().all(|r| r.error.is_none()), "{r:?}");
    let _old = connect(&s, &a2, &[]).await;
    let channel: String = s
        .state
        .db
        .read(Class::Other)
        .query_row("SELECT c.id FROM channel c JOIN space s ON s.id = c.space_id WHERE s.owner_account_id = ?1 AND c.special IS NULL LIMIT 1", [&account], |r| r.get(0))
        .unwrap();
    let bytes = b"a file from an old build";
    let hash: String = <sha2::Sha256 as sha2::Digest>::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    let stored = |s: &Server| -> Vec<i64> {
        let conn = s.state.db.read(Class::Other);
        ["op", "api_token", "webhook", "blob", "blob_upload", "follow", "space", "invite", "post_alert"]
            .iter()
            .map(|t| conn.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0)).unwrap())
            .collect()
    };
    let client = reqwest::Client::new();
    let call = |token: &str, method: &str, path: &str, body: Option<&str>| {
        let path = path
            .replace("/channels/{id}", &format!("/channels/{channel}"))
            .replace("{hash}", &hash)
            .replace("{id}", &account)
            .replace("{member}", &member)
            .replace("{account}", &account);
        let req = client
            .request(method.to_uppercase().parse().unwrap(), format!("http://{}/api/v1{path}", s.base))
            .bearer_auth(token.to_string());
        match body {
            Some("BLOB") => req
                .header("content-range", format!("bytes 0-{}/{}", bytes.len() - 1, bytes.len()))
                .header("content-type", "text/plain")
                .body(bytes.to_vec()),
            Some("SWITCH") => req.json(&json!({"entries": [{"member": "Kai"}]})),
            Some("MESSAGE") => req.json(&json!({"text": "hello", "authors": [member]})),
            Some(json) => req.header("content-type", "application/json").body(json.to_string()),
            None => req,
        }
        .send()
    };
    let (old_token, new_token) = (a2["session"].as_str().unwrap(), a1["session"].as_str().unwrap());
    let before = stored(&s);
    let mut problems = Vec::new();
    for (method, path, body, _) in MUTATIONS.iter().filter(|m| m.3.is_ok()) {
        let r = call(old_token, method, path, *body).await.unwrap();
        let (status, text) = (r.status().as_u16(), r.text().await.unwrap());
        if status != 403 || !text.contains("upgrade_required") {
            problems.push(format!("{method} {path}: {status} {text}"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert_eq!(stored(&s), before, "nothing a refused request asked for was stored");
    // Android takes a 403 on a blob HEAD as "stored" and drops its queued copy: never one here
    let head =
        client.head(format!("http://{}/api/v1/blobs/{hash}", s.base)).bearer_auth(old_token).send().await.unwrap();
    assert_eq!(head.status(), 404);
    // the same three writes from the capable device are stored
    for (method, path, body) in [
        ("post", "/channels/{id}/messages", "MESSAGE"),
        ("post", "/front/switch", "SWITCH"),
        ("put", "/blobs/{hash}", "BLOB"),
    ] {
        let r = call(new_token, method, path, Some(body)).await.unwrap();
        let (ok, status, text) = (r.status().is_success(), r.status(), r.text().await.unwrap());
        assert!(ok, "{method} {path}: {status} {text}");
    }
    assert!(stored(&s)[0] > before[0], "the capable device's writes are in the log");
}
