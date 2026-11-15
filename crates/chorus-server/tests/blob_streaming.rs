//! Downloads are streamed (SCALING §2, G3b): a stored file goes out in bounded pieces, and the
//! bytes and every header are what a whole-file read answered.

use chorus_server::{app, auth, blobs, config::Config, db};
use sha2::{Digest, Sha256};

const ALICE_TOKEN: &str = "alice-token";
const MIME: &str = "image/png";
/// Big enough to need many 256 KiB reads, and deliberately not a multiple of it.
const BIG: usize = 5 * 1024 * 1024 + 123;

struct Server {
    base: String,
    data: std::path::PathBuf,
    state: app::AppState,
}

impl Server {
    async fn new() -> Self {
        let mut conn = db::open_memory().unwrap();
        db::migrate(&mut conn).unwrap();
        db::set_meta(&conn, "instance_id", "blob-stream-test").unwrap();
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
            .join(format!("chorus-blob-stream-{}", rand::random::<u64>()));
        let mut cfg = Config::default();
        cfg.server.data_dir = data.clone();
        let state = app::Shared::new(conn, cfg).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1/blobs", listener.local_addr().unwrap());
        let serving = state.clone();
        tokio::spawn(async move { axum::serve(listener, app::router(serving)).await.unwrap() });
        Server { base, data, state }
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

/// Bytes that don't repeat, so a stream that sends a piece twice or skips one can't compare equal.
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

/// Upload `bytes` in 4 MiB chunks, as a phone does.
async fn upload(client: &reqwest::Client, url: &str, bytes: &[u8]) {
    let mut offset = 0;
    while offset < bytes.len() {
        let end = (offset + 4 * 1024 * 1024).min(bytes.len());
        let range = format!("bytes {offset}-{}/{}", end - 1, bytes.len());
        let response = client
            .put(url)
            .bearer_auth(ALICE_TOKEN)
            .header("content-range", range)
            .header("content-type", MIME)
            .body(bytes[offset..end].to_vec())
            .send()
            .await
            .unwrap();
        assert!(matches!(response.status().as_u16(), 201 | 202), "upload at {offset}: {}", response.status());
        offset = end;
    }
}

/// The headers a whole-file read answered before G3b, in full: the type the uploader gave, the
/// exact length, a private year-long cache, no sniffing, no scripting, and ranges. A streamed
/// response keeps every one of them — including that it is still one Content-Length message, not
/// a chunked one — and adds no disposition.
fn assert_whole_file_headers(headers: &reqwest::header::HeaderMap, length: usize) {
    let get = |name: &str| headers.get(name).map(|v| v.to_str().unwrap().to_string());
    assert_eq!(get("content-type").as_deref(), Some(MIME));
    assert_eq!(get("content-length"), Some(length.to_string()), "content-length is the whole body");
    assert_eq!(get("cache-control").as_deref(), Some("private, max-age=31536000, immutable"));
    assert_eq!(get("x-content-type-options").as_deref(), Some("nosniff"));
    assert_eq!(get("content-security-policy").as_deref(), Some("default-src 'none'; sandbox"));
    assert_eq!(get("accept-ranges").as_deref(), Some("bytes"));
    assert_eq!(get("content-range"), None, "a whole-file answer has no content-range");
    assert_eq!(get("transfer-encoding"), None, "the body is still framed by content-length");
    assert_eq!(get("content-disposition"), None, "a download was never offered as an attachment");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_multi_megabyte_download_keeps_the_bytes_and_every_header() {
    let s = Server::new().await;
    let client = reqwest::Client::new();
    let bytes = content(BIG);
    let digest = hash(&bytes);
    let url = format!("{}/{digest}", s.base);
    upload(&client, &url, &bytes).await;

    let response = client.get(&url).bearer_auth(ALICE_TOKEN).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_whole_file_headers(response.headers(), BIG);
    let body = response.bytes().await.unwrap();
    assert_eq!(body.as_ref(), bytes.as_slice());

    // a range keeps the same framing for its span
    let (start, end) = (1_000_000, 3_000_000);
    let response =
        client.get(&url).bearer_auth(ALICE_TOKEN).header("range", format!("bytes={start}-{end}")).send().await.unwrap();
    assert_eq!(response.status(), 206);
    assert_eq!(response.headers()["content-range"], format!("bytes {start}-{end}/{BIG}"));
    assert_eq!(response.headers()["content-length"], (end - start + 1).to_string());
    assert_eq!(response.headers()["accept-ranges"], "bytes");
    assert_eq!(response.headers()["content-type"], MIME);
    let body = response.bytes().await.unwrap();
    assert_eq!(body.as_ref(), &bytes[start..=end]);

    // a suffix range reads the tail, as before
    let response = client.get(&url).bearer_auth(ALICE_TOKEN).header("range", "bytes=-64").send().await.unwrap();
    assert_eq!(response.status(), 206);
    assert_eq!(response.bytes().await.unwrap().as_ref(), &bytes[BIG - 64..]);
    s.state.shutdown();
}

/// The handler's own body: more than one piece, each bounded by the read size, together the file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_body_is_many_bounded_pieces_and_never_the_whole_file() {
    use axum::extract::{Path, State};
    use axum::http::{HeaderMap, HeaderValue, header};
    use http_body::Body as _;

    let s = Server::new().await;
    let client = reqwest::Client::new();
    let bytes = content(BIG);
    let digest = hash(&bytes);
    upload(&client, &format!("{}/{digest}", s.base), &bytes).await;

    let mut headers = HeaderMap::new();
    headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer alice-token"));
    let response = blobs::get_blob(State(s.state.clone()), Path(digest), headers).await.expect("a readable blob");
    assert_eq!(response.status(), 200);
    let mut body = response.into_body();
    let mut frames: Vec<Vec<u8>> = Vec::new();
    loop {
        let frame = std::future::poll_fn(|cx| std::pin::Pin::new(&mut body).poll_frame(cx)).await;
        match frame {
            None => break,
            Some(Ok(frame)) => frames.push(frame.into_data().expect("a data frame").to_vec()),
            Some(Err(e)) => panic!("the body failed: {e}"),
        }
    }
    assert!(frames.len() > 1, "the whole file arrived as one piece: {}", frames.len());
    let largest = frames.iter().map(Vec::len).max().unwrap();
    assert!(largest <= 256 * 1024, "a piece was {largest} bytes");
    assert_eq!(frames.iter().map(Vec::len).sum::<usize>(), BIG);
    assert_eq!(frames.concat(), bytes, "the pieces are the file, in order, once each");
    s.state.shutdown();
}
