//! Shared harness helpers for `access_differential` and `access_damaged` (`docs/ACCESS.md` §6).

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use chorus_core::access::reference::{AccountRecord, BlobFact, FollowerFrontViewFact, OpMeta, PurgeFact};
use chorus_core::hlc::Hlc;
use chorus_core::id::new_id;
use chorus_core::op::Op;
use chorus_core::time::{ClockSample, TimeSource};
use chorus_server::{app, auth, config::Config, db, ingest};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Synthetic clock base (Nov 2023), strictly below real wall-clock `now_ms()` (~2026+) so
/// Slice 1a `identity_load::FRONT_LATER` checks in `perms.rs` / `activity.rs` stay aligned
/// with the reference (`docs/ACCESS.md` §6.1).
pub const BASE_TIME_MS: i64 = 1_700_000_000_000;

/// Load `fixtures/access/known_drift.json` from repo root.
pub fn drift_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").join("fixtures/access/known_drift.json")
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DriftEntry {
    pub id: String,
    pub suite: String,
    pub area: String,
    pub tracking: String,
    /// The entry's `ACCESS.md` §6.3 class: `product_change`, `over_denial` or `changed_answer`
    /// (a leak is never listed).
    pub kind: String,
    pub rule: String,
    pub summary: String,
}

/// What each decision a drift entry may cite permits (1a review r3 medium 1): the §6.3 class, and
/// a phrase its `docs/DECISIONS.md` row must say, so an entry cannot borrow a real decision number
/// for a difference that decision does not accept. Add a row here only with the decision's text.
const PERMITTED: &[(&str, &str, &str)] = &[
    // Q48: own messages stop reaching an account that lost `view` only in slice 1c (§6.3 product change)
    ("D-453", "product_change", "Losing view hides everything, your own messages included"),
    // Q49/Q54: guest let-in and member join floors arrive in slice 1c (§6.3 product change)
    ("D-454", "product_change", "A guest sees a channel from when they were let in"),
    // §6.3 "Intended answer changes": reply/forward on an unarrived or hidden message, slice 1b
    ("D-446", "changed_answer", "naming an unarrived or hidden message takes §2.3"),
    // §6.3 over-denial: the gate order G0 before G1 arrives with slice 1b's `write::judge`
    (
        "D-446",
        "over_denial",
        "G0 Shape (validation, the op's subject, D-119 ownership of account entities, `blob_pending`",
    ),
];

/// Check one entry against [`PERMITTED`] and the decision's row in `decisions` (the text of
/// `docs/DECISIONS.md`): the id names a decision row that exists, and that decision permits the
/// entry's class, in words its row says.
pub fn check_drift_entry(e: &DriftEntry, decisions: &str) -> anyhow::Result<()> {
    let t = e.tracking.as_bytes();
    anyhow::ensure!(
        t.len() == 5 && t.starts_with(b"D-") && t[2..].iter().all(u8::is_ascii_digit),
        "drift `{}` must name its decision id (D-xxx) in `tracking`, not `{}`",
        e.id,
        e.tracking
    );
    let row = decisions.lines().find(|l| l.starts_with(&format!("| {} |", e.tracking))).ok_or_else(|| {
        anyhow::anyhow!("drift `{}` cites {}, which has no row in docs/DECISIONS.md", e.id, e.tracking)
    })?;
    let permitted: Vec<&(&str, &str, &str)> =
        PERMITTED.iter().filter(|(d, k, _)| *d == e.tracking && *k == e.kind).collect();
    anyhow::ensure!(
        !permitted.is_empty(),
        "drift `{}`: {} does not permit a `{}` difference (allowed: {:?})",
        e.id,
        e.tracking,
        e.kind,
        PERMITTED.iter().filter(|(d, _, _)| *d == e.tracking).map(|(_, k, _)| *k).collect::<Vec<_>>()
    );
    for (_, _, phrase) in permitted {
        anyhow::ensure!(
            row.contains(phrase),
            "drift `{}`: {}'s row no longer says \"{phrase}\"; recheck that it still permits a `{}` difference",
            e.id,
            e.tracking,
            e.kind
        );
    }
    Ok(())
}

pub fn decisions_text() -> anyhow::Result<String> {
    Ok(std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/DECISIONS.md"))?)
}

#[derive(Debug)]
pub struct DriftTracker {
    entries: Vec<DriftEntry>,
    by_id: BTreeMap<String, DriftEntry>,
    hits: Mutex<BTreeMap<String, usize>>,
}

impl DriftTracker {
    pub fn load() -> anyhow::Result<Self> {
        let path = drift_path();
        let text = std::fs::read_to_string(&path)?;
        let entries: Vec<DriftEntry> = serde_json::from_str(&text)?;
        let mut by_id = BTreeMap::new();
        let decisions = decisions_text()?;
        for e in &entries {
            // every listed difference names the decision that accepts it (`ACCESS.md` §6.3; review
            // r2 finding 9), and that decision permits its class (review r3 medium 1)
            check_drift_entry(e, &decisions)?;
            anyhow::ensure!(
                by_id.insert(e.id.clone(), e.clone()).is_none(),
                "duplicate drift id `{}` in {}",
                e.id,
                path.display()
            );
        }
        Ok(Self { entries, by_id, hits: Mutex::new(BTreeMap::new()) })
    }

    pub fn has(&self, id: &str) -> bool {
        self.by_id.contains_key(id)
    }

    pub fn record(&self, id: &str) -> bool {
        if !self.by_id.contains_key(id) {
            return false;
        }
        let mut hits = self.hits.lock().unwrap_or_else(|e| e.into_inner());
        *hits.entry(id.to_string()).or_insert(0) += 1;
        true
    }

    pub fn snapshot_hits(&self) -> BTreeMap<String, usize> {
        self.hits.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Fail if any entry registered for `suite` (`"differential"` or `"damaged"`) stopped firing.
    pub fn assert_no_stale(&self, suite: &str) -> Result<(), String> {
        let hits = self.hits.lock().unwrap_or_else(|e| e.into_inner());
        let stale: Vec<&str> = self
            .entries
            .iter()
            .filter(|e| e.suite == suite || e.suite == "both")
            .filter(|e| hits.get(&e.id).copied().unwrap_or(0) == 0)
            .map(|e| e.id.as_str())
            .collect();
        if stale.is_empty() {
            Ok(())
        } else {
            Err(format!("stale known_drift.json entries for `{suite}` (never occurred; remove once fixed): {stale:?}"))
        }
    }
}

/// Deterministic ID helper for tests.
pub fn det_id(tag: u16, seq: u64) -> String {
    let mut rnd = [0u8; 10];
    rnd[0..2].copy_from_slice(&tag.to_be_bytes());
    rnd[2..10].copy_from_slice(&seq.to_be_bytes());
    new_id(BASE_TIME_MS as u64 + seq, rnd)
}

/// Deterministic SHA-256 hex digest helper.
pub fn blob_hash_for(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

/// Construct an unsigned client `Op` (live candidate).
#[allow(clippy::too_many_arguments)]
pub fn make_op(
    id: String,
    kind: &str,
    scope: &str,
    entity_id: Option<&str>,
    at: i64,
    counter: u16,
    node: u32,
    payload: Value,
) -> Op {
    Op {
        id,
        kind: kind.into(),
        v: 1,
        scope: scope.into(),
        entity_id: entity_id.map(str::to_string),
        hlc: Hlc::new(at.max(0) as u64, counter, node),
        device_at: at,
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

pub fn make_session(account_id: &str, device_id: &str, server_time: i64, offset_ms: i64) -> ingest::Session {
    ingest::Session {
        caps: Vec::new(),
        account_id: account_id.into(),
        device_id: device_id.into(),
        sample: ClockSample { server_time, mono: None, boot_id: None, offset_ms },
    }
}

/// Temp-dir backed `app::AppState` + live HTTP loopback base URL for testing HTTP handlers (`/blobs/{hash}`).
pub struct ServerEnv {
    pub state: app::AppState,
    pub base_url: String,
    pub data_dir: PathBuf,
    stop: Option<tokio::sync::watch::Sender<bool>>,
    rt: &'static tokio::runtime::Runtime,
}

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
static NEXT_ENV: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn open_migrated_memory() -> Connection {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    conn
}

pub fn shared_rt() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio runtime")
    })
}

pub fn shared_http() -> &'static reqwest::Client {
    HTTP_CLIENT.get_or_init(|| reqwest::Client::builder().pool_max_idle_per_host(0).build().expect("reqwest client"))
}

impl ServerEnv {
    pub fn new(label: &str) -> Self {
        let rt = shared_rt();
        let seq = NEXT_ENV.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let data_dir = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(format!("chorus-{label}-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(&data_dir).unwrap();
        let conn = open_migrated_memory();
        db::set_meta(&conn, "instance_id", "access-test").unwrap();

        let mut cfg = Config::default();
        cfg.server.data_dir = data_dir.clone();
        let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);

        let (state, base_url) = rt.block_on(async move {
            let state = app::Shared::new(conn, cfg).unwrap();
            let router = app::router(state.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                axum::serve(listener, router)
                    .with_graceful_shutdown(async move {
                        let _ = stop_rx.wait_for(|v| *v).await;
                    })
                    .await
                    .ok();
            });
            (state, format!("http://{addr}"))
        });

        Self { state, base_url, data_dir, stop: Some(stop_tx), rt }
    }

    pub fn block_on<F: std::future::Future>(&self, f: F) -> F::Output {
        self.rt.block_on(f)
    }

    pub fn write_blob_bytes(&self, uploader_token: &str, bytes: &[u8], holder_token: Option<&str>) -> String {
        let hash = blob_hash_for(bytes);
        let url = format!("{}/api/v1/blobs/{hash}", self.base_url);
        let len = bytes.len();
        let range = format!("bytes 0-{}/{len}", len.saturating_sub(1));
        let client = shared_http();
        self.rt.block_on(async {
            let r = client
                .put(&url)
                .bearer_auth(uploader_token)
                .header("content-range", &range)
                .body(bytes.to_vec())
                .send()
                .await
                .unwrap();
            assert!(r.status().as_u16() == 201 || r.status().as_u16() == 200, "seed upload failed: {}", r.status());
            if let Some(htok) = holder_token {
                let r2 = client
                    .put(&url)
                    .bearer_auth(htok)
                    .header("content-range", &range)
                    .body(bytes.to_vec())
                    .send()
                    .await
                    .unwrap();
                assert!(
                    r2.status().as_u16() == 201 || r2.status().as_u16() == 200,
                    "seed holder upload failed: {}",
                    r2.status()
                );
            }
        });
        hash
    }
}

impl Drop for ServerEnv {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(true);
        }
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

/// Seed an account + two devices + sessions + optional self-member into DB and return bearer tokens.
pub fn seed_account(
    conn: &Connection,
    account_id: &str,
    kind: &str,
    handle: &str,
    is_admin: bool,
    created_at: i64,
) -> (Vec<(String, String)>, String) {
    let real_exp = chorus_server::now_ms() + 86_400_000;
    conn.execute(
        "INSERT INTO account(id, kind, handle, is_admin, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![account_id, kind, handle, i64::from(is_admin), created_at],
    )
    .unwrap();
    let mut devices = Vec::new();
    for idx in 0..2 {
        let dev_id = format!("{account_id}-d{idx}");
        let tok = format!("tok-{account_id}-d{idx}");
        conn.execute(
            "INSERT INTO device(id, account_id, short_id, name, platform, public_key, created_at)
             VALUES (?1, ?2, ?1, ?3, 'cli', 'test', ?4)",
            params![dev_id, account_id, format!("dev{idx}"), created_at],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session(token_hash, device_id, created_at, expires_at) VALUES (?1, ?2, ?3, ?4)",
            params![auth::hash(&tok), dev_id, created_at, real_exp],
        )
        .unwrap();
        devices.push((dev_id, tok));
    }
    let read_token = chorus_server::api_data::create_token(
        conn,
        &chorus_server::api_data::Principal::owner(account_id),
        "ro",
        &["read:messages".to_string()],
        created_at,
    )
    .unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    (devices, read_token)
}

/// Seed an initial `Facts` snapshot matching pre-seeded accounts/blobs/purges/restores.
#[derive(Default, Clone)]
pub struct RefLog {
    pub ops: Vec<Op>,
    pub accounts: BTreeMap<String, AccountRecord>,
    pub blobs: BTreeMap<String, BlobFact>,
    pub op_meta: BTreeMap<String, OpMeta>,
    pub purged: BTreeMap<String, PurgeFact>,
    pub follower_front_views: Vec<FollowerFrontViewFact>,
    pub restore_windows: Vec<(i64, i64)>,
    /// E2a: devices and their seal registrations, as the server's `device` table has them.
    pub devices: BTreeMap<String, chorus_core::access::reference::DeviceFact>,
    /// E2a r3: the server's key-record admission line ([`key_admission_line`]).
    pub key_records_after_seq: Option<i64>,
}

/// The server's key-record admission line as the reference's `Facts` states it: what migration 0040
/// wrote to `server_meta`, and `i64::MAX` (admits nothing) where it wrote nothing, as `keys::admitted`.
pub fn key_admission_line(conn: &Connection) -> Option<i64> {
    let line = db::meta(conn, chorus_server::keys::ADMITTED_AFTER).unwrap();
    Some(line.map_or(i64::MAX, |l| l.parse().unwrap()))
}

impl RefLog {
    pub fn facts(&self) -> chorus_core::access::reference::Facts {
        chorus_core::access::reference::Facts {
            accounts: self.accounts.clone(),
            blobs: self.blobs.clone(),
            op_meta: self.op_meta.clone(),
            purged: self.purged.clone(),
            follower_front_views: self.follower_front_views.clone(),
            restore_windows: self.restore_windows.clone(),
            devices: self.devices.clone(),
            key_records_after_seq: self.key_records_after_seq,
        }
    }

    pub fn push_accepted(&mut self, op: &Op) {
        self.ops.push(op.clone());
        if let (Some(seq), Some(received_at)) = (op.seq, op.received_at) {
            self.op_meta.insert(op.id.clone(), OpMeta { seq, received_at });
        }
    }
}

/// Execute `f` inside a named SQLite `SAVEPOINT` and always roll back to preserve clean state.
pub fn with_savepoint<T>(conn: &Connection, name: &str, f: impl FnOnce() -> T) -> T {
    conn.execute_batch(&format!("SAVEPOINT {name};")).unwrap();
    let out = f();
    conn.execute_batch(&format!("ROLLBACK TO SAVEPOINT {name}; RELEASE SAVEPOINT {name};")).unwrap();
    out
}

/// `ingest::accept`, after asking `access::write::judge` for the same op in the same state: ingest's answer must be the
/// judge's, whole (code, text, wait), so what a test finds of the ack it finds of the one judge (ACCESS.md §4.1). What
/// the judge lets in may only fail to be stored (`unprocessable`), or be a "Delete forever" that `ingest` decides by unit.
/// Not for an op whose id is stored already: that is answered before the judge is asked.
#[allow(dead_code)]
pub fn accept_judged(
    conn: &Connection,
    s: &chorus_server::ingest::Session,
    op: Op,
    now: i64,
    restore: bool,
) -> (chorus_core::sync::AckResult, Option<chorus_server::ingest::Accepted>) {
    use chorus_server::access::write;
    let mode = write::Mode::of(conn, &op, now, restore).unwrap();
    let judged = write::judge(conn, s, &op, mode, now).unwrap();
    let (kind, erase) = (op.kind.clone(), chorus_core::identity::held::is_erase(&op));
    let (ack, accepted) = chorus_server::ingest::accept(conn, s, op, now, restore).unwrap();
    let error = ack.error.as_ref();
    match judged {
        Some(d) => assert_eq!(
            error.map(|e| (e.code.as_str(), e.message.as_str(), e.retry, e.retry_after_ms)),
            Some((d.code, d.message.as_str(), d.retry_after_ms.is_some(), d.retry_after_ms)),
            "{kind}: ingest answers what the judge does"
        ),
        None => assert!(
            erase || error.is_none_or(|e| matches!(e.code.as_str(), "unprocessable" | "upgrade_required")),
            "{kind}: ingest refuses what the judge lets in: {error:?}"
        ),
    }
    (ack, accepted)
}

/// Run a closure with a temporary read of DB inside `ServerEnv` without holding lock across `.await`.
pub fn db_op<T>(env: &ServerEnv, f: impl FnOnce(&Connection) -> T) -> T {
    let conn = env.state.db.write(chorus_server::metrics::Class::Other);
    f(&conn)
}

/// HTTP GET /api/v1/blobs/{hash} status using bearer token.
pub fn http_blob_get(env: &ServerEnv, token: &str, hash: &str) -> u16 {
    let url = format!("{}/api/v1/blobs/{hash}", env.base_url);
    let client = shared_http();
    env.block_on(async move { client.get(&url).bearer_auth(token).send().await.unwrap().status().as_u16() })
}

/// HTTP HEAD /api/v1/blobs/{hash} status using bearer token.
pub fn http_blob_head(env: &ServerEnv, token: &str, hash: &str) -> u16 {
    let url = format!("{}/api/v1/blobs/{hash}", env.base_url);
    let client = shared_http();
    env.block_on(async move { client.head(&url).bearer_auth(token).send().await.unwrap().status().as_u16() })
}

pub fn collect_exported_op_ids(jsonl: &[u8]) -> BTreeSet<String> {
    let text = String::from_utf8_lossy(jsonl);
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| v.get("id").and_then(Value::as_str).map(str::to_string))
        .collect()
}
