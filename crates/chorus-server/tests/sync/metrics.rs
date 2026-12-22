//! `GET /api/v1/metrics` (docs/OPS.md §7): off by default, admin sessions only, aggregate numbers
//! that move with traffic, and nothing per-user in them.

use crate::common;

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

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn wal_rest_reads_bypass_the_writer_and_bookkeeping_still_writes() {
    let dir = common::http_test_dir("metrics-wal");
    let mut cfg = Config::default();
    cfg.server.metrics = true;
    cfg.server.data_dir = dir.clone();
    let mut conn = db::open(&cfg.db_path()).unwrap();
    db::migrate(&mut conn).unwrap();
    let state = app::Shared::new(conn, cfg).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = listener.local_addr().unwrap().to_string();
    let router = app::router(state.clone());
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .unwrap();
    });
    let s = Server { base, state };
    let admin = enrol(&s, 90, "poolowner").await;
    let token = admin["session"].as_str().unwrap();
    let before = metrics::parse(&scrape(&s, token).await.text().await.unwrap());
    let http = reqwest::Client::new();
    let members = format!("http://{}/api/v1/members", s.base);
    {
        // A deliberately held catch-up writer cannot prevent a fresh-session REST response.
        let _writer = s.state.db.write(metrics::Class::Catchup);
        let response = tokio::time::timeout(Duration::from_secs(2), http.get(&members).bearer_auth(token).send())
            .await
            .expect("REST reads must not wait for the writer")
            .unwrap();
        assert_eq!(response.status(), 200);
        let _ = response.bytes().await.unwrap();
    }
    {
        let _writer = s.state.db.write(metrics::Class::Catchup);
        let response =
            tokio::time::timeout(Duration::from_secs(2), http.get(&members).bearer_auth("chorus_made_up").send())
                .await
                .expect("invalid API tokens must not wait for the writer")
                .unwrap();
        assert_eq!(response.status(), 401);
        let _ = response.bytes().await.unwrap();
    }
    for at in [None, Some(chorus_server::now_ms() - chorus_server::reconcile::WINDOW_MS - 1)] {
        {
            let writer = s.state.db.write(metrics::Class::Other);
            db::set_meta(&writer, "restore_open", "1").unwrap();
            writer.execute("DELETE FROM server_meta WHERE key='restore_at'", []).unwrap();
            if let Some(at) = at {
                db::set_meta(&writer, "restore_at", &at.to_string()).unwrap();
            }
        }
        let response =
            http.get(format!("http://{}/api/v1/admin/health", s.base)).bearer_auth(token).send().await.unwrap();
        assert_eq!(response.status(), 200, "health persists restore-window maintenance");
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["restore_window"]["open"], at.is_none());
        if at.is_some() {
            let reader = s.state.db.read(metrics::Class::Other);
            assert_eq!(db::meta(&reader, "restore_open").unwrap().as_deref(), Some("0"));
            assert_eq!(
                chorus_server::reconcile::closes_at(&reader, 0).unwrap(),
                None,
                "clock rollback cannot reopen it"
            );
        }
    }
    let ttl = s.state.cfg.limits.session_days as i64 * 86_400_000;
    {
        let writer = s.state.db.write(metrics::Class::Other);
        writer
            .execute(
                "UPDATE session SET expires_at=?2 WHERE token_hash=?1",
                rusqlite::params![auth::hash(token), chorus_server::now_ms() + ttl - 61_000],
            )
            .unwrap();
        writer.execute("UPDATE device SET last_seen_at=0 WHERE id=?1", [admin["device_id"].as_str().unwrap()]).unwrap();
    }
    assert_eq!(http.get(&members).bearer_auth(token).send().await.unwrap().status(), 200);
    {
        let reader = s.state.db.read(metrics::Class::Other);
        let seen: i64 = reader
            .query_row("SELECT last_seen_at FROM device WHERE id=?1", [admin["device_id"].as_str().unwrap()], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(seen > 0, "a due refresh still writes the device touch");
        let expires: i64 = reader
            .query_row("SELECT expires_at FROM session WHERE token_hash=?1", [auth::hash(token)], |r| r.get(0))
            .unwrap();
        assert!(expires > chorus_server::now_ms() + ttl - 5_000);
    }
    let created = http
        .post(format!("http://{}/api/v1/tokens", s.base))
        .bearer_auth(token)
        .json(&json!({"name":"test", "scopes":["read:members"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), 201);
    let api: Value = created.json().await.unwrap();
    assert_eq!(http.get(&members).bearer_auth(api["token"].as_str().unwrap()).send().await.unwrap().status(), 200);
    {
        let reader = s.state.db.read(metrics::Class::Other);
        let used: Option<i64> = reader
            .query_row("SELECT last_used_at FROM api_token WHERE id=?1", [api["id"].as_str().unwrap()], |r| r.get(0))
            .unwrap();
        assert!(used.is_some(), "API-token reads retain last_used_at writes");
    }
    {
        // Releasing a writer held across an await must not depend on Tokio's timer driver:
        // the request waits on a blocking worker while promoting its reader.
        let state = s.state.clone();
        let credential = token.to_owned();
        let (ready_tx, ready) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let writer = state.db.write(metrics::Class::Other);
            let expires = chorus_server::now_ms() + 60_000;
            writer
                .execute(
                    "UPDATE session SET expires_at=?2 WHERE token_hash=?1",
                    rusqlite::params![auth::hash(&credential), expires],
                )
                .unwrap();
            let before = metrics::get().reader_hold[metrics::Class::RestRead as usize].count();
            ready_tx.send(()).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while metrics::get().reader_hold[metrics::Class::RestRead as usize].count() == before
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(1));
            }
            let returned = metrics::get().reader_hold[metrics::Class::RestRead as usize].count() > before;
            // Only expire after the request returned its reader to promote. The live
            // timestamp above is far ahead, so reader-side rejection cannot pass this test.
            writer.execute("UPDATE session SET expires_at=0 WHERE token_hash=?1", [auth::hash(&credential)]).unwrap();
            drop(writer);
            returned
        });
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
        let expired = http.get(&members).bearer_auth(token).send().await.unwrap();
        assert_eq!(expired.status(), 401, "expiry is rechecked after the writer wait");
        let _ = expired.bytes().await.unwrap();
        assert!(holder.join().unwrap(), "the refresh returned its reader before waiting for the writer");
        s.state
            .db
            .write(metrics::Class::Other)
            .execute(
                "UPDATE session SET expires_at=?2 WHERE token_hash=?1",
                rusqlite::params![auth::hash(token), chorus_server::now_ms() + ttl],
            )
            .unwrap();
    }
    {
        let writer = s.state.db.write(metrics::Class::Other);
        writer
            .execute(
                "INSERT INTO front_system_cache(account_id,projection_version,last_front_seq,projection,append_guard)
             VALUES(?1,0,0,'{}','{}')",
                [admin["account_id"].as_str().unwrap()],
            )
            .unwrap();
    }
    let front = http.get(format!("http://{}/api/v1/front", s.base)).bearer_auth(token).send().await.unwrap();
    assert_eq!(front.status(), 200, "front reads retain their lazy cache repair");
    let _ = front.bytes().await.unwrap();
    {
        let reader = s.state.db.read(metrics::Class::Other);
        let stale: i64 = reader
            .query_row("SELECT count(*) FROM front_system_cache WHERE projection_version=0", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stale, 0, "the invalid derived cache was repaired on the writer");
    }
    let text = scrape(&s, token).await.text().await.unwrap();
    let after = metrics::parse(&text);
    for metric in ["chorus_db_reader_wait_seconds", "chorus_db_reader_hold_seconds"] {
        let count = format!("{metric}_count{{class=\"rest_read\"}}");
        assert!(after[&count] > before[&count]);
        assert_eq!(after[&format!("{metric}_bucket{{class=\"rest_read\",le=\"+Inf\"}}")], after[&count]);
    }
    for secret in [token, "poolowner", admin["account_id"].as_str().unwrap(), api["token"].as_str().unwrap()] {
        assert!(!text.contains(secret));
    }
    drop(http);
    s.state.shutdown();
    stop.send(()).unwrap();
    server.await.unwrap();
    common::release(s.state, &dir).await;
}

struct Server {
    base: String,
    state: app::AppState,
}

/// The counters are process-wide and these tests run in parallel: the ones that read a counter's
/// delta take turns, so one test's traffic cannot appear in another's window.
static COUNTERS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
                unit: Vec::new(),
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
    assert!(text.contains("chorus_catchup_spool_permits_in_use"), "the catch-up spool permit bound is observable");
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
    // D-167: the disk alarm is always configured, and each volume reports what the platform says.
    assert_eq!(after["chorus_disk_alarm_configured_bytes"], (5u64 << 30) as f64);
    if cfg!(unix) {
        assert!(after["chorus_disk_free_bytes{volume=\"data\"}"] > 0.0);
        assert!(after.contains_key("chorus_disk_free_bytes{volume=\"backups\"}"));
        assert_eq!(after["chorus_disk_alarm{volume=\"data\"}"], 0.0);
    } else {
        assert!(!after.keys().any(|k| k.starts_with("chorus_disk_free_bytes")), "no guessing on Windows");
    }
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

/// D-167: an op the server holds for a later retry is counted as held, with its reason, not lumped
/// in with refusals.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_held_op_is_counted_by_reason() {
    let _turn = COUNTERS.lock().await;
    let s = start(true).await;
    let admin = enrol(&s, 3, "heldaccount").await;
    let token = admin["session"].as_str().unwrap().to_string();
    let account = admin["account_id"].as_str().unwrap().to_string();
    let before = metrics::parse(&scrape(&s, &token).await.text().await.unwrap());
    {
        let conn = s.state.db.write(metrics::Class::Other);
        chorus_server::accounts::suspend(&conn, &account, "test", chorus_server::now_ms()).unwrap();
    }
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/v1/sync", s.base)).await.unwrap();
    let mut store = MemStore::default();
    let mut engine = ClientEngine::new(admin["device_id"].as_str().unwrap());
    let mut clock = HlcClock::new(8);
    let hello = engine.on_connect(
        &mut store,
        ClockReading { wall: chorus_server::now_ms(), mono: None, boot_id: None },
        &token,
    );
    ws.send(Message::Text(serde_json::to_string(&hello).unwrap().into())).await.unwrap();
    let now = chorus_server::now_ms();
    let id = new_id(now as u64, rand::random());
    store.add_local(Op {
        id: id.clone(),
        kind: "member.create".into(),
        v: 1,
        scope: format!("account:{account}"),
        entity_id: Some(id.clone()),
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
        unit: Vec::new(),
    });
    let mut acked = false;
    while !acked {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("a frame").unwrap().unwrap();
        let Message::Text(t) = msg else { continue };
        let f: Frame = serde_json::from_str(&t).unwrap();
        acked = matches!(f, Frame::Ack { .. });
        for out in engine.on_frame(&mut store, f) {
            ws.send(Message::Text(serde_json::to_string(&out).unwrap().into())).await.unwrap();
        }
    }
    assert!(store.rejected.is_empty(), "{:?}", store.rejected);
    assert!(store.ops[&id].seq.is_none(), "the op is held, not stored");

    let after = metrics::parse(&scrape(&s, &token).await.text().await.unwrap());
    let grew = |key: &str| after.get(key).copied().unwrap_or(0.0) - before.get(key).copied().unwrap_or(0.0);
    assert!(grew("chorus_ops_held_total{reason=\"suspended\"}") >= 1.0, "counted by reason");
    assert!(grew("chorus_ops_total{result=\"held\"}") >= 1.0, "and as a held result");
    assert_eq!(grew("chorus_ops_total{result=\"rejected\"}"), 0.0, "a hold is not a refusal");
    drop(ws);
    s.state.shutdown();
}

/// D1's review (finding 1): a permanent refusal is a rejection, not a duplicate. An op answered an
/// error with `retry: false` (nothing stored, not held) fell into the duplicate branch, so
/// `ops_rejected` never counted a refusal at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_op_is_counted_as_rejected_not_as_a_duplicate() {
    let _turn = COUNTERS.lock().await;
    let s = start(true).await;
    let admin = enrol(&s, 3, "refusedaccount").await;
    let token = admin["session"].as_str().unwrap().to_string();
    let account = admin["account_id"].as_str().unwrap().to_string();
    let before = metrics::parse(&scrape(&s, &token).await.text().await.unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/v1/sync", s.base)).await.unwrap();
    let mut store = MemStore::default();
    let mut engine = ClientEngine::new(admin["device_id"].as_str().unwrap());
    let mut clock = HlcClock::new(9);
    let hello = engine.on_connect(
        &mut store,
        ClockReading { wall: chorus_server::now_ms(), mono: None, boot_id: None },
        &token,
    );
    ws.send(Message::Text(serde_json::to_string(&hello).unwrap().into())).await.unwrap();
    let now = chorus_server::now_ms();
    let id = new_id(now as u64, rand::random());
    // `member.set` may not carry `account_id`: `bad_request`, and no retry (it can never become valid)
    store.add_local(Op {
        id: id.clone(),
        kind: "member.set".into(),
        v: 1,
        scope: format!("account:{account}"),
        entity_id: Some(id.clone()),
        hlc: clock.tick(now as u64),
        device_at: now,
        tz_offset_min: 0,
        mono: None,
        boot_id: None,
        time_source: TimeSource::Auto,
        seen_seq: 0,
        member_id: None,
        payload: json!({"account_id": "evil"}),
        seq: None,
        account_id: None,
        device_id: None,
        occurred_at: None,
        received_at: None,
        unit: Vec::new(),
    });
    let mut refusal = None;
    while refusal.is_none() {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("a frame").unwrap().unwrap();
        let Message::Text(t) = msg else { continue };
        let f: Frame = serde_json::from_str(&t).unwrap();
        let ack = matches!(f, Frame::Ack { .. }).then(|| f.clone());
        for out in engine.on_frame(&mut store, f) {
            ws.send(Message::Text(serde_json::to_string(&out).unwrap().into())).await.unwrap();
        }
        if let Some(Frame::Ack { results, .. }) = ack {
            refusal = results.into_iter().find(|r| r.id == id);
        }
    }
    let refusal = refusal.expect("one result");
    assert!(refusal.seq.is_none(), "a refused op is not stored");
    let error = refusal.error.expect("a refusal");
    assert!(!error.retry, "permanent: {error:?}");
    assert!(store.rejected.contains_key(&id), "the client puts it in sync issues");

    let after = metrics::parse(&scrape(&s, &token).await.text().await.unwrap());
    let grew = |key: &str| after.get(key).copied().unwrap_or(0.0) - before.get(key).copied().unwrap_or(0.0);
    assert!(grew("chorus_ops_total{result=\"rejected\"}") >= 1.0, "a refusal is a rejection");
    assert_eq!(grew("chorus_ops_total{result=\"duplicate\"}"), 0.0, "it is not a duplicate");
    drop(ws);
    s.state.shutdown();
}

/// The read-lane finding: a read that turns out to need the writer (a session due for its refresh)
/// gives its Read-lane permit back before it waits for the writer, so two such requests cannot
/// starve every other read. One async worker, a file-backed database, and the writer held by a
/// separate OS thread for the whole window.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn refresh_due_reads_release_the_read_lane_while_they_wait() {
    let dir = common::http_test_dir("metrics-lane");
    let mut cfg = Config::default();
    cfg.server.data_dir = dir.clone();
    let mut conn = db::open(&cfg.db_path()).unwrap();
    db::migrate(&mut conn).unwrap();
    let state = app::Shared::new(conn, cfg).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = listener.local_addr().unwrap().to_string();
    let router = app::router(state.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let s = Server { base, state };
    let http = reqwest::Client::new();

    // One account with three devices; two of their sessions are due for their once-a-minute touch.
    let owner = enrol(&s, 91, "lanes").await;
    let account = owner["account_id"].as_str().unwrap().to_string();
    let mut devices = vec![owner];
    for seed in [92u8, 93] {
        let code = {
            let c = s.state.db.lock().unwrap();
            auth::create_invite(
                &c,
                auth::InviteKind::Device,
                Some(&account),
                "t",
                auth::INVITE_TTL_MS,
                1,
                chorus_server::now_ms(),
            )
            .unwrap()
        };
        let r = http
            .post(format!("http://{}/api/v1/auth/redeem", s.base))
            .json(&json!({"code": code, "device": {"name": format!("dev{seed}"), "platform": "cli", "public_key": pubkey(seed)}}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 201);
        devices.push(r.json().await.unwrap());
    }
    let ttl = s.state.cfg.limits.session_days as i64 * 86_400_000;
    {
        let writer = s.state.db.write(metrics::Class::Other);
        for device in &devices[..2] {
            writer
                .execute(
                    "UPDATE session SET expires_at=?2 WHERE token_hash=?1",
                    rusqlite::params![
                        auth::hash(device["session"].as_str().unwrap()),
                        chorus_server::now_ms() + ttl - 61_000
                    ],
                )
                .unwrap();
            writer
                .execute("UPDATE device SET last_seen_at=0 WHERE id=?1", [device["device_id"].as_str().unwrap()])
                .unwrap();
        }
    }
    let members = format!("http://{}/api/v1/members", s.base);
    let token = |i: usize| devices[i]["session"].as_str().unwrap().to_string();

    // Hold the writer on a real thread (an OS thread, not an async worker that would be stranded).
    let (ready_tx, ready) = std::sync::mpsc::channel();
    let (release_tx, release) = std::sync::mpsc::channel::<()>();
    let holder = {
        let state = s.state.clone();
        std::thread::spawn(move || {
            let _writer = state.db.write(metrics::Class::Catchup);
            ready_tx.send(()).unwrap();
            let _ = release.recv();
        })
    };
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    // Two refresh-due reads: each must reach the writer and wait there.
    let holds = metrics::get().reader_hold[metrics::Class::RestRead as usize].count();
    let mut waiting = Vec::new();
    for i in [0usize, 1] {
        let http = http.clone();
        let url = members.clone();
        let t = token(i);
        waiting
            .push(tokio::spawn(async move { http.get(&url).bearer_auth(t).send().await.unwrap().status().as_u16() }));
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while metrics::get().reader_hold[metrics::Class::RestRead as usize].count() < holds + 2 {
        assert!(std::time::Instant::now() < deadline, "both reads should have returned their snapshots");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // A third read, whose session needs no refresh, must not queue behind them.
    let fresh = tokio::time::timeout(Duration::from_secs(3), http.get(&members).bearer_auth(token(2)).send())
        .await
        .expect("a fresh-session read must not wait behind refresh-due reads")
        .unwrap();
    assert_eq!(fresh.status(), 200);
    let _ = fresh.bytes().await.unwrap();
    release_tx.send(()).unwrap();
    for w in waiting {
        assert_eq!(w.await.unwrap(), 200, "the refresh completes once the writer is free");
    }
    holder.join().unwrap();
    {
        // and the refreshes really happened
        let reader = s.state.db.read(metrics::Class::Other);
        for device in &devices[..2] {
            let expires: i64 = reader
                .query_row(
                    "SELECT expires_at FROM session WHERE token_hash=?1",
                    [auth::hash(device["session"].as_str().unwrap())],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(expires > chorus_server::now_ms() + ttl - 5_000);
        }
    }
    s.state.shutdown();
    let _ = dir;
}

/// The other half of the read-lane finding: a GET that only *might* need the writer (a lazy
/// named-front repair) reads first, so it does not queue behind a held writer while its cache is
/// valid, and it still repairs on the writer when the cache is stale.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_front_get_reads_without_the_writer_and_repairs_with_it() {
    let dir = common::http_test_dir("metrics-front-lane");
    let mut cfg = Config::default();
    cfg.server.data_dir = dir.clone();
    let mut conn = db::open(&cfg.db_path()).unwrap();
    db::migrate(&mut conn).unwrap();
    let state = app::Shared::new(conn, cfg).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = listener.local_addr().unwrap().to_string();
    let router = app::router(state.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let s = Server { base, state };
    let http = reqwest::Client::new();
    let admin = enrol(&s, 94, "frontlane").await;
    let token = admin["session"].as_str().unwrap();
    let account = admin["account_id"].as_str().unwrap();
    let front = format!("http://{}/api/v1/front", s.base);
    // The first read fills a valid cache (with the writer free).
    assert_eq!(http.get(&front).bearer_auth(token).send().await.unwrap().status(), 200);
    // With the writer held, the same read is a read: it must not wait.
    let (ready_tx, ready) = std::sync::mpsc::channel();
    let (release_tx, release) = std::sync::mpsc::channel::<()>();
    let holder = {
        let state = s.state.clone();
        std::thread::spawn(move || {
            let _writer = state.db.write(metrics::Class::Catchup);
            ready_tx.send(()).unwrap();
            let _ = release.recv();
        })
    };
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    let cached = tokio::time::timeout(Duration::from_secs(2), http.get(&front).bearer_auth(token).send())
        .await
        .expect("a GET with a valid cache must not wait for the writer")
        .unwrap();
    assert_eq!(cached.status(), 200);
    let _ = cached.bytes().await.unwrap();
    release_tx.send(()).unwrap();
    holder.join().unwrap();
    // A stale cache still repairs, on the writer.
    {
        let writer = s.state.db.write(metrics::Class::Other);
        writer
            .execute(
                "INSERT INTO front_system_cache(account_id,projection_version,last_front_seq,projection,append_guard)
                 VALUES(?1,0,0,'{}','{}') ON CONFLICT(account_id) DO UPDATE SET projection_version=0",
                [account],
            )
            .unwrap();
    }
    let repaired = http.get(&front).bearer_auth(token).send().await.unwrap();
    assert_eq!(repaired.status(), 200);
    let _ = repaired.bytes().await.unwrap();
    let reader = s.state.db.read(metrics::Class::Other);
    let stale: i64 = reader
        .query_row("SELECT count(*) FROM front_system_cache WHERE projection_version=0", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stale, 0, "the invalid derived cache was repaired on the writer");
    s.state.shutdown();
}

/// With one async worker, a write request waiting for a held writer must not stop the worker: a
/// timer and a read both complete while it waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_timer_and_a_read_complete_while_a_write_waits_for_the_writer() {
    let dir = common::http_test_dir("metrics-write-lane");
    let mut cfg = Config::default();
    cfg.server.data_dir = dir.clone();
    let mut conn = db::open(&cfg.db_path()).unwrap();
    db::migrate(&mut conn).unwrap();
    let state = app::Shared::new(conn, cfg).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = listener.local_addr().unwrap().to_string();
    let router = app::router(state.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let s = Server { base, state };
    let http = reqwest::Client::new();
    let admin = enrol(&s, 95, "writelane").await;
    let token = admin["session"].as_str().unwrap().to_string();

    let (ready_tx, ready) = std::sync::mpsc::channel();
    let (release_tx, release) = std::sync::mpsc::channel::<()>();
    let holder = {
        let state = s.state.clone();
        std::thread::spawn(move || {
            let _writer = state.db.write(metrics::Class::Catchup);
            ready_tx.send(()).unwrap();
            let _ = release.recv();
        })
    };
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    // A write request (a token is created on the writer) blocks.
    let write = {
        let http = http.clone();
        let url = format!("http://{}/api/v1/tokens", s.base);
        let token = token.clone();
        tokio::spawn(async move {
            http.post(url).bearer_auth(token).json(&json!({"name": "w", "scopes": ["read:members"]})).send().await
        })
    };
    // The timer fires, and a read is answered, while it waits.
    let timer = tokio::time::timeout(Duration::from_secs(2), tokio::time::sleep(Duration::from_millis(250))).await;
    assert!(timer.is_ok(), "a blocked write must not stop the worker's timers");
    let read = tokio::time::timeout(
        Duration::from_secs(2),
        http.get(format!("http://{}/api/v1/members", s.base)).bearer_auth(&token).send(),
    )
    .await
    .expect("a read must be answered while a write waits for the writer")
    .unwrap();
    assert_eq!(read.status(), 200);
    let _ = read.bytes().await.unwrap();
    assert!(!write.is_finished(), "the write is still waiting for the writer");
    release_tx.send(()).unwrap();
    let written = write.await.unwrap().unwrap();
    assert_eq!(written.status(), 201, "the write completes once the writer is free");
    holder.join().unwrap();
    s.state.shutdown();
}
