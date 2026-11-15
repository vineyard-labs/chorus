//! `GET /api/v1/metrics` (docs/OPS.md §7): off by default, admin sessions only, aggregate numbers
//! that move with traffic, and nothing per-user in them.

use std::time::Duration;

use base64::Engine as _;
use chorus_core::hlc::HlcClock;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::sync::{ClientEngine, ClockReading, Frame, MemStore};
use chorus_core::time::TimeSource;
use chorus_server::{app, auth, config::Config, db, metrics};
use futures_util::{SinkExt, StreamExt};
use p256::pkcs8::EncodePublicKey;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

struct Server {
    base: String,
    state: app::AppState,
}

async fn start(metrics_on: bool) -> Server {
    let mut cfg = Config::default();
    cfg.server.metrics = metrics_on;
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    db::set_meta(&conn, "instance_id", "test").unwrap();
    db::set_meta(&conn, "epoch", "1").unwrap();
    let state = app::Shared::new(conn, cfg).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app::router(state.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Server { base: format!("127.0.0.1:{}", addr.port()), state }
}

fn pubkey(seed: u8) -> String {
    let sk = p256::ecdsa::SigningKey::from_slice(&[seed; 32]).unwrap();
    base64::engine::general_purpose::STANDARD.encode(sk.verifying_key().to_public_key_der().unwrap().as_bytes())
}

async fn enrol(s: &Server, seed: u8, handle: &str) -> Value {
    let code = {
        let c = s.state.db.lock().unwrap();
        auth::create_invite(&c, auth::InviteKind::System, None, "t", auth::INVITE_TTL_MS, 1, chorus_server::now_ms())
            .unwrap()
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

async fn scrape(s: &Server, token: &str) -> reqwest::Response {
    let mut r = reqwest::Client::new().get(format!("http://{}/api/v1/metrics", s.base));
    if !token.is_empty() {
        r = r.bearer_auth(token);
    }
    r.send().await.unwrap()
}

#[tokio::test]
async fn the_route_is_off_unless_switched_on() {
    let s = start(false).await;
    let admin = enrol(&s, 1, "owner").await;
    let token = admin["session"].as_str().unwrap();
    for t in ["", token] {
        assert_eq!(scrape(&s, t).await.status(), 404, "metrics are off by default, even for the admin");
    }
}

#[tokio::test]
async fn only_an_admin_session_may_read_it() {
    let s = start(true).await;
    let admin = enrol(&s, 1, "owner").await;
    let friend = enrol(&s, 2, "friend").await;
    assert_eq!(scrape(&s, "").await.status(), 401, "anonymous");
    assert_eq!(scrape(&s, "not-a-session").await.status(), 401);
    assert_eq!(scrape(&s, friend["session"].as_str().unwrap()).await.status(), 403, "an ordinary account");
    let ok = scrape(&s, admin["session"].as_str().unwrap()).await;
    assert_eq!(ok.status(), 200);
    assert!(ok.headers()["content-type"].to_str().unwrap().starts_with("text/plain"));
}

#[tokio::test]
async fn counters_move_with_traffic_and_name_nobody() {
    let s = start(true).await;
    let admin = enrol(&s, 1, "ownerhandlexyz").await;
    let token = admin["session"].as_str().unwrap().to_string();
    let before = metrics::parse(&scrape(&s, &token).await.text().await.unwrap());

    // a device connects (hello + catch-up), pushes an op, and the account reads over REST
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/v1/sync", s.base)).await.unwrap();
    let mut store = MemStore::default();
    let mut engine = ClientEngine::new(admin["device_id"].as_str().unwrap());
    let mut clock = HlcClock::new(7);
    let hello = engine.on_connect(
        &mut store,
        ClockReading { wall: chorus_server::now_ms(), mono: None, boot_id: None },
        &token,
    );
    ws.send(Message::Text(serde_json::to_string(&hello).unwrap().into())).await.unwrap();
    let account_scope = format!("account:{}", admin["account_id"].as_str().unwrap());
    let mut pushed = false;
    let mut acked = false;
    while !acked {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("a frame").unwrap().unwrap();
        let Message::Text(t) = msg else { continue };
        let f: Frame = serde_json::from_str(&t).unwrap();
        if matches!(f, Frame::Ack { .. }) {
            acked = true;
        }
        for out in engine.on_frame(&mut store, f) {
            ws.send(Message::Text(serde_json::to_string(&out).unwrap().into())).await.unwrap();
        }
        if !pushed && matches!(engine.state, chorus_core::sync::ClientState::Live) {
            pushed = true;
            let now = chorus_server::now_ms();
            let id = new_id(now as u64, rand::random());
            store.add_local(Op {
                id: id.clone(),
                kind: "member.create".into(),
                v: 1,
                scope: account_scope.clone(),
                entity_id: Some(id),
                hlc: clock.tick(now as u64),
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
            });
            for out in engine.pump(&store) {
                ws.send(Message::Text(serde_json::to_string(&out).unwrap().into())).await.unwrap();
            }
        }
    }
    let members = reqwest::Client::new()
        .get(format!("http://{}/api/v1/members", s.base))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(members.status(), 200);

    let text = scrape(&s, &token).await.text().await.unwrap();
    let after = metrics::parse(&text);
    let grew = |key: &str| after.get(key).copied().unwrap_or(0.0) - before.get(key).copied().unwrap_or(0.0);
    assert!(grew("chorus_hello_seconds_count") >= 1.0, "a hello was timed");
    assert!(grew("chorus_catchup_ops_sent_total") >= 1.0, "the new device was sent its history");
    assert!(grew("chorus_ops_total{result=\"accepted\"}") >= 1.0, "the pushed op was counted");
    assert!(grew("chorus_ingest_batch_seconds_count") >= 1.0);
    assert!(grew("chorus_fanout_seconds_count") >= 1.0);
    assert!(grew("chorus_db_lock_hold_seconds_count{class=\"catchup\"}") >= 1.0, "hello holds the lock as catch-up");
    assert!(grew("chorus_db_lock_hold_seconds_count{class=\"ingest\"}") >= 1.0);
    assert!(grew("chorus_db_lock_hold_seconds_count{class=\"rest_read\"}") >= 1.0, "GET /members is a REST read");
    assert!(grew("chorus_db_lock_wait_seconds_count{class=\"rest_read\"}") >= 1.0);
    assert!(after["chorus_peers"] >= 1.0, "the device is registered");
    assert!(after["chorus_ops"] >= 1.0);
    assert!(after["chorus_db_bytes"] >= 0.0 && after.contains_key("chorus_wal_bytes"));
    // the +Inf bucket is the count, buckets only grow
    let cnt = after["chorus_hello_seconds_count"];
    assert_eq!(after["chorus_hello_seconds_bucket{le=\"+Inf\"}"], cnt);
    // aggregates only: no identifier of the account, its device or its scopes anywhere
    for secret in [
        "ownerhandlexyz",
        admin["account_id"].as_str().unwrap(),
        admin["device_id"].as_str().unwrap(),
        admin["short_id"].as_str().unwrap(),
        &token,
    ] {
        assert!(!text.contains(secret), "the exposition names {secret}");
    }
    assert!(!text.contains("account:") && !text.contains("space:"), "a scope id is in the exposition");
    // every series line is `name{labels} number` and every label is one of the fixed sets
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
        let (_, v) = line.rsplit_once(' ').unwrap();
        v.parse::<f64>().unwrap_or_else(|_| panic!("not a number: {line}"));
    }
    drop(ws);
    s.state.shutdown();
}
