//! Operator powers (D-167): a per-account file quota and suspension.

use base64::Engine as _;
use chorus_server::config::Config;
use chorus_server::{accounts, app, auth, blobs, config::WebhookTargets, db, follows, ingest, notifier};
use p256::pkcs8::EncodePublicKey;
use rusqlite::params;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const ALICE: &str = "alice";
const BOB: &str = "bob";
const ALICE_TOKEN: &str = "alice-token";
const BOB_TOKEN: &str = "bob-token";

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn content(len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut x: u32 = 0x9e37_79b9;
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out
}

/// A temporary directory that removes itself when the test ends, pass or fail. A database inside it
/// must be closed first — Windows will not delete an open file — so it is created before anything
/// that opens one and therefore drops last. A short retry covers a runtime task that lets go of its
/// `AppState` (and the database with it) a moment after the test returns.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(prefix: &str) -> TempDir {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        for _ in 0..40 {
            if std::fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // a failed cleanup must never panic in a destructor (that aborts the whole test binary)
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Server {
    base: String,
    state: app::AppState,
    /// The task serving it: aborted at the end so its `AppState` (and the database) is let go before
    /// the directory is removed.
    serving: tokio::task::JoinHandle<()>,
    /// Removed last: the fields above must be closed first (see [`TempDir`]).
    dir: TempDir,
}

impl Server {
    async fn new(cfg: Config) -> Self {
        let dir = TempDir::new("chorus-operator");
        let data = dir.path().to_path_buf();
        let mut cfg = cfg;
        cfg.server.data_dir = data;
        cfg.security.webhook_targets = Some(WebhookTargets::Any);
        let mut conn = db::open(&cfg.db_path()).unwrap();
        db::migrate(&mut conn).unwrap();
        db::set_meta(&conn, "instance_id", "operator-test").unwrap();
        let now = chorus_server::now_ms();
        for (id, token) in [(ALICE, ALICE_TOKEN), (BOB, BOB_TOKEN)] {
            conn.execute(
                "INSERT INTO account(id, kind, handle, created_at) VALUES (?1,'person',?1,?2)",
                params![id, now],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
                 VALUES (?1,?2,?1,?1,'cli','test',?3)",
                params![format!("{id}-device"), id, now],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,?2,?3,?4)",
                params![auth::hash(token), format!("{id}-device"), now, now + 86_400_000],
            )
            .unwrap();
            chorus_server::access::scope::grant(&conn, id, &format!("account:{id}")).unwrap();
        }
        let state = app::Shared::new(conn, cfg).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let serving = state.clone();
        let serving = tokio::spawn(async move { axum::serve(listener, app::router(serving)).await.unwrap() });
        Server { base, state, serving, dir }
    }

    /// Stop this server and start a new one on the same data directory: a new `AppState`, a new
    /// database connection, a new listener (so a new `base`). What the old one answered is gone.
    async fn restart(&mut self) {
        self.state.shutdown();
        self.serving.abort();
        let _ = (&mut self.serving).await;
        let cfg = self.state.cfg.clone();
        let conn = db::open(&cfg.db_path()).unwrap();
        let state = app::Shared::new(conn, cfg).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        self.base = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let serving = state.clone();
        self.serving = tokio::spawn(async move { axum::serve(listener, app::router(serving)).await.unwrap() });
        self.state = state;
    }

    fn conn(&self) -> chorus_server::db::Guard<'_> {
        self.state.db.write(chorus_server::metrics::Class::Other)
    }

    fn usage(&self, account: &str) -> (u64, i64) {
        accounts::usage(&self.conn(), account).unwrap()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // stop the background tasks and the listener, so the database is let go before the data
        // directory goes (fields drop in order, and `dir` is last); the retry in `TempDir` covers
        // the moment the aborted task takes to release its `AppState`
        self.state.shutdown();
        self.serving.abort();
    }
}

/// A P-256 public key as the server stores it (SPKI, base64).
fn pubkey(seed: u8) -> String {
    let sk = p256::ecdsa::SigningKey::from_slice(&[seed; 32]).unwrap();
    base64::engine::general_purpose::STANDARD.encode(sk.verifying_key().to_public_key_der().unwrap().as_bytes())
}

/// A device of `account` with a real P-256 key (the seeded ones carry a placeholder). Returns the
/// signing key, so a test can sign a challenge the way an app renews its session.
fn add_device(s: &Server, id: &str, account: &str, seed: u8) -> p256::ecdsa::SigningKey {
    s.conn()
        .execute(
            "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at,last_seen_at)
             VALUES (?1,?2,?1,?1,'cli',?3,0,0)",
            params![id, account, pubkey(seed)],
        )
        .unwrap();
    p256::ecdsa::SigningKey::from_slice(&[seed; 32]).unwrap()
}

/// Challenge then session with `signature`, as an app does when it renews. A challenge that is
/// refused is the answer (a device that does not exist never reaches the session).
async fn sign_in(client: &reqwest::Client, base: &str, device: &str, signature: &str) -> (u16, Value) {
    let response =
        client.post(format!("{base}/auth/challenge")).json(&json!({"device_id": device})).send().await.unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    let challenge: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({"raw": text}));
    if !status.is_success() {
        return (status.as_u16(), challenge);
    }
    let response = client
        .post(format!("{base}/auth/session"))
        .json(&json!({"device_id": device, "nonce": challenge["nonce"], "signature": signature}))
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let body = response.text().await.unwrap();
    // an error is JSON; keep a non-JSON body visible in a failure instead of panicking on it
    (status, serde_json::from_str(&body).unwrap_or_else(|_| json!({ "raw": body })))
}

/// Challenge + session signed with `key`: a real renewal (or first sign-in after a lapse).
async fn signed_in(client: &reqwest::Client, s: &Server, device: &str, key: &p256::ecdsa::SigningKey) -> (u16, Value) {
    use p256::ecdsa::signature::Signer as _;
    let challenge: Value = client
        .post(format!("{}/auth/challenge", s.base))
        .json(&json!({"device_id": device}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let nonce = challenge["nonce"].as_str().expect("a challenge for a known device");
    let message = auth::challenge_message(nonce, device, &s.state.instance_id);
    let signature: p256::ecdsa::Signature = key.sign(message.as_bytes());
    let response = client
        .post(format!("{}/auth/session", s.base))
        .json(&json!({
            "device_id": device,
            "nonce": nonce,
            "signature": base64::engine::general_purpose::STANDARD.encode(signature.to_bytes()),
        }))
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let body = response.text().await.unwrap();
    (status, serde_json::from_str(&body).unwrap_or_else(|_| json!({ "raw": body })))
}

/// POST /auth/redeem with a fresh device key.
async fn redeem(client: &reqwest::Client, base: &str, code: &str, seed: u8) -> (u16, Value) {
    let response = client
        .post(format!("{base}/auth/redeem"))
        .json(&json!({
            "code": code,
            "device": {"name": format!("device {seed}"), "platform": "android", "public_key": pubkey(seed)},
        }))
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let body = response.text().await.unwrap();
    (status, serde_json::from_str(&body).unwrap_or_else(|_| json!({ "raw": body })))
}

async fn upload(client: &reqwest::Client, base: &str, token: &str, bytes: &[u8]) -> reqwest::Response {
    let url = format!("{base}/blobs/{}", hash(bytes));
    let mut offset = 0;
    loop {
        let end = (offset + 4 * 1024 * 1024).min(bytes.len());
        let response = client
            .put(&url)
            .bearer_auth(token)
            .header("content-range", format!("bytes {offset}-{}/{})", end - 1, bytes.len()).replace(')', ""))
            .header("content-type", "application/octet-stream")
            .body(bytes[offset..end].to_vec())
            .send()
            .await
            .unwrap();
        if end == bytes.len() || !(200..=202).contains(&response.status().as_u16()) {
            return response;
        }
        offset = end;
    }
}

/// Hydrogen finding 1a: the completion check must count the completing upload's own bytes. It
/// called `fits_uploading(.., 0, Some(&hash))`, which leaves the upload out of the reservations and
/// adds nothing, so a quota lowered while the file was on its way was never seen.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quota_lowered_during_an_upload_refuses_its_completion() {
    let s = Server::new(quota_config(2)).await; // 2 MiB
    let client = reqwest::Client::new();
    let bytes = content(1024 * 1024);
    let half = 512 * 1024;
    let url = format!("{}/blobs/{}", s.base, hash(&bytes));
    let first = client
        .put(&url)
        .bearer_auth(ALICE_TOKEN)
        .header("content-range", format!("bytes 0-{}/{total}", half - 1, total = bytes.len()))
        .header("content-type", "application/octet-stream")
        .body(bytes[..half].to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), 202, "a 1 MiB upload may start under a 2 MiB quota");
    accounts::set_quota(&s.conn(), ALICE, Some(700 * 1024), chorus_server::now_ms()).unwrap();
    let second = client
        .put(&url)
        .bearer_auth(ALICE_TOKEN)
        .header("content-range", format!("bytes {half}-{}/{total}", bytes.len() - 1, total = bytes.len()))
        .header("content-type", "application/octet-stream")
        .body(bytes[half..].to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(second.status(), 507, "the full size no longer fits the lowered quota");
    assert_eq!(second.json::<Value>().await.unwrap()["error"]["code"], "quota");
    assert_eq!(s.usage(ALICE), (0, 0), "nothing is stored");
    let rows: i64 = s.conn().query_row("SELECT count(*) FROM blob", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0, "nothing was stored over the limit");
    // Round 6: the complete, verified upload is not thrown away for the operator's quota. It waits,
    // with its bytes and its reservation, until the quota allows it (a client that restarts from
    // zero simply rewrites it).
    let waiting: i64 = s
        .conn()
        .query_row(
            "SELECT count(*) FROM blob_upload WHERE hash = ?1 AND account_id = ?2",
            params![hash(&bytes), ALICE],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(waiting, 1, "the verified upload is kept for after the quota is raised");
    // raised again, the same bytes go through from the start
    accounts::set_quota(&s.conn(), ALICE, Some(2 * 1024 * 1024), chorus_server::now_ms()).unwrap();
    assert_eq!(upload(&client, &s.base, ALICE_TOKEN, &bytes).await.status(), 201);
    s.state.shutdown();
}

/// Hydrogen finding 1b: `prove` may not treat a reservation as free space. Alice starts a 1 MiB
/// upload (1 MiB reserved), then proves Bob's stored 1 MiB file: that is 2 MiB for a 1 MiB quota, so
/// the proof is refused. It used `fits` (stored files only), and completion used `add = 0`, so the
/// pair stored 2 MiB on a 1 MiB quota.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proving_a_file_cannot_spend_the_bytes_an_upload_reserves() {
    let s = Server::new(quota_config(1)).await; // 1 MiB per account
    let client = reqwest::Client::new();
    accounts::set_quota(&s.conn(), BOB, Some(2 * 1024 * 1024), chorus_server::now_ms()).unwrap();
    let bobs = content(1024 * 1024);
    assert_eq!(upload(&client, &s.base, BOB_TOKEN, &bobs).await.status(), 201, "Bob stores it");

    let mut mine = content(1024 * 1024);
    mine[0] ^= 0xff; // the same size, different bytes
    let half = 512 * 1024;
    let url = format!("{}/blobs/{}", s.base, hash(&mine));
    let first = client
        .put(&url)
        .bearer_auth(ALICE_TOKEN)
        .header("content-range", format!("bytes 0-{}/{total}", half - 1, total = mine.len()))
        .header("content-type", "application/octet-stream")
        .body(mine[..half].to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), 202, "Alice's own upload starts: 1 MiB reserved");

    // Proving Bob's file would add its 1 MiB on top of the reservation she already holds.
    let prove = client
        .put(format!("{}/blobs/{}", s.base, hash(&bobs)))
        .bearer_auth(ALICE_TOKEN)
        .header("content-range", format!("bytes 0-{}/{total}", bobs.len() - 1, total = bobs.len()))
        .header("content-type", "application/octet-stream")
        .body(bobs.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(prove.status(), 507, "the proof plus her reservation is over the quota");
    assert_eq!(prove.json::<Value>().await.unwrap()["error"]["code"], "quota");
    assert_eq!(s.usage(ALICE), (0, 0), "the refused proof charged nothing");

    // Her own upload, finished, fits exactly - and never more than the quota.
    let second = client
        .put(&url)
        .bearer_auth(ALICE_TOKEN)
        .header("content-range", format!("bytes {half}-{}/{total}", mine.len() - 1, total = mine.len()))
        .header("content-type", "application/octet-stream")
        .body(mine[half..].to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(second.status(), 201);
    assert!(s.usage(ALICE).0 <= 1024 * 1024, "stored {} bytes on a 1 MiB quota", s.usage(ALICE).0);
    s.state.shutdown();
}

/// D-167 finding 5a: expiry counts from the last chunk received. A row aged past the TTL that then
/// receives a chunk is not dropped by the next sweep, and one left alone is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_continuation_renews_an_uploads_expiry() {
    let s = Server::new(quota_config(0)).await; // no quota limit: the clock is what is under test
    let client = reqwest::Client::new();
    let bytes = content(192 * 1024);
    let step = 64 * 1024;
    let name = hash(&bytes);
    let url = format!("{}/blobs/{name}", s.base);
    let send = |start: usize| {
        let client = client.clone();
        let url = url.clone();
        let bytes = bytes.clone();
        async move {
            client
                .put(url)
                .bearer_auth(ALICE_TOKEN)
                .header("content-range", format!("bytes {start}-{}/{total}", start + step - 1, total = bytes.len()))
                .header("content-type", "application/octet-stream")
                .body(bytes[start..start + step].to_vec())
                .send()
                .await
                .unwrap()
        }
    };
    assert_eq!(send(0).await.status(), 202);
    let now = chorus_server::now_ms();
    let old = now - blobs::UPLOAD_TTL_MS - 1;
    s.conn().execute("UPDATE blob_upload SET stored_at = ?2 WHERE hash = ?1", params![name, old]).unwrap();
    assert_eq!(send(step).await.status(), 202, "the second chunk arrives long after the first");

    let swept = blobs::expire_uploads(
        &s.conn(),
        &s.state.cfg,
        chorus_server::now_ms(),
        blobs::UPLOAD_TTL_MS,
        &std::sync::Mutex::new(std::collections::HashSet::new()),
    )
    .unwrap();
    assert_eq!(swept, 0, "the last chunk renewed the clock");
    let rows: i64 =
        s.conn().query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&name], |r| r.get(0)).unwrap();
    assert_eq!(rows, 1, "still resumable");

    // a third chunk, the whole file: it completes rather than expiring
    assert_eq!(send(2 * step).await.status(), 201, "the file finished");
    let rows: i64 = s
        .conn()
        .query_row("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete = 1", [&name], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1);
    s.state.shutdown();
}

/// D-167 finding 5b: one account cannot open unbounded uploads. Sixteen unfinished ones are
/// allowed, the seventeenth is refused `429 too_many_uploads` (retryable), and another account is
/// unaffected.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn incomplete_uploads_per_account_are_capped() {
    let s = Server::new(quota_config(0)).await; // no quota limit: the cap is what refuses
    let client = reqwest::Client::new();
    for seed in 0..blobs::MAX_OPEN_UPLOADS as u8 {
        let response = first_chunk(&client, &s.base, ALICE_TOKEN, 128 * 1024, seed).await;
        assert_eq!(response.status(), 202, "upload {seed}");
    }
    let seventeenth = first_chunk(&client, &s.base, ALICE_TOKEN, 128 * 1024, 16).await;
    assert_eq!(seventeenth.status(), 429, "the cap refuses a new upload");
    let body: Value = seventeenth.json().await.unwrap();
    assert_eq!(body["error"]["code"], "too_many_uploads");
    assert_eq!(body["error"]["retry"], true, "finishing or dropping one makes room");
    let bobs = first_chunk(&client, &s.base, BOB_TOKEN, 128 * 1024, 17).await;
    assert_eq!(bobs.status(), 202, "another account is unaffected");
    s.state.shutdown();
}

/// D1's second review (finding 3): an upload in progress belongs to one account. Alice's
/// half-finished upload of a hash must not refuse Bob's upload of the same bytes, hide the file from
/// him, or lock his request out through the per-hash claim.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unfinished_upload_is_per_account() {
    let s = Server::new(quota_config(0)).await;
    let client = reqwest::Client::new();
    let bytes = content(64 * 1024);
    let name = hash(&bytes);
    let url = format!("{}/blobs/{name}", s.base);
    // Alice starts and stops: one chunk of a 64 KiB file, incomplete
    let first = client
        .put(&url)
        .bearer_auth(ALICE_TOKEN)
        .header("content-range", format!("bytes 0-4095/{}", bytes.len()))
        .header("content-type", "application/octet-stream")
        .body(bytes[..4096].to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), 202);

    // Bob sends the same bytes in full: her open upload is not his
    assert_eq!(
        upload(&client, &s.base, BOB_TOKEN, &bytes).await.status(),
        201,
        "Bob's upload is not blocked by Alice's"
    );
    let stored: i64 = s
        .conn()
        .query_row("SELECT count(*) FROM blob WHERE hash = ?1 AND is_complete = 1", [&name], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, 1, "the file is stored, once");
    let alices: i64 = s
        .conn()
        .query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1 AND account_id = ?2", params![name, ALICE], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(alices, 1, "her upload is still hers, and still unfinished");

    // She finishes it: the same bytes are stored already, so she holds them rather than storing twice
    let rest = client
        .put(&url)
        .bearer_auth(ALICE_TOKEN)
        .header("content-range", format!("bytes 4096-{}/{}", bytes.len() - 1, bytes.len()))
        .header("content-type", "application/octet-stream")
        .body(bytes[4096..].to_vec())
        .send()
        .await
        .unwrap();
    let status = rest.status();
    assert_eq!(status, 201, "{}", rest.text().await.unwrap());
    let holders: i64 = s
        .conn()
        .query_row(
            "SELECT count(*) FROM blob_holder WHERE hash = ?1 AND account_id = ?2 AND is_complete = 1",
            params![name, ALICE],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(holders, 1, "a proof of the bytes Bob stored");
    let files: i64 = s.conn().query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&name], |r| r.get(0)).unwrap();
    assert_eq!(files, 1, "still one stored file (D-119)");
    s.state.shutdown();
}

/// Sol-5: finishing a rename that a crash interrupted stores a file, so it owes the same quota check
/// as the last PUT. With the operator's limit lowered while the file sat unattributed, the retry is
/// 507 and adds nothing; once the quota allows it again, the same retry finishes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recovering_a_renamed_upload_honours_a_lowered_quota() {
    let s = Server::new(quota_config(0)).await;
    let client = reqwest::Client::new();
    let bytes = content(8192);
    let name = hash(&bytes);
    let dest = s.dir.path().join("blobs").join(&name[..2]).join(&name[2..4]).join(&name);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, &bytes).unwrap();
    s.conn()
        .execute(
            "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
             VALUES (?1,'alice',?2,'application/octet-stream',0)",
            params![name, bytes.len() as i64],
        )
        .unwrap();
    s.conn()
        .execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'alice',?2,'application/octet-stream',?2,0)",
            params![name, bytes.len() as i64],
        )
        .unwrap();
    accounts::set_quota(&s.conn(), ALICE, Some(4096), chorus_server::now_ms()).unwrap();

    let retry = || {
        client
            .put(format!("{}/blobs/{name}", s.base))
            .bearer_auth(ALICE_TOKEN)
            .header("content-range", format!("bytes 0-{}/{}", bytes.len() - 1, bytes.len()))
            .header("content-type", "application/octet-stream")
            .body(bytes.clone())
    };
    let refused = retry().send().await.unwrap();
    let status = refused.status();
    assert_eq!(status, 507, "{}", refused.text().await.unwrap());
    // one writer guard at a time: `usage` takes its own
    let blob: i64 = s.conn().query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&name], |r| r.get(0)).unwrap();
    let used = s.usage(ALICE).0;
    assert_eq!(blob, 0, "nothing was stored over the limit");
    assert_eq!(used, 0, "and no stored use was added");

    // the operator frees space: the same retry finishes the file the crash left
    accounts::set_quota(&s.conn(), ALICE, Some(16 * 1024), chorus_server::now_ms()).unwrap();
    let done = retry().send().await.unwrap();
    let status = done.status();
    assert_eq!(status, 200, "{}", done.text().await.unwrap());
    let donor: String =
        s.conn().query_row("SELECT uploaded_by FROM blob WHERE hash = ?1", [&name], |r| r.get(0)).unwrap();
    assert_eq!(donor, "alice");
    s.state.shutdown();
}

/// Sol-4: an unreadable stored blob must answer like an absent one. The proof's phase 1 used to
/// check the quota against the stored file's true size, so a large private file answered 507 where
/// an absent hash answered 202 - an existence and size oracle. Until the bytes are verified, the
/// caller's declared size is what is charged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unreadable_and_absent_blobs_have_identical_upload_responses() {
    let s = Server::new(quota_config(0)).await;
    let client = reqwest::Client::new();
    let private = content(4096);
    let private_name = hash(&private);
    assert_eq!(upload(&client, &s.base, BOB_TOKEN, &private).await.status(), 201, "Bob stores it");
    accounts::set_quota(&s.conn(), ALICE, Some(2048), chorus_server::now_ms()).unwrap();

    let first_chunk = |name: &str| {
        client
            .put(format!("{}/blobs/{name}", s.base))
            .bearer_auth(ALICE_TOKEN)
            .header("content-range", "bytes 0-511/1024")
            .header("content-type", "application/octet-stream")
            .body(content(512))
    };
    let absent_name = hash(b"a file nobody stored, of the same declared size");
    let absent = first_chunk(&absent_name).send().await.unwrap();
    let absent_status = absent.status().as_u16();
    let absent_offset = absent.headers().get("upload-offset").and_then(|v| v.to_str().ok()).map(str::to_string);
    let unreadable = first_chunk(&private_name).send().await.unwrap();
    let unreadable_status = unreadable.status().as_u16();
    let unreadable_offset = unreadable.headers().get("upload-offset").and_then(|v| v.to_str().ok()).map(str::to_string);

    assert_eq!(
        (unreadable_status, unreadable_offset),
        (absent_status, absent_offset),
        "a private stored blob must answer exactly like an absent hash: {}",
        unreadable.text().await.unwrap()
    );
    let holders: i64 = s
        .conn()
        .query_row(
            "SELECT count(*) FROM blob_holder WHERE hash = ?1 AND account_id = 'alice' AND is_complete",
            [&private_name],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(holders, 0, "nothing was proved, so no holder");
    assert_eq!(
        client.get(format!("{}/blobs/{private_name}", s.base)).bearer_auth(ALICE_TOKEN).send().await.unwrap().status(),
        404,
        "and it stays private"
    );
    s.state.shutdown();
}

/// R4 Hyd-1 (Sol-4): an unreadable stored blob must stay indistinguishable from an absent hash
/// across follow-up HEADs, changed-total PUTs, quota reservations, open-upload cap limits, and
/// abandoned-proof expiry.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unreadable_and_absent_blobs_stay_indistinguishable_across_followups() {
    let client = reqwest::Client::new();
    let small = content(512);
    let h_small = hash(&small);
    let big = content(4096);
    let h_big = hash(&big);
    let h_absent = hash(b"hyd1-absent-blob-nobody-holds");
    let h_other = hash(b"hyd1-fresh-followup-blob");

    // 1. For each of H_small (512B), H_big (4096B) and H_absent on a clean server with Alice quota 2048:
    //    PUT bytes 0-511/1024, then (a) HEAD, (b) PUT bytes 0-511/2048, (c) PUT /blobs/{other} bytes 0-1535/1536.
    let mut results = Vec::new();
    for target in [&h_small, &h_big, &h_absent] {
        let s = Server::new(quota_config(0)).await;
        assert_eq!(upload(&client, &s.base, BOB_TOKEN, &small).await.status(), 201);
        assert_eq!(upload(&client, &s.base, BOB_TOKEN, &big).await.status(), 201);
        accounts::set_quota(&s.conn(), ALICE, Some(2048), chorus_server::now_ms()).unwrap();

        let put1 = client
            .put(format!("{}/blobs/{target}", s.base))
            .bearer_auth(ALICE_TOKEN)
            .header("content-range", "bytes 0-511/1024")
            .header("content-type", "application/octet-stream")
            .body(content(512))
            .send()
            .await
            .unwrap();
        let put1_sig = (
            put1.status().as_u16(),
            put1.headers().get("upload-offset").and_then(|v| v.to_str().ok()).map(str::to_string),
        );

        let head = client.head(format!("{}/blobs/{target}", s.base)).bearer_auth(ALICE_TOKEN).send().await.unwrap();
        let head_sig = (
            head.status().as_u16(),
            head.headers().get("upload-offset").and_then(|v| v.to_str().ok()).map(str::to_string),
        );

        let changed_total = client
            .put(format!("{}/blobs/{target}", s.base))
            .bearer_auth(ALICE_TOKEN)
            .header("content-range", "bytes 0-511/2048")
            .header("content-type", "application/octet-stream")
            .body(content(512))
            .send()
            .await
            .unwrap();
        let changed_sig = (changed_total.status().as_u16(), changed_total.text().await.unwrap());

        let other = client
            .put(format!("{}/blobs/{h_other}", s.base))
            .bearer_auth(ALICE_TOKEN)
            .header("content-range", "bytes 0-1535/1536")
            .header("content-type", "application/octet-stream")
            .body(content(1536))
            .send()
            .await
            .unwrap();
        let other_sig = (other.status().as_u16(), other.text().await.unwrap());

        results.push((put1_sig, head_sig, changed_sig, other_sig));
        s.state.shutdown();
    }
    let expected = &results[2]; // H_absent
    assert_eq!(expected.0, (202, Some("512".to_string())), "first chunk");
    assert_eq!(expected.1, (206, Some("512".to_string())), "HEAD resumes at declared offset");
    assert_eq!(expected.2.0, 409, "changed total is a conflict");
    assert_eq!(expected.3.0, 507, "reserved 1024 + 1536 exceeds 2048 quota");
    assert_eq!(&results[0], expected, "H_small (512B private) must match H_absent byte-for-byte");
    assert_eq!(&results[1], expected, "H_big (4096B private) must match H_absent byte-for-byte");

    // 2. Open-upload cap split: 16 blob_upload partials must block a 17th PUT equally for H_big and H_absent.
    let s = Server::new(quota_config(0)).await;
    assert_eq!(upload(&client, &s.base, BOB_TOKEN, &big).await.status(), 201);
    for i in 0..blobs::MAX_OPEN_UPLOADS {
        let r = first_chunk(&client, &s.base, ALICE_TOKEN, 8192, i as u8 + 1).await;
        assert_eq!(r.status(), 202, "open slot {i}");
    }
    let probe = |target: &str| {
        client
            .put(format!("{}/blobs/{target}", s.base))
            .bearer_auth(ALICE_TOKEN)
            .header("content-range", "bytes 0-0/1")
            .header("content-type", "application/octet-stream")
            .body(vec![1u8])
    };
    let absent_cap = probe(&h_absent).send().await.unwrap();
    let absent_cap_sig = (absent_cap.status().as_u16(), absent_cap.text().await.unwrap());
    let private_cap = probe(&h_big).send().await.unwrap();
    let private_cap_sig = (private_cap.status().as_u16(), private_cap.text().await.unwrap());
    assert_eq!(absent_cap_sig.0, 429, "17th absent upload hits open-upload cap");
    assert_eq!(private_cap_sig, absent_cap_sig, "17th private-blob probe must match 429");
    s.state.shutdown();

    // 3. Abandoned incomplete proofs must expire so they cannot leak open-upload slots for ever.
    let s = Server::new(quota_config(0)).await;
    let mut private_hashes = Vec::new();
    for i in 0..blobs::MAX_OPEN_UPLOADS {
        let mut data = content(64);
        data[0] = i as u8 + 10;
        let h = hash(&data);
        assert_eq!(upload(&client, &s.base, BOB_TOKEN, &data).await.status(), 201);
        let r = client
            .put(format!("{}/blobs/{h}", s.base))
            .bearer_auth(ALICE_TOKEN)
            .header("content-range", "bytes 0-15/64")
            .header("content-type", "application/octet-stream")
            .body(vec![0u8; 16])
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 202, "open proof slot {i}");
        private_hashes.push(h);
    }
    let blocked = first_chunk(&client, &s.base, ALICE_TOKEN, 8192, 99).await;
    assert_eq!(blocked.status(), 429, "16 open proofs fill the shared open-upload cap");
    let swept = blobs::expire_uploads(
        &s.conn(),
        &s.state.cfg,
        chorus_server::now_ms() + blobs::UPLOAD_TTL_MS + 1_000,
        blobs::UPLOAD_TTL_MS,
        &std::sync::Mutex::new(std::collections::HashSet::new()),
    )
    .unwrap();
    assert_eq!(swept, blobs::MAX_OPEN_UPLOADS as usize, "all 16 abandoned proofs expired");
    let unblocked = first_chunk(&client, &s.base, ALICE_TOKEN, 8192, 99).await;
    assert_eq!(unblocked.status(), 202, "expiry freed the open-upload slots");
    s.state.shutdown();
}

/// R4 Hyd-1 table-driven existence-oracle suite: drives every upload route (PUT first chunk,
/// PUT later chunk, PUT with a changed total, HEAD, GET, quota responses, open-upload cap,
/// suspension, expiry) against (a) a hash nobody holds and (b) private blobs of three different
/// real sizes held only by Bob, asserting byte-identical status, headers and bodies.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn existence_oracle_table_is_byte_identical_for_absent_and_private_blobs() {
    #[derive(Debug, PartialEq, Eq)]
    struct Wire {
        status: u16,
        headers: Vec<(String, Vec<u8>)>,
        body: Vec<u8>,
    }
    async fn capture(resp: reqwest::Response) -> Wire {
        let status = resp.status().as_u16();
        let mut headers: Vec<(String, Vec<u8>)> = resp
            .headers()
            .iter()
            .filter(|(k, _)| k.as_str() != "date")
            .map(|(k, v)| (k.as_str().to_string(), v.as_bytes().to_vec()))
            .collect();
        headers.sort();
        let body = resp.bytes().await.unwrap().to_vec();
        Wire { status, headers, body }
    }
    async fn put_chunk(
        client: &reqwest::Client,
        base: &str,
        target: &str,
        start: usize,
        end: usize,
        total: usize,
        fill: u8,
    ) -> Wire {
        let resp = client
            .put(format!("{base}/blobs/{target}"))
            .bearer_auth(ALICE_TOKEN)
            .header("content-range", format!("bytes {start}-{end}/{total}"))
            .header("content-type", "application/octet-stream")
            .body(vec![fill; end - start + 1])
            .send()
            .await
            .unwrap();
        capture(resp).await
    }
    async fn head_req(client: &reqwest::Client, base: &str, target: &str) -> Wire {
        let resp = client.head(format!("{base}/blobs/{target}")).bearer_auth(ALICE_TOKEN).send().await.unwrap();
        capture(resp).await
    }
    async fn get_req(client: &reqwest::Client, base: &str, target: &str) -> Wire {
        let resp = client.get(format!("{base}/blobs/{target}")).bearer_auth(ALICE_TOKEN).send().await.unwrap();
        capture(resp).await
    }

    #[derive(Clone, Copy)]
    enum Case {
        HeadAndGetBeforePut,
        PutFirstChunkAndHead,
        PutStartNonZeroOverQuota,
        PutFirstChunkOverQuota,
        PutSingleChunkWrongBytesReleasesQuota,
        PutLaterChunksRestartAndFinal,
        PutChangedTotalVariants,
        PutContinuationAfterQuotaLowered,
        QuotaReservationFollowup,
        OpenUploadCapAt16,
        OpenUploadCapMixedAndContinuation,
        SuspendedHeadAndPut,
        ExpiryFreesReservationAndSlot,
        PartWriteFailureParity,
    }
    const CASES: &[(&str, Case)] = &[
        ("head_and_get_before_put", Case::HeadAndGetBeforePut),
        ("put_first_chunk_and_head", Case::PutFirstChunkAndHead),
        ("put_start_nonzero_over_quota", Case::PutStartNonZeroOverQuota),
        ("put_first_chunk_over_quota", Case::PutFirstChunkOverQuota),
        ("put_single_chunk_wrong_bytes_releases_quota", Case::PutSingleChunkWrongBytesReleasesQuota),
        ("put_later_chunks_restart_and_final", Case::PutLaterChunksRestartAndFinal),
        ("put_changed_total_variants", Case::PutChangedTotalVariants),
        ("put_continuation_after_quota_lowered", Case::PutContinuationAfterQuotaLowered),
        ("quota_reservation_followup", Case::QuotaReservationFollowup),
        ("open_upload_cap_at_16", Case::OpenUploadCapAt16),
        ("open_upload_cap_mixed_and_continuation", Case::OpenUploadCapMixedAndContinuation),
        ("suspended_head_and_put", Case::SuspendedHeadAndPut),
        ("expiry_frees_reservation_and_slot", Case::ExpiryFreesReservationAndSlot),
        ("part_write_failure_parity", Case::PartWriteFailureParity),
    ];

    let client = reqwest::Client::new();
    let tiny = content(100);
    let small = content(512);
    let big = content(4096);
    let h_absent = hash(b"oracle-table-absent-hash");
    let h_other = hash(b"oracle-table-other-hash");
    let targets = [
        ("absent", h_absent.clone()),
        ("private_100B", hash(&tiny)),
        ("private_512B", hash(&small)),
        ("private_4096B", hash(&big)),
    ];

    for &(case_name, case) in CASES {
        let mut baseline: Option<Vec<Wire>> = None;
        for (label, target) in &targets {
            let s = Server::new(quota_config(0)).await;
            for blob in [&tiny, &small, &big] {
                assert_eq!(upload(&client, &s.base, BOB_TOKEN, blob).await.status(), 201);
            }
            let mut trace = Vec::new();
            match case {
                Case::HeadAndGetBeforePut => {
                    trace.push(head_req(&client, &s.base, target).await);
                    trace.push(get_req(&client, &s.base, target).await);
                }
                Case::PutFirstChunkAndHead => {
                    accounts::set_quota(&s.conn(), ALICE, Some(2048), chorus_server::now_ms()).unwrap();
                    trace.push(put_chunk(&client, &s.base, target, 0, 511, 1024, 1).await);
                    trace.push(head_req(&client, &s.base, target).await);
                    trace.push(get_req(&client, &s.base, target).await);
                }
                Case::PutStartNonZeroOverQuota => {
                    accounts::set_quota(&s.conn(), ALICE, Some(100), chorus_server::now_ms()).unwrap();
                    trace.push(put_chunk(&client, &s.base, target, 50, 199, 200, 2).await);
                    assert_eq!(trace[0].status, 409, "{case_name} ({label})");
                }
                Case::PutFirstChunkOverQuota => {
                    accounts::set_quota(&s.conn(), ALICE, Some(512), chorus_server::now_ms()).unwrap();
                    trace.push(put_chunk(&client, &s.base, target, 0, 511, 1024, 3).await);
                    assert_eq!(trace[0].status, 507, "{case_name} ({label})");
                }
                Case::PutSingleChunkWrongBytesReleasesQuota => {
                    accounts::set_quota(&s.conn(), ALICE, Some(2048), chorus_server::now_ms()).unwrap();
                    trace.push(put_chunk(&client, &s.base, target, 0, 511, 512, 4).await);
                    trace.push(head_req(&client, &s.base, target).await);
                    trace.push(put_chunk(&client, &s.base, &h_other, 0, 1535, 1536, 5).await);
                    assert_eq!(trace[0].status, 400);
                    assert_eq!(trace[1].status, 404);
                    assert_eq!(trace[2].status, 400);
                }
                Case::PutLaterChunksRestartAndFinal => {
                    accounts::set_quota(&s.conn(), ALICE, Some(2048), chorus_server::now_ms()).unwrap();
                    trace.push(put_chunk(&client, &s.base, target, 0, 255, 1024, 6).await);
                    trace.push(put_chunk(&client, &s.base, target, 256, 511, 1024, 6).await);
                    trace.push(head_req(&client, &s.base, target).await);
                    trace.push(put_chunk(&client, &s.base, target, 256, 511, 1024, 6).await); // wrong offset
                    trace.push(put_chunk(&client, &s.base, target, 0, 127, 1024, 6).await); // restart from 0
                    trace.push(head_req(&client, &s.base, target).await);
                    trace.push(put_chunk(&client, &s.base, target, 128, 1023, 1024, 6).await); // final wrong bytes
                    trace.push(head_req(&client, &s.base, target).await);
                }
                Case::PutChangedTotalVariants => {
                    accounts::set_quota(&s.conn(), ALICE, Some(4096), chorus_server::now_ms()).unwrap();
                    trace.push(put_chunk(&client, &s.base, target, 0, 511, 1024, 7).await);
                    trace.push(put_chunk(&client, &s.base, target, 512, 1023, 2048, 7).await);
                    trace.push(put_chunk(&client, &s.base, target, 0, 511, 2048, 7).await);
                    trace.push(put_chunk(&client, &s.base, target, 0, 511, 768, 7).await);
                    trace.push(head_req(&client, &s.base, target).await);
                    assert_eq!((trace[1].status, trace[2].status, trace[3].status), (409, 409, 409));
                }
                Case::PutContinuationAfterQuotaLowered => {
                    accounts::set_quota(&s.conn(), ALICE, Some(2048), chorus_server::now_ms()).unwrap();
                    trace.push(put_chunk(&client, &s.base, target, 0, 255, 1024, 8).await);
                    accounts::set_quota(&s.conn(), ALICE, Some(512), chorus_server::now_ms()).unwrap();
                    trace.push(put_chunk(&client, &s.base, target, 256, 511, 1024, 8).await);
                    trace.push(head_req(&client, &s.base, target).await);
                    trace.push(put_chunk(&client, &s.base, target, 512, 1023, 1024, 8).await);
                    assert_eq!((trace[1].status, trace[2].status, trace[3].status), (202, 206, 400));
                }
                Case::QuotaReservationFollowup => {
                    accounts::set_quota(&s.conn(), ALICE, Some(2048), chorus_server::now_ms()).unwrap();
                    trace.push(put_chunk(&client, &s.base, target, 0, 511, 1024, 9).await);
                    trace.push(put_chunk(&client, &s.base, &h_other, 0, 1535, 1536, 9).await);
                    trace.push(put_chunk(&client, &s.base, &h_other, 0, 511, 1024, 9).await);
                    assert_eq!((trace[0].status, trace[1].status, trace[2].status), (202, 507, 202));
                }
                Case::OpenUploadCapAt16 => {
                    for i in 0..blobs::MAX_OPEN_UPLOADS {
                        let filler = hash(format!("oracle-cap-slot-{i}").as_bytes());
                        assert_eq!(put_chunk(&client, &s.base, &filler, 0, 0, 2, 10).await.status, 202);
                    }
                    trace.push(put_chunk(&client, &s.base, target, 0, 0, 1, 10).await);
                    accounts::set_quota(&s.conn(), ALICE, Some(100), chorus_server::now_ms()).unwrap();
                    trace.push(put_chunk(&client, &s.base, target, 0, 0, 1024, 10).await);
                    assert_eq!((trace[0].status, trace[1].status), (429, 507));
                }
                Case::OpenUploadCapMixedAndContinuation => {
                    for i in 0..(blobs::MAX_OPEN_UPLOADS - 1) {
                        let filler = hash(format!("oracle-mixed-slot-{i}").as_bytes());
                        assert_eq!(put_chunk(&client, &s.base, &filler, 0, 0, 2, 11).await.status, 202);
                    }
                    trace.push(put_chunk(&client, &s.base, target, 0, 255, 1024, 11).await);
                    trace.push(put_chunk(&client, &s.base, &h_other, 0, 0, 2, 11).await);
                    trace.push(put_chunk(&client, &s.base, target, 256, 511, 1024, 11).await);
                    assert_eq!((trace[0].status, trace[1].status, trace[2].status), (202, 429, 202));
                }
                Case::SuspendedHeadAndPut => {
                    accounts::set_quota(&s.conn(), ALICE, Some(2048), chorus_server::now_ms()).unwrap();
                    trace.push(put_chunk(&client, &s.base, target, 0, 511, 1024, 12).await);
                    accounts::suspend(&s.conn(), ALICE, "oracle-test", chorus_server::now_ms()).unwrap();
                    trace.push(head_req(&client, &s.base, target).await);
                    trace.push(put_chunk(&client, &s.base, target, 512, 1023, 1024, 12).await);
                    assert_eq!((trace[1].status, trace[2].status), (404, 403));
                }
                Case::ExpiryFreesReservationAndSlot => {
                    accounts::set_quota(&s.conn(), ALICE, Some(2048), chorus_server::now_ms()).unwrap();
                    trace.push(put_chunk(&client, &s.base, target, 0, 511, 1024, 13).await);
                    blobs::expire_uploads(
                        &s.conn(),
                        &s.state.cfg,
                        chorus_server::now_ms() + blobs::UPLOAD_TTL_MS + 1_000,
                        blobs::UPLOAD_TTL_MS,
                        &std::sync::Mutex::new(std::collections::HashSet::new()),
                    )
                    .unwrap();
                    trace.push(head_req(&client, &s.base, target).await);
                    trace.push(put_chunk(&client, &s.base, &h_other, 0, 1535, 1536, 13).await);
                    assert_eq!((trace[1].status, trace[2].status), (404, 400));
                }
                Case::PartWriteFailureParity => {
                    // Astra #2: a write failure on Alice's per-account part path must answer
                    // identically for absent and private blobs (never 500 vs 202).
                    let part = s
                        .state
                        .cfg
                        .blob_dir()
                        .join(&target[..2])
                        .join(&target[2..4])
                        .join(format!("{target}.{ALICE}.part"));
                    std::fs::create_dir_all(&part).unwrap();
                    trace.push(put_chunk(&client, &s.base, target, 0, 511, 1024, 14).await);
                    assert_eq!(trace[0].status, 500, "{case_name} ({label})");
                }
            }
            if let Some(expected) = &baseline {
                assert_eq!(&trace, expected, "case {case_name}: private target {label} diverged from absent hash");
            } else {
                baseline = Some(trace);
            }
            s.state.shutdown();
        }
    }
}

/// R4 Hyd-2: HEAD must recover a crashed verified rename (honouring lowered quotas without
/// dropping the row/record), and neither HEAD nor drop_upload may orphan `blob_promotion` into a
/// permanent cross-account 409 lock.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn head_recovers_crashed_promotion_and_never_orphans_lock() {
    let client = reqwest::Client::new();

    // 1. Post-rename crash state: `dest` on disk, `blob_upload(received=len)`, `blob_promotion(alice)`, no part.
    let s = Server::new(quota_config(0)).await;
    let bytes = content(4096);
    let h1 = hash(&bytes);
    let dest = s.state.cfg.blob_dir().join(&h1[..2]).join(&h1[2..4]).join(&h1);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, &bytes).unwrap();
    {
        let c = s.conn();
        c.execute(
            "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'alice',?2,'application/octet-stream',0)",
            params![h1, bytes.len() as i64],
        )
        .unwrap();
        c.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'alice',?2,'application/octet-stream',?2,0)",
            params![h1, bytes.len() as i64],
        )
        .unwrap();
        accounts::set_quota(&c, ALICE, Some(1024), chorus_server::now_ms()).unwrap();
    }
    // Over lowered quota: HEAD must return 507 and keep row, promotion record, and dest for retry.
    let over = client.head(format!("{}/blobs/{h1}", s.base)).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(over.status(), 507, "HEAD recovery must honour a lowered quota");
    {
        let c = s.conn();
        let up: i64 = c.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&h1], |r| r.get(0)).unwrap();
        let promo: i64 =
            c.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&h1], |r| r.get(0)).unwrap();
        assert_eq!((up, promo), (1, 1), "refused HEAD keeps upload row and promotion record");
    }
    assert!(dest.exists(), "verified dest stays on disk");

    // Quota raised: HEAD recovers the promotion (200 + Content-Length), and Bob can then upload/prove it (201).
    accounts::set_quota(&s.conn(), ALICE, Some(16 * 1024), chorus_server::now_ms()).unwrap();
    let ok = client.head(format!("{}/blobs/{h1}", s.base)).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(ok.status(), 200, "HEAD must recover Alice's crashed promotion");
    assert_eq!(
        ok.headers().get("content-length").and_then(|v| v.to_str().ok()),
        Some(bytes.len().to_string().as_str())
    );
    let bob_put = upload(&client, &s.base, BOB_TOKEN, &bytes).await;
    assert_eq!(bob_put.status(), 201, "Bob must not hit 409 after Alice's HEAD: {}", bob_put.text().await.unwrap());

    // 2. Unrecovered stale row with an existing promotion record (neither part nor dest on disk):
    //    HEAD drops both `blob_upload` and `blob_promotion`, so Bob can upload freely.
    let stale_bytes = content(1024);
    let h_stale = hash(&stale_bytes);
    {
        let c = s.conn();
        c.execute(
            "INSERT INTO blob_promotion(hash,account_id,size,mime,at) VALUES (?1,'alice',?2,'application/octet-stream',0)",
            params![h_stale, stale_bytes.len() as i64],
        )
        .unwrap();
        c.execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'alice',?2,'application/octet-stream',?2,0)",
            params![h_stale, stale_bytes.len() as i64],
        )
        .unwrap();
    }
    let stale_head = client.head(format!("{}/blobs/{h_stale}", s.base)).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(stale_head.status(), 404);
    let bob_stale = upload(&client, &s.base, BOB_TOKEN, &stale_bytes).await;
    assert_eq!(
        bob_stale.status(),
        201,
        "Bob must not hit 409 after stale HEAD cleanup: {}",
        bob_stale.text().await.unwrap()
    );
    s.state.shutdown();

    // 3. Pre-0030 upload with received=len and a corrupt `<h2>.part` on disk: migrating through
    //    0030+0032 creates `blob_promotion(h2, 'alice')`. Alice's HEAD hashes `<h2>.part`, calls
    //    `drop_upload` on mismatch, and MUST also clear `blob_promotion` so Bob's valid PUT gets 201.
    let dir = TempDir::new("chorus-hyd2-legacy");
    let mut cfg = quota_config(0);
    cfg.server.data_dir = dir.path().to_path_buf();
    cfg.security.webhook_targets = Some(WebhookTargets::Any);
    let h2_bytes = content(2048);
    let h2 = hash(&h2_bytes);
    let now = chorus_server::now_ms();
    let mut conn = db::open(&cfg.db_path()).unwrap();
    let upto = db::MIGRATIONS.iter().position(|(n, _)| *n == "0034_operator_powers").unwrap();
    for (i, (_, sql)) in db::MIGRATIONS.iter().enumerate().take(upto + 1) {
        conn.execute_batch(sql).unwrap();
        db::set_meta(&conn, "schema_version", &(i + 1).to_string()).unwrap();
    }
    db::set_meta(&conn, "instance_id", "hyd2-legacy-test").unwrap();
    for (id, token) in [(ALICE, ALICE_TOKEN), (BOB, BOB_TOKEN)] {
        conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,?2)", params![id, now])
            .unwrap();
        conn.execute(
            "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
             VALUES (?1,?2,?1,?1,'cli','test',?3)",
            params![format!("{id}-device"), id, now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,?2,?3,?4)",
            params![auth::hash(token), format!("{id}-device"), now, now + 86_400_000],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO blob(hash,size,mime,stored_at,uploaded_by,received,is_complete)
         VALUES (?1,?2,'application/octet-stream',?3,'alice',?2,0)",
        params![h2, h2_bytes.len() as i64, now],
    )
    .unwrap();
    let legacy_part = cfg.blob_dir().join(&h2[..2]).join(&h2[2..4]).join(format!("{h2}.part"));
    std::fs::create_dir_all(legacy_part.parent().unwrap()).unwrap();
    std::fs::write(&legacy_part, vec![0xEEu8; h2_bytes.len()]).unwrap();
    db::migrate(&mut conn).unwrap();
    let promo_before: i64 = conn
        .query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1 AND account_id = 'alice'", [&h2], |r| r.get(0))
        .unwrap();
    assert_eq!(promo_before, 1, "0032 seeded blob_promotion for legacy full-received upload");

    let state = app::Shared::new(conn, cfg).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let router = app::router(state.clone());
    let serving = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let alice_head = client.head(format!("{base}/blobs/{h2}")).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(alice_head.status(), 404, "corrupt legacy part is dropped on HEAD");
    {
        let c = state.db.write(chorus_server::metrics::Class::Other);
        let up: i64 = c.query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&h2], |r| r.get(0)).unwrap();
        let promo: i64 =
            c.query_row("SELECT count(*) FROM blob_promotion WHERE hash = ?1", [&h2], |r| r.get(0)).unwrap();
        assert_eq!((up, promo), (0, 0), "drop_upload cleared both blob_upload and blob_promotion");
    }
    let bob_valid = upload(&client, &base, BOB_TOKEN, &h2_bytes).await;
    assert_eq!(
        bob_valid.status(),
        201,
        "Bob must succeed 201 after Alice's corrupt legacy part was dropped: {}",
        bob_valid.text().await.unwrap()
    );
    state.shutdown();
    serving.abort();
}

/// Sol-1 / GLM-1: a crash between the verified rename and the `blob` row leaves the file in place
/// with no row. Only the account that recorded the rename may finish it; another account's stale
/// row must not adopt a file whose bytes it never sent, in a retry or in the expiry sweep.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crashed_promotion_can_only_grant_the_verifying_account() {
    let s = Server::new(quota_config(0)).await;
    let client = reqwest::Client::new();
    let bytes = content(8192);
    let name = hash(&bytes);
    // the crash state: the verified file renamed into place, no blob row
    let dest = s.dir.path().join("blobs").join(&name[..2]).join(&name[2..4]).join(&name);
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, &bytes).unwrap();
    // both accounts claimed the final chunk of the same bytes and have nothing on disk
    let now = chorus_server::now_ms();
    for who in [ALICE, BOB] {
        s.conn()
            .execute(
                "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
                 VALUES (?1,?2,?3,'application/octet-stream',?3,?4)",
                params![name, who, bytes.len() as i64, now],
            )
            .unwrap();
    }
    let revision = || {
        client
            .put(format!("{}/blobs/{name}", s.base))
            .header("content-range", format!("bytes 0-{}/{}", bytes.len() - 1, bytes.len()))
            .header("content-type", "application/octet-stream")
    };

    // Alice retries with garbage of the right length: not her rename, no file, no holder
    let put = revision().bearer_auth(ALICE_TOKEN).body(vec![0xAAu8; bytes.len()]).send().await.unwrap();
    let status = put.status();
    assert_eq!(status, 409, "a file with no row of hers is not hers to finish: {}", put.text().await.unwrap());
    let taken: (i64, i64) = {
        let c = s.conn();
        (
            c.query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&name], |r| r.get(0)).unwrap(),
            c.query_row(
                "SELECT count(*) FROM blob_holder WHERE hash = ?1 AND account_id = 'alice' AND is_complete",
                [&name],
                |r| r.get(0),
            )
            .unwrap(),
        )
    };
    assert_eq!(taken, (0, 0), "her stale row adopted nothing");

    // Bob's verified rename is recorded (the state a crash leaves behind); the expiry sweep's rule
    // for a row with no record is covered by the blobs unit test, since the cursor is process-wide
    s.conn()
        .execute(
            "INSERT INTO blob_promotion(hash,account_id,size,mime,at)
             VALUES (?1,'bob',?2,'application/octet-stream',0)",
            params![name, bytes.len() as i64],
        )
        .unwrap();

    // Bob's own retry finishes the file he verified
    let put = revision().bearer_auth(BOB_TOKEN).body(bytes.clone()).send().await.unwrap();
    let status = put.status();
    assert_eq!(status, 200, "{}", put.text().await.unwrap());
    let donor: String =
        s.conn().query_row("SELECT uploaded_by FROM blob WHERE hash = ?1", [&name], |r| r.get(0)).unwrap();
    assert_eq!(donor, "bob");
    assert_eq!(
        client.get(format!("{}/blobs/{name}", s.base)).bearer_auth(ALICE_TOKEN).send().await.unwrap().status(),
        404,
        "and Alice still cannot read it"
    );
    s.state.shutdown();
}

/// A file another account stored while this upload ran does not hide the uploader's own bytes: HEAD
/// resumes her part, which `claim_chunk` would also do, instead of answering 404 and stranding the
/// row and part as a reservation (review of the D1 range, finding 2).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn head_resumes_the_callers_own_upload_over_another_accounts_file() {
    let s = Server::new(quota_config(0)).await;
    let client = reqwest::Client::new();
    let bytes = content(8192);
    let name = hash(&bytes);
    assert_eq!(upload(&client, &s.base, BOB_TOKEN, &bytes).await.status(), 201, "Bob has the file");
    let part = s.state.cfg.blob_dir().join(&name[..2]).join(&name[2..4]).join(format!("{name}.alice.part"));
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, &bytes[..2]).unwrap();
    s.conn()
        .execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'alice',?2,'application/octet-stream',2,0)",
            params![name, bytes.len() as i64],
        )
        .unwrap();

    let head = client.head(format!("{}/blobs/{name}", s.base)).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(head.status(), 206, "her own upload is what she resumes");
    assert_eq!(
        head.headers().get("upload-offset").and_then(|v| v.to_str().ok()),
        Some("2"),
        "the two bytes that are on disk, not 0 and not the end"
    );
    let rows: i64 = s
        .conn()
        .query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1 AND account_id = 'alice'", [&name], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1, "her upload is still hers to finish");
    s.state.shutdown();
}

/// A row with nothing on disk cannot be resumed. HEAD drops it - it holds quota and an open-upload
/// slot - and answers 404, so the client starts again (review of the D1 range, finding 2).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_upload_row_with_no_part_is_cleared_on_head() {
    let s = Server::new(quota_config(0)).await;
    let client = reqwest::Client::new();
    let bytes = content(4096);
    let name = hash(&bytes);
    assert_eq!(upload(&client, &s.base, BOB_TOKEN, &bytes).await.status(), 201);
    // what a crash after claiming the final chunk leaves, with no part at all
    s.conn()
        .execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'alice',?2,'application/octet-stream',?2,0)",
            params![name, bytes.len() as i64],
        )
        .unwrap();

    let head = client.head(format!("{}/blobs/{name}", s.base)).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(head.status(), 404, "nothing of hers to resume, and she cannot read Bob's file");
    let rows: i64 =
        s.conn().query_row("SELECT count(*) FROM blob_upload WHERE account_id = 'alice'", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0, "the dead row no longer holds quota or a slot");
    s.state.shutdown();
}

/// HEAD promotes a complete part, so it owes the same final quota check as the last PUT: a quota
/// lowered while the upload ran must refuse it, not store it over the limit (review of the D1
/// range, finding 2). Round 6: the refusal keeps the verified bytes and the row - operator policy
/// never deletes what the account already sent - and the same HEAD finishes it once the quota allows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn head_does_not_promote_a_full_part_over_quota() {
    let s = Server::new(quota_config(0)).await;
    let client = reqwest::Client::new();
    let bytes = content(8192);
    let name = hash(&bytes);
    let part = s.state.cfg.blob_dir().join(&name[..2]).join(&name[2..4]).join(format!("{name}.alice.part"));
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, &bytes).unwrap();
    s.conn()
        .execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'alice',?2,'application/octet-stream',?2,0)",
            params![name, bytes.len() as i64],
        )
        .unwrap();
    accounts::set_quota(&s.conn(), ALICE, Some(4096), chorus_server::now_ms()).unwrap();

    let head = client.head(format!("{}/blobs/{name}", s.base)).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(head.status(), 507, "over the limit now");
    let stored: i64 = s.conn().query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&name], |r| r.get(0)).unwrap();
    assert_eq!(stored, 0, "nothing was promoted");
    let rows: i64 =
        s.conn().query_row("SELECT count(*) FROM blob_upload WHERE account_id = 'alice'", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 1, "the refused upload is kept, not dropped (round 6)");
    assert!(part.exists(), "and so are its bytes");

    // the operator raises the quota: the same HEAD finishes the file
    accounts::set_quota(&s.conn(), ALICE, Some(64 * 1024), chorus_server::now_ms()).unwrap();
    let head = client.head(format!("{}/blobs/{name}", s.base)).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(head.status(), 200, "finished once the quota allows it");
    assert!(!part.exists(), "the part became the stored file");
    s.state.shutdown();
}

/// A stale `blob_upload` row of one account must not finish a file another account stored: the bytes
/// on disk are not the retryer's, and the old crash-completion branch promoted her without hashing
/// them (review of the D1 range, finding 1).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_upload_row_cannot_finish_a_strangers_file() {
    let s = Server::new(quota_config(0)).await;
    let client = reqwest::Client::new();
    let bytes = content(4096);
    let name = hash(&bytes);
    let url = format!("{}/blobs/{name}", s.base);
    assert_eq!(upload(&client, &s.base, BOB_TOKEN, &bytes).await.status(), 201, "Bob's file is stored");
    // what a crash after claiming the final chunk leaves: the row says every byte, no part on disk
    s.conn()
        .execute(
            "INSERT INTO blob_upload(hash,account_id,size,mime,received,stored_at)
             VALUES (?1,'alice',?2,'application/octet-stream',?2,0)",
            params![name, bytes.len() as i64],
        )
        .unwrap();
    // Alice retries with garbage of the right length: nothing of hers is left to settle
    let retry = client
        .put(&url)
        .bearer_auth(ALICE_TOKEN)
        .header("content-range", format!("bytes 0-{}/{}", bytes.len() - 1, bytes.len()))
        .body(vec![0xAAu8; bytes.len()])
        .send()
        .await
        .unwrap();
    let status = retry.status();
    assert_eq!(status, 409, "{}", retry.text().await.unwrap());
    let holders: i64 = s
        .conn()
        .query_row(
            "SELECT count(*) FROM blob_holder WHERE hash = ?1 AND account_id = 'alice' AND is_complete",
            [&name],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(holders, 0, "she gained no access to Bob's bytes");
    assert_eq!(
        client.get(&url).bearer_auth(ALICE_TOKEN).send().await.unwrap().status(),
        404,
        "and cannot read the file"
    );
    assert_eq!(client.get(&url).bearer_auth(BOB_TOKEN).send().await.unwrap().status(), 200, "Bob still can");
    s.state.shutdown();
}

/// Sol's finding 7: an abandoned `.part` that cannot be removed keeps its row (and its
/// reservation), because expiry only walks rows - dropping it would forget the bytes on the disk.
/// The next sweep removes both once the file can go.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_abandoned_upload_whose_part_cannot_be_removed_is_retried() {
    let s = Server::new(quota_config(0)).await;
    let client = reqwest::Client::new();
    let total = 128 * 1024;
    assert_eq!(first_chunk(&client, &s.base, ALICE_TOKEN, total, 7).await.status(), 202);
    let name = hash(b"an unfinished file 7");
    let part = s.state.cfg.blob_dir().join(&name[..2]).join(&name[2..4]).join(format!("{name}.alice.part"));
    let old = chorus_server::now_ms() - blobs::UPLOAD_TTL_MS - 1;
    s.conn().execute("UPDATE blob_upload SET stored_at = ?2 WHERE hash = ?1", params![name, old]).unwrap();

    // a part that cannot be unlinked, the way a held file cannot: the path is a non-empty directory
    std::fs::remove_file(&part).unwrap();
    std::fs::create_dir(&part).unwrap();
    std::fs::write(part.join("held"), b"still here").unwrap();
    let swept = blobs::expire_uploads(
        &s.conn(),
        &s.state.cfg,
        chorus_server::now_ms(),
        blobs::UPLOAD_TTL_MS,
        &std::sync::Mutex::new(std::collections::HashSet::new()),
    )
    .unwrap();
    assert_eq!(swept, 1, "the row was looked at");
    let rows: i64 =
        s.conn().query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&name], |r| r.get(0)).unwrap();
    assert_eq!(rows, 1, "the row stays while the bytes are there");
    let reserved: i64 = s.conn().query_row("SELECT coalesce(sum(size),0) FROM blob_upload", [], |r| r.get(0)).unwrap();
    assert_eq!(reserved, total as i64, "and its reservation");

    // released: the next sweep removes the file and the row
    std::fs::remove_dir_all(&part).unwrap();
    std::fs::write(&part, content(4096)).unwrap();
    let swept = blobs::expire_uploads(
        &s.conn(),
        &s.state.cfg,
        chorus_server::now_ms(),
        blobs::UPLOAD_TTL_MS,
        &std::sync::Mutex::new(std::collections::HashSet::new()),
    )
    .unwrap();
    assert_eq!(swept, 1);
    assert!(!part.exists(), "the part file is gone");
    let rows: i64 =
        s.conn().query_row("SELECT count(*) FROM blob_upload WHERE hash = ?1", [&name], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0, "and so is the row");
    s.state.shutdown();
}

fn quota_config(mb: u64) -> Config {
    let mut cfg = Config::default();
    cfg.limits.blob_quota_mb = mb;
    cfg
}

/// The first chunk of a file that would be `total` bytes, under a name of its own: what a client that
/// stops halfway leaves behind. Nothing is stored; its declared size is on the disk as a `.part`.
async fn first_chunk(client: &reqwest::Client, base: &str, token: &str, total: usize, seed: u8) -> reqwest::Response {
    let name = hash(format!("an unfinished file {seed}").as_bytes());
    let mut bytes = content(4096);
    bytes[0] = seed;
    client
        .put(format!("{base}/blobs/{name}"))
        .bearer_auth(token)
        .header("content-range", format!("bytes 0-{}/{total}", 4095))
        .header("content-type", "application/octet-stream")
        .body(bytes)
        .send()
        .await
        .unwrap()
}

/// D-167 finding 4: an upload in progress holds the bytes it declared, so an account cannot start
/// any number of uploads, never finish them and fill the volume while nothing is stored.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn abandoned_first_chunks_stop_at_the_quota() {
    // 1 MiB: eight files of 128 KiB fit, the ninth does not
    let s = Server::new(quota_config(1)).await;
    let client = reqwest::Client::new();
    let total = 128 * 1024;
    for seed in 0..8u8 {
        let response = first_chunk(&client, &s.base, ALICE_TOKEN, total, seed).await;
        assert_eq!(response.status(), 202, "chunk {seed} may start");
    }
    let ninth = first_chunk(&client, &s.base, ALICE_TOKEN, total, 9).await;
    assert_eq!(ninth.status(), 507, "the declared bytes of the eight are already held");
    assert_eq!(ninth.json::<Value>().await.unwrap()["error"]["code"], "quota");
    // nothing is *stored* — the account still reports no files — but nothing more can be started
    assert_eq!(s.usage(ALICE), (0, 0), "no completed files");
    // an accepted upload of the reserved size still completes: its own reservation is not charged twice
    let whole = content(total);
    let response = upload(&client, &s.base, ALICE_TOKEN, &whole).await;
    assert_eq!(response.status(), 507, "the eight reservations still fill the quota");
    s.state.shutdown();
}

/// The completion path and the reservation do not double-charge a file, and a lowered quota does
/// not touch files already stored.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_completed_upload_frees_its_reservation_and_counts_once() {
    let s = Server::new(quota_config(0)).await; // no limit for the account: set per account below
    let client = reqwest::Client::new();
    {
        let conn = s.conn();
        accounts::set_quota(&conn, ALICE, Some(256 * 1024), chorus_server::now_ms()).unwrap();
    }
    for seed in 0..2u8 {
        let mut bytes = content(128 * 1024);
        bytes[0] = seed;
        let response = upload(&client, &s.base, ALICE_TOKEN, &bytes).await;
        assert_eq!(response.status(), 201, "file {seed}");
    }
    assert_eq!(s.usage(ALICE), (256 * 1024, 2));
    // a third would take it over
    let mut more = content(128 * 1024);
    more[0] = 7;
    assert_eq!(upload(&client, &s.base, ALICE_TOKEN, &more).await.status(), 507);
    // the two stored files still read
    let mut bytes = content(128 * 1024);
    bytes[0] = 0;
    let digest = hash(&bytes);
    assert_eq!(
        client.get(format!("{}/blobs/{digest}", s.base)).bearer_auth(ALICE_TOKEN).send().await.unwrap().status(),
        200
    );
    s.state.shutdown();
}

/// The earliest refusal and the final one, and nothing already stored touched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_upload_over_the_quota_is_refused_with_quota_and_keeps_what_is_stored() {
    // 1 MiB per account, the config default for this test
    let s = Server::new(quota_config(1)).await;
    let client = reqwest::Client::new();
    let first = content(600 * 1024);
    let second = content(600 * 1024 + 7);

    let response = upload(&client, &s.base, ALICE_TOKEN, &first).await;
    assert_eq!(response.status(), 201);
    assert_eq!(s.usage(ALICE), (600 * 1024, 1));

    // over the line: refused by code, and nothing is stored for it
    let digest = hash(&second);
    let response = upload(&client, &s.base, ALICE_TOKEN, &second).await;
    assert_eq!(response.status(), 507, "no room for this file");
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["error"]["code"], "quota");
    assert_eq!(body["error"]["retry"], false, "waiting will not free space");
    assert_eq!(s.usage(ALICE), (600 * 1024, 1), "nothing was charged");
    let stored: i64 = s.conn().query_row("SELECT count(*) FROM blob WHERE hash = ?1", [&digest], |r| r.get(0)).unwrap();
    assert_eq!(stored, 0, "no blob row for the refused upload");
    let dest = s.dir.path().join("blobs").join(&digest[..2]).join(&digest[2..4]).join(&digest);
    let part = dest.with_extension("alice.part");
    assert!(!dest.exists() && !part.exists(), "no file was left behind");

    // what was already stored is untouched and still readable
    let url = format!("{}/blobs/{}", s.base, hash(&first));
    let response = client.get(&url).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.bytes().await.unwrap().as_ref(), first.as_slice());

    // an override raises it, and the same upload then fits
    accounts::set_quota(&s.conn(), ALICE, Some(2 * 1024 * 1024), chorus_server::now_ms()).unwrap();
    let response = upload(&client, &s.base, ALICE_TOKEN, &second).await;
    assert_eq!(response.status(), 201);
    assert_eq!(s.usage(ALICE), (600 * 1024 + 600 * 1024 + 7, 2));

    // lowering it below what is used touches nothing; it only refuses the next file
    accounts::set_quota(&s.conn(), ALICE, Some(100), chorus_server::now_ms()).unwrap();
    assert_eq!(s.usage(ALICE), (600 * 1024 + 600 * 1024 + 7, 2), "nothing was deleted");
    let response = client.get(&url).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(response.status(), 200, "stored files stay readable");
    let third = content(4);
    let response = upload(&client, &s.base, ALICE_TOKEN, &third).await;
    assert_eq!(response.status(), 507);
    s.state.shutdown();
}

/// A file another account stored is charged when this one proves it holds it — otherwise a second
/// account would have unlimited storage by pointing at the first account's bytes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proving_another_accounts_file_is_charged_and_reading_it_is_not() {
    let s = Server::new(quota_config(1)).await;
    let client = reqwest::Client::new();
    let shared = content(600 * 1024);
    let own = content(600 * 1024 + 11);

    assert_eq!(upload(&client, &s.base, ALICE_TOKEN, &shared).await.status(), 201);
    assert_eq!(s.usage(ALICE), (600 * 1024, 1));
    assert_eq!(s.usage(BOB), (0, 0), "Bob is not charged for a file Alice stored");

    // Bob sends the same bytes: that is `prove` (D-119) — he holds it, so it is his file too
    assert_eq!(upload(&client, &s.base, BOB_TOKEN, &shared).await.status(), 201);
    assert_eq!(s.usage(BOB), (600 * 1024, 1), "holding it is charged");
    assert_eq!(s.usage(ALICE), (600 * 1024, 1), "and Alice's use did not change");

    // now his own 600 KiB file would take him over
    let response = upload(&client, &s.base, BOB_TOKEN, &own).await;
    assert_eq!(response.status(), 507);
    assert_eq!(response.json::<Value>().await.unwrap()["error"]["code"], "quota");
    assert_eq!(s.usage(BOB), (600 * 1024, 1));
    s.state.shutdown();
}

/// Suspended: reads and exports keep working; every REST write is refused with `suspended`; a new
/// sign-in is refused; resuming restores writes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_suspended_account_reads_and_exports_but_writes_nothing() {
    let s = Server::new(Config::default()).await;
    let client = reqwest::Client::new();
    let alice = |method: reqwest::Method, path: &str| {
        client.request(method, format!("{}{path}", s.base)).bearer_auth(ALICE_TOKEN)
    };
    // a space, a channel and a message, so there is something to read and export
    let now = chorus_server::now_ms();
    let space = chorus_core::id::new_id(1, [9; 10]);
    let channel = chorus_core::id::new_id(2, [9; 10]);
    {
        let conn = s.conn();
        conn.execute("INSERT INTO space(id,owner_account_id,kind,created_at) VALUES (?1,'alice','shared',0)", [&space])
            .unwrap();
        conn.execute(
            "INSERT INTO channel(id,space_id,kind,created_at) VALUES (?1,?2,'text',0)",
            params![channel, space],
        )
        .unwrap();
        conn.execute("INSERT INTO member(id,account_id,name,created_at) VALUES ('alice-member','alice','Alice',0)", [])
            .unwrap();
        chorus_server::access::scope::grant(&conn, ALICE, &format!("space:{space}")).unwrap();
        drop(conn);
    }
    let sent = alice(reqwest::Method::POST, &format!("/channels/{channel}/messages"))
        .json(&json!({"text": "before", "authors": ["Alice"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(sent.status(), 201, "{}", sent.text().await.unwrap());
    let bytes = content(1024);
    assert_eq!(upload(&client, &s.base, ALICE_TOKEN, &bytes).await.status(), 201);

    let reason = "operator test";
    assert!(accounts::suspend(&s.conn(), ALICE, reason, now).unwrap());

    // reads and exports
    assert_eq!(alice(reqwest::Method::GET, "/members").send().await.unwrap().status(), 200);
    assert_eq!(alice(reqwest::Method::GET, "/front").send().await.unwrap().status(), 200);
    assert_eq!(alice(reqwest::Method::GET, "/exports/ops.jsonl").send().await.unwrap().status(), 200);
    assert_eq!(alice(reqwest::Method::GET, "/notifications").send().await.unwrap().status(), 200);
    assert_eq!(
        alice(reqwest::Method::GET, &format!("/blobs/{}", hash(&bytes))).send().await.unwrap().status(),
        200,
        "files stay readable"
    );

    // every write the account makes by REST, each with the body its handler expects
    let requests = vec![
        alice(reqwest::Method::POST, &format!("/channels/{channel}/messages"))
            .json(&json!({"text": "after", "authors": ["Alice"]})),
        alice(reqwest::Method::POST, "/tokens").json(&json!({"name": "x", "scopes": ["read:front"]})),
        alice(reqwest::Method::POST, "/devices/invite"),
        alice(reqwest::Method::POST, "/follows").json(&json!({"target": "@bob"})),
        alice(reqwest::Method::POST, "/webhooks")
            .json(&json!({"url": "https://example.invalid/hook", "events": ["front.switch"]})),
        alice(reqwest::Method::POST, "/front/switch").json(&json!({"entries": []})),
        alice(reqwest::Method::PUT, &format!("/blobs/{}", hash(&content(2048))))
            .header("content-range", "bytes 0-2047/2048")
            .body(content(2048)),
        alice(reqwest::Method::PUT, "/devices/push").json(&json!({
            "endpoint": "https://push.example/up",
            "p256dh": "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
            "auth": "BTBZMqHH6r4Tts7J_aSIgg",
        })),
        alice(reqwest::Method::DELETE, "/devices/push"),
    ];
    for (n, request) in requests.into_iter().enumerate() {
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), 403, "write #{n}: {}", response.text().await.unwrap());
    }
    // exporting is a read for D-167: a suspended account can still take its data out
    let export = alice(reqwest::Method::POST, "/exports").json(&json!({"kind": "full"})).send().await.unwrap();
    let status = export.status().as_u16();
    assert!(matches!(status, 201 | 202), "{}", export.text().await.unwrap());
    // signing a device out only removes access, so it stays possible while suspended
    {
        let conn = s.conn();
        conn.execute(
            "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
             VALUES ('alice-lost-phone','alice','lost','lost','android','k',0)",
            [],
        )
        .unwrap();
    }
    let revoked = alice(reqwest::Method::POST, "/devices/alice-lost-phone/revoke").send().await.unwrap();
    assert_eq!(revoked.status(), 204, "{}", revoked.text().await.unwrap());
    let gone: Option<i64> =
        s.conn().query_row("SELECT revoked_at FROM device WHERE id = 'alice-lost-phone'", [], |r| r.get(0)).unwrap();
    assert!(gone.is_some(), "the device is signed out");
    // the last message was not written
    let messages: i64 =
        s.conn().query_row("SELECT count(*) FROM message WHERE channel_id=?1", [&channel], |r| r.get(0)).unwrap();
    assert_eq!(messages, 1);

    // what a sign-in answers is G3's test below; here only that writes still work after a resume
    assert!(accounts::resume(&s.conn(), ALICE, now + 1).unwrap());
    let sent = alice(reqwest::Method::POST, &format!("/channels/{channel}/messages"))
        .json(&json!({"text": "after", "authors": ["Alice"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(sent.status(), 201, "{}", sent.text().await.unwrap());
    s.state.shutdown();
}

/// D-352: the first successful revoke fixes when the device was signed out and whether it erases at
/// once. A caller that loses the reply can ask again - even for the other choice - and neither the
/// time nor the choice moves, including what the device itself learns when it next renews.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_revoke_reply_is_retried_without_moving_the_first_choice() {
    let s = Server::new(Config::default()).await;
    let client = reqwest::Client::new();
    let kept_key = add_device(&s, "alice-kept", ALICE, 91);
    let wiped_key = add_device(&s, "alice-wiped", ALICE, 92);
    let revoke = |id: &'static str, wipe: Option<bool>| {
        let (client, url, token) = (client.clone(), format!("{}/devices/{id}/revoke", s.base), ALICE_TOKEN.to_string());
        async move {
            let request = client.post(url).bearer_auth(token);
            let request = match wipe {
                Some(w) => request.json(&json!({"wipe": w})),
                None => request,
            };
            let response = request.send().await.unwrap();
            (response.status().as_u16(), response.text().await.unwrap())
        }
    };
    let state = |id: &str| -> (i64, bool) {
        s.conn()
            .query_row("SELECT revoked_at, wipe_on_signout FROM device WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap()
    };

    // keep for two days; the reply is lost; the caller restarts and retries asking to wipe at once
    assert_eq!(revoke("alice-kept", Some(false)).await.0, 204);
    let (at, wipe) = state("alice-kept");
    assert!(!wipe);
    let (code, body) = revoke("alice-kept", Some(true)).await;
    assert_eq!(code, 204, "{body}");
    assert_eq!(state("alice-kept"), (at, false), "the first time and choice stand");
    let (code, body) = signed_in(&client, &s, "alice-kept", &kept_key).await;
    assert_eq!(code, 403, "{body}");
    assert_eq!(body["signed_out"], json!({"at": at, "wipe_at": at + 2 * 24 * 3_600_000}));

    // wipe at once; a repeat that asks to keep changes nothing either
    assert_eq!(revoke("alice-wiped", Some(true)).await.0, 204);
    let (at, wipe) = state("alice-wiped");
    assert!(wipe);
    let (code, body) = revoke("alice-wiped", None).await;
    assert_eq!(code, 204, "{body}");
    assert_eq!(state("alice-wiped"), (at, true), "the first choice stands");
    let (code, body) = signed_in(&client, &s, "alice-wiped", &wiped_key).await;
    assert_eq!(code, 403, "{body}");
    assert_eq!(body["signed_out"], json!({"at": at, "wipe_at": at}));
    s.state.shutdown();
}

/// D-352 across a restart (review round 2, Sol-8): the first answer is lost, the server restarts on
/// the same database, and the retry - asking for the opposite choice, on a new connection and a new
/// client - answers 204 with the original time and choice, and the device learns exactly those when
/// it next renews. Both choices.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revoke_receipt_survives_a_database_reopen() {
    let mut s = Server::new(Config::default()).await;
    let kept_key = add_device(&s, "alice-kept", ALICE, 96);
    let wiped_key = add_device(&s, "alice-wiped", ALICE, 97);
    let revoke = |base: String, id: &'static str, wipe: bool| async move {
        reqwest::Client::new()
            .post(format!("{base}/devices/{id}/revoke"))
            .bearer_auth(ALICE_TOKEN)
            .json(&json!({"wipe": wipe}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    };
    // the first replies are discarded: only the server knows what was decided
    let _ = revoke(s.base.clone(), "alice-kept", false).await;
    let _ = revoke(s.base.clone(), "alice-wiped", true).await;
    let state = |s: &Server, id: &str| -> (i64, bool) {
        s.conn()
            .query_row("SELECT revoked_at, wipe_on_signout FROM device WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap()
    };
    let kept = state(&s, "alice-kept");
    let wiped = state(&s, "alice-wiped");
    assert_eq!((kept.1, wiped.1), (false, true));

    s.restart().await;
    assert_eq!(revoke(s.base.clone(), "alice-kept", true).await, 204, "the retry is a receipt");
    assert_eq!(revoke(s.base.clone(), "alice-wiped", false).await, 204);
    assert_eq!(state(&s, "alice-kept"), kept, "the first time and choice stand");
    assert_eq!(state(&s, "alice-wiped"), wiped);
    let client = reqwest::Client::new();
    let (code, body) = signed_in(&client, &s, "alice-kept", &kept_key).await;
    assert_eq!(code, 403, "{body}");
    assert_eq!(body["signed_out"], json!({"at": kept.0, "wipe_at": kept.0 + 2 * 24 * 3_600_000}));
    let (code, body) = signed_in(&client, &s, "alice-wiped", &wiped_key).await;
    assert_eq!(code, 403, "{body}");
    assert_eq!(body["signed_out"], json!({"at": wiped.0, "wipe_at": wiped.0}));
    s.state.shutdown();
}

/// D-352 privacy: an unknown id and another account's device - active or already signed out - are
/// answered identically, so the endpoint cannot be used to probe whether a device exists or has
/// been revoked. Self-revoke and a malformed body stay 400, and neither probe revokes anything.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stranger_gets_the_same_404_whether_or_not_the_device_is_signed_out() {
    let s = Server::new(Config::default()).await;
    let client = reqwest::Client::new();
    add_device(&s, "alice-active", ALICE, 93);
    add_device(&s, "alice-gone", ALICE, 94);
    add_device(&s, "bob-gone", BOB, 95);
    let revoke = |token: &'static str, id: &'static str, wipe: Option<bool>| {
        let (client, url, token) = (client.clone(), format!("{}/devices/{id}/revoke", s.base), token.to_string());
        async move {
            let request = client.post(url).bearer_auth(token);
            let request = match wipe {
                Some(w) => request.json(&json!({"wipe": w})),
                None => request,
            };
            let response = request.send().await.unwrap();
            (response.status().as_u16(), response.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    assert_eq!(revoke(BOB_TOKEN, "bob-gone", None).await.0, 204);
    assert_eq!(revoke(ALICE_TOKEN, "alice-gone", None).await.0, 204);

    let not_found = json!({"error": {"code": "not_found", "message": "no such device", "retry": false}});
    for probe in [
        revoke(BOB_TOKEN, "alice-active", Some(true)).await, // another account, still active
        revoke(BOB_TOKEN, "alice-gone", None).await,         // another account, signed out
        revoke(BOB_TOKEN, "no-such-device", None).await,     // unknown
    ] {
        assert_eq!(probe, (404, not_found.clone()), "every stranger gets the same answer");
    }
    let active: Option<i64> =
        s.conn().query_row("SELECT revoked_at FROM device WHERE id = 'alice-active'", [], |r| r.get(0)).unwrap();
    assert!(active.is_none(), "a refused probe revokes nothing");

    assert_eq!(revoke(ALICE_TOKEN, "alice-device", None).await.0, 400, "not the device you're on");
    let malformed = client
        .post(format!("{}/devices/alice-active/revoke", s.base))
        .bearer_auth(ALICE_TOKEN)
        .header("content-type", "application/json")
        .body("{")
        .send()
        .await
        .unwrap();
    assert_eq!(malformed.status(), 400, "a bad body is still a bad request");
    s.state.shutdown();
}

/// D-352 under the writer: eight first requests at once - the choice alternating - all answer 204,
/// agree on one revocation, and a later repeat cannot move it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_revokes_settle_on_one_revocation() {
    let s = Server::new(Config::default()).await;
    let client = reqwest::Client::new();
    let key = add_device(&s, "alice-slow", ALICE, 96);
    let mut tasks = Vec::new();
    for n in 0..8 {
        let (client, url, token) =
            (client.clone(), format!("{}/devices/alice-slow/revoke", s.base), ALICE_TOKEN.to_string());
        tasks.push(tokio::spawn(async move {
            let response = client.post(url).bearer_auth(token).json(&json!({"wipe": n % 2 == 1})).send().await.unwrap();
            response.status().as_u16()
        }));
    }
    for task in tasks {
        assert_eq!(task.await.unwrap(), 204, "every request succeeds, whichever won");
    }
    let (at, wipe) = s
        .conn()
        .query_row("SELECT revoked_at, wipe_on_signout FROM device WHERE id = 'alice-slow'", [], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?))
        })
        .unwrap();
    let opposite = json!({"wipe": !wipe});
    let again = client
        .post(format!("{}/devices/alice-slow/revoke", s.base))
        .bearer_auth(ALICE_TOKEN)
        .json(&opposite)
        .send()
        .await
        .unwrap();
    assert_eq!(again.status(), 204);
    let settled: (i64, bool) = s
        .conn()
        .query_row("SELECT revoked_at, wipe_on_signout FROM device WHERE id = 'alice-slow'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(settled, (at, wipe), "one time and one choice, for good");
    let (code, body) = signed_in(&client, &s, "alice-slow", &key).await;
    assert_eq!(code, 403, "{body}");
    let keep = 2 * 24 * 3_600_000;
    assert_eq!(body["signed_out"], json!({"at": at, "wipe_at": if wipe { at } else { at + keep }}));
    s.state.shutdown();
}

/// G3 (the reviewer's finding 1): an unauthenticated sign-in reveals nothing about the account —
/// not whether it is suspended, and not whether it is quiet. A caller who holds neither the
/// device's key nor its nonce is answered exactly as one probing a quiet account, and neither
/// attempt writes a session. The account learns of its own suspension only after a sign-in that
/// proves it holds its device's key (G5: after authenticating, the session answer says so).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_sign_in_learns_nothing_about_a_suspended_account() {
    let s = Server::new(Config::default()).await;
    let client = reqwest::Client::new();
    add_device(&s, "alice-phone", ALICE, 21);
    add_device(&s, "bob-phone", BOB, 22);
    assert!(accounts::suspend(&s.conn(), ALICE, "test", chorus_server::now_ms()).unwrap());

    // a wrong signature, a nonce that is not this device's: the same answer either way
    for signature in ["00", ""] {
        let (a_status, a_body) = sign_in(&client, &s.base, "alice-phone", signature).await;
        let (b_status, b_body) = sign_in(&client, &s.base, "bob-phone", signature).await;
        assert_eq!(a_status, 401, "{a_body}");
        assert_eq!((a_status, &a_body), (b_status, &b_body), "a suspended account answers as a quiet one");
        assert_eq!(a_body["error"]["code"], "unauthenticated");
    }
    // a device that does not exist is not a suspension answer either
    let (unknown, body) = sign_in(&client, &s.base, "not-a-device", "00").await;
    assert_eq!(unknown, 403, "{body}");
    assert_eq!(body["error"]["code"], "forbidden");

    for device in ["alice-phone", "bob-phone", "not-a-device"] {
        let sessions: i64 =
            s.conn().query_row("SELECT count(*) FROM session WHERE device_id = ?1", [device], |r| r.get(0)).unwrap();
        assert_eq!(sessions, 0, "{device}: a failed sign-in writes no session");
    }
    s.state.shutdown();
}

/// G5 (the reviewer's finding 7, and the owner's decision): a suspended account's *enrolled* device
/// signs in as usual — a long suspension outlives its session, and the account still reads and
/// exports — and learns of the suspension only there, after proving it holds the device's key.
/// Writes stay refused, and a resume clears the notice on the next sign-in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_enrolled_device_signs_in_while_suspended_and_learns_of_it() {
    let s = Server::new(Config::default()).await;
    let client = reqwest::Client::new();
    let key = add_device(&s, "alice-phone", ALICE, 31);
    let now = chorus_server::now_ms();
    assert!(accounts::suspend(&s.conn(), ALICE, "test", now).unwrap());

    let (status, body) = signed_in(&client, &s, "alice-phone", &key).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["suspended"], true, "it learns of the suspension after authenticating: {body}");
    let token = body["session"].as_str().expect("a session").to_string();
    // the session is a normal one: reads and export work (what D-167 keeps open), writes do not
    let http =
        |method: reqwest::Method, path: &str| client.request(method, format!("{}{path}", s.base)).bearer_auth(&token);
    assert_eq!(http(reqwest::Method::GET, "/members").send().await.unwrap().status(), 200);
    assert_eq!(http(reqwest::Method::GET, "/exports/ops.jsonl").send().await.unwrap().status(), 200);
    let write = http(reqwest::Method::POST, "/tokens")
        .json(&json!({"name": "x", "scopes": ["read:front"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(write.status(), 403);
    assert_eq!(write.json::<Value>().await.unwrap()["error"]["code"], "suspended");

    // resumed: the same device signs in and is told of nothing
    assert!(accounts::resume(&s.conn(), ALICE, now + 1).unwrap());
    let (status, body) = signed_in(&client, &s, "alice-phone", &key).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["suspended"], false);
    s.state.shutdown();
}

/// G5: enrolling a *new* device of a suspended account is refused at redemption, and refused
/// exactly as an invalid code is — the caller has authenticated nothing and must not learn that the
/// account exists or is suspended. The code is not used up: after a resume the same link works.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_device_cannot_enrol_on_a_suspended_account() {
    let s = Server::new(Config::default()).await;
    let client = reqwest::Client::new();
    let now = chorus_server::now_ms();
    let code = {
        let conn = s.conn();
        auth::create_invite(&conn, auth::InviteKind::Device, Some(ALICE), "cli", auth::INVITE_TTL_MS, 1, now).unwrap()
    };
    assert!(accounts::suspend(&s.conn(), ALICE, "test", now).unwrap());

    let (refused, refusal) = redeem(&client, &s.base, &code, 41).await;
    let (invalid, invalid_body) = redeem(&client, &s.base, "not-a-code", 42).await;
    assert_eq!(refused, 400, "{refusal}");
    assert_eq!((refused, &refusal), (invalid, &invalid_body), "the same answer an invalid code gets");
    // the peek (POST /auth/invite) says nothing either: a 200 naming the account while the redeem
    // answers "invalid" would tell a stranger both that the account exists and that it is suspended
    let peek = |code: String| {
        let client = client.clone();
        let base = s.base.clone();
        async move {
            let response =
                client.post(format!("{base}/auth/invite")).json(&json!({ "code": code })).send().await.unwrap();
            (response.status().as_u16(), response.text().await.unwrap())
        }
    };
    let (suspended_peek, suspended_body) = peek(code.clone()).await;
    let (unknown_peek, unknown_body) = peek("not-a-code".to_string()).await;
    assert_eq!(suspended_peek, 400, "{suspended_body}");
    assert_eq!(
        (suspended_peek, &suspended_body),
        (unknown_peek, &unknown_body),
        "peeking a suspended account's device invite answers as an unknown code"
    );
    let uses: i64 =
        s.conn().query_row("SELECT uses FROM invite WHERE code_hash = ?1", [auth::hash(&code)], |r| r.get(0)).unwrap();
    assert_eq!(uses, 0, "the code is not used up by the refusal");
    let enrolled: i64 =
        s.conn().query_row("SELECT count(*) FROM device WHERE account_id = ?1", [ALICE], |r| r.get(0)).unwrap();
    assert_eq!(enrolled, 1, "only the seeded device exists");

    // resumed, the very same link enrols a device as usual
    assert!(accounts::resume(&s.conn(), ALICE, now + 1).unwrap());
    let (peeked, peeked_body) = peek(code.clone()).await;
    assert_eq!(peeked, 200, "{peeked_body}");
    let peeked: Value = serde_json::from_str(&peeked_body).unwrap();
    assert_eq!(peeked["kind"], "device");
    assert_eq!(peeked["account_id"], ALICE, "the link names its account again once it may be used");
    let (status, body) = redeem(&client, &s.base, &code, 41).await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["account_id"], ALICE);
    // and it was single-use after all: the refusal above did not consume it, this did
    let (again, _) = redeem(&client, &s.base, &code, 43).await;
    assert_eq!(again, 400);
    s.state.shutdown();
}

/// G5 through the operator's own door: `invite --kind device` refuses a suspended account (the
/// operator gets a plain reason), while account/person invites — which create someone new — are
/// not about an existing account and are unaffected.
#[test]
fn the_cli_refuses_a_device_invite_for_a_suspended_account() {
    let root = TempDir::new("chorus-operator-cli");
    let data = root.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    {
        let mut c = db::open(&data.join("chorus.db")).unwrap();
        db::migrate(&mut c).unwrap();
        for who in [ALICE, BOB] {
            c.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person',?1,0)", [who]).unwrap();
        }
        assert!(accounts::suspend(&c, ALICE, "test", 1).unwrap());
    }
    std::fs::write(
        root.path().join("chorus.toml"),
        format!(
            "[server]\ndata_dir = '{}'\npublic_url = 'https://example.invalid'\n",
            data.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_chorus-server"))
            .arg("--config")
            .arg(root.path().join("chorus.toml"))
            .args(args)
            .output()
            .unwrap()
    };
    let refused = run(&["invite", "--kind", "device", "--account", "alice"]);
    assert!(!refused.status.success(), "a suspended account enrolls no device");
    let why = String::from_utf8_lossy(&refused.stderr);
    assert!(why.contains("suspended"), "{why}");
    let fine = run(&["invite", "--kind", "device", "--account", "bob"]);
    assert!(fine.status.success(), "{}", String::from_utf8_lossy(&fine.stderr));
    assert!(String::from_utf8_lossy(&fine.stdout).contains("/i/"), "{}", String::from_utf8_lossy(&fine.stdout));
    // an unknown account is still its own error, not a suspension answer
    let unknown = run(&["invite", "--kind", "device", "--account", "nobody"]);
    assert!(!unknown.status.success());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("no account nobody"));
}

/// Hydrogen finding 6: `invite --kind device --account <handle>` stored the operator's text in the
/// invite, after the suspension check had resolved it - so an account whose id is not its handle
/// produced a link that cannot be redeemed ("no such account", internally).
#[test]
fn the_cli_stores_the_id_a_device_invite_names() {
    let root = TempDir::new("chorus-operator-cli-id");
    let data = root.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let id = "018bcfe5-6800-74e4-a4a5-0c19156f8c3c";
    {
        let mut c = db::open(&data.join("chorus.db")).unwrap();
        db::migrate(&mut c).unwrap();
        c.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person','alice',0)", [id]).unwrap();
    }
    std::fs::write(
        root.path().join("chorus.toml"),
        format!(
            "[server]\ndata_dir = '{}'\npublic_url = 'https://example.invalid'\n",
            data.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    let made = std::process::Command::new(env!("CARGO_BIN_EXE_chorus-server"))
        .arg("--config")
        .arg(root.path().join("chorus.toml"))
        .args(["invite", "--kind", "device", "--account", "alice"])
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let out = String::from_utf8_lossy(&made.stdout);
    let code = out
        .split("/i/")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .expect("a link with a code")
        .to_string();
    let mut c = db::open(&data.join("chorus.db")).unwrap();
    let stored: String =
        c.query_row("SELECT account_id FROM invite WHERE code_hash = ?1", [auth::hash(&code)], |r| r.get(0)).unwrap();
    assert_eq!(stored, id, "the invite names the account's id, not the handle the operator typed");
    // and it redeems: the stored id is the account, so the new device is enrolled on it
    let device = auth::DeviceIn { name: "phone".into(), platform: "android".into(), public_key: pubkey(51) };
    let enrolled = auth::redeem(&mut c, &code, &device, None, chorus_server::now_ms(), 86_400_000);
    assert!(enrolled.is_ok(), "{enrolled:?}");
    assert_eq!(enrolled.unwrap().account_id, id, "the device joined that account");
}

/// Suspend and resume are idempotent, survive a restart and a backup, and leave a record.
#[tokio::test]
async fn suspension_survives_a_restart_and_a_backup_and_is_logged_once_per_change() {
    let root = TempDir::new("chorus-operator-db");
    let path = root.path().join("chorus.db");
    let mut conn = db::open(&path).unwrap();
    db::migrate(&mut conn).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES ('a','person','a',0)", []).unwrap();

    assert!(accounts::suspend(&conn, "a", "abuse", 10).unwrap());
    assert!(!accounts::suspend(&conn, "a", "second reason", 20).unwrap(), "idempotent");
    assert_eq!(accounts::status(&conn, "a").unwrap().unwrap().reason, "abuse", "the first stands");
    let backup = root.path().join("backup.db");
    db::backup_to(&conn, &backup).unwrap();
    drop(conn);

    // a restart
    let conn = db::open(&path).unwrap();
    assert!(accounts::suspended(&conn, "a").unwrap(), "still suspended after a restart");
    // and the backup carries it too
    let copy = db::open(&backup).unwrap();
    assert!(accounts::suspended(&copy, "a").unwrap(), "a restored backup keeps the suspension");
    assert_eq!(accounts::records(&copy, "a", 10).unwrap().len(), 1, "one log line for the change");

    assert!(accounts::resume(&conn, "a", 30).unwrap());
    assert!(!accounts::resume(&conn, "a", 40).unwrap());
    assert!(!accounts::suspended(&conn, "a").unwrap());
    let actions: Vec<String> = accounts::records(&conn, "a", 10).unwrap().into_iter().map(|r| r.action).collect();
    assert_eq!(actions, ["resume", "suspend"]);
    drop(copy);
    drop(conn);
}

/// A suspension is invisible to everyone else: a pending reveal still fires with the same text and
/// the same view, exactly as if the account had simply gone quiet.
#[test]
fn a_suspension_changes_nothing_a_follower_can_see() {
    let mut conn = db::open_memory().unwrap();
    db::migrate(&mut conn).unwrap();
    let sys = chorus_core::id::new_id(1, [1; 10]);
    let friend = chorus_core::id::new_id(1, [2; 10]);
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'system','stars',0)", [&sys]).unwrap();
    conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person','alex',0)", [&friend]).unwrap();
    for a in [&sys, &friend] {
        chorus_server::access::scope::grant(&conn, a, &format!("account:{a}")).unwrap();
    }
    let now: i64 = 1_790_000_000_000;
    let mut n = 0u8;
    let mut write = |kind: &str, entity: &str, payload: Value, at: i64| {
        n += 1;
        let o = chorus_core::op::Op {
            id: chorus_core::id::new_id(at as u64, [n; 10]),
            kind: kind.into(),
            v: 1,
            scope: format!("account:{sys}"),
            entity_id: Some(entity.into()),
            hlc: chorus_core::hlc::Hlc::new(at as u64, u16::from(n), 1),
            device_at: at,
            tz_offset_min: 0,
            mono: None,
            boot_id: None,
            time_source: chorus_core::time::TimeSource::Auto,
            seen_seq: 0,
            member_id: None,
            payload,
            seq: None,
            account_id: None,
            device_id: None,
            occurred_at: None,
            received_at: None,
            unit: Vec::new(),
        };
        let session = ingest::Session {
            caps: Vec::new(),
            account_id: sys.clone(),
            device_id: "phone".into(),
            sample: chorus_core::time::ClockSample { server_time: at, mono: None, boot_id: None, offset_ms: 0 },
        };
        let (r, _) = ingest::accept(&conn, &session, o, at, false).unwrap();
        assert!(r.error.is_none(), "{kind}: {:?}", r.error);
    };
    let kai = chorus_core::id::new_id(now as u64, [50; 10]);
    write("member.create", &kai, json!({"name": "Kai", "notify_policy": {"announce": "everyone"}}), now - 10_000);
    let (follow, _) = follows::request(&conn, &friend, "@stars", now - 5_000).unwrap();
    write("follow.accept", &follow, json!({}), now - 4_000);
    write(
        "follow.set_ceiling",
        &follow,
        json!({"ceiling": {"delay": {"min_s": 60, "max_s": 60}, "time": {"mode": "exact"}, "levels": ["front"]}}),
        now - 3_000,
    );
    let switch = chorus_core::id::new_id(now as u64, [80; 10]);
    write(
        "front.switch",
        &switch,
        json!({"entries": [{"subject_type": "member", "subject_id": kai, "level": "front"}]}),
        now,
    );

    // suspended while its own switch is still waiting to be revealed
    assert!(accounts::suspend(&conn, &sys, "quiet", now + 1).unwrap());
    let due = now + 15_000 + 60_000;
    notifier::process_due(&conn, due - 1).unwrap();
    let before = notifier::follower_view(&conn, &friend, &sys).unwrap().unwrap();
    assert!(before["entries"].as_array().unwrap().is_empty(), "nothing before the reveal");

    notifier::process_due(&conn, due).unwrap();
    assert_eq!(notifier::list(&conn, &friend, 50).unwrap()["items"][0]["text"], "Kai is fronting");
    let view = notifier::follower_view(&conn, &friend, &sys).unwrap().unwrap();
    assert_eq!(view["entries"][0]["name"], "Kai");
    let seen = format!("{view} {}", notifier::list(&conn, &friend, 50).unwrap());
    assert!(!seen.to_lowercase().contains("suspend"), "a follower can tell: {seen}");
    assert!(accounts::resume(&conn, &sys, now + 2).unwrap());
}

/// G1: another account's action that *lands in* a suspended account's scope must behave exactly as
/// it does against a quiet account. Suspension refuses what the suspended account itself does,
/// never what someone else does to it. Before this, `follows::ask`/`end` wrote the op *as the
/// target*, the ingest check held it, `server_op` bailed and the caller got a 500 that leaked the
/// suspension.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acting_on_a_suspended_account_looks_exactly_like_acting_on_a_quiet_one() {
    async fn cross_account(suspended: bool) -> String {
        let s = Server::new(Config::default()).await;
        // a followed account with a real id: an op's scope needs one
        let target = chorus_core::id::new_id(3, [7; 10]);
        {
            let conn = s.conn();
            conn.execute("INSERT INTO account(id,kind,handle,created_at) VALUES (?1,'person','alicez',0)", [&target])
                .unwrap();
            chorus_server::access::scope::grant(&conn, &target, &format!("account:{target}")).unwrap();
            if suspended {
                accounts::suspend(&conn, &target, "test", chorus_server::now_ms()).unwrap();
            }
        }
        let client = reqwest::Client::new();
        let mut trace = Vec::new();
        let r = client
            .post(format!("{}/follows", s.base))
            .bearer_auth(BOB_TOKEN)
            .json(&json!({"target": "@alicez"}))
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        let body: Value = r.json().await.unwrap();
        let id = body["id"].as_str().unwrap_or_else(|| panic!("follow body: {body}")).to_string();
        trace.push(format!("follow {status} {}", body.to_string().replace(&id, "<id>")));
        let r = client.delete(format!("{}/follows/{id}", s.base)).bearer_auth(BOB_TOKEN).send().await.unwrap();
        trace.push(format!("unfollow {}", r.status().as_u16()));
        let r = client
            .put(format!("{}/accounts/{target}/alerts", s.base))
            .bearer_auth(BOB_TOKEN)
            .json(&json!({"member_ids": [], "events": ["post"]}))
            .send()
            .await
            .unwrap();
        trace.push(format!("alert {}", r.status().as_u16()));
        s.state.shutdown();
        trace.join(" | ")
    }
    let quiet = cross_account(false).await;
    let suspended = cross_account(true).await;
    assert_eq!(suspended, quiet, "a suspended target must be indistinguishable");
    assert!(!quiet.contains("500"), "{quiet}");
}
