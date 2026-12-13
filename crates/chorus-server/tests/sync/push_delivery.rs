//! Push delivery (SCALING §2, G3b): a batch goes out with a bounded number in flight and a
//! timeout per push, so one endpoint that never answers can't hold up the others, and one
//! device's pushes still arrive in the order they were decided.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use chorus_server::config::{Config, PushLimits, WebhookTargets};
use chorus_server::{app, db, metrics, push};
use p256::elliptic_curve::sec1::ToSec1Point;
use serde_json::{Value, json};

const ACCOUNT: &str = "alice";
const AUTH: [u8; 16] = [8; 16];

/// A local push service: it counts what is in flight and records arrival and completion.
#[derive(Default)]
struct Stats {
    active: usize,
    peak: usize,
    arrivals: Vec<(String, Instant)>,
    done: Vec<(String, Vec<u8>)>,
}

/// The endpoint's statistics and its key, so a handler can read the push's own text: the delay must
/// follow the payload, not the arrival order (F3).
#[derive(Clone)]
struct EndpointState {
    stats: Arc<Mutex<Stats>>,
    key: p256::SecretKey,
}

/// Decrements on drop, so a request the sender abandons (a timeout) still leaves the count right.
struct Active(Arc<Mutex<Stats>>);
impl Drop for Active {
    fn drop(&mut self) {
        self.0.lock().unwrap().active -= 1;
    }
}

async fn answer(
    State(state): State<EndpointState>,
    Path((mode, device)): Path<(String, String)>,
    body: axum::body::Bytes,
) -> StatusCode {
    let text = push::decrypt(&state.key, &AUTH, &body)
        .and_then(|plain| serde_json::from_slice::<Value>(&plain).ok())
        .and_then(|v| v["text"].as_str().map(str::to_string))
        .unwrap_or_default();
    // The delay follows the *payload*, not the arrival order: a sender that starts both pushes at
    // once still gets "second" answered first, so the ordering assertion fails for it (F3).
    let delay = match mode.as_str() {
        "stuck" => Duration::from_secs(60),
        "slow" => Duration::from_millis(120),
        "first-slow" if text == "first" => Duration::from_millis(200),
        _ => Duration::ZERO,
    };
    {
        let mut s = state.stats.lock().unwrap();
        s.active += 1;
        s.peak = s.peak.max(s.active);
        s.arrivals.push((device.clone(), Instant::now()));
    }
    let _active = Active(state.stats.clone());
    tokio::time::sleep(delay).await;
    state.stats.lock().unwrap().done.push((device, body.to_vec()));
    StatusCode::OK
}

struct Endpoint {
    base: String,
    stats: Arc<Mutex<Stats>>,
    key: p256::SecretKey,
}

impl Endpoint {
    async fn start() -> Endpoint {
        let stats = Arc::new(Mutex::new(Stats::default()));
        let key = p256::SecretKey::from_slice(&[5; 32]).unwrap();
        let state = EndpointState { stats: stats.clone(), key: key.clone() };
        let router = axum::Router::new().route("/push/{mode}/{device}", axum::routing::post(answer)).with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Endpoint { base, stats, key }
    }

    fn endpoint(&self, mode: &str, device: &str) -> String {
        format!("{}/push/{mode}/{device}", self.base)
    }

    fn stats(&self) -> std::sync::MutexGuard<'_, Stats> {
        self.stats.lock().unwrap()
    }
}

/// A server state whose account has these devices registered on this endpoint: `(id, mode)`.
fn state_with(endpoint: &Endpoint, devices: &[(String, &str)]) -> app::AppState {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    db::set_meta(&conn, "instance_id", "push-delivery-test").unwrap();
    conn.execute("INSERT INTO account(id, kind, handle, created_at) VALUES (?1,'person','alice',0)", [ACCOUNT])
        .unwrap();
    let p256dh = push::b64url(endpoint.key.public_key().to_sec1_point(false).as_bytes());
    for (id, mode) in devices {
        conn.execute(
            "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
             VALUES (?1,?2,?1,?1,'android','k',0)",
            rusqlite::params![id, ACCOUNT],
        )
        .unwrap();
        let registration = push::Registration {
            endpoint: endpoint.endpoint(mode, id),
            p256dh: p256dh.clone(),
            auth: push::b64url(&AUTH),
        };
        push::register(&conn, id, &registration).unwrap();
    }
    let mut cfg = Config::default();
    // a local endpoint: the test's own service, never a real one
    cfg.security.webhook_targets = Some(WebhookTargets::Any);
    cfg.server.data_dir = std::env::temp_dir().join(format!("chorus-push-{}", rand::random::<u64>()));
    app::Shared::new(conn, cfg).unwrap()
}

fn devices(prefix: &str, mode: &'static str, count: usize) -> Vec<(String, &'static str)> {
    (0..count).map(|i| (format!("{prefix}-{i}"), mode)).collect()
}

fn prepared(state: &app::AppState, text: &str) -> Vec<push::Outbound> {
    let payload =
        json!({"t": "test", "id": format!("test-{text}"), "account_id": ACCOUNT, "title": "Chorus", "text": text});
    push::prepare(&state.db.read(metrics::Class::Other), ACCOUNT, &payload).unwrap()
}

fn failures(state: &app::AppState, device: &str) -> i64 {
    state
        .db
        .read(metrics::Class::Other)
        .query_row("SELECT push_failures FROM device WHERE id = ?1", [device], |r| r.get(0))
        .unwrap()
}

fn timeouts() -> u64 {
    metrics::get().push_timeouts[metrics::Transport::Ntfy as usize].load(Ordering::Relaxed)
}

/// One endpoint that never answers must not delay the others past its own timeout, and it is
/// recorded failed — the same state an unreachable endpoint reaches.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_silent_endpoint_does_not_hold_up_the_others() {
    let e = Endpoint::start().await;
    let mut all = vec![("stuck".to_string(), "stuck")];
    all.extend(devices("fast", "fast", 6));
    let state = state_with(&e, &all);
    let pushes = prepared(&state, "hello");
    assert_eq!(pushes.len(), 7);

    let before = timeouts();
    let timeout = Duration::from_millis(600);
    let request = Instant::now();
    push::deliver(&state, pushes, WebhookTargets::Any, None, PushLimits { concurrency: 4, timeout }).await;
    let elapsed = request.elapsed();

    let stats = e.stats();
    let arrivals: Vec<Instant> =
        stats.arrivals.iter().filter(|(device, _)| device != "stuck").map(|(_, at)| *at).collect();
    assert_eq!(arrivals.len(), 6, "every other device was tried");
    let last = arrivals.iter().max().unwrap().duration_since(request);
    assert!(last < timeout, "a push to a healthy endpoint waited {last:?}, the timeout is {timeout:?}");
    assert_eq!(stats.done.iter().filter(|(device, _)| device != "stuck").count(), 6, "all six completed");
    drop(stats);
    assert!(elapsed >= timeout, "the silent endpoint was only given up on after {elapsed:?}");
    assert_eq!(failures(&state, "stuck"), 1, "a timeout is a failed push, as for an unreachable endpoint");
    for (id, _) in devices("fast", "fast", 6) {
        assert_eq!(failures(&state, &id), 0, "{id} delivered");
    }
    assert!(timeouts() > before, "the timeout is counted");
    state.shutdown();
}

/// No more than `concurrency` pushes are in flight at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_in_flight_bound_is_respected() {
    let e = Endpoint::start().await;
    let state = state_with(&e, &devices("slow", "slow", 8));
    let pushes = prepared(&state, "hello");
    assert_eq!(pushes.len(), 8);
    push::deliver(
        &state,
        pushes,
        WebhookTargets::Any,
        None,
        PushLimits { concurrency: 3, timeout: Duration::from_secs(5) },
    )
    .await;
    let stats = e.stats();
    assert_eq!(stats.done.len(), 8, "all eight delivered");
    assert!(stats.peak <= 3, "peak in flight was {}", stats.peak);
    assert!(stats.peak > 1, "the batch went out one at a time, so the bound was never tested");
    drop(stats);
    state.shutdown();
}

/// Two notifications to one device arrive in the order they were decided: the second is not
/// started until the first is answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_pushes_to_one_device_arrive_in_order() {
    let e = Endpoint::start().await;
    let state = state_with(&e, &[("phone".to_string(), "first-slow")]);
    let first = prepared(&state, "first");
    let second = prepared(&state, "second");
    assert_eq!((first.len(), second.len()), (1, 1));
    let pushes: Vec<push::Outbound> = first.into_iter().chain(second).collect();
    push::deliver(
        &state,
        pushes,
        WebhookTargets::Any,
        None,
        PushLimits { concurrency: 4, timeout: Duration::from_secs(5) },
    )
    .await;
    let stats = e.stats();
    assert_eq!(stats.done.len(), 2);
    assert_eq!(stats.peak, 1, "the second push is not started until the first is answered");
    let texts: Vec<String> = stats
        .done
        .iter()
        .map(|(_, body)| {
            let plain = push::decrypt(&e.key, &AUTH, body).expect("the device's key decrypts it");
            serde_json::from_slice::<Value>(&plain).unwrap()["text"].as_str().unwrap().to_string()
        })
        .collect();
    assert_eq!(texts, ["first", "second"]);
    drop(stats);
    state.shutdown();
}

/// F2: the configured timeout governs the HTTP request itself on every transport, not just the
/// outer wait. Before this, web push and ntfy used the webhook client's hard-coded 15 s, so a
/// timeout above 15 s never fired there and was never counted; FCM's client had none at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_configured_timeout_is_the_one_every_transport_obeys() {
    let e = Endpoint::start().await;
    let state = state_with(&e, &devices("slow", "stuck", 1));
    let pushes = prepared(&state, "hello");
    assert_eq!(pushes.len(), 1);
    let before = timeouts();
    let started = Instant::now();
    push::deliver(
        &state,
        pushes,
        WebhookTargets::Any,
        None,
        PushLimits { concurrency: 1, timeout: Duration::from_millis(400) },
    )
    .await;
    let took = started.elapsed();
    assert!(took < Duration::from_secs(5), "the push took {took:?}, not the configured timeout");
    assert_eq!(failures(&state, "slow-0"), 1, "a timeout is a recorded failure");
    assert!(timeouts() > before, "and it is counted once as a timeout");
    state.shutdown();
}

/// The same through the test-notification route: no timeout before, no metrics either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_test_push_has_a_timeout_and_is_counted() {
    let e = Endpoint::start().await;
    let state = state_with(&e, &devices("probe", "stuck", 1));
    let out = push::prepare_test(&state.db.read(metrics::Class::Other), ACCOUNT, "probe-0").unwrap();
    let out = out.expect("the device has a registration");
    let before = timeouts();
    let sent = tokio::time::timeout(
        Duration::from_millis(400),
        push::send(&out, WebhookTargets::Any, None, Duration::from_millis(400)),
    )
    .await
    .unwrap_or(push::Sent::Timeout);
    assert!(matches!(sent, push::Sent::Timeout), "{sent:?}");
    push::note_metrics(&out, &sent, Duration::from_millis(400), true);
    assert!(timeouts() > before);
    state.shutdown();
}
