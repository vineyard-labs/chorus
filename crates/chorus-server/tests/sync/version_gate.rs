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
        unit: Vec::new(),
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
    serde_json::from_str(include_str!("../../../../fixtures/keys/alg.json")).unwrap()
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
    let me = || async {
        reqwest::Client::new()
            .get(format!("http://{}/api/v1/me", s.base))
            .bearer_auth(a["session"].as_str().unwrap())
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let initial = me().await;
    assert_eq!(initial["devices"][0]["seal_blocked"], false);
    assert_eq!(initial["needs"], json!([]));
    assert_eq!(initial["devices"][0]["caps"], json!([]));
    let set_needs = |text: &str| {
        s.state.db.write(Class::Other).execute("UPDATE account SET needs=?1 WHERE id=?2", [text, &account]).unwrap();
    };
    set_needs("[42]");
    let damaged = me().await;
    assert_eq!(damaged["needs"], Value::Null);
    assert_eq!(damaged["devices"][0]["id"], device);
    set_needs("[]");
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
    assert_eq!(me().await["devices"][0]["caps"], json!(["seal1"]));
    register_seal(&s, &device);
    let root = || op("key.root", &format!("account:{account}"), None, setup_root(&account, &device));
    assert!(push(&mut capable, vec![root()]).await[0].error.is_none());
    let mut old = connect(&s, &a, &stated[..100_001]).await;
    assert_eq!(me().await["devices"][0]["caps"], json!([]));
    assert_eq!(me().await["devices"][0]["seal_blocked"], true);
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
    let src = include_str!("../../src/app/http.rs");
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

// ------------------------------------------------------------- the identity level (IDENTITY §11.2)

/// A small world for the level gate: one account with two devices, a member each way round a remap,
/// and a space with a channel and one message by the up-to-date device.
struct Remapped {
    s: Server,
    new: Value,
    old: Value,
    account: String,
    acct_scope: String,
    space_scope: String,
    channel: String,
    wren: String,
    ember: String,
    said: Op,
}

fn fresh_id() -> String {
    new_id(chorus_server::now_ms() as u64, rand::random())
}

async fn world_before_a_remap() -> Remapped {
    let s = start().await;
    let new = enrol(&s, auth::InviteKind::System, None, 1, "stars").await;
    let account = new["account_id"].as_str().unwrap().to_string();
    let old = enrol(&s, auth::InviteKind::Device, Some(&account), 2, "").await;
    let acct_scope = format!("account:{account}");
    let (space, channel, wren, ember) = (fresh_id(), fresh_id(), fresh_id(), fresh_id());
    let space_scope = format!("space:{space}");
    {
        let conn = s.state.db.write(Class::Other);
        chorus_server::access::scope::grant(&conn, &account, &space_scope).unwrap();
    }
    let said = op(
        "message.send",
        &space_scope,
        Some(&fresh_id()),
        json!({"channel_id": channel, "text": "hello", "entities": [], "authors": [wren]}),
    );
    let mut sock = connect(&s, &new, &["ident2"]).await;
    let r = push(
        &mut sock,
        vec![
            op("member.create", &acct_scope, Some(&wren), json!({"name": "Wren"})),
            op("member.create", &acct_scope, Some(&ember), json!({"name": "Ember"})),
            op("space.create", &space_scope, Some(&space), json!({"kind": "shared", "name": "Club"})),
            op("channel.create", &space_scope, Some(&channel), json!({"space_id": space, "kind": "text", "name": "c"})),
            said.clone(),
        ],
    )
    .await;
    assert!(r.iter().all(|r| r.error.is_none()), "{r:?}");
    Remapped { s, new, old, account, acct_scope, space_scope, channel, wren, ember, said }
}

impl Remapped {
    /// The up-to-date device's remap: the account needs `ident2` from here on.
    async fn remap(&self) -> Op {
        let o = op(
            "remap.create",
            &self.acct_scope,
            Some(&fresh_id()),
            json!({"effective_at": 100, "scope": "partial", "entries": [
                {"id": "e1", "from": [self.wren], "to": [self.ember], "mode": "replaced", "past": "heirs"}]}),
        );
        let r = push(&mut connect(&self.s, &self.new, &["ident2"]).await, vec![o.clone()]).await;
        assert!(r[0].error.is_none(), "{r:?}");
        assert_eq!(accounts::needs(&self.s.state.db.read(Class::Other), &self.account).unwrap(), ["ident2"]);
        o
    }

    fn message(&self, text: &str) -> Op {
        op(
            "message.send",
            &self.space_scope,
            Some(&fresh_id()),
            json!({"channel_id": self.channel, "text": text, "entities": [], "authors": [self.wren]}),
        )
    }

    fn mark(&self, message: &str, at: i64) -> Op {
        op(
            "read.mark",
            &self.space_scope,
            None,
            json!({"channel_id": self.channel, "message_id": message, "message_at": at, "reader_member_id": ""}),
        )
    }

    /// How many log rows hold this op id.
    fn landed(&self, id: &str) -> i64 {
        let conn = self.s.state.db.read(Class::Other);
        conn.query_row("SELECT count(*) FROM op WHERE id = ?1", [id], |r| r.get(0)).unwrap()
    }
}

/// §11.2: below the level a device is sent everything, envelopes and the remap included, its digests
/// are the account's own, and of its pushes only a read mark, a manual unread and its own device's
/// setting land. Everything else, into the account and as the account into a space, is refused with
/// the level's sentence, over REST too.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_below_the_identity_level_receives_everything_and_pushes_only_its_own_marks() {
    let w = world_before_a_remap().await;
    let sealed = insert(
        &w.s,
        op("member.create", &w.acct_scope, Some(&fresh_id()), json!({"name": envelope()})),
        &w.account,
        w.new["device_id"].as_str().unwrap(),
    );
    let mut live = connect(&w.s, &w.old, &[]).await;
    assert_eq!(live.read_only, None);
    let remap = w.remap().await;

    // its open socket stays, and is sent the remap
    loop {
        match next_frame(&mut live.ws).await {
            Some(Frame::Ops { ops, .. }) if ops.iter().any(|o| o.id == remap.id) => break,
            Some(Frame::Error { code, .. }) => panic!("closed: {code}"),
            Some(_) => {}
            None => panic!("the remap never came"),
        }
    }
    let r = push(&mut live, vec![w.message("from the open socket")]).await;
    assert_eq!(r[0].error.as_ref().map(|e| e.code.as_str()), Some("upgrade_required"), "judged per push");
    drop(live);

    let mut old = connect(&w.s, &w.old, &[]).await;
    assert_eq!(old.read_only.as_deref(), Some("upgrade_required"));
    for id in [&remap.id, &sealed.id, &w.said.id] {
        assert!(old.ops.iter().any(|o| o.id == *id), "it receives everything");
    }
    {
        let conn = w.s.state.db.read(Class::Other);
        for (scope, digest) in &old.caught {
            let full = chorus_server::access::read::visible_digest_in(&conn, &w.account, scope, None).unwrap();
            assert_eq!(*digest, full, "{scope}: nothing is withheld, so no repair");
        }
    }

    let own = w.old["device_id"].as_str().unwrap();
    let other = w.new["device_id"].as_str().unwrap();
    let pref = |device: &str| {
        op("pref.set", &w.acct_scope, None, json!({"device": device, "key": "appearance.theme", "value": "dark"}))
    };
    let account_pref = op("pref.set", &w.acct_scope, None, json!({"key": "appearance.theme", "value": "dark"}));
    let unread = op("read.set", &w.space_scope, None, json!({"channel_id": w.channel, "reader_member_id": ""}));
    let mine = w.message("still on the old one");
    let said_id = w.said.entity_id.clone().unwrap();
    let passes = vec![w.mark(&said_id, w.said.device_at), unread, pref(own)];
    let refused = vec![
        // a mark names the last message the device shows, which can be one of its own that was refused:
        // told to update like the message, so it is sent again with it
        w.mark(mine.entity_id.as_deref().unwrap(), mine.device_at),
        mine,
        op(
            "front.switch",
            &w.acct_scope,
            Some(&fresh_id()),
            json!({"entries": [{"subject_type": "member", "subject_id": w.wren, "layer": "front", "position": 0}]}),
        ),
        op("member.set", &w.acct_scope, Some(&w.wren), json!({"name": "W"})),
        op("channel.set", &w.space_scope, Some(&w.channel), json!({"name": "d"})),
        pref(other),
        account_pref,
    ];
    for (o, r) in passes.iter().zip(push(&mut old, passes.clone()).await) {
        assert!(r.error.is_none() && r.seq.is_some(), "{} {} passes: {:?}", o.kind, o.payload, r.error);
    }
    for (o, r) in refused.iter().zip(push(&mut old, refused.clone()).await) {
        let e = r.error.unwrap_or_else(|| panic!("{} {} is refused", o.kind, o.payload));
        assert_eq!((e.code.as_str(), e.retry), ("upgrade_required", false), "{}", o.kind);
        assert_eq!(e.message, chorus_core::sync::UPGRADE_LEVEL_TEXT);
        assert_eq!(w.landed(&o.id), 0);
    }

    // REST, judged by the caps of its latest hello
    let r = reqwest::Client::new()
        .post(format!("http://{}/api/v1/follows", w.s.base))
        .bearer_auth(w.old["session"].as_str().unwrap())
        .json(&json!({"target": "@nobody"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let body: Value = r.json().await.unwrap();
    assert_eq!(body["error"]["code"], "upgrade_required");
    assert_eq!(body["error"]["message"], chorus_core::sync::UPGRADE_LEVEL_TEXT);
}

/// §9.1 wins where both are needed: a device stating the level but not the seal capability (or
/// neither) writes nothing, its read marks included, and is sent no envelope; one stating the seal
/// capability alone is below the level only.
#[tokio::test(flavor = "multi_thread")]
async fn the_seal_gate_wins_over_the_identity_level() {
    let w = world_before_a_remap().await;
    let d1 = w.new["device_id"].as_str().unwrap().to_string();
    w.remap().await;
    register_seal(&w.s, &d1);
    let root = op("key.root", &w.acct_scope, None, setup_root(&w.account, &d1));
    let r = push(&mut connect(&w.s, &w.new, &["ident2", "seal1"]).await, vec![root]).await;
    assert!(r[0].error.is_none(), "{r:?}");
    let sealed = insert(
        &w.s,
        op("member.create", &w.acct_scope, Some(&fresh_id()), json!({"name": envelope()})),
        &w.account,
        &d1,
    );
    let said = w.said.entity_id.clone().unwrap();
    for (caps, text) in [
        (&["ident2"][..], chorus_core::sync::UPGRADE_REQUIRED_TEXT),
        (&[][..], chorus_core::sync::UPGRADE_REQUIRED_TEXT),
        (&["seal1"][..], chorus_core::sync::UPGRADE_LEVEL_TEXT),
    ] {
        let mut old = connect(&w.s, &w.old, caps).await;
        assert_eq!(old.read_only.as_deref(), Some("upgrade_required"), "{caps:?}");
        let seals = caps.contains(&"seal1");
        assert_eq!(old.ops.iter().any(|o| o.id == sealed.id), seals, "{caps:?}: an envelope");
        let r = push(&mut old, vec![w.mark(&said, w.said.device_at), w.message("no")]).await;
        assert_eq!(r[0].error.is_none(), seals, "{caps:?}: a read mark");
        let e = r[1].error.as_ref().expect("a message is refused either way");
        assert_eq!((e.code.as_str(), e.message.as_str()), ("upgrade_required", text), "{caps:?}");
    }
    assert_eq!(connect(&w.s, &w.old, &["ident2", "seal1"]).await.read_only, None);
}

/// A device as a host runs it: the core's own replica, and what the host saves of it.
struct Phone {
    r: chorus_core::api::JsonReplica,
    rows: std::collections::BTreeMap<String, Value>,
    meta: String,
    hlc: String,
    ws: Option<Ws>,
    /// Every op id put on the wire, in order.
    sent: Vec<String>,
}

impl Phone {
    fn new(e: &Value, caps: Value) -> Phone {
        let mut r = chorus_core::api::JsonReplica::new(e["device_id"].as_str().unwrap(), 77);
        r.set_caps(&caps.to_string()).unwrap();
        Phone { r, rows: Default::default(), meta: String::new(), hlc: String::new(), ws: None, sent: Vec::new() }
    }

    fn save(&mut self) {
        let p: Value = serde_json::from_str(&self.r.take_record_changes()).unwrap();
        for row in p["ops"].as_array().unwrap() {
            self.rows.insert(row["id"].as_str().unwrap().into(), row.clone());
        }
        for id in p["removed"].as_array().unwrap() {
            self.rows.remove(id.as_str().unwrap());
        }
        if let Some(m) = p["meta_json"].as_str() {
            self.meta = m.into();
        }
        self.hlc = p["hlc_last"].as_str().unwrap().into();
    }

    /// The app is closed and opened again, by a build stating `caps`, from what was saved.
    fn reopen(mut self, e: &Value, caps: Value) -> Phone {
        self.save();
        let rows = Value::Array(self.rows.values().cloned().collect()).to_string();
        let mut r = chorus_core::api::JsonReplica::restore_records(
            e["device_id"].as_str().unwrap(),
            77,
            &self.meta,
            &rows,
            &self.hlc,
        )
        .unwrap();
        r.set_caps(&caps.to_string()).unwrap();
        Phone { r, ws: None, sent: Vec::new(), ..self }
    }

    fn write(&mut self, kind: &str, scope: &str, entity: Option<&str>, payload: Value, at: i64) -> String {
        let out = self
            .r
            .create_records(
                &json!({"kind": kind, "scope": scope, "entity_id": entity, "payload": payload}).to_string(),
                &json!({"now": at, "tz_offset_min": 0, "mono": null, "boot_id": null}).to_string(),
                &rand::random::<[u8; 10]>(),
            )
            .unwrap();
        let out: Value = serde_json::from_str(&out).unwrap();
        assert!(out["frames"].as_array().unwrap().is_empty(), "written offline");
        out["op"]["id"].as_str().unwrap().into()
    }

    /// Connect, and run until nothing is on its way. The answer `lose` names is dropped with the
    /// socket instead of being read.
    async fn sync(&mut self, s: &Server, e: &Value, lose: Option<&str>) {
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/v1/sync", s.base)).await.unwrap();
        self.ws = Some(ws);
        let clock = json!({"wall": chorus_server::now_ms(), "mono": null, "boot_id": null}).to_string();
        let hello = self.r.connect(&clock, e["session"].as_str().unwrap()).unwrap();
        self.ws.as_mut().unwrap().send(Message::Text(hello.into())).await.unwrap();
        let mut live = false;
        while !(live && self.r.pending_count() == 0 && self.r.settled()) {
            let text = match tokio::time::timeout(Duration::from_secs(5), self.ws.as_mut().unwrap().next()).await {
                Ok(Some(Ok(Message::Text(t)))) => t.to_string(),
                other => panic!("the sync stopped: {other:?}"),
            };
            if lose.is_some_and(|id| text.contains("\"ack\"") && text.contains(id)) {
                break;
            }
            for frame in
                serde_json::from_str::<Vec<String>>(&self.r.on_frame_records(&text, chorus_server::now_ms()).unwrap())
                    .unwrap()
            {
                let f: Value = serde_json::from_str(&frame).unwrap();
                if f["t"] == "push" {
                    self.sent.extend(f["ops"].as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap().into()));
                }
                self.ws.as_mut().unwrap().send(Message::Text(frame.into())).await.unwrap();
            }
            live = self.r.state() == "live";
        }
        self.ws = None;
        self.r.disconnect();
    }

    fn issues(&self) -> Vec<String> {
        let v: Value = serde_json::from_str(&self.r.sync_issues()).unwrap();
        v.as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap().to_string()).collect()
    }
}

/// §11.2's everyday case: somebody's other device records a remap while this one is an older build.
/// A message, a switch and a read mark are written here: the mark lands, the others wait in Sync
/// issues. Opened again by a build that states the level, everything that waited lands once, with
/// the ids and times it was written with; nothing that was discarded comes back.
#[tokio::test(flavor = "multi_thread")]
async fn what_an_outdated_device_wrote_lands_once_after_it_updates() {
    let w = world_before_a_remap().await;
    let mut phone = Phone::new(&w.old, json!([]));
    phone.sync(&w.s, &w.old, None).await;
    w.remap().await;

    let written = chorus_server::now_ms() - 3 * 60_000;
    let body = |text: &str| json!({"channel_id": w.channel, "text": text, "entities": [], "authors": [w.wren]});
    let m1_entity = fresh_id();
    let m1 = phone.write("message.send", &w.space_scope, Some(&m1_entity), body("one"), written);
    let switch = phone.write(
        "front.switch",
        &w.acct_scope,
        Some(&fresh_id()),
        json!({"entries": [{"subject_type": "member", "subject_id": w.ember, "layer": "front", "position": 0}]}),
        written + 60_000,
    );
    let said = w.said.entity_id.clone().unwrap();
    let mark = phone.write(
        "read.mark",
        &w.space_scope,
        None,
        json!({"channel_id": w.channel, "message_id": said, "message_at": w.said.device_at, "reader_member_id": ""}),
        written + 61_000,
    );
    // the chat is open at its end, so the device also marks its own message read
    let own_mark = phone.write(
        "read.mark",
        &w.space_scope,
        None,
        json!({"channel_id": w.channel, "message_id": m1_entity, "message_at": written, "reader_member_id": ""}),
        written + 61_500,
    );
    let gone = phone.write("message.send", &w.space_scope, Some(&fresh_id()), body("never mind"), written + 62_000);
    phone.sync(&w.s, &w.old, None).await;
    assert_eq!(phone.issues(), [m1.clone(), switch.clone(), own_mark.clone(), gone.clone()]);
    assert_eq!((w.landed(&mark), w.landed(&m1), w.landed(&switch)), (1, 0, 0));
    assert!(phone.r.dismiss_issue(&gone), "discarded by the person");

    // reopened by the same old build: still below the level, nothing is tried again
    let mut phone = phone.reopen(&w.old, json!([]));
    phone.sync(&w.s, &w.old, None).await;
    assert!(phone.sent.is_empty(), "{:?}", phone.sent);
    assert_eq!(phone.issues(), [m1.clone(), switch.clone(), own_mark.clone()]);

    // updated. The first answer is lost with its socket: the ops landed, and the next connection's
    // push of them is answered by the duplicate check.
    let mut phone = phone.reopen(&w.old, json!(["ident2"]));
    phone.sync(&w.s, &w.old, Some(&m1)).await;
    assert_eq!(
        phone.sent,
        [m1.clone(), switch.clone()],
        "what waited, in the order it was written; the mark waits for its message"
    );
    assert_eq!((w.landed(&m1), w.landed(&switch)), (1, 1));
    phone.sync(&w.s, &w.old, None).await;
    assert!(phone.issues().is_empty());
    assert_eq!(phone.sent.last(), Some(&own_mark), "behind its message");
    assert_eq!((w.landed(&m1), w.landed(&switch), w.landed(&own_mark), w.landed(&gone)), (1, 1, 1, 0), "once each");
    let sent = phone.sent.len();
    let mut phone = phone.reopen(&w.old, json!(["ident2"]));
    phone.sync(&w.s, &w.old, None).await;
    assert!(phone.sent.is_empty(), "nothing left to send after {sent}");

    let conn = w.s.state.db.read(Class::Other);
    let at = |id: &str| -> (i64, i64) {
        conn.query_row("SELECT device_at, occurred_at FROM op WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
    };
    let (device_at, occurred_at) = at(&switch);
    assert_eq!(device_at, written + 60_000);
    assert!((occurred_at - device_at).abs() < 5_000, "the switch keeps its own time: {occurred_at} for {device_at}");
    assert_eq!(at(&m1).0, written);
}

/// D-536 (R2a1): atomic per-release capability activation and backfill preserve prior `account.needs`.
/// Under R2a2's `ENABLED_CAPS_FOR_RELEASE` (`[seal1, ident2, ident4]`), writing Dual activates
/// `ident4` live (under R2a1's it did not); a recorded set that lost it (an older database) gets it
/// back from `accounts::backfill_needs` while keeping prior needs (including capabilities outside
/// `enabled_caps`); and `reset_sealed` with `project::rebuild` preserves capabilities outside
/// `ENABLED_CAPS_FOR_RELEASE` while re-deriving those inside it.
#[test]
fn needs_for_release_activation_and_backfill_preserves_prior_needs() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    let acct = new_id(1_790_000_000_000, [42; 10]);
    let scope = format!("account:{acct}");
    conn.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'system', 'cap', 0)", [&acct]).unwrap();
    chorus_server::access::scope::grant(&conn, &acct, &scope).unwrap();

    let now = 1_790_000_100_000i64;
    let m1 = new_id(now as u64, [1; 10]);
    let m2 = new_id(now as u64, [2; 10]);
    chorus_server::ingest::server_op(&conn, &acct, "member.create", &scope, Some(&m1), json!({"name": "A"}), now)
        .unwrap();
    chorus_server::ingest::server_op(&conn, &acct, "member.create", &scope, Some(&m2), json!({"name": "B"}), now + 1)
        .unwrap();

    // Write a Dual template and row under this release's ENABLED_CAPS_FOR_RELEASE.
    let (dual_ty, [v1, v2]) = chorus_core::identity::template_patches(&acct, "dual").unwrap();
    chorus_server::ingest::server_op(&conn, &acct, "reltype.set", &scope, Some(&dual_ty), v1, now + 2).unwrap();
    chorus_server::ingest::server_op(&conn, &acct, "reltype.set", &scope, Some(&dual_ty), v2, now + 3).unwrap();
    let dual_row = new_id(now as u64 + 4, [3; 10]);
    chorus_server::ingest::server_op(
        &conn,
        &acct,
        "relationship.set",
        &scope,
        Some(&dual_row),
        json!({
            "form": "v2",
            "type_id": dual_ty,
            "ends": [
                {"role": "peer", "kind": "member", "id": m1},
                {"role": "peer", "kind": "member", "id": m2}
            ]
        }),
        now + 4,
    )
    .unwrap();
    // R2a2: the Dual activates ident4 live (R2a1's release activated nothing here).
    assert_eq!(accounts::needs(&conn, &acct).unwrap(), vec!["ident4"]);

    // An older database's recorded set: a capability outside the release set (e.g., from a parallel
    // deploy) and no ident4, then a remap (ident2).
    conn.execute("UPDATE account SET needs = '[\"ident5\"]' WHERE id = ?1", [&acct]).unwrap();
    let remap_id = new_id(now as u64 + 5, [4; 10]);
    chorus_server::ingest::server_op(
        &conn,
        &acct,
        "remap.create",
        &scope,
        Some(&remap_id),
        json!({
            "effective_at": now + 5,
            "scope": "partial",
            "entries": [{
                "id": "e1",
                "from": [m1],
                "to": [m2],
                "mode": "replaced",
                "past": "heirs",
                "counts": "merged",
                "handles": "keep"
            }]
        }),
        now + 5,
    )
    .unwrap();
    assert_eq!(accounts::needs(&conn, &acct).unwrap(), vec!["ident2", "ident5"]);

    // Atomic deploy backfill activating CAP_IDENT4 adds ident4 while preserving ident2 and ident5.
    accounts::backfill_needs(
        &conn,
        &[chorus_core::sync::CAP_SEAL1, chorus_core::sync::CAP_IDENT2, chorus_core::sync::CAP_IDENT4],
    )
    .unwrap();
    assert_eq!(accounts::needs(&conn, &acct).unwrap(), vec!["ident2", "ident4", "ident5"]);

    // Rebuild (reset_sealed + replay) strips only ENABLED_CAPS_FOR_RELEASE and re-derives them,
    // preserving capabilities outside ENABLED_CAPS_FOR_RELEASE (ident4, ident5).
    chorus_server::project::rebuild(&mut conn).unwrap();
    assert_eq!(accounts::needs(&conn, &acct).unwrap(), vec!["ident2", "ident4", "ident5"]);
}

/// R2a2 (D-536, IDENTITY §11.1): the startup backfill that turns `ident4` on for old accounts.
/// Data written while the release lacked `ident4` (simulated by an `account.needs` and a release
/// marker from before R2a2) is backfilled once, through `sync::needs_for`, keeping every prior
/// capability: an account with a `chat_exclude:` row needs `ident4`, even one cleared since (every
/// accepted write counts, as live projection counts it); an account whose identity data is only the
/// exempt legacy writes (the `member_subsystem:` pref, the shipped Contains template, the stable
/// bridge's pref copy) needs nothing, so its old devices still meet the gate. A restore (rebuild
/// over the log) re-derives the same sets, and a restored older database without the marker is
/// backfilled again.
#[test]
fn needs_for_old_accounts_exclusions_restore_exempt_writes() {
    use chorus_core::sync::{CAP_IDENT2, CAP_IDENT4, CAP_SEAL1};
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    let now = 1_790_000_300_000i64;
    let mut n = 0u8;
    let mut next = || {
        n += 1;
        new_id(now as u64 + u64::from(n), [n; 10])
    };
    let account = |conn: &rusqlite::Connection, handle: &str, id: String| {
        conn.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'system', ?2, 0)", [&id, handle])
            .unwrap();
        chorus_server::access::scope::grant(conn, &id, &format!("account:{id}")).unwrap();
        id
    };
    let (excluding, cleared, exempt) =
        (account(&conn, "ex", next()), account(&conn, "cl", next()), account(&conn, "le", next()));
    let mut t = now;
    let mut write = |conn: &rusqlite::Connection, acct: &str, kind: &str, entity: &str, payload: Value| {
        t += 1;
        chorus_server::ingest::server_op(conn, acct, kind, &format!("account:{acct}"), Some(entity), payload, t)
            .unwrap()
            .op
    };
    let pref = |key: String, value: Value| json!({"device": "", "key": key, "value": value});
    for acct in [&excluding, &cleared, &exempt] {
        let m = next();
        write(&conn, acct, "member.create", &m, json!({"name": "M"}));
        let ch = next();
        if *acct == exempt {
            // the exempt legacy writes: a subsystem pref, the shipped Contains template, the
            // stable bridge's pref copy
            let g = next();
            write(&conn, acct, "group.create", &g, json!({"name": "G", "kind": "subsystem", "can_front": false}));
            let pref_op = write(&conn, acct, "pref.set", &next(), pref(format!("member_subsystem:{m}"), json!(g)));
            let (ty, [v1, v2]) = chorus_core::identity::template_patches(acct, "contains").unwrap();
            write(&conn, acct, "reltype.set", &ty, v1);
            write(&conn, acct, "reltype.set", &ty, v2);
            let bridge = chorus_core::identity::legacy_contains_id(acct, &m);
            let ends = json!([{"role": "from", "kind": "member", "id": m}, {"role": "to", "kind": "group", "id": g}]);
            write(
                &conn,
                acct,
                "relationship.set",
                &bridge,
                json!({"form": "v2", "type_id": ty, "ends": ends, "migration_source": pref_op.id}),
            );
        } else {
            write(&conn, acct, "pref.set", &next(), pref(format!("chat_exclude:{ch}"), json!([m])));
            if *acct == cleared {
                write(&conn, acct, "pref.set", &next(), pref(format!("chat_exclude:{ch}"), Value::Null));
            }
        }
    }
    // The database as R2a1 left it: no ident4 derived, one capability from elsewhere kept, and
    // R2a1's release recorded.
    for acct in [&excluding, &cleared, &exempt] {
        conn.execute("UPDATE account SET needs = '[\"ident5\"]' WHERE id = ?1", [acct]).unwrap();
    }
    db::set_meta(&conn, accounts::RELEASE_CAPS_KEY, &[CAP_SEAL1, CAP_IDENT2].join(",")).unwrap();

    let expect = |conn: &rusqlite::Connection, when: &str| {
        assert_eq!(accounts::needs(conn, &excluding).unwrap(), vec!["ident4", "ident5"], "{when}: an exclusion");
        assert_eq!(accounts::needs(conn, &cleared).unwrap(), vec!["ident4", "ident5"], "{when}: a cleared one");
        assert_eq!(accounts::needs(conn, &exempt).unwrap(), vec!["ident5"], "{when}: exempt writes need nothing");
        let old_device: Vec<String> = [CAP_SEAL1, CAP_IDENT2, "ident5"].iter().map(|c| c.to_string()).collect();
        assert_eq!(accounts::gate_of(conn, &exempt, &old_device).unwrap(), accounts::Gate::Met, "{when}");
        assert_ne!(accounts::gate_of(conn, &excluding, &old_device).unwrap(), accounts::Gate::Met, "{when}");
        let current: Vec<String> =
            [CAP_SEAL1, CAP_IDENT2, CAP_IDENT4, "ident5"].iter().map(|c| c.to_string()).collect();
        assert_eq!(accounts::gate_of(conn, &excluding, &current).unwrap(), accounts::Gate::Met, "{when}");
    };
    assert!(accounts::ensure_release_needs(&conn).unwrap(), "the first start on R2a2 backfills");
    expect(&conn, "backfilled");
    assert!(!accounts::ensure_release_needs(&conn).unwrap(), "and only once");
    // a restore replays the log: the release's capabilities are re-derived, ident5 is kept
    chorus_server::project::rebuild(&mut conn).unwrap();
    expect(&conn, "rebuilt");
    // an older database restored into this build has no marker: it is backfilled again
    conn.execute("DELETE FROM server_meta WHERE key = ?1", [accounts::RELEASE_CAPS_KEY]).unwrap();
    for acct in [&excluding, &cleared, &exempt] {
        conn.execute("UPDATE account SET needs = '[\"ident5\"]' WHERE id = ?1", [acct]).unwrap();
    }
    assert!(accounts::ensure_release_needs(&conn).unwrap());
    expect(&conn, "restored");
}

/// R2a2 review M2: the startup backfill catches up after a rollback and roll-forward. A deploy-5
/// build started on the same database writes a Dual (its `dual-edit.ts` is shipped) and records
/// its `account.needs` as deploy 5 knew them, without `ident4`; rolling forward again finds
/// `release_caps` already naming this release, yet the ops appended after the covered position
/// must still be backfilled through `sync::needs_for`, keeping every prior capability, and the
/// catch-up is a no-op once it has run.
#[test]
fn the_release_backfill_catches_up_after_a_rollback_and_roll_forward() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    let now = 1_790_000_400_000i64;
    let acct = new_id(now as u64, [61; 10]);
    let scope = format!("account:{acct}");
    conn.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'system', 'rb', 0)", [&acct]).unwrap();
    chorus_server::access::scope::grant(&conn, &acct, &scope).unwrap();
    let mut n = 0u8;
    let mut next = || {
        n += 1;
        new_id(now as u64 + u64::from(n), [n; 10])
    };
    let (m1, m2) = (next(), next());
    let mut t = now;
    let mut write = |conn: &rusqlite::Connection, kind: &str, entity: &str, payload: Value| {
        t += 1;
        chorus_server::ingest::server_op(conn, &acct, kind, &scope, Some(entity), payload, t).unwrap().op
    };
    write(&conn, "member.create", &m1, json!({"name": "A"}));
    write(&conn, "member.create", &m2, json!({"name": "B"}));
    // This release's first start on the database: backfilled and covered through these ops.
    assert!(accounts::ensure_release_needs(&conn).unwrap(), "the first start backfills");
    assert_eq!(accounts::needs(&conn, &acct).unwrap(), Vec::<String>::new());
    assert!(!accounts::ensure_release_needs(&conn).unwrap(), "caught up");

    // Roll back to deploy 5: it writes a Dual and keeps needs as it knew them (no ident4).
    let (dual_ty, [v1, v2]) = chorus_core::identity::template_patches(&acct, "dual").unwrap();
    write(&conn, "reltype.set", &dual_ty, v1);
    write(&conn, "reltype.set", &dual_ty, v2);
    let row = next();
    write(
        &conn,
        "relationship.set",
        &row,
        json!({
            "form": "v2",
            "type_id": dual_ty,
            "ends": [
                {"role": "peer", "kind": "member", "id": m1},
                {"role": "peer", "kind": "member", "id": m2}
            ]
        }),
    );
    conn.execute("UPDATE account SET needs = '[\"ident5\"]' WHERE id = ?1", [&acct]).unwrap();

    // Roll forward: the marker still names this release, but the ops after the covered position
    // are backfilled, keeping the capability recorded outside the release.
    assert!(accounts::ensure_release_needs(&conn).unwrap(), "the roll-forward catches up");
    assert_eq!(accounts::needs(&conn, &acct).unwrap(), vec!["ident4", "ident5"]);
    assert!(!accounts::ensure_release_needs(&conn).unwrap(), "and is a no-op once caught up");
}

/// R2a2 review M2: the catch-up (`backfill_needs_since`) closes each touched relation entity's
/// earlier `relationship.set` history within the account before asking `sync::needs_for`, so a
/// sparse patch written by a rolled-back build that omits `type_id` still folds its stored
/// type (the Contains bridge) and writes no false `ident4` need that would lock old devices out.
#[test]
fn the_release_backfill_catch_up_closes_relation_prefixes_per_account() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    let now = 1_790_000_500_000i64;
    let acct = new_id(now as u64, [71; 10]);
    let scope = format!("account:{acct}");
    conn.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'system', 'pf', 0)", [&acct]).unwrap();
    chorus_server::access::scope::grant(&conn, &acct, &scope).unwrap();
    let mut n = 0u8;
    let mut next = || {
        n += 1;
        new_id(now as u64 + u64::from(n), [n; 10])
    };
    let (m, g) = (next(), next());
    let mut t = now;
    let mut write = |conn: &rusqlite::Connection, kind: &str, entity: &str, payload: Value| {
        t += 1;
        chorus_server::ingest::server_op(conn, &acct, kind, &scope, Some(entity), payload, t).unwrap().op
    };
    write(&conn, "member.create", &m, json!({"name": "A"}));
    write(&conn, "group.create", &g, json!({"name": "G", "kind": "subsystem", "can_front": false}));
    let pref =
        write(&conn, "pref.set", &next(), json!({"device": "", "key": format!("member_subsystem:{m}"), "value": g}));
    let (ty, [v1, v2]) = chorus_core::identity::template_patches(&acct, "contains").unwrap();
    write(&conn, "reltype.set", &ty, v1);
    write(&conn, "reltype.set", &ty, v2);
    let bridge = chorus_core::identity::legacy_contains_id(&acct, &m);
    let ends = json!([
        {"role": "from", "kind": "member", "id": m},
        {"role": "to", "kind": "group", "id": g}
    ]);
    write(
        &conn,
        "relationship.set",
        &bridge,
        json!({"form": "v2", "type_id": ty, "ends": ends, "migration_source": pref.id}),
    );
    assert!(accounts::ensure_release_needs(&conn).unwrap(), "the first start backfills");
    assert_eq!(accounts::needs(&conn, &acct).unwrap(), Vec::<String>::new(), "exempt legacy writes");
    assert!(!accounts::ensure_release_needs(&conn).unwrap());

    // Roll back: a sparse patch on the bridge with no `type_id` (the prefix says Contains, so its
    // effect is ident1, not ident4). The old build keeps needs as it knew them.
    write(&conn, "relationship.set", &bridge, json!({"form": "v2", "see": "off"}));
    conn.execute("UPDATE account SET needs = '[\"ident5\"]' WHERE id = ?1", [&acct]).unwrap();

    assert!(accounts::ensure_release_needs(&conn).unwrap(), "the roll-forward catches up");
    assert_eq!(accounts::needs(&conn, &acct).unwrap(), vec!["ident5"], "no false ident4 from the sparse patch");
    assert!(!accounts::ensure_release_needs(&conn).unwrap(), "and is a no-op once caught up");
}

/// D-443 / IDENTITY_STEP2 §4 caller matrix: projection, rebuild, backfill, warnings (`needs_for`
/// preview with prefix context), and the access reference evaluator all agree via the single
/// `chorus_core::sync::needs_for` choke point.
#[test]
fn needs_for_caller_matrix() {
    caller_matrix(&[]);
    // I3m, as the release that turns `ident4m` on will have it: a remap that names a maintainer
    let next: &'static [&'static str] = &[chorus_core::sync::CAP_IDENT4M];
    let _on = chorus_server::held::enable_next_caps_for_test(next);
    caller_matrix(next);
}

fn caller_matrix(next: &'static [&'static str]) {
    use chorus_core::access::reference::{AccountRecord, Facts, Mode, Principal, Subject, World, judge_write};

    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    let acct = new_id(1_790_000_000_000, [51; 10]);
    let scope = format!("account:{acct}");
    conn.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'system', 'mat', 0)", [&acct]).unwrap();
    chorus_server::access::scope::grant(&conn, &acct, &scope).unwrap();

    let now = 1_790_000_200_000i64;
    let m1 = new_id(now as u64, [11; 10]);
    let m2 = new_id(now as u64, [12; 10]);
    chorus_server::ingest::server_op(&conn, &acct, "member.create", &scope, Some(&m1), json!({"name": "A"}), now)
        .unwrap();
    chorus_server::ingest::server_op(&conn, &acct, "member.create", &scope, Some(&m2), json!({"name": "B"}), now + 1)
        .unwrap();
    let remap_id = new_id(now as u64 + 2, [13; 10]);
    let entry = |mode: &str, to: &[&String], past: &str, counts: &str| json!([{"id": "e1", "from": [m1], "to": to, "mode": mode, "past": past, "counts": counts, "handles": "keep"}]);
    let mut remap = json!({"effective_at": now + 2, "scope": "partial"});
    if next.is_empty() {
        remap["entries"] = entry("replaced", &[&m2], "heirs", "merged");
    } else {
        remap["entries"] = entry("ended", &[], "keep", "split");
        remap["maintainer"] = json!(m2);
    }
    chorus_server::ingest::server_op(&conn, &acct, "remap.create", &scope, Some(&remap_id), remap, now + 2).unwrap();

    let all_ops = oplog::for_scope_kinds(&conn, &scope, "").unwrap();
    let mut expected = vec![chorus_core::sync::CAP_IDENT2.to_string()];
    expected.extend(next.iter().map(|c| c.to_string()));

    // 1. Live projection (`remap::project` -> `accounts::sync_needs`).
    assert_eq!(accounts::needs(&conn, &acct).unwrap(), expected, "caller 1: live projection");

    // 2. Rebuild (`reset_sealed` + replay -> `accounts::sync_needs`).
    chorus_server::project::rebuild(&mut conn).unwrap();
    assert_eq!(accounts::needs(&conn, &acct).unwrap(), expected, "caller 2: rebuild");

    // 3. Backfill (`accounts::backfill_needs`).
    conn.execute("UPDATE account SET needs = '[]' WHERE id = ?1", [&acct]).unwrap();
    accounts::backfill_needs(&conn, &chorus_server::held::enabled_caps()).unwrap();
    assert_eq!(accounts::needs(&conn, &acct).unwrap(), expected, "caller 3: backfill");

    // 4. Device upgrade warning preview (`chorus_core::sync::needs_for` with prefix).
    assert_eq!(
        chorus_core::sync::needs_for(all_ops.iter(), &chorus_server::held::enabled_caps()),
        expected,
        "caller 4: warnings preview"
    );

    // 5. Access reference evaluator (`World::from_log` + `judge_write` via `sync::gates_met`).
    let mut facts = Facts::default();
    facts.accounts.insert(
        acct.clone(),
        AccountRecord { id: acct.clone(), kind: "system".into(), exists: true, ..AccountRecord::default() },
    );
    let held = chorus_core::access::reference::HeldInputs { next_caps: next, ..Default::default() };
    let w = World::from_log_with_evidence(&all_ops, &facts, &held);
    assert_eq!(w.accounts[&acct].needs, expected, "caller 5: reference world needs");
    let candidate = Op {
        id: new_id(now as u64 + 10, [19; 10]),
        kind: "member.set".into(),
        v: 1,
        scope: scope.clone(),
        entity_id: Some(m1.clone()),
        hlc: Hlc::new((now + 10) as u64, 0, 1),
        device_at: now + 10,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({"name": "A2"}),
        seq: None,
        account_id: Some(acct.clone()),
        device_id: Some("d1".into()),
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    };
    let old_dev = Subject {
        account: acct.clone(),
        principal: Principal::Device { device_id: "d1".into(), caps: expected[..expected.len() - 1].to_vec() },
        is_admin: false,
    };
    let new_dev = Subject {
        account: acct.clone(),
        principal: Principal::Device { device_id: "d1".into(), caps: expected.clone() },
        is_admin: false,
    };
    assert_eq!(judge_write(&w, &old_dev, &candidate, Mode::Live, now + 10).code(), Some("upgrade_required"));
    assert!(judge_write(&w, &new_dev, &candidate, Mode::Live, now + 10).is_allowed());
}

mod relationship_warning_ownership {
    use crate::common::source_scan::collect_rs_files;
    use std::path::{Path, PathBuf};
    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap().to_path_buf()
    }

    fn rel_path(root: &Path, path: &Path) -> String {
        path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/")
    }

    fn collect(dir: &Path, exts: &[&str], out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries {
            let path = entry.expect("entry").path();
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if path.is_dir() {
                if name != "node_modules" && name != "pkg" {
                    collect(&path, exts, out);
                }
            } else if exts.iter().any(|e| name.ends_with(e)) && !name.contains(".test.") {
                out.push(path);
            }
        }
    }

    /// IDENTITY_STEP2 §6.3: only core interprets a peer's hello. Both editors and the Dual
    /// sheet must keep using the shared preview, including the separate web confirmation.
    #[test]
    fn relationship_device_warnings_have_one_owner() {
        let root = repo_root();
        let mut files = Vec::new();
        collect(&root.join("web/src"), &[".ts", ".svelte"], &mut files);
        collect(&root.join("android/app/src/main"), &[".kt"], &mut files);
        collect_rs_files(&root.join("crates/chorus-core/src"), &mut files);
        let mut owners = Vec::new();
        for file in files {
            let src = std::fs::read_to_string(&file).unwrap();
            if src.contains("will be read-only until it updates Chorus.") {
                owners.push(rel_path(&root, &file));
            }
        }
        assert_eq!(owners, ["crates/chorus-core/src/api.rs"]);
        for (dir, names, call) in [
            (
                "web/src/lib/ui",
                &[
                    "RelationshipTypeEditor.svelte",
                    "TypeChangeReview.svelte",
                    "RelationMore.svelte",
                    "DualSheet.svelte",
                ][..],
                "<RelationshipWarnings ",
            ),
            (
                "android/app/src/main/kotlin/garden/vayne/chorus/ui",
                &["RelationshipTypesDrawer.kt", "RelationMoreSheet.kt", "DualSheet.kt"][..],
                "RelationshipWarnings(chorus,",
            ),
        ] {
            for name in names {
                let src = std::fs::read_to_string(root.join(dir).join(name)).unwrap();
                assert!(src.contains(call), "{name} lost the shared warning");
            }
        }
    }
}

/// S1a and I3m (IDENTITY §11.1): what a release does that turns one of the two on, before one does. `write` makes the
/// data of the capability `cap`, all of it by this release, which records no need for it.
fn activation_of(cap: &'static str, write: impl Fn(&rusqlite::Connection, &str, &[String; 3])) {
    use chorus_core::sync::{ALL_CAPS, ENABLED_CAPS_FOR_RELEASE};
    use chorus_server::held::enable_next_caps_for_test;
    assert!(!ENABLED_CAPS_FOR_RELEASE.contains(&cap), "{cap} is on: this rehearsal is over, and its caps are not next");
    let on: &'static [&'static str] = Box::leak(vec![cap].into_boxed_slice());
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    let now = 1_790_000_300_000i64;
    let account = |seed: u8, members: [&str; 3]| {
        let acct = new_id(now as u64, [seed; 10]);
        let scope = format!("account:{acct}");
        conn.execute(
            "INSERT INTO account(id, kind, handle, created_at) VALUES (?1, 'system', ?2, 0)",
            [&acct, &format!("h{seed}")],
        )
        .unwrap();
        chorus_server::access::scope::grant(&conn, &acct, &scope).unwrap();
        let mut i = seed;
        let members = members.map(|name| {
            i += 1;
            let id = new_id(now as u64, [i; 10]);
            let at = now + i64::from(i);
            let made = json!({"name": name});
            chorus_server::ingest::server_op(&conn, &acct, "member.create", &scope, Some(&id), made, at).unwrap();
            id
        });
        (acct, members)
    };
    let (theirs, members) = account(80, ["A", "B", "C"]);
    let (untouched, _) = account(90, ["D", "E", "F"]);
    write(&conn, &theirs, &members);
    accounts::ensure_release_needs(&conn).unwrap();
    let needs = |conn: &rusqlite::Connection| [&theirs, &untouched].map(|a| accounts::needs(conn, a).unwrap());
    let meta = |conn: &rusqlite::Connection| -> Vec<(String, String)> {
        let mut st = conn.prepare("SELECT key, value FROM server_meta ORDER BY key").unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap()
    };
    let before = needs(&conn);
    assert!(!before[0].contains(&cap.to_string()), "off: nothing says so");
    let mut with = before.clone();
    with[0].push(cap.into());
    with[0].sort();

    // a start that breaks off after the backfill, at the mark it leaves last, leaves nothing of either behind
    let marks = meta(&conn);
    {
        let _next = enable_next_caps_for_test(on);
        conn.execute_batch(
            "CREATE TEMP TRIGGER broken BEFORE UPDATE ON server_meta WHEN NEW.key LIKE '%release%'
             BEGIN SELECT raise(ABORT, 'broken off'); END;
             CREATE TEMP TRIGGER broken_new BEFORE INSERT ON server_meta WHEN NEW.key LIKE '%release%'
             BEGIN SELECT raise(ABORT, 'broken off'); END;",
        )
        .unwrap();
        assert!(accounts::ensure_release_needs(&conn).unwrap_err().to_string().contains("broken off"));
        assert_eq!((needs(&conn), meta(&conn)), (before.clone(), marks), "neither or both");
        conn.execute_batch("DROP TRIGGER broken; DROP TRIGGER broken_new;").unwrap();

        // the next start does it, once, for those who have it and nobody else
        assert!(accounts::ensure_release_needs(&conn).unwrap());
        assert_eq!(needs(&conn), with, "{cap}");
        assert!(!accounts::ensure_release_needs(&conn).unwrap(), "caught up");
        chorus_server::project::rebuild(&mut conn).unwrap();
        assert_eq!(needs(&conn), with, "a rebuild finds the same");
        // devices: an app that doesn't know it stops for that account, one that does goes on
        let caps = |c: &[&str]| c.iter().map(|c| c.to_string()).collect::<Vec<_>>();
        let old = caps(&ALL_CAPS.iter().copied().filter(|c| *c != cap).collect::<Vec<_>>());
        let met = |caps: &[String], account: usize| chorus_core::sync::gates_met(caps, &with[account]);
        assert!(!met(&old, 0) && met(&caps(ALL_CAPS), 0));
        assert!(met(&old, 1), "nobody else is stopped");
    }

    // §3.3's way back: the build with it off again keeps the need, through a rebuild too, and on again it is right
    assert!(accounts::ensure_release_needs(&conn).unwrap(), "another release");
    assert_eq!(needs(&conn), with, "the fallback takes nothing away");
    chorus_server::project::rebuild(&mut conn).unwrap();
    assert_eq!(needs(&conn), with, "nor by a rebuild");
    let _next = enable_next_caps_for_test(on);
    accounts::ensure_release_needs(&conn).unwrap();
    assert_eq!(needs(&conn), with);
    conn.execute("UPDATE account SET needs = '[]'", []).unwrap();
    accounts::backfill_needs(&conn, &chorus_server::held::enabled_caps()).unwrap();
    assert_eq!(needs(&conn), with, "and the log says so by itself, as a backup's check asks");
}

#[test]
fn ident1_atomic_activation_and_backfill() {
    activation_of(chorus_core::sync::CAP_IDENT1, |conn, acct, [garden, ..]| {
        let scope = format!("account:{acct}");
        let mut at = 1_790_000_400_000i64;
        let mut write = |kind: &str, entity: &str, payload: Value| {
            at += 1;
            chorus_server::ingest::server_op(conn, acct, kind, &scope, Some(entity), payload, at).unwrap().op
        };
        let group = new_id(1_790_000_400_000, [101; 10]);
        write("group.create", &group, json!({"name": "G", "kind": "subsystem", "can_front": false}));
        let pref = json!({"device": "", "key": format!("member_subsystem:{garden}"), "value": group});
        let pref = write("pref.set", &new_id(1_790_000_400_000, [102; 10]), pref);
        let (ty, [v1, v2]) = chorus_core::identity::template_patches(acct, "contains").unwrap();
        write("reltype.set", &ty, v1);
        write("reltype.set", &ty, v2);
        let row = json!({"form": "v2", "type_id": ty, "migration_source": pref.id, "see": {"forward": true, "back": "inherit"},
            "ends": [{"role": "from", "kind": "member", "id": garden}, {"role": "to", "kind": "group", "id": group}]});
        write("relationship.set", &chorus_core::identity::legacy_contains_id(acct, garden), row);
    });
}

#[test]
fn ident4m_atomic_activation_and_backfill() {
    activation_of(chorus_core::sync::CAP_IDENT4M, |conn, acct, [ended, _, maintainer]| {
        let at = 1_790_000_400_000i64;
        let remap = json!({"effective_at": at, "scope": "partial", "maintainer": maintainer, "entries": [
            {"id": "e1", "from": [ended], "to": [], "mode": "ended", "past": "keep", "counts": "split", "handles": "keep"}]});
        let (scope, id) = (format!("account:{acct}"), new_id(at as u64, [103; 10]));
        chorus_server::ingest::server_op(conn, acct, "remap.create", &scope, Some(&id), remap, at).unwrap();
    });
}
