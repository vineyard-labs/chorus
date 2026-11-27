//! A client that leaves mid-download stops the server's read (SCALING §2, G3b).
//!
//! This is its own test binary on purpose: it compares the process-wide blob byte counter before
//! and after one abandoned download, and another test's download running in the same process
//! would land in that difference.

use chorus_server::{app, auth, config::Config, db, metrics};
use sha2::{Digest, Sha256};

const ALICE_TOKEN: &str = "alice-token";
/// Much larger than any plausible socket buffer, so the gap between "read a whole file into
/// memory" and "read what the client took" is unambiguous.
const SIZE: usize = 32 * 1024 * 1024;

struct Server {
    base: String,
    addr: std::net::SocketAddr,
    data: std::path::PathBuf,
    state: app::AppState,
}

impl Server {
    async fn new() -> Self {
        let mut conn = db::open_memory().unwrap();
        db::migrate(&mut conn).unwrap();
        db::set_meta(&conn, "instance_id", "blob-disconnect-test").unwrap();
        let now = chorus_server::now_ms();
        conn.execute("INSERT INTO account(id, kind, handle, created_at) VALUES ('alice','person','alice',?1)", [now])
            .unwrap();
        conn.execute(
            "INSERT INTO device(id,account_id,short_id,name,platform,public_key,created_at)
             VALUES ('alice-device','alice','alice-device','alice','cli','test',?1)",
            [now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO session(token_hash,device_id,created_at,expires_at) VALUES (?1,'alice-device',?2,?3)",
            rusqlite::params![auth::hash(ALICE_TOKEN), now, now + 86_400_000],
        )
        .unwrap();
        let data = std::env::var_os("CARGO_TARGET_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(format!("chorus-blob-disconnect-{}", rand::random::<u64>()));
        let mut cfg = Config::default();
        cfg.server.data_dir = data.clone();
        let state = app::Shared::new(conn, cfg).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}/api/v1/blobs");
        let serving = state.clone();
        tokio::spawn(async move { axum::serve(listener, app::router(serving)).await.unwrap() });
        Server { base, addr, data, state }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if self.data.exists() {
            std::fs::remove_dir_all(&self.data).unwrap()
        }
    }
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn content(len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut x: u32 = 0x1234_5678;
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_leaving_midway_stops_the_read() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let s = Server::new().await;
    let client = reqwest::Client::new();
    let bytes = content(SIZE);
    let digest = hash(&bytes);
    let url = format!("{}/{digest}", s.base);
    let mut offset = 0;
    while offset < SIZE {
        let end = (offset + 4 * 1024 * 1024).min(SIZE);
        let response = client
            .put(&url)
            .bearer_auth(ALICE_TOKEN)
            .header("content-range", format!("bytes {offset}-{}/{SIZE}", end - 1))
            .body(bytes[offset..end].to_vec())
            .send()
            .await
            .unwrap();
        assert!(matches!(response.status().as_u16(), 201 | 202), "upload at {offset}: {}", response.status());
        offset = end;
    }

    let before = metrics::get().blob_bytes.load(std::sync::atomic::Ordering::Relaxed);
    let mut socket = tokio::net::TcpStream::connect(s.addr).await.unwrap();
    let request = format!(
        "GET /api/v1/blobs/{digest} HTTP/1.1\r\nHost: 127.0.0.1\r\n\
         Authorization: Bearer {ALICE_TOKEN}\r\nConnection: close\r\n\r\n"
    );
    socket.write_all(request.as_bytes()).await.unwrap();
    let mut received = Vec::new();
    let mut buf = vec![0u8; 16 * 1024];
    while !received.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = socket.read(&mut buf).await.unwrap();
        assert!(n > 0, "the server closed before answering");
        received.extend_from_slice(&buf[..n]);
    }
    let head = String::from_utf8_lossy(&received).to_string();
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(head.contains(&format!("content-length: {SIZE}")), "{head}");
    // take a little of the body, so at least one piece is certainly on its way, then leave
    let n = socket.read(&mut buf).await.unwrap();
    assert!(n > 0, "the body ended before it began");
    drop(socket);
    // time for hyper to notice the client is gone and drop the body
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let sent = metrics::get().blob_bytes.load(std::sync::atomic::Ordering::Relaxed) - before;
    assert!(sent >= 256 * 1024, "only {sent} bytes were sent for a body the client had started reading");
    assert!(sent < (SIZE / 4) as u64, "{sent} of {SIZE} bytes were read for a client that left after the headers");

    let response = client.get(&url).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-length"], SIZE.to_string());
    assert_eq!(response.bytes().await.unwrap().as_ref(), bytes.as_slice(), "the next download is whole");
    s.state.shutdown();
}
