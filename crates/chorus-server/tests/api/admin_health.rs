use crate::common;
use chorus_server::{app, auth, config::Config, db};
use rusqlite::params;
use serde_json::Value;

#[tokio::test]
async fn health_requires_admin_session_and_reports_live_counts() {
    let mut cfg = Config::default();
    cfg.server.data_dir = common::http_test_dir("health-http-test");
    let test_dir = cfg.server.data_dir.clone();
    let lock = chorus_server::server_lock::ServerLock::hold(&cfg).unwrap();
    let conn = chorus_server::open_for_server(&cfg, &lock).unwrap();
    drop(lock);
    let now = chorus_server::now_ms();
    for (id, admin) in [("owner", true), ("friend", false)] {
        conn.execute("INSERT INTO account(id,kind,is_admin,created_at) VALUES (?1,'person',?2,0)", params![id, admin])
            .unwrap();
        conn.execute(
            "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
             VALUES (?1,?1,?1,?1,'cli','test',0)",
            [id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,?2,?3,?4)",
            params![auth::hash(&format!("{id}-session")), id, now, now + 86_400_000],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO op(id,scope,kind,payload,hlc,account_id,device_id,occurred_at,device_at,tz_offset_min,received_at)
         VALUES ('op','account:owner','noop','{}','0:0:0','owner','owner',0,0,0,0)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO notification(id,recipient_account_id,kind,payload,created_at,due_at)
         VALUES ('pending','owner','switch','{}',0,0)",
        [],
    )
    .unwrap();
    db::set_meta(&conn, "last_error", r#"{"source":"backup","at":12,"message":"test failure"}"#).unwrap();
    // A real snapshot, published by the writer: health names only one a restore accepted (round 4),
    // so a hand-written manifest with no verification marker is not a backup.
    let snapshot = chorus_server::backup::create(&cfg, None).unwrap();
    // a directory whose name Chorus never gives a snapshot is not one (Astra R6-4)
    let look_alike = cfg.backup_dir().join("chorus-test");
    std::fs::create_dir_all(&look_alike).unwrap();
    std::fs::write(look_alike.join("chorus.db"), b"db!").unwrap();
    std::fs::write(
        look_alike.join("manifest.json"),
        serde_json::json!({"format": 1, "created_at_ms": 9999, "database_sha256": "0".repeat(64), "blobs": []})
            .to_string(),
    )
    .unwrap();
    let at = std::fs::read_to_string(snapshot.join("manifest.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|manifest| manifest["created_at_ms"].as_i64())
        .unwrap();
    let size_bytes = std::fs::metadata(snapshot.join("chorus.db")).unwrap().len();

    let ntfy_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    cfg.push.ntfy_url = Some(format!("http://{}", ntfy_listener.local_addr().unwrap()));
    tokio::spawn(async move {
        axum::serve(ntfy_listener, axum::Router::new().route("/", axum::routing::get(|| async { "ok" }))).await.unwrap()
    });

    let state = app::Shared::new(conn, cfg).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api/v1/admin/health", listener.local_addr().unwrap());
    let running = state.clone();
    let server = tokio::spawn(async move { axum::serve(listener, app::router(running)).await.unwrap() });
    let client = reqwest::Client::new();
    assert_eq!(client.get(&url).send().await.unwrap().status(), 401);
    assert_eq!(client.get(&url).bearer_auth("friend-session").send().await.unwrap().status(), 403);
    let response = client.get(&url).bearer_auth("owner-session").send().await.unwrap();
    assert_eq!(response.status(), 200);
    let health: Value = response.json().await.unwrap();
    assert_eq!(health["op_count"], 1);
    assert_eq!(health["pending_notifications"], 1);
    assert_eq!(health["connected_devices"], 0);
    assert!(health["db_bytes"].as_u64().unwrap() > 0);
    assert_eq!(health["last_backup"]["at"], at);
    assert_eq!(health["last_backup"]["size_bytes"], size_bytes);
    assert_eq!(health["last_error"]["source"], "backup");
    assert_eq!(health["ntfy_reachable"], true);
    // D-167: free space and the alarm for the data and backups volumes. On Windows the server has
    // no safe way to ask, so the numbers are null rather than wrong.
    assert_eq!(health["disk"]["threshold_bytes"], 5u64 << 30);
    for volume in ["data", "backups"] {
        let entry = &health["disk"]["volumes"][volume];
        assert!(entry.get("free_bytes").is_some(), "{volume} free_bytes is reported");
        assert!(entry.get("alarm").is_some(), "{volume} alarm is reported");
        if cfg!(unix) {
            assert!(entry["free_bytes"].as_u64().is_some_and(|b| b > 0), "{volume}: {entry}");
            assert_eq!(entry["alarm"], false, "a fresh test volume is not near its floor");
        } else {
            assert!(entry["free_bytes"].is_null(), "{volume}: {entry}");
            assert!(entry["alarm"].is_null(), "unknown is never an alarm");
        }
    }
    assert_eq!(health["restore_window"], serde_json::json!({"open": false, "closes_at": null, "devices": []}));
    server.abort();
    let _ = server.await;
    drop(client);
    common::release(state, &test_dir).await;
}

#[tokio::test]
async fn restore_window_shows_in_health_and_closes_for_admins_only() {
    let mut cfg = Config::default();
    cfg.server.data_dir = common::http_test_dir("health-restore-test");
    let test_dir = cfg.server.data_dir.clone();
    let lock = chorus_server::server_lock::ServerLock::hold(&cfg).unwrap();
    let conn = chorus_server::open_for_server(&cfg, &lock).unwrap();
    drop(lock);
    let now = chorus_server::now_ms();
    for (id, admin) in [("owner", true), ("friend", false)] {
        conn.execute(
            "INSERT INTO account(id,kind,handle,is_admin,created_at) VALUES (?1,'person',?1,?2,0)",
            params![id, admin],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at,last_seen_at)
             VALUES (?1,?1,?1,?1 || '-phone','android','test',0,?2)",
            params![id, now - 1000],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,?2,?3,?4)",
            params![auth::hash(&format!("{id}-session")), id, now, now + 86_400_000],
        )
        .unwrap();
    }
    chorus_server::reconcile::start(&conn, now).unwrap();
    chorus_server::reconcile::hello(&conn, "friend", 0, now).unwrap();

    let state = app::Shared::new(conn, cfg).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1/admin", listener.local_addr().unwrap());
    let running = state.clone();
    let server = tokio::spawn(async move { axum::serve(listener, app::router(running)).await.unwrap() });
    let client = reqwest::Client::new();

    let health: Value =
        client.get(format!("{base}/health")).bearer_auth("owner-session").send().await.unwrap().json().await.unwrap();
    let window = &health["restore_window"];
    assert_eq!(window["open"], true);
    assert_eq!(window["closes_at"], now + chorus_server::reconcile::WINDOW_MS);
    let devices = window["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[0]["account"], "friend");
    assert_eq!(devices[0]["name"], "friend-phone");
    assert_eq!(devices[0]["platform"], "android");
    assert_eq!(devices[0]["last_seen_at"], now - 1000);
    assert_eq!(devices[0]["back_at"], now);
    assert_eq!(devices[1]["account"], "owner");
    assert_eq!(devices[1]["back_at"], Value::Null);

    let close = format!("{base}/reconcile/close");
    assert_eq!(client.post(&close).send().await.unwrap().status(), 401);
    assert_eq!(client.post(&close).bearer_auth("friend-session").send().await.unwrap().status(), 403);
    assert!(chorus_server::reconcile::open(&state.db.lock().unwrap(), now).unwrap(), "a 403 changes nothing");
    assert_eq!(client.post(&close).bearer_auth("owner-session").send().await.unwrap().status(), 204);
    assert!(!chorus_server::reconcile::open(&state.db.lock().unwrap(), now).unwrap());
    let health: Value =
        client.get(format!("{base}/health")).bearer_auth("owner-session").send().await.unwrap().json().await.unwrap();
    assert_eq!(health["restore_window"]["open"], false);
    assert_eq!(health["restore_window"]["devices"], serde_json::json!([]));
    server.abort();
    let _ = server.await;
    drop(client);
    common::release(state, &test_dir).await;
}

/// D-515: local errors and logs show the plain reason and configured path, while HTTP
/// `/admin/health` stays short, fixed-category, and path-free.
#[tokio::test]
async fn failed_local_backup_logs_plain_reason_while_health_stays_short_and_path_free() {
    use std::sync::{Arc, Mutex};
    use tracing::Instrument;
    use tracing::instrument::WithSubscriber;

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Capture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
        type Writer = Capture;
        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    let marker = "synthetic-local-backup-marker";
    let mut cfg = Config::default();
    cfg.server.data_dir = common::http_test_dir(&format!("health-{marker}"));
    cfg.backup.time = "00:00".into();
    let test_dir = cfg.server.data_dir.clone();

    // Local errors name the plain reason and configured path (D-515).
    let missing_err = format!("{:#}", chorus_server::backup::create(&cfg, None).unwrap_err());
    assert!(missing_err.contains("does not exist") && missing_err.contains(marker), "{missing_err}");

    let lock = chorus_server::server_lock::ServerLock::hold(&cfg).unwrap();
    let conn = chorus_server::open_for_server(&cfg, &lock).unwrap();
    drop(lock);
    let hash = "ab".repeat(32);
    conn.execute(
        "INSERT INTO blob(hash, size, mime, stored_at, uploaded_by, is_complete) VALUES (?1, 4, 'text/plain', 0, 'u', 1)",
        [&hash],
    )
    .unwrap();
    let missing_blob_err = format!("{:#}", chorus_server::backup::create(&cfg, None).unwrap_err());
    assert!(missing_blob_err.contains(&hash) && missing_blob_err.contains(marker), "{missing_blob_err}");

    // Nightly failure logs show the plain reason and path, while `/admin/health` stays short and path-free.
    let fail_logs = Capture::default();
    let fail_subscriber = tracing_subscriber::fmt().with_writer(fail_logs.clone()).with_ansi(false).finish();
    let outcome = chorus_server::backup::run_local_nightly_step(&cfg)
        .instrument(tracing::info_span!("test"))
        .with_subscriber(fail_subscriber)
        .await;
    assert!(outcome.is_none());
    let fail_log_text = String::from_utf8_lossy(&fail_logs.0.lock().unwrap()).into_owned();
    assert!(fail_log_text.contains("nightly backup failed") && fail_log_text.contains(marker), "{fail_log_text}");

    let health = chorus_server::health::snapshot(&conn, &cfg, 0).await.unwrap();
    let health_text = health.to_string();
    assert!(!health_text.contains(marker), "health response leaked path: {health_text}");
    assert!(!health_text.contains(&hash), "health response leaked blob hash: {health_text}");
    assert_eq!(health["last_error"]["source"], "backup");
    assert_eq!(health["last_error"]["message"], "local nightly backup failed");

    // Legacy raw server_meta.last_error with a path marker must also be sanitized by health.
    db::set_meta(
        &conn,
        "last_error",
        &serde_json::json!({"source":"backup","at":99,"message":format!("opening /{marker}/chorus.db")}).to_string(),
    )
    .unwrap();
    let legacy_health = chorus_server::health::snapshot(&conn, &cfg, 0).await.unwrap();
    let legacy_text = legacy_health.to_string();
    assert!(!legacy_text.contains(marker), "health response leaked legacy last_error: {legacy_text}");
    assert_eq!(legacy_health["last_error"]["source"], "backup");
    assert_eq!(legacy_health["last_error"]["at"], 99);
    assert_eq!(legacy_health["last_error"]["message"], "local nightly backup failed");

    // Nightly success logs the snapshot path (D-515).
    conn.execute("DELETE FROM blob", []).unwrap();
    drop(conn);
    let ok_logs = Capture::default();
    let ok_subscriber = tracing_subscriber::fmt().with_writer(ok_logs.clone()).with_ansi(false).finish();
    let snapshot = chorus_server::backup::run_local_nightly_step(&cfg)
        .instrument(tracing::info_span!("test"))
        .with_subscriber(ok_subscriber)
        .await;
    assert!(snapshot.is_some());
    let ok_log_text = String::from_utf8_lossy(&ok_logs.0.lock().unwrap()).into_owned();
    assert!(ok_log_text.contains("nightly backup complete") && ok_log_text.contains(marker), "{ok_log_text}");

    let _ = std::fs::remove_dir_all(&test_dir);
}
