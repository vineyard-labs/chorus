//! Operator powers (D-167): a per-account file quota and suspension.

use chorus_server::config::Config;
use chorus_server::{accounts, app, auth, config::WebhookTargets, db, follows, ingest, notifier};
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

struct Server {
    base: String,
    state: app::AppState,
    data: std::path::PathBuf,
}

impl Server {
    async fn new(cfg: Config) -> Self {
        let data = std::env::temp_dir().join(format!("chorus-operator-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&data).unwrap();
        let mut cfg = cfg;
        cfg.server.data_dir = data.clone();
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
            ingest::grant(&conn, id, &format!("account:{id}")).unwrap();
        }
        let state = app::Shared::new(conn, cfg).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let serving = state.clone();
        tokio::spawn(async move { axum::serve(listener, app::router(serving)).await.unwrap() });
        Server { base, state, data }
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
        // the spawned server may still hold the database file; a failed cleanup must never panic
        // in a destructor (that aborts the whole test binary on Windows)
        let _ = std::fs::remove_dir_all(&self.data);
    }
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

fn quota_config(mb: u64) -> Config {
    let mut cfg = Config::default();
    cfg.limits.blob_quota_mb = mb;
    cfg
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
    let dest = s.data.join("blobs").join(&digest[..2]).join(&digest[2..4]).join(&digest);
    assert!(!dest.exists() && !dest.with_extension("part").exists(), "no file was left behind");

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

